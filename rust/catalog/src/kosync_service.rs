use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{
    Value, json,
    value::{RawValue, to_raw_value},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::{md5, pair};
use crate::access_runtime::now_ms;
use crate::crypto_support::{Secret, Sensitive, hex, parse_hex};
use crate::kosync_index::{Cache, Query};
use crate::kosync_store::{Client, Store};
use crate::profile_store::{Account, Snapshot, Store as Profiles};
use crate::reader_state::ReaderState;
use crate::{Result, atomic_file, book_delivery, profile_password};

pub struct KoSync {
    file: PathBuf,
    profile_file: PathBuf,
    indexes: PathBuf,
    enabled: bool,
    store: Store,
    cache: Cache,
}

pub struct Session {
    owner: String,
    verifier: String,
}

impl Session {
    pub fn owner(&self) -> &str {
        &self.owner
    }
}

pub struct ProfileSnapshot {
    id: String,
    login: String,
    password_hash: String,
    reader_progress_generation: u64,
    stamp: String,
}

impl ProfileSnapshot {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn stamp(&self) -> &str {
        &self.stamp
    }

    pub fn same_reader(&self, other: &Self) -> bool {
        self.id == other.id
            && self.login == other.login
            && self.password_hash == other.password_hash
            && self.reader_progress_generation == other.reader_progress_generation
    }

    fn account_name(&self) -> &str {
        if self.login.is_empty() {
            &self.id
        } else {
            &self.login
        }
    }

    fn client(&self, verifier: Option<&str>) -> Client {
        Client {
            user_id: self.id.clone(),
            password_hash: (!self.password_hash.is_empty()).then(|| self.password_hash.clone()),
            expected_verifier: verifier.map(str::to_owned),
        }
    }
}

pub struct PendingAuth {
    owner: String,
    verifier: String,
    requires_verification: bool,
}

pub enum SettingsAction {
    Status,
    Disable,
    Enable {
        verifier: String,
        web_password_hash: Option<String>,
        generated: Option<String>,
    },
}

pub struct PreparedProgress {
    stamp: String,
    previous: Record,
    reply: Record,
    book_uid: Option<String>,
    ext: String,
    index_file: PathBuf,
}

impl PreparedProgress {
    pub fn book_uid(&self) -> Option<&str> {
        self.book_uid.as_deref()
    }

    pub fn is_fb2(&self) -> bool {
        self.ext == "fb2"
    }

    pub fn index_file(&self) -> &Path {
        &self.index_file
    }
}

#[derive(Deserialize, Serialize)]
pub struct Push {
    pub document: String,
    progress: String,
    percentage: f64,
    device: String,
    #[serde(default)]
    device_id: String,
}

impl Push {
    pub fn valid(&self) -> bool {
        !self.progress.is_empty()
            && self.progress.encode_utf16().count() <= 4096
            && (0.0..=1.0).contains(&self.percentage)
            && self.device.encode_utf16().count() <= 128
            && self.device_id.encode_utf16().count() <= 128
    }
}

pub struct ProgressRequest<'a> {
    pub session: &'a Session,
    pub document: &'a str,
    pub patch: Option<&'a Push>,
}

type Record = IndexMap<String, Box<RawValue>>;

#[derive(Deserialize)]
struct StoredProgress<'a> {
    stamp: String,
    #[serde(borrow)]
    previous: Option<&'a RawValue>,
    book: Option<LinkedBook>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkedBook {
    book_uid: Option<String>,
    ext: Option<String>,
}

pub fn valid_document(value: &str) -> bool {
    parse_hex::<16>(value).is_some()
}

impl KoSync {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn new(data: &Path, enabled: bool) -> Self {
        Self {
            file: data.join("kosync.json"),
            profile_file: data.join("reading-lists.json"),
            indexes: data.join("kosync"),
            enabled,
            store: Store::default(),
            cache: Cache::default(),
        }
    }

    pub fn valid_document(value: &str) -> bool {
        valid_document(value)
    }

    pub fn valid_auth_input(enabled: bool, username: &str, key: &str) -> bool {
        enabled
            && !username.is_empty()
            && username.encode_utf16().count() <= 128
            && valid_document(key)
    }

    pub fn find_personal_by_username(
        profiles: &mut Profiles,
        profile_file: &Path,
        username: &str,
    ) -> Result<Option<ProfileSnapshot>> {
        Ok(personal(profiles, profile_file, |user| {
            username == account_name(user)
        })?
        .map(|(user, stamp)| snapshot_profile(user, stamp)))
    }

