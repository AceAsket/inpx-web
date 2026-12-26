use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Request, Response, StatusCode};
use inpx_auth_state::login_rate::{Kind, LoginRate, Policy};
use inpx_auth_state::totp_attempts::TotpAttempts;
use inpx_catalog::access_runtime::now_ms;
use inpx_catalog::book_delivery::Book;
use inpx_catalog::genre_filter::{GenreFilter, GenreFilterPreset};
use inpx_catalog::kosync::{KoSync, ProgressRequest, Session};
use inpx_catalog::opds_access::{self, Decision, Grant, Resource, Scope, SharedPassword};
use inpx_catalog::profile_login::{self, BrowserProfile, BrowserProfiles, Store};
use inpx_catalog::reader_state::{
    CatalogueReading, ProfileSecurity, PublishedReading, ReaderState,
};
use serde_json::{Value, value::RawValue};
use sha2::{Digest, Sha256};

use crate::http::{Body, error};
use crate::opds::signed_covers::SignedCovers;
use crate::opds::standalone::Opds;
use crate::request_access::{Admission, Live, ProfileTransport, trim_js};
use crate::standalone_browser::{Identity, Sessions};
use crate::standalone_library::Library;

#[path = "standalone_profile_commands.rs"]
mod profile_commands;

const OPDS_AUTH_CACHE_TTL: Duration = Duration::from_secs(30);
const OPDS_AUTH_CACHE_MAX_ENTRIES: usize = 512;

/// Lock ordering when more than one mutex is acquired:
/// `reader` -> `profile_security` -> `totp`.
/// `profiles`, `kosync`, `attempts`, and `opds_auth_cache` are leaf locks and must not be
/// held while acquiring another lock or while running `scrypt`, archive extraction, or ZIP I/O.
pub(crate) struct Access {
    file: PathBuf,
    key_file: PathBuf,
    opds: RwLock<Arc<LiveOpds>>,
    opds_revision: AtomicU64,
    request_access: Arc<Live>,
    kosync_enabled: AtomicBool,
    profiles: Mutex<Store>,
    reader: Mutex<ReaderState>,
    profile_security: Mutex<ProfileSecurity>,
    kosync: Mutex<KoSync>,
    attempts: Mutex<LoginRate>,
    pub(crate) login_slots: Arc<crate::standalone::resources::AdmissionSlots>,
    opds_auth_cache: Mutex<OpdsAuthCache>,
    totp: Mutex<TotpAttempts>,
    pub(crate) sessions: Sessions,
    pub(crate) library: Library,
}

pub(crate) struct LiveOpds {
    pub(crate) route: Option<Opds>,
    pub(crate) signed_covers: Option<Arc<SignedCovers>>,
    shared: Option<SharedPassword>,
}

impl LiveOpds {
    pub(crate) fn new(
        route: Option<Opds>,
        settings: &Value,
        signed_covers: Option<SignedCovers>,
    ) -> inpx_catalog::Result<Self> {
        let shared = if route.is_some() {
            SharedPassword::new(
                settings["user"].as_str().unwrap_or_default(),
                settings["password"].as_str().unwrap_or_default(),
            )?
        } else {
            None
        };
        Ok(Self {
            route,
            shared,
            signed_covers: signed_covers.map(Arc::new),
        })
    }
}

struct CachedGrant {
    grant: Grant,
    expires_at: Instant,
}

#[derive(Default)]
struct OpdsAuthCache {
    entries: HashMap<[u8; 32], CachedGrant>,
}

impl OpdsAuthCache {
    fn get(&mut self, key: &[u8; 32], now: Instant) -> Option<Grant> {
        if let Some(entry) = self.entries.get(key) {
            if now < entry.expires_at {
                return Some(entry.grant.clone());
            }
            self.entries.remove(key);
        }
        None
    }

    fn insert(&mut self, key: [u8; 32], grant: Grant, now: Instant) {
        self.entries.retain(|_, entry| now < entry.expires_at);
        if !self.entries.contains_key(&key)
            && self.entries.len() >= OPDS_AUTH_CACHE_MAX_ENTRIES
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(k, _)| *k)
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            key,
            CachedGrant {
                grant,
                expires_at: now + OPDS_AUTH_CACHE_TTL,
            },
        );
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

