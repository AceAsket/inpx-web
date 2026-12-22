use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use inpx_catalog::{Result, access_runtime::now_ms};
use sha2::Sha256;

use crate::request_access::query_values;

pub(crate) struct SignedCovers {
    key: Hmac<Sha256>,
    ttl: u64,
}

pub(crate) struct VerifiedCover {
    pub uid: String,
    pub profile: String,
}

impl SignedCovers {
    pub(crate) fn open(data: &Path, ttl: u64) -> Result<Self> {
        let path = data.join("opds-cover-secret");
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                fs::create_dir_all(data)?;
                let mut bytes = vec![0; 32];
                getrandom::fill(&mut bytes).map_err(|_| "Не удалось создать ключ обложек OPDS")?;
                // Publish only the complete key. NamedTempFile is private (0600 on Unix).
                let mut staged = tempfile::NamedTempFile::new_in(data)?;
                staged.write_all(&bytes)?;
                staged.as_file().sync_all()?;
                match staged.persist_noclobber(&path) {
                    Ok(_) => bytes,
                    // A concurrent first open published its key before us.
                    Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
                        fs::read(&path)?
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) => return Err(error.into()),
        };
        if bytes.len() != 32 {
            return Err("Некорректная длина ключа opds-cover-secret".into());
        }
        let mut key = Hmac::new_from_slice(&bytes).expect("HMAC key");
        key.update(b"opds-cover-v1\0");
        Ok(Self { key, ttl })
    }

    fn mac(&self, uid: &str, profile: &str, expires: u64) -> Hmac<Sha256> {
        let mut mac = self.key.clone();
        mac.update(&expires.to_be_bytes());
        mac.update(&(uid.len() as u64).to_be_bytes());
        mac.update(uid.as_bytes());
        mac.update(profile.as_bytes());
        mac
    }

    pub(super) fn append(&self, href: &mut String, uid: &str, profile: &str) {
        let expires = now_ms() as u64 / 1000 + self.ttl;
        let tag = self.mac(uid, profile, expires).finalize().into_bytes();
        let signature = URL_SAFE_NO_PAD.encode(tag);
        href.push_str(&format!("&exp={expires}&sig={signature}"));
    }

    pub(crate) fn verify(&self, query: &str) -> Option<VerifiedCover> {
        self.verify_at(query, now_ms() as u64 / 1000)
    }

    fn verify_at(&self, query: &str, now: u64) -> Option<VerifiedCover> {
        let [Some(uid), profile, Some(exp), Some(sig)] =
            query_values(query, ["uid", "user", "exp", "sig"]).ok()?
        else {
            return None;
        };
        if uid.is_empty()
            || profile.as_deref() == Some("")
            || query.split('&').count() != 3 + usize::from(profile.is_some())
            || sig.len() != 43
        {
            return None;
        }
        let profile = profile.unwrap_or_default();
        let expires = exp.parse::<u64>().ok()?;
        if expires <= now || expires - now > self.ttl || exp != expires.to_string() {
            return None;
        }
        let tag = URL_SAFE_NO_PAD.decode(sig.as_bytes()).ok()?;
        self.mac(&uid, &profile, expires).verify_slice(&tag).ok()?;
        Some(VerifiedCover {
            uid: uid.into_owned(),
            profile: profile.into_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_covers_create_missing_data_directory_and_share_one_key() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("new").join("data");
        let barrier = std::sync::Barrier::new(4);
        let queries = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        let signer = SignedCovers::open(&data, 60).unwrap();
                        let mut query = String::from("uid=book");
                        signer.append(&mut query, "book", "");
                        query
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        let reopened = SignedCovers::open(&data, 60).unwrap();
        for query in queries {
            assert!(reopened.verify(&query).is_some());
        }
        assert_eq!(fs::read_dir(data).unwrap().count(), 1);
    }

    #[test]
    fn signed_cover_binds_uid_profile_and_expiry_across_restarts() {
        let data = tempfile::tempdir().unwrap();
        let signer = SignedCovers::open(data.path(), 60).unwrap();
        let mut query = String::from("uid=a%2Bb%2F%3D&user=%D1%8F%26x");
        signer.append(&mut query, "a+b/=", "я&x");
        let expires = query
            .split("&exp=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        let reopened = SignedCovers::open(data.path(), 60).unwrap();
        let cover = reopened.verify_at(&query, expires - 60).unwrap();
        assert_eq!(cover.uid, "a+b/=");
        assert_eq!(cover.profile, "я&x");
        assert!(reopened.verify_at(&query, expires - 1).is_some());
        assert!(reopened.verify_at(&query, expires).is_none());
        assert!(reopened.verify_at(&query, expires - 61).is_none());
        for invalid in [
            query.replace("uid=a", "uid=b"),
            query.replace("%26x", "%26y"),
            query.replace("&user=%D1%8F%26x", ""),
            query.replace(&expires.to_string(), &(expires - 1).to_string()),
            format!("{query}&%75id=other"),
            format!("{query}&user=other"),
            format!("{query}&exp={expires}"),
            format!("{query}&sig=another"),
            format!("{query}&other=1"),
        ] {
            assert!(reopened.verify_at(&invalid, expires - 30).is_none());
        }
        let other = tempfile::tempdir().unwrap();
        assert!(
            SignedCovers::open(other.path(), 60)
                .unwrap()
                .verify(&query)
                .is_none()
        );
        fs::write(data.path().join("opds-cover-secret"), b"broken").unwrap();
        assert!(SignedCovers::open(data.path(), 60).is_err());
    }
}