    pub fn find_personal_by_id(
        profiles: &mut Profiles,
        profile_file: &Path,
        owner: &str,
    ) -> Result<Option<ProfileSnapshot>> {
        Ok(personal(profiles, profile_file, |user| user.id == owner)?
            .map(|(user, stamp)| snapshot_profile(user, stamp)))
    }

    pub fn prepare_authenticate(
        &mut self,
        profile: &ProfileSnapshot,
        key: &str,
    ) -> Result<Option<PendingAuth>> {
        if !self.enabled || !valid_document(key) {
            return Ok(None);
        }
        let result = self
            .store
            .account(&self.file, &profile.client(None), Some(key))?;
        let Some(verifier) = result["verifier"].as_str() else {
            return Ok(None);
        };
        Ok(Some(PendingAuth {
            owner: profile.id.clone(),
            verifier: verifier.into(),
            requires_verification: result["requiresVerification"] == true,
        }))
    }

    pub fn verify_authenticate(pending: PendingAuth, key: &str) -> Result<Option<Session>> {
        if pending.requires_verification
            && !profile_password::verify(&pending.verifier, b"", key.as_bytes())?
        {
            return Ok(None);
        }
        Ok(Some(Session {
            owner: pending.owner,
            verifier: pending.verifier,
        }))
    }

    pub fn authenticate(
        &mut self,
        profiles: &mut Profiles,
        username: &str,
        key: &str,
    ) -> Result<Option<Session>> {
        if !Self::valid_auth_input(self.enabled, username, key) {
            return Ok(None);
        }
        let Some(profile) =
            Self::find_personal_by_username(profiles, &self.profile_file, username)?
        else {
            return Ok(None);
        };
        let Some(pending) = self.prepare_authenticate(&profile, key)? else {
            return Ok(None);
        };
        Self::verify_authenticate(pending, key)
    }

    pub fn prepare_settings(
        enabled: bool,
        profile: &ProfileSnapshot,
        expected: &str,
        operation: &str,
        password: String,
    ) -> Result<SettingsAction> {
        let password = Secret::new(password);
        if expected != profile.stamp {
            return Err("need_profile_login".into());
        }
        match operation {
            "enable" | "set-password" | "use-web-password" => {
                if !enabled {
                    return Err("KOSync выключен при запуске сервера".into());
                }
                let use_web = operation == "use-web-password";
                let secret = password.text();
                let mut generated = None;
                let verifier = if operation == "enable" {
                    let (password, verifier) = pair()?;
                    generated = Some(password);
                    verifier
                } else {
                    if use_web {
                        if profile.password_hash.is_empty() {
                            return Err("У профиля нет пароля INPX Web".into());
                        }
                        if !profile_password::verify(
                            &profile.password_hash,
                            profile.login.as_bytes(),
                            secret.as_bytes(),
                        )? {
                            return Err("INPX_INVALID_PROFILE_CREDENTIALS".into());
                        }
                    } else if secret.encode_utf16().count() > 128
                        || secret
                            .trim_matches(crate::fb2_prepare::js_space)
                            .encode_utf16()
                            .count()
                            < 6
                    {
                        return Err("Пароль KOReader должен содержать от 6 до 128 символов".into());
                    }
                    let key = Sensitive(hex(&md5(secret.as_bytes())?).into_bytes());
                    profile_password::hash(&key.0)?
                };
                Ok(SettingsAction::Enable {
                    verifier,
                    web_password_hash: use_web.then(|| profile.password_hash.clone()),
                    generated,
                })
            }
            "disable" => Ok(SettingsAction::Disable),
            "status" => Ok(SettingsAction::Status),
            _ => Err("Неизвестная операция KOSync".into()),
        }
    }

    pub fn finish_settings(
        &mut self,
        profile: &ProfileSnapshot,
        expected: &str,
        action: SettingsAction,
    ) -> Result<Value> {
        let mut generated = None;
        match action {
            SettingsAction::Enable {
                verifier,
                web_password_hash,
                generated: password,
            } => {
                if !self.enabled {
                    return Err("KOSync выключен при запуске сервера".into());
                }
                self.require_profile_stamp(expected)?;
                self.store.set_account(
                    &self.file,
                    &profile.id,
                    verifier,
                    web_password_hash.as_deref(),
                )?;
                generated = password;
            }
            SettingsAction::Disable => {
                self.require_profile_stamp(expected)?;
                self.store.disable_account(&self.file, &profile.id)?;
            }
            SettingsAction::Status => {}
        }
        let account = self
            .store
            .account(&self.file, &profile.client(None), None)?;
        let mut result = json!({
            "available": self.enabled, "enabled": !account.is_null(),
            "username": profile.account_name(), "hasWebPassword": !profile.password_hash.is_empty(),
            "usesWebPassword": account["usesWebPassword"] == true,
            "webPasswordChanged": account["webPasswordChanged"] == true,
        });
        if let Some(password) = generated {
            result["password"] = password.into();
        }
        Ok(result)
    }

