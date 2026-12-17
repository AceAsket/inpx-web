use std::path::{Path, PathBuf};

use once_cell::sync::OnceCell;

use redb::{
    Database, MultimapTableDefinition, ReadOnlyDatabase, ReadableDatabase, TableDefinition,
    backends::FileBackend,
};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{Result, ShelfRequest};

pub(crate) const BOOKS: TableDefinition<u64, &[u8]> = TableDefinition::new("books");
pub(crate) const UIDS: TableDefinition<&str, u64> = TableDefinition::new("uids");
pub(crate) const COPIES: MultimapTableDefinition<&str, u64> =
    MultimapTableDefinition::new("copies");
pub(crate) const DATES: TableDefinition<(i64, u64), ()> = TableDefinition::new("dates");
pub(crate) const RATED: TableDefinition<(i64, u32, u32, u32, u64), ()> =
    TableDefinition::new("rated");
pub(crate) const METADATA: TableDefinition<&str, &str> = TableDefinition::new("catalog_v1");
pub(crate) const REDUCED_CACHE_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const LOW_MEMORY_WRITE_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// A read-only catalogue file. The catalogue lease outlives the read handle.
/// Closing the handle also drops redb's private page cache. Reopen lazily,
/// checking the original generation before sharing it with concurrent readers.
pub(crate) struct ReadDatabase {
    path: PathBuf,
    budget: usize,
    generation: String,
    handle: OnceCell<ReadOnlyDatabase>,
}

impl ReadDatabase {
    pub(crate) fn open(path: &Path, budget: usize) -> Result<Self> {
        let db = Database::builder()
            .set_cache_size(budget)
            .open_read_only(path)?;
        let generation = {
            let tx = db.begin_read()?;
            let metadata = tx.open_table(METADATA)?;
            metadata
                .get("generation")?
                .ok_or("missing catalogue generation")?
                .value()
                .to_owned()
        };
        Ok(Self {
            path: path.into(),
            budget,
            generation,
            handle: OnceCell::with_value(db),
        })
    }

    pub(crate) fn begin_read(&self) -> Result<redb::ReadTransaction> {
        let db = self.handle.get_or_try_init(|| -> Result<_> {
            let db = Database::builder()
                .set_cache_size(self.budget)
                .open_read_only(&self.path)?;
            check_generation(&db.begin_read()?, &self.generation)?;
            Ok(db)
        })?;
        Ok(db.begin_read()?)
    }

    pub(crate) fn cache_bytes(&self) -> usize {
        self.handle
            .get()
            .map_or(0, |db| db.cache_stats().used_bytes())
    }

    /// Drop only redb's private copy. Keep clean filesystem pages hot.
    pub(crate) fn trim(&mut self) {
        self.handle.take();
    }

    pub(crate) fn release(&mut self) {
        if self.handle.take().is_some() {
            release_cached_pages(&self.path);
        }
    }
}

/// Only advise on clean, server-owned catalogue files, never on user archives.
/// This hint is optional and may be ignored by the filesystem.
pub(crate) fn release_cached_pages(_path: &Path) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(file) = std::fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(_path)
            && file.metadata().is_ok_and(|m| m.is_file())
        {
            // SAFETY: file owns the descriptor for the whole call. A zero
            // length requests the range through EOF without changing contents.
            unsafe {
                libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
            }
        }
    }
}

pub(crate) fn publish<T>(
    path: &Path,
    generation: &str,
    populate: impl FnOnce(&redb::WriteTransaction) -> Result<T>,
) -> Result<T> {
    publish_with_cache(path, generation, false, populate)
}

pub(crate) fn publish_with_cache<T>(
    path: &Path,
    generation: &str,
    low_memory: bool,
    populate: impl FnOnce(&redb::WriteTransaction) -> Result<T>,
) -> Result<T> {
    if generation.is_empty() {
        return Err("missing index generation".into());
    }
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = NamedTempFile::new_in(parent)?;
    let mut builder = Database::builder();
    if low_memory {
        builder.set_cache_size(LOW_MEMORY_WRITE_CACHE_BYTES);
    }
    let db = builder.create_with_backend(FileBackend::new(staging.reopen()?)?)?;
    let transaction = db.begin_write()?;
    transaction
        .open_table(METADATA)?
        .insert("generation", generation)?;
    let result = populate(&transaction)?;
    transaction.commit()?;
    drop(db);
    staging.persist_noclobber(path)?;
    Ok(result)
}

