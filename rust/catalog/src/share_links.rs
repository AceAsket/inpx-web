use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{Result, atomic_file, crypto_support};

pub const MAX_LINKS_PER_OWNER: usize = 50;
pub const MAX_TTL_HOURS: u64 = 24 * 365;
pub const MAX_DOWNLOADS_LIMIT: u32 = 1000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareLink {
    pub id: String,
    pub token: String,
    pub kind: String,
    pub target_id: String,
    pub title: String,
    pub owner_id: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub max_downloads: u32,
    #[serde(default)]
    pub download_count: u32,
}

#[derive(Default, Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    links: Vec<ShareLink>,
}

pub enum ConsumeOutcome {
    Allowed(ShareLink),
    LimitReached,
    Missing,
}

pub struct ShareStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl ShareStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("share-links.json"),
            lock: Mutex::new(()),
        }
    }

    pub fn list(
        &self,
        owner_id: &str,
        is_admin: bool,
        include_all: bool,
    ) -> Result<Vec<ShareLink>> {
        let _guard = self.lock.lock().expect("share store lock");
        let now = OffsetDateTime::now_utc();
        let (mut store, pruned) = self.load_pruned(now)?;
        if pruned {
            self.save_locked(&store)?;
        }
        store
            .links
            .retain(|link| (is_admin && include_all) || link.owner_id == owner_id);
        store
            .links
            .sort_by(|left, right| right.created_at.cmp(&left.created_at));
        Ok(store.links)
    }

    pub fn create(
        &self,
        owner_id: &str,
        kind: &str,
        target_id: &str,
        title: &str,
        ttl_hours: Option<u64>,
        max_downloads: u32,
    ) -> Result<ShareLink> {
        let kind = match kind {
            "book" | "shelf" => kind,
            _ => return Err("Укажите тип ссылки: book или shelf".into()),
        };
        let target_id = target_id.trim();
        if target_id.is_empty() || target_id.len() > 512 {
            return Err("Некорректный идентификатор объекта".into());
        }
        let owner_id = owner_id.trim();
        if owner_id.is_empty() {
            return Err("Требуется авторизация профиля".into());
        }
        let _guard = self.lock.lock().expect("share store lock");
        let now = OffsetDateTime::now_utc();
        let (mut store, _) = self.load_pruned(now)?;
        let owner_count = store
            .links
            .iter()
            .filter(|link| link.owner_id == owner_id)
            .count();
        if owner_count >= MAX_LINKS_PER_OWNER {
            return Err("Достигнут лимит активных общих ссылок (50)".into());
        }
        let id = crypto_support::hex(&crypto_support::random::<8>()?);
        let token = URL_SAFE_NO_PAD.encode(crypto_support::random::<32>()?);
        let created_at = format_rfc3339(now)?;
        let expires_at = match ttl_hours {
            Some(0) => None,
            Some(hours) => {
                let bounded = hours.clamp(1, MAX_TTL_HOURS) as i64;
                Some(format_rfc3339(now + Duration::hours(bounded))?)
            }
            None => Some(format_rfc3339(now + Duration::hours(72))?),
        };
        let clean_title: String = title.trim().chars().take(240).collect();
        let link = ShareLink {
            id,
            token,
            kind: kind.to_owned(),
            target_id: target_id.to_owned(),
            title: if clean_title.is_empty() {
                "Общая ссылка".into()
            } else {
                clean_title
            },
            owner_id: owner_id.to_owned(),
            created_at,
            expires_at,
            max_downloads: max_downloads.min(MAX_DOWNLOADS_LIMIT),
            download_count: 0,
        };
        store.links.push(link.clone());
        self.save_locked(&store)?;
        Ok(link)
    }

    pub fn revoke(&self, owner_id: &str, is_admin: bool, link_id: &str) -> Result<bool> {
        let link_id = link_id.trim();
        if link_id.is_empty() {
            return Err("linkId is empty".into());
        }
        let _guard = self.lock.lock().expect("share store lock");
        let now = OffsetDateTime::now_utc();
        let (mut store, pruned) = self.load_pruned(now)?;
        let before = store.links.len();
        store.links.retain(|link| {
            if link.id != link_id {
                return true;
            }
            !is_admin && link.owner_id != owner_id
        });
        let removed = store.links.len() != before;
        if removed || pruned {
            self.save_locked(&store)?;
        }
        Ok(removed)
    }

    pub fn resolve(&self, token: &str) -> Result<Option<ShareLink>> {
        if !valid_token(token) {
            return Ok(None);
        }
        let _guard = self.lock.lock().expect("share store lock");
        let now = OffsetDateTime::now_utc();
        let (store, _) = self.load_pruned(now)?;
        Ok(store
            .links
            .into_iter()
            .find(|link| constant_time_eq(link.token.as_bytes(), token.as_bytes())))
    }

    pub fn consume_download(&self, token: &str) -> Result<ConsumeOutcome> {
        if !valid_token(token) {
            return Ok(ConsumeOutcome::Missing);
        }
        let _guard = self.lock.lock().expect("share store lock");
        let now = OffsetDateTime::now_utc();
        let (mut store, pruned) = self.load_pruned(now)?;
        let Some(link) = store
            .links
            .iter_mut()
            .find(|link| constant_time_eq(link.token.as_bytes(), token.as_bytes()))
        else {
            if pruned {
                self.save_locked(&store)?;
            }
            return Ok(ConsumeOutcome::Missing);
        };
        if link.max_downloads > 0 && link.download_count >= link.max_downloads {
            return Ok(ConsumeOutcome::LimitReached);
        }
        link.download_count = link.download_count.saturating_add(1);
        let updated = link.clone();
        self.save_locked(&store)?;
        Ok(ConsumeOutcome::Allowed(updated))
    }

    fn load_pruned(&self, now: OffsetDateTime) -> Result<(StoreFile, bool)> {
        let content = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok((
                    StoreFile {
                        version: 1,
                        links: Vec::new(),
                    },
                    false,
                ));
            }
            Err(error) => return Err(error.into()),
        };
        let mut parsed: StoreFile = serde_json::from_str(&content).unwrap_or(StoreFile {
            version: 1,
            links: Vec::new(),
        });
        let before = parsed.links.len();
        parsed.links.retain(|link| !is_expired(link, now));
        let pruned = parsed.links.len() != before;
        Ok((parsed, pruned))
    }

    fn save_locked(&self, store: &StoreFile) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let value: Value = json!({
            "version": 1,
            "links": store.links,
        });
        atomic_file::save_json(&self.path, &value)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

