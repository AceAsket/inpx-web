use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use inpx_catalog::Result;
use inpx_catalog::backup_snapshot::{Archive, Backup};
use inpx_catalog::backup_vault::{Request as VaultRequest, ScheduleWindow};
use multer::{Constraints, Multipart, SizeLimit};
use serde_json::{Value, json};
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

use super::{NAME, State, VERSION, socket::TransportLimits};
use crate::http::{Body, body, error};
use crate::request_access::{Admission, Protocol, ServiceRoute};
use crate::standalone_access::{self, BrowserProfileRequest};

const UPLOAD_OVERHEAD: u64 = 64 * 1024;
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(600);

pub(super) struct Backups {
    backup: Backup,
    root: String,
    route: String,
    operation: Mutex<()>,
    upload_slot: Semaphore,
    running: AtomicBool,
}

impl Backups {
    pub(super) fn new(data: &Path, file: &Path, root: &str, limits: TransportLimits) -> Self {
        let root = root.trim_end_matches('/');
        Self {
            backup: Backup::new(
                data,
                file,
                limits.backup_upload as u64,
                limits.backup_expanded as u64,
            ),
            root: root.into(),
            route: format!("{root}/admin-backups/"),
            operation: Mutex::new(()),
            upload_slot: Semaphore::new(1),
            running: AtomicBool::new(false),
        }
    }

    pub(super) fn dispatch(
        &self,
        state: &State,
        profile: BrowserProfileRequest<'_>,
        action: &str,
        request: &Value,
        limits: TransportLimits,
    ) -> Result<Value> {
        let operation = request["operation"].as_str().unwrap_or_default();
        if action == "admin-backup-vault" && operation == "status" {
            state.access.backup(Some(profile), false, |_, _| Ok(()))?;
            return self.status(limits);
        }
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Выполняется другая операция с резервными копиями")?;
        state.access.backup(Some(profile), false, |_, _| Ok(()))?;
        match action {
            "create-admin-backup" => self.create(state, Some(profile), false, limits),
            "preview-admin-backup" | "import-admin-backup" => {
                self.restore(state, profile, action, request, limits)
            }
            "admin-backup-vault" if matches!(operation, "preview" | "restore") => {
                self.restore(state, profile, action, request, limits)
            }
            "admin-backup-vault" if operation == "update" => {
                self.backup.vault.update(&request["options"])?;
                self.status(limits)
            }
            "admin-backup-vault" if operation == "delete" => {
                let name = request["options"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .into();
                self.backup.vault.execute(VaultRequest::Remove { name })?;
                self.status(limits)
            }
            _ => Err("Неизвестное действие с резервной копией".into()),
        }
    }

    fn restore(
        &self,
        state: &State,
        profile: BrowserProfileRequest<'_>,
        action: &str,
        request: &Value,
        limits: TransportLimits,
    ) -> Result<Value> {
        let stored = action == "admin-backup-vault";
        let preview =
            action == "preview-admin-backup" || (stored && request["operation"] == "preview");
        let backup = self
            .backup
            .with_limits(limits.backup_upload as u64, limits.backup_expanded as u64);
        let archive = if stored {
            backup.stored(&request["options"])?
        } else {
            backup.upload(&request["data"])?
        };
        self.apply_archive(state, profile, &backup, archive, preview)
    }

    fn apply_archive(
        &self,
        state: &State,
        profile: BrowserProfileRequest<'_>,
        backup: &Backup,
        archive: Archive,
        preview: bool,
    ) -> Result<Value> {
        state.settings.with_backup(!preview, |current| {
            state.access.backup(Some(profile), !preview, |reader, _| {
                backup.restore(archive, current, reader, &self.root, preview, |config| {
                    state.settings.validate_backup(config)
                })
            })
        })
    }

    fn create(
        &self,
        state: &State,
        profile: Option<BrowserProfileRequest<'_>>,
        scheduled: bool,
        limits: TransportLimits,
    ) -> Result<Value> {
        self.running.store(true, Ordering::Relaxed);
        let result = (|| {
            let snapshot = state.settings.with_backup(false, |_| {
                state.access.backup(profile, false, |reader, stamp| {
                    self.backup.snapshot(reader, stamp, NAME, VERSION)
                })
            })?;
            let mut result = self
                .backup
                .with_limits(limits.backup_upload as u64, limits.backup_expanded as u64)
                .publish(snapshot, scheduled)?;
            result["link"] = self
                .link(result["fileName"].as_str().expect("archive name"))
                .into();
            Ok(result)
        })();
        self.running.store(false, Ordering::Relaxed);
        result
    }

    pub(super) fn failed_schedule(&self) -> Option<String> {
        let policy = self
            .backup
            .vault
            .execute(VaultRequest::Policy { window: None })
            .ok()?;
        policy["lastError"].as_str().filter(|s| !s.is_empty())?;
        Some(
            policy["lastScheduledAt"]
                .as_str()
                .unwrap_or_default()
                .into(),
        )
    }

    fn status(&self, limits: TransportLimits) -> Result<Value> {
        let mut policy = self
            .backup
            .vault
            .execute(VaultRequest::Policy { window: None })?;
        let fields = policy.as_object_mut().expect("vault policy");
        let password_set = fields
            .remove("key")
            .and_then(|key| key.as_str().map(|key| !key.is_empty()))
            .unwrap_or(false);
        fields.remove("salt");
        fields.remove("version");
        let mut backups = self
            .backup
            .vault
            .execute(VaultRequest::List { scheduled: false })?;
        for row in backups.as_array_mut().expect("backup list") {
            let fields = row.as_object_mut().expect("backup entry");
            let modified = fields
                .remove("modifiedMs")
                .and_then(|value| value.as_i64())
                .unwrap_or_default();
            let date = OffsetDateTime::from_unix_timestamp_nanos(i128::from(modified) * 1_000_000)?
                .format(&Rfc3339)?;
            let link = self.link(fields["name"].as_str().expect("archive name"));
            fields.insert("createdAt".into(), date.into());
            fields.insert("link".into(), link.into());
        }
        policy["passwordSet"] = password_set.into();
        policy["running"] = self.running.load(Ordering::Relaxed).into();
        policy["timeZone"] = std::env::var("TZ")
            .unwrap_or_else(|_| {
                OffsetDateTime::now_local().map_or("UTC".into(), |date| date.offset().to_string())
            })
            .into();
        policy["uploadLimit"] = limits.backup_upload.into();
        policy["backups"] = backups;
        Ok(policy)
    }

    fn link(&self, name: &str) -> String {
        format!("{}{name}", self.route)
    }

    pub(super) async fn schedule(state: Arc<State>) {
        let mut retry_after = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if Instant::now() < retry_after {
                continue;
            }
            let server = state.clone();
            let result = tokio::task::spawn_blocking(move || {
                server
                    .backups
                    .tick(&server)
                    .map_err(|error| error.to_string())
            })
            .await;
            match result {
                Ok(Ok(())) => (),
                Ok(Err(_)) => {
                    log::error!(target: "inpx::backup", "Не удалось выполнить запланированное резервное копирование");
                    retry_after = Instant::now() + Duration::from_secs(3600);
                }
                Err(_) => {
                    log::error!(target: "inpx::backup", "Фоновая задача резервного копирования прервана")
                }
            }
        }
    }

