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
use inpx_catalog::{book_delivery::ScanStamp, legacy_library_files::unpack_scan, scratch};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
    Probe,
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
            "probe" => Action::Probe,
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
        if !matches!(action, Action::Info | Action::Probe)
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
    stamp: Option<ScanStamp>,
    size: u64,
    info: Mutex<Option<Value>>,
    // Extracted ZIP members stay alive while a range/page is being prepared.
    workspace: Option<tempfile::TempDir>,
}

struct Entry {
    file: Arc<SourceFile>,
    used: Instant,
}

impl SourceFile {
    fn metadata(&self, load: impl FnOnce() -> Result<Value, Error>) -> Result<Value, Error> {
        let mut info = self.info.lock().expect("DjVu metadata");
        if let Some(value) = info.as_ref() {
            return Ok(value.clone());
        }
        let data = load()?;
        *info = Some(data.clone());
        Ok(data)
    }
}

struct Recent {
    entries: VecDeque<Entry>,
    capacity: usize,
    zip_bytes: u64,
    idle: Duration,
}

impl Recent {
    fn new(low_memory: bool) -> Self {
        let mib = std::env::var("INPX_SCAN_CACHE_MB")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| (1..=4096).contains(v))
            .unwrap_or(if low_memory { 128 } else { 512 });
        Self {
            entries: VecDeque::new(),
            capacity: if low_memory { 2 } else { 8 },
            zip_bytes: mib * 1024 * 1024,
            idle: Duration::from_secs(if low_memory { 120 } else { 600 }),
        }
    }

    fn trim(&mut self) {
        // The most recent ZIP may itself exceed the soft budget. Dropping it
        // would force a full extraction for every subsequent PDF range.
        let mut count = 0;
        let mut bytes = 0;
        self.entries.retain(|entry| {
            if entry.used.elapsed() >= self.idle || count >= self.capacity {
                return false;
            }
            if entry.file.workspace.is_some() {
                if bytes != 0 && bytes + entry.file.size > self.zip_bytes {
                    return false;
                }
                bytes += entry.file.size;
            }
            count += 1;
            true
        });
    }
}

pub(super) struct Cache {
    recent: Mutex<Recent>,
    // Cold opens of the same book share preparation. No global lock is held
    // while acquiring an archive slot or unpacking an inner ZIP.
    opening: [Mutex<()>; 32],
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            recent: Mutex::new(Recent::new(false)),
            opening: Default::default(),
        }
    }
}

impl Cache {
    pub(super) fn configure(&self, low_memory: bool) {
        let mut recent = self.recent.lock().expect("scan cache");
        let entries = std::mem::take(&mut recent.entries);
        *recent = Recent {
            entries,
            ..Recent::new(low_memory)
        };
        recent.trim();
    }

    fn find(&self, matches: impl Fn(&SourceFile) -> bool) -> Option<Arc<SourceFile>> {
        let mut recent = self.recent.lock().expect("scan cache");
        let i = recent
            .entries
            .iter()
            .position(|entry| matches(&entry.file))?;
        let mut entry = recent.entries.remove(i)?;
        entry.used = Instant::now();
        let file = entry.file.clone();
        recent.entries.push_front(entry);
        drop(recent);
        let metadata = file.path.symlink_metadata().ok()?;
        (metadata.is_file() && metadata.len() == file.size).then_some(file)
    }

    fn insert(&self, file: Arc<SourceFile>) {
        let mut recent = self.recent.lock().expect("scan cache");
        recent
            .entries
            .retain(|entry| entry.file.version != file.version);
        recent.entries.push_front(Entry {
            file,
            used: Instant::now(),
        });
        recent.trim();
    }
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
    pub(crate) fn expire_scans(&self) {
        self.scans.recent.lock().expect("scan cache").trim();
    }

