//! One newline-terminated JSON batch per completed delivery. Only the offsets
//! of recent batches stay resident. The server serializes writes with ReaderState.
use std::cell::{RefCell, RefMut};
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::{Result, atomic_file, backup_transaction::Entry, file_stamp::stamp};
use serde_json::{Value, value::RawValue};

pub(super) const LIMIT: usize = 5000;

pub(super) struct Journal {
    path: PathBuf,
    cache: RefCell<Index>,
}

#[derive(Default)]
struct Index {
    stamp: Option<String>,
    end: u64,
    users: HashMap<String, Batches>,
    discarded: usize,
}

#[derive(Default)]
struct Batches {
    offsets: VecDeque<(u64, usize)>,
    count: usize,
}

impl Index {
    fn push(&mut self, owner: &str, count: usize, bytes: u64) {
        let start = self.end;
        self.end += bytes;
        if count == 0 {
            return;
        }
        let batches = self.users.entry(owner.to_owned()).or_default();
        batches.offsets.push_back((start, count));
        batches.count += count;
        while let Some(&(_, oldest)) = batches.offsets.front() {
            if batches.count - oldest < LIMIT {
                break;
            }
            batches.count -= oldest;
            batches.offsets.pop_front();
            self.discarded += oldest;
        }
    }

    fn load(file: File, expected: &str) -> Result<Self> {
        if stamp(&file)?.to_string() != expected {
            return Err("Журнал выдач изменился".into());
        }
        let mut reader = BufReader::new(file);
        let mut index = Self {
            stamp: Some(expected.into()),
            ..Self::default()
        };
        let mut line = Vec::new();
        loop {
            line.clear();
            let bytes = reader.read_until(b'\n', &mut line)?;
            // A crash can leave an incomplete batch. Drop only this uncommitted tail.
            if line.last() != Some(&b'\n') {
                break;
            }
            let (owner, rows): (String, Vec<&RawValue>) = serde_json::from_slice(&line)?;
            index.push(&owner, rows.len(), bytes as u64);
        }
        Ok(index)
    }
}

/// Keep the batch bytes, not a file handle. Windows requires the original file
/// to be closed before a concurrent compaction or restore can replace it.
pub(super) struct History {
    bytes: Vec<u8>,
    owner: String,
}

impl History {
    pub(super) fn rows(self) -> Result<Vec<Value>> {
        let mut result = Vec::new();
        for record in
            serde_json::Deserializer::from_slice(&self.bytes).into_iter::<(String, Vec<Value>)>()
        {
            let (owner, rows) = record?;
            if owner != self.owner {
                return Err("Журнал выдач изменился".into());
            }
            result.extend(rows.into_iter().rev());
        }
        result.reverse();
        result.truncate(LIMIT);
        Ok(result)
    }
}

fn batch(owner: &str, rows: &[Value]) -> Result<Vec<u8>> {
    let mut line = serde_json::to_vec(&(owner, rows))?;
    line.push(b'\n');
    Ok(line)
}

impl Journal {
    pub(super) fn new(data: &Path) -> Self {
        Self {
            path: data.join(Entry::Deliveries.name()),
            cache: RefCell::default(),
        }
    }

    fn index(&self) -> Result<RefMut<'_, Index>> {
        let mut index = self.cache.borrow_mut();
        let current = atomic_file::current_stamp(&self.path)?;
        if index.stamp != current {
            *index = match current {
                Some(expected) => Index::load(File::open(&self.path)?, &expected)?,
                None => Index::default(),
            };
        }
        Ok(index)
    }

    fn open(&self, owner: &str, batches: &Batches, index: &Index) -> Result<History> {
        let file = File::open(&self.path)?;
        if Some(stamp(&file)?.to_string()) != index.stamp {
            return Err("Журнал выдач изменился".into());
        }
        let mut reader = BufReader::new(file);
        let mut position = 0;
        let mut bytes = Vec::new();
        for &(start, _) in &batches.offsets {
            if position != start {
                reader.seek(SeekFrom::Start(start))?;
            }
            position = start + reader.read_until(b'\n', &mut bytes)? as u64;
        }
        Ok(History {
            bytes,
            owner: owner.to_owned(),
        })
    }

    pub(super) fn snapshot(&self, owner: &str) -> Result<Option<History>> {
        let index = self.index()?;
        index
            .users
            .get(owner)
            .map(|b| self.open(owner, b, &index))
            .transpose()
    }

    pub(super) fn append(&self, owner: &str, rows: &[Value]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut index = self.index()?;
        if index.discarded >= 1024
            && index.discarded >= index.users.values().map(|b| b.count).sum::<usize>() / 4
        {
            self.rewrite(&index, None)?;
            drop(index);
            index = self.index()?;
        }
        let line = batch(owner, rows)?;
        // FILE_APPEND_DATA alone does not permit truncating a torn tail on Windows.
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let mut file = options.open(&self.path)?;
        if !file.metadata()?.is_file() {
            return Err("Некорректный файл журнала выдач".into());
        }
        let observed = stamp(&file)?;
        if index
            .stamp
            .as_ref()
            .map_or(observed.len != 0, |v| v != &observed.to_string())
        {
            return Err("Журнал выдач изменился".into());
        }
        if observed.len > index.end {
            file.set_len(index.end)?;
        }
        file.seek(SeekFrom::Start(index.end))?;
        file.write_all(&line)?;
        file.sync_data()?;
        drop(file);
        index.stamp = atomic_file::current_stamp(&self.path)?;
        index.push(owner, rows.len(), line.len() as u64);
        Ok(())
    }

    pub(super) fn clear(&self, owner: &str) -> Result<()> {
        let index = self.index()?;
        if index.users.contains_key(owner) {
            self.rewrite(&index, Some(owner))?;
        }
        Ok(())
    }

    fn rewrite(&self, index: &Index, skip: Option<&str>) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        for (owner, batches) in &index.users {
            if Some(owner.as_str()) != skip {
                let rows = self.open(owner, batches, index)?.rows()?;
                file.write_all(&batch(owner, &rows)?)?;
            }
        }
        if atomic_file::publish(file, &self.path, index.stamp.as_deref())?.is_none() {
            return Err("Журнал выдач изменился".into());
        }
        Ok(())
    }
}

