use std::io::{self, IoSlice};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use hyper::{Request, Response, StatusCode, body::Incoming, header};
use hyper_util::rt::TokioIo;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{
    Semaphore,
    broadcast::{Receiver, error::RecvError},
    mpsc,
};
use tokio::task::JoinSet;
use tokio::time::{Sleep, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::protocol::{
    CloseFrame, Role, WebSocketConfig, frame::coding::CloseCode,
};
use tokio_tungstenite::tungstenite::{Error, Message};

use super::discovery::{ExternalDiscovery, ExternalOptions, limit as discovery_limit};
use super::events::{Change, Event, Subscription};
use super::{NAME, State, VERSION};
use crate::http::{Body, error};
use crate::request_access::{Admission, BrowserConnection};
use crate::standalone_access::{
    BLOCKED_PROFILE, BrowserAccess, BrowserLogin, BrowserProfileRequest, PROXY_SCOPE, Rejection,
    profile_scope,
};
use crate::standalone_library::Admission as LibraryAdmission;
use inpx_catalog::genre_filter::{GenreFilter, GenreFilterMode, RESTRICTED_BOOK_ERROR};
use inpx_catalog::reader_state::shared_discovery;
use inpx_catalog::reader_state::{apply_metadata_override, apply_search_metadata};

const IDLE: Duration = Duration::from_secs(5 * 60);
const WRITE_STALL_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_SEND_DURATION: Duration = Duration::from_secs(600);
const CONNECTION_REQUESTS: usize = 8;
const MIB: usize = 1024 * 1024;

pub(super) struct Socket {
    root: String,
    route: String,
    web_config: Map<String, Value>,
    limits: std::sync::RwLock<TransportLimits>,
    jobs: Arc<Semaphore>,
    large_requests: Arc<Semaphore>,
    pub(super) previews: Arc<super::resources::AdmissionSlots>,
    external: ExternalDiscovery,
}

#[derive(Clone, Copy)]
pub(super) struct TransportLimits {
    pub(super) message: usize,
    pub(super) import: usize,
    pub(super) backup_upload: usize,
    pub(super) backup_expanded: usize,
}

impl TransportLimits {
    pub(super) fn new(config: &Value) -> Self {
        let limit = |key: &str, env: &str, default, max| {
            let value = std::env::var(env).ok().map(Value::from);
            megabytes(value.as_ref().unwrap_or(&config[key]), default, max)
        };
        Self {
            message: limit("wsMessageLimitMb", "INPX_WS_MESSAGE_LIMIT_MB", 1, 16),
            import: limit("importLimitMb", "INPX_IMPORT_LIMIT_MB", 16, 64),
            backup_upload: limit(
                "backupUploadLimitMb",
                "INPX_BACKUP_UPLOAD_LIMIT_MB",
                32,
                128,
            ),
            backup_expanded: limit(
                "backupExpandedLimitMb",
                "INPX_BACKUP_EXPANDED_LIMIT_MB",
                64,
                256,
            ),
        }
    }

    fn clamp_to(self, connection: Self) -> Self {
        Self {
            message: self.message.min(connection.message),
            import: self.import.min(connection.import),
            backup_upload: self.backup_upload.min(connection.backup_upload),
            backup_expanded: self.backup_expanded.min(connection.backup_expanded),
        }
    }

    fn backup_request_size(self) -> usize {
        self.backup_upload.div_ceil(3) * 4 + 65536
    }

    fn frame_size(self) -> usize {
        self.message
            .max(6 * MIB)
            .max(self.import + 65536)
            .max(self.backup_request_size())
    }
}

impl Socket {
    pub(super) fn new(
        root: &str,
        config: &Value,
        data: &Path,
        conversion_formats: &[&str],
        free_access: bool,
        tts_enabled: bool,
        archive_slots: usize,
    ) -> Self {
        let root = root.trim_end_matches('/');
        let mut web_config = Map::new();
        for key in [
            "latestVersion",
            "latestReleaseLink",
            "bookReadLink",
            "updateChannel",
            "installMode",
        ] {
            if let Some(value) = config.get(key) {
                web_config.insert(key.into(), value.clone());
            }
        }
        let mut ui = json!({
            "limit":20,"downloadAsZip":false,"showCounts":true,"showRates":true,"showInfo":true,
            "showGenres":true,"bookCardView":"cards","showDates":false,"showDeleted":false,"abCacheEnabled":true,
            "langDefault":"","showJson":false,"showNewReleaseAvailable":true,"darkTheme":false,
        });
        if let Some(configured) = config["uiDefaults"].as_object() {
            ui.as_object_mut()
                .expect("default UI object")
                .extend(configured.clone());
        }
        web_config.insert("uiDefaults".into(), ui);
        let mut discovery = config["discovery"].as_object().cloned().unwrap_or_default();
        for (name, key) in [
            ("INPX_DISCOVERY_LIMIT", "shelfLimit"),
            ("INPX_DISCOVERY_EXTERNAL_SOURCE", "externalSource"),
            ("INPX_DISCOVERY_EXTERNAL_NAME", "externalName"),
            ("INPX_DISCOVERY_EXTERNAL_URL", "externalUrl"),
            ("INPX_DISCOVERY_EXTERNAL_LIMIT", "externalLimit"),
            ("INPX_DISCOVERY_EXTERNAL_TTL_MINUTES", "externalTtlMinutes"),
        ] {
            if let Ok(value) = std::env::var(name) {
                discovery.insert(key.into(), value.into());
            }
        }
        web_config.extend(json!({
            "name":NAME,"version":VERSION,"branch":"production","dbVersion":"15",
            "rootPathStatic":root,"freeAccess":free_access,
            "clientApi":{"version":1,"features":["resumeSession","readerEvents","readingGoals","mobileHome","cancelAudio","bookSearchFormats","libraryFollowNews","notificationInbox","overviewPinnedShelves","overviewShelfLayout","uiPreferences","overviewRecommendations","separateExternalDiscovery","catalogSuggest","catalogRandomBook","adminDashboard","adminBackupHttpUpload","adminBookUploadHttp","shareLinks","readerBookHttp","readerLazyImages"]},
            "libraryProtocol":{"version":1,"features":["metadata","ratings"]},
            "opdsRoot":config["opds"]["root"].as_str().unwrap_or("/opds"),
            "extendedSearch":config["extendedSearch"]!=false,
            "conversionEnabled":!conversion_formats.is_empty(),"conversionFormats":conversion_formats,
            "onlineReaderEnabled":config["onlineReaderEnabled"]!=false,
            "epubReaderEnabled":config["onlineReaderEnabled"]!=false,
            "scanReaderEnabled":config["onlineReaderEnabled"]!=false,
            "ebookReaderEnabled":config["onlineReaderEnabled"]!=false && matches!(&config["remoteLib"], Value::Null | Value::Bool(false)),
            "canRememberProfileDevice":false,
            "discovery":discovery,
            "ttsEnabled":tts_enabled,
            "telegramShareEnabled":false,"emailShareEnabled":false,
        }).as_object().expect("web configuration").clone());
        Self {
            root: root.into(),
            route: format!("{root}/ws"),
            web_config,
            limits: std::sync::RwLock::new(TransportLimits::new(config)),
            jobs: Arc::new(Semaphore::new(64)),
            large_requests: Arc::new(Semaphore::new(2)),
            previews: super::resources::AdmissionSlots::new(archive_slots),
            external: ExternalDiscovery::new(data),
        }
    }

    pub(super) fn limits(&self) -> TransportLimits {
        *self.limits.read().expect("transport limits")
    }

    pub(super) fn configure_limits(&self, config: &Value) {
        *self.limits.write().expect("transport limits") = TransportLimits::new(config);
    }

    pub(super) fn document(&self, path: &str) -> bool {
        path == self.root || path.strip_suffix('/') == Some(self.root.as_str())
    }

    pub(super) fn matches(&self, path: &str) -> bool {
        self.document(path)
            || matches!(path, "/" | "/ws" | "/ws/")
            || path.trim_end_matches('/') == self.route
    }

    pub(super) fn background_route<'a>(&self, path: &'a str) -> Option<(&'a str, &'a str)> {
        path.strip_prefix(&self.root)?
            .strip_prefix("/reader-background/")?
            .split_once('/')
            .filter(|(owner, name)| !owner.is_empty() && !name.contains('/'))
    }

    pub(super) fn profile_login_route(&self, path: &str) -> bool {
        path.strip_prefix(&self.root) == Some("/api/profile/login")
    }

    pub(super) fn reader_book_route(&self, path: &str) -> bool {
        path.strip_prefix(&self.root) == Some("/reader-book")
    }

    pub(super) fn root(&self) -> &str {
        &self.root
    }

    pub(super) fn upgrade(
        &self,
        mut request: Request<Incoming>,
        state: Arc<State>,
        admission: Admission,
        peer: std::net::IpAddr,
        proxy_revision: u64,
    ) -> Response<Body> {
        let mut response = crate::websocket::public_reply(&request);
        if response.status() != StatusCode::SWITCHING_PROTOCOLS {
            return response;
        }
        let Ok(session) = state.access.sessions.open(request.headers(), &admission) else {
            return error(StatusCode::SERVICE_UNAVAILABLE);
        };
        if let Some(cookie) = session.cookie {
            response.headers_mut().append(header::SET_COOKIE, cookie);
        }
        let upgrade = hyper::upgrade::on(&mut request);
        let mut handshake = Request::new(());
        *handshake.uri_mut() = request.uri().clone();
        *handshake.method_mut() = request.method().clone();
        *handshake.headers_mut() = request.headers().clone();
        let access = Arc::new(BrowserConnection {
            admission: Arc::new(admission),
            peer,
            request: handshake,
            proxy_revision,
        });
        tokio::spawn(async move {
            if let Ok(client) = upgrade.await {
                run(TokioIo::new(client), state, session.id, access).await;
            }
        });
        response
    }

    fn dispatch(
        &self,
        state: &Arc<State>,
        browser: &str,
        connection_access: &BrowserConnection,
        context: DispatchContext<'_>,
        mut request: Value,
        subscription: &mut Change,
    ) -> Value {
        let admission = &connection_access.admission;
        let peer = admission.client;
        let connection = context.connection;
        if let (Some(activity), Some(id)) = (&state.metrics.activity, connection) {
            activity.seen(id, None);
        }
        let explicit_token = request.get("accessToken").and_then(Value::as_str);
        let effective_token = match explicit_token {
            Some(token) => token.to_owned(),
            None if request["action"].is_string() => state.access.sessions.ebook_access(browser),
            None => String::new(),
        };
        match state.access.library.admit(peer, &effective_token) {
            Ok(LibraryAdmission::Allowed) => {
                if state.access.library.protected()
                    && let Some(token) = explicit_token.filter(|token| !token.is_empty())
                {
                    state.access.sessions.set_ebook_access(browser, Some(token));
                }
            }
            Ok(LibraryAdmission::Challenge(salt)) => {
                return json!({"error":"need_access_token","salt":salt});
            }
            Ok(LibraryAdmission::RateLimited(retry)) => {
                return login_response(BrowserLogin::RateLimited(retry));
            }
            Err(_) => {
                log::error!(target: "inpx::auth", "Хранилище сеансов доступа недоступно");
                return fault("Хранилище сеансов доступа недоступно");
            }
        }
        let Some(action) = request["action"].as_str().map(str::to_owned) else {
            return fault("Некорректный запрос WebSocket");
        };
        let _timing = state.diagnostics.request(&action);
        // A progress write may replace reading-lists.json while we wait for the reader.
        // Resolve the session, genre restrictions and snapshot against the same revision.
        let catalogue_reader = match action.as_str() {
            "catalog-entity" | "catalog-random-book" => match state.access.catalogue_reader() {
                Ok(reader) => Some(reader),
                Err(error) => return fault(&error.to_string()),
            },
            _ => None,
        };
        let access =
            match state
                .access
                .browser(browser, text(&request, "profileAccessToken"), admission)
            {
                Ok(access) => access,
                Err(Rejection::Unauthorized) => {
                    return fault("bad_csrf_token");
                }
                Err(Rejection::Blocked) => return fault(BLOCKED_PROFILE),
                Err(_) => return fault("Хранилище профилей недоступно"),
            };
        if let (Some(activity), Some(id)) = (&state.metrics.activity, connection) {
            activity.seen(id, access.owner.as_deref());
        }
        let is_mutation = matches!(
            action.as_str(),
            "login-user-profile"
                | "resume-user-profile"
                | "logout-user-profile"
                | "logout"
                | "update-reader-progress"
                | "prepare-reader-audio"
                | "preview-reader-voice"
                | "cancel-reader-audio"
                | "update-audio-position"
                | "prepare-batch-download"
                | "send-book-telegram"
                | "send-book-email"
                | "telegram-bot-account"
                | "update-admin-integrations"
                | "test-admin-integration"
                | "update-admin-opds"
                | "update-admin-access"
                | "update-admin-runtime"
                | "update-admin-library-sources"
                | "admin-diagnose-library-source"
                | "set-admin-resource-profile"
                | "set-admin-isbn-threads"
                | "update-admin-cache"
                | "admin-clean-cache"
                | "admin-clean-broken-covers"
                | "admin-rebuild-cover"
                | "import-admin-settings"
                | "create-admin-backup"
                | "preview-admin-backup"
                | "import-admin-backup"
                | "admin-backup-vault"
                | "probe-library-sources"
                | "start-library-audit"
                | "cancel-library-audit"
                | "start-admin-benchmark"
                | "cancel-admin-benchmark"
                | "update-admin-event-log"
                | "add-admin-test-event"
                | "relink-reader-book"
                | "delete-reader-progress"
                | "forget-hidden-book"
                | "clear-reader-progress"
                | "update-reader-preferences"
                | "update-ui-preferences"
                | "subscribe-client-events"
                | "profile-totp-enrollment"
                | "profile-totp"
                | "reset-user-profile-totp"
                | "set-user-profile-totp-required"
                | "set-profile-auth-policy"
                | "create-user-profile"
                | "update-user-profile"
                | "set-user-genre-filter"
                | "save-genre-filter-preset"
                | "delete-genre-filter-preset"
                | "set-user-profile-blocked"
                | "delete-user-profile"
                | "import-reading-lists"
                | "add-reader-bookmark"
                | "update-reader-bookmark"
                | "delete-reader-bookmark"
                | "change-library-follow"
                | "change-notifications"
                | "update-discovery-preferences"
                | "record-discovery-events"
                | "library-activity"
                | "reading-goals"
                | "update-shared-discovery-config"
                | "update-book-metadata"
                | "start-isbn-index"
                | "cancel-isbn-index"
                | "admin-reindex"
                | "kosync-settings"
                | "create-share-link"
                | "revoke-share-link"
        ) || shelf_mutation(&action);
        if is_mutation
            && !state
                .access
                .sessions
                .has_csrf(browser, text(&request, "csrfToken"))
        {
            return fault("bad_csrf_token");
        }
        let bootstrap = matches!(
            action.as_str(),
            "get-config"
                | "get-worker-state"
                | "test"
                | "login-user-profile"
                | "profile-totp-enrollment"
                | "resume-user-profile"
                | "logout-user-profile"
                | "logout"
        );
        let password = if matches!(action.as_str(), "login-user-profile" | "kosync-settings") {
            take_text(&mut request, "password")
        } else {
            String::new()
        };
        let requested = text(&request, "userId").trim();
        let profile_request = BrowserProfileRequest {
            browser,
            token: text(&request, "profileAccessToken"),
            user: requested,
            admission,
        };
        let permitted_scope = access.users.iter().any(|profile| {
            access.owner.as_deref() == Some(profile.id.as_str())
                && profile_scope(profile, requested)
        });
        let admin = permitted_scope
            && access
                .users
                .iter()
                .any(|user| user.is_admin && access.owner.as_deref() == Some(user.id.as_str()));
        if access.bound
            && (action == "login-user-profile"
                || !permitted_scope
                    && !matches!(
                        action.as_str(),
                        "get-config" | "get-user-profiles" | "logout-user-profile"
                    ))
        {
            return fault(PROXY_SCOPE);
        }
        if !access.bound && access.required && !bootstrap && !permitted_scope {
            return fault("need_profile_login");
        }
        let restriction = select_content_profile(&access, requested)
            .map(|profile| profile.genre_filter.clone())
            .unwrap_or_default();
        let response = match action.as_str() {
            _ if let Some(reader) = catalogue_reader => {
                let read = || {
                    let reading = reader.snapshot(&access, permitted_scope)?;
                    let catalogue = state.index.catalogue.read().expect("open catalogue");
                    let catalogue = catalogue
                        .as_ref()
                        .ok_or("Каталог недоступен. Перезапустите сервер.")?;
                    let options = &request["options"];
                    if action == "catalog-entity" {
                        catalogue.browser_entity_restricted(options, &reading, &restriction)
                    } else {
                        catalogue.browser_random_book_restricted(options, &reading, &restriction)
                    }
                };
                read().unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "test" => json!({"message":format!("{NAME} project is awesome")}),
            "get-config" => {
                let config = self.config(state, &access, requested, connection_access, &request);
                // Another device can publish a profile between authorization and reading
                // its details. Refresh the whole authorization snapshot before retrying.
                if config["profileAuthorized"] == true
                    && config["currentUserProfile"]["uiPreferences"].is_null()
                    && state.access.profile_changed(&access)
                {
                    match state
                        .access
                        .browser(browser, profile_request.token, admission)
                    {
                        Ok(fresh) => {
                            self.config(state, &fresh, requested, connection_access, &request)
                        }
                        Err(Rejection::Blocked) => fault(BLOCKED_PROFILE),
                        Err(_) => fault("need_profile_login"),
                    }
                } else {
                    config
                }
            }
            "get-app-connection" => super::app_connection::options(state, connection_access),
            "get-worker-state" => worker_state(state, &access, text(&request, "workerId")),
            "get-user-profiles" => profiles(&access, requested),
            "subscribe-client-events" => {
                if permitted_scope && !access.token.is_empty() && request["enabled"] != false {
                    *subscription = Change::Subscribe(Subscription {
                        owner: access.owner.as_deref().unwrap_or_default().into(),
                        token: access.token.clone(),
                        library_token: effective_token.clone(),
                    });
                    json!({"enabled":true})
                } else {
                    *subscription = Change::Clear;
                    if request["enabled"] != false
                        && let Err(error) = state
                            .access
                            .with_profile(profile_request, |_, _, _| Ok(Value::Null))
                    {
                        return fault(&error.to_string());
                    }
                    json!({"enabled":false})
                }
            }
            "get-inpx-file" => state
                .exchange
                .inpx(
                    text(&request, "inpxFileHash"),
                    &state.index.sources(),
                    &restriction,
                )
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "get-author-info" => {
                let id = request["authorId"]
                    .as_u64()
                    .and_then(|value| value.try_into().ok())
                    .or_else(|| text(&request, "authorId").parse().ok());
                state
                    .exchange
                    .author(state, text(&request, "author"), id)
                    .unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "library-activity" if request["operation"] == "refresh" => state
                .access
                .with_personal_profile(profile_request, |_, owner, _| Ok(owner.to_owned()))
                .and_then(|owner| state.refresh_collections(Some(&owner)))
                .map(|_| json!({"success":true}))
                .unwrap_or_else(|e| fault(&e.to_string())),
            "library-activity"
                if matches!(
                    text(&request, "operation"),
                    "history" | "series" | "annual" | "collections"
                ) =>
            {
                state
                    .access
                    .with_personal_profile(profile_request, |store, owner, stamp| {
                        store.activity_view(stamp, owner, text(&request, "operation"))
                    })
                    .and_then(|view| {
                        let catalogue = state.index.catalogue.read().expect("open catalogue");
                        view.render(catalogue.as_ref().ok_or("Каталог недоступен")?, &request)
                    })
                    .unwrap_or_else(|e| fault(&e.to_string()))
            }
            "library-activity" => state
                .access
                .with_personal_profile(profile_request, |store, owner, stamp| {
                    let catalogue = state.index.catalogue.read().expect("open catalogue");
                    store.change_library_activity(
                        stamp,
                        owner,
                        catalogue.as_ref().ok_or("Каталог недоступен")?,
                        &request,
                    )
                })
                .unwrap_or_else(|e| fault(&e.to_string())),
            "get-editions" => {
                let result = {
                    let catalogue = state.index.catalogue.read().expect("open catalogue");
                    catalogue
                        .as_ref()
                        .ok_or_else(|| "Каталог недоступен".into())
                        .and_then(|cat| cat.editions(text(&request, "bookUid"), &restriction))
                };
                match result {
                    Ok(items) => state
                        .access
                        .with_profile(profile_request, |store, owner, stamp| {
                            store.edition_progress(owner, stamp, &items)
                        })
                        .unwrap_or(items),
                    Err(e) => fault(&e.to_string()),
                }
            }
            "external-reviews" => super::reviews::lookup(state, &request, &restriction)
                .unwrap_or_else(|e| fault(&e.to_string())),
            "get-book-reviews" => state
                .exchange
                .reviews(state, text(&request, "bookUid"), &restriction)
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "get-rating-index-status" => super::exchange::Exchange::rating_status(state),
            "prepare-batch-download" => state
                .batch
                .prepare(
                    state,
                    profile_request,
                    &request["selection"],
                    context.batch_progress,
                )
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "send-book-telegram" | "send-book-email" => state
                .delivery
                .send(
                    state,
                    profile_request,
                    &request,
                    action == "send-book-telegram",
                )
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "telegram-bot-account" => state
                .delivery
                .telegram()
                .account(
                    state,
                    profile_request,
                    text(&request, "operation"),
                    &request["options"],
                )
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "admin-telegram-bot-status" => {
                if !permitted_scope {
                    return fault("need_profile_login");
                }
                if !admin {
                    return fault("Требуются права администратора");
                }
                json!({"telegramBotStatus":state.delivery.telegram().status()})
            }
            "create-admin-backup"
            | "preview-admin-backup"
            | "import-admin-backup"
            | "admin-backup-vault" => {
                if !admin {
                    return fault("Требуются права администратора");
                }
                state
                    .backups
                    .dispatch(state, profile_request, &action, &request, context.limits)
                    .unwrap_or_else(|error| fault(&error.to_string()))
            }
            "probe-library-sources"
            | "start-library-audit"
            | "cancel-library-audit"
            | "get-admin-dashboard"
            | "get-admin-dashboard-metrics"
            | "get-admin-performance"
            | "start-admin-benchmark"
            | "cancel-admin-benchmark"
            | "get-admin-events"
            | "update-admin-event-log"
            | "add-admin-test-event" => {
                if !admin {
                    return fault("Требуются права администратора");
                }
                let owner = BrowserProfileRequest {
                    token: &access.token,
                    user: access.owner.as_deref().unwrap_or(requested),
                    ..profile_request
                };
                state
                    .diagnostics
                    .dispatch(state, owner, &access, &action, &request)
                    .unwrap_or_else(|error| fault(&error.to_string()))
            }
            "update-admin-integrations"
            | "test-admin-integration"
            | "update-admin-opds"
            | "update-admin-access"
            | "update-admin-runtime"
            | "update-admin-library-sources"
            | "admin-diagnose-library-source"
            | "set-admin-resource-profile"
            | "set-admin-isbn-threads"
            | "update-admin-cache"
            | "admin-clean-cache"
            | "admin-clean-broken-covers"
            | "admin-rebuild-cover"
            | "export-admin-settings"
            | "import-admin-settings" => {
                if !permitted_scope {
                    return fault("need_profile_login");
                }
                if !admin {
                    return fault("Требуются права администратора");
                }
                state
                    .settings
                    .dispatch(
                        state,
                        &action,
                        &request,
                        context.limits.import,
                        connection_access,
                    )
                    .unwrap_or_else(|error| fault(&error.to_string()))
            }
            "get-library-metadata" => state
                .exchange
                .metadata(state, &request, &restriction)
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "start-isbn-index" | "cancel-isbn-index" => {
                if !permitted_scope {
                    return fault("need_profile_login");
                }
                if !admin {
                    return fault("Требуются права администратора");
                }
                let result = if action == "start-isbn-index" {
                    super::isbn::start(state, request["options"]["force"] == true)
                } else {
                    state.index.isbn.cancel();
                    super::isbn::status(state)
                };
                result.unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "get-background-tasks" => {
                let owner = match state
                    .access
                    .with_personal_profile(profile_request, |_, owner, _| Ok(owner.to_owned()))
                {
                    Ok(owner) => owner,
                    Err(error) => return fault(&error.to_string()),
                };
                super::tasks::snapshot(state, &owner, admin)
                    .unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "get-discovery-shelves" => self
                .discovery(state, profile_request, &request, admin, &restriction)
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "update-discovery-preferences"
            | "record-discovery-events"
            | "update-shared-discovery-config" => state
                .access
                .with_personal_profile(profile_request, |store, owner, stamp| {
                    store.discovery_request(owner, stamp, &action, &request)
                })
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "update-book-metadata" => state
                .access
                .with_personal_profile(profile_request, |store, owner, stamp| {
                    store.update_book_metadata(
                        owner,
                        stamp,
                        text(&request, "bookUid"),
                        &request["metadata"],
                    )
                })
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "list-share-links" => {
                let include_all = admin && request["all"] == true;
                state
                    .access
                    .with_personal_profile(profile_request, |_, owner, _| {
                        state.share.list(owner, admin, include_all, &self.root)
                    })
                    .unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "create-share-link" => state
                .access
                .with_personal_profile(profile_request, |store, owner, stamp| {
                    state
                        .share
                        .create(state, store, owner, stamp, &restriction, &request)
                })
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "revoke-share-link" => state
                .access
                .with_personal_profile(profile_request, |_, owner, _| {
                    state.share.revoke(owner, admin, text(&request, "linkId"))
                })
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "admin-reindex" => {
                let Some(profile) = access.users.iter().find(|profile| {
                    access.owner.as_deref() == Some(profile.id.as_str())
                        && (requested.is_empty()
                            || requested == profile.id
                            || requested == profile.login)
                }) else {
                    return fault("need_profile_login");
                };
                if !profile.is_admin {
                    return fault("Только администратор может управлять профилями");
                }
                state
                    .reindex()
                    .unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "login-user-profile" => {
                let login = text(&request, "login").to_owned();
                let otp = take_text(&mut request, "otp");
                if login.len() > 100 || password.len() > 4096 || otp.len() > 64 {
                    return fault("INPX_INVALID_PROFILE_CREDENTIALS");
                }
                let result = state
                    .access
                    .login(browser, admission, &login, password, otp, None);
                if let (Some(activity), BrowserLogin::Accepted { user, .. }) =
                    (&state.metrics.activity, &result)
                {
                    activity.login(user);
                    if let Some(id) = connection {
                        activity.seen(id, Some(user));
                    }
                }
                login_response(result)
            }
            "profile-totp-enrollment"
            | "profile-totp"
            | "reset-user-profile-totp"
            | "set-user-profile-totp-required"
            | "set-profile-auth-policy"
            | "create-user-profile"
            | "update-user-profile"
            | "set-user-genre-filter"
            | "save-genre-filter-preset"
            | "delete-genre-filter-preset"
            | "set-user-profile-blocked"
            | "delete-user-profile" => state
                .access
                .profile_command(profile_request, &self.root, &action, &request)
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "resume-user-profile" => {
                let Some(owner) = access
                    .owner
                    .as_deref()
                    .filter(|owner| access.bound || requested.is_empty() || requested == *owner)
                else {
                    return fault("need_profile_login");
                };
                if !access.bound {
                    state.access.sessions.resume(browser, &access.token);
                }
                json!({"userId":owner,"profileAccessToken":access.token})
            }
            "logout-user-profile" => {
                *subscription = Change::Clear;
                if access.bound {
                    state.access.sessions.clear_proxy(browser);
                } else {
                    state
                        .access
                        .sessions
                        .logout(browser, text(&request, "profileAccessToken"));
                }
                if let (Some(activity), Some(id)) = (&state.metrics.activity, connection) {
                    activity.seen(id, None);
                }
                json!({"success":true})
            }
            "logout" => {
                *subscription = Change::Clear;
                let stored = state.access.sessions.ebook_access(browser);
                state.access.sessions.set_ebook_access(browser, None);
                let supplied = text(&request, "accessToken");
                let mut outcome = state.access.library.logout(supplied);
                if outcome.is_ok() && !stored.is_empty() && stored != supplied {
                    outcome = state.access.library.logout(&stored);
                }
                outcome
                    .map(|()| json!({"success":true}))
                    .unwrap_or_else(|error| {
                        log::error!(target: "inpx::auth", "Не удалось отозвать сеанс доступа: {error}");
                        fault("Хранилище сеансов доступа недоступно")
                    })
            }
            "kosync-settings" => {
                let operation = request
                    .get("operation")
                    .map_or("status", |value| value.as_str().unwrap_or_default());
                match state
                    .access
                    .kosync_settings(profile_request, peer, operation, password)
                {
                    Ok(mut result) => {
                        if result.get("error").is_none() {
                            result["path"] = state.kosync.root.as_str().into();
                        }
                        result
                    }
                    Err(error) if error.to_string() == "INPX_INVALID_PROFILE_CREDENTIALS" => {
                        json!({"error":"Неверный пароль INPX Web","errorCode":"INPX_INVALID_PROFILE_CREDENTIALS"})
                    }
                    Err(error) => fault(&error.to_string()),
                }
            }
            "get-reader-state" | "update-reader-progress" => {
                let default_patch = json!({});
                let patch = (action == "update-reader-progress")
                    .then(|| request.get("progress").unwrap_or(&default_patch));
                let uid = text(&request, "bookUid");
                let book = if patch.is_some() && !uid.trim().is_empty() {
                    let catalogue = state.index.catalogue.read().expect("open catalogue");
                    catalogue
                        .as_ref()
                        .and_then(|cat| cat.browser_book(uid.trim()).ok().flatten())
                } else {
                    None
                };
                state
                    .access
                    .with_profile(profile_request, |store, owner, stamp| {
                        store.request_with_book(owner, stamp, uid, patch, book.as_ref())
                    })
                    .unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "prepare-reader-audio"
            | "get-reader-audio-plan"
            | "get-reader-audio-status"
            | "preview-reader-voice"
            | "cancel-reader-audio" => {
                let owner = match state
                    .access
                    .with_profile(profile_request, |_, owner, _| Ok(owner.into()))
                {
                    Ok(owner) => owner,
                    Err(error) => return fault(&error.to_string()),
                };
                if restriction.is_active()
                    && matches!(
                        action.as_str(),
                        "prepare-reader-audio" | "get-reader-audio-plan"
                    )
                {
                    let uid = text(&request, "bookUid");
                    if !uid.is_empty() {
                        match crate::standalone_download::load_book(&state.index.catalogue, uid) {
                            Ok(Some(book)) if !restriction.allows_book_genres(&book.genre) => {
                                return fault(RESTRICTED_BOOK_ERROR);
                            }
                            Ok(_) => (),
                            Err(failure) => return fault(&failure.to_string()),
                        }
                    }
                }
                state
                    .speech
                    .request(state, owner.as_str().unwrap_or_default(), &request)
                    .unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "get-audio-position" | "update-audio-position" => {
                let patch = (action == "update-audio-position").then_some(&request["progress"]);
                state
                    .access
                    .with_profile(profile_request, |store, owner, stamp| {
                        store.audio_position(
                            owner,
                            stamp,
                            text(&request, "bookUid"),
                            text(&request, "variant"),
                            patch,
                        )
                    })
                    .unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "search-reader-replacement" => {
                if let Err(error) = state
                    .access
                    .with_profile(profile_request, |_, _, _| Ok(Value::Null))
                {
                    return fault(&error.to_string());
                }
                let title = truncate(text(&request, "title").trim(), 200);
                let author = truncate(text(&request, "author").trim(), 200);
                let requested_ext = text(&request, "ext").trim().to_lowercase();
                let ext_filter = if requested_ext.is_empty() {
                    "fb2,epub"
                } else if requested_ext == "fb2" || requested_ext == "epub" {
                    requested_ext.as_str()
                } else {
                    return fault("Выберите формат FB2 или EPUB");
                };
                if title.is_empty() && author.is_empty() {
                    return fault("Укажите название или автора");
                }
                self.catalogue(
                    state,
                    "bookSearch",
                    &json!({
                        "query":{"title":title,"author":author,"ext":ext_filter,"del":"0","limit":20,"offset":0}
                    }),
                    &restriction,
                )
            }
            "relink-reader-book" => state
                .access
                .with_profile(profile_request, |store, owner, stamp| {
                    let source = text(&request, "bookUid").trim();
                    let target = text(&request, "replacementBookUid").trim();
                    let catalogue = state.index.catalogue.read().expect("open catalogue");
                    let catalogue = catalogue
                        .as_ref()
                        .ok_or("Каталог недоступен. Перезапустите сервер.")?;
                    if catalogue.browser_book(source)?.is_some() {
                        return Err("Исходная книга доступна. Перенос не требуется".into());
                    }
                    let Some(row) = catalogue.browser_book(target)? else {
                        return Err("Выберите доступную книгу в формате FB2 или EPUB".into());
                    };
                    if !restriction.allows_book_value(&row) {
                        return Err(RESTRICTED_BOOK_ERROR.into());
                    }
                    let ext = text(&row, "ext");
                    if !ext.eq_ignore_ascii_case("fb2") && !ext.eq_ignore_ascii_case("epub") {
                        return Err("Выберите доступную книгу в формате FB2 или EPUB".into());
                    }
                    store.relink_progress_with_meta(
                        owner,
                        stamp,
                        source,
                        target,
                        &request["baseRevision"],
                        Some(&row),
                    )
                })
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "delete-reader-progress" | "forget-hidden-book" | "clear-reader-progress" => state
                .access
                .with_profile(profile_request, |store, owner, stamp| {
                    let uid =
                        (action != "clear-reader-progress").then(|| text(&request, "bookUid"));
                    store.delete_progress(
                        owner,
                        stamp,
                        uid,
                        (action == "forget-hidden-book").then_some(&request),
                    )
                })
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "update-ui-preferences" => {
                let save = || {
                    state
                        .access
                        .with_personal_profile(profile_request, |store, owner, stamp| {
                            store.update_ui_preferences(
                                owner,
                                stamp,
                                &request["preferences"],
                                request["initialize"] == true,
                            )
                        })
                };
                let mut result = save();
                if result.is_err() && state.access.profile_changed(&access) {
                    result = save();
                }
                result.unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "update-reader-preferences" | "export-reading-lists" | "import-reading-lists" => state
                .access
                .with_profile(profile_request, |store, owner, stamp| {
                    match action.as_str() {
                        "update-reader-preferences" => store.update_preferences(
                            owner,
                            stamp,
                            &request["preferences"],
                            &self.root,
                        ),
                        "export-reading-lists" => store.export_reading_lists(owner, stamp),
                        _ => store.import_reading_lists(
                            owner,
                            stamp,
                            &request["data"],
                            &self.root,
                            context.limits.import,
                        ),
                    }
                })
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "add-reader-bookmark" | "update-reader-bookmark" | "delete-reader-bookmark" => state
                .access
                .with_profile(profile_request, |store, owner, stamp| {
                    store.bookmark_request(owner, stamp, &action, &request)
                })
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            "reading-goals" => {
                let op = request["operation"].as_str().unwrap_or("get");
                let fetched_years = if op == "get"
                    && let Some(_permit) = self.previews.try_take()
                {
                    let mut candidates = Vec::new();
                    let lookup = state.access.with_personal_profile(
                        profile_request,
                        |store, owner, stamp| {
                            let catalogue = state.index.catalogue.read().expect("open catalogue");
                            if let Some(catalogue) = catalogue.as_ref() {
                                candidates =
                                    store.reading_goals_year_candidates(owner, stamp, catalogue)?;
                            }
                            Ok(Value::Null)
                        },
                    );
                    if let Err(failure) = lookup {
                        return fault(&failure.to_string());
                    }
                    if candidates.is_empty() {
                        Vec::new()
                    } else {
                        let sources = state.index.sources();
                        candidates
                            .into_iter()
                            .map(|(uid, book)| {
                                let preview = state.downloads.local_books.previews.read_web(
                                    &uid,
                                    Some(&book),
                                    &sources,
                                );
                                let year = preview["bookPreview"]["publishedYear"].clone();
                                (uid, year)
                            })
                            .collect()
                    }
                } else {
                    Vec::new()
                };
                state
                    .access
                    .with_personal_profile(profile_request, |store, owner, stamp| {
                        let catalogue = (!matches!(op, "activity" | "visit"))
                            .then(|| state.index.catalogue.read().expect("open catalogue"));
                        store.reading_goals(
                            owner,
                            stamp,
                            &request,
                            catalogue.as_deref().and_then(Option::as_ref),
                            &fetched_years,
                        )
                    })
                    .unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "get-notifications" | "change-notifications" => {
                let signals = if admin {
                    state.admin_notices()
                } else {
                    Vec::new()
                };
                state
                    .access
                    .with_personal_profile(profile_request, |store, owner, stamp| {
                        store.prepare_notifications(owner, stamp, admin, &request, signals)
                    })
                    .and_then(|task| task.render())
                    .and_then(|(reply, update)| {
                        if let Some(change) = update {
                            state
                                .access
                                .with_personal_profile(profile_request, |store, owner, stamp| {
                                    change.commit(store, owner, stamp)
                                })?;
                        }
                        Ok(reply)
                    })
                    .unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "get-library-follows" | "change-library-follow" => state
                .access
                .with_personal_profile(profile_request, |store, owner, stamp| {
                    let catalogue = state.index.catalogue.read().expect("open catalogue");
                    let catalogue = catalogue
                        .as_ref()
                        .ok_or("Каталог недоступен. Перезапустите сервер.")?;
                    store.library_follows(owner, stamp, &action, &request, catalogue)
                })
                .unwrap_or_else(|failure| fault(&failure.to_string())),
            action
                if shelf_mutation(action)
                    || matches!(
                        action,
                        "get-reading-lists"
                            | "get-reading-list"
                            | "get-user-reading-library"
                            | "get-mobile-home"
                            | "get-overview-pinned-shelves"
                    ) =>
            {
                reading_shelves(state, profile_request, action, &request)
                    .unwrap_or_else(|failure| fault(&failure.to_string()))
            }
            "get-book-preview" => {
                let uid = text(&request, "bookUid");
                if uid.is_empty() || uid.encode_utf16().count() > 1024 {
                    return fault("Invalid book UID");
                }
                let Some(_permit) = self.previews.take_for_socket(context.replies) else {
                    return json!({"error":"Preview queue is full","errorCode":"INPX_RESOURCE_IO_QUEUE_FULL"});
                };
                let _resource = match state.resources.acquire(super::resources::Kind::Archives) {
                    Ok(permit) => permit,
                    Err(error) => return fault(&error.to_string()),
                };
                let generation = state.index.generation();
                match crate::standalone_download::load_book(&state.index.catalogue, uid) {
                    Ok(Some(book)) if !restriction.allows_book_genres(&book.genre) => {
                        fault(RESTRICTED_BOOK_ERROR)
                    }
                    Ok(book) => {
                        let sources = state.index.sources();
                        let preview = state.downloads.local_books.previews.read_web(
                            uid,
                            book.as_ref(),
                            &sources,
                        );
                        if let Some(book) = book {
                            state
                                .downloads
                                .check_preview_cover(generation, &book, &sources);
                        }
                        preview
                    }
                    Err(failure) => fault(&failure.to_string()),
                }
            }
            "get-book-link" | "get-book-info" | "get-book-gallery" => {
                if action == "get-book-info"
                    && request["readerOnly"] == true
                    && !state.settings.online_reader()
                {
                    return fault("Онлайн-читалка отключена.");
                }
                let uid = text(&request, "bookUid");
                if uid.is_empty() {
                    return fault("bookUid is empty");
                }
                if restriction.is_active() {
                    match crate::standalone_download::load_book(&state.index.catalogue, uid) {
                        Ok(Some(book)) if !restriction.allows_book_genres(&book.genre) => {
                            return fault(RESTRICTED_BOOK_ERROR);
                        }
                        Ok(_) => (),
                        Err(failure) => return fault(&failure.to_string()),
                    }
                }
                let Some(_permit) = state.download_slots.take_for_socket(context.replies) else {
                    return fault("server_busy");
                };
                let result = match action.as_str() {
                    "get-book-info" => state.downloads.book_info(
                        uid,
                        &state.index.catalogue,
                        &state.index.sources(),
                        request["card"] == true,
                        request["readerOnly"] == true,
                    ),
                    "get-book-gallery" => {
                        state
                            .downloads
                            .gallery(uid, &state.index.catalogue, &state.index.sources())
                    }
                    _ => state.downloads.book_link(
                        uid,
                        &state.index.catalogue,
                        &state.index.sources(),
                    ),
                };
                match result {
                    Ok(Some(mut result)) => {
                        if let Some(book) = result
                            .get_mut("bookInfo")
                            .and_then(|info| info.get_mut("book"))
                            .and_then(Value::as_object_mut)
                        {
                            match state.access.metadata_overrides() {
                                Ok(overrides) => apply_metadata_override(book, &overrides),
                                Err(error) => return fault(&error.to_string()),
                            }
                        }
                        result
                    }
                    Ok(None) => fault("404 Файл не найден"),
                    Err(failure) => {
                        use inpx_catalog::book_delivery::{DownloadError, classify};
                        match classify(failure.as_ref()) {
                            DownloadError::Missing => fault("404 Файл не найден"),
                            DownloadError::Unsupported => fault("Неподдерживаемый формат книги"),
                            DownloadError::DecoderMemory => {
                                json!({"error":failure.to_string(),"errorCode":"INPX_DECODER_MEMORY"})
                            }
                            DownloadError::StorageFull => {
                                json!({"error":inpx_catalog::book_delivery::STORAGE_FULL,"errorCode":"INPX_STORAGE_FULL"})
                            }
                            DownloadError::Limit => fault("Файл книги слишком большой"),
                            DownloadError::Internal => {
                                log::error!(target: "inpx::download", "Не удалось подготовить ссылку на книгу");
                                fault("Не удалось подготовить книгу")
                            }
                        }
                    }
                }
            }
            _ => self.catalogue(state, &action, &request, &restriction),
        };
        if permitted_scope {
            state.diagnostics.log_action(state, &action, &response);
            if admin && response.get("error").is_none() {
                let title = match action.as_str() {
                    "update-admin-access" | "set-profile-auth-policy" => {
                        Some("Изменены правила входа в библиотеку")
                    }
                    "reset-user-profile-totp" => {
                        Some("Администратор сбросил двухфакторную защиту профиля")
                    }
                    "set-user-profile-blocked" => Some("Изменена блокировка профиля"),
                    _ => None,
                };
                if let Some(title) = title
                    && state
                        .access
                        .telegram(|s, stamp| s.record_admin_notification(stamp, title))
                        .is_err()
                {
                    super::logging::warn_limited(
                        "inpx::notifications",
                        "write-failed",
                        format_args!("Не удалось сохранить уведомление о доступе"),
                    );
                }
            }
        }
        let event_kind = if action == "update-audio-position" {
            Some("audio")
        } else if reader_change(&action) {
            Some("reader")
        } else {
            None
        };
        if permitted_scope
            && text(&response, "error").is_empty()
            && let Some(kind) = event_kind
            && ["conflict", "generationMismatch", "reset"]
                .into_iter()
                .all(|field| response["progress"][field] != true)
            && let Some(owner) = access.owner.as_deref()
        {
            state.events.send(
                kind,
                Some(context.events_connection),
                owner,
                text(&request, "bookUid"),
            );
        }
        response
    }

    fn config(
        &self,
        state: &State,
        access: &BrowserAccess,
        requested: &str,
        connection_access: &BrowserConnection,
        request: &Value,
    ) -> Value {
        let bare = access.required && access.owner.is_none();
        let mut config = if bare {
            [
                "name",
                "version",
                "branch",
                "dbVersion",
                "rootPathStatic",
                "clientApi",
                "freeAccess",
                "canRememberProfileDevice",
            ]
            .into_iter()
            .filter_map(|key| {
                self.web_config
                    .get(key)
                    .map(|value| (key.into(), value.clone()))
            })
            .collect()
        } else {
            self.web_config.clone()
        };
        let selected = if bare {
            None
        } else {
            select_profile(access, requested)
        };
        let authorized = selected.is_some_and(|profile| {
            !profile.anonymous_profile
                && (access.owner.as_deref() == Some(profile.id.as_str())
                    || !access.required && !profile.requires_login && !profile.otp_required)
        });
        let policy = state.request_access.current();
        let admission = &connection_access.admission;
        let binding = state.access.profile_binding(admission);
        let can_remember = !binding
            && admission.secure
            && request["client"]["type"] != "android"
            && access.auth_policy["trustedBrowsersEnabled"] == true;
        if let Some(features) = config
            .get_mut("clientApi")
            .and_then(|api| api["features"].as_array_mut())
        {
            features.extend(
                [
                    "libraryActivity",
                    "profileTotp",
                    "adminProfileTotpReset",
                    "adminProfileBlock",
                    "profileGenreFilter",
                    "appConnection",
                ]
                .map(Value::from),
            );
            if !binding {
                features.extend(["adminProfileTotpPolicy", "profileAuthPolicy"].map(Value::from));
            }
        }
        if !bare {
            config.insert(
                "reviewProviders".into(),
                super::reviews::providers(state).unwrap_or_else(|_| json!({"enabled":false})),
            );
        }
        config.insert("canRememberProfileDevice".into(), can_remember.into());
        if can_remember {
            config.insert(
                "trustedBrowserDays".into(),
                access.auth_policy["trustedBrowserDays"].clone(),
            );
        }
        config.extend(json!({
            "csrfToken":access.csrf,
            "profileLoginRequired":access.required,"profileAuthorized":authorized,
            "profileBoundId":access.owner.as_deref().filter(|_|access.bound).unwrap_or_default(),
            "currentUserId":selected.map_or("",|profile| profile.id.as_str()),
            "currentUserProfile":selected.map(|profile| json!({
                "id":profile.id,"name":profile.name,"login":profile.login,
                "hasPassword":profile.requires_login,"anonymousProfile":profile.anonymous_profile,"isAdmin":profile.is_admin,
                "otpEnabled":authorized && profile.otp_enabled,"otpRequired":authorized && profile.otp_required,
                "opdsEnabled":profile.opds_enabled,"opdsAuthEnabled":profile.opds_auth_enabled,
                "defaultDownloadFormat":"original","defaultOpdsFormat":if authorized && !profile.preferred_format.is_empty() { &profile.preferred_format } else { "original" },
                "currentReading":[],"currentReadingCount":0,"readerPreferences":null,
                "personalRecommendationsEnabled":authorized && profile.personal_recommendations_enabled,
                "genreFilter":profile.genre_filter.to_value(),
            })),
            "userProfiles":if bare { Vec::new() } else { profile_rows(access) },
        }).as_object().expect("browser profile config").clone());
        if let Some(profile) = selected.filter(|_| authorized) {
            if let Ok(details) = state.access.profile_settings(access, &profile.id)
                && let Some(details) = details.as_object()
            {
                let current = config
                    .get_mut("currentUserProfile")
                    .and_then(Value::as_object_mut)
                    .expect("selected browser profile");
                for key in [
                    "emailTo",
                    "telegramChatId",
                    "defaultDownloadFormat",
                    "defaultEmailFormat",
                    "defaultTelegramFormat",
                    "defaultOpdsFormat",
                    "emailAsZip",
                    "telegramAsZip",
                    "overviewShelfLayout",
                    "uiPreferences",
                    "readerPreferences",
                ] {
                    if let Some(value) = details.get(key) {
                        current.insert(key.into(), value.clone());
                    }
                }
            }
            if !binding && profile.is_admin {
                config.insert("profileAuthPolicy".into(), access.auth_policy.clone());
            }
            if profile.is_admin {
                config.insert(
                    "genreFilterPresets".into(),
                    Value::Array(
                        access
                            .genre_filter_presets
                            .iter()
                            .map(|preset| preset.to_value())
                            .collect(),
                    ),
                );
            }
        }
        let (telegram, email) = if authorized {
            config
                .get("currentUserProfile")
                .map_or((false, false), |profile| state.delivery.options(profile))
        } else {
            (false, false)
        };
        config.insert("telegramShareEnabled".into(), telegram.into());
        if telegram {
            config.insert(
                "telegramUploadTimeoutSeconds".into(),
                state.delivery.telegram().client_upload_seconds().into(),
            );
        }
        config.insert("emailShareEnabled".into(), email.into());
        if !bare {
            let current = state.settings.snapshot();
            let formats = state.downloads.formats();
            let online = state.settings.online_reader();
            config.insert("conversionEnabled".into(), (!formats.is_empty()).into());
            config.insert("conversionFormats".into(), json!(formats));
            config.insert("onlineReaderEnabled".into(), online.into());
            config.insert("epubReaderEnabled".into(), online.into());
            config.insert("scanReaderEnabled".into(), online.into());
            config.insert(
                "ebookReaderEnabled".into(),
                (online && state.downloads.remote().is_none()).into(),
            );
            config.insert("ttsEnabled".into(), state.speech.enabled().into());
            config.insert("ttsProvider".into(), state.speech.provider_name().into());
            config.insert("ttsVoices".into(), state.speech.voices_json());
            config.insert(
                "ttsSupportsOptions".into(),
                state.speech.supports_options().into(),
            );
            config.insert(
                "opdsRoot".into(),
                current["opds"]["root"].as_str().unwrap_or("/opds").into(),
            );
            config.insert(
                "extendedSearch".into(),
                (current["extendedSearch"] != false).into(),
            );
            if let Some(link) = current.get("bookReadLink") {
                config.insert("bookReadLink".into(), link.clone());
            }
            if let Some(defaults) = current["uiDefaults"].as_object()
                && let Some(view) = config.get_mut("uiDefaults").and_then(Value::as_object_mut)
            {
                view.extend(defaults.clone());
            }
            if authorized && selected.is_some_and(|profile| profile.is_admin) {
                config.insert(
                    "adminAccess".into(),
                    policy.admin_view(&connection_access.admission),
                );
                config.insert("adminRuntime".into(), super::runtime::view(&current, state));
                config.insert("adminLaunch".into(), state.launch.clone());
                config.insert(
                    "adminSourcesOrigin".into(),
                    state.settings.source_view(&current),
                );
                config.insert(
                    "adminIntegrations".into(),
                    super::settings::admin_integrations(&current, state),
                );
                config.insert("adminOpds".into(), super::settings::admin_opds(&current));
                config.insert(
                    "adminCache".into(),
                    super::admin_cache::Cache::settings(&current),
                );
                config.insert(
                    "adminLibrarySources".into(),
                    super::settings::display_sources(&current, state),
                );
            }
            let index = state.index.snapshot();
            if let Some(source) = state
                .index
                .sources()
                .iter()
                .find(|source| source.kind != Some(inpx_catalog::library_sources::Kind::Folder))
                && let Some(protocol) = config.get_mut("libraryProtocol")
            {
                protocol["sourceId"] = source.id.as_str().into();
            }
            config.insert("librarySources".into(), index["sources"].clone());
            config.insert("dbConfig".into(), json!({
                "inpxHash":index["inpxHash"],"inpxInfo":index["inpxInfo"],"stats":index["stats"],
                "indexUpdate":index["indexUpdate"]
            }));
            config.insert(
                "discovery".into(),
                self.discovery_config(&state.access.shared_discovery_config().unwrap_or_default()),
            );
        }
        Value::Object(config)
    }

    fn catalogue(
        &self,
        state: &State,
        action: &str,
        request: &Value,
        restriction: &GenreFilter,
    ) -> Value {
        if !matches!(
            action,
            "search"
                | "bookSearch"
                | "catalog-browse"
                | "catalog-suggest"
                | "get-author-book-list"
                | "get-author-series-list"
                | "get-series-book-list"
                | "get-genre-tree"
        ) {
            return fault(&format!("Unknown action: {action}"));
        }
        let empty = Map::new();
        let query = request["query"].as_object().unwrap_or(&empty);
        if matches!(action, "search" | "bookSearch") && !request["query"].is_object() {
            return fault("query is empty");
        }
        if query
            .get("ratingCount")
            .is_some_and(|value| !value.is_null() && value != "")
            && let Err(error) = state.exchange.prepare_rating_filter(state)
        {
            return fault(&error.to_string());
        }
        let overrides = if matches!(
            action,
            "search" | "bookSearch" | "get-author-book-list" | "get-series-book-list"
        ) {
            match state.access.metadata_overrides() {
                Ok(overrides) => Some(overrides),
                Err(error) => return fault(&error.to_string()),
            }
        } else {
            None
        };
        let catalogue = state.index.catalogue.read().expect("open catalogue");
        let Some(catalogue) = catalogue.as_ref() else {
            return fault("Каталог недоступен. Перезапустите сервер.");
        };
        let returned = match action {
            "search" => match text(request, "from") {
                "" => return fault("from is empty"),
                table => catalogue.browser_names_restricted(table, query, restriction),
            },
            "bookSearch" if !state.settings.extended_search() => {
                return fault("config.extendedSearch disabled");
            }
            "bookSearch" => catalogue.browser_books_restricted(query, restriction),
            "catalog-browse" => {
                catalogue.browser_browse_restricted(&request["options"], restriction)
            }
            "catalog-suggest" => {
                catalogue.browser_suggest_restricted(&request["options"], restriction)
            }
            "get-author-book-list" | "get-author-series-list" => {
                let id = request["authorId"]
                    .as_u64()
                    .and_then(|id| id.try_into().ok())
                    .or_else(|| request["authorId"].as_str().and_then(|id| id.parse().ok()))
                    .unwrap_or(0);
                catalogue.browser_author_restricted(
                    id,
                    query,
                    action == "get-author-series-list",
                    restriction,
                )
            }
            "get-series-book-list" => {
                catalogue.browser_series_restricted(text(request, "series"), query, restriction)
            }
            "get-genre-tree" => {
                crate::opds::standalone::genre_tree_restricted(catalogue, restriction)
            }
            _ => unreachable!("catalogue action already selected"),
        };
        returned
            .map(|mut result| {
                if let Some(overrides) = overrides {
                    apply_search_metadata(&mut result, &overrides);
                }
                result
            })
            .unwrap_or_else(|failure| fault(&failure.to_string()))
    }

    fn discovery(
        &self,
        state: &State,
        profile: BrowserProfileRequest<'_>,
        request: &Value,
        admin: bool,
        restriction: &GenreFilter,
    ) -> inpx_catalog::Result<Value> {
        let mut config = self.discovery_config(&state.access.shared_discovery_config()?);
        if config["enabled"] == false {
            return Ok(json!({"shelves":[]}));
        }
        if admin {
            let overrides: Map<_, _> = [
                "externalSource",
                "externalName",
                "externalUrl",
                "externalTtlMinutes",
            ]
            .into_iter()
            .filter_map(|key| {
                request
                    .get(key)
                    .map(|value| (key.to_owned(), value.clone()))
            })
            .collect();
            if !overrides.is_empty() {
                let patch = shared_discovery(&config, &Value::Object(overrides));
                config
                    .as_object_mut()
                    .expect("discovery config")
                    .extend(patch.as_object().expect("external config").clone());
            }
        }
        let recommendations_only = request["recommendationsOnly"] == true;
        let external_only = request["externalOnly"] == true && !recommendations_only;
        let mut result = if external_only {
            json!({"shelves":[]})
        } else {
            self.local_discovery(
                state,
                profile,
                request,
                &config,
                recommendations_only,
                restriction,
            )?
        };
        if !recommendations_only
            && (external_only || request["includeExternal"] != false)
            && restriction.mode != GenreFilterMode::Allow
            && let Some(options) = ExternalOptions::new(&config, request, admin)
        {
            let mut shelf = self
                .external
                .feed(&options)
                .and_then(|feed| {
                    let catalogue = state.index.catalogue.read().expect("open catalogue");
                    let catalogue = catalogue
                        .as_ref()
                        .ok_or("Каталог недоступен. Перезапустите сервер.")?;
                    self.external.build_shelf(catalogue, &options, feed)
                })
                .unwrap_or_else(|error| options.error_shelf(&error));
            if restriction.is_active()
                && let Some(items) = shelf["items"].as_array_mut()
            {
                items.retain(|item| {
                    item.get("genre")
                        .and_then(Value::as_str)
                        .is_none_or(|genre| restriction.allows_book_genres(genre))
                });
            }
            result["shelves"]
                .as_array_mut()
                .expect("discovery shelves")
                .push(shelf);
        }
        Ok(result)
    }

    fn discovery_config(&self, stored: &Value) -> Value {
        let base = &self.web_config["discovery"];
        let mut merged = shared_discovery(base, stored);
        merged["enabled"] = (base["enabled"] != false).into();
        merged["shelfLimit"] = discovery_limit(&base["shelfLimit"], 8, 24).into();
        merged
    }

    fn local_discovery(
        &self,
        state: &State,
        profile: BrowserProfileRequest<'_>,
        request: &Value,
        config: &Value,
        recommendations_only: bool,
        restriction: &GenreFilter,
    ) -> inpx_catalog::Result<Value> {
        let default = discovery_limit(&config["shelfLimit"], 8, 24);
        let personal_limit = discovery_limit(
            &request["personalLimit"],
            if recommendations_only { 12 } else { default },
            24,
        );
        let personal = if recommendations_only || !profile.user.is_empty() {
            let read = state
                .access
                .with_personal_profile(profile, |store, owner, stamp| {
                    store.personal_discovery(owner, stamp)
                });
            if recommendations_only {
                Some(read?)
            } else {
                read.ok()
            }
        } else {
            None
        };
        let scores = if recommendations_only {
            None
        } else {
            Some(state.access.discovery_scores()?)
        };
        let catalogue = state.index.catalogue.read().expect("open catalogue");
        let catalogue = catalogue
            .as_ref()
            .ok_or("Каталог недоступен. Перезапустите сервер.")?;
        let mut result = if let Some(scores) = scores {
            catalogue.local_overview_restricted(
                discovery_limit(&request["newestLimit"], default, 24),
                discovery_limit(&request["popularLimit"], default, 24),
                &scores,
                restriction,
            )?
        } else {
            json!({"shelves":[]})
        };
        if let Some(personal) = personal {
            let similar_limit = if recommendations_only {
                Some(personal_limit)
            } else {
                (request["personalSimilarEnabled"] != false).then_some(personal_limit.max(16))
            };
            let shelves = catalogue.personal_overview_restricted(
                &personal,
                personal_limit,
                similar_limit,
                recommendations_only,
                restriction,
            )?;
            result["shelves"]
                .as_array_mut()
                .expect("discovery shelves")
                .extend(shelves);
        }
        Ok(result)
    }
}

struct DispatchContext<'a> {
    replies: &'a mpsc::Sender<(String, Change)>,
    connection: Option<u64>,
    events_connection: u64,
    batch_progress: &'a dyn Fn(usize, usize),
    limits: TransportLimits,
}

struct StalledWriteGuard<S> {
    inner: S,
    stall_timeout: Duration,
    deadline: Option<Pin<Box<Sleep>>>,
}

impl<S> StalledWriteGuard<S> {
    fn new(inner: S, stall_timeout: Duration) -> Self {
        Self {
            inner,
            stall_timeout,
            deadline: None,
        }
    }

    fn poll_progress<T>(
        &mut self,
        cx: &mut Context<'_>,
        result: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        match result {
            Poll::Ready(ready) => {
                self.deadline = None;
                Poll::Ready(ready)
            }
            Poll::Pending => {
                let deadline = self
                    .deadline
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(self.stall_timeout)));
                if deadline.as_mut().poll(cx).is_ready() {
                    self.deadline = None;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "websocket write stalled",
                    )));
                }
                Poll::Pending
            }
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for StalledWriteGuard<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for StalledWriteGuard<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_write(cx, buf);
        this.poll_progress(cx, result)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_write_vectored(cx, bufs);
        this.poll_progress(cx, result)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_flush(cx);
        this.poll_progress(cx, result)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_shutdown(cx);
        this.poll_progress(cx, result)
    }
}

async fn run(
    client: impl AsyncRead + AsyncWrite + Unpin,
    state: Arc<State>,
    browser: String,
    connection_access: Arc<BrowserConnection>,
) {
    let connection_limits = state.socket.limits();
    let settings = WebSocketConfig::default()
        .max_message_size(Some(connection_limits.frame_size()))
        .max_frame_size(Some(connection_limits.frame_size()))
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0);
    let mut socket = WebSocketStream::from_raw_socket(
        StalledWriteGuard::new(client, WRITE_STALL_TIMEOUT),
        Role::Server,
        Some(settings),
    )
    .await;
    let mut policy = state.request_access.subscribe();
    let mut lease_lost = state.lease_lost.subscribe();
    if lease_lost.borrow_and_update().is_some()
        || state.index.is_lease_lost()
        || state.access.library.is_lease_lost()
    {
        close(&mut socket, CloseCode::Again, "Catalogue lease lost").await;
        return;
    }
    if !connection_access.valid(&policy.borrow_and_update()) {
        close(&mut socket, CloseCode::Policy, "Access policy changed").await;
        return;
    }
    let online = state
        .metrics
        .activity
        .as_ref()
        .map(|activity| activity.connect());
    let connection = online.as_ref().map(|connection| connection.id);
    let events_connection = state.events.connect();
    let mut subscribed = None::<(Arc<Subscription>, Receiver<Arc<Event>>)>;
    let mut running = JoinSet::new();
    let (replies, mut incoming) = mpsc::channel(16);
    let ping_interval = Duration::from_secs(30);
    let mut keepalive =
        tokio::time::interval_at(tokio::time::Instant::now() + ping_interval, ping_interval);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            result = lease_lost.changed() => {
                if result.is_err() || lease_lost.borrow_and_update().is_some() {
                    close(&mut socket, CloseCode::Again, "Catalogue lease lost").await;
                    return;
                }
            }
            result = policy.changed() => {
                if result.is_err() || !connection_access.valid(&policy.borrow_and_update()) {
                    close(&mut socket, CloseCode::Policy, "Access policy changed").await;
                    return;
                }
                if send(&mut socket, json!({"type":"client-event","kind":"access-policy"}), None).await.is_err() { return; }
            }
            _ = keepalive.tick(), if !running.is_empty() => {
                match timeout(Duration::from_secs(5), socket.send(Message::Ping(Default::default()))).await {
                    Ok(Ok(())) => (),
                    Ok(Err(error)) => {
                        super::logging::warn_limited(
                            "inpx::ws",
                            "websocket-keepalive-failed",
                            format_args!("error={error}"),
                        );
                        return;
                    }
                    Err(_) => {
                        super::logging::warn_limited(
                            "inpx::ws",
                            "websocket-keepalive-failed",
                            format_args!("error=timeout"),
                        );
                        return;
                    }
                }
            }
            message = timeout(IDLE, socket.next()) => {
                let frame = match message {
                    Ok(Some(Ok(Message::Text(text)))) => text,
                    Ok(Some(Ok(Message::Binary(_)))) => {
                        close(&mut socket, CloseCode::Unsupported, "Text JSON required").await;
                        return;
                    }
                    Ok(Some(Ok(Message::Close(_)))) => { let _ = socket.flush().await; return; }
                    Ok(Some(Ok(Message::Ping(_)))) => { if socket.flush().await.is_err() { return; } continue; }
                    Ok(Some(Ok(_))) => continue,
                    Ok(Some(Err(Error::Capacity(_)))) => { close(&mut socket, CloseCode::Size, "").await; return; }
                    Ok(Some(Err(Error::Utf8(_)))) => { close(&mut socket, CloseCode::Invalid, "").await; return; }
                    Ok(Some(Err(
                        Error::ConnectionClosed
                        | Error::AlreadyClosed
                        | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake),
                    ))) => return,
                    Ok(Some(Err(error))) => {
                        super::logging::warn_limited(
                            "inpx::ws",
                            "websocket-read-failed",
                            format_args!("error={error}"),
                        );
                        return;
                    }
                    Ok(None) | Err(_) => return,
                };
                let limits = state.socket.limits().clamp_to(connection_limits);
                let frame_len = frame.len();
                let large_permit = if frame_len > limits.message {
                    match state.socket.large_requests.clone().try_acquire_owned() {
                        Ok(permit) => Some(permit),
                        Err(_) => {
                            let id = extract_request_id(&frame);
                            if send(&mut socket, fault("server_busy"), id).await.is_err() {
                                return;
                            }
                            continue;
                        }
                    }
                } else {
                    None
                };
                let parsed = if frame_len > 64 * 1024 {
                    let raw = frame.to_string();
                    tokio::task::spawn_blocking(move || serde_json::from_str::<Value>(&raw))
                        .await
                        .ok()
                        .and_then(|res| res.ok())
                } else {
                    serde_json::from_str::<Value>(&frame).ok()
                };
                let Some(request) = parsed else {
                    if send(&mut socket, fault("Некорректный запрос WebSocket"), None).await.is_err() { return; }
                    continue;
                };
                let id = request
                    .get("requestId")
                    .filter(|id| valid_request_id(id))
                    .cloned();
                // The browser requests a fresh salt with an otherwise empty envelope.
                let probe = state.access.library.protected() && request.as_object().is_some_and(|fields|
                    fields.len() == 1 && fields.contains_key("requestId"));
                let limit = match request["action"].as_str() {
                    Some("update-reader-preferences" | "update-user-profile") => limits.message.max(6 * MIB),
                    Some("import-reading-lists" | "import-admin-settings") => limits.import + 65536,
                    Some("preview-admin-backup" | "import-admin-backup") => limits.backup_request_size(),
                    _ => limits.message,
                };
                if (!probe && !request["action"].is_string()) || frame_len > limit {
                    let reason = if request["action"].is_string() { "Превышен размер запроса" } else { "Некорректный запрос WebSocket" };
                    if send(&mut socket, fault(reason), id).await.is_err() { return; }
                    continue;
                }
                if send(&mut socket,json!({"_rok":1}),id.clone()).await.is_err() { return; }
                let Some(permit) = (running.len() < CONNECTION_REQUESTS)
                    .then(|| state.socket.jobs.clone().try_acquire_owned().ok()).flatten()
                else {
                    if send(&mut socket, fault("server_busy"), id).await.is_err() { return; }
                    continue;
                };
                let state = state.clone();
                let browser = browser.clone();
                let connection_access = connection_access.clone();
                let replies = replies.clone();
                running.spawn(async move {
                    let _permit = permit;
                    let _large_permit = large_permit;
                    let progress_replies = replies.clone();
                    let progress_id = id.clone();
                    let reply_id = id.clone();
                    let (payload, delay, change) = tokio::task::spawn_blocking(move || {
                        let mut change = Change::Unchanged;
                        if state.index.is_lease_lost() || state.access.library.is_lease_lost() {
                            return (
                                encode_reply(fault("Catalogue lease lost"), reply_id),
                                false,
                                change,
                            );
                        }
                        if !connection_access.valid(&state.request_access.current()) {
                            return (encode_reply(fault("access_policy_changed"), reply_id), false, change);
                        }
                        let enabled = request["wantProgress"] == true;
                        let last = std::cell::Cell::new(None::<Instant>);
                        let batch_progress = |done, total| {
                            if enabled && (done == total || last.get().is_none_or(|time| time.elapsed() >= Duration::from_millis(200))) {
                                let update = json!({"_progress":true,"progress":{"done":done,"total":total}});
                                if progress_replies.try_send((encode_reply(update, progress_id.clone()), Change::Unchanged)).is_ok() {
                                    last.set(Some(Instant::now()));
                                }
                            }
                        };
                        let response = state.socket.dispatch(&state, &browser, &connection_access,
                            DispatchContext {connection, events_connection, replies: &progress_replies, batch_progress: &batch_progress, limits}, request, &mut change);
                        let delay = response["error"] == "need_access_token";
                        (encode_reply(response, reply_id), delay, change)
                    }).await.unwrap_or_else(|_| (encode_reply(fault("server_busy"), id), false, Change::Unchanged));
                    if delay {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    let _ = replies.send((payload, change)).await;
                });
            }
            result = running.join_next(), if !running.is_empty() => {
                if !matches!(result, Some(Ok(()))) { return; }
            }
            Some((payload, change)) = incoming.recv() => {
                if !connection_access.valid(&state.request_access.current()) {
                    close(&mut socket, CloseCode::Policy, "Access policy changed").await;
                    return;
                }
                match change {
                    Change::Unchanged => (),
                    Change::Clear => subscribed = None,
                    Change::Subscribe(subscription) => {
                        subscribed = Some((Arc::new(subscription), state.events.subscribe()));
                    }
                }
                if send_text(&mut socket, payload).await.is_err() { return; }
            }
            event = async { subscribed.as_mut().expect("event subscription").1.recv().await }, if subscribed.is_some() => {
                match event {
                    Ok(event) => {
                        let (subscription, _) = subscribed.as_ref().expect("event subscription");
                        if event.origin == Some(events_connection) || event.owner != subscription.owner { continue; }
                        if !connection_access.valid(&state.request_access.current())
                            || !subscription.clone().authorized(state.clone(), browser.clone(), connection_access.admission.clone()).await {
                            close(&mut socket, CloseCode::Policy, "Session expired").await;
                            return;
                        }
                        match timeout(Duration::from_secs(5), send(&mut socket, event.message(), None)).await {
                            Ok(Ok(())) => (),
                            Ok(Err(_)) => return,
                            Err(_) => {
                                super::logging::warn_limited(
                                    "inpx::ws",
                                    "websocket-event-write-failed",
                                    format_args!("error=timeout"),
                                );
                                return;
                            }
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        close(&mut socket, CloseCode::Again, "Resubscribe and refresh").await;
                        return;
                    }
                    Err(RecvError::Closed) => return,
                }
            }
        }
    }
}

async fn close<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    code: CloseCode,
    reason: &'static str,
) {
    let _ = timeout(
        Duration::from_secs(5),
        socket.close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })),
    )
    .await;
}

fn encode_reply(mut result: Value, id: Option<Value>) -> String {
    if let Some(id) = id {
        result["requestId"] = id;
    }
    result.to_string()
}

async fn send_text<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    text: String,
) -> std::result::Result<(), Error> {
    let bytes = text.len();
    let started = Instant::now();
    let result = match timeout(MAX_SEND_DURATION, socket.send(Message::Text(text.into()))).await {
        Ok(result) => result,
        Err(_) => Err(Error::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            "websocket write timed out",
        ))),
    };
    if let Err(error) = &result {
        super::logging::warn_limited(
            "inpx::ws",
            "websocket-write-failed",
            format_args!(
                "bytes={bytes} elapsed_ms={} error={error}",
                started.elapsed().as_millis()
            ),
        );
    }
    result
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    result: Value,
    id: Option<Value>,
) -> std::result::Result<(), Error> {
    send_text(socket, encode_reply(result, id)).await
}

