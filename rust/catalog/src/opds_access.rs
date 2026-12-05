use std::path::{Path, PathBuf};

use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use sha2::{Digest, Sha256};

use crate::crypto_support::{Sensitive, equal};
use crate::fb2_prepare::js_space;
use crate::genre_filter::GenreFilter;
use crate::profile_store::{Account, CredentialPatch, Position, Snapshot, Store};
use crate::{Result, atomic_file, opds_password, profile_password};

pub struct SharedPassword {
    user: [u8; 32],
    password: [u8; 32],
}

impl SharedPassword {
    pub fn new(user: &str, password: &str) -> Result<Option<Self>> {
        if password.is_empty() {
            return Ok(None);
        }
        if user.is_empty() {
            return Err("User must not be empty if OPDS password is set".into());
        }
        Ok(Some(Self {
            user: Sha256::digest(user.as_bytes()).into(),
            password: Sha256::digest(password.as_bytes()).into(),
        }))
    }

    fn matches(&self, credentials: &Credentials) -> bool {
        equal(
            &self.user,
            &Sha256::digest(credentials.login().as_bytes()).into(),
        ) & equal(
            &self.password,
            &Sha256::digest(credentials.password()).into(),
        )
    }
}

struct Credentials {
    // Both slices are stored in the same zeroed-on-drop buffer.
    bytes: Sensitive<Vec<u8>>,
    separator: usize,
}

const BASIC: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

impl Credentials {
    fn parse(header: &[u8]) -> Option<Self> {
        let header = std::str::from_utf8(header).ok()?;
        let (scheme, value) = header.split_once(|ch: char| ch.is_ascii_whitespace())?;
        if !scheme.eq_ignore_ascii_case("basic") {
            return None;
        }
        let value = value.trim_ascii();
        let bytes = Sensitive(BASIC.decode(value).ok()?);
        let separator = bytes.0.iter().position(|&byte| byte == b':')?;
        std::str::from_utf8(&bytes.0).ok()?;
        Some(Self { bytes, separator })
    }

    fn login(&self) -> &str {
        std::str::from_utf8(&self.bytes.0[..self.separator]).expect("UTF-8 credentials")
    }

    fn password(&self) -> &[u8] {
        &self.bytes.0[self.separator + 1..]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    Catalogue,
    Download,
}

pub struct Request<'a> {
    pub profile_file: &'a Path,
    pub shared: Option<&'a SharedPassword>,
    pub require_profile: bool,
    pub opds_enabled: bool,
    pub resource: Resource,
    pub scope: &'a str,
    pub authorization: Option<&'a [u8]>,
}

#[derive(Clone)]
pub struct Scope {
    pub id: String,
    pub preferred_format: String,
    pub genre_filter: GenreFilter,
}

#[derive(Clone)]
pub struct Grant {
    pub scope: Option<Scope>,
    pub authenticated: bool,
    pub profile_stamp: String,
}

impl Grant {
    pub fn private(&self) -> bool {
        self.authenticated || self.scope.is_some()
    }
}

pub enum Decision {
    Allow(Grant),
    Deny,
    Missing,
    Unavailable,
}

pub enum Prepared {
    Done(Decision),
    Verify(Box<PendingCredential>),
}

pub struct PendingCredential {
    profile_file: PathBuf,
    stamp: String,
    index: usize,
    login: String,
    password_hash: String,
    opds_app_password_hash: String,
    needs_app_password: bool,
    credentials: Credentials,
    account_scope: Scope,
    fallback: Decision,
}

pub enum Verified {
    Ready(Decision),
    Upgrade(Box<PendingUpgrade>),
}

pub struct PendingUpgrade {
    profile_file: PathBuf,
    stamp: String,
    index: usize,
    grant: Grant,
    patch: CredentialPatch,
}

pub fn current_stamp(profile_file: &Path) -> Result<Option<String>> {
    atomic_file::current_stamp(profile_file)
}