    pub fn settings(
        &mut self,
        profiles: &mut Profiles,
        owner: &str,
        expected: &str,
        operation: &str,
        password: String,
    ) -> Result<Value> {
        let Some(profile) = Self::find_personal_by_id(profiles, &self.profile_file, owner)? else {
            return Err("need_profile_login".into());
        };
        let action = Self::prepare_settings(self.enabled, &profile, expected, operation, password)?;
        self.finish_settings(&profile, expected, action)
    }

    pub fn should_link(&mut self, uid: &str, ext: &str) -> Result<bool> {
        if !self.enabled || uid.is_empty() || !matches!(ext, "fb2" | "epub" | "pdf" | "djvu") {
            return Ok(false);
        }
        self.store.has_accounts(&self.file)
    }

    pub fn prepare_link(raw: impl FnOnce() -> Result<PathBuf>) -> Result<(String, String)> {
        Store::compute_link(&raw()?)
    }

    pub fn finish_link(
        &mut self,
        uid: &str,
        ext: &str,
        document: String,
        cache_file: &str,
    ) -> Result<()> {
        if self.enabled {
            self.store.link_prepared(
                &self.file,
                uid,
                ext,
                now_ms() as u64,
                document,
                cache_file,
            )?;
        }
        Ok(())
    }

    pub fn link(
        &mut self,
        uid: &str,
        ext: &str,
        raw: impl FnOnce() -> Result<PathBuf>,
    ) -> Result<()> {
        if self.enabled {
            self.store
                .link(&self.file, uid, ext, now_ms() as u64, raw)?;
        }
        Ok(())
    }