    fn tick(&self, state: &State) -> Result<()> {
        let Ok(_operation) = self.operation.try_lock() else {
            return Ok(());
        };
        let now = OffsetDateTime::now_utc();
        let local = now.to_offset(UtcOffset::local_offset_at(now).unwrap_or(UtcOffset::UTC));
        let window = ScheduleWindow::at(local)?;
        let policy = self.backup.vault.execute(VaultRequest::Policy {
            window: Some(window),
        })?;
        if policy.is_null() {
            return Ok(());
        }
        if let Err(failure) = self.create(state, None, true, state.socket.limits()) {
            self.backup.vault.execute(VaultRequest::MarkFailed)?;
            return Err(failure);
        }
        self.backup.vault.execute(VaultRequest::MarkCreated {
            timestamp: OffsetDateTime::now_utc().format(&Rfc3339)?,
        })?;
        self.backup.vault.execute(VaultRequest::Rotate {
            keep: policy["keep"].as_u64().unwrap_or(7) as usize,
        })?;
        log::info!(target: "inpx::backup", "Запланированное резервное копирование завершено");
        state.diagnostics.log(
            state,
            "info",
            "backup",
            "Запланированное резервное копирование завершено",
        );
        Ok(())
    }

    pub(super) fn matches(&self, path: &str) -> bool {
        path.starts_with(&self.route)
    }

    pub(super) fn upload_route(&self, path: &str) -> Option<bool> {
        match path.strip_prefix(&self.route)? {
            "preview" => Some(true),
            "restore" => Some(false),
            _ => None,
        }
    }

    pub(super) async fn upload(
        &self,
        state: &Arc<State>,
        request: Request<Incoming>,
        admission: Admission,
        preview: bool,
    ) -> Response<Body> {
        self.handle_upload(state, request, admission, preview)
            .await
            .unwrap_or_else(|status| upload_error(status, upload_message(status)))
    }

