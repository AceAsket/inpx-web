use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    Checkpoint, FORMAT_EPUB, FORMAT_FB2, Progress, Row, SourceCacheQuery, SourceCacheWrite,
    SourceStamp, Store,
};
use crate::Result;
use crate::book_archive::{IsbnMember, IsbnReader};
use crate::book_delivery::Book;
use crate::book_metadata::Format;
use crate::book_source::{Folder, member_name};
use crate::crypto_support::{hex, random};
use crate::file_stamp::{FileStamp, path_stamp};
use crate::library_sources::{Kind, Source};
use crate::portable_stamps::IsbnStamps;
use crate::standalone_catalogue::Catalogue;

const READY: &str =
    "Индекс ISBN ещё не готов. Администратор может подготовить его в разделе «Задачи»";
const INVALID: &str = "Не удалось прочитать индекс ISBN. Запустите полную перестройку.";

pub struct IsbnIndex {
    file: PathBuf,
    book_limit: AtomicU64,
    shared: Mutex<Shared>,
    store: Mutex<Store>,
}

#[derive(Default)]
struct Shared {
    build: Option<Active>,
    error: String,
}

struct Active {
    progress: Progress,
    cancel: Arc<AtomicBool>,
    started: Instant,
    started_checked: u64,
}

pub struct IsbnBuild {
    progress: Progress,
    catalogue_signature: String,
    book_limit: u64,
    pending: Vec<Row>,
    pending_cache: Vec<SourceCacheWrite>,
    cancel: Arc<AtomicBool>,
    checkpoint: Instant,
}

impl IsbnIndex {
    pub fn new(file: PathBuf, book_limit: u64) -> Self {
        Self {
            file,
            book_limit: AtomicU64::new(book_limit),
            shared: Mutex::default(),
            store: Mutex::default(),
        }
    }

    pub fn set_book_limit(&self, bytes: u64) {
        self.book_limit.store(bytes, Ordering::Relaxed);
    }

    pub fn has_saved(&self) -> bool {
        self.file
            .with_extension("redb")
            .try_exists()
            .unwrap_or(true)
            || self.file.try_exists().unwrap_or(true)
    }

    pub fn status(&self, signature: &str) -> Value {
        let signature = index_signature(signature, self.book_limit.load(Ordering::Relaxed));
        let shared = self.shared.lock().expect("ISBN job");
        if let Some(job) = &shared.build {
            let mut current = status(
                "running",
                (job.progress.signature == signature).then_some(&job.progress),
                "",
            );
            if job.progress.signature == signature {
                let done = job.progress.checked.saturating_sub(job.started_checked);
                let left = job.progress.total.saturating_sub(job.progress.checked);
                if done > 0 && left > 0 {
                    current["remainingSeconds"] =
                        ((job.started.elapsed().as_secs_f64() * left as f64 / done as f64).ceil()
                            as u64)
                            .into();
                }
            }
            return current;
        }
        let saved = self.store.lock().expect("ISBN store").load(&self.file);
        let saved = match saved {
            Ok(saved) => saved.filter(|progress| progress.signature == signature),
            Err(error) => {
                eprintln!("ISBN index: {error}");
                return status("empty", None, INVALID);
            }
        };
        let label =
            saved.as_ref().map_or(
                "empty",
                |progress| if progress.complete { "ready" } else { "paused" },
            );
        status(label, saved.as_ref(), &shared.error)
    }