pub(crate) fn check_generation(
    transaction: &redb::ReadTransaction,
    generation: &str,
) -> Result<()> {
    let metadata = transaction.open_table(METADATA)?;
    if !metadata
        .get("generation")?
        .is_some_and(|value| value.value() == generation)
    {
        return Err("catalog does not match the requested index generation".into());
    }
    Ok(())
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Book {
    pub id: u64,
    pub uid: String,
    pub copy_key: String,
    pub quality: f64,
    pub date_ms: Option<i64>,
    pub date_order: u32,
    pub rating: i32,
    pub author_order: u32,
    pub title_order: u32,
    pub author_group: String,
    pub series_group: String,
}

impl Book {
    pub(crate) fn rated_order(&self) -> (i64, u32, u32, u32, u64) {
        (
            -i64::from(self.rating),
            u32::MAX - self.date_order,
            self.author_order,
            self.title_order,
            self.id,
        )
    }

    pub(crate) fn better_copy_than(&self, other: &Self) -> bool {
        self.quality > other.quality || self.quality == other.quality && self.id < other.id
    }
}

/// Build a complete snapshot next to the destination and publish it atomically.
pub fn build(
    path: &Path,
    generation: &str,
    books: impl IntoIterator<Item = Result<Book>>,
) -> Result<u64> {
    publish(path, generation, |transaction| {
        let mut count = 0;
        let mut data = transaction.open_table(BOOKS)?;
        let mut by_uid = transaction.open_table(UIDS)?;
        let mut copies = transaction.open_multimap_table(COPIES)?;
        let mut dates = transaction.open_table(DATES)?;
        let mut rated = transaction.open_table(RATED)?;
        for book in books {
            let book = book?;
            let bytes = serde_json::to_vec(&book)?;
            if data.insert(book.id, bytes.as_slice())?.is_some()
                || by_uid.insert(book.uid.as_str(), book.id)?.is_some()
            {
                return Err(format!("duplicate catalog record {} ({})", book.id, book.uid).into());
            }
            copies.insert(book.copy_key.as_str(), book.id)?;
            if let Some(date) = book.date_ms {
                dates.insert((date, book.id), ())?;
            }
            if book.rating > 0 {
                rated.insert(book.rated_order(), ())?;
            }
            count += 1;
        }
        Ok(count)
    })
}

pub struct Catalog {
    db: ReadOnlyDatabase,
}

impl Catalog {
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            db: Database::builder()
                .set_cache_size(64 * 1024 * 1024)
                .open_read_only(path)?,
        })
    }

    pub fn shelves(&self, request: &ShelfRequest) -> Result<Vec<Vec<String>>> {
        let transaction = self.db.begin_read()?;
        check_generation(&transaction, &request.generation)?;
        crate::shelves::select(&transaction, request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_handle_rejects_another_generation_and_retries_after_recovery() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("test.redb");
        let saved = root.path().join("saved.redb");
        publish(&path, "original", |_| Ok(()))?;
        let mut reader = ReadDatabase::open(&path, 4 * 1024 * 1024)?;
        reader.release();
        assert_eq!(reader.cache_bytes(), 0);
        std::fs::rename(&path, &saved)?;
        assert!(reader.begin_read().is_err());
        publish(&path, "replacement", |_| Ok(()))?;
        assert!(reader.begin_read().is_err());
        assert_eq!(reader.cache_bytes(), 0);
        std::fs::remove_file(&path)?;
        std::fs::rename(saved, &path)?;
        check_generation(&reader.begin_read()?, "original")?;
        assert!(reader.cache_bytes() > 0);
        Ok(())
    }
}
