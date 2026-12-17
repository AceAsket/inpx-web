//! Preserve the original catalogue timestamp only when a copy has the
//! same contents. Never round a timestamp used by the regular index.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::{Result, atomic_file, crypto_support::hex, file_stamp, folder_inventory};

#[derive(Serialize, Deserialize)]
struct Record {
    size: u64,
    observed: i128,
    original: i128,
    digest: String,
    #[serde(skip)]
    seen: bool,
}

pub(crate) struct Stamps {
    file: PathBuf,
    expected: Option<String>,
    rows: BTreeMap<String, Record>,
    dirty: bool,
}

impl Stamps {
    pub(crate) fn load(data: &Path, label: Option<&Path>) -> Self {
        let name = label.map_or_else(
            || "archives".into(),
            |path| hex(&Sha256::digest(path.as_os_str().as_encoded_bytes())),
        );
        let file = data.join("portable-stamps-v1").join(format!("{name}.json"));
        let expected = atomic_file::current_stamp(&file).ok().flatten();
        let rows = File::open(&file)
            .ok()
            .and_then(|f| serde_json::from_reader(BufReader::new(f)).ok())
            .unwrap_or_default();
        Self {
            file,
            expected,
            rows,
            dirty: false,
        }
    }

    pub(crate) fn loose(&mut self, root: &Path, entry: &mut folder_inventory::Entry) {
        let bits = i128::from(entry.modified.to_bits());
        let original = self.resolve(&entry.relative, entry.size, bits, bits, || {
            let path = root.join(&entry.relative);
            let digest = crate::standalone_catalogue::hash_file(&path)?;
            let info = path.metadata()?;
            if info.len() != entry.size
                || folder_inventory::modified_ms(info.modified()?) != entry.modified
            {
                return Err("File changed during portable scan".into());
            }
            Ok(digest)
        });
        entry.modified = f64::from_bits(original as u64);
    }

    pub(crate) fn archive(
        &mut self,
        label: &Path,
        path: &Path,
        stamp: &file_stamp::FileStamp,
    ) -> i128 {
        let ms = stamp.modified_ns.div_euclid(1_000_000);
        self.resolve(
            &label.to_string_lossy(),
            stamp.len,
            stamp.modified_ns,
            ms,
            || {
                let digest = archive_digest(path, stamp.len)?;
                if file_stamp::path_stamp(path)? != *stamp {
                    return Err("Archive changed during portable scan".into());
                }
                Ok(digest)
            },
        )
    }

    fn resolve(
        &mut self,
        key: &str,
        size: u64,
        observed: i128,
        mut original: i128,
        digest: impl FnOnce() -> Result<String>,
    ) -> i128 {
        let mut previous = self.rows.get_mut(key);
        if let Some(record) = previous.as_deref_mut() {
            // A failed fingerprint is not evidence that the file disappeared.
            record.seen = true;
            if record.size == size && record.observed == observed {
                return record.original;
            }
        }
        let Ok(digest) = digest() else {
            // An unreadable or concurrently modified file cannot prove identity.
            return original;
        };
        if let Some(record) = previous.filter(|r| r.size == size) {
            if record.digest == digest {
                original = record.original;
            } else if original == record.original {
                // A changed file may land exactly on the pre-copy timestamp.
                original ^= 1;
            }
        }
        self.rows.insert(
            key.into(),
            Record {
                size,
                observed,
                original,
                digest,
                seen: true,
            },
        );
        self.dirty = true;
        original
    }

    pub(crate) fn save(mut self) {
        let count = self.rows.len();
        self.rows.retain(|_, record| record.seen);
        if (self.dirty || count != self.rows.len())
            && let Err(error) = self.write()
        {
            eprintln!("Portable file stamps: {error}");
        }
    }

    fn write(&self) -> Result<()> {
        let parent = self.file.parent().expect("stamp directory");
        fs::create_dir_all(parent)?;
        let mut file = NamedTempFile::new_in(parent)?;
        {
            let mut out = BufWriter::new(&mut file);
            serde_json::to_writer(&mut out, &self.rows)?;
            out.flush()?;
        }
        atomic_file::publish(file, &self.file, self.expected.as_deref())?;
        Ok(())
    }
}

// Read the fingerprints already checked by the portable catalogue/ISBN scan.
// Only keep the current loose library and the archive directory during a build.
#[derive(Default)]
pub(crate) struct IsbnStamps {
    archives: Option<Stamps>,
    loose: Option<(PathBuf, Stamps)>,
    #[cfg(test)]
    pub(crate) loose_hashes: usize,
}