fn select_content_profile<'a>(
    access: &'a BrowserAccess,
    requested: &str,
) -> Option<&'a inpx_catalog::profile_login::BrowserProfile> {
    if let Some(owner) = &access.owner {
        return access.users.iter().find(|profile| &profile.id == owner);
    }
    access
        .users
        .iter()
        .find(|profile| {
            profile.id == requested
                && !profile.is_admin
                && !profile.requires_login
                && !profile.otp_required
        })
        .or_else(|| access.users.iter().find(|profile| profile.id == "default"))
}

fn select_profile<'a>(
    access: &'a BrowserAccess,
    requested: &str,
) -> Option<&'a inpx_catalog::profile_login::BrowserProfile> {
    access
        .owner
        .as_ref()
        .and_then(|owner| access.users.iter().find(|user| &user.id == owner))
        .or_else(|| access.users.iter().find(|user| user.id == requested))
        .or_else(|| access.users.iter().find(|user| user.anonymous_profile))
        .or_else(|| access.users.first())
}

fn profile_rows(access: &BrowserAccess) -> Vec<Value> {
    let owner = access.owner.as_deref().filter(|_| access.bound);
    let show_all = owner.is_none()
        || access
            .users
            .iter()
            .any(|user| user.is_admin && Some(user.id.as_str()) == owner);
    let admin = access
        .users
        .iter()
        .any(|user| user.is_admin && Some(user.id.as_str()) == access.owner.as_deref());
    let mut users: Vec<_> = access
        .users
        .iter()
        .chain(access.blocked_users.iter().filter(|_| admin))
        .filter(|user| show_all || Some(user.id.as_str()) == owner)
        .collect();
    users.sort_by(|left, right| left.name.cmp(&right.name));
    users.into_iter().map(|user| {
        let mut row = json!({"id":user.id,"name":user.name,"login":user.login,
        "requiresLogin":user.requires_login && Some(user.id.as_str()) != owner,"anonymousProfile":user.anonymous_profile,"isAdmin":user.is_admin,
        "opdsEnabled":user.opds_enabled,"opdsAuthEnabled":user.opds_auth_enabled,"currentReadingCount":0,
        "genreFilter":user.genre_filter.to_value()});
        if admin {
            row["otpEnabled"] = user.otp_enabled.into();
            row["otpRequired"] = user.otp_required_individual.into();
            row["blocked"] = user.blocked.into();
        }
        row
    }).collect()
}

