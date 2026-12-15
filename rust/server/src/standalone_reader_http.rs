use std::io::{self, Write};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use flate2::{Compression, write::GzEncoder};
use http_body_util::BodyExt;
use hyper::body::{Body as HttpBody, Bytes, Frame, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::{Request, Response, StatusCode};
use inpx_catalog::book_conversion::Error as ConversionError;
use inpx_catalog::book_delivery::{self, DownloadError};
use inpx_catalog::genre_filter::RESTRICTED_BOOK_ERROR;
use inpx_catalog::reader_state::apply_metadata_override;
use serde::Serialize;
use serde_json::json;
use tokio::sync::mpsc;

use super::{State, remote::Unavailable, resources::AdmissionPermit};
use crate::http::{Body, BodyError, body};
use crate::request_access::Admission;
use crate::standalone_access::{self, BLOCKED_PROFILE, PROXY_SCOPE, ReaderAuthError};

const CHUNK_BYTES: usize = 64 * 1024;
const CHANNEL_CAPACITY: usize = 8;

pub(super) async fn serve(
    state: &Arc<State>,
    request: Request<Incoming>,
    admission: Admission,
) -> Response<Body> {
    let query = url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes());
    let param = |name: &str| {
        query
            .clone()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.into_owned())
    };
    let uid = param("uid").unwrap_or_default();
    let lazy = param("images").as_deref() == Some("lazy");
    let image = param("image");
    let gzip = crate::assets::accepts_gzip(request.headers());
    let headers = request.headers().clone();
    let check = state.clone();
    let authorized = tokio::task::spawn_blocking(move || {
        let state = check;
        let restriction = match state.access.authorize_http_reader(&headers, &admission) {
            Ok(restriction) => restriction,
            Err(auth_error) => return Err(auth_failure(auth_error)),
        };
        if !state.settings.online_reader() {
            return Err(err(StatusCode::FORBIDDEN, "Онлайн-читалка отключена."));
        }
        if uid.is_empty() || uid.encode_utf16().count() > 1024 {
            return Err(err(StatusCode::BAD_REQUEST, "bookUid is empty"));
        }
        if restriction.is_active() {
            match crate::standalone_download::load_book(&state.index.catalogue, &uid) {
                Ok(Some(book)) if !restriction.allows_book_genres(&book.genre) => {
                    return Err(err(StatusCode::FORBIDDEN, RESTRICTED_BOOK_ERROR));
                }
                Ok(_) => (),
                Err(error) => return Err(book_info_failure(error.as_ref())),
            }
        }
        Ok(uid)
    })
    .await;
    let uid = match authorized {
        Ok(Ok(uid)) => uid,
        Ok(Err((status, message))) => return json_error(status, &message),
        Err(_) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Не удалось проверить доступ",
            );
        }
    };
    // Let cancellation remove a waiting reader without tying up a blocking worker.
    let Some(permit) = state.download_slots.wait_interactive().await else {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "server_busy");
    };
    let state = state.clone();
    if let Some(image) = image {
        let version = param("version").unwrap_or_default();
        let Ok(slot) = image.parse::<usize>() else {
            return json_error(StatusCode::BAD_REQUEST, "invalid_image");
        };
        if version.is_empty() || version.len() > 128 {
            return json_error(StatusCode::BAD_REQUEST, "invalid_version");
        }
        return match tokio::task::spawn_blocking(move || {
            let _permit = permit;
            state
                .downloads
                .reader_image(
                    &uid,
                    &state.index.catalogue,
                    &state.index.sources(),
                    &version,
                    slot,
                )
                .map_err(|error| book_info_failure(error.as_ref()))
        })
        .await
        {
            Ok(Ok(Some(image))) => {
                let mut response = Response::builder()
                    .header(header::CONTENT_TYPE, image.content_type)
                    .header(header::CONTENT_LENGTH, image.bytes.len())
                    .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                    .body(body(Bytes::from(image.bytes)))
                    .expect("valid reader image");
                standalone_access::private(response.headers_mut());
                response
            }
            Ok(Ok(None)) => json_error(StatusCode::NOT_FOUND, "image_not_found"),
            Ok(Err((status, message))) => json_error(status, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, "image_unavailable"),
        };
    }
    let prepared = tokio::task::spawn_blocking(move || {
        let loaded = state.downloads.book_info_stream(
            &uid,
            &state.index.catalogue,
            &state.index.sources(),
            crate::standalone_download::BookRequest::Reader { lazy },
        );
        match loaded {
            Ok(Some(mut value)) => {
                if let Some(book) = value.book_object_mut() {
                    let overrides = state
                        .access
                        .metadata_overrides()
                        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
                    apply_metadata_override(book, &overrides);
                }
                Ok((value, permit))
            }
            Ok(None) => Err(err(StatusCode::NOT_FOUND, "404 Файл не найден")),
            Err(error) => Err(book_info_failure(error.as_ref())),
        }
    })
    .await;
    let (value, permit) = match prepared {
        Ok(Ok(value)) => value,
        Ok(Err((status, message))) => return json_error(status, &message),
        Err(_) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Не удалось подготовить книгу",
            );
        }
    };
    let mut response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::VARY, "Accept-Encoding")
        .body(stream_json(value, gzip, permit))
        .expect("valid reader book response");
    if gzip {
        response
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    standalone_access::private(response.headers_mut());
    response
}