impl IsbnStamps {
    pub(crate) fn fingerprint(
        &mut self,
        data: &Path,
        label: &Path,
        path: &Path,
        file: &file_stamp::FileStamp,
        loose_root: Option<&Path>,
    ) -> Option<i128> {
        let (stamps, key, observed) = if let Some(root) = loose_root {
            if self.loose.as_ref().is_none_or(|(name, _)| name != root) {
                self.loose = Some((root.to_owned(), Stamps::load(data, Some(root))));
            }
            let key = label.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");
            let modified = folder_inventory::modified_ms_from_ns(file.modified_ns);
            (&self.loose.as_ref()?.1, key, i128::from(modified.to_bits()))
        } else {
            let stamps = self
                .archives
                .get_or_insert_with(|| Stamps::load(data, None));
            (&*stamps, label.to_str()?.to_owned(), file.modified_ns)
        };
        let digest = match stamps.rows.get(&key) {
            Some(record) if record.size == file.len && record.observed == observed => {
                record.digest.as_str()
            }
            // A missing/unwritable stamp cache must never turn a size or
            // rounded time match into a hit. Verify the file directly.
            _ => {
                let digest = if loose_root.is_some() {
                    #[cfg(test)]
                    {
                        self.loose_hashes += 1;
                    }
                    crate::standalone_catalogue::hash_file(path).ok()?
                } else {
                    archive_digest(path, file.len).ok()?
                };
                if file_stamp::path_stamp(path).ok()? != *file {
                    return None;
                }
                return digest_token(&digest);
            }
        };
        digest_token(digest)
    }
}

// Use the existing 128-bit stamp slot without changing the redb format.
fn digest_token(digest: &str) -> Option<i128> {
    u128::from_str_radix(digest.get(..32)?, 16)
        .ok()
        .map(|n| n as i128)
}

// Hash small archives in full. For large ones fingerprint the directory
// containing entry names, sizes and checksums, without decoding books or
// scanning hundreds of GiB of compressed data at startup.
fn archive_digest(path: &Path, size: u64) -> Result<String> {
    if size <= 1024 * 1024 {
        return crate::standalone_catalogue::hash_file(path);
    }
    let mut file = File::open(path)?;
    let mut header = [0; 32];
    file.read_exact(&mut header)?;
    if header.starts_with(b"7z\xbc\xaf\x27\x1c") {
        let offset = u64::from_le_bytes(header[12..20].try_into()?);
        let len = u64::from_le_bytes(header[20..28].try_into()?);
        let start = 32u64.checked_add(offset).ok_or("Invalid 7z offset")?;
        if len == 0 || start.checked_add(len) != Some(size) {
            return Err("Invalid 7z header".into());
        }
        file.seek(SeekFrom::Start(start))?;
        return crate::standalone_catalogue::hash_reader(header.as_slice().chain(file));
    } else {
        file.rewind()?;
        let start = zip::ZipArchive::new(BufReader::new(&mut file))?.central_directory_start();
        file.seek(SeekFrom::Start(start))?;
    }
    crate::standalone_catalogue::hash_reader(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    #[test]
    fn preserve_only_verified_copies() {
        let dir = tempfile::tempdir().unwrap();
        let mut stamps = Stamps::load(dir.path(), None);
        assert_eq!(stamps.resolve("book", 10, 123, 123, || Ok("a".into())), 123);
        stamps.save();
        let mut stamps = Stamps::load(dir.path(), None);
        assert_eq!(
            stamps.resolve("book", 10, 123, 123, || panic!("duplicate read")),
            123
        );
        assert_eq!(stamps.resolve("book", 10, 120, 120, || Ok("a".into())), 123);
        stamps.save();
        let mut stamps = Stamps::load(dir.path(), None);
        assert_eq!(
            stamps.resolve("book", 10, 120, 120, || panic!("duplicate read")),
            123
        );
        // A same-size edit that lands back on the original timestamp is real.
        let changed = stamps.resolve("book", 10, 123, 123, || Ok("b".into()));
        assert_ne!(changed, 123);
        stamps.save();
        let mut stamps = Stamps::load(dir.path(), None);
        assert_eq!(
            stamps.resolve("book", 10, 125, 125, || Err("unavailable".into())),
            125
        );
        stamps.save();
        let mut stamps = Stamps::load(dir.path(), None);
        assert_eq!(
            stamps.resolve("book", 10, 125, 125, || Ok("b".into())),
            changed
        );
        assert_eq!(stamps.resolve("book", 11, 126, 126, || Ok("b".into())), 126);
    }

    #[test]
    fn large_zip_detects_same_size_edit_in_member() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("books.zip");
        let write = |byte: u8| -> Result<_> {
            let mut archive = ZipWriter::new(File::create(&path)?);
            archive.start_file(
                "book.fb2",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )?;
            archive.write_all(&vec![byte; 1024 * 1024])?;
            let size = archive.finish()?.metadata()?.len();
            Ok((size, archive_digest(&path, size)?))
        };
        let (size, first) = write(1)?;
        assert!(size > 1024 * 1024);
        assert_eq!(archive_digest(&path, size)?, first);
        let (next_size, second) = write(2)?;
        assert_eq!(size, next_size);
        assert_ne!(first, second);
        Ok(())
    }
}