    pub fn start(&self, signature: String, total: u64, force: bool) -> Result<Option<IsbnBuild>> {
        let mut shared = self.shared.lock().expect("ISBN job");
        if shared.build.is_some() {
            return Err("Подготовка ISBN уже выполняется".into());
        }
        let catalogue_signature = signature;
        let book_limit = self.book_limit.load(Ordering::Relaxed);
        let signature = index_signature(&catalogue_signature, book_limit);
        let mut store = self.store.lock().expect("ISBN store");
        let saved = if force {
            None
        } else {
            store
                .load(&self.file)
                .map_err(|error| {
                    eprintln!("ISBN index: {error}");
                    INVALID
                })?
                .filter(|progress| progress.signature == signature)
        };
        if saved.as_ref().is_some_and(|progress| progress.complete) {
            return Ok(None);
        }
        let progress = match saved {
            Some(progress) => Progress { total, ..progress },
            None => {
                let progress = Progress {
                    version: 1,
                    signature,
                    revision: hex(&random::<12>()?),
                    last_id: 0,
                    checked: 0,
                    total,
                    found: 0,
                    errors: 0,
                    skipped: 0,
                    complete: false,
                    updated_at: Some(millis()),
                };
                store.save(
                    &self.file,
                    Checkpoint {
                        progress: progress.clone(),
                        entries: Vec::new(),
                        cache_entries: Vec::new(),
                    },
                    true,
                    force,
                )?;
                progress
            }
        };
        let cancel = Arc::new(AtomicBool::default());
        shared.build = Some(Active {
            started: Instant::now(),
            started_checked: progress.checked,
            progress: progress.clone(),
            cancel: cancel.clone(),
        });
        shared.error.clear();
        Ok(Some(IsbnBuild {
            progress,
            catalogue_signature,
            book_limit,
            pending: Vec::new(),
            pending_cache: Vec::new(),
            cancel,
            checkpoint: Instant::now(),
        }))
    }

    pub fn cancel(&self) {
        if let Some(build) = self.shared.lock().expect("ISBN job").build.as_ref() {
            build.cancel.store(true, Ordering::Release);
        }
    }

    pub fn checkpoint(&self, build: &mut IsbnBuild) -> Result<bool> {
        let mut shared = self.shared.lock().expect("ISBN job");
        let saved = build.pending.len() >= 4096
            || build.pending_cache.len() >= 4096
            || build.checkpoint.elapsed() >= Duration::from_secs(30);
        if saved {
            self.save(build)?;
        }
        if let Some(active) = shared.build.as_mut() {
            active.progress = build.progress.clone();
        }
        Ok(saved)
    }

