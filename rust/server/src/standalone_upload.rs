use std::fs::File;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::header;
use hyper::{Request, Response, StatusCode};
use inpx_catalog::book_upload::{BOOK_UPLOAD_LIMIT, commit_uploaded_book, open_staged_upload};
use inpx_catalog::library_sources::Kind;
use multer::{Constraints, Multipart, SizeLimit};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

use super::State;
use super::backup::{
    finish_multipart, multipart_error, upload_credentials, upload_error, upload_profile,
    upload_response,
};
use crate::http::Body;
use crate::request_access::{Admission, Protocol, ServiceRoute};

const UPLOAD_OVERHEAD: u64 = 128 * 1024;
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(300);

pub(super) struct Uploads {
    route: String,
    slots: Semaphore,
}

#[derive(Default)]
struct UploadFields {
    source_id: String,
    subfolder: String,
    auto_reindex: bool,
    file_name: String,
}

impl Uploads {
    pub(super) fn new(prefix: &str) -> Self {
        let prefix = prefix.trim_end_matches('/');
        Self {
            route: format!("{prefix}/admin-upload"),
            slots: Semaphore::new(2),
        }
    }

    pub(super) fn matches(&self, path: &str) -> bool {
        path.trim_end_matches('/') == self.route
    }

    pub(super) async fn serve(
        &self,
        state: &Arc<State>,
        request: Request<Incoming>,
        admission: Admission,
    ) -> Response<Body> {
        self.handle(state, request, admission)
            .await
            .unwrap_or_else(|status| upload_error(status, error_message(status)))
    }

    async fn handle(
        &self,
        state: &Arc<State>,
        request: Request<Incoming>,
        admission: Admission,
    ) -> std::result::Result<Response<Body>, StatusCode> {
        let (parts, mut input) = request.into_parts();
        let request = Arc::new(Request::from_parts(parts, ()));
        let peer = admission.peer;
        let initial = {
            let state = state.clone();
            let request = request.clone();
            tokio::task::spawn_blocking(move || {
                let (browser, token) = upload_credentials(&state, request.headers(), &admission)?;
                state
                    .access
                    .backup(
                        Some(upload_profile(&admission, &browser, token)),
                        false,
                        |_, _| Ok(()),
                    )
                    .map_err(|_| StatusCode::FORBIDDEN)
            })
            .await
        };
        initial.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)??;

        let headers = request.headers();
        let boundary = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| multer::parse_boundary(value).ok())
            .filter(|boundary| !boundary.is_empty() && boundary.len() <= 70)
            .filter(|_| !headers.contains_key(header::CONTENT_ENCODING))
            .ok_or(StatusCode::UNSUPPORTED_MEDIA_TYPE)?;

        let total_limit = BOOK_UPLOAD_LIMIT + UPLOAD_OVERHEAD;
        if headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
            .is_some_and(|size| size > total_limit)
        {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }

        let _slot = self.slots.try_acquire().map_err(|_| StatusCode::CONFLICT)?;
        let staged = tokio::task::spawn_blocking(open_staged_upload)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let result = tokio::time::timeout(
            UPLOAD_TIMEOUT,
            receive_multipart(&mut input, staged, boundary, total_limit),
        )
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?;
        let (staged, fields) = finish_multipart(&mut input, result).await?;

        let state = state.clone();
        tokio::task::spawn_blocking(move || {
            let admission = state
                .request_access
                .current()
                .admit(&request, peer, Protocol::Http, ServiceRoute::Other)
                .map_err(|_| StatusCode::FORBIDDEN)?;
            let (browser, token) = upload_credentials(&state, request.headers(), &admission)?;
            let profile = upload_profile(&admission, &browser, token);
            state
                .access
                .backup(Some(profile), false, |_, _| Ok(()))
                .map_err(|_| StatusCode::FORBIDDEN)?;

            let sources = state.index.sources();
            let target = if fields.source_id.is_empty() {
                sources
                    .iter()
                    .find(|source| {
                        source.enabled && !source.remote && source.kind == Some(Kind::Folder)
                    })
                    .ok_or_else(|| {
                        upload_error(
                            StatusCode::BAD_REQUEST,
                            "Нет активного источника типа «папка» для загрузки книг",
                        )
                    })
            } else {
                sources
                    .iter()
                    .find(|source| {
                        source.enabled
                            && !source.remote
                            && source.kind == Some(Kind::Folder)
                            && source.id == fields.source_id
                    })
                    .ok_or_else(|| {
                        upload_error(
                            StatusCode::BAD_REQUEST,
                            "Указанный источник-папка не найден",
                        )
                    })
            };
            let source = match target {
                Ok(source) => source,
                Err(response) => return Ok(response),
            };
            let uploaded = match commit_uploaded_book(
                &source.lib_dir,
                &source.id,
                &fields.subfolder,
                &fields.file_name,
                staged,
            ) {
                Ok(uploaded) => uploaded,
                Err(error) => {
                    return Ok(upload_error(StatusCode::BAD_REQUEST, &error.to_string()));
                }
            };
            state.diagnostics.log(
                &state,
                "info",
                "upload",
                &format!(
                    "Загружена книга {} в источник {}",
                    uploaded.relative_path, uploaded.source_id
                ),
            );
            let reindex_started = if fields.auto_reindex {
                state
                    .reindex()
                    .ok()
                    .and_then(|value| value["started"].as_bool())
                    .unwrap_or(false)
            } else {
                false
            };
            Ok(upload_response(
                StatusCode::OK,
                json!({
                    "uploaded": {
                        "sourceId": uploaded.source_id,
                        "fileName": uploaded.file_name,
                        "relativePath": uploaded.relative_path,
                        "size": uploaded.size,
                    },
                    "reindexStarted": reindex_started,
                }),
            ))
        })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    }
}