fn err(status: StatusCode, message: &str) -> (StatusCode, String) {
    (status, message.to_owned())
}

fn auth_failure(error: ReaderAuthError) -> (StatusCode, String) {
    match error {
        ReaderAuthError::NeedAccessToken => err(StatusCode::UNAUTHORIZED, "need_access_token"),
        ReaderAuthError::NeedProfileLogin => err(StatusCode::UNAUTHORIZED, "need_profile_login"),
        ReaderAuthError::ProxyScope => err(StatusCode::FORBIDDEN, PROXY_SCOPE),
        ReaderAuthError::Blocked => err(StatusCode::FORBIDDEN, BLOCKED_PROFILE),
        ReaderAuthError::Unavailable => err(
            StatusCode::SERVICE_UNAVAILABLE,
            "Хранилище профилей недоступно",
        ),
    }
}

fn book_info_failure(error: &(dyn std::error::Error + 'static)) -> (StatusCode, String) {
    if error
        .downcast_ref::<io::Error>()
        .is_some_and(|cause| cause.kind() == io::ErrorKind::TimedOut)
    {
        return err(StatusCode::SERVICE_UNAVAILABLE, "server_busy");
    }
    if error.is::<Unavailable>() {
        return (StatusCode::BAD_GATEWAY, error.to_string());
    }
    if let Some(conversion) = error.downcast_ref::<ConversionError>() {
        return match conversion {
            ConversionError::Busy => err(StatusCode::SERVICE_UNAVAILABLE, "server_busy"),
            ConversionError::TimedOut => {
                err(StatusCode::GATEWAY_TIMEOUT, "Не удалось подготовить книгу")
            }
        };
    }
    match book_delivery::classify(error) {
        DownloadError::Missing => err(StatusCode::NOT_FOUND, "404 Файл не найден"),
        DownloadError::Unsupported => err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Неподдерживаемый формат книги",
        ),
        DownloadError::DecoderMemory => (StatusCode::UNPROCESSABLE_ENTITY, error.to_string()),
        DownloadError::Limit => err(StatusCode::PAYLOAD_TOO_LARGE, "Файл книги слишком большой"),
        DownloadError::Internal => {
            log::error!(target: "inpx::download", "Не удалось подготовить ссылку на книгу");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Не удалось подготовить книгу",
            )
        }
    }
}

fn json_error(status: StatusCode, message: &str) -> Response<Body> {
    let payload = serde_json::to_vec(&json!({"error": message, "errorCode": message}))
        .expect("reader error json");
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CONTENT_LENGTH, payload.len())
        .body(body(Bytes::from(payload)))
        .expect("valid reader error response");
    standalone_access::private(response.headers_mut());
    response
}

struct ChannelBody {
    rx: mpsc::Receiver<Result<Frame<Bytes>, BodyError>>,
}

impl HttpBody for ChannelBody {
    type Data = Bytes;
    type Error = BodyError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BodyError>>> {
        self.rx.poll_recv(cx)
    }
}

struct ChannelWriter {
    tx: mpsc::Sender<Result<Frame<Bytes>, BodyError>>,
    buffer: Vec<u8>,
}

impl ChannelWriter {
    fn new(tx: mpsc::Sender<Result<Frame<Bytes>, BodyError>>) -> Self {
        Self {
            tx,
            buffer: Vec::with_capacity(CHUNK_BYTES),
        }
    }