    fn scan_file(&self, book: &Book, sources: &[Source]) -> Result<Arc<SourceFile>, Error> {
        let ext = book.ext.to_ascii_lowercase();
        if !matches!(ext.as_str(), "pdf" | "djvu" | "djv" | "zip") {
            return Err(BAD);
        }
        const MISSING: Error = (StatusCode::NOT_FOUND, "Файл книги недоступен");
        let source = book.source(sources).ok_or(MISSING)?;
        let current = || book.scan_stamp(source).map_err(|_| MISSING);
        if let Some(stamp) = current()?
            && let Some(file) = self.scans.find(|f| f.stamp.as_ref() == Some(&stamp))
        {
            return Ok(file);
        }
        let mut key = DefaultHasher::new();
        book.uid.hash(&mut key);
        let _opening = self.scans.opening[key.finish() as usize % self.scans.opening.len()]
            .lock()
            .expect("scan preparation");
        // Always revalidate the input, even on a hit. For a remote library,
        // raw_book must still consult the upstream for the current version.
        let stamp = current()?;
        if stamp.is_some()
            && let Some(file) = self.scans.find(|f| f.stamp == stamp)
        {
            return Ok(file);
        }
        let raw = self.raw_book(book, sources).map_err(|error| {
            if super::failure(error) == StatusCode::SERVICE_UNAVAILABLE {
                BUSY
            } else {
                MISSING
            }
        })?;
        let version = raw
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or(BAD)?
            .to_owned();
        if stamp.is_none()
            && let Some(file) = self.scans.find(|f| f.version == version)
        {
            return Ok(file);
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
            size: path.metadata().map_err(|_| BAD)?.len(),
            stamp,
            path,
            version,
            pdf,
            info: Mutex::new(None),
            workspace,
        });
        self.scans.insert(source.clone());
        Ok(source)
    }

    pub(crate) fn scan(
        &self,
        book: &Book,
        sources: &[Source],
        query: Query,
    ) -> Result<Reply, Error> {
        let json = "application/json; charset=utf-8";
        let file = self.scan_file(book, sources);
        // The catalogue checks a ZIP only on explicit request. Do not start
        // a DjVu renderer or send the entire outline for a capability probe.
        if matches!(query.action, Action::Probe) {
            let supported = match file {
                Ok(_) => true,
                Err((StatusCode::UNSUPPORTED_MEDIA_TYPE, _)) => false,
                Err(error) => return Err(error),
            };
            return Ok(Reply::Data(
                json,
                serde_json::to_vec(&json!({"supported":supported})).map_err(|_| BAD)?,
                false,
            ));
        }
        let file = file?;
        if let Some(version) = query.version
            && version != file.version
        {
            return Err(CHANGED);
        }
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
                    let mut data = file
                        .metadata(|| serde_json::from_slice(&render(0, 0)?.0).map_err(|_| BAD))?;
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
                    .lock()
                    .expect("DjVu metadata")
                    .as_ref()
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn zipped(name: &str, size: usize) -> Arc<SourceFile> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scan");
        std::fs::write(&path, vec![1; size]).unwrap();
        Arc::new(SourceFile {
            version: name.into(),
            path,
            stamp: None,
            pdf: false,
            size: size as u64,
            info: Mutex::new(None),
            workspace: Some(dir),
        })
    }

    #[test]
    fn zip_cache_tracks_recency_bytes_and_idle_workspaces() {
        let cache = Cache::default();
        cache.recent.lock().unwrap().zip_bytes = 30;
        let hit = |name| cache.find(|f| f.version == name);
        for id in ["first", "second", "third"] {
            cache.insert(zipped(id, 10));
        }
        let active = hit("first").unwrap();
        cache.insert(zipped("fourth", 10));
        assert!(hit("second").is_none());
        assert!(hit("third").is_some());
        cache.configure(true);
        assert_eq!(cache.recent.lock().unwrap().entries.len(), 2);
        assert!(hit("first").is_none());
        assert!(active.path.is_file());
        cache.recent.lock().unwrap().zip_bytes = 1;
        cache.insert(zipped("large", 50));
        assert_eq!(cache.recent.lock().unwrap().entries.len(), 1);
        let path = hit("large").unwrap().path.clone();
        let mut recent = cache.recent.lock().unwrap();
        recent.idle = Duration::ZERO;
        recent.trim();
        assert!(!path.exists());
    }

    #[test]
    fn parallel_info_shares_one_render_and_retries_after_failure() {
        let file = zipped("djvu", 1);
        assert_eq!(file.metadata(|| Err(BUSY)), Err(BUSY));
        let calls = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let data = file
                        .metadata(|| {
                            calls.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(10));
                            Ok(json!({"pages": 12}))
                        })
                        .unwrap();
                    assert_eq!(data["pages"], 12);
                });
            }
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