fn valid_token(token: &str) -> bool {
    (24..=128).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn is_expired(link: &ShareLink, now: OffsetDateTime) -> bool {
    let Some(expires) = link.expires_at.as_deref() else {
        return false;
    };
    OffsetDateTime::parse(expires, &Rfc3339)
        .map(|deadline| deadline <= now)
        .unwrap_or(true)
}

fn format_rfc3339(time: OffsetDateTime) -> Result<String> {
    Ok(time.format(&Rfc3339)?)
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::{ConsumeOutcome, ShareStore};

    #[test]
    fn share_store_create_resolve_consume_and_revoke() {
        let dir = tempdir().unwrap();
        let store = ShareStore::new(dir.path());
        let link = store
            .create("user-1", "book", "uid-1", "Дюна", Some(24), 2)
            .unwrap();
        assert_eq!(link.kind, "book");
        assert_eq!(link.max_downloads, 2);
        assert!(link.expires_at.is_some());

        let found = store.resolve(&link.token).unwrap().expect("resolved");
        assert_eq!(found.id, link.id);
        assert!(
            store
                .resolve("wrong-token-value-123456789012")
                .unwrap()
                .is_none()
        );

        assert!(matches!(
            store.consume_download(&link.token).unwrap(),
            ConsumeOutcome::Allowed(updated) if updated.download_count == 1
        ));
        assert!(matches!(
            store.consume_download(&link.token).unwrap(),
            ConsumeOutcome::Allowed(updated) if updated.download_count == 2
        ));
        assert!(matches!(
            store.consume_download(&link.token).unwrap(),
            ConsumeOutcome::LimitReached
        ));

        // Another non-admin user cannot revoke user-1's link.
        assert!(!store.revoke("user-2", false, &link.id).unwrap());
        assert!(store.resolve(&link.token).unwrap().is_some());

        // Admin or owner can revoke it.
        assert!(store.revoke("user-1", false, &link.id).unwrap());
        assert!(store.resolve(&link.token).unwrap().is_none());
    }
}