    pub fn finish(&self, mut build: IsbnBuild, outcome: Result<bool>) -> &'static str {
        let mut shared = self.shared.lock().expect("ISBN job");
        let mut result = "failed";
        let mut error = match outcome {
            Ok(completed) => {
                build.progress.complete = completed && !build.cancelled();
                if build.progress.complete {
                    result = "ready";
                    String::new()
                } else {
                    result = "cancelled";
                    "Подготовка ISBN отменена".into()
                }
            }
            Err(error) => error.to_string(),
        };
        if let Err(error_saving) = self.save(&mut build) {
            result = "checkpoint-failed";
            error = error_saving.to_string();
        }
        shared.error = error;
        shared.build = None;
        result
    }

    fn save(&self, build: &mut IsbnBuild) -> Result<()> {
        build.progress.updated_at = Some(millis());
        let checkpoint = Checkpoint {
            progress: build.progress.clone(),
            entries: build.pending.clone(),
            cache_entries: build.pending_cache.clone(),
        };
        let mut store = self.store.lock().expect("ISBN store");
        store.save(&self.file, checkpoint, false, false)?;
        build.pending.clear();
        build.pending_cache.clear();
        build.checkpoint = Instant::now();
        Ok(())
    }

    fn lookup_cache(&self, queries: &[SourceCacheQuery<'_>]) -> Result<Vec<Option<Vec<String>>>> {
        self.store
            .lock()
            .expect("ISBN store")
            .lookup_cache(&self.file, queries)
    }

    fn select(&self, signature: &str, value: &str) -> Result<HashSet<u32>> {
        let signature = index_signature(signature, self.book_limit.load(Ordering::Relaxed));
        let mut store = self.store.lock().expect("ISBN store");
        let progress = store
            .load(&self.file)?
            .filter(|progress| progress.complete && progress.signature == signature)
            .ok_or(READY)?;
        let response = store.select(&self.file, &signature, &progress.revision, value)?;
        let ids = response["ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_u64().and_then(|id| id.try_into().ok()))
            .collect();
        Ok(ids)
    }
}

fn index_signature(catalogue: &str, book_limit: u64) -> String {
    format!("isbn-v2:{book_limit}:{catalogue}")
}

impl IsbnBuild {
    pub fn signature(&self) -> &str {
        &self.catalogue_signature
    }
    pub fn last_id(&self) -> u32 {
        self.progress.last_id
    }
    pub fn revision(&self) -> &str {
        &self.progress.revision
    }
    pub fn counts(&self) -> (u64, u64, u64, u64) {
        let progress = &self.progress;
        (
            progress.checked,
            progress.found,
            progress.errors,
            progress.skipped,
        )
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    pub fn reader(&self) -> BookIsbnReader {
        BookIsbnReader {
            archive: IsbnReader::default(),
            portable: IsbnStamps::default(),
            limit: self.book_limit,
        }
    }

    pub fn record_batch<P>(
        &mut self,
        index: &IsbnIndex,
        rows: Vec<Value>,
        sources: &[Source],
        reader: &mut BookIsbnReader,
        spare_workers: impl Fn(usize) -> Vec<P>,
        mut reading: impl FnMut(&str, &str),
    ) -> Result<()> {
        enum Outcome {
            Numbers(Vec<String>),
            Skipped,
            Unread,
        }
        let mut records = Vec::with_capacity(rows.len());
        let mut groups = HashMap::<(_, String), (&Source, Vec<IsbnMember>)>::new();
        for (row_index, row) in rows.into_iter().enumerate() {
            let id = row["id"]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or("Некорректный идентификатор книги")?;
            let deleted = row["del"].as_i64().unwrap_or_default() != 0;
            let numbers = crate::isbn::extract(row["isbn"].as_str().unwrap_or_default());
            let ext = row["ext"].as_str().unwrap_or_default();
            let format = if ext.eq_ignore_ascii_case("fb2") {
                Some(Format::Fb2)
            } else if ext.eq_ignore_ascii_case("epub") {
                Some(Format::Epub)
            } else {
                None
            };
            let outcome = if !numbers.is_empty() {
                Outcome::Numbers(numbers)
            } else if let Some(format) = format.filter(|_| !deleted) {
                if let Ok(book) = serde_json::from_value::<Book>(row)
                    && let Some(source) = book.source(sources)
                    && let Ok(name) = member_name(&format!("{}.{}", book.file, book.ext))
                {
                    groups
                        .entry((&source.lib_dir, book.folder))
                        .or_insert_with(|| (source, Vec::new()))
                        .1
                        .push(IsbnMember {
                            row: row_index,
                            name,
                            format,
                        });
                }
                Outcome::Unread
            } else {
                Outcome::Skipped
            };
            records.push((id, deleted, outcome));
        }
        for ((library, folder), (source, members)) in groups {
            if self.cancelled() {
                return Ok(());
            }
            let Ok(resolved) = Folder::resolve(library, &folder) else {
                continue;
            };
            let archive_name = Path::new(&folder)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            let mut identify = |path: &Path| {
                CacheSource::read(path, source, &resolved, index, &mut reader.portable)
            };
            if resolved.archived {
                let identity = identify(&resolved.path);
                let uncached = if let Some(meta) = &identity {
                    let queries: Vec<_> = members
                        .iter()
                        .map(|member| SourceCacheQuery {
                            source_key: &meta.key,
                            stamp: meta.stamp,
                            member: member.name.as_str(),
                            format: format_tag(member.format),
                            limit: reader.limit,
                        })
                        .collect();
                    let hits = index
                        .lookup_cache(&queries)
                        .unwrap_or_else(|_| vec![None; queries.len()]);
                    let mut remaining = Vec::new();
                    for (member, hit) in members.into_iter().zip(hits) {
                        if let Some(numbers) = hit {
                            records[member.row].2 = Outcome::Numbers(numbers);
                        } else {
                            remaining.push(member);
                        }
                    }
                    remaining
                } else {
                    members
                };
                if uncached.is_empty() {
                    continue;
                }
                reading(&source.id, archive_name);
                let mut parsed = Vec::new();
                let _ = reader.archive.read_group(
                    &resolved,
                    &uncached,
                    reader.limit,
                    &self.cancel,
                    &spare_workers,
                    |row, numbers| {
                        records[row].2 = Outcome::Numbers(numbers.clone());
                        parsed.push((row, numbers));
                    },
                );
                if let Some(meta) = identity
                    && !parsed.is_empty()
                    && meta.unchanged(&resolved.path)
                {
                    let by_row: HashMap<usize, (&str, u8)> = uncached
                        .iter()
                        .map(|m| (m.row, (m.name.as_str(), format_tag(m.format))))
                        .collect();
                    let mut seen = HashSet::new();
                    for (row, numbers) in parsed {
                        if let Some(&(member, format)) = by_row.get(&row)
                            && seen.insert(member)
                        {
                            self.pending_cache.push(SourceCacheWrite {
                                source_key: meta.key.clone(),
                                stamp: meta.stamp,
                                member: member.to_owned(),
                                format,
                                limit: reader.limit,
                                numbers,
                            });
                        }
                    }
                }
            } else {
                let mut loose_meta = Vec::with_capacity(members.len());
                for member in &members {
                    let meta = resolved
                        .loose_path(&member.name)
                        .ok()
                        .and_then(|path| identify(&path).map(|identity| (path, identity)));
                    loose_meta.push(meta);
                }
                let mut queries = Vec::new();
                let mut query_slots = Vec::new();
                for (pos, (member, meta)) in members.iter().zip(&loose_meta).enumerate() {
                    if let Some((_, identity)) = meta {
                        queries.push(SourceCacheQuery {
                            source_key: &identity.key,
                            stamp: identity.stamp,
                            member: "",
                            format: format_tag(member.format),
                            limit: reader.limit,
                        });
                        query_slots.push(pos);
                    }
                }
                let hits = index
                    .lookup_cache(&queries)
                    .unwrap_or_else(|_| vec![None; queries.len()]);
                let mut cached_pos = HashSet::new();
                for (pos, hit) in query_slots.into_iter().zip(hits) {
                    if let Some(numbers) = hit {
                        records[members[pos].row].2 = Outcome::Numbers(numbers);
                        cached_pos.insert(pos);
                    }
                }
                let mut uncached = Vec::new();
                let mut uncached_meta = HashMap::new();
                for (pos, (member, meta)) in members.into_iter().zip(loose_meta).enumerate() {
                    if !cached_pos.contains(&pos) {
                        if let Some((path, identity)) = meta {
                            let format = format_tag(member.format);
                            uncached_meta.insert(member.row, (path, identity, format));
                        }
                        uncached.push(member);
                    }
                }
                if uncached.is_empty() {
                    continue;
                }
                reading(&source.id, archive_name);
                let mut parsed = Vec::new();
                let _ = reader.archive.read_group(
                    &resolved,
                    &uncached,
                    reader.limit,
                    &self.cancel,
                    &spare_workers,
                    |row, numbers| {
                        records[row].2 = Outcome::Numbers(numbers.clone());
                        parsed.push((row, numbers));
                    },
                );
                let mut seen = HashSet::<&Path>::new();
                for (row, numbers) in parsed {
                    if let Some((path, identity, format)) = uncached_meta.get(&row)
                        && identity.unchanged(path)
                        && seen.insert(path.as_path())
                    {
                        self.pending_cache.push(SourceCacheWrite {
                            source_key: identity.key.clone(),
                            stamp: identity.stamp,
                            member: String::new(),
                            format: *format,
                            limit: reader.limit,
                            numbers,
                        });
                    }
                }
            }
        }
        // A checkpoint advances only over a complete page in catalogue ID order.
        if !self.cancelled() {
            for (id, deleted, outcome) in records {
                match outcome {
                    Outcome::Numbers(numbers) if !numbers.is_empty() => {
                        self.pending.push(Row(id, numbers, deleted));
                        self.progress.found += 1;
                    }
                    Outcome::Numbers(_) => {}
                    Outcome::Unread => self.progress.errors += 1,
                    Outcome::Skipped => self.progress.skipped += 1,
                }
                self.progress.checked += 1;
                self.progress.last_id = id;
            }
        }
        Ok(())
    }
}

pub struct BookIsbnReader {
    archive: IsbnReader,
    portable: IsbnStamps,
    limit: u64,
}

fn on_original_volume(source: &Source) -> bool {
    let Some(label) = source.index_dir.as_deref() else {
        return false;
    };
    if label == source.lib_dir {
        return true;
    }
    // After a CMD launch the working directory may contain 8.3 aliases.
    // A relative portable label or two failed lookups do not prove identity.
    cfg!(windows)
        && label.is_absolute()
        && matches!(
            (label.canonicalize(), source.lib_dir.canonicalize()),
            (Ok(old), Ok(current)) if old == current
        )
}

impl Catalogue {
    pub fn attach_isbn_index(&mut self, index: Arc<IsbnIndex>) {
        self.isbn_index = Some(index);
    }

    pub fn isbn_signature(&self) -> Result<String> {
        if let Some(signature) = self.isbn_revision.lock().expect("ISBN revision").as_ref() {
            return Ok(signature.clone());
        }
        Ok(hex(&Sha256::digest(serde_json::to_vec(&json!([
            ["indexUpdate", self.index_update],
            ["inpxHash", self.inpx_hash]
        ]))?)))
    }

    pub fn refresh_isbn_signature(&self, sources: &[Source]) -> Result<String> {
        let _check = self
            .isbn_revision_check
            .lock()
            .expect("ISBN revision check");
        if let Some(inputs) = self.isbn_inputs.as_ref() {
            let data = self
                .isbn_index
                .as_ref()
                .and_then(|index| index.file.parent());
            let signature = inputs.signature(sources, data);
            // Only the original volume can prove the RC22 path + inode + ns
            // signature. Upgrade once, before copying, never on a mere size match.
            if let Some(index) = &self.isbn_index
                && self.isbn_revision.lock().expect("ISBN revision").is_none()
                && index.has_saved()
                && sources.iter().any(on_original_volume)
            {
                let limit = index.book_limit.load(Ordering::Relaxed);
                let next = index_signature(&signature, limit);
                let saved = index.store.lock().expect("ISBN store").load(&index.file);
                if let Ok(Some(saved)) = saved
                    && saved.signature != next
                    && saved.signature == index_signature(&inputs.signature(sources, None), limit)
                {
                    let shared = index.shared.lock().expect("ISBN job");
                    if shared.build.is_none() {
                        index.store.lock().expect("ISBN store").migrate_signature(
                            &index.file,
                            &saved,
                            &next,
                        )?;
                    }
                }
            }
            *self.isbn_revision.lock().expect("ISBN revision") = Some(signature.clone());
            return Ok(signature);
        }
        self.isbn_signature()
    }

    pub fn set_isbn_revision(&mut self, revision: Option<String>) {
        *self.isbn_revision.get_mut().expect("ISBN revision") = revision;
    }

    pub(crate) fn isbn_candidates(&self, value: &str) -> Result<HashSet<u32>> {
        let index = self.isbn_index.as_ref().ok_or(READY)?;
        index.select(&self.isbn_signature()?, value)
    }

    pub(crate) fn isbn_filter_ready(&self) -> bool {
        self.isbn_index
            .as_ref()
            .zip(self.isbn_signature().ok())
            .is_some_and(|(index, signature)| index.status(&signature)["state"] == "ready")
    }

    pub fn source_book_batch(&self, after: Option<u32>) -> Result<(Vec<Value>, Option<u32>)> {
        self.source_book_sample(after, 250)
    }

    pub fn source_book_sample(
        &self,
        after: Option<u32>,
        limit: usize,
    ) -> Result<(Vec<Value>, Option<u32>)> {
        self.check_lease()?;
        let crate::StoreResponse::Page { rows, after } =
            self.store.query(serde_json::from_value(json!({
                "op":"scan","generation":self.generation,"after":after,"limit":limit,
                "fields":["id","_uid","title","folder","file","ext","sourceId","sourceLibDir","isbn","del"],
            }))?)?
        else {
            unreachable!("catalogue book scan")
        };
        let books = rows
            .iter()
            .map(|row| serde_json::from_str(row.get()))
            .collect::<std::result::Result<_, _>>()?;
        Ok((books, after))
    }
}

fn status(label: &str, progress: Option<&Progress>, error: &str) -> Value {
    let mut value = json!({"state":label,"checked":0,"total":0,"found":0,"errors":0,"skipped":0,"error":error,"remote":false});
    if let Some(progress) = progress {
        value["checked"] = progress.checked.into();
        value["total"] = progress.total.into();
        value["found"] = progress.found.into();
        value["errors"] = progress.errors.into();
        value["skipped"] = progress.skipped.into();
        value["updatedAt"] = progress.updated_at.into();
    }
    value
}

fn format_tag(format: Format) -> u8 {
    match format {
        Format::Fb2 | Format::FolderFb2 => FORMAT_FB2,
        Format::Epub => FORMAT_EPUB,
    }
}

struct CacheSource {
    key: Vec<u8>,
    stamp: SourceStamp,
    raw: FileStamp,
}

impl CacheSource {
    fn read(
        path: &Path,
        source: &Source,
        folder: &Folder,
        index: &IsbnIndex,
        portable: &mut IsbnStamps,
    ) -> Option<Self> {
        let raw = path_stamp(path).ok()?;
        let (key, inode, modified_ns) = if let Some(base) = &source.index_dir {
            let label = base.join(folder.relative_file(path)?);
            // Folder sources inventory the whole tree under one label. INPX
            // sources may instead reference independent loose directories.
            let directory;
            let root = if folder.archived {
                None
            } else if source.kind == Some(Kind::Folder) {
                Some(base.as_path())
            } else {
                directory = folder.stamp_label(base);
                Some(directory.as_path())
            };
            let token = portable.fingerprint(index.file.parent()?, &label, path, &raw, root)?;
            // Separate portable entries from ordinary absolute paths, including
            // legacy labels that still contain the original drive letter.
            let mut key = b"\0portable\0".to_vec();
            key.extend_from_slice(label.as_os_str().as_encoded_bytes());
            (key, 0, token)
        } else {
            (
                path.as_os_str().as_encoded_bytes().to_vec(),
                raw.inode,
                raw.modified_ns,
            )
        };
        Some(Self {
            key,
            stamp: SourceStamp {
                inode,
                len: raw.len,
                modified_ns,
            },
            raw,
        })
    }

    fn unchanged(&self, path: &Path) -> bool {
        // A portable identity is for reuse across scans only. Do not mask a
        // concurrent replacement of the actual file being decoded.
        path_stamp(path).is_ok_and(|stamp| stamp == self.raw)
    }
}

fn millis() -> u64 {
    crate::access_runtime::now_ms().max(0) as u64
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;

    use zip::{ZipWriter, write::SimpleFileOptions};

    use super::*;

    fn fb2(isbn: &str) -> String {
        format!(
            "<FictionBook><description><title-info><book-title>T</book-title><lang>ru</lang>\
             </title-info><publish-info><isbn>{isbn}</isbn></publish-info></description>\
             <body><section><p>Text</p></section></body></FictionBook>"
        )
    }

    fn write_zip(path: &Path, entries: &[(&str, &str)]) {
        let file = File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        for &(name, content) in entries {
            zip.start_file(name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    fn book_row(id: u32, folder: &str, file: &str) -> Value {
        json!({
            "id": id,
            "_uid": format!("u-{id}"),
            "title": format!("Book {id}"),
            "folder": folder,
            "file": file,
            "ext": "fb2",
            "sourceId": "lib",
            "sourceLibDir": "",
            "isbn": "",
            "del": 0
        })
    }

    fn portable_source(lib: &Path) -> Source {
        Source {
            kind: None,
            id: "lib".into(),
            name: "Lib".into(),
            enabled: true,
            inpx: PathBuf::new(),
            inpx_file: PathBuf::new(),
            lib_dir: lib.to_owned(),
            index_dir: Some(PathBuf::from("../Books")),
            remote: false,
        }
    }

    #[test]
    #[cfg(windows)]
    fn portable_isbn_migration_needs_the_same_existing_directory() {
        let root = tempfile::tempdir().unwrap();
        let lib = root.path().join("Мои книги");
        std::fs::create_dir(&lib).unwrap();
        let mut source = portable_source(&lib);
        assert!(!on_original_volume(&source));
        // Force different spellings even on a volume without 8.3 aliases.
        source.index_dir = Some(lib.canonicalize().unwrap());
        assert!(on_original_volume(&source));
        source.index_dir = Some(root.path().to_owned());
        assert!(!on_original_volume(&source));
        source.index_dir = Some(root.path().join("missing-old"));
        source.lib_dir = root.path().join("missing-new");
        assert!(!on_original_volume(&source));
    }

    #[test]
    fn portable_folder_reuses_root_stamps_for_nested_books() -> Result<()> {
        use crate::isbn_revision::IsbnInputs;
        use std::fs;

        let dir = tempfile::tempdir()?;
        let lib = dir.path().join("lib");
        fs::create_dir_all(lib.join("sub/deeper"))?;
        let mut source = portable_source(&lib);
        source.kind = Some(Kind::Folder);
        let folders = [".", "sub", "sub/deeper"];
        for folder in folders {
            fs::write(lib.join(folder).join("book.fb2"), fb2("0-306-40615-2"))?;
        }
        let inputs = IsbnInputs {
            books: "test".into(),
            locations: folders
                .map(|name| ("lib".into(), String::new(), name.to_owned()))
                .into(),
        };
        inputs.signature(std::slice::from_ref(&source), Some(dir.path()));
        let index = IsbnIndex::new(dir.path().join("isbn-index.json"), 1024 * 1024);
        let mut stamps = IsbnStamps::default();
        let read = |folder: &str, stamps: &mut IsbnStamps| -> Result<_> {
            let folder = Folder::resolve(&lib, folder)?;
            let path = folder.loose_path("book.fb2")?;
            Ok(CacheSource::read(&path, &source, &folder, &index, stamps)
                .unwrap()
                .stamp)
        };
        let original = read(".", &mut stamps)?;
        assert_eq!(read("sub", &mut stamps)?, original);
        assert_eq!(read("sub/deeper", &mut stamps)?, original);
        assert_eq!(stamps.loose_hashes, 0);

        fs::write(lib.join("sub/book.fb2"), fb2(""))?;
        assert_ne!(read("sub", &mut stamps)?, original);
        assert_eq!(stamps.loose_hashes, 1);
        Ok(())
    }

    #[test]
    fn portable_isbn_update_reuses_moved_files_and_invalidates_edits() {
        use crate::isbn_revision::IsbnInputs;
        use std::{fs, time::SystemTime};

        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        let new = dir.path().join("copy");
        let data = dir.path().join("data");
        for path in [&old, &new, &data] {
            fs::create_dir(path).unwrap();
        }
        let index = IsbnIndex::new(data.join("isbn-index.json"), 1024 * 1024);
        let scan = |lib: &Path, rows: Vec<Value>| {
            let sources = [portable_source(lib)];
            let inputs = IsbnInputs {
                books: "test".into(),
                locations: rows
                    .iter()
                    .map(|row| {
                        (
                            "lib".into(),
                            String::new(),
                            row["folder"].as_str().unwrap().to_owned(),
                        )
                    })
                    .collect(),
            };
            let signature = inputs.signature(&sources, Some(&data));
            let mut build = index
                .start(signature.clone(), rows.len() as u64, false)
                .unwrap()
                .unwrap();
            let mut reader = build.reader();
            let mut reads = Vec::new();
            build
                .record_batch(
                    &index,
                    rows,
                    &sources,
                    &mut reader,
                    |_| Vec::<()>::new(),
                    |_, name| reads.push(name.to_owned()),
                )
                .unwrap();
            assert_eq!(index.finish(build, Ok(true)), "ready");
            (signature, reads)
        };

        write_zip(&old.join("a.zip"), &[("1.fb2", &fb2("0-306-40615-2"))]);
        fs::write(old.join("2.fb2"), fb2("0-8044-2957-X")).unwrap();
        let mut rows = vec![book_row(1, "a.zip", "1"), book_row(2, "", "2")];
        let (original, reads) = scan(&old, rows.clone());
        assert_eq!(reads.len(), 2);
        // The root inventory must use the same stamp file as the catalogue.
        let label = Path::new("../Books");
        let root_file = format!(
            "{}.json",
            hex(&Sha256::digest(label.as_os_str().as_encoded_bytes()))
        );
        assert!(data.join("portable-stamps-v1").join(root_file).is_file());
        for name in ["a.zip", "2.fb2"] {
            let path = new.join(name);
            fs::copy(old.join(name), &path).unwrap();
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1700000000))
                .unwrap();
        }
        let old_inputs = IsbnInputs {
            books: "test".into(),
            locations: ["a.zip", ""]
                .map(|name| ("lib".into(), String::new(), name.to_owned()))
                .into(),
        };
        assert_eq!(
            old_inputs.signature(&[portable_source(&new)], Some(&data)),
            original
        );
        write_zip(&new.join("b.zip"), &[("3.fb2", &fb2("0-131-10362-8"))]);
        rows.push(book_row(3, "b.zip", "3"));
        let (signature, reads) = scan(&new, rows.clone());
        assert_eq!(reads, ["b.zip"]);
        assert_eq!(
            index.select(&signature, "9780306406157").unwrap(),
            HashSet::from([1])
        );
        assert_eq!(
            index.select(&signature, "9780804429573").unwrap(),
            HashSet::from([2])
        );

        // A same-size edit after the move must not inherit the previous ISBN.
        fs::write(new.join("2.fb2"), fb2("0-306-40615-2")).unwrap();
        let (signature, reads) = scan(&new, rows);
        assert_eq!(reads, [""]);
        assert_eq!(
            index.select(&signature, "9780306406157").unwrap(),
            HashSet::from([1, 2])
        );
    }

    #[test]
    fn incremental_build_skips_unchanged_archives_and_force_rescans_all() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        std::fs::create_dir(&lib).unwrap();
        let one = fb2("0-306-40615-2");
        let empty = fb2("");
        write_zip(
            &lib.join("a.zip"),
            &[("1.fb2", &one), ("empty.fb2", &empty)],
        );
        write_zip(&lib.join("b.zip"), &[("2.fb2", &fb2("0-8044-2957-X"))]);

        let sources = vec![Source {
            kind: None,
            id: "lib".into(),
            name: "Lib".into(),
            inpx: PathBuf::new(),
            inpx_file: PathBuf::new(),
            lib_dir: lib.clone(),
            enabled: true,
            index_dir: None,
            remote: false,
        }];
        let index = IsbnIndex::new(dir.path().join("isbn-index.json"), 1024 * 1024);

        // Initial scan reads both a.zip and b.zip.
        let mut build = index.start("sig-1".into(), 3, false).unwrap().unwrap();
        let mut reader = build.reader();
        let mut opened = HashSet::new();
        build
            .record_batch(
                &index,
                vec![
                    book_row(1, "a.zip", "1"),
                    book_row(2, "a.zip", "empty"),
                    book_row(3, "b.zip", "2"),
                ],
                &sources,
                &mut reader,
                |_| Vec::<()>::new(),
                |_, archive| {
                    opened.insert(archive.to_owned());
                },
            )
            .unwrap();
        assert_eq!(index.finish(build, Ok(true)), "ready");
        assert_eq!(
            opened,
            HashSet::from(["a.zip".to_owned(), "b.zip".to_owned()])
        );
        assert_eq!(
            index.select("sig-1", "9780306406157").unwrap(),
            HashSet::from([1])
        );

        // Add archive c.zip and simulate a catalogue update (new signature & new book IDs).
        write_zip(&lib.join("c.zip"), &[("3.fb2", &fb2("9780131103627"))]);
        let mut build = index.start("sig-2".into(), 4, false).unwrap().unwrap();
        let mut reader = build.reader();
        let mut reopened = HashSet::new();
        build
            .record_batch(
                &index,
                vec![
                    book_row(10, "a.zip", "1"),
                    book_row(11, "a.zip", "empty"),
                    book_row(12, "b.zip", "2"),
                    book_row(13, "c.zip", "3"),
                ],
                &sources,
                &mut reader,
                |_| Vec::<()>::new(),
                |_, archive| {
                    reopened.insert(archive.to_owned());
                },
            )
            .unwrap();
        assert_eq!(index.finish(build, Ok(true)), "ready");
        assert_eq!(reopened, HashSet::from(["c.zip".to_owned()]));
        assert_eq!(
            index.select("sig-2", "9780306406157").unwrap(),
            HashSet::from([10])
        );
        assert_eq!(
            index.select("sig-2", "9780804429573").unwrap(),
            HashSet::from([12])
        );
        assert_eq!(
            index.select("sig-2", "9780131103627").unwrap(),
            HashSet::from([13])
        );

        index.set_book_limit(2 * 1024 * 1024);
        assert_eq!(index.status("sig-2")["state"], "empty");
        assert!(index.select("sig-2", "9780306406157").is_err());
        let build = index.start("sig-2".into(), 4, false).unwrap().unwrap();
        assert_eq!(build.reader().limit, 2 * 1024 * 1024);
        assert_eq!(index.finish(build, Ok(false)), "cancelled");

        // Full rebuild (force = true) clears cache and reads all three archives again.
        let mut build = index.start("sig-2".into(), 4, true).unwrap().unwrap();
        let mut reader = build.reader();
        let mut forced = HashSet::new();
        build
            .record_batch(
                &index,
                vec![
                    book_row(10, "a.zip", "1"),
                    book_row(11, "a.zip", "empty"),
                    book_row(12, "b.zip", "2"),
                    book_row(13, "c.zip", "3"),
                ],
                &sources,
                &mut reader,
                |_| Vec::<()>::new(),
                |_, archive| {
                    forced.insert(archive.to_owned());
                },
            )
            .unwrap();
        assert_eq!(index.finish(build, Ok(true)), "ready");
        let expected = HashSet::from(["a.zip", "b.zip", "c.zip"].map(str::to_owned));
        assert_eq!(forced, expected);
    }
}