fn opds_cache_key(
    authorization: &[u8],
    profile_stamp: &str,
    scope: &str,
    resource: Resource,
    opds_revision: u64,
    require_profile: bool,
    opds_enabled: bool,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in [authorization, profile_stamp.as_bytes(), scope.as_bytes()] {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    hasher.update([
        match resource {
            Resource::Catalogue => 1,
            Resource::Download => 2,
        },
        u8::from(require_profile),
        u8::from(opds_enabled),
    ]);
    hasher.update(opds_revision.to_le_bytes());
    hasher.finalize().into()
}

pub(crate) enum Rejection {
    Unauthorized,
    Blocked,
    ProxyScope,
    Missing,
    RateLimited(u32),
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReaderAuthError {
    NeedAccessToken,
    NeedProfileLogin,
    ProxyScope,
    Blocked,
    Unavailable,
}

pub(crate) const PROXY_SCOPE: &str = "Профиль закреплён за пользователем proxy";
pub(crate) const BLOCKED_PROFILE: &str = "Профиль недоступен";

pub(crate) struct BrowserAccess {
    pub(crate) csrf: String,
    pub(crate) required: bool,
    pub(crate) owner: Option<String>,
    pub(crate) token: String,
    pub(crate) bound: bool,
    pub(crate) users: Vec<BrowserProfile>,
    pub(crate) blocked_users: Vec<BrowserProfile>,
    pub(crate) auth_policy: Value,
    pub(crate) genre_filter_presets: Vec<GenreFilterPreset>,
    stamp: String,
}

/// Acquire before resolving BrowserAccess. Each read consumes the guard so
/// catalogue queries and configuration assembly run outside the reader lock.
pub(crate) struct BrowserReader<'a>(MutexGuard<'a, ReaderState>);

impl BrowserReader<'_> {
    pub(crate) fn settings(
        self,
        access: &BrowserAccess,
        owner: Option<&str>,
    ) -> inpx_catalog::Result<Value> {
        match owner {
            Some(id) => self.0.profile_settings(id, &access.stamp),
            None => Ok(Value::Null),
        }
    }

    pub(crate) fn catalogue_reading(
        self,
        access: &BrowserAccess,
        permitted: bool,
    ) -> inpx_catalog::Result<CatalogueReading> {
        let owner = access.owner.as_deref().filter(|_| permitted);
        self.0.catalogue_reading(&access.stamp, owner)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BrowserProfileRequest<'a> {
    pub browser: &'a str,
    pub token: &'a str,
    pub user: &'a str,
    pub admission: &'a Admission,
}

pub(crate) enum BrowserLogin {
    Accepted {
        user: String,
        token: String,
        device: Option<profile_login::DeviceGrant>,
    },
    Invalid,
    AdminRestricted {
        message: &'static str,
        code: &'static str,
    },
    NeedOtp,
    NeedOtpSetup,
    RateLimited(u32),
    Unavailable,
}

impl Access {
    pub(crate) fn profile_transport(&self, admission: &Admission) -> ProfileTransport {
        self.request_access
            .current()
            .profile_transport(admission.peer, admission.admin_client)
    }

    pub(crate) fn profile_binding(&self, admission: &Admission) -> bool {
        let policy = self.request_access.current();
        policy.profile_transport(admission.peer, admission.admin_client)
            != ProfileTransport::AdminOnly
            && policy.profile_binding()
    }

    fn login_permitted(
        &self,
        profiles: &BrowserProfiles,
        admission: &Admission,
        login: &str,
    ) -> bool {
        let transport = self.profile_transport(admission);
        if transport == ProfileTransport::All {
            return true;
        }
        let login = trim_js(login).to_lowercase();
        profiles.users.iter().any(|profile| {
            !login.is_empty() && profile.login == login && transport.permits(profile.is_admin)
        })
    }

    fn login_rate_policy(&self) -> Policy {
        self.request_access.current().login_rate
    }

    pub(super) fn kosync_enabled(&self) -> bool {
        self.kosync_enabled.load(Ordering::Acquire)
    }

    pub(super) fn set_kosync_enabled(&self, enabled: bool) {
        self.kosync_enabled.store(enabled, Ordering::Release);
        self.kosync
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_enabled(enabled);
    }

    pub(crate) fn http_library_allowed(&self, headers: &HeaderMap, port: u16) -> bool {
        if !self.library.protected() {
            return true;
        }
        if let Some(token) = self.sessions.http_web_access(headers, port)
            && self.library.allowed(&token).unwrap_or(false)
        {
            return true;
        }
        if let Some(token) = headers
            .get("x-inpx-access-token")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
            && self.library.allowed(token).unwrap_or(false)
        {
            return true;
        }
        false
    }

    pub(super) fn record_deliveries(
        &self,
        owner: &str,
        channel: &str,
        entries: &[(String, String)],
    ) -> inpx_catalog::Result<()> {
        let reader = self
            .reader
            .lock()
            .map_err(|_| "Хранилище профилей недоступно")?;
        let allowed = self
            .profiles
            .lock()
            .map_err(|_| "Хранилище профилей недоступно")?
            .can_record_delivery(&self.file, owner)?;
        if allowed {
            reader.record_deliveries(owner, channel, entries)?;
        }
        Ok(())
    }

    /// Sample the profile revision after any queued reader writes have finished.
    pub(super) fn with_reader_stamp<T>(
        &self,
        run: impl FnOnce(&ReaderState, &str) -> inpx_catalog::Result<T>,
    ) -> inpx_catalog::Result<T> {
        let reader = self
            .reader
            .lock()
            .map_err(|_| "Хранилище профилей недоступно")?;
        run(&reader, &self.profile_stamp()?)
    }

    pub(super) fn telegram(
        &self,
        run: impl FnOnce(&ReaderState, &str) -> inpx_catalog::Result<Value>,
    ) -> inpx_catalog::Result<Value> {
        self.with_reader_stamp(run)
    }

    pub(crate) fn profile_changed(&self, access: &BrowserAccess) -> bool {
        self.profile_stamp()
            .is_ok_and(|stamp| stamp != access.stamp)
    }

    fn profile_stamp(&self) -> inpx_catalog::Result<String> {
        Ok(self
            .profiles
            .lock()
            .map_err(|_| "Хранилище профилей недоступно")?
            .browser_profiles(&self.file)?
            .stamp)
    }

    pub(crate) fn login_metrics(&self) -> (bool, [u64; inpx_auth_state::login_rate::METRIC_COUNT]) {
        let rate = self.login_rate_policy();
        let mut metrics = self
            .attempts
            .lock()
            .expect("login attempts")
            .metrics(now_ms(), rate.max_attempts);
        for (total, library) in metrics.iter_mut().zip(self.library.login_metrics()) {
            *total = total.saturating_add(library);
        }
        (rate.enabled, metrics)
    }

    pub(crate) fn download_profile(
        &self,
        headers: &HeaderMap,
        port: u16,
        grant: &Grant,
    ) -> Option<String> {
        if grant.authenticated
            && let Some(scope) = &grant.scope
        {
            return Some(scope.id.clone());
        }
        let (_, owner) = self.sessions.http_owner(headers, port)?;
        let profiles = self
            .profiles
            .lock()
            .ok()?
            .browser_profiles(&self.file)
            .ok()?;
        profiles
            .users
            .iter()
            .any(|profile| {
                profile.id == owner.owner && profile.credential_version == owner.credential_version
            })
            .then_some(owner.owner)
    }

    pub(crate) fn new(
        data: &Path,
        config: &Value,
        kosync_enabled: bool,
        opds: LiveOpds,
        request_access: Arc<Live>,
        login_limit: usize,
        on_lease_lost: Option<inpx_catalog::catalogue_lock::OnLost>,
    ) -> inpx_catalog::Result<Self> {
        let minutes = &config["accessTimeout"];
        let minutes = minutes
            .as_f64()
            .or_else(|| {
                minutes.as_str().and_then(|value| {
                    let value = value.trim();
                    if value.is_empty() {
                        Some(0.0)
                    } else {
                        value.parse().ok()
                    }
                })
            })
            .or_else(|| minutes.as_bool().map(|value| f64::from(u8::from(value))))
            .or_else(|| minutes.is_null().then_some(0.0));
        let duration = minutes.map_or(-1.0, |minutes| minutes * 60_000.0);
        let timeout = if duration == 0.0 {
            None
        } else {
            let milliseconds = if duration.is_nan() {
                -1
            } else {
                duration
                    .ceil()
                    .clamp(-9_007_199_254_740_991.0, 9_007_199_254_740_991.0) as i64
            };
            Some(milliseconds)
        };
        let password = config
            .get("accessPassword")
            .map(|value| value.as_str().ok_or("accessPassword должен быть строкой"))
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            file: data.join("reading-lists.json"),
            key_file: data.join("secret.key"),
            opds: RwLock::new(Arc::new(opds)),
            opds_revision: AtomicU64::new(0),
            request_access: request_access.clone(),
            kosync_enabled: AtomicBool::new(kosync_enabled),
            profiles: Mutex::new(Store::default()),
            reader: Mutex::new(ReaderState::new(data)),
            profile_security: Mutex::new(ProfileSecurity::default()),
            kosync: Mutex::new(KoSync::new(data, kosync_enabled)),
            attempts: Mutex::new(LoginRate::default()),
            login_slots: crate::standalone::resources::AdmissionSlots::new(login_limit),
            opds_auth_cache: Mutex::new(OpdsAuthCache::default()),
            totp: Mutex::new(TotpAttempts::default()),
            sessions: Sessions::new(config["server"]["root"].as_str().unwrap_or_default())?,
            library: Library::open(data, password, timeout, request_access, on_lease_lost)?,
        })
    }

    pub(crate) fn with_profile(
        &self,
        query: BrowserProfileRequest<'_>,
        run: impl FnOnce(&ReaderState, &str, &str) -> inpx_catalog::Result<Value>,
    ) -> inpx_catalog::Result<Value> {
        self.with_reader_profile(query, false, run)
    }

    pub(super) fn backup<T>(
        &self,
        query: Option<BrowserProfileRequest<'_>>,
        restore: bool,
        run: impl FnOnce(&ReaderState, &str) -> inpx_catalog::Result<T>,
    ) -> inpx_catalog::Result<T> {
        let reader = self
            .reader
            .lock()
            .map_err(|_| "Хранилище профилей недоступно")?;
        let stamp = {
            let profiles = self
                .profiles
                .lock()
                .map_err(|_| "Хранилище профилей недоступно")?
                .browser_profiles(&self.file)?;
            if let Some(query) = query {
                if !self.profile_transport(query.admission).permits(true) {
                    return Err("Требуются права администратора".into());
                }
                let browser = self
                    .sessions
                    .load(query.browser, query.token)
                    .ok_or("need_profile_login")?;
                let bound = bound_profile(&profiles, query.admission.proxy_login.as_deref())
                    .map_err(|_| BLOCKED_PROFILE)?;
                let profile = bound.or_else(|| {
                    browser.profile.as_ref().and_then(|(_, identity)| {
                        profiles.users.iter().find(|profile| {
                            profile.id == identity.owner
                                && profile.credential_version == identity.credential_version
                        })
                    })
                });
                if !profile
                    .is_some_and(|profile| profile.is_admin && profile_scope(profile, query.user))
                {
                    return Err("Требуются права администратора".into());
                }
            }
            profiles.stamp
        };
        // Profiles lock is released before backup snapshot/restore I/O.
        let result = run(&reader, &stamp)?;
        if restore {
            *self.profiles.lock().unwrap_or_else(|e| e.into_inner()) = Store::default();
            *self
                .profile_security
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = ProfileSecurity::default();
            self.opds_revision.fetch_add(1, Ordering::AcqRel);
            self.opds_auth_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.sessions.revoke_all_profiles();
            *self.totp.lock().unwrap_or_else(|e| e.into_inner()) = TotpAttempts::default();
        }
        Ok(result)
    }

    pub(super) fn require_http_admin(
        &self,
        headers: &HeaderMap,
        admission: &Admission,
    ) -> Result<(), Rejection> {
        if !self.http_library_allowed(headers, admission.cookie_port) {
            return Err(Rejection::Unauthorized);
        }
        if !self.profile_transport(admission).permits(true) {
            return Err(Rejection::ProxyScope);
        }
        let profiles = self
            .profiles
            .lock()
            .map_err(|_| Rejection::Unavailable)?
            .browser_profiles(&self.file)
            .map_err(report)?;
        let bound = bound_profile(&profiles, admission.proxy_login.as_deref())?;
        let identity = self.sessions.http_owner(headers, admission.cookie_port);
        let profile = bound
            .or_else(|| {
                identity.as_ref().and_then(|(_, identity)| {
                    profiles.users.iter().find(|profile| {
                        profile.id == identity.owner
                            && profile.credential_version == identity.credential_version
                    })
                })
            })
            .ok_or(Rejection::Unauthorized)?;
        if profile.is_admin {
            Ok(())
        } else {
            Err(Rejection::ProxyScope)
        }
    }

    pub(crate) fn with_personal_profile<T>(
        &self,
        query: BrowserProfileRequest<'_>,
        run: impl FnOnce(&ReaderState, &str, &str) -> inpx_catalog::Result<T>,
    ) -> inpx_catalog::Result<T> {
        self.with_reader_profile(query, true, run)
    }

    fn with_reader_profile<T>(
        &self,
        query: BrowserProfileRequest<'_>,
        personal: bool,
        run: impl FnOnce(&ReaderState, &str, &str) -> inpx_catalog::Result<T>,
    ) -> inpx_catalog::Result<T> {
        // Get the current authorization and stamp after waiting for any pending
        // reader write. A settings save can replace the file while we queue.
        let reader = self
            .reader
            .lock()
            .map_err(|_| "Хранилище профилей недоступно")?;
        let (owner, stamp) = self.authorize_browser_profile(query, personal)?;
        run(&reader, &owner, &stamp)
    }

    pub(crate) fn reader_background(
        &self,
        headers: &HeaderMap,
        admission: &Admission,
        owner: &str,
        name: &str,
    ) -> Result<(&'static str, Vec<u8>), Rejection> {
        if !self.http_library_allowed(headers, admission.cookie_port) {
            return Err(Rejection::Unauthorized);
        }
        let token = headers
            .get("x-inpx-profile-token")
            .and_then(|header| header.to_str().ok())
            .unwrap_or_default();
        let reader = self.reader.lock().map_err(|_| Rejection::Unavailable)?;
        let identity = self
            .sessions
            .http_profile(headers, admission.cookie_port, token);
        let stamp = {
            let profiles = self
                .profiles
                .lock()
                .map_err(|_| Rejection::Unavailable)?
                .browser_profiles(&self.file)
                .map_err(report)?;
            let transport = self.profile_transport(admission);
            let bound = bound_profile(&profiles, admission.proxy_login.as_deref())?;
            let profile = if let Some(bound) = bound {
                Some(bound)
            } else if let Some((token, identity)) = identity {
                let current = profiles.users.iter().find(|profile| {
                    profile.id == identity.owner
                        && profile.credential_version == identity.credential_version
                });
                if current.is_none() {
                    self.sessions.revoke(&token);
                }
                current
            } else if token.is_empty()
                && !self.request_access.current().local_login_required()
                && !profiles.require_otp
            {
                profiles
                    .users
                    .iter()
                    .find(|profile| profile.id == "default" && profile.anonymous_profile)
            } else {
                None
            };
            let profile = profile
                .filter(|profile| transport.permits(profile.is_admin))
                .ok_or(Rejection::Unauthorized)?;
            if profile.id != owner {
                return Err(Rejection::ProxyScope);
            }
            profiles.stamp
        };
        reader
            .background(owner, &stamp, name)
            .map_err(report)?
            .ok_or(Rejection::Missing)
    }

    pub(crate) fn authorize_http_reader(
        &self,
        headers: &HeaderMap,
        admission: &Admission,
    ) -> Result<GenreFilter, ReaderAuthError> {
        if !self.http_library_allowed(headers, admission.cookie_port) {
            return Err(ReaderAuthError::NeedAccessToken);
        }
        let profiles = self
            .profiles
            .lock()
            .map_err(|_| ReaderAuthError::Unavailable)?
            .browser_profiles(&self.file)
            .map_err(|error| {
                let _ = report(error);
                ReaderAuthError::Unavailable
            })?;
        let policy = self.request_access.current();
        let transport = policy.profile_transport(admission.peer, admission.admin_client);
        let requested = headers
            .get("x-inpx-user-id")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .trim();
        let bound = match bound_profile(&profiles, admission.proxy_login.as_deref()) {
            Ok(profile) => profile.filter(|p| transport.permits(p.is_admin)),
            Err(Rejection::Blocked) => return Err(ReaderAuthError::Blocked),
            Err(_) => return Err(ReaderAuthError::Unavailable),
        };
        if let Some(profile) = bound {
            if !profile_scope(profile, requested) {
                return Err(ReaderAuthError::ProxyScope);
            }
            return Ok(profile.genre_filter.clone());
        }
        let required = transport == ProfileTransport::AdminOnly
            || policy.local_login_required()
            || profiles.require_otp;
        let token = headers
            .get("x-inpx-profile-token")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let identity = self
            .sessions
            .http_profile(headers, admission.cookie_port, token);
        if let Some((session_token, identity)) = identity {
            if let Some(profile) = profiles.users.iter().find(|profile| {
                profile.id == identity.owner
                    && profile.credential_version == identity.credential_version
            }) {
                if !transport.permits(profile.is_admin) || !profile_scope(profile, requested) {
                    if required {
                        return Err(ReaderAuthError::NeedProfileLogin);
                    }
                } else {
                    return Ok(profile.genre_filter.clone());
                }
            } else {
                self.sessions.revoke(&session_token);
                if required {
                    return Err(ReaderAuthError::NeedProfileLogin);
                }
            }
        } else if required {
            return Err(ReaderAuthError::NeedProfileLogin);
        }
        if !requested.is_empty()
            && let Some(profile) = profiles.users.iter().find(|profile| {
                profile.id == requested
                    && !profile.requires_login
                    && !profile.otp_required
                    && transport.permits(profile.is_admin)
            })
        {
            return Ok(profile.genre_filter.clone());
        }
        Ok(profiles
            .users
            .iter()
            .find(|profile| profile.id == "default")
            .map(|profile| profile.genre_filter.clone())
            .unwrap_or_default())
    }

    pub(crate) fn signed_cover_filter(
        &self,
        profile: &str,
        admission: &Admission,
    ) -> Result<GenreFilter, Rejection> {
        let transport = self.profile_transport(admission);
        let profiles = self
            .profiles
            .lock()
            .map_err(|_| Rejection::Unavailable)?
            .browser_profiles(&self.file)
            .map_err(report)?;
        // A shared OPDS login has no personal scope and uses the guest filter.
        let owner = if profile.is_empty() {
            "default"
        } else {
            profile
        };
        profiles
            .users
            .into_iter()
            .find(|user| {
                user.id == owner
                    && (profile.is_empty() || user.opds_enabled)
                    && transport.permits(user.is_admin)
            })
            .map(|user| user.genre_filter)
            .ok_or(Rejection::Blocked)
    }

    pub(crate) fn download_genre_filter(&self, grant: &Grant) -> Result<GenreFilter, Rejection> {
        if let Some(scope) = &grant.scope {
            return Ok(scope.genre_filter.clone());
        }
        let profiles = self
            .profiles
            .lock()
            .map_err(|_| Rejection::Unavailable)?
            .browser_profiles(&self.file)
            .map_err(report)?;
        Ok(profiles
            .users
            .iter()
            .find(|profile| profile.id == "default")
            .map(|profile| profile.genre_filter.clone())
            .unwrap_or_default())
    }

    pub(crate) fn profile_genre_filter(&self, owner: &str) -> GenreFilter {
        if owner.is_empty() {
            return GenreFilter::none();
        }
        let Ok(mut store) = self.profiles.lock() else {
            return GenreFilter::none();
        };
        let Ok(profiles) = store.browser_profiles(&self.file) else {
            return GenreFilter::none();
        };
        profiles
            .users
            .iter()
            .find(|profile| profile.id == owner)
            .map(|profile| profile.genre_filter.clone())
            .unwrap_or_default()
    }

    pub(crate) fn share_owner(&self, owner: &str) -> Option<(GenreFilter, bool)> {
        if owner.is_empty() {
            return None;
        }
        let mut store = self.profiles.lock().ok()?;
        let profiles = store.browser_profiles(&self.file).ok()?;
        profiles
            .users
            .iter()
            .find(|profile| profile.id == owner)
            .map(|profile| (profile.genre_filter.clone(), profile.is_admin))
    }

    pub(crate) fn shared_shelf_page(
        &self,
        owner: &str,
        shelf_id: &str,
        offset: usize,
        limit: usize,
        catalogue: &std::sync::RwLock<Option<inpx_catalog::standalone_catalogue::Catalogue>>,
    ) -> inpx_catalog::Result<Value> {
        self.with_reader_stamp(|reader, stamp| {
            let guard = catalogue.read().expect("open catalogue");
            let catalogue = guard
                .as_ref()
                .ok_or("Каталог недоступен. Перезапустите сервер.")?;
            reader.shared_shelf_page(owner, stamp, shelf_id, offset, limit, catalogue)
        })
    }

    pub(crate) fn shared_shelf_contains(
        &self,
        owner: &str,
        shelf_id: &str,
        book_uid: &str,
        catalogue: &std::sync::RwLock<Option<inpx_catalog::standalone_catalogue::Catalogue>>,
    ) -> inpx_catalog::Result<bool> {
        self.with_reader_stamp(|reader, stamp| {
            let guard = catalogue.read().expect("open catalogue");
            let catalogue = guard
                .as_ref()
                .ok_or("Каталог недоступен. Перезапустите сервер.")?;
            reader.shared_shelf_contains(owner, stamp, shelf_id, book_uid, catalogue)
        })
    }

    pub(crate) fn browser_reader(&self) -> inpx_catalog::Result<BrowserReader<'_>> {
        self.reader
            .lock()
            .map(BrowserReader)
            .map_err(|_| "Хранилище профилей недоступно".into())
    }

    pub(crate) fn discovery_scores(
        &self,
    ) -> inpx_catalog::Result<std::collections::HashMap<String, u64>> {
        self.with_reader_stamp(ReaderState::discovery_scores)
    }

    pub(crate) fn metadata_overrides(&self) -> inpx_catalog::Result<std::sync::Arc<Value>> {
        self.with_reader_stamp(ReaderState::metadata_overrides)
    }

    pub(crate) fn shared_discovery_config(&self) -> inpx_catalog::Result<Value> {
        self.with_reader_stamp(ReaderState::shared_discovery_config)
    }

    fn authorize_browser_profile(
        &self,
        query: BrowserProfileRequest<'_>,
        personal: bool,
    ) -> inpx_catalog::Result<(String, String)> {
        let browser = self
            .sessions
            .load(query.browser, query.token)
            .ok_or("need_profile_login")?;
        let profiles = self
            .profiles
            .lock()
            .map_err(|_| "Хранилище профилей недоступно")?
            .browser_profiles(&self.file)?;
        let requested = query.user.trim();
        let transport = self.profile_transport(query.admission);
        if let Some(profile) = bound_profile(&profiles, query.admission.proxy_login.as_deref())
            .map_err(|_| BLOCKED_PROFILE)?
        {
            if !transport.permits(profile.is_admin) {
                return Err("need_profile_login".into());
            }
            if !profile_scope(profile, requested) {
                return Err(PROXY_SCOPE.into());
            }
            if personal && profile.anonymous_profile {
                return Err("need_profile_login".into());
            }
            return Ok((profile.id.clone(), profiles.stamp));
        }
        let owner = browser
            .profile
            .as_ref()
            .map(|(_, identity)| identity.owner.as_str());
        let id = if requested.is_empty() {
            owner.unwrap_or("default")
        } else {
            requested
        };
        let profile = profiles
            .users
            .iter()
            .find(|user| user.id == id && transport.permits(user.is_admin))
            .ok_or("need_profile_login")?;
        if personal && profile.anonymous_profile {
            return Err("need_profile_login".into());
        }
        let authorized = browser.profile.as_ref().is_some_and(|(_, identity)| {
            identity.owner == id && identity.credential_version == profile.credential_version
        });
        if !authorized
            && (transport == ProfileTransport::AdminOnly
                || self.request_access.current().local_login_required()
                || profiles.require_otp
                || profile.otp_required
                || profile.requires_login
                || !query.token.is_empty()
                || owner.is_some())
        {
            return Err("need_profile_login".into());
        }
        Ok((profile.id.clone(), profiles.stamp))
    }

    pub(crate) fn kosync_settings(
        &self,
        profile: BrowserProfileRequest<'_>,
        peer: IpAddr,
        operation: &str,
        password: String,
    ) -> inpx_catalog::Result<Value> {
        let load = |owner: &str, stamp: &str| -> inpx_catalog::Result<_> {
            let mut profiles = self
                .profiles
                .lock()
                .map_err(|_| "Хранилище профилей недоступно")?;
            KoSync::find_personal_by_id(&mut profiles, &self.file, owner)?
                .filter(|current| current.stamp() == stamp)
                .ok_or_else(|| "need_profile_login".into())
        };
        let snapshot =
            self.with_reader_profile(profile, false, |_, owner, stamp| load(owner, stamp))?;
        let confirm = operation == "use-web-password";
        let client = peer.to_string();
        let rate = self.login_rate_policy();
        if confirm {
            let retry = self
                .attempts
                .lock()
                .map_err(|_| "Хранилище профилей недоступно")?
                .check(Kind::Profile, &client, now_ms(), rate, true);
            if retry != 0 {
                return Ok(serde_json::json!({
                    "error":"Слишком много попыток входа. Повторите позже.",
                    "errorCode":"INPX_LOGIN_RATE_LIMIT","retryAfterMs":u64::from(retry)*1000,
                }));
            }
        }
        let result = (|| {
            // Password verification and hashing must not block progress writes.
            let action = KoSync::prepare_settings(
                self.kosync_enabled(),
                &snapshot,
                snapshot.stamp(),
                operation,
                password,
            )?;
            self.with_reader_profile(profile, false, |_, owner, stamp| {
                let current = load(owner, stamp)?;
                if !snapshot.same_reader(&current) {
                    return Err("need_profile_login".into());
                }
                self.kosync
                    .lock()
                    .map_err(|_| "Хранилище KOSync недоступно")?
                    .finish_settings(&current, stamp, action)
            })
        })();
        if confirm {
            let outcome = match &result {
                Ok(_) => Some(true),
                Err(error) if error.to_string() == "INPX_INVALID_PROFILE_CREDENTIALS" => {
                    Some(false)
                }
                _ => None,
            };
            if let Ok(mut attempts) = self.attempts.lock() {
                attempts.finish(
                    Kind::Profile,
                    &client,
                    now_ms(),
                    rate,
                    rate.enabled,
                    outcome,
                );
            }
        }
        result
    }

    pub(crate) fn kosync_auth(
        &self,
        peer: IpAddr,
        user: &str,
        key: &str,
    ) -> Result<Session, Rejection> {
        let _permit = self
            .login_slots
            .take_interactive()
            .ok_or(Rejection::Unavailable)?;
        let client = peer.to_string();
        let rate = self.login_rate_policy();
        let retry = self
            .attempts
            .lock()
            .map_err(|_| Rejection::Unavailable)?
            .check(Kind::Opds, &client, now_ms(), rate, true);
        if retry != 0 {
            return Err(Rejection::RateLimited(retry));
        }
        let result = (|| -> inpx_catalog::Result<Option<Session>> {
            if !KoSync::valid_auth_input(self.kosync_enabled(), user, key) {
                return Ok(None);
            }
            let Some(profile) = ({
                let _reader = self
                    .reader
                    .lock()
                    .map_err(|_| "Хранилище профилей недоступно")?;
                let mut profiles = self
                    .profiles
                    .lock()
                    .map_err(|_| "Хранилище профилей недоступно")?;
                KoSync::find_personal_by_username(&mut profiles, &self.file, user)?
            }) else {
                return Ok(None);
            };
            let Some(pending) = ({
                let mut kosync = self
                    .kosync
                    .lock()
                    .map_err(|_| "Хранилище KOSync недоступно")?;
                kosync.prepare_authenticate(&profile, key)?
            }) else {
                return Ok(None);
            };
            KoSync::verify_authenticate(pending, key)
        })();
        let outcome = result.as_ref().ok().map(Option::is_some);
        if let Ok(mut attempts) = self.attempts.lock() {
            attempts.finish(Kind::Opds, &client, now_ms(), rate, rate.enabled, outcome);
        }
        result.map_err(report)?.ok_or(Rejection::Unauthorized)
    }

    pub(crate) fn kosync_progress(
        &self,
        request: ProgressRequest<'_>,
        book: impl FnOnce(&str) -> inpx_catalog::Result<Option<Book>>,
        fb2: impl FnOnce(&Book) -> inpx_catalog::Result<Option<PathBuf>>,
        notify: impl FnOnce(&str, &str),
    ) -> Result<Box<RawValue>, Rejection> {
        if !self.kosync_enabled() || !KoSync::valid_document(request.document) {
            return Err(Rejection::Unauthorized);
        }
        let map_err = |error: Box<dyn std::error::Error>| {
            if error.to_string() == "need_profile_login" {
                Rejection::Unauthorized
            } else {
                report(error)
            }
        };
        let read_profile = || {
            let mut profiles = self.profiles.lock().map_err(|_| Rejection::Unavailable)?;
            KoSync::find_personal_by_id(&mut profiles, &self.file, request.session.owner())
                .map_err(map_err)?
                .ok_or(Rejection::Unauthorized)
        };
        let original = {
            let _reader = self.reader.lock().map_err(|_| Rejection::Unavailable)?;
            read_profile()?
        };
        let prepared = {
            let mut kosync = self.kosync.lock().map_err(|_| Rejection::Unavailable)?;
            kosync
                .prepare_progress(&original, &request)
                .map_err(map_err)?
                .ok_or(Rejection::Unauthorized)?
        };
        let linked = match prepared.book_uid() {
            Some(uid) => book(uid).map_err(map_err)?,
            None => None,
        };
        // Other profile edits can checkpoint reading-lists.json during catalogue or FB2 I/O.
        // Revalidate the account and read the latest position under the same lock
        // as background writers. Never hold that lock during archive extraction.
        let current_profile = || {
            let profile = read_profile()?;
            if !original.same_reader(&profile) {
                return Err(Rejection::Unauthorized);
            }
            Ok(profile)
        };
        let mut build = Some(fb2);
        let (reader, profile, current, anchor) = loop {
            let reader = self.reader.lock().map_err(|_| Rejection::Unavailable)?;
            let profile = current_profile()?;
            let Some(book) = &linked else {
                break (reader, profile, Value::Null, None);
            };
            let current = reader
                .request(profile.id(), profile.stamp(), &book.uid, None)
                .map_err(map_err)?["progress"]
                .take();
            if !prepared.is_fb2() {
                break (reader, profile, current, None);
            }
            let anchor = self
                .kosync
                .lock()
                .map_err(|_| Rejection::Unavailable)?
                .lookup_anchor(&prepared, request.patch, &current)
                .ok()
                .flatten();
            if anchor.is_some() || build.is_none() {
                break (reader, profile, current, anchor);
            }
            drop(reader);
            if let Some(extract) = build.take()
                && let Ok(Some(source)) = extract(book)
            {
                let _ = KoSync::build_anchor(prepared.index_file(), &source, request.document);
            }
        };
        let saved_reader = if let (Some(linked), Some(patch)) = (&linked, request.patch) {
            if let Some(patch_data) =
                KoSync::compute_reader_patch(&prepared, &profile, patch, &current, anchor.as_ref())
            {
                // Check the authorization snapshot immediately before the conditional write.
                KoSync::require_profile_stamp_at(&self.file, profile.stamp()).map_err(map_err)?;
                Some(
                    reader
                        .request(
                            profile.id(),
                            profile.stamp(),
                            &linked.uid,
                            Some(&patch_data),
                        )
                        .map_err(map_err)?,
                )
            } else {
                None
            }
        } else {
            None
        };
        // A completed book can checkpoint the profile instead of appending to the journal.
        let profile = if saved_reader.is_some() {
            current_profile()?
        } else {
            profile
        };
        let (reply, changed) = {
            let mut kosync = self.kosync.lock().map_err(|_| Rejection::Unavailable)?;
            kosync
                .finish_progress(
                    &profile,
                    prepared,
                    &request,
                    linked.is_some(),
                    &current,
                    anchor,
                    saved_reader.as_ref(),
                )
                .map_err(map_err)?
        };
        drop(reader);
        if changed && let Some(book) = &linked {
            notify(profile.id(), &book.uid);
        }
        Ok(reply)
    }

    pub(crate) fn kosync_link(
        &self,
        uid: &str,
        ext: &str,
        raw: impl FnOnce() -> inpx_catalog::Result<PathBuf>,
    ) -> inpx_catalog::Result<()> {
        if !self.kosync_enabled() {
            return Ok(());
        }
        let needed = {
            let mut kosync = self
                .kosync
                .lock()
                .map_err(|_| "Хранилище KOSync недоступно")?;
            kosync.should_link(uid, ext)?
        };
        if !needed {
            return Ok(());
        }
        // Extract and fingerprint up to 64 MiB outside all Access mutexes.
        let (document, cache_file) = KoSync::prepare_link(raw)?;
        self.kosync
            .lock()
            .map_err(|_| "Хранилище KOSync недоступно")?
            .finish_link(uid, ext, document, &cache_file)
    }

    pub(crate) fn browser(
        &self,
        id: &str,
        supplied: &str,
        admission: &Admission,
    ) -> Result<BrowserAccess, Rejection> {
        let browser = self
            .sessions
            .load(id, supplied)
            .ok_or(Rejection::Unauthorized)?;
        let mut profiles = self
            .profiles
            .lock()
            .map_err(|_| Rejection::Unavailable)?
            .browser_profiles(&self.file)
            .map_err(report)?;
        let policy = self.request_access.current();
        let transport = policy.profile_transport(admission.peer, admission.admin_client);
        let profile = browser.profile.filter(|(token, identity)| {
            let current = profiles.users.iter().find(|user| {
                user.id == identity.owner && user.credential_version == identity.credential_version
            });
            if current.is_none() {
                self.sessions.revoke(token);
            }
            current.is_some_and(|user| transport.permits(user.is_admin))
        });
        let bound = bound_profile(&profiles, admission.proxy_login.as_deref()).map(|profile| {
            profile
                .filter(|profile| transport.permits(profile.is_admin))
                .map(|profile| profile.id.clone())
        });
        if transport == ProfileTransport::WithoutAdmin
            || transport == ProfileTransport::AdminOnly && profile.is_none()
        {
            profiles
                .users
                .retain(|profile| transport.permits(profile.is_admin));
            profiles
                .blocked_users
                .retain(|profile| transport.permits(profile.is_admin));
        }
        if let Ok(Some(owner)) = bound {
            let token = self.sessions.bind_proxy(id, &owner).map_err(report)?;
            return Ok(BrowserAccess {
                csrf: browser.csrf,
                owner: Some(owner),
                token,
                users: profiles.users,
                blocked_users: profiles.blocked_users,
                auth_policy: profiles.auth_policy,
                genre_filter_presets: profiles.genre_filter_presets,
                required: policy.local_login_required(),
                bound: true,
                stamp: profiles.stamp,
            });
        }
        self.sessions.clear_proxy(id);
        bound?;
        let (token, owner) = profile.map_or_else(
            || (String::new(), None),
            |(token, identity)| (token, Some(identity.owner)),
        );
        Ok(BrowserAccess {
            csrf: browser.csrf,
            owner,
            token,
            users: profiles.users,
            blocked_users: profiles.blocked_users,
            auth_policy: profiles.auth_policy,
            genre_filter_presets: profiles.genre_filter_presets,
            required: transport == ProfileTransport::AdminOnly
                || policy.local_login_required()
                || profiles.require_otp,
            bound: false,
            stamp: profiles.stamp,
        })
    }

    pub(crate) fn login(
        &self,
        browser: &str,
        admission: &Admission,
        login: &str,
        password: String,
        otp: String,
        trust: Option<(&str, bool)>,
    ) -> BrowserLogin {
        // Each scrypt verification needs 16 MiB. Queue before reserving a
        // rate-limit attempt and before locking the profile store.
        let Some(_permit) = self.login_slots.take_interactive() else {
            return BrowserLogin::Unavailable;
        };
        let client = admission.client.to_string();
        let rate = self.login_rate_policy();
        let request = profile_login::Request::browser(
            self.file.clone(),
            self.key_file.clone(),
            login,
            password,
            otp,
            trust,
        );
        let lookup = {
            let Ok(mut attempts) = self.attempts.lock() else {
                return BrowserLogin::Unavailable;
            };
            let retry = attempts.check(Kind::Profile, &client, now_ms(), rate, true);
            if retry != 0 {
                return BrowserLogin::RateLimited(retry);
            }
            drop(attempts);
            let Ok(mut profiles) = self.profiles.lock() else {
                if let Ok(mut attempts) = self.attempts.lock() {
                    attempts.finish(Kind::Profile, &client, now_ms(), rate, rate.enabled, None);
                }
                return BrowserLogin::Unavailable;
            };
            profile_login::prepare_login(request, &mut profiles)
        };
        let policy = self.request_access.current();
        let transport = policy.profile_transport(admission.peer, admission.admin_client);
        let verified = match lookup {
            Ok(profile_login::LoginLookup::Ready(prepared)) => {
                profile_login::verify_prepared(*prepared, &self.totp, |admin| {
                    transport.permits(admin)
                })
                .map(Some)
            }
            Ok(profile_login::LoginLookup::Missing(missing)) => {
                profile_login::dummy_verify(&missing);
                Ok(None)
            }
            Ok(profile_login::LoginLookup::Legacy) => {
                if let Ok(mut attempts) = self.attempts.lock() {
                    attempts.finish(Kind::Profile, &client, now_ms(), rate, rate.enabled, None);
                }
                return BrowserLogin::Unavailable;
            }
            Ok(profile_login::LoginLookup::Changed) => {
                Err("Файл профилей изменился, повторите операцию".into())
            }
            Err(error) => Err(error),
        };
        let decision = {
            let decision = match verified {
                Ok(Some(verified)) => (|| {
                    // Login may publish a password upgrade or trusted device.
                    let _reader = self
                        .reader
                        .lock()
                        .map_err(|_| "Хранилище профилей недоступно")?;
                    let mut profiles = self
                        .profiles
                        .lock()
                        .map_err(|_| "Хранилище профилей недоступно")?;
                    profile_login::finish_verified(verified, &mut profiles)
                })(),
                Ok(None) => Ok(profile_login::Decision::Denied),
                Err(error) => Err(error),
            };
            let outcome = match &decision {
                Ok(profile_login::Decision::Accepted(_)) => Some(true),
                Ok(profile_login::Decision::Denied | profile_login::Decision::RoleDenied) => {
                    Some(false)
                }
                _ => None,
            };
            if let Ok(mut attempts) = self.attempts.lock() {
                attempts.finish(
                    Kind::Profile,
                    &client,
                    now_ms(),
                    rate,
                    rate.enabled,
                    outcome,
                );
            }
            decision
        };
        match decision {
            Ok(profile_login::Decision::Accepted(user)) => {
                let identity = Identity {
                    owner: user.user_id.clone(),
                    credential_version: user.credential_version,
                };
                match self.sessions.login(browser, identity) {
                    Ok(token) => BrowserLogin::Accepted {
                        user: user.user_id,
                        token,
                        device: user.device_grant,
                    },
                    Err(_) => BrowserLogin::Unavailable,
                }
            }
            Ok(profile_login::Decision::NeedOtp) => BrowserLogin::NeedOtp,
            Ok(profile_login::Decision::NeedOtpSetup) => BrowserLogin::NeedOtpSetup,
            Ok(profile_login::Decision::RoleDenied)
                if transport == ProfileTransport::WithoutAdmin =>
            {
                if !policy.admin_range_permits(admission.admin_client) {
                    BrowserLogin::AdminRestricted {
                        message: "Вход администратора разрешён только с адресов, указанных в настройках сервера.",
                        code: "INPX_ADMIN_ADDRESS_DENIED",
                    }
                } else {
                    BrowserLogin::AdminRestricted {
                        message: "Вход администратора через прокси запрещён. Откройте библиотеку по прямому адресу сервера.",
                        code: "INPX_ADMIN_DIRECT_ONLY",
                    }
                }
            }
            Ok(profile_login::Decision::Denied | profile_login::Decision::RoleDenied) => {
                BrowserLogin::Invalid
            }
            _ => BrowserLogin::Unavailable,
        }
    }

    pub(crate) fn check(
        &self,
        request: &Request<impl Sized>,
        admission: &Admission,
        resource: Resource,
    ) -> Result<Grant, Rejection> {
        self.check_with_opds(request, admission, resource, &self.opds(), &mut None)
    }

    pub(crate) fn opds_catalogue(
        &self,
        request: &Request<impl Sized>,
        admission: &Admission,
        policy: &LiveOpds,
        reading: Option<bool>,
    ) -> Result<(Grant, Option<PublishedReading>), Rejection> {
        // Only feeds that display personal shelves need to serialize with progress writes.
        let mut reader = reading
            .map(|_| self.reader.lock().map_err(|_| Rejection::Unavailable))
            .transpose()?;
        let grant =
            self.check_with_opds(request, admission, Resource::Catalogue, policy, &mut reader)?;
        if self.library.protected()
            && !grant.authenticated
            && !self.http_library_allowed(request.headers(), admission.cookie_port)
        {
            return Err(Rejection::Unauthorized);
        }
        let Some(reader) = reader else {
            return Ok((grant, None));
        };
        let published = || {
            let profiles = self
                .profiles
                .lock()
                .map_err(|_| Rejection::Unavailable)?
                .browser_profiles(&self.file)
                .map_err(report)?;
            reader
                .published_reading(&grant.profile_stamp, profiles)
                .map_err(report)
        };
        let data = match published() {
            Ok(data) => Some(data),
            Err(error) if reading == Some(true) => return Err(error),
            Err(_) => None,
        };
        Ok((grant, data))
    }

    pub(crate) fn opds(&self) -> Arc<LiveOpds> {
        self.opds.read().expect("OPDS policy").clone()
    }

    pub(crate) fn set_opds(&self, policy: LiveOpds) {
        *self.opds.write().expect("OPDS policy") = Arc::new(policy);
        self.opds_revision.fetch_add(1, Ordering::AcqRel);
        self.opds_auth_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn authorize_opds<'a>(
        &'a self,
        request: opds_access::Request<'_>,
        reader: &mut Option<MutexGuard<'a, ReaderState>>,
    ) -> Result<Decision, Rejection> {
        for _ in 0..2 {
            let prepared = {
                let mut profiles = self.profiles.lock().map_err(|_| Rejection::Unavailable)?;
                opds_access::prepare_authorize(&mut profiles, &request).map_err(report)?
            };
            let decision = match prepared {
                opds_access::Prepared::Done(decision) => decision,
                opds_access::Prepared::Verify(pending) => {
                    // Never hold the reader or profile store during password work.
                    let resume = reader.take().is_some();
                    let verified = opds_access::verify_prepared(*pending).map_err(report)?;
                    // Even a download can upgrade a legacy password on disk.
                    let guard = self.reader.lock().map_err(|_| Rejection::Unavailable)?;
                    let decision = {
                        let mut profiles =
                            self.profiles.lock().map_err(|_| Rejection::Unavailable)?;
                        opds_access::finish_verified(&mut profiles, verified).map_err(report)?
                    };
                    if resume {
                        *reader = Some(guard);
                    }
                    decision
                }
            };
            if !matches!(decision, Decision::Unavailable) {
                return Ok(decision);
            }
        }
        Ok(Decision::Unavailable)
    }

    fn check_with_opds<'a>(
        &'a self,
        request: &Request<impl Sized>,
        admission: &Admission,
        resource: Resource,
        policy: &LiveOpds,
        reader: &mut Option<MutexGuard<'a, ReaderState>>,
    ) -> Result<Grant, Rejection> {
        let scope =
            url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
                .find(|(name, _)| name == "user")
                .map(|(_, value)| value.into_owned())
                .unwrap_or_default();
        let mut values = request.headers().get_all(header::AUTHORIZATION).iter();
        let supplied = values.next().map(HeaderValue::as_bytes);
        let authorization = if values.next().is_none() {
            supplied
        } else {
            Some(&[][..])
        };
        let profile_token = if resource == Resource::Download {
            request
                .headers()
                .get("x-inpx-profile-token")
                .and_then(|header| header.to_str().ok())
                .unwrap_or_default()
        } else {
            ""
        };
        let local =
            self.sessions
                .http_profile(request.headers(), admission.cookie_port, profile_token);
        if local.is_some() || admission.proxy_login.is_some() {
            let profiles = self
                .profiles
                .lock()
                .map_err(|_| Rejection::Unavailable)?
                .browser_profiles(&self.file)
                .map_err(report)?;
            let transport = self.profile_transport(admission);
            if let Some(profile) = bound_profile(&profiles, admission.proxy_login.as_deref())?
                .filter(|profile| transport.permits(profile.is_admin))
            {
                if !profile_scope(profile, scope.trim()) {
                    return Err(Rejection::ProxyScope);
                }
                return Ok(profile_grant(profile, &profiles.stamp));
            }
            if let Some((token, owner)) = local {
                let browser_auth_required = self.request_access.current().local_login_required()
                    || profiles.require_otp
                    || transport == ProfileTransport::AdminOnly;
                let profile = profiles.users.iter().find(|profile| {
                    profile.id == owner.owner
                        && profile.credential_version == owner.credential_version
                });
                match profile {
                    Some(profile)
                        if transport.permits(profile.is_admin)
                            && (browser_auth_required || resource == Resource::Download) =>
                    {
                        if !profile_scope(profile, scope.trim()) {
                            return Err(Rejection::Unauthorized);
                        }
                        let mut grant = profile_grant(profile, &profiles.stamp);
                        grant.authenticated = browser_auth_required;
                        return Ok(grant);
                    }
                    Some(_) => (),
                    None => self.sessions.revoke(&token),
                }
            }
        }
        let require_profile = self.request_access.current().local_login_required();
        let opds_enabled = policy.route.is_some();
        let opds_revision = self.opds_revision.load(Ordering::Acquire);
        let lookup = |authorization| opds_access::Request {
            profile_file: &self.file,
            shared: policy.shared.as_ref(),
            require_profile,
            opds_enabled,
            resource,
            scope: &scope,
            authorization,
        };
        let mut decision = self.authorize_opds(lookup(None), reader)?;
        if let Some(auth_bytes) = authorization
            && matches!(decision, Decision::Deny)
        {
            let client = admission.client.to_string();
            let rate = self.login_rate_policy();
            let blocked = self
                .attempts
                .lock()
                .map_err(|_| Rejection::Unavailable)?
                .check(Kind::Opds, &client, now_ms(), rate, false);
            if blocked != 0 {
                return Err(Rejection::RateLimited(blocked));
            }
            if let Ok(Some(stamp)) = opds_access::current_stamp(&self.file) {
                let key = opds_cache_key(
                    auth_bytes,
                    &stamp,
                    &scope,
                    resource,
                    opds_revision,
                    require_profile,
                    opds_enabled,
                );
                let hit = self
                    .opds_auth_cache
                    .lock()
                    .map_err(|_| Rejection::Unavailable)?
                    .get(&key, Instant::now());
                if let Some(grant) = hit
                    && self.opds_revision.load(Ordering::Acquire) == opds_revision
                {
                    return Ok(grant);
                }
            }
            // A cached OPDS grant needs no password work. For misses, share
            // the same scrypt capacity with logins from the web and reader.
            // Login workers acquire their slot before taking the reader lock.
            let resume = reader.take().is_some();
            let _permit = self
                .login_slots
                .take_interactive()
                .ok_or(Rejection::Unavailable)?;
            if resume {
                *reader = Some(self.reader.lock().map_err(|_| Rejection::Unavailable)?);
            }
            let retry = self
                .attempts
                .lock()
                .map_err(|_| Rejection::Unavailable)?
                .check(Kind::Opds, &client, now_ms(), rate, true);
            if retry != 0 {
                return Err(Rejection::RateLimited(retry));
            }
            let verified = self.authorize_opds(lookup(Some(auth_bytes)), reader);
            let outcome = match &verified {
                Ok(Decision::Allow(grant)) if grant.authenticated => Some(true),
                Ok(Decision::Deny) => Some(false),
                _ => None,
            };
            if let Ok(mut attempts) = self.attempts.lock() {
                attempts.finish(Kind::Opds, &client, now_ms(), rate, rate.enabled, outcome);
            }
            decision = verified?;
            if let Decision::Allow(grant) = &decision
                && grant.authenticated
                && self.opds_revision.load(Ordering::Acquire) == opds_revision
            {
                let key = opds_cache_key(
                    auth_bytes,
                    &grant.profile_stamp,
                    &scope,
                    resource,
                    opds_revision,
                    require_profile,
                    opds_enabled,
                );
                if let Ok(mut cache) = self.opds_auth_cache.lock() {
                    cache.insert(key, grant.clone(), Instant::now());
                }
            }
        }
        match decision {
            Decision::Allow(grant) => Ok(grant),
            Decision::Deny => Err(Rejection::Unauthorized),
            Decision::Missing => Err(Rejection::Missing),
            Decision::Unavailable => Err(Rejection::Unavailable),
        }
    }
}

