use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition, WriteTransaction};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Result;
use crate::framed_protocol::{Frames, complete, header, with_body};
use crate::isbn;

#[path = "isbn_index.rs"]
mod native;
pub use native::{IsbnBuild, IsbnIndex};

const STATE: TableDefinition<u8, &[u8]> = TableDefinition::new("progress");
const MATCHES: TableDefinition<(&str, u32), bool> = TableDefinition::new("isbn_books");
const SOURCE_STAMPS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("isbn_source_stamps");
const SOURCE_ENTRIES: TableDefinition<(&[u8], &str), &[u8]> =
    TableDefinition::new("isbn_source_entries");
const SOURCE_STAMP_VERSION: u8 = 2;
const SOURCE_ENTRY_VERSION: u8 = 1;
pub(crate) const FORMAT_FB2: u8 = 1;
pub(crate) const FORMAT_EPUB: u8 = 2;
const BODY_LIMIT: u64 = 32 * 1024 * 1024;
const LEGACY_LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SourceStamp {
    pub(crate) inode: u64,
    pub(crate) len: u64,
    pub(crate) modified_ns: i128,
}

#[derive(Clone)]
pub(crate) struct SourceCacheWrite {
    pub(crate) source_key: Vec<u8>,
    pub(crate) stamp: SourceStamp,
    pub(crate) member: String,
    pub(crate) format: u8,
    pub(crate) limit: u64,
    pub(crate) numbers: Vec<String>,
}

pub(crate) struct SourceCacheQuery<'a> {
    pub(crate) source_key: &'a [u8],
    pub(crate) stamp: SourceStamp,
    pub(crate) member: &'a str,
    pub(crate) format: u8,
    pub(crate) limit: u64,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    version: u8,
    signature: String,
    revision: String,
    #[serde(default)]
    last_id: u32,
    #[serde(default)]
    checked: u64,
    #[serde(default)]
    total: u64,
    #[serde(default)]
    found: u64,
    #[serde(default)]
    errors: u64,
    #[serde(default)]
    skipped: u64,
    #[serde(default)]
    complete: bool,
    updated_at: Option<u64>,
}