fn profiles(access: &BrowserAccess, requested: &str) -> Value {
    let admin = access
        .users
        .iter()
        .any(|user| user.is_admin && Some(user.id.as_str()) == access.owner.as_deref());
    let mut reply = json!({"users":profile_rows(access),"currentUserId":select_profile(access,requested).map_or("",|user| user.id.as_str())});
    if admin {
        reply["genreFilterPresets"] = Value::Array(
            access
                .genre_filter_presets
                .iter()
                .map(|preset| preset.to_value())
                .collect(),
        );
    }
    reply
}

fn worker_state(state: &State, access: &BrowserAccess, worker: &str) -> Value {
    if access.required && access.owner.is_none() {
        return json!({"state":"normal","serverMessage":""});
    }
    if worker.is_empty() {
        return fault("key 'workerId' is empty");
    }
    if worker != "server_state" {
        return json!({});
    }
    let index = state.index.snapshot();
    json!({"workerId":worker,"state":index["state"],"serverMessage":index["serverMessage"],
        "updating":index["updating"],"job":index["job"],"jobMessage":index["jobMessage"],
        "progress":index["progress"],"recsLoaded":index["recsLoaded"],"jobStep":index["jobStep"],"jobStepCount":index["jobStepCount"]})
}

pub(super) fn login_response(result: BrowserLogin) -> Value {
    match result {
        BrowserLogin::Accepted { user, token, .. } => {
            json!({"userId":user,"profileAccessToken":token})
        }
        BrowserLogin::Invalid => {
            json!({"error":"Неверный логин или пароль","errorCode":"INPX_INVALID_PROFILE_CREDENTIALS"})
        }
        BrowserLogin::AdminRestricted { message, code } => {
            json!({"error":message,"errorCode":code})
        }
        BrowserLogin::NeedOtp => {
            json!({"error":"Введите код двухфакторной защиты","errorCode":"need_profile_otp"})
        }
        BrowserLogin::NeedOtpSetup => {
            json!({"error":"Настройте обязательный OTP в веб-интерфейсе INPX Web","errorCode":"need_profile_otp_setup"})
        }
        BrowserLogin::RateLimited(seconds) => {
            super::logging::warn_limited(
                "inpx::auth",
                "login-rate-limit",
                format_args!("transport=websocket retry_s={seconds}"),
            );
            json!({"error":"Слишком много попыток входа. Повторите позже.",
            "errorCode":"INPX_LOGIN_RATE_LIMIT","retryAfterMs":u64::from(seconds)*1000})
        }
        BrowserLogin::Unavailable => fault("Не удалось войти в профиль"),
    }
}