    pub fn prepare_progress(
        &mut self,
        profile: &ProfileSnapshot,
        request: &ProgressRequest<'_>,
    ) -> Result<Option<PreparedProgress>> {
        if !self.enabled || !valid_document(request.document) {
            return Ok(None);
        }
        let state = self.store.progress(
            &self.file,
            &profile.client(Some(&request.session.verifier)),
            request.document,
        )?;
        if state.get() == "null" {
            return Ok(None);
        }
        let stored: StoredProgress = serde_json::from_str(state.get())?;
        // Keep the original JSON values so positions written by JavaScript with unpaired
        // UTF-16 escapes can still be read and updated without changing their text.
        let previous = stored
            .previous
            .and_then(|value| serde_json::from_str::<Record>(value.get()).ok())
            .unwrap_or_default();
        let reply = previous
            .get("progress")
            .filter(|raw| raw.get().starts_with('"') && raw.get() != r#""""#)
            .map(|_| previous.clone())
            .unwrap_or_default();
        let book_uid = stored.book.as_ref().and_then(|book| book.book_uid.clone());
        let ext = stored
            .book
            .as_ref()
            .and_then(|book| book.ext.clone())
            .unwrap_or_default();
        let index_file = self.indexes.join(format!("{}.json", request.document));
        Ok(Some(PreparedProgress {
            stamp: stored.stamp,
            previous,
            reply,
            book_uid,
            ext,
            index_file,
        }))
    }

    pub fn lookup_anchor(
        &mut self,
        prepared: &PreparedProgress,
        patch: Option<&Push>,
        current: &Value,
    ) -> Result<Option<Value>> {
        let query = anchor_query(patch, current);
        let mut result = self.cache.lookup(&prepared.index_file, &query)?;
        Ok((result["ready"] == true).then(|| result["value"].take()))
    }

    pub fn build_anchor(index_file: &Path, source: &Path, document: &str) -> Result<()> {
        Cache::build(index_file, source, document)
    }

    pub fn require_profile_stamp_at(profile_file: &Path, stamp: &str) -> Result<()> {
        if atomic_file::current_stamp(profile_file)?.as_deref() != Some(stamp) {
            return Err("need_profile_login".into());
        }
        Ok(())
    }

    pub fn compute_reader_patch(
        prepared: &PreparedProgress,
        profile: &ProfileSnapshot,
        patch: &Push,
        current: &Value,
        anchor: Option<&Value>,
    ) -> Option<Value> {
        let revision = current["revision"].as_u64().unwrap_or(0);
        let generation = profile.reader_progress_generation;
        let previous_revision = stored_number(&prepared.previous, "bridgeRevision");
        let previous_generation =
            stored_number(&prepared.previous, "bridgeGeneration").unwrap_or(0);
        if !((revision == 0 || previous_revision == Some(revision))
            && (generation == 0 || previous_generation == generation))
        {
            return None;
        }
        if prepared.ext == "fb2" && !anchor.is_some_and(Value::is_object) {
            return None;
        }
        let mut patch_data = anchor.cloned().unwrap_or_else(|| {
            json!({
                "textSnippet":"","textOffset":-1,"pageIndex":0,"sectionId":"",
            })
        });
        patch_data["percent"] = patch.percentage.into();
        patch_data["hidden"] = false.into();
        patch_data["updatedAt"] = crate::reader_state::now().into();
        patch_data["baseRevision"] = revision.into();
        patch_data["generation"] = generation.into();
        Some(patch_data)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_progress(
        &mut self,
        profile: &ProfileSnapshot,
        prepared: PreparedProgress,
        request: &ProgressRequest<'_>,
        linked: bool,
        current: &Value,
        anchor: Option<Value>,
        saved_reader: Option<&Value>,
    ) -> Result<(Box<RawValue>, bool)> {
        self.require_profile_stamp(&profile.stamp)?;
        let revision = current["revision"].as_u64().unwrap_or(0);
        let generation = profile.reader_progress_generation;
        let previous = prepared.previous;
        let mut reply = prepared.reply;
        let previous_revision = stored_number(&previous, "bridgeRevision");
        let previous_generation = stored_number(&previous, "bridgeGeneration").unwrap_or(0);
        let mut changed = false;
        let record = if let Some(patch) = request.patch {
            let timestamp = now_ms() / 1000;
            reply = raw_fields(json!({"document":request.document,"timestamp":timestamp}))?;
            let mut record = raw_fields(patch)?;
            record.insert("timestamp".into(), to_raw_value(&timestamp)?);
            if linked
                && (revision == 0 || previous_revision == Some(revision))
                && (generation == 0 || previous_generation == generation)
            {
                set_bridge(&mut record, revision, generation)?;
                if let Some(saved) = saved_reader {
                    let progress = &saved["progress"];
                    if progress["conflict"] != true && progress["generationMismatch"] != true {
                        changed = progress["revision"]
                            .as_u64()
                            .is_some_and(|next| next > revision);
                        set_bridge(
                            &mut record,
                            progress["revision"].as_u64().unwrap_or(0),
                            progress["generation"].as_u64().unwrap_or(0),
                        )?;
                    }
                }
            }
            Some(record)
        } else if generation > previous_generation && revision == 0 {
            reply.clear();
            let mut record = Record::new();
            set_bridge(&mut record, 0, generation)?;
            Some(record)
        } else if let Some(pointer) = anchor
            .as_ref()
            .and_then(Value::as_str)
            .filter(|_| revision != 0)
        {
            if previous_revision != Some(revision) {
                let timestamp = current["updatedAt"]
                    .as_str()
                    .and_then(|date| OffsetDateTime::parse(date, &Rfc3339).ok())
                    .map(|date| date.unix_timestamp());
                reply = raw_fields(json!({
                    "document": request.document, "progress": pointer, "percentage": current["percent"],
                    "device": "INPX Web", "device_id": "inpx-web", "timestamp": timestamp,
                }))?;
            }
            let mut record = reply.clone();
            set_bridge(&mut record, revision, generation)?;
            Some(record)
        } else if linked && anchor.is_none() {
            let mut record = previous;
            set_bridge(&mut record, revision, generation)?;
            Some(record)
        } else {
            None
        };
        if let Some(record) = record {
            self.store.save_progress(
                &self.file,
                &profile.id,
                request.document,
                &prepared.stamp,
                to_raw_value(&record)?,
                request.patch.is_some(),
            )?;
        }
        reply.shift_remove("bridgeRevision");
        reply.shift_remove("bridgeGeneration");
        Ok((to_raw_value(&reply)?, changed))
    }

    pub fn progress(
        &mut self,
        profiles: &mut Profiles,
        reader: &ReaderState,
        request: ProgressRequest<'_>,
        book: impl FnOnce(&str) -> Result<Option<book_delivery::Book>>,
        fb2: impl FnOnce(&book_delivery::Book) -> Result<Option<PathBuf>>,
        notify: impl FnOnce(&str, &str),
    ) -> Result<Option<Box<RawValue>>> {
        if !self.enabled || !valid_document(request.document) {
            return Ok(None);
        }
        let Some(profile) =
            Self::find_personal_by_id(profiles, &self.profile_file, &request.session.owner)?
        else {
            return Ok(None);
        };
        let Some(prepared) = self.prepare_progress(&profile, &request)? else {
            return Ok(None);
        };
        let linked = match prepared.book_uid() {
            Some(uid) => book(uid)?,
            None => None,
        };
        let position = linked
            .as_ref()
            .map(|book| reader.request(&profile.id, &profile.stamp, &book.uid, None))
            .transpose()?;
        let current = position
            .as_ref()
            .map_or(&Value::Null, |value| &value["progress"]);
        let anchor = linked
            .as_ref()
            .filter(|_| prepared.is_fb2())
            .and_then(|book| {
                // Data can still synchronize between KOReader devices when an FB2 cannot be indexed.
                match self.lookup_anchor(&prepared, request.patch, current).ok()? {
                    Some(value) => Some(value),
                    None => {
                        let source = fb2(book).ok()??;
                        Self::build_anchor(prepared.index_file(), &source, request.document)
                            .ok()?;
                        self.lookup_anchor(&prepared, request.patch, current)
                            .ok()
                            .flatten()
                    }
                }
            });
        self.require_profile_stamp(&profile.stamp)?;
        let saved_reader = if let (Some(linked), Some(patch)) = (&linked, request.patch) {
            Self::compute_reader_patch(&prepared, &profile, patch, current, anchor.as_ref())
                .map(|patch_data| {
                    reader.request(&profile.id, &profile.stamp, &linked.uid, Some(&patch_data))
                })
                .transpose()?
        } else {
            None
        };
        let (reply, changed) = self.finish_progress(
            &profile,
            prepared,
            &request,
            linked.is_some(),
            current,
            anchor,
            saved_reader.as_ref(),
        )?;
        if changed && let Some(book) = &linked {
            notify(&profile.id, &book.uid);
        }
        Ok(Some(reply))
    }

    fn require_profile_stamp(&self, stamp: &str) -> Result<()> {
        Self::require_profile_stamp_at(&self.profile_file, stamp)
    }
}

fn snapshot_profile(user: &Account, stamp: &str) -> ProfileSnapshot {
    ProfileSnapshot {
        id: user.id.clone(),
        login: user.login.clone(),
        password_hash: user.password_hash.clone(),
        reader_progress_generation: user.reader_progress_generation,
        stamp: stamp.to_owned(),
    }
}

fn anchor_query(patch: Option<&Push>, current: &Value) -> Query {
    match patch {
        Some(patch) => Query::From {
            pointer: patch.progress.clone(),
        },
        None => Query::To {
            text_snippet: current["textSnippet"].as_str().unwrap_or_default().into(),
            percent: current["percent"].as_f64().unwrap_or_default(),
        },
    }
}

fn personal<'a>(
    profiles: &'a mut Profiles,
    file: &Path,
    matches: impl Fn(&Account) -> bool,
) -> Result<Option<(&'a Account, &'a str)>> {
    let Snapshot::Ready(document, stamp) = profiles.snapshot(file)? else {
        return Ok(None);
    };
    Ok(document
        .users
        .iter()
        .map(|(_, user)| user)
        .find(|user| {
            !user.blocked
                && !(user.id == "default" && user.login.is_empty() && user.password_hash.is_empty())
                && matches(user)
        })
        .map(|user| (user, stamp)))
}

fn account_name(user: &Account) -> &str {
    if user.login.is_empty() {
        &user.id
    } else {
        &user.login
    }
}

fn raw_fields(value: impl Serialize) -> Result<Record> {
    Ok(serde_json::from_str(to_raw_value(&value)?.get())?)
}

fn stored_number(record: &Record, field: &str) -> Option<u64> {
    record.get(field)?.get().parse().ok()
}

fn set_bridge(record: &mut Record, revision: u64, generation: u64) -> Result<()> {
    record.insert("bridgeRevision".into(), to_raw_value(&revision)?);
    record.insert("bridgeGeneration".into(), to_raw_value(&generation)?);
    Ok(())
}
