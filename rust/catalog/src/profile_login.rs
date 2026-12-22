use std::path::{Path, PathBuf};
use std::sync::Mutex;

use inpx_auth_state::totp_attempts::TotpAttempts;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::access_runtime::now_ms;
use crate::crypto_support::Secret;
use crate::genre_filter::{GenreFilter, GenreFilterPreset};
use crate::profile_store::{Account, CHANGED, CredentialPatch, Lookup, Policy, Snapshot};
use crate::{Result, profile_password, profile_second_factor, trusted_devices};

pub use crate::profile_store::Store;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    #[serde(flatten)]
    source: Source,
    key_file: PathBuf,
    password: Secret,
    otp: Option<Secret>,
    trusted_device_token: Secret,
    remember_device: bool,
}

#[derive(Deserialize)]
#[serde(tag = "source", rename_all = "camelCase")]
enum Source {
    Registry { file: PathBuf, login: String },
    Profile { profile: Box<LegacyProfile> },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyProfile {
    #[serde(flatten)]
    account: Account,
    profile_auth_policy: Policy,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Decision {
    Denied,
    RoleDenied,
    NeedOtp,
    NeedOtpSetup,
    Legacy,
    Accepted(Accepted),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Accepted {
    pub user_id: String,
    #[serde(skip)]
    pub credential_version: [u8; 32],
    #[serde(skip_serializing_if = "Option::is_none")]
    patch: Option<CredentialPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_grant: Option<DeviceGrant>,
}

impl Request {
    pub fn browser(
        file: PathBuf,
        key_file: PathBuf,
        login: &str,
        password: String,
        otp: String,
        trust: Option<(&str, bool)>,
    ) -> Self {
        Self {
            source: Source::Registry {
                file,
                login: login
                    .trim_matches(crate::fb2_prepare::js_space)
                    .to_lowercase(),
            },
            key_file,
            password: Secret::new(password),
            otp: Some(Secret::new(otp)),
            trusted_device_token: Secret::new(trust.map_or("", |(token, _)| token).to_owned()),
            remember_device: trust.is_some_and(|(_, remember)| remember),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProfile {
    pub id: String,
    pub login: String,
    pub name: String,
    pub is_admin: bool,
    pub anonymous_profile: bool,
    pub personal_recommendations_enabled: bool,
    pub requires_login: bool,
    pub opds_enabled: bool,
    pub opds_auth_enabled: bool,
    pub otp_enabled: bool,
    pub otp_required: bool,
    pub genre_filter: GenreFilter,
    #[serde(skip)]
    pub otp_required_individual: bool,
    #[serde(skip)]
    pub blocked: bool,
    #[serde(skip)]
    pub preferred_format: String,
    #[serde(skip)]
    pub credential_version: [u8; 32],
}

pub struct BrowserProfiles {
    pub users: Vec<BrowserProfile>,
    pub blocked_logins: Vec<String>,
    pub blocked_users: Vec<BrowserProfile>,
    pub require_otp: bool,
    pub auth_policy: serde_json::Value,
    pub genre_filter_presets: Vec<GenreFilterPreset>,
    pub stamp: String,
}

fn anonymous_profile(user: &Account) -> bool {
    user.id == "default" && !user.is_admin && user.password_hash.is_empty() && user.login.is_empty()
}

impl Store {
    /// Use the cached profile projection without constructing every browser profile.
    pub fn can_record_delivery(&mut self, path: &Path, owner: &str) -> Result<bool> {
        let Snapshot::Ready(document, _) = self.snapshot(path)? else {
            return Err("Файл профилей недоступен".into());
        };
        Ok(document
            .users
            .iter()
            .any(|(_, user)| user.id == owner && !user.blocked && !anonymous_profile(user)))
    }

    pub fn browser_profiles(&mut self, path: &Path) -> Result<BrowserProfiles> {
        let Snapshot::Ready(document, stamp) = self.snapshot(path)? else {
            return Err("Файл профилей недоступен".into());
        };
        let require_otp = document.policy.otp_required;
        let (users, blocked_users) = document
            .users
            .iter()
            .map(|(_, user)| {
                let anonymous_profile = anonymous_profile(user);
                BrowserProfile {
                    id: user.id.clone(),
                    login: user.login.clone(),
                    name: if anonymous_profile {
                        "Без профиля".into()
                    } else {
                        user.name.clone()
                    },
                    is_admin: user.is_admin,
                    anonymous_profile,
                    personal_recommendations_enabled: user.personal_recommendations_enabled,
                    requires_login: !user.password_hash.is_empty(),
                    opds_enabled: user.opds_enabled,
                    opds_auth_enabled: user.opds_auth_enabled,
                    otp_enabled: user.profile_totp.is_some(),
                    otp_required: require_otp || user.otp_required,
                    genre_filter: user.genre_filter.clone(),
                    otp_required_individual: user.otp_required,
                    blocked: user.blocked,
                    preferred_format: user.default_opds_format.clone(),
                    credential_version: credential_version(
                        user,
                        document.policy,
                        &user.password_hash,
                    ),
                }
            })
            .partition(|user| !user.blocked);
        Ok(BrowserProfiles {
            users,
            blocked_users,
            blocked_logins: document
                .users
                .iter()
                .filter(|(_, user)| user.blocked)
                .map(|(_, user)| user.login.clone())
                .collect(),
            require_otp,
            auth_policy: serde_json::to_value(document.policy)?,
            genre_filter_presets: document.genre_filter_presets.clone(),
            stamp: stamp.to_owned(),
        })
    }
}

fn credential_version(account: &Account, policy: Policy, password_hash: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(account.login.as_bytes());
    hash.update([0]);
    hash.update(password_hash.as_bytes());
    hash.update([
        0,
        u8::from(account.otp_required),
        u8::from(policy.otp_required),
    ]);
    if let Some(totp) = &account.profile_totp {
        hash.update([1]);
        hash.update(totp.encrypted_secret().as_bytes());
    }
    hash.finalize().into()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceGrant {
    pub token: String,
    pub max_age_seconds: u32,
}

/// Opaque wrapper holding the submitted password for timing-equalized dummy verification.
pub struct MissingLogin(Secret);

/// Result of the fast, lock-held lookup phase of profile authentication.
pub enum LoginLookup {
    Legacy,
    Missing(MissingLogin),
    Changed,
    Ready(Box<PreparedLogin>),
}

/// Owned snapshot of an account and request parameters, ready for CPU-intensive
/// password and TOTP verification without holding the profile store mutex.
pub struct PreparedLogin {
    profile: Account,
    policy: Policy,
    snapshot: Option<PathBuf>,
    key_file: PathBuf,
    password: Secret,
    otp: Option<Secret>,
    trusted_device_token: Secret,
    remember_device: bool,
}

/// Result of unlocked cryptographic verification, ready to be committed to `Store`.
pub struct VerifiedLogin {
    decision: Decision,
    snapshot: Option<(PathBuf, Account, Policy)>,
    patch: Option<CredentialPatch>,
}

/// Phase 1 (fast, under store lock): load and clone the account snapshot.
pub fn prepare_login(request: Request, store: &mut Store) -> Result<LoginLookup> {
    let Request {
        source,
        key_file,
        password,
        otp,
        trusted_device_token,
        remember_device,
    } = request;
    let (profile, policy, snapshot) = match source {
        Source::Registry { file, login } => match store.lookup(&file, &login)? {
            Lookup::Legacy => return Ok(LoginLookup::Legacy),
            Lookup::Missing => return Ok(LoginLookup::Missing(MissingLogin(password))),
            Lookup::Changed => return Ok(LoginLookup::Changed),
            Lookup::Found(account, policy, _) => (account.clone(), policy, Some(file)),
        },
        Source::Profile { profile } => (profile.account, profile.profile_auth_policy, None),
    };
    Ok(LoginLookup::Ready(Box::new(PreparedLogin {
        profile,
        policy,
        snapshot,
        key_file,
        password,
        otp,
        trusted_device_token,
        remember_device,
    })))
}

/// Equalizes response timing for unknown logins without holding the profile store lock.
pub fn dummy_verify(missing: &MissingLogin) {
    profile_password::dummy_verify(missing.0.text().as_bytes());
}

/// Phase 2 (CPU-intensive, no store lock): verify scrypt password, role, TOTP,
/// and compute any legacy SHA-256 -> scrypt password upgrade hash.
pub fn verify_prepared(
    prepared: PreparedLogin,
    attempts: &Mutex<TotpAttempts>,
    permits: impl FnOnce(bool) -> bool,
) -> Result<VerifiedLogin> {
    let PreparedLogin {
        profile,
        policy,
        snapshot,
        key_file,
        password,
        otp,
        trusted_device_token,
        remember_device,
    } = prepared;
    let password = password.text().as_bytes();
    if profile.blocked {
        profile_password::dummy_verify(password);
        return Ok(VerifiedLogin {
            decision: Decision::Denied,
            snapshot: None,
            patch: None,
        });
    }
    if !profile_password::verify(&profile.password_hash, profile.login.as_bytes(), password)? {
        return Ok(VerifiedLogin {
            decision: Decision::Denied,
            snapshot: None,
            patch: None,
        });
    }
    // A policy-specific error requires a valid password. Check the role before
    // requesting or consuming a second factor or writing any credential changes.
    if !permits(profile.is_admin) {
        return Ok(VerifiedLogin {
            decision: Decision::RoleDenied,
            snapshot: None,
            patch: None,
        });
    }
    if (profile.otp_required || policy.otp_required) && profile.profile_totp.is_none() {
        return Ok(VerifiedLogin {
            decision: Decision::NeedOtpSetup,
            snapshot: None,
            patch: None,
        });
    }

    let mut patch = CredentialPatch::default();
    let mut device_grant = None;
    if let Some(state) = profile.profile_totp.clone() {
        let code = otp.as_ref().map(Secret::text);
        let token = trusted_device_token.text();
        let now = now_ms();
        let trust_enabled = policy.trusted_browsers_enabled;
        if code == Some("") {
            if !trust_enabled
                || !trusted_devices::recognizes(&profile.profile_trusted_devices, token, now)
            {
                return Ok(VerifiedLogin {
                    decision: Decision::NeedOtp,
                    snapshot: None,
                    patch: None,
                });
            }
        } else {
            if !attempts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .allows(&profile.id, now)
            {
                log::debug!(target: "inpx::auth", "otp=rate-limited");
                return Ok(VerifiedLogin {
                    decision: Decision::Denied,
                    snapshot: None,
                    patch: None,
                });
            }
            let remember = (trust_enabled && remember_device).then(|| trusted_devices::Remember {
                devices: profile.profile_trusted_devices.clone(),
                replaced: token.into(),
                days: policy.trusted_browser_days,
            });
            let accepted = code
                .map(|code| {
                    profile_second_factor::consume(
                        &key_file,
                        &profile.id,
                        state,
                        code,
                        now,
                        remember,
                    )
                })
                .transpose()?
                .flatten();
            let mut attempts = attempts.lock().unwrap_or_else(|e| e.into_inner());
            let Some(result) = accepted else {
                attempts.failed(&profile.id, now);
                log::debug!(target: "inpx::auth", "otp=rejected");
                return Ok(VerifiedLogin {
                    decision: Decision::Denied,
                    snapshot: None,
                    patch: None,
                });
            };
            attempts.reset(&profile.id);
            patch.profile_totp = Some(Some(result.state));
            if let Some(grant) = result.grant {
                patch.profile_trusted_devices = Some(grant.devices);
                device_grant = Some(DeviceGrant {
                    token: grant.token,
                    max_age_seconds: grant.max_age_seconds,
                });
            }
        }
    }

    // An accepted 64-character hash is the legacy SHA-256 format.
    if profile.password_hash.len() == 64 {
        patch.password_hash = Some(profile_password::hash(password)?);
    }
    let credential_version = credential_version(
        &profile,
        policy,
        patch
            .password_hash
            .as_deref()
            .unwrap_or(&profile.password_hash),
    );
    let (accepted_patch, store_patch) = if snapshot.is_some() {
        (None, (!patch.is_empty()).then_some(patch))
    } else {
        (Some(patch), None)
    };
    Ok(VerifiedLogin {
        decision: Decision::Accepted(Accepted {
            user_id: profile.id.clone(),
            credential_version,
            patch: accepted_patch,
            device_grant,
        }),
        snapshot: snapshot.map(|file| (file, profile, policy)),
        patch: store_patch,
    })
}

/// A settings write by another device can replace the file during password verification.
/// Recheck the entire account (including OTP state and trusted devices) and policy,
/// then use the current row and its stamp for the conditional credential update.
pub fn finish_verified(verified: VerifiedLogin, store: &mut Store) -> Result<Decision> {
    if let Some((file, original, policy)) = verified.snapshot {
        let Lookup::Found(current, current_policy, position) =
            store.lookup(&file, &original.login)?
        else {
            return Err(CHANGED.into());
        };
        if *current != original || current_policy != policy {
            return Err(CHANGED.into());
        }
        store.finish_login(&file, position, verified.patch.as_ref())?;
    }
    Ok(verified.decision)
}

/// The caller serializes the operation with other writers to the profile file.
pub fn authenticate(
    request: Request,
    attempts: &Mutex<TotpAttempts>,
    store: &mut Store,
) -> Result<Decision> {
    authenticate_with_role_check(request, attempts, store, |_| true)
}

pub fn authenticate_with_role_check(
    request: Request,
    attempts: &Mutex<TotpAttempts>,
    store: &mut Store,
    permits: impl FnOnce(bool) -> bool,
) -> Result<Decision> {
    let prepared = match prepare_login(request, store)? {
        LoginLookup::Legacy => return Ok(Decision::Legacy),
        LoginLookup::Missing(missing) => {
            dummy_verify(&missing);
            return Ok(Decision::Denied);
        }
        LoginLookup::Changed => return Err(CHANGED.into()),
        LoginLookup::Ready(prepared) => prepared,
    };
    let verified = verify_prepared(*prepared, attempts, permits)?;
    finish_verified(verified, store)
}

#[test]
fn login_tolerates_concurrent_ui_writes_but_rejects_account_and_policy_changes() -> Result<()> {
    use serde_json::json;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reading-lists.json");
    let mut data = json!({"version":5, "users":[
        {"id":"admin","login":"admin","isAdmin":true,"passwordHash":"admin-hash","opdsEnabled":false,"opdsAuthEnabled":false},
        {"id":"one","login":"reader","passwordHash":"original","name":"Reader"}
    ]});
    std::fs::write(&path, data.to_string())?;
    let mut store = Store::default();
    let Lookup::Found(original, policy, _) = store.lookup(&path, "reader")? else {
        panic!("missing test profile");
    };
    let original = original.clone();
    let verified = || VerifiedLogin {
        decision: Decision::Accepted(Accepted {
            user_id: original.id.clone(),
            credential_version: credential_version(&original, policy, &original.password_hash),
            patch: None,
            device_grant: None,
        }),
        snapshot: Some((path.clone(), original.clone(), policy)),
        patch: None,
    };
    data["users"][1]["uiPreferences"] = json!({"uiTheme":"sepia"});
    std::fs::write(&path, data.to_string())?;
    assert!(matches!(
        finish_verified(verified(), &mut store)?,
        Decision::Accepted(_)
    ));
    for (field, value) in [
        ("passwordHash", json!("changed-password")),
        ("blocked", json!(true)),
        ("isAdmin", json!(true)),
        ("otpRequired", json!(true)),
        ("id", json!("another-reader")),
    ] {
        let mut changed = data.clone();
        changed["users"][1][field] = value;
        std::fs::write(&path, changed.to_string())?;
        assert!(finish_verified(verified(), &mut store).is_err(), "{field}");
    }
    data["profileAuthPolicy"] = json!({"otpRequired":true});
    std::fs::write(&path, data.to_string())?;
    assert!(finish_verified(verified(), &mut store).is_err());
    Ok(())
}
