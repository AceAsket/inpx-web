use std::io::{self, Read, Write};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use http_body_util::BodyExt;
use hyper::body::{Body as HttpBody, Bytes, Frame, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::{Request, Response, StatusCode};
use inpx_catalog::book_conversion::Error as ConversionError;
use inpx_catalog::book_delivery::{self, DownloadError};
use inpx_catalog::genre_filter::RESTRICTED_BOOK_ERROR;
use inpx_catalog::reader_document::BookInfoResponse;
use inpx_catalog::reader_state::apply_metadata_override;
use serde_json::json;
use tokio::sync::mpsc;

#[cfg(test)]
use super::resources::AdmissionPermit;
use super::{State, remote::Unavailable};
use crate::http::{Body, BodyError, body};
use crate::request_access::Admission;
use crate::standalone_access::{self, BLOCKED_PROFILE, PROXY_SCOPE, ReaderAuthError};
use crate::standalone_download::scans;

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
    let scan = match scans::Query::parse(param) {
        Ok(query) => query,
        Err(()) => return json_error(StatusCode::BAD_REQUEST, "Некорректный запрос страницы"),
    };
    let scanning = scan.is_some();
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
        let mut selected = None;
        if scanning || restriction.is_active() {
            match crate::standalone_download::load_book(&state.index.catalogue, &uid) {
                Ok(Some(book)) if !restriction.allows_book_genres(&book.genre) => {
                    return Err(err(StatusCode::FORBIDDEN, RESTRICTED_BOOK_ERROR));
                }
                Ok(book) => selected = book,
                Err(error) => return Err(book_info_failure(error.as_ref())),
            }
        }
        Ok((uid, selected))
    })
    .await;
    let (uid, selected) = match authorized {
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
    if let Some(query) = scan {
        let Some(book) = selected else {
            return json_error(StatusCode::NOT_FOUND, "Книга не найдена");
        };
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            state.downloads.scan(&book, &state.index.sources(), query)
        })
        .await;
        return match result {
            Ok(Ok(reply)) => reply.respond(request.into_parts().0.headers).await,
            Ok(Err((status, message))) => json_error(status, message),
            Err(_) => json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Не удалось подготовить страницу",
            ),
        };
    }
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
    // Prepare, stream and free on the same blocking thread. Signal success
    // only after extraction and XML validation have both completed.
    let (ready, prepared) = tokio::sync::oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let prepare = || {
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
        };
        let (value, _permit) = match prepare() {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let cached = gzip.then(|| value.cached_reader_gzip()).flatten();
        let length = cached.as_ref().map(|(_, len)| *len);
        let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
        if ready.send(Ok((rx, length))).is_err() {
            return;
        }
        let result = match cached {
            Some((file, len)) => send_cached(&tx, file, len),
            None => write_json(tx.clone(), &value, gzip),
        };
        drop(value);
        if inpx_catalog::book_archive::is_low_memory_mode() {
            inpx_catalog::standalone_catalogue::collect_unused_memory();
        }
        if let Err(error) = result
            && error.kind() != io::ErrorKind::BrokenPipe
        {
            let _ = tx.blocking_send(Err(Box::new(error)));
        }
    });
    let (rx, length) = match prepared.await {
        Ok(Ok(rx)) => rx,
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
        .body(ChannelBody { rx }.boxed_unsync())
        .expect("valid reader book response");
    if let Some(len) = length {
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, len.into());
    }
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
        DownloadError::StorageFull => err(
            StatusCode::INSUFFICIENT_STORAGE,
            book_delivery::STORAGE_FULL,
        ),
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
    let code = match status {
        StatusCode::UNPROCESSABLE_ENTITY => "INPX_DECODER_MEMORY",
        StatusCode::INSUFFICIENT_STORAGE => "INPX_STORAGE_FULL",
        _ => message,
    };
    let payload = serde_json::to_vec(&json!({"error": message, "errorCode": code}))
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

// Read straight into the bounded HTTP frames instead of copying each
// cached block through the serializer's staging buffer.
fn send_cached(
    tx: &mpsc::Sender<Result<Frame<Bytes>, BodyError>>,
    mut file: impl Read,
    mut left: u64,
) -> io::Result<()> {
    while left != 0 {
        if tx.is_closed() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let n = left.min(CHUNK_BYTES as u64) as usize;
        let mut chunk = vec![0; n];
        file.read_exact(&mut chunk)?;
        tx.blocking_send(Ok(Frame::data(Bytes::from(chunk))))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        left -= n as u64;
    }
    Ok(())
}

fn write_json(
    tx: mpsc::Sender<Result<Frame<Bytes>, BodyError>>,
    value: &BookInfoResponse,
    gzip: bool,
) -> io::Result<()> {
    let mut writer = ChannelWriter::new(tx);
    value.write_reader(&mut writer, gzip)?;
    writer.flush()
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
    use super::{
        AdmissionPermit, BookInfoResponse, CHANNEL_CAPACITY, CHUNK_BYTES, ChannelBody, write_json,
    };

    fn stream_json(value: Value, gzip: bool, permit: AdmissionPermit) -> super::Body {
        let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let response = BookInfoResponse::unsupported(value, false);
            let _ = write_json(tx, &response, gzip);
        });
        ChannelBody { rx }.boxed_unsync()
    }

    #[test]
    fn cached_response_stops_on_disconnect_and_reports_short_reads() {
        let (tx, mut rx) = mpsc::channel(CHANNEL_CAPACITY);
        let payload = vec![42; CHUNK_BYTES + 3];
        super::send_cached(&tx, payload.as_slice(), payload.len() as u64).unwrap();
        for n in [CHUNK_BYTES, 3] {
            let chunk = rx.try_recv().unwrap().unwrap().into_data().unwrap();
            assert_eq!(chunk.len(), n);
            assert!(chunk.iter().all(|&b| b == 42));
        }
        assert_eq!(
            super::send_cached(&tx, io::empty(), 1).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        drop(rx);
        assert_eq!(
            super::send_cached(&tx, io::empty(), 1).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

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
        assert_eq!(parsed["bookInfo"]["book"], payload);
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
        assert_eq!(parsed["bookInfo"]["book"], payload);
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
            let value = BookInfoResponse::unsupported(payload.clone(), false);
            let result = tokio::task::spawn_blocking(move || write_json(tx, &value, gzip))
                .await
                .expect("writer task must not panic");
            let error = result.expect_err("dropped receiver returns broken pipe");
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        }
    }
}