pub fn authorize(store: &mut Store, request: Request<'_>) -> Result<Decision> {
    for _ in 0..2 {
        let decision = match prepare_authorize(store, &request)? {
            Prepared::Done(decision) => decision,
            Prepared::Verify(pending) => match verify_prepared(*pending)? {
                Verified::Ready(decision) => decision,
                Verified::Upgrade(upgrade) => commit_upgrade(store, *upgrade)?,
            },
        };
        if !matches!(decision, Decision::Unavailable) {
            return Ok(decision);
        }
    }
    Ok(Decision::Unavailable)
}

pub fn prepare_authorize(store: &mut Store, request: &Request<'_>) -> Result<Prepared> {
    let (profiles, stamp) = match store.snapshot(request.profile_file)? {
        Snapshot::Ready(profiles, stamp) => (profiles, stamp),
        Snapshot::Legacy | Snapshot::Changed => return Ok(Prepared::Done(Decision::Unavailable)),
    };
    let global_otp = profiles.policy.otp_required;
    let require_profile = request.require_profile || global_otp;
    let scope = request.scope.trim_matches(js_space);
    if request.resource == Resource::Download && !require_profile && scope.is_empty() {
        let decision =
            if atomic_file::current_stamp(request.profile_file)?.as_deref() == Some(stamp) {
                allow(None, false, stamp)
            } else {
                Decision::Unavailable
            };
        return Ok(Prepared::Done(decision));
    }
    if !request.opds_enabled {
        return Ok(Prepared::Done(Decision::Deny));
    }
    let credentials = request.authorization.and_then(Credentials::parse);
    let login = credentials
        .as_ref()
        .map(|value| value.login().trim_matches(js_space).to_lowercase());
    let scoped = !scope.is_empty();
    let requested = if scoped {
        profiles
            .users
            .iter()
            .find(|(_, account)| account.id == scope)
            .or_else(|| {
                profiles
                    .users
                    .iter()
                    .find(|(_, account)| account.login == scope)
            })
    } else if require_profile || request.shared.is_some() {
        login
            .as_deref()
            .filter(|login| !login.is_empty())
            .and_then(|login| {
                profiles
                    .users
                    .iter()
                    .find(|(_, account)| account.login == login)
            })
    } else {
        None
    };
    let requested = requested.filter(|(_, account)| !account.blocked && account.opds_enabled);
    let scoped_profile = if scoped {
        requested.map(|(_, account)| account)
    } else {
        None
    };
    let shared = request.shared;
    let stamp = stamp.to_owned();
    let fallback = |credentials: Option<&Credentials>| {
        shared_or_public(
            scoped,
            scoped_profile,
            shared,
            credentials,
            require_profile,
            global_otp,
            &stamp,
        )
    };
    if let Some((index, account)) = requested
        && (account.profile_totp.is_some()
            || scoped && account.otp_required
            || global_otp
            || shared.is_none() && account.opds_auth_enabled)
    {
        let needs_app_password =
            global_otp || account.otp_required || account.profile_totp.is_some();
        let fallback_decision = if scoped && (needs_app_password || shared.is_none()) {
            Decision::Deny
        } else {
            fallback(credentials.as_ref())
        };
        let can_verify = credentials.is_some()
            && login.as_deref() == Some(account.login.as_str())
            && !account.login.is_empty()
            && !account.password_hash.is_empty()
            && !(needs_app_password && account.profile_totp.is_none());
        if can_verify {
            return Ok(Prepared::Verify(Box::new(PendingCredential {
                profile_file: request.profile_file.to_path_buf(),
                stamp,
                index: *index,
                login: account.login.clone(),
                password_hash: account.password_hash.clone(),
                opds_app_password_hash: account.opds_app_password_hash.clone(),
                needs_app_password,
                credentials: credentials.expect("checked credentials"),
                account_scope: Scope {
                    id: account.id.clone(),
                    preferred_format: account.default_opds_format.clone(),
                    genre_filter: account.genre_filter.clone(),
                },
                fallback: fallback_decision,
            })));
        }
        return finish_immediate(request.profile_file, &stamp, fallback_decision)
            .map(Prepared::Done);
    }
    let decision = fallback(credentials.as_ref());
    finish_immediate(request.profile_file, &stamp, decision).map(Prepared::Done)
}