/// Portable backups inline the history. Stage a fresh journal alongside the
/// restored profiles, even for old backups that have no delivery history.
pub(crate) fn stage(dir: &Path, profiles: &mut Value) -> Result<()> {
    let mut file = BufWriter::new(File::create(dir.join(Entry::Deliveries.name()))?);
    for user in profiles["users"].as_array_mut().into_iter().flatten() {
        let fields = user.as_object_mut().ok_or("Некорректный профиль")?;
        if let Some(Value::Array(mut rows)) = fields.remove("deliveryHistory")
            && !rows.is_empty()
        {
            rows.retain(|row| row["uid"].is_string() && row["channel"].is_string());
            rows.truncate(LIMIT);
            file.write_all(&batch(
                fields["id"].as_str().ok_or("Нет ID профиля")?,
                &rows,
            )?)?;
        }
    }
    file.flush()?;
    file.get_ref().sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{backup_snapshot::migrate_delivery_history, reader_state::ReaderState};
    use serde_json::json;
    use std::fs;

    fn row(id: usize) -> Value {
        json!({"uid":id.to_string(),"channel":"web","format":"epub","at":"2026-12-22"})
    }

    #[test]
    fn history_is_bounded_isolated_and_stable_across_compaction() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let journal = Journal::new(dir.path());
        journal.append("a", &[row(1), row(2)])?;
        journal.append("b", &[row(9)])?;
        let old = journal.snapshot("a")?.unwrap();
        journal.append("a", &[row(3)])?;
        assert_eq!(
            journal.snapshot("a")?.unwrap().rows()?,
            [row(3), row(1), row(2)]
        );
        let bulk: Vec<_> = (0..LIMIT).map(row).collect();
        journal.append("a", &bulk)?;
        journal.append("a", &bulk)?;
        journal.append("a", &[row(123)])?;
        let reopened = Journal::new(dir.path());
        let rows = reopened.snapshot("a")?.unwrap().rows()?;
        assert_eq!(rows.len(), LIMIT);
        assert_eq!(rows[0], row(123));
        assert_eq!(rows[1], row(0));
        assert_eq!(rows[LIMIT - 1], row(LIMIT - 2));
        assert_eq!(old.rows()?, [row(1), row(2)]);
        reopened.clear("a")?;
        assert!(journal.snapshot("a")?.is_none());
        assert_eq!(journal.snapshot("b")?.unwrap().rows()?, [row(9)]);
        Ok(())
    }

    #[test]
    fn torn_tail_is_ignored_and_replaced_without_losing_committed_rows() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let journal = Journal::new(dir.path());
        journal.append("a", &[row(1)])?;
        OpenOptions::new()
            .append(true)
            .open(&journal.path)?
            .write_all(b"[\"a\",[")?;
        assert_eq!(journal.snapshot("a")?.unwrap().rows()?, [row(1)]);
        journal.append("a", &[row(2)])?;
        assert_eq!(
            Journal::new(dir.path()).snapshot("a")?.unwrap().rows()?,
            [row(2), row(1)]
        );
        Ok(())
    }

    #[test]
    fn inline_history_migrates_once_and_round_trips_through_backup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path();
        let config = data.join("config.json");
        let profiles = data.join(Entry::Profiles.name());
        let inline = json!({"users":[{"id":"a","deliveryHistory":[row(5)],"readerProgress":{"x":{"percent":0.12}}}]});
        fs::write(&profiles, inline.to_string())?;
        migrate_delivery_history(data, &config)?;
        let stamp = atomic_file::current_stamp(&profiles)?.unwrap();
        let migrated: Value = serde_json::from_slice(&fs::read(&profiles)?)?;
        assert!(migrated["users"][0].get("deliveryHistory").is_none());
        let journal = Journal::new(data);
        journal.append("a", &[row(6)])?;
        migrate_delivery_history(data, &config)?;
        assert_eq!(atomic_file::current_stamp(&profiles)?, Some(stamp.clone()));
        let mut backup = ReaderState::new(data).backup_profiles(&stamp)?;
        assert_eq!(backup["users"][0]["readerProgress"]["x"]["percent"], 0.12);
        assert_eq!(
            backup["users"][0]["deliveryHistory"],
            json!([row(6), row(5)])
        );
        let target = tempfile::tempdir()?;
        stage(target.path(), &mut backup)?;
        let restored = Journal::new(target.path());
        assert_eq!(restored.snapshot("a")?.unwrap().rows()?, [row(6), row(5)]);
        stage(target.path(), &mut json!({"users":[{"id":"a"}]}))?;
        assert!(restored.snapshot("a")?.is_none());
        Ok(())
    }
}