fn fault(message: &str) -> Value {
    json!({"error":message,"errorCode":message})
}

fn reading_shelves(
    state: &State,
    profile: BrowserProfileRequest<'_>,
    action: &str,
    request: &Value,
) -> inpx_catalog::Result<Value> {
    let run = || {
        let execute =
            |store: &inpx_catalog::reader_state::ReaderState, owner: &str, stamp: &str| {
                let guard = state.index.catalogue.read().expect("open catalogue");
                let catalogue = guard
                    .as_ref()
                    .ok_or("Каталог недоступен. Перезапустите сервер.")?;
                match action {
                    "get-user-reading-library" => {
                        store.reading_library(owner, stamp, &request["options"], catalogue)
                    }
                    "get-mobile-home" => store.mobile_home(
                        owner,
                        stamp,
                        &request["limit"],
                        catalogue,
                        state.index.generation(),
                    ),
                    _ => store.shelf_request(owner, stamp, action, request, catalogue),
                }
            };
        if matches!(
            action,
            "get-overview-pinned-shelves" | "set-overview-pinned-shelves"
        ) {
            state.access.with_personal_profile(profile, execute)
        } else {
            state.access.with_profile(profile, execute)
        }
    };
    match run() {
        Err(error) if error.to_string() == inpx_catalog::library_media::RATING_FILTER_PENDING => {
            state.exchange.prepare_rating_filter(state)?;
            run()
        }
        result => result,
    }
}