async fn receive_multipart(
    input: &mut Incoming,
    file: File,
    boundary: String,
    total_limit: u64,
) -> std::result::Result<(File, UploadFields), StatusCode> {
    let constraints = Constraints::new()
        .allowed_fields(vec!["file", "sourceId", "subfolder", "autoReindex"])
        .size_limit(
            SizeLimit::new()
                .whole_stream(total_limit)
                .per_field(4096)
                .for_field("file", BOOK_UPLOAD_LIMIT),
        );
    let mut upload = Multipart::with_constraints(input.into_data_stream(), boundary, constraints);
    let mut file = tokio::fs::File::from_std(file);
    let mut fields = UploadFields::default();
    let mut has_file = false;
    while let Some(mut field) = upload.next_field().await.map_err(multipart_error)? {
        let name = field.name().ok_or(StatusCode::BAD_REQUEST)?.to_owned();
        if name == "file" {
            if has_file {
                return Err(StatusCode::BAD_REQUEST);
            }
            fields.file_name = field
                .file_name()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or(StatusCode::BAD_REQUEST)?
                .to_owned();
            while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
                has_file |= !chunk.is_empty();
                file.write_all(&chunk)
                    .await
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            }
            if !has_file {
                return Err(StatusCode::BAD_REQUEST);
            }
        } else {
            if field.file_name().is_some() {
                return Err(StatusCode::BAD_REQUEST);
            }
            let bytes = field.bytes().await.map_err(multipart_error)?;
            let value = std::str::from_utf8(&bytes)
                .map_err(|_| StatusCode::BAD_REQUEST)?
                .trim();
            match name.as_str() {
                "sourceId" => fields.source_id = value.to_owned(),
                "subfolder" => fields.subfolder = value.to_owned(),
                "autoReindex" => {
                    fields.auto_reindex = matches!(value, "1" | "true" | "yes" | "on");
                }
                _ => return Err(StatusCode::BAD_REQUEST),
            }
        }
    }
    if !has_file {
        return Err(StatusCode::BAD_REQUEST);
    }
    file.flush()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((file.into_std().await, fields))
}

fn error_message(status: StatusCode) -> &'static str {
    match status {
        StatusCode::UNAUTHORIZED => "Войдите в профиль администратора",
        StatusCode::FORBIDDEN => "Требуются права администратора и действующий токен CSRF",
        StatusCode::PAYLOAD_TOO_LARGE => "Размер книги превышает лимит (64 МБ)",
        StatusCode::CONFLICT => "Выполняется слишком много одновременных загрузок",
        StatusCode::REQUEST_TIMEOUT => "Истекло время загрузки книги",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "Ожидается multipart/form-data",
        StatusCode::INTERNAL_SERVER_ERROR => "Не удалось сохранить загруженную книгу",
        _ => "Некорректные данные загрузки книги",
    }
}