#[derive(Clone, Deserialize)]
struct Row(u32, Vec<String>, #[serde(default)] bool);

struct Checkpoint {
    progress: Progress,
    entries: Vec<Row>,
    cache_entries: Vec<SourceCacheWrite>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonCacheEntry {
    source_key: String,
    #[serde(flatten)]
    stamp: JsonSourceStamp,
    #[serde(default)]
    member: String,
    format: String,
    limit: u64,
    #[serde(default)]
    numbers: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonCheckpoint {
    #[serde(flatten)]
    progress: Progress,
    entries: Vec<Row>,
    #[serde(default)]
    cache_entries: Vec<JsonCacheEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonCacheQuery {
    source_key: String,
    #[serde(flatten)]
    stamp: JsonSourceStamp,
    #[serde(default)]
    member: String,
    format: String,
    limit: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonSourceStamp {
    inode: String,
    len: u64,
    modified_ns: String,
}

impl TryFrom<JsonSourceStamp> for SourceStamp {
    type Error = Box<dyn std::error::Error>;

    fn try_from(stamp: JsonSourceStamp) -> Result<Self> {
        Ok(Self {
            inode: stamp
                .inode
                .parse()
                .map_err(|_| "Некорректный идентификатор файла для кэша ISBN")?,
            len: stamp.len,
            modified_ns: stamp
                .modified_ns
                .parse()
                .map_err(|_| "Некорректная метка времени кэша ISBN")?,
        })
    }
}

impl JsonCheckpoint {
    fn into_checkpoint(self) -> Result<Checkpoint> {
        let mut cache_entries = Vec::with_capacity(self.cache_entries.len());
        for entry in self.cache_entries {
            cache_entries.push(SourceCacheWrite {
                source_key: entry.source_key.into_bytes(),
                stamp: entry.stamp.try_into()?,
                member: entry.member,
                format: parse_format_tag(&entry.format)?,
                limit: entry.limit,
                numbers: entry.numbers,
            });
        }
        Ok(Checkpoint {
            progress: self.progress,
            entries: self.entries,
            cache_entries,
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Request {
    Load {
        file: PathBuf,
    },
    Save {
        file: PathBuf,
        bytes: u64,
        reset: bool,
        #[serde(default)]
        clear_cache: bool,
    },
    LookupCache {
        file: PathBuf,
        bytes: u64,
    },
    Select {
        file: PathBuf,
        signature: String,
        revision: String,
        value: String,
    },
    Release {
        file: PathBuf,
    },
}

#[derive(Default)]
struct Store {
    cache: Option<(PathBuf, Database)>,
}

impl Store {
    fn database(&mut self, path: &Path, create: bool) -> Result<Option<&Database>> {
        if !self.cache.as_ref().is_some_and(|(file, _)| file == path) {
            self.cache = None;
            if !create && !path.try_exists()? {
                return Ok(None);
            }
            let db = if create {
                Database::create(path)?
            } else {
                Database::open(path)?
            };
            self.cache = Some((path.into(), db));
        }
        Ok(self.cache.as_ref().map(|(_, db)| db))
    }

    fn load(&mut self, file: &Path) -> Result<Option<Progress>> {
        let path = file.with_extension("redb");
        let db = if let Some(db) = self.database(&path, false)? {
            let tx = db.begin_read()?;
            if let Ok(table) = tx.open_table(STATE)
                && let Some(value) = table.get(0)?
            {
                return Ok(Some(serde_json::from_slice(value.value())?));
            }
            db
        } else {
            if !file.try_exists()? {
                return Ok(None);
            }
            self.database(&path, true)?.expect("created ISBN store")
        };
        let legacy = match File::open(file) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if legacy.metadata()?.len() > LEGACY_LIMIT {
            return Err("Превышен размер индекса ISBN".into());
        }
        let mut reader = BufReader::with_capacity(128 * 1024, legacy);
        if reader.fill_buf()?.starts_with(b"\xef\xbb\xbf") {
            reader.consume(3);
        }
        let checkpoint = serde_json::from_reader::<_, JsonCheckpoint>(reader)?.into_checkpoint()?;
        validate(&checkpoint.progress)?;
        let tx = db.begin_write()?;
        write_checkpoint(&tx, &checkpoint)?;
        tx.commit()?;
        Ok(Some(checkpoint.progress))
    }

    // Keep matches, per-file checkpoints and the revision intact. Recheck
    // the saved state in the same transaction that changes the signature.
    fn migrate_signature(&mut self, file: &Path, expected: &Progress, next: &str) -> Result<()> {
        let Some(db) = self.database(&file.with_extension("redb"), false)? else {
            return Ok(());
        };
        let tx = db.begin_write()?;
        {
            let mut state = tx.open_table(STATE)?;
            let Some(saved) = state.get(0)? else {
                return Ok(());
            };
            let mut current: Progress = serde_json::from_slice(saved.value())?;
            drop(saved);
            if current.signature != expected.signature || current.revision != expected.revision {
                return Ok(());
            }
            current.signature = next.into();
            state.insert(0, serde_json::to_vec(&current)?.as_slice())?;
        }
        tx.commit()?;
        Ok(())
    }

    fn save(
        &mut self,
        file: &Path,
        checkpoint: Checkpoint,
        reset: bool,
        clear_cache: bool,
    ) -> Result<Value> {
        let path = file.with_extension("redb");
        let db = self.database(&path, true)?.expect("created ISBN store");
        validate(&checkpoint.progress)?;
        let tx = db.begin_write()?;
        if reset {
            tx.delete_table(MATCHES)?;
        }
        if clear_cache {
            tx.delete_table(SOURCE_STAMPS)?;
            tx.delete_table(SOURCE_ENTRIES)?;
        }
        if !reset {
            let state = tx.open_table(STATE)?;
            let current: Progress = serde_json::from_slice(
                state
                    .get(0)?
                    .ok_or("Индекс ISBN не инициализирован")?
                    .value(),
            )?;
            let next = &checkpoint.progress;
            if next.revision != current.revision
                || next.signature != current.signature
                || next.last_id < current.last_id
                || next.checked < current.checked
                || next.found < current.found
                || current.complete && !next.complete
                || checkpoint.entries.iter().any(|row| {
                    row.0 > next.last_id
                        || row.0 <= current.last_id && next.last_id != current.last_id
                })
            {
                return Err("Состояние индекса ISBN уже изменилось".into());
            }
        }
        write_checkpoint(&tx, &checkpoint)?;
        tx.commit()?;
        Ok(Value::Null)
    }

    fn lookup_cache(
        &mut self,
        file: &Path,
        queries: &[SourceCacheQuery<'_>],
    ) -> Result<Vec<Option<Vec<String>>>> {
        if queries.is_empty() {
            return Ok(Vec::new());
        }
        let path = file.with_extension("redb");
        let Some(db) = self.database(&path, false)? else {
            return Ok(vec![None; queries.len()]);
        };
        let tx = db.begin_read()?;
        let Ok(stamps) = tx.open_table(SOURCE_STAMPS) else {
            return Ok(vec![None; queries.len()]);
        };
        let Ok(entries) = tx.open_table(SOURCE_ENTRIES) else {
            return Ok(vec![None; queries.len()]);
        };
        let mut matched = HashMap::<(&[u8], SourceStamp), bool>::new();
        let mut results = Vec::with_capacity(queries.len());
        for query in queries {
            let stamp_ok = if let Some(&ok) = matched.get(&(query.source_key, query.stamp)) {
                ok
            } else {
                let ok = stamps
                    .get(query.source_key)?
                    .and_then(|value| decode_stamp(value.value()))
                    == Some(query.stamp);
                matched.insert((query.source_key, query.stamp), ok);
                ok
            };
            if !stamp_ok {
                results.push(None);
                continue;
            }
            let hit = entries
                .get((query.source_key, query.member))?
                .and_then(|value| decode_entry(value.value()))
                .filter(|(format, limit, numbers)| {
                    // A shorter FB2 scan can finish before the ISBN is reached.
                    *format == query.format
                        && (*limit == query.limit || *limit < query.limit && !numbers.is_empty())
                })
                .map(|(_, _, numbers)| numbers);
            results.push(hit);
        }
        Ok(results)
    }

    fn select(
        &mut self,
        file: &Path,
        signature: &str,
        revision: &str,
        value: &str,
    ) -> Result<Value> {
        let key = isbn::normalize(value).ok_or("Укажите корректный ISBN-10 или ISBN-13")?;
        let path = file.with_extension("redb");
        let ready =
            "Индекс ISBN ещё не готов. Администратор может подготовить его в разделе «Задачи»";
        let db = self.database(&path, false)?.ok_or(ready)?;
        let tx = db.begin_read()?;
        let state = tx.open_table(STATE)?;
        let progress: Progress = serde_json::from_slice(state.get(0)?.ok_or(ready)?.value())?;
        if !progress.complete || progress.signature != signature || progress.revision != revision {
            return Err(ready.into());
        }
        let table = tx.open_table(MATCHES)?;
        let mut ids = Vec::new();
        let mut deleted = Vec::new();
        for row in table.range((key.as_str(), 0)..=(key.as_str(), u32::MAX))? {
            let (index, flag) = row?;
            let (_, id) = index.value();
            ids.push(id);
            if flag.value() {
                deleted.push(id);
            }
        }
        Ok(json!({"ids":ids,"deletedIds":deleted}))
    }
}

fn validate(progress: &Progress) -> Result<()> {
    if progress.version != 1 || progress.signature.is_empty() || progress.revision.is_empty() {
        return Err("Некорректный индекс ISBN".into());
    }
    Ok(())
}

fn parse_format_tag(value: &str) -> Result<u8> {
    if value.eq_ignore_ascii_case("fb2") {
        Ok(FORMAT_FB2)
    } else if value.eq_ignore_ascii_case("epub") {
        Ok(FORMAT_EPUB)
    } else {
        Err("Некорректный формат книги в кэше ISBN".into())
    }
}

fn encode_stamp(stamp: SourceStamp) -> [u8; 33] {
    let mut out = [0u8; 33];
    out[0] = SOURCE_STAMP_VERSION;
    out[1..9].copy_from_slice(&stamp.len.to_le_bytes());
    out[9..25].copy_from_slice(&stamp.modified_ns.to_le_bytes());
    out[25..33].copy_from_slice(&stamp.inode.to_le_bytes());
    out
}

fn decode_stamp(bytes: &[u8]) -> Option<SourceStamp> {
    if bytes.len() != 33 || bytes[0] != SOURCE_STAMP_VERSION {
        return None;
    }
    let len = u64::from_le_bytes(bytes[1..9].try_into().ok()?);
    let modified_ns = i128::from_le_bytes(bytes[9..25].try_into().ok()?);
    let inode = u64::from_le_bytes(bytes[25..33].try_into().ok()?);
    Some(SourceStamp {
        inode,
        len,
        modified_ns,
    })
}

fn encode_entry(format: u8, limit: u64, numbers: &[String]) -> Result<Vec<u8>> {
    const INVALID_CACHED_ISBN: &str = "Некорректный ISBN в сохранённом кэше";
    if format != FORMAT_FB2 && format != FORMAT_EPUB {
        return Err("Некорректный формат книги в кэше ISBN".into());
    }
    let mut normalized = Vec::with_capacity(numbers.len());
    for number in numbers {
        let value = isbn::normalize(number).ok_or(INVALID_CACHED_ISBN)?;
        normalized.push(value);
    }
    let count = u16::try_from(normalized.len()).map_err(|_| "Слишком много ISBN в книге")?;
    let capacity = 12 + normalized.iter().map(|n| 1 + n.len()).sum::<usize>();
    let mut out = Vec::with_capacity(capacity);
    out.push(SOURCE_ENTRY_VERSION);
    out.push(format);
    out.extend_from_slice(&limit.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    for number in &normalized {
        let len = u8::try_from(number.len()).map_err(|_| INVALID_CACHED_ISBN)?;
        out.push(len);
        out.extend_from_slice(number.as_bytes());
    }
    Ok(out)
}

fn decode_entry(bytes: &[u8]) -> Option<(u8, u64, Vec<String>)> {
    if bytes.len() < 12 || bytes[0] != SOURCE_ENTRY_VERSION {
        return None;
    }
    let format = bytes[1];
    if format != FORMAT_FB2 && format != FORMAT_EPUB {
        return None;
    }
    let limit = u64::from_le_bytes(bytes[2..10].try_into().ok()?);
    let count = usize::from(u16::from_le_bytes(bytes[10..12].try_into().ok()?));
    let mut offset = 12;
    let mut numbers = Vec::with_capacity(count);
    for _ in 0..count {
        let len = usize::from(*bytes.get(offset)?);
        offset += 1;
        let end = offset.checked_add(len)?;
        let slice = bytes.get(offset..end)?;
        numbers.push(std::str::from_utf8(slice).ok()?.to_owned());
        offset = end;
    }
    if offset != bytes.len() {
        return None;
    }
    Some((format, limit, numbers))
}

fn write_source_cache(tx: &WriteTransaction, writes: &[SourceCacheWrite]) -> Result<()> {
    if writes.is_empty() {
        return Ok(());
    }
    let mut stamps = tx.open_table(SOURCE_STAMPS)?;
    let mut entries = tx.open_table(SOURCE_ENTRIES)?;
    let mut synced = HashMap::<&[u8], SourceStamp>::new();
    for write in writes {
        if write.source_key.is_empty() {
            continue;
        }
        let key = write.source_key.as_slice();
        if synced.get(key) != Some(&write.stamp) {
            let stored = stamps
                .get(key)?
                .and_then(|value| decode_stamp(value.value()));
            if stored != Some(write.stamp) {
                let mut stale = Vec::new();
                for row in entries.range((key, "")..)? {
                    let (entry_key, _) = row?;
                    let (row_source, row_member) = entry_key.value();
                    if row_source != key {
                        break;
                    }
                    stale.push(row_member.to_owned());
                }
                for member in stale {
                    entries.remove((key, member.as_str()))?;
                }
                let encoded_stamp = encode_stamp(write.stamp);
                stamps.insert(key, encoded_stamp.as_slice())?;
            }
            synced.insert(key, write.stamp);
        }
        let encoded = encode_entry(write.format, write.limit, &write.numbers)?;
        entries.insert((key, write.member.as_str()), encoded.as_slice())?;
    }
    Ok(())
}

fn write_checkpoint(tx: &WriteTransaction, checkpoint: &Checkpoint) -> Result<()> {
    let mut matches = tx.open_table(MATCHES)?;
    for Row(id, numbers, deleted) in &checkpoint.entries {
        for number in numbers {
            let normalized =
                isbn::normalize(number).ok_or("Некорректный ISBN в сохранённом индексе")?;
            matches.insert((normalized.as_str(), *id), *deleted)?;
        }
    }
    write_source_cache(tx, &checkpoint.cache_entries)?;
    let bytes = serde_json::to_vec(&checkpoint.progress)?;
    tx.open_table(STATE)?.insert(0, bytes.as_slice())?;
    Ok(())
}

pub fn serve(mut input: impl BufRead, mut output: impl Write) -> Result<()> {
    let mut store = Store::default();
    while let Some(request) = header::<Request>(&mut input)? {
        let result = match request {
            Request::Load { file } => store
                .load(&file)
                .and_then(|status| Ok(serde_json::to_value(status)?)),
            Request::Save {
                file,
                bytes,
                reset,
                clear_cache,
            } => with_body(&mut input, bytes, |reader| {
                if bytes > BODY_LIMIT {
                    return Err("Превышен размер контрольной точки ISBN".into());
                }
                let checkpoint: JsonCheckpoint = serde_json::from_reader(reader)?;
                store.save(&file, checkpoint.into_checkpoint()?, reset, clear_cache)
            })?,
            Request::LookupCache { file, bytes } => with_body(&mut input, bytes, |reader| {
                if bytes > BODY_LIMIT {
                    return Err("Превышен размер запроса кэша ISBN".into());
                }
                let raw: Vec<JsonCacheQuery> = serde_json::from_reader(reader)?;
                let mut owned = Vec::with_capacity(raw.len());
                for item in raw {
                    owned.push((
                        item.source_key.into_bytes(),
                        item.stamp.try_into()?,
                        item.member,
                        parse_format_tag(&item.format)?,
                        item.limit,
                    ));
                }
                let queries: Vec<_> = owned
                    .iter()
                    .map(
                        |(source_key, stamp, member, format, limit)| SourceCacheQuery {
                            source_key: source_key.as_slice(),
                            stamp: *stamp,
                            member: member.as_str(),
                            format: *format,
                            limit: *limit,
                        },
                    )
                    .collect();
                let hits = store.lookup_cache(&file, &queries)?;
                Ok(serde_json::to_value(hits)?)
            })?,
            Request::Select {
                file,
                signature,
                revision,
                value,
            } => store.select(&file, &signature, &revision, &value),
            Request::Release { file } => {
                if store
                    .cache
                    .as_ref()
                    .is_some_and(|(path, _)| *path == file.with_extension("redb"))
                {
                    store.cache = None;
                }
                Ok(Value::Null)
            }
        };
        match result {
            Ok(value) => {
                Frames(&mut output).write_all(&serde_json::to_vec(&value)?)?;
                complete(&mut output, None, None)?;
            }
            Err(error) => complete(&mut output, Some(error.to_string()), None)?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(signature: &str, revision: &str, last_id: u32, complete: bool) -> Progress {
        Progress {
            version: 1,
            signature: signature.into(),
            revision: revision.into(),
            last_id,
            checked: u64::from(last_id),
            total: 10,
            found: u64::from(last_id > 0),
            errors: 0,
            skipped: 0,
            complete,
            updated_at: Some(1),
        }
    }

    #[test]
    fn source_cache_reuses_unchanged_archives_and_invalidates_properly() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("isbn-index.json");
        let mut store = Store::default();
        let stamp_a = SourceStamp {
            inode: 10,
            len: 4096,
            modified_ns: 1_700_000_000_123_456_789,
        };
        let stamp_b = SourceStamp {
            inode: 20,
            len: 8192,
            modified_ns: 1_700_000_001_000_000_000,
        };

        store
            .save(
                &file,
                Checkpoint {
                    progress: progress("sig-1", "rev-1", 0, false),
                    entries: Vec::new(),
                    cache_entries: Vec::new(),
                },
                true,
                false,
            )
            .unwrap();
        store
            .save(
                &file,
                Checkpoint {
                    progress: progress("sig-1", "rev-1", 3, true),
                    entries: vec![Row(1, vec!["0306406152".into()], false)],
                    cache_entries: vec![
                        SourceCacheWrite {
                            source_key: b"/lib/a.7z".to_vec(),
                            stamp: stamp_a,
                            member: "1.fb2".into(),
                            format: FORMAT_FB2,
                            limit: 1024,
                            numbers: vec!["0-306-40615-2".into()],
                        },
                        SourceCacheWrite {
                            source_key: b"/lib/a.7z".to_vec(),
                            stamp: stamp_a,
                            member: "empty.fb2".into(),
                            format: FORMAT_FB2,
                            limit: 1024,
                            numbers: Vec::new(),
                        },
                        SourceCacheWrite {
                            source_key: b"/lib/b.7z".to_vec(),
                            stamp: stamp_b,
                            member: "2.epub".into(),
                            format: FORMAT_EPUB,
                            limit: 1024,
                            numbers: vec!["9783161484100".into()],
                        },
                    ],
                },
                false,
                false,
            )
            .unwrap();

        // Reset index after a catalogue update without clearing the source cache.
        store
            .save(
                &file,
                Checkpoint {
                    progress: progress("sig-2", "rev-2", 0, false),
                    entries: Vec::new(),
                    cache_entries: Vec::new(),
                },
                true,
                false,
            )
            .unwrap();

        let hits = store
            .lookup_cache(
                &file,
                &[
                    SourceCacheQuery {
                        source_key: b"/lib/a.7z",
                        stamp: stamp_a,
                        member: "1.fb2",
                        format: FORMAT_FB2,
                        limit: 2048,
                    },
                    SourceCacheQuery {
                        source_key: b"/lib/a.7z",
                        stamp: stamp_a,
                        member: "empty.fb2",
                        format: FORMAT_FB2,
                        limit: 1024,
                    },
                    SourceCacheQuery {
                        source_key: b"/lib/a.7z",
                        stamp: stamp_a,
                        member: "empty.fb2",
                        format: FORMAT_FB2,
                        limit: 2048,
                    },
                    SourceCacheQuery {
                        source_key: b"/lib/a.7z",
                        stamp: stamp_a,
                        member: "1.fb2",
                        format: FORMAT_FB2,
                        limit: 512,
                    },
                    SourceCacheQuery {
                        source_key: b"/lib/a.7z",
                        stamp: stamp_a,
                        member: "1.fb2",
                        format: FORMAT_EPUB,
                        limit: 1024,
                    },
                    SourceCacheQuery {
                        source_key: b"/lib/b.7z",
                        stamp: stamp_b,
                        member: "2.epub",
                        format: FORMAT_EPUB,
                        limit: 1024,
                    },
                ],
            )
            .unwrap();
        assert_eq!(
            hits,
            vec![
                Some(vec!["9780306406157".into()]),
                Some(Vec::new()),
                None,
                None,
                None,
                Some(vec!["9783161484100".into()]),
            ]
        );

        // Replacing archive A invalidates stale members of A while preserving archive B.
        let stamp_a2 = SourceStamp {
            inode: 11,
            ..stamp_a
        };
        assert_eq!(
            store
                .lookup_cache(
                    &file,
                    &[SourceCacheQuery {
                        source_key: b"/lib/a.7z",
                        stamp: stamp_a2,
                        member: "1.fb2",
                        format: FORMAT_FB2,
                        limit: 1024,
                    }],
                )
                .unwrap(),
            vec![None]
        );
        store
            .save(
                &file,
                Checkpoint {
                    progress: progress("sig-2", "rev-2", 1, false),
                    entries: Vec::new(),
                    cache_entries: vec![SourceCacheWrite {
                        source_key: b"/lib/a.7z".to_vec(),
                        stamp: stamp_a2,
                        member: "1.fb2".into(),
                        format: FORMAT_FB2,
                        limit: 1024,
                        numbers: vec!["9780131103627".into()],
                    }],
                },
                false,
                false,
            )
            .unwrap();

        let after_replace = store
            .lookup_cache(
                &file,
                &[
                    SourceCacheQuery {
                        source_key: b"/lib/a.7z",
                        stamp: stamp_a2,
                        member: "1.fb2",
                        format: FORMAT_FB2,
                        limit: 1024,
                    },
                    SourceCacheQuery {
                        source_key: b"/lib/a.7z",
                        stamp: stamp_a2,
                        member: "empty.fb2",
                        format: FORMAT_FB2,
                        limit: 1024,
                    },
                    SourceCacheQuery {
                        source_key: b"/lib/b.7z",
                        stamp: stamp_b,
                        member: "2.epub",
                        format: FORMAT_EPUB,
                        limit: 1024,
                    },
                ],
            )
            .unwrap();
        assert_eq!(
            after_replace,
            vec![
                Some(vec!["9780131103627".into()]),
                None,
                Some(vec!["9783161484100".into()]),
            ]
        );

        // Explicit full rebuild clears the source cache too.
        store
            .save(
                &file,
                Checkpoint {
                    progress: progress("sig-2", "rev-3", 0, false),
                    entries: Vec::new(),
                    cache_entries: Vec::new(),
                },
                true,
                true,
            )
            .unwrap();
        let after_force = store
            .lookup_cache(
                &file,
                &[
                    SourceCacheQuery {
                        source_key: b"/lib/a.7z",
                        stamp: stamp_a2,
                        member: "1.fb2",
                        format: FORMAT_FB2,
                        limit: 1024,
                    },
                    SourceCacheQuery {
                        source_key: b"/lib/b.7z",
                        stamp: stamp_b,
                        member: "2.epub",
                        format: FORMAT_EPUB,
                        limit: 1024,
                    },
                ],
            )
            .unwrap();
        assert_eq!(after_force, vec![None, None]);
    }
}