    async fn handle_upload(
        &self,
        state: &Arc<State>,
        request: Request<Incoming>,
        admission: Admission,
        preview: bool,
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
            .filter(|boundary| !boundary.is_empty() && boundary.len() <= 70);
        let boundary = boundary
            .filter(|_| !headers.contains_key(header::CONTENT_ENCODING))
            .ok_or(StatusCode::UNSUPPORTED_MEDIA_TYPE)?;
        let limit = state.socket.limits().backup_upload as u64;
        let total_limit = limit + UPLOAD_OVERHEAD;
        if headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
            .is_some_and(|size| size > total_limit)
        {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        let _slot = self
            .upload_slot
            .try_acquire()
            .map_err(|_| StatusCode::CONFLICT)?;
        let busy = self.operation.try_lock().is_err();
        if busy {
            return Err(StatusCode::CONFLICT);
        }
        let backup = self.backup.clone();
        let file = tokio::task::spawn_blocking(move || backup.open_upload())
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let upload = receive_upload(&mut input, file, boundary, limit, total_limit);
        let result = tokio::time::timeout(UPLOAD_TIMEOUT, upload)
            .await
            .map_err(|_| StatusCode::REQUEST_TIMEOUT)?;
        let (file, options) = finish_multipart(&mut input, result).await?;
        if !preview && options["fingerprint"].as_str().is_none() {
            return Ok(upload_error(
                StatusCode::BAD_REQUEST,
                "Сначала проверьте резервную копию",
            ));
        }
        let state = state.clone();
        tokio::task::spawn_blocking(move || {
            let admission = state
                .request_access
                .current()
                .admit(&request, peer, Protocol::Http, ServiceRoute::Other)
                .map_err(|_| StatusCode::FORBIDDEN)?;
            let (browser, token) = upload_credentials(&state, request.headers(), &admission)?;
            let backups = &state.backups;
            let _operation = backups
                .operation
                .try_lock()
                .map_err(|_| StatusCode::CONFLICT)?;
            let profile = upload_profile(&admission, &browser, token);
            state
                .access
                .backup(Some(profile), false, |_, _| Ok(()))
                .map_err(|_| StatusCode::FORBIDDEN)?;
            let limits = state.socket.limits();
            let backup = backups
                .backup
                .with_limits(limits.backup_upload as u64, limits.backup_expanded as u64);
            if file
                .metadata()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
                .len()
                > backup.upload_limit
            {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            let result = backup.upload_file(file, &options).and_then(|archive| {
                backups.apply_archive(&state, profile, &backup, archive, preview)
            });
            Ok(match result {
                Ok(result) => upload_response(StatusCode::OK, result),
                Err(failure) => upload_error(StatusCode::BAD_REQUEST, &failure.to_string()),
            })
        })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    }

    pub(super) async fn serve(
        &self,
        state: &Arc<State>,
        request: Request<Incoming>,
        admission: Admission,
    ) -> Response<Body> {
        let head = request.method() == Method::HEAD;
        let name = request
            .uri()
            .path()
            .strip_prefix(&self.route)
            .unwrap_or_default()
            .to_owned();
        let conditions = request.headers().clone();
        let state = state.clone();
        let file = tokio::task::spawn_blocking(move || {
            state
                .access
                .require_http_admin(request.headers(), &admission)
                .map_err(|rejected| rejected.response().status())?;
            state
                .backups
                .backup
                .vault
                .archive_path(&name)
                .map(|path| (path, name))
                .map_err(|_| StatusCode::NOT_FOUND)
        })
        .await;
        let (path, name) = match file {
            Ok(Ok(file)) => file,
            Ok(Err(status)) => return private_error(status),
            Err(_) => return private_error(StatusCode::INTERNAL_SERVER_ERROR),
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(if name.ends_with(".enc") {
                "application/octet-stream"
            } else {
                "application/zip"
            }),
        );
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!("attachment; filename=\"{name}\""))
                .expect("validated archive name"),
        );
        standalone_access::private(&mut headers);
        let mut response = crate::download::send_local(path, headers, conditions, head).await;
        standalone_access::private(response.headers_mut());
        response
    }
}