fn shelf_mutation(action: &str) -> bool {
    matches!(
        action,
        "create-reading-list"
            | "rename-reading-list"
            | "set-reading-list-visibility"
            | "delete-reading-list"
            | "update-reading-list-book"
            | "set-reading-list-book-read"
            | "mark-reader-books-read"
            | "mark-series-read"
            | "mark-series-until"
            | "add-series-to-reading-list"
            | "set-overview-pinned-shelves"
    )
}

fn reader_change(action: &str) -> bool {
    shelf_mutation(action)
        || matches!(
            action,
            "update-reader-progress"
                | "relink-reader-book"
                | "delete-reader-progress"
                | "forget-hidden-book"
                | "clear-reader-progress"
                | "update-reader-preferences"
                | "update-ui-preferences"
                | "add-reader-bookmark"
                | "update-reader-bookmark"
                | "delete-reader-bookmark"
                | "import-reading-lists"
                | "change-library-follow"
        )
}

fn text<'a>(request: &'a Value, field: &str) -> &'a str {
    request[field].as_str().unwrap_or_default()
}

fn truncate(value: &str, units: usize) -> &str {
    let mut left = units;
    for (offset, ch) in value.char_indices() {
        let Some(next) = left.checked_sub(ch.len_utf16()) else {
            return &value[..offset];
        };
        left = next;
    }
    value
}