fn bound_profile<'a>(
    profiles: &'a BrowserProfiles,
    login: Option<&str>,
) -> Result<Option<&'a BrowserProfile>, Rejection> {
    let Some(login) = login.filter(|_| !profiles.require_otp) else {
        return Ok(None);
    };
    if profiles
        .blocked_logins
        .iter()
        .any(|blocked| blocked == login)
    {
        return Err(Rejection::Blocked);
    }
    Ok(profiles.users.iter().find(|profile| profile.login == login))
}

pub(crate) fn profile_scope(profile: &BrowserProfile, requested: &str) -> bool {
    requested.is_empty() || requested == profile.id || requested == profile.login
}

fn profile_grant(profile: &BrowserProfile, stamp: &str) -> Grant {
    Grant {
        scope: Some(Scope {
            id: profile.id.clone(),
            preferred_format: profile.preferred_format.clone(),
            genre_filter: profile.genre_filter.clone(),
        }),
        authenticated: true,
        profile_stamp: stamp.into(),
    }
}

fn report(_error: Box<dyn std::error::Error>) -> Rejection {
    log::error!(target: "inpx::auth", "Ошибка хранилища учётных данных OPDS");
    Rejection::Unavailable
}

pub(crate) fn private(headers: &mut HeaderMap) {
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    let scope = HeaderValue::from_static("Authorization, Cookie");
    if !headers
        .get_all(header::VARY)
        .iter()
        .any(|value| value == scope)
    {
        headers.append(header::VARY, scope);
    }
}

