//! Fixed-layout books. All requests go through the normal HTTP reader admission.
use super::{Arc, Book, Downloads, Kind, PathBuf, Source};
use crate::{
    download,
    http::{Body, body},
    standalone_access,
};
use hyper::{
    Response, StatusCode,
    header::{self, HeaderMap},
};
use inpx_catalog::{legacy_library_files::unpack_scan, scratch};
use serde_json::{Value, json};
use std::io::Read;
use std::sync::OnceLock;

type Error = (StatusCode, &'static str);
const BAD: Error = (
    StatusCode::UNSUPPORTED_MEDIA_TYPE,
    "Не удалось открыть PDF или DjVu. Проверьте формат книги.",
);
const BUSY: Error = (StatusCode::SERVICE_UNAVAILABLE, "server_busy");
const CHANGED: Error = (
    StatusCode::CONFLICT,
    "Файл книги изменился. Откройте её заново.",
);

pub(crate) struct Query {
    action: Action,
    version: Option<String>,
}
enum Action {
    Info,
    Pdf,
    Page { number: usize, edge: u32 },
}

impl Query {
    pub(crate) fn parse(param: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, ()> {
        let Some(action) = param("scan") else {
            return Ok(None);
        };
        let action = match action.as_str() {
            "info" => Action::Info,
            "pdf" => Action::Pdf,
            "page" | "text" => {
                let number = param("page")
                    .and_then(|v| v.parse().ok())
                    .filter(|n| (1..=10_000).contains(n))
                    .ok_or(())?;
                let edge = if action == "text" {
                    0
                } else {
                    param("edge")
                        .and_then(|v| v.parse().ok())
                        .filter(|n| matches!(n, 1024 | 1600 | 2048 | 2560))
                        .ok_or(())?
                };
                Action::Page { number, edge }
            }
            _ => return Err(()),
        };
        let version = param("version");
        if !matches!(action, Action::Info)
            && version
                .as_ref()
                .is_none_or(|v| v.is_empty() || v.len() > 128)
        {
            return Err(());
        }
        Ok(Some(Self { action, version }))
    }
}

pub(crate) struct SourceFile {
    path: PathBuf,
    version: String,
    pdf: bool,
    info: OnceLock<Value>,
    // Extracted ZIP members stay alive while a range/page is being prepared.
    _workspace: Option<tempfile::TempDir>,
}

pub(crate) enum Reply {
    Pdf(Arc<SourceFile>),
    Data(&'static str, Vec<u8>, bool),
}

impl Reply {
    pub(crate) async fn respond(self, conditions: HeaderMap) -> Response<Body> {
        let mut headers = HeaderMap::new();
        standalone_access::private(&mut headers);
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            header::HeaderValue::from_static("nosniff"),
        );
        match self {
            Self::Pdf(source) => {
                headers.insert(
                    header::CONTENT_TYPE,
                    header::HeaderValue::from_static("application/pdf"),
                );
                headers.insert(
                    header::CONTENT_DISPOSITION,
                    header::HeaderValue::from_static("inline"),
                );
                download::send_local(source.path.clone(), headers, conditions, false).await
            }
            Self::Data(mime, data, has_text) => {
                if has_text {
                    headers.insert("x-inpx-text-layer", header::HeaderValue::from_static("1"));
                }
                headers.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
                headers.insert(header::CONTENT_LENGTH, data.len().into());
                let mut response = Response::new(body(data.into()));
                *response.headers_mut() = headers;
                response
            }
        }
    }
}

impl Downloads {
    fn scan_file(&self, book: &Book, sources: &[Source]) -> Result<Arc<SourceFile>, Error> {
        let ext = book.ext.to_ascii_lowercase();
        if !matches!(ext.as_str(), "pdf" | "djvu" | "djv" | "zip") {
            return Err(BAD);
        }
        // Revalidate the source archive on every request. Never take a path
        // from the client or mix ranges from two editions with the same UID.
        let raw = self
            .raw_book(book, sources)
            .map_err(|_| (StatusCode::NOT_FOUND, "Файл книги недоступен"))?;
        let version = raw
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or(BAD)?
            .to_owned();
        {
            let mut cache = self.scans.lock().expect("scan cache");
            if let Some(idx) = cache
                .iter()
                .position(|f| f.version == version && f.path.is_file())
            {
                let item = cache.remove(idx).unwrap();
                cache.push_front(item.clone());
                return Ok(item);
            }
        }
        let (path, workspace) = if ext == "zip" {
            let _slot = self.resources.acquire(Kind::Archives).map_err(|_| BUSY)?;
            let dir = scratch::workspace(".image-", &self.cache).map_err(|_| BUSY)?;
            let path = unpack_scan(&raw, dir.path()).map_err(|_| {
                (
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "В ZIP не найден доступный PDF или DjVu.",
                )
            })?;
            (path, Some(dir))
        } else {
            (raw, None)
        };
        let mut prefix = Vec::new();
        std::fs::File::open(&path)
            .and_then(|f| f.take(1024).read_to_end(&mut prefix))
            .map_err(|_| BAD)?;
        let pdf = if prefix.starts_with(b"AT&TFORM") {
            false
        } else if prefix.windows(5).any(|s| s == b"%PDF-") {
            true
        } else {
            return Err(BAD);
        };
        let source = Arc::new(SourceFile {
            path,
            version,
            pdf,
            info: OnceLock::new(),
            _workspace: workspace,
        });
        let mut cache = self.scans.lock().expect("scan cache");
        cache.push_front(source.clone());
        cache.truncate(2);
        Ok(source)
    }

    pub(crate) fn scan(
        &self,
        book: &Book,
        sources: &[Source],
        query: Query,
    ) -> Result<Reply, Error> {
        let file = self.scan_file(book, sources)?;
        if let Some(version) = query.version
            && version != file.version
        {
            return Err(CHANGED);
        }
        let json = "application/json; charset=utf-8";
        let render = |number, edge| {
            let _slot = self.resources.acquire(Kind::Images).map_err(|_| BUSY)?;
            self.covers
                .djvu_reader(&file.path, &self.cache, number, edge)
                .map_err(|_| {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Не удалось декодировать страницу DjVu.",
                    )
                })
        };
        match query.action {
            Action::Info => {
                let mut info = if file.pdf {
                    json!({"format":"pdf"})
                } else {
                    if file.info.get().is_none() {
                        let metadata = serde_json::from_slice(&render(0, 0)?.0).map_err(|_| BAD)?;
                        let _ = file.info.set(metadata);
                    }
                    let mut data = file.info.get().ok_or(BAD)?.clone();
                    data["format"] = "djvu".into();
                    data
                };
                info["version"] = file.version.clone().into();
                Ok(Reply::Data(
                    json,
                    serde_json::to_vec(&info).map_err(|_| BAD)?,
                    false,
                ))
            }
            Action::Pdf if file.pdf => Ok(Reply::Pdf(file)),
            Action::Page { number, edge } if !file.pdf => {
                if file
                    .info
                    .get()
                    .and_then(|data| data["pages"].as_u64())
                    .is_some_and(|count| number as u64 > count)
                {
                    return Err((StatusCode::NOT_FOUND, "Страница не найдена"));
                }
                let (data, has_text) = render(number, edge)?;
                Ok(Reply::Data(
                    if edge == 0 { json } else { "image/jpeg" },
                    data,
                    has_text,
                ))
            }
            _ => Err(BAD),
        }
    }
}