fn take_text(request: &mut Value, field: &str) -> String {
    match request[field].take() {
        Value::String(value) => value,
        _ => String::new(),
    }
}

pub(super) fn megabytes(value: &Value, default: usize, max: usize) -> usize {
    let parsed = value.as_f64().or_else(|| value.as_str()?.parse().ok());
    parsed
        .filter(|value| value.is_finite() && *value >= 1.0)
        .map_or(default, |value| (value as usize).min(max))
        * MIB
}

fn valid_request_id(id: &Value) -> bool {
    match id {
        Value::Null | Value::Bool(false) => false,
        Value::String(value) => !value.is_empty(),
        Value::Number(value) => value.as_f64() != Some(0.0),
        _ => true,
    }
}

fn extract_request_id(frame: &str) -> Option<Value> {
    const WINDOW: usize = 4096;
    let prefix = &frame[..frame.floor_char_boundary(frame.len().min(WINDOW))];
    if let Some(id) = extract_request_id_prefix(prefix) {
        return Some(id);
    }
    if frame.len() > WINDOW {
        let start = frame.ceil_char_boundary(frame.len().saturating_sub(WINDOW));
        return extract_request_id_suffix(&frame[start..]);
    }
    None
}

fn skip_json_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn scan_json_string(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn scan_json_value(bytes: &[u8], start: usize) -> Option<usize> {
    let first = *bytes.get(start)?;
    match first {
        b'"' => scan_json_string(bytes, start),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut i = start;
            while i < bytes.len() {
                match bytes[i] {
                    b'"' => i = scan_json_string(bytes, i)?,
                    b'{' | b'[' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' | b']' => {
                        depth = depth.checked_sub(1)?;
                        i += 1;
                        if depth == 0 {
                            return Some(i);
                        }
                    }
                    _ => i += 1,
                }
            }
            None
        }
        _ => {
            let mut i = start;
            while i < bytes.len()
                && !matches!(bytes[i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
            {
                i += 1;
            }
            (i > start && i < bytes.len()).then_some(i)
        }
    }
}