    fn send_chunk(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buffer, Vec::with_capacity(CHUNK_BYTES));
        self.tx
            .blocking_send(Ok(Frame::data(Bytes::from(chunk))))
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
    }
}

impl Write for ChannelWriter {
    fn write(&mut self, mut input: &[u8]) -> io::Result<usize> {
        let total = input.len();
        while !input.is_empty() {
            let available = CHUNK_BYTES.saturating_sub(self.buffer.len());
            if available == 0 {
                self.send_chunk()?;
                continue;
            }
            let take = input.len().min(available);
            self.buffer.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.buffer.len() >= CHUNK_BYTES {
                self.send_chunk()?;
            }
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send_chunk()
    }
}

fn stream_json<T: Serialize + Send + 'static>(
    value: T,
    gzip: bool,
    permit: AdmissionPermit,
) -> Body {
    let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
    let err_tx = tx.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let result = write_json(tx, &value, gzip);
        drop(value);
        if let Err(error) = result
            && error.kind() != io::ErrorKind::BrokenPipe
        {
            let _ = err_tx.blocking_send(Err(Box::new(error)));
        }
    });
    ChannelBody { rx }.boxed_unsync()
}

fn write_json<T: Serialize>(
    tx: mpsc::Sender<Result<Frame<Bytes>, BodyError>>,
    value: &T,
    gzip: bool,
) -> io::Result<()> {
    let mut writer = ChannelWriter::new(tx);
    if gzip {
        let mut encoder = GzEncoder::new(writer, Compression::fast());
        serde_json::to_writer(&mut encoder, value)?;
        let mut writer = encoder.finish()?;
        writer.flush()?;
    } else {
        serde_json::to_writer(&mut writer, value)?;
        writer.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read};
    use std::time::Duration;

    use flate2::read::GzDecoder;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio::sync::mpsc;

    use super::super::resources::AdmissionSlots;
    use super::{CHANNEL_CAPACITY, CHUNK_BYTES, stream_json, write_json};

    fn sample_payload() -> Value {
        let paragraphs: Vec<String> = (0..1200)
            .map(|i| format!("Глава {i}: абзац текста книги для проверки потока."))
            .collect();
        json!({
            "bookInfo": {
                "book": {"_uid": "book-large", "title": "Большая книга"},
                "fb2": {"paragraphs": paragraphs},
            }
        })
    }

    #[tokio::test]
    async fn stream_json_gzip_round_trip() {
        let payload = sample_payload();
        let raw_len = serde_json::to_vec(&payload).unwrap().len();
        let permit = AdmissionSlots::new(1).try_take().unwrap();
        let compressed = stream_json(payload.clone(), true, permit)
            .collect()
            .await
            .expect("collect gzipped stream")
            .to_bytes();
        assert!(compressed.len() < raw_len);
        let mut decoded = Vec::new();
        GzDecoder::new(compressed.as_ref())
            .read_to_end(&mut decoded)
            .expect("gunzip streamed payload");
        let parsed: Value = serde_json::from_slice(&decoded).expect("parse json");
        assert_eq!(parsed, payload);
    }

    #[tokio::test]
    async fn stream_json_raw_round_trip() {
        let payload = sample_payload();
        let permit = AdmissionSlots::new(1).try_take().unwrap();
        let raw = stream_json(payload.clone(), false, permit)
            .collect()
            .await
            .expect("collect raw stream")
            .to_bytes();
        let parsed: Value = serde_json::from_slice(&raw).expect("parse raw json");
        assert_eq!(parsed, payload);
    }

    #[tokio::test]
    async fn stream_releases_admission_after_disconnect() {
        let slots = AdmissionSlots::new(1);
        let permit = slots.try_take().unwrap();
        let payload = Value::String("x".repeat(CHUNK_BYTES * (CHANNEL_CAPACITY + 2)));
        let mut body = stream_json(payload, false, permit);
        assert!(body.frame().await.unwrap().is_ok());
        assert!(slots.try_take().is_none(), "a slow response holds its slot");
        drop(body);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), slots.take())
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn stream_json_handles_early_receiver_drop() {
        let payload = sample_payload();
        for gzip in [false, true] {
            let (tx, rx) = mpsc::channel(1);
            drop(rx);
            let value = payload.clone();
            let result = tokio::task::spawn_blocking(move || write_json(tx, &value, gzip))
                .await
                .expect("writer task must not panic");
            let error = result.expect_err("dropped receiver returns broken pipe");
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        }
    }
}