pub(super) fn upload_credentials<'a>(
    state: &State,
    headers: &'a HeaderMap,
    admission: &Admission,
) -> std::result::Result<(String, &'a str), StatusCode> {
    if !state
        .access
        .http_library_allowed(headers, admission.cookie_port)
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let sessions = &state.access.sessions;
    let browser = sessions
        .existing_browser(headers, admission.cookie_port)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let csrf = headers
        .get("x-inpx-csrf-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !sessions.has_csrf(&browser, csrf) {
        return Err(StatusCode::FORBIDDEN);
    }
    let token = match headers.get("x-inpx-profile-token") {
        Some(value) => value.to_str().map_err(|_| StatusCode::BAD_REQUEST)?,
        None => "",
    };
    Ok((browser, token))
}

pub(super) fn upload_profile<'a>(
    admission: &'a Admission,
    browser: &'a str,
    token: &'a str,
) -> BrowserProfileRequest<'a> {
    BrowserProfileRequest {
        browser,
        token,
        admission,
        user: "",
    }
}

async fn receive_upload(
    input: &mut Incoming,
    file: File,
    boundary: String,
    limit: u64,
    total_limit: u64,
) -> std::result::Result<(File, Value), StatusCode> {
    let constraints = Constraints::new()
        .allowed_fields(vec!["file", "password", "fingerprint"])
        .size_limit(
            SizeLimit::new()
                .whole_stream(total_limit)
                .per_field(4096)
                .for_field("file", limit)
                .for_field("fingerprint", 64),
        );
    let mut upload = Multipart::with_constraints(input.into_data_stream(), boundary, constraints);
    let mut file = tokio::fs::File::from_std(file);
    let mut has_file = false;
    let mut options = json!({});
    while let Some(mut field) = upload.next_field().await.map_err(multipart_error)? {
        let name = field.name().ok_or(StatusCode::BAD_REQUEST)?.to_owned();
        if name == "file" {
            if has_file {
                return Err(StatusCode::BAD_REQUEST);
            }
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
            if options.get(&name).is_some() || field.file_name().is_some() {
                return Err(StatusCode::BAD_REQUEST);
            }
            let bytes = field.bytes().await.map_err(multipart_error)?;
            let value = std::str::from_utf8(&bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
            if name == "fingerprint"
                && (value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()))
            {
                return Err(StatusCode::BAD_REQUEST);
            }
            options[name] = value.into();
        }
    }
    if !has_file {
        return Err(StatusCode::BAD_REQUEST);
    }
    file.flush()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((file.into_std().await, options))
}

// A field can exceed its limit just before the multipart terminator arrives.
// Dropping the unread HTTP body can reset the connection before the client
// sees 413. Discard only a small tail, never write it to the staged file.
pub(super) async fn finish_multipart<T>(
    input: &mut Incoming,
    result: std::result::Result<T, StatusCode>,
) -> std::result::Result<T, StatusCode> {
    if matches!(result, Err(StatusCode::PAYLOAD_TOO_LARGE)) {
        let _ = tokio::time::timeout(Duration::from_millis(250), async {
            let mut remaining = 64_usize * 1024;
            while remaining > 0 {
                let Some(Ok(frame)) = input.frame().await else {
                    break;
                };
                if let Some(data) = frame.data_ref() {
                    remaining = remaining.saturating_sub(data.len());
                }
            }
        })
        .await;
    }
    result
}

pub(super) fn multipart_error(error: multer::Error) -> StatusCode {
    match error {
        multer::Error::FieldSizeExceeded { .. } | multer::Error::StreamSizeExceeded { .. } => {
            StatusCode::PAYLOAD_TOO_LARGE
        }
        _ => StatusCode::BAD_REQUEST,
    }
}

fn upload_message(status: StatusCode) -> &'static str {
    match status {
        StatusCode::UNAUTHORIZED => "Войдите в профиль администратора",
        StatusCode::FORBIDDEN => "Требуются права администратора и действующий токен CSRF",
        StatusCode::PAYLOAD_TOO_LARGE => "Превышен размер бэкапа",
        StatusCode::CONFLICT => "Выполняется другая операция с резервными копиями",
        StatusCode::REQUEST_TIMEOUT => "Истекло время загрузки бэкапа",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "Ожидается multipart/form-data",
        StatusCode::INTERNAL_SERVER_ERROR => "Не удалось обработать резервную копию",
        _ => "Некорректные данные резервной копии",
    }
}

pub(super) fn upload_error(status: StatusCode, message: &str) -> Response<Body> {
    upload_response(status, json!({"error":message}))
}

pub(super) fn upload_response(status: StatusCode, value: Value) -> Response<Body> {
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(body(value.to_string().into()))
        .expect("backup upload response");
    standalone_access::private(response.headers_mut());
    response
}

fn private_error(status: StatusCode) -> Response<Body> {
    let mut response = error(status);
    standalone_access::private(response.headers_mut());
    response
}