fn parse_request_id_token(text: &str, start: usize) -> Option<(Value, usize)> {
    const MAX_ID_BYTES: usize = 256;
    let bytes = text.as_bytes();
    let end = scan_json_value(bytes, start)?;
    if end - start > MAX_ID_BYTES {
        return None;
    }
    let value = serde_json::from_str::<Value>(&text[start..end]).ok()?;
    valid_request_id(&value).then_some((value, end))
}

fn extract_request_id_prefix(prefix: &str) -> Option<Value> {
    let bytes = prefix.as_bytes();
    let mut i = skip_json_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        i = skip_json_ws(bytes, i);
        if bytes.get(i) == Some(&b'}') {
            return None;
        }
        let key_end = scan_json_string(bytes, i)?;
        let key = &prefix[i + 1..key_end - 1];
        i = skip_json_ws(bytes, key_end);
        if bytes.get(i) != Some(&b':') {
            return None;
        }
        i = skip_json_ws(bytes, i + 1);
        if key == "requestId" {
            return parse_request_id_token(prefix, i).map(|(value, _)| value);
        }
        i = scan_json_value(bytes, i)?;
        i = skip_json_ws(bytes, i);
        match bytes.get(i) {
            Some(&b',') => i += 1,
            _ => return None,
        }
    }
}