pub fn verify_prepared(pending: PendingCredential) -> Result<Verified> {
    let credential = if opds_password::verify(
        &pending.opds_app_password_hash,
        pending.credentials.password(),
    ) {
        Credential::AppPassword
    } else if !pending.needs_app_password
        && profile_password::verify(
            &pending.password_hash,
            pending.login.as_bytes(),
            pending.credentials.password(),
        )?
    {
        Credential::Password
    } else {
        Credential::Invalid
    };
    match credential {
        Credential::Password | Credential::AppPassword => {
            let grant = Grant {
                scope: Some(pending.account_scope),
                authenticated: true,
                profile_stamp: pending.stamp.clone(),
            };
            if credential == Credential::Password && pending.password_hash.len() == 64 {
                let patch = CredentialPatch {
                    password_hash: Some(profile_password::hash(pending.credentials.password())?),
                    ..CredentialPatch::default()
                };
                return Ok(Verified::Upgrade(Box::new(PendingUpgrade {
                    profile_file: pending.profile_file,
                    stamp: pending.stamp,
                    index: pending.index,
                    grant,
                    patch,
                })));
            }
            Ok(Verified::Ready(finish_immediate(
                &pending.profile_file,
                &pending.stamp,
                Decision::Allow(grant),
            )?))
        }
        Credential::Invalid => Ok(Verified::Ready(finish_immediate(
            &pending.profile_file,
            &pending.stamp,
            pending.fallback,
        )?)),
    }
}

pub fn commit_upgrade(store: &mut Store, mut upgrade: PendingUpgrade) -> Result<Decision> {
    match store.finish_login(
        &upgrade.profile_file,
        Position {
            stamp: upgrade.stamp,
            index: upgrade.index,
        },
        Some(&upgrade.patch),
    ) {
        Ok(stamp) => {
            upgrade.grant.profile_stamp = stamp;
            Ok(Decision::Allow(upgrade.grant))
        }
        Err(error) if error.to_string() == crate::profile_store::CHANGED => {
            Ok(Decision::Unavailable)
        }
        Err(error) => Err(error),
    }
}

fn finish_immediate(profile_file: &Path, stamp: &str, decision: Decision) -> Result<Decision> {
    match decision {
        Decision::Allow(grant) => {
            if atomic_file::current_stamp(profile_file)?.as_deref() != Some(stamp) {
                Ok(Decision::Unavailable)
            } else {
                Ok(Decision::Allow(grant))
            }
        }
        other => Ok(other),
    }
}

fn shared_or_public(
    scoped: bool,
    profile: Option<&Account>,
    shared: Option<&SharedPassword>,
    credentials: Option<&Credentials>,
    require_profile: bool,
    global_otp: bool,
    stamp: &str,
) -> Decision {
    let authenticated = if global_otp {
        return Decision::Deny;
    } else if let Some(shared) = shared {
        if !credentials.is_some_and(|value| shared.matches(value)) {
            return Decision::Deny;
        }
        true
    } else if require_profile {
        return Decision::Deny;
    } else {
        false
    };
    if scoped && profile.is_none() {
        return Decision::Missing;
    }
    allow(profile, authenticated, stamp)
}

fn allow(profile: Option<&Account>, authenticated: bool, stamp: &str) -> Decision {
    Decision::Allow(Grant {
        scope: profile.map(|account| Scope {
            id: account.id.clone(),
            preferred_format: account.default_opds_format.clone(),
            genre_filter: account.genre_filter.clone(),
        }),
        authenticated,
        profile_stamp: stamp.into(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Credential {
    Password,
    AppPassword,
    Invalid,
}