impl Rejection {
    pub(crate) fn content_response(self, headers: &HeaderMap) -> Response<Body> {
        let mut response = self.response();
        // HTTP LAN pages may have no Fetch Metadata headers. Image requests still
        // send an image Accept header and the referring page.
        let image = match headers.get("sec-fetch-dest") {
            Some(destination) => destination == "image",
            None => {
                headers.contains_key(header::REFERER)
                    && headers
                        .get(header::ACCEPT)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|s| s.split(',').any(|t| t.trim_start().starts_with("image/")))
            }
        };
        if image {
            response.headers_mut().remove(header::WWW_AUTHENTICATE);
        }
        response
    }

    pub(crate) fn response(self) -> Response<Body> {
        let status = match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Blocked | Self::ProxyScope => StatusCode::FORBIDDEN,
            Self::Missing => StatusCode::NOT_FOUND,
            Self::RateLimited(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        };
        let mut response = error(status);
        let headers = response.headers_mut();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        match self {
            Self::Unauthorized => {
                headers.insert(
                    header::WWW_AUTHENTICATE,
                    HeaderValue::from_static("Basic realm=\"inpx-web OPDS\", charset=\"UTF-8\""),
                );
            }
            Self::RateLimited(seconds) => {
                headers.insert(header::RETRY_AFTER, HeaderValue::from(seconds));
            }
            _ => (),
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use inpx_catalog::opds_access::{Grant, Resource, Scope};

    use super::{OPDS_AUTH_CACHE_MAX_ENTRIES, OPDS_AUTH_CACHE_TTL, OpdsAuthCache, opds_cache_key};

    #[test]
    fn kosync_progress_during_delivery() -> inpx_catalog::Result<()> {
        use super::{Access, LiveOpds, ProgressRequest, Rejection};
        use crate::request_access::{Live, Services, Standalone};
        use serde_json::{Value, json};
        use std::{fs, sync::Arc};

        let dir = tempfile::tempdir()?;
        let data = dir.path();
        let config = json!({});
        let policy = Standalone::new(&config, "", Services::new(&config, ""))?;
        let access = Access::new(
            data,
            &config,
            true,
            LiveOpds::new(None, &config, None)?,
            Arc::new(Live::new(policy)),
            2,
            None,
        )?;
        let user = json!({"id":"alice","login":"alice","passwordHash":"hash"});
        let admin = json!({"id":"admin","login":"admin","passwordHash":"hash","isAdmin":true,"opdsEnabled":false});
        fs::write(&access.file, json!({"users":[admin, user]}).to_string())?;
        let key = "1234567890abcdef1234567890abcdef";
        let document = "0123456789abcdef0123456789abcdef";
        // Legacy KOSync fixture stores SHA-256 of the supplied device key.
        let verifier = "cc75443d8979fe5cdbdf2de55b822ec8b63bc55348c2e451b46b19f4746885ca";
        fs::write(
            data.join("kosync.json"),
            json!({
                "accounts":{"alice":{"verifier":verifier}},
                "books":{(document):{"bookUid":"book","ext":"epub"}}
            })
            .to_string(),
        )?;
        let session = access
            .kosync_auth("127.0.0.1".parse()?, "alice", key)
            .ok()
            .expect("authenticated KOReader");
        let sync = |percentage: f64, blocked: bool| {
            let patch = serde_json::from_value(json!({
                "document":document,"progress":"page 3","percentage":percentage,"device":"test"
            }))
            .unwrap();
            access.kosync_progress(
                ProgressRequest {
                    session: &session,
                    document,
                    patch: Some(&patch),
                },
                |uid| {
                    // Commit the concurrent write after authorization but before reading progress.
                    if blocked {
                        let mut data: Value = serde_json::from_slice(&fs::read(&access.file)?)?;
                        data["users"][1]["blocked"] = true.into();
                        fs::write(&access.file, data.to_string())?;
                    } else {
                        let before = access.profile_stamp()?;
                        access.record_deliveries("alice", "web", &[(uid.into(), "epub".into())])?;
                        assert_eq!(
                            access.profile_stamp()?,
                            before,
                            "OPDS cache key must stay valid"
                        );
                        access.with_reader_stamp(|reader, stamp| {
                            reader.record_notification(stamp, "alice", json!({"id":"test"}))
                        })?;
                    }
                    Ok(Some(serde_json::from_value(json!({
                        "_uid":uid,"folder":"test","file":"1","ext":"epub"
                    }))?))
                },
                |_| unreachable!(),
                |_, _| {},
            )
        };
        assert!(
            sync(0.3, false).is_ok(),
            "KOSync unavailable after delivery"
        );
        let position = access
            .with_reader_stamp(|reader, stamp| reader.request("alice", stamp, "book", None))?;
        assert_eq!(position["progress"]["percent"], 0.3);
        let profiles: Value = serde_json::from_slice(&fs::read(&access.file)?)?;
        assert!(profiles["users"][1].get("deliveryHistory").is_none());
        assert!(data.join("delivery-history.log").is_file());
        assert!(
            sync(1.0, false).is_ok(),
            "completion must survive a checkpoint"
        );
        let position = access
            .with_reader_stamp(|reader, stamp| reader.request("alice", stamp, "book", None))?;
        assert_eq!(position["progress"]["percent"], 1.0);
        assert!(matches!(sync(0.5, true), Err(Rejection::Unauthorized)));
        Ok(())
    }

    fn sample_grant(id: &str, stamp: &str) -> Grant {
        Grant {
            scope: Some(Scope {
                id: id.into(),
                preferred_format: "fb2".into(),
                genre_filter: inpx_catalog::genre_filter::GenreFilter::none(),
            }),
            authenticated: true,
            profile_stamp: stamp.into(),
        }
    }

    #[test]
    fn opds_auth_cache_hit_ttl_bound_and_clear() {
        let mut cache = OpdsAuthCache::default();
        let start = Instant::now();
        let key = opds_cache_key(
            b"Basic dXNlcjpwYXNz",
            "stamp-1",
            "alice",
            Resource::Catalogue,
            0,
            true,
            true,
        );
        cache.insert(key, sample_grant("alice", "stamp-1"), start);

        let hit = cache.get(&key, start + Duration::from_secs(10));
        assert_eq!(
            hit.as_ref()
                .and_then(|g| g.scope.as_ref())
                .map(|s| s.id.as_str()),
            Some("alice")
        );
        assert!(hit.unwrap().authenticated);

        // Expired after 30s TTL.
        assert!(cache.get(&key, start + OPDS_AUTH_CACHE_TTL).is_none());

        // Clear removes active entries immediately.
        cache.insert(key, sample_grant("alice", "stamp-1"), start);
        cache.clear();
        assert!(cache.get(&key, start).is_none());

        // Bounded to OPDS_AUTH_CACHE_MAX_ENTRIES (512).
        for i in 0..(OPDS_AUTH_CACHE_MAX_ENTRIES + 20) {
            let auth = format!("Basic user-{i}");
            let k = opds_cache_key(
                auth.as_bytes(),
                "stamp-1",
                "",
                Resource::Catalogue,
                0,
                true,
                true,
            );
            cache.insert(
                k,
                sample_grant(&format!("u-{i}"), "stamp-1"),
                start + Duration::from_millis(i as u64),
            );
        }
        assert!(cache.entries.len() <= OPDS_AUTH_CACHE_MAX_ENTRIES);
    }

    #[test]
    fn opds_auth_cache_key_isolates_all_dimensions() {
        let base = opds_cache_key(
            b"Basic A",
            "stamp-1",
            "alice",
            Resource::Catalogue,
            1,
            true,
            true,
        );
        assert_ne!(
            base,
            opds_cache_key(
                b"Basic B",
                "stamp-1",
                "alice",
                Resource::Catalogue,
                1,
                true,
                true
            )
        );
        assert_ne!(
            base,
            opds_cache_key(
                b"Basic A",
                "stamp-2",
                "alice",
                Resource::Catalogue,
                1,
                true,
                true
            )
        );
        assert_ne!(
            base,
            opds_cache_key(
                b"Basic A",
                "stamp-1",
                "bob",
                Resource::Catalogue,
                1,
                true,
                true
            )
        );
        assert_ne!(
            base,
            opds_cache_key(
                b"Basic A",
                "stamp-1",
                "alice",
                Resource::Download,
                1,
                true,
                true
            )
        );
        assert_ne!(
            base,
            opds_cache_key(
                b"Basic A",
                "stamp-1",
                "alice",
                Resource::Catalogue,
                2,
                true,
                true
            )
        );
        assert_ne!(
            base,
            opds_cache_key(
                b"Basic A",
                "stamp-1",
                "alice",
                Resource::Catalogue,
                1,
                false,
                true
            )
        );
        assert_ne!(
            base,
            opds_cache_key(
                b"Basic A",
                "stamp-1",
                "alice",
                Resource::Catalogue,
                1,
                true,
                false
            )
        );
    }
}