fn extract_request_id_suffix(suffix: &str) -> Option<Value> {
    let bytes = suffix.as_bytes();
    let needle = "\"requestId\"";
    let mut end_limit = suffix.len();
    while let Some(pos) = suffix[..end_limit].rfind(needle) {
        end_limit = pos;
        let prev = suffix[..pos].trim_end();
        if prev.ends_with('\\') || !prev.ends_with([',', '{']) {
            continue;
        }
        let mut i = skip_json_ws(bytes, pos + needle.len());
        if bytes.get(i) != Some(&b':') {
            continue;
        }
        i = skip_json_ws(bytes, i + 1);
        let Some((value, val_end)) = parse_request_id_token(suffix, i) else {
            continue;
        };
        let after = skip_json_ws(bytes, val_end);
        if matches!(bytes.get(after), Some(b',' | b'}')) {
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    #[test]
    fn extract_request_id_reads_prefix_and_suffix_without_full_parse() {
        let padding = "x".repeat(32 * 1024);
        let prefix_frame =
            format!(r#"{{"action":"import-admin-backup","requestId":42,"data":"{padding}"}}"#);
        assert_eq!(extract_request_id(&prefix_frame), Some(json!(42)));

        let suffix_frame = format!(
            r#"{{"action":"import-admin-backup","data":"{padding}","requestId":"req-99"}}"#
        );
        assert_eq!(extract_request_id(&suffix_frame), Some(json!("req-99")));

        let nested_frame = format!(
            r#"{{"action":"import-admin-backup","data":"{padding}\"requestId\":1","requestId":77}}"#
        );
        assert_eq!(extract_request_id(&nested_frame), Some(json!(77)));

        let zero_frame = format!(r#"{{"requestId":0,"data":"{padding}"}}"#);
        assert_eq!(extract_request_id(&zero_frame), None);

        let empty_frame = format!(r#"{{"requestId":"","data":"{padding}"}}"#);
        assert_eq!(extract_request_id(&empty_frame), None);

        assert_eq!(extract_request_id("not json"), None);
    }

    struct SlowWriter {
        chunk_size: usize,
        delay: Duration,
        sleep: Option<Pin<Box<Sleep>>>,
        written: Vec<u8>,
    }

    impl AsyncWrite for SlowWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            let this = self.get_mut();
            let sleep = this
                .sleep
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(this.delay)));
            if sleep.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            this.sleep = None;
            let count = buf.len().min(this.chunk_size);
            this.written.extend_from_slice(&buf[..count]);
            Poll::Ready(Ok(count))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    struct HungWriter;

    impl AsyncWrite for HungWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Pending
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    #[tokio::test]
    async fn stalled_write_guard_allows_slow_progress_past_stall_timeout() {
        let writer = SlowWriter {
            chunk_size: 16,
            delay: Duration::from_millis(25),
            sleep: None,
            written: Vec::new(),
        };
        let mut guard = StalledWriteGuard::new(writer, Duration::from_millis(180));
        let payload = vec![b'a'; 16 * 10];
        guard
            .write_all(&payload)
            .await
            .expect("slow progressing writes succeed past stall timeout");
        guard.flush().await.expect("flush succeeds");
        assert_eq!(guard.inner.written, payload);
    }

    #[tokio::test]
    async fn stalled_write_guard_aborts_when_zero_progress() {
        let mut guard = StalledWriteGuard::new(HungWriter, Duration::from_millis(60));
        let error = guard
            .write_all(b"stalled payload")
            .await
            .expect_err("stalled write must time out");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("stalled"));
    }
}
