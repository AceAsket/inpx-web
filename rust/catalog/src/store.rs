mod compact_browse;

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, Write};
use std::ops::Bound::{Excluded, Unbounded};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use once_cell::sync::OnceCell;
use redb::{
    AccessGuard, Database, ReadOnlyDatabase, ReadOnlyTable, ReadTransaction, ReadableDatabase,
    ReadableTable, Table, TableDefinition, WriteTransaction,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;

use crate::catalog_entity::{
    EntityBook, EntityPage, EntityPageRequest, SeriesVolume, SeriesVolumes, series_through,
};
use crate::catalog_files::{FileCounter, FileTotals};
use crate::catalog_query::{Copies, Filter, merged_key, title_copy_key};
use crate::facets::{Facet, Label, Postings};
use crate::index::ReadDatabase;
use crate::isbn_revision::{IsbnInputBuilder, IsbnInputs};
use crate::lookup::{LookupIndex, Table as LookupTable};
use crate::lookup_discovery::{BrowseFilter, SelectedBooks};
use crate::wide_search::{self, WideOrder, WideResult, WideSearch};
use crate::{
    Result,
    index::{METADATA, REDUCED_CACHE_BYTES, check_generation, publish_with_cache},
};

const BASE_FILE: &str = "books.redb";
const PATCH_FILE: &str = "books-patch.redb";
const RECORDS: TableDefinition<u32, &[u8]> = TableDefinition::new("catalog_records_v1");
const UIDS: TableDefinition<&str, u32> = TableDefinition::new("catalog_book_uids_v1");
const BASE: &str = "base";
const MIB: usize = 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;
const MIN_READ_CACHE_BYTES: usize = 4 * MIB;
const LOW_RAM_CACHE_BYTES: usize = 16 * MIB;
const MID_RAM_CACHE_BYTES: usize = 64 * MIB;
const READ_CACHE_BYTES: usize = 96 * MIB;
const MAX_READ_CACHE_BYTES: usize = 1024 * MIB;

#[cfg(target_os = "linux")]
fn try_reflink(source: &Path, target: &Path) -> Result<bool> {
    use std::os::fd::AsRawFd;

    // Linux FS_IOC_FICLONE = _IOW(0x94, 9, int) = 0x40049409
    const FICLONE: libc::Ioctl = 0x4004_9409 as libc::Ioctl;

    let src = fs::File::open(source)?;
    let dst = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
    {
        Ok(file) => file,
        Err(_) => return Ok(false),
    };
    // SAFETY: `src` and `dst` are valid open file descriptors for the duration of the ioctl.
    // `FICLONE` expects a single `c_int` source fd and performs a copy-on-write clone.
    let rc = unsafe { libc::ioctl(dst.as_raw_fd(), FICLONE, src.as_raw_fd()) };
    if rc == 0 {
        dst.sync_all()?;
        return Ok(true);
    }
    drop(dst);
    let _ = fs::remove_file(target);
    Ok(false)
}

#[cfg(not(target_os = "linux"))]
fn try_reflink(_source: &Path, _target: &Path) -> Result<bool> {
    Ok(false)
}

pub(crate) fn stage_patch(directory: &Path, previous: &Path) -> Result<bool> {
    let base = previous.join(BASE_FILE);
    let patch = previous.join(PATCH_FILE);
    let patch_size = match fs::metadata(&patch) {
        Ok(metadata) => Some(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if let Some(size) = patch_size
        && size > fs::metadata(&base)?.len() / 4
    {
        return Ok(false);
    }
    let target = directory.join(BASE_FILE);
    let linked = if fs::hard_link(&base, &target).is_ok() {
        match open_read(&target, REDUCED_CACHE_BYTES) {
            Ok(_) => true,
            Err(error)
                if error
                    .downcast_ref::<redb::DatabaseError>()
                    .is_some_and(|error| {
                        matches!(error, redb::DatabaseError::DatabaseAlreadyOpen)
                    }) =>
            {
                // Some mounted filesystems refuse a second reader of the same inode.
                fs::remove_file(&target)?;
                false
            }
            Err(error) => return Err(error),
        }
    } else {
        false
    };
    if !linked && !try_reflink(&base, &target)? {
        fs::copy(&base, &target)?;
        fs::OpenOptions::new()
            .write(true)
            .open(&target)?
            .sync_all()?;
    }
    if patch_size.is_some() {
        fs::copy(patch, directory.join(PATCH_FILE))?;
    }
    Ok(true)
}

#[derive(Deserialize)]
struct Header {
    generation: String,
    previous: Option<String>,
    #[serde(default, rename = "lowMemory")]
    low_memory: bool,
}

#[derive(Deserialize)]
struct BookKey<'a> {
    id: u32,
    #[serde(rename = "_uid")]
    uid: &'a str,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchFields {
    words: [Vec<String>; 3],
    physical: String,
    score: f64,
}

#[derive(Deserialize)]
struct BookFrame<'a>(#[serde(borrow)] &'a RawValue, #[serde(borrow)] &'a RawValue);

pub(crate) fn decode(data: &[u8]) -> Result<(&[u8], &[u8])> {
    let (length, data) = data.split_first_chunk::<4>().ok_or("invalid stored row")?;
    data.split_at_checked(u32::from_le_bytes(*length) as usize)
        .ok_or_else(|| "truncated stored row".into())
}

fn compact_row<T: DeserializeOwned>(
    row: Option<AccessGuard<'_, &'static [u8]>>,
) -> Result<Option<T>> {
    let Some(row) = row else {
        return Ok(None);
    };
    let data = row.value();
    if data.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(decode(data)?.0)?))
}

pub(crate) struct BookStoreWriter<'a> {
    books: Table<'a, u32, &'static [u8]>,
    uids: Table<'a, &'static str, u32>,
    original: Option<ReadOnlyTable<&'static str, u32>>,
    changed: BTreeSet<u32>,
    row: Vec<u8>,
}

impl<'a> BookStoreWriter<'a> {
    fn new(transaction: &'a WriteTransaction, base: Option<&ReadTransaction>) -> Result<Self> {
        Ok(Self {
            books: transaction.open_table(RECORDS)?,
            uids: transaction.open_table(UIDS)?,
            original: base.map(|tx| tx.open_table(UIDS)).transpose()?,
            changed: BTreeSet::new(),
            row: Vec::new(),
        })
    }

    pub fn is_patch(&self) -> bool {
        self.original.is_some()
    }

    pub fn has_uid(&self, uid: &str) -> Result<bool> {
        Ok(self.uids.get(uid)?.is_some())
    }

    fn replace(&mut self, id: u32) -> Result<()> {
        if let Some(old) = self.books.get(id)?
            && !old.value().is_empty()
        {
            let (record, _) = decode(old.value())?;
            let old: BookKey = serde_json::from_slice(record)?;
            if self
                .uids
                .get(old.uid)?
                .is_some_and(|owner| owner.value() == id)
            {
                self.uids.remove(old.uid)?;
            }
        }
        self.changed.insert(id);
        Ok(())
    }

    pub fn add(
        &mut self,
        id: u32,
        uid: &str,
        record: &str,
        projection: &impl Serialize,
    ) -> Result<()> {
        self.add_bytes(id, uid, record.as_bytes(), projection)
    }

    pub fn add_bytes(
        &mut self,
        id: u32,
        uid: &str,
        data: &[u8],
        projection: &impl Serialize,
    ) -> Result<()> {
        if uid.is_empty() || uid.encode_utf16().count() > 100 {
            return Err("invalid book UID length".into());
        }
        let patch = self.original.is_some();
        if patch {
            self.replace(id)?;
        }
        self.row.clear();
        self.row
            .extend_from_slice(&u32::try_from(data.len())?.to_le_bytes());
        self.row.extend_from_slice(data);
        serde_json::to_writer(&mut self.row, projection)?;
        if self.books.insert(id, self.row.as_slice())?.is_some() && !patch {
            return Err("duplicate book ID".into());
        }
        if !patch && self.uids.insert(uid, id)?.is_some() {
            return Err("duplicate book UID".into());
        }
        Ok(())
    }

    pub fn remove(&mut self, id: u32) -> Result<()> {
        if self.original.is_none() {
            return Err("removal in a base book store".into());
        }
        self.replace(id)?;
        self.books.insert(id, &[][..])?;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        if let Some(base_uids) = self.original {
            for id in self.changed {
                let row = self.books.get(id)?.ok_or("missing patched row")?;
                if row.value().is_empty() {
                    continue;
                }
                let key: BookKey = serde_json::from_slice(decode(row.value())?.0)?;
                if let Some(owner) = base_uids.get(key.uid)?
                    && owner.value() != id
                    && self.books.get(owner.value())?.is_none()
                {
                    return Err("duplicate book UID from base".into());
                }
                if self.uids.insert(key.uid, id)?.is_some() {
                    return Err("duplicate book UID in patch".into());
                }
            }
        }
        Ok(())
    }
}

fn apply(writer: &mut BookStoreWriter<'_>, input: &mut impl BufRead) -> Result<usize> {
    let mut line = String::new();
    let mut total = 0;
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Err("incomplete book store build".into());
        }
        if let Some(end) = line.strip_prefix("finish ") {
            if end.trim().parse::<usize>()? != total {
                return Err("book store build count differs".into());
            }
            return Ok(total);
        }
        if let Some(id) = line.strip_prefix("remove ") {
            writer.remove(id.trim().parse()?)?;
        } else {
            let BookFrame(record, projection) = serde_json::from_str(&line)?;
            let key: BookKey = serde_json::from_str(record.get())?;
            writer.add(key.id, key.uid, record.get(), &projection)?;
        }
        total += 1;
    }
}

fn open_read(path: &Path, cache_bytes: usize) -> Result<ReadOnlyDatabase> {
    Ok(Database::builder()
        .set_cache_size(cache_bytes)
        .open_read_only(path)?)
}

pub fn build_store(
    directory: &Path,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<usize> {
    output.write_all(b"ready\n")?;
    output.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let header: Header = serde_json::from_str(&line)?;
    write_store(
        directory,
        &header.generation,
        header.previous.as_deref(),
        header.low_memory,
        |writer| apply(writer, &mut input),
    )
}

pub(crate) fn write_store<T>(
    directory: &Path,
    generation: &str,
    previous: Option<&str>,
    low_memory: bool,
    build: impl FnOnce(&mut BookStoreWriter<'_>) -> Result<T>,
) -> Result<T> {
    if generation.is_empty() {
        return Err("missing book store generation".into());
    }
    let populate = |tx: &WriteTransaction, base: Option<&ReadTransaction>| {
        let mut writer = BookStoreWriter::new(tx, base)?;
        let result = build(&mut writer)?;
        writer.finish()?;
        Ok(result)
    };
    let Some(previous) = previous else {
        return publish_with_cache(&directory.join(BASE_FILE), generation, low_memory, |tx| {
            populate(tx, None)
        });
    };
    let base = open_read(
        &directory.join(BASE_FILE),
        if low_memory {
            REDUCED_CACHE_BYTES
        } else {
            READ_CACHE_BYTES
        },
    )?;
    let base_read = base.begin_read()?;
    let base_meta = base_read.open_table(METADATA)?;
    let origin = base_meta
        .get("generation")?
        .ok_or("missing base generation")?;
    let path = directory.join(PATCH_FILE);
    if !path.try_exists()? {
        check_generation(&base_read, previous)?;
        return publish_with_cache(&path, generation, low_memory, |tx| {
            tx.open_table(METADATA)?.insert(BASE, origin.value())?;
            populate(tx, Some(&base_read))
        });
    }
    let mut builder = Database::builder();
    if low_memory {
        builder.set_cache_size(crate::index::LOW_MEMORY_WRITE_CACHE_BYTES);
    }
    let db = builder.open(path)?;
    let previous_read = db.begin_read()?;
    check_generation(&previous_read, previous)?;
    check_base(&previous_read, origin.value())?;
    drop(previous_read);
    let tx = db.begin_write()?;
    tx.open_table(METADATA)?.insert("generation", generation)?;
    let rows = populate(&tx, Some(&base_read))?;
    tx.commit()?;
    Ok(rows)
}

fn check_base(patch: &redb::ReadTransaction, origin: &str) -> Result<()> {
    let metadata = patch.open_table(METADATA)?;
    if !metadata
        .get(BASE)?
        .is_some_and(|value| value.value() == origin)
    {
        return Err("catalog patch is from a different book store".into());
    }
    Ok(())
}

fn check_snapshot(
    base: &ReadTransaction,
    patch: Option<&ReadTransaction>,
    generation: &str,
) -> Result<()> {
    if let Some(patch) = patch {
        check_generation(patch, generation)?;
        let metadata = base.open_table(METADATA)?;
        let origin = metadata
            .get("generation")?
            .ok_or("missing base generation")?;
        check_base(patch, origin.value())?;
    } else {
        check_generation(base, generation)?;
    }
    Ok(())
}

// One catalogue budget, including the optional patch and cached query results.
// The lookup and data stores have independent redb page caches.
pub(crate) struct ReadBudget {
    base: usize,
    patch: usize,
    lookup: usize,
    pub(crate) search: usize,
    pub(crate) opds: usize,
}

impl ReadBudget {
    fn new(bytes: usize, patched: bool) -> Self {
        let bytes = bytes.clamp(MIN_READ_CACHE_BYTES, MAX_READ_CACHE_BYTES);
        let search = (bytes / 8).min(16 * MIB);
        let opds = (bytes / 16).min(2 * MIB);
        let lookup = (bytes / 3).min(32 * MIB);
        let books = bytes - search - opds - lookup;
        let patch = if patched { (books / 4).max(MIB) } else { 0 };
        Self {
            base: books - patch,
            patch,
            lookup,
            search,
            opds,
        }
    }
}

pub struct BookStore {
    base: ReadDatabase,
    patch: Option<ReadDatabase>,
    directory: PathBuf,
    facets: [OnceCell<Postings>; Facet::Source as usize + 1],
    active_books: OnceCell<SelectedBooks>,
    wide_order: Mutex<Option<(String, Arc<WideOrder>)>>,
    lookup: OnceCell<Arc<LookupIndex>>,
    pub(crate) budget: ReadBudget,
}

impl BookStore {
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(crate) fn release_idle_views(&mut self, lookup: &mut Arc<LookupIndex>, close: bool) {
        if close {
            self.base.release();
            if let Some(patch) = &mut self.patch {
                patch.release();
            }
        }
        for facet in &mut self.facets {
            facet.take();
        }
        self.active_books.take();
        self.wide_order = Mutex::default();
        self.with_exclusive_lookup(lookup, |index| index.release_idle_views(close));
    }

    pub(crate) fn trim_read_cache(&mut self, lookup: &mut Arc<LookupIndex>) {
        self.base.trim();
        if let Some(patch) = &mut self.patch {
            patch.trim();
        }
        self.with_exclusive_lookup(lookup, LookupIndex::trim_read_cache);
    }

    // The catalogue and store share one lookup. Do not disturb any other readers.
    fn with_exclusive_lookup(
        &mut self,
        lookup: &mut Arc<LookupIndex>,
        visit: impl FnOnce(&mut LookupIndex),
    ) {
        if self
            .lookup
            .get()
            .is_some_and(|index| Arc::ptr_eq(index, lookup))
        {
            self.lookup.take();
            if let Some(index) = Arc::get_mut(lookup) {
                visit(index);
            }
            self.lookup = OnceCell::with_value(lookup.clone());
        }
    }

    pub fn read_cache_bytes(&self) -> usize {
        self.base.cache_bytes()
            + self
                .lookup
                .get()
                .map_or(0, |index| index.read_cache_bytes())
            + self.patch.as_ref().map_or(0, ReadDatabase::cache_bytes)
    }
}

#[derive(Deserialize)]
pub struct StoreRequest {
    generation: String,
    #[serde(flatten)]
    query: StoreQuery,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum StoreQuery {
    Probe {
        #[serde(default)]
        capabilities: bool,
    },
    Rows {
        ids: Vec<u32>,
        fields: Option<Vec<String>>,
    },
    #[serde(rename_all = "camelCase")]
    BookGroups {
        table: LookupTable,
        ids: Vec<u32>,
        lookup_generation: String,
    },
    Uids {
        uids: Vec<String>,
    },
    Scan {
        after: Option<u32>,
        limit: usize,
        fields: Option<Vec<String>>,
    },
    FacetLabels {
        table: Facet,
    },
    FacetBooks {
        table: Facet,
        rows: Vec<u32>,
        candidates: Option<Vec<u32>>,
    },
    FacetSelection {
        groups: Vec<FacetRows>,
    },
    EntityRows(EntityRowsRequest),
    EntityPage(EntityPageRequest),
    SeriesVolumes(SeriesVolumesRequest),
    BookOrder,
    WideSearch(WideSearch),
    Search {
        ids: Vec<u32>,
        terms: [Vec<[String; 2]>; 3],
        deleted: Option<i64>,
        source: Option<String>,
        #[serde(default)]
        filters: Vec<Filter>,
        #[serde(default)]
        copies: Copies,
    },
}

#[derive(Deserialize)]
struct FacetRows {
    table: Facet,
    rows: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EntityRowsRequest {
    table: LookupTable,
    name_ids: Vec<u32>,
    lookup_generation: String,
    groups: Vec<FacetRows>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeriesVolumesRequest {
    name_ids: Vec<u32>,
    lookup_generation: String,
    target: String,
    numbers: HashMap<String, Option<f64>>,
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum StoreResponse {
    Probe(bool),
    Capabilities {
        #[serde(rename = "advancedSearch")]
        advanced_search: bool,
        #[serde(rename = "catalogScan")]
        catalog_scan: bool,
        facets: bool,
        #[serde(rename = "facetSelection")]
        facet_selection: bool,
        #[serde(rename = "catalogueEntities")]
        catalogue_entities: bool,
        #[serde(rename = "wideSearch")]
        wide_search: bool,
    },
    Rows(Vec<Box<RawValue>>),
    Groups(Vec<BookGroup>),
    Page {
        after: Option<u32>,
        rows: Vec<Box<RawValue>>,
    },
    FacetLabels(Option<Vec<Vec<(u32, Label)>>>),
    FacetSelection(BrowseFilter),
    EntityRows(Vec<EntityBook>),
    EntityPage(EntityPage),
    SeriesVolumes(SeriesVolumes),
    Ids(Vec<u32>),
    Matches(Vec<Match>),
    Ranked(WideResult),
}

#[derive(Serialize)]
pub struct BookGroup {
    id: u32,
    name: String,
    books: Vec<Box<RawValue>>,
}

#[derive(Serialize)]
pub struct Match {
    id: u32,
    author: Box<str>,
    series: Box<str>,
    title: Box<str>,
    serno: f64,
    order: usize,
    score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    copy: Option<Box<str>>,
}

impl Match {
    fn preferred_over(&self, other: &Self) -> bool {
        self.score > other.score || self.score == other.score && self.id < other.id
    }

    fn retain_best(mut self, key: String, matches: &mut HashMap<String, Match>) -> usize {
        matches
            .entry(key)
            .and_modify(|old| {
                // Independently ranked sources may be combined in any order.
                old.order = old.order.min(self.order);
                if self.preferred_over(old) {
                    self.order = old.order;
                    std::mem::swap(old, &mut self);
                }
            })
            .or_insert(self)
            .order
    }

    fn catalogue_fields_order(&self, right: &Self) -> std::cmp::Ordering {
        self.author
            .cmp(&right.author)
            .then_with(|| self.series.is_empty().cmp(&right.series.is_empty()))
            .then_with(|| self.series.cmp(&right.series))
            .then_with(|| self.serno.total_cmp(&right.serno))
            .then_with(|| self.title.cmp(&right.title))
    }

    fn catalogue_order(&self, right: &Self) -> std::cmp::Ordering {
        self.catalogue_fields_order(right)
            .then_with(|| self.order.cmp(&right.order))
    }
}

fn sorted_ids(books: HashMap<String, Match>) -> Vec<u32> {
    let mut ranked: Vec<_> = books.into_values().collect();
    ranked.sort_unstable_by(Match::catalogue_order);
    ranked.into_iter().map(|book| book.id).collect()
}

#[derive(Deserialize)]
struct SearchRow<'a> {
    author: String,
    series: String,
    title: String,
    serno: f64,
    del: Option<i64>,
    #[serde(default, rename = "sourceId", borrow)]
    source: Cow<'a, str>,
    #[serde(default, rename = "sourceLibDir", borrow)]
    source_lib_dir: Cow<'a, str>,
    #[serde(default, borrow)]
    ext: Cow<'a, str>,
    #[serde(default, borrow)]
    folder: Cow<'a, str>,
    #[serde(default, borrow)]
    file: Cow<'a, str>,
    #[serde(default, borrow)]
    lang: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    keywords: Option<&'a RawValue>,
    #[serde(default, borrow)]
    isbn: Option<&'a RawValue>,
}

impl SearchRow<'_> {
    fn merged_key(&self, record: &[u8]) -> Result<String> {
        match title_copy_key(&self.title, &self.author, self.serno) {
            Some(key) => Ok(key),
            None => Ok(merged_key(&serde_json::from_slice(record)?)),
        }
    }

    fn rank(self, id: u32, order: usize, score: f64) -> Match {
        Match {
            id,
            order,
            score,
            author: self.author.into_boxed_str(),
            title: self.title.into_boxed_str(),
            series: self.series.into_boxed_str(),
            serno: self.serno,
            copy: None,
        }
    }
}

#[derive(Deserialize)]
struct SearchRank {
    score: f64,
    physical: String,
}

#[derive(Default)]
struct CopyGroups {
    first: HashMap<Box<str>, usize>,
    repeats: HashMap<usize, Vec<usize>>,
}

impl CopyGroups {
    fn add(&mut self, key: Box<str>, position: usize) {
        use std::collections::hash_map::Entry;
        match self.first.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(position);
            }
            Entry::Occupied(entry) => {
                let first = *entry.get();
                self.repeats
                    .entry(first)
                    .or_insert_with(|| vec![first])
                    .push(position);
            }
        }
    }

    fn ranked(self, books: &[Match]) -> Vec<Vec<u32>> {
        drop(self.first);
        self.repeats
            .into_values()
            .map(|mut group| {
                group.sort_unstable_by(|&a, &b| {
                    books[b]
                        .score
                        .total_cmp(&books[a].score)
                        .then_with(|| books[a].id.cmp(&books[b].id))
                });
                group.into_iter().map(|index| books[index].id).collect()
            })
            .collect()
    }
    fn ranked_with_groups(
        self,
        books: &[Match],
        rows: &mut [compact_browse::Row],
    ) -> Vec<Vec<u32>> {
        drop(self.first);
        self.repeats
            .into_values()
            .map(|mut group| {
                let first = group[0] as u32;
                for &index in &group {
                    rows[index].physical = first;
                }
                group.sort_unstable_by(|&a, &b| {
                    books[b]
                        .score
                        .total_cmp(&books[a].score)
                        .then_with(|| books[a].id.cmp(&books[b].id))
                });
                group.into_iter().map(|index| books[index].id).collect()
            })
            .collect()
    }
}

fn language_prefix(language: &str) -> Option<&str> {
    language
        .get(..2)
        .filter(|prefix| prefix.bytes().all(|byte| byte.is_ascii_lowercase()))
}

fn project(record: &[u8], fields: Option<&[String]>) -> Result<Box<RawValue>> {
    if let Some(fields) = fields {
        let mut row: inpx_reader::Record = serde_json::from_slice(record)?;
        row.retain(|key, _| fields.contains(key));
        Ok(serde_json::value::to_raw_value(&row)?)
    } else {
        Ok(serde_json::from_slice(record)?)
    }
}

impl BookStore {
    pub(crate) fn catalogue_rows(
        &self,
        generation: &str,
        ids: Vec<u32>,
    ) -> Result<Vec<inpx_reader::Record>> {
        let StoreResponse::Rows(rows) = self.query(StoreRequest {
            generation: generation.into(),
            query: StoreQuery::Rows { ids, fields: None },
        })?
        else {
            unreachable!("row lookup returns rows");
        };
        rows.into_iter()
            .map(|row| Ok(serde_json::from_str(row.get())?))
            .collect()
    }

    pub fn open(directory: &Path) -> Result<Self> {
        Self::open_with_cache(directory, READ_CACHE_BYTES)
    }

    pub fn open_low_memory(directory: &Path) -> Result<Self> {
        Self::open_with_cache(directory, REDUCED_CACHE_BYTES)
    }

    pub fn recommended_read_cache_bytes(
        low_memory: bool,
        budget_mb: Option<u64>,
        total_memory_bytes: Option<u64>,
    ) -> usize {
        if let Some(mb) = budget_mb.filter(|&mb| mb > 0) {
            let requested = usize::try_from(mb.saturating_mul(MIB as u64)).unwrap_or(usize::MAX);
            return requested.clamp(MIN_READ_CACHE_BYTES, MAX_READ_CACHE_BYTES);
        }
        if low_memory {
            return match total_memory_bytes {
                Some(bytes) if bytes < 2 * GIB => LOW_RAM_CACHE_BYTES,
                _ => REDUCED_CACHE_BYTES,
            };
        }
        match total_memory_bytes {
            Some(bytes) if bytes <= 1536 * 1024 * 1024 => LOW_RAM_CACHE_BYTES,
            Some(bytes) if bytes < 3 * GIB => REDUCED_CACHE_BYTES,
            Some(bytes) if bytes < 4 * GIB => MID_RAM_CACHE_BYTES,
            _ => READ_CACHE_BYTES,
        }
    }

    pub fn open_with_cache(directory: &Path, cache_bytes: usize) -> Result<Self> {
        let patch = directory.join(PATCH_FILE);
        let budget = ReadBudget::new(cache_bytes, patch.try_exists()?);
        Ok(Self {
            base: ReadDatabase::open(&directory.join(BASE_FILE), budget.base)?,
            patch: if budget.patch > 0 {
                Some(ReadDatabase::open(&patch, budget.patch)?)
            } else {
                None
            },
            directory: directory.into(),
            facets: Default::default(),
            active_books: OnceCell::new(),
            wide_order: Mutex::default(),
            lookup: OnceCell::new(),
            budget,
        })
    }

    pub(crate) fn visit(&self, visitor: impl FnMut(u32, &[u8]) -> Result<()>) -> Result<()> {
        self.visit_rows(None, None, visitor)
    }

    pub(crate) fn visit_search_rows(
        &self,
        generation: &str,
        candidates: Option<&[u32]>,
        visitor: impl FnMut(u32, &[u8]) -> Result<()>,
    ) -> Result<()> {
        self.visit_rows(Some(generation), candidates, visitor)
    }

    pub(crate) fn visit_rows(
        &self,
        generation: Option<&str>,
        candidates: Option<&[u32]>,
        mut visitor: impl FnMut(u32, &[u8]) -> Result<()>,
    ) -> Result<()> {
        self.visit_stored_rows(generation, candidates, |id, data| {
            visitor(id, decode(data)?.0)
        })
    }

    fn visit_stored_rows(
        &self,
        generation: Option<&str>,
        candidates: Option<&[u32]>,
        mut visitor: impl FnMut(u32, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let base = self.base.begin_read()?;
        let patch = self
            .patch
            .as_ref()
            .map(ReadDatabase::begin_read)
            .transpose()?;
        if let Some(generation) = generation {
            check_snapshot(&base, patch.as_ref(), generation)?;
        }
        let records = base.open_table(RECORDS)?;
        let updated = patch
            .as_ref()
            .map(|tx| tx.open_table(RECORDS))
            .transpose()?;
        if let Some(candidates) = candidates {
            for &id in candidates {
                let changed = updated
                    .as_ref()
                    .map(|table| table.get(id))
                    .transpose()?
                    .flatten();
                let row = match changed {
                    Some(row) => Some(row),
                    None => records.get(id)?,
                };
                if let Some(row) = row
                    && !row.value().is_empty()
                {
                    visitor(id, row.value())?;
                }
            }
            return Ok(());
        }
        wide_search::visit_rows(&records, updated.as_ref(), 0..=u32::MAX, &mut visitor)
    }

    pub fn count_files(&self, generation: &str) -> Result<FileTotals> {
        #[derive(Deserialize)]
        struct FileRow<'a> {
            #[serde(default, borrow)]
            folder: Cow<'a, str>,
            #[serde(default, borrow)]
            file: Cow<'a, str>,
            #[serde(default, borrow)]
            ext: Cow<'a, str>,
            del: Option<i64>,
        }
        let mut counts = FileCounter::new(&self.directory, true)?;
        self.visit_rows(Some(generation), None, |_, record| {
            let row: FileRow = serde_json::from_slice(record)?;
            counts.add(&row.folder, &row.file, &row.ext, row.del.unwrap_or(0) != 0)
        })?;
        counts.finish()
    }

    pub(crate) fn facet<T>(
        &self,
        table: Facet,
        read: impl FnOnce(Option<&Postings>) -> Result<T>,
    ) -> Result<T> {
        let index = self.facets[table as usize]
            .get_or_try_init(|| Postings::open(&self.directory, table))
            .ok();
        read(index)
    }

    fn facet_selection(&self, groups: Vec<FacetRows>) -> Result<SelectedBooks> {
        if !(1..=5).contains(&groups.len()) {
            return Err("invalid catalogue facet selection".into());
        }
        let mut groups = groups.into_iter();
        let select = |group: FacetRows, previous: Option<&SelectedBooks>| {
            self.facet(group.table, |index| {
                let rows = index
                    .ok_or("facet index unavailable")?
                    .book_lists(&group.rows)?;
                Ok(SelectedBooks::from_postings(rows, previous))
            })
        };
        let first = select(groups.next().ok_or("missing facet group")?, None)?;
        groups.try_fold(first, |selection, group| select(group, Some(&selection)))
    }

    pub(crate) fn select_facet(
        &self,
        facet: Facet,
        previous: Option<&SelectedBooks>,
        matches: impl Fn(&Label) -> bool,
    ) -> Result<SelectedBooks> {
        self.try_select_facet(facet, previous, matches)?
            .ok_or_else(|| "facet index unavailable".into())
    }

    pub(crate) fn try_select_facet(
        &self,
        facet: Facet,
        previous: Option<&SelectedBooks>,
        matches: impl Fn(&Label) -> bool,
    ) -> Result<Option<SelectedBooks>> {
        self.facet(facet, |index| {
            Ok(index.map(|index| SelectedBooks::from_postings(index.matching(matches), previous)))
        })
    }

    pub(crate) fn opds_books(&self, genres: &[&str]) -> Result<Cow<'_, SelectedBooks>> {
        let active = self.active_books.get_or_try_init(|| {
            self.facet(Facet::Del, |index| {
                let index = index.ok_or("missing catalogue deletion index")?;
                Ok(SelectedBooks::from_postings(
                    index.matching(|label| label == &Label::Number(0)),
                    None,
                ))
            })
        })?;
        if genres.is_empty() {
            return Ok(Cow::Borrowed(active));
        }
        self.facet(Facet::Genre, |index| {
            let index = index.ok_or("missing catalogue genre index")?;
            Ok(Cow::Owned(SelectedBooks::from_postings(
                index.matching(
                    |label| matches!(label, Label::Text(genre) if genres.contains(&genre.as_str())),
                ),
                Some(active),
            )))
        })
    }

    pub(crate) fn apply_genre_restriction<'a>(
        &self,
        base: Cow<'a, SelectedBooks>,
        restriction: &crate::genre_filter::GenreFilter,
    ) -> Result<Cow<'a, SelectedBooks>> {
        if !restriction.is_active() {
            return Ok(base);
        }
        match restriction.mode {
            crate::genre_filter::GenreFilterMode::None => Ok(base),
            crate::genre_filter::GenreFilterMode::Allow => {
                let selected = self.select_facet(Facet::Genre, Some(base.as_ref()), |label| {
                    matches!(label, Label::Text(genre) if restriction.contains_genre(genre))
                })?;
                Ok(Cow::Owned(selected))
            }
            crate::genre_filter::GenreFilterMode::Exclude => {
                let excluded = self.select_facet(Facet::Genre, Some(base.as_ref()), |label| {
                    matches!(label, Label::Text(genre) if restriction.contains_genre(genre))
                })?;
                Ok(Cow::Owned(base.without(&excluded)))
            }
        }
    }

    pub(crate) fn opds_genres(&self) -> Result<Vec<String>> {
        self.facet_text(Facet::Genre)
    }

    pub(crate) fn facet_text(&self, facet: Facet) -> Result<Vec<String>> {
        self.facet(facet, |index| {
            let mut labels: Vec<_> = index
                .ok_or("missing catalogue facet index")?
                .labels()
                .into_iter()
                .flatten()
                .filter_map(|(_, label)| match label {
                    Label::Text(genre) if !genre.is_empty() && genre != "?" => Some(genre),
                    _ => None,
                })
                .collect();
            labels.sort();
            labels.dedup();
            Ok(labels)
        })
    }

    pub(crate) fn browser_search_order(
        &self,
        generation: &str,
        candidates: Option<&[u32]>,
        selection: Option<&SelectedBooks>,
        matches: impl Fn(&[u8], Option<i64>, &str) -> Result<bool>,
        merge: bool,
        counts: Option<&mut HashMap<String, usize>>,
    ) -> Result<Vec<u32>> {
        let mut ranked = HashMap::new();
        let mut sources = IndexMap::<String, usize>::new();
        let mut first_sources = Vec::<u32>::new();
        let mut other_sources = HashSet::new();
        self.visit_browser_matches(
            generation,
            candidates,
            selection,
            matches,
            merge,
            |source, _, key, book| {
                let group = book.retain_best(key, &mut ranked);
                if counts.is_some() {
                    // The first position survives a change of winner. Even a
                    // physical key can span libraries (it folds source case).
                    // Only cross-library duplicates need hash-set entries.
                    let index = sources
                        .get_index_of(source)
                        .unwrap_or_else(|| sources.insert_full(source.to_owned(), 0).0);
                    let ordinal = index as u32;
                    if group == first_sources.len()
                        || first_sources[group] != ordinal && other_sources.insert((group, ordinal))
                    {
                        sources[index] += 1;
                    }
                    first_sources.push(ordinal);
                }
            },
        )?;
        if let Some(counts) = counts {
            counts.extend(sources);
        }
        Ok(sorted_ids(ranked))
    }

    pub(crate) fn active_browse_and_facet(
        &self,
        generation: &str,
    ) -> Result<(
        crate::catalogue_browse_cache::ActiveBrowseOrders,
        crate::catalogue_browse_cache::FacetOrder,
        crate::catalogue_browse_cache::KeywordPostings,
        IsbnInputs,
    )> {
        use crate::catalogue_browse_cache::{FacetOrder, KeywordPostings};
        let mut books = Vec::<Match>::new();
        let mut rows = Vec::<compact_browse::Row>::new();
        let mut languages = HashMap::<String, compact_browse::Sources>::new();
        let mut physical = CopyGroups::default();
        let mut keywords = KeywordPostings::default();
        let mut isbn = IsbnInputBuilder::default();
        self.visit_stored_rows(Some(generation), None, |id, bytes| {
            let (record, projection) = decode(bytes)?;
            let row: SearchRow = serde_json::from_slice(record)?;
            isbn.add(
                id,
                row.del.unwrap_or_default() != 0,
                &row.ext,
                &row.folder,
                &row.file,
                &row.source,
                &row.source_lib_dir,
                row.isbn,
            );
            if let Some(raw) = row
                .keywords
                .filter(|value| value.get().len() > 2 && value.get().starts_with('"'))
            {
                keywords.add(id, &serde_json::from_str::<String>(raw.get())?);
            }
            if row.del == Some(0) {
                let rank: SearchRank = serde_json::from_slice(projection)?;
                let position = books.len();
                let pos_u32 = u32::try_from(position)?;
                rows.push(compact_browse::Row {
                    score: rank.score,
                    id,
                    physical: pos_u32,
                    rank: 0,
                });
                physical.add(rank.physical.into_boxed_str(), position);
                compact_browse::push_language(
                    &mut languages,
                    row.lang.as_deref().unwrap_or_default(),
                    &row.source,
                    pos_u32,
                );
                let key = row.merged_key(record)?.into_boxed_str();
                let mut book = row.rank(id, position, rank.score);
                book.copy = Some(key);
                books.push(book);
            }
            Ok(())
        })?;
        let physical_copies = physical.ranked_with_groups(&books, &mut rows);
        let mut merged = CopyGroups::default();
        for (position, book) in books.iter_mut().enumerate() {
            merged.add(book.copy.take().expect("prepared edition key"), position);
        }
        let merged_copies = Some(merged.ranked(&books));
        books.sort_unstable_by(Match::catalogue_order);
        let mut ties = Vec::new();
        let mut ids = Vec::with_capacity(books.len());
        let mut start = 0;
        for group in books.chunk_by(|a, b| a.catalogue_fields_order(b).is_eq()) {
            let end = start + group.len();
            for book in group {
                rows[book.order].rank = start as u32;
                ids.push(book.id);
            }
            if group.len() > 1 {
                ties.push([start, end]);
            }
            start = end;
        }
        drop(books);
        let orders = compact_browse::orders(languages, &rows);
        Ok((
            orders,
            FacetOrder {
                rows: ids,
                physical_copies,
                ties,
                merged_copies,
            },
            keywords,
            isbn.finish(),
        ))
    }

    fn visit_browser_matches(
        &self,
        generation: &str,
        candidates: Option<&[u32]>,
        selection: Option<&SelectedBooks>,
        matches: impl Fn(&[u8], Option<i64>, &str) -> Result<bool>,
        merge: bool,
        mut visit: impl FnMut(&str, &str, String, Match),
    ) -> Result<()> {
        let mut order = 0;
        self.visit_stored_rows(Some(generation), candidates, |id, bytes| {
            if selection.is_some_and(|selection| !selection.contains(id)) {
                return Ok(());
            }
            let (record, projection) = decode(bytes)?;
            let mut row: SearchRow = serde_json::from_slice(record)?;
            if !matches(record, row.del, &row.source)? {
                return Ok(());
            }
            let rank: SearchRank = serde_json::from_slice(projection)?;
            let key = if merge {
                row.merged_key(record)?
            } else {
                rank.physical
            };
            let source = std::mem::take(&mut row.source);
            let lang = row.lang.take();
            visit(
                source.as_ref(),
                lang.as_deref().unwrap_or_default(),
                key,
                row.rank(id, order, rank.score),
            );
            order += 1;
            Ok(())
        })
    }

    pub(crate) fn order_shelf_volumes(&self, generation: &str, ids: Vec<u32>) -> Result<Vec<u32>> {
        let mut candidates = self.rank_shelf_ids(generation, ids, false)?;
        candidates.sort_unstable_by(|left, right| {
            left.serno
                .total_cmp(&right.serno)
                .then_with(|| left.title.cmp(&right.title))
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(candidates.into_iter().map(|book| book.id).collect())
    }

    fn rank_shelf_ids(&self, generation: &str, ids: Vec<u32>, merge: bool) -> Result<Vec<Match>> {
        let StoreResponse::Matches(candidates) = self.query(StoreRequest {
            generation: generation.into(),
            query: StoreQuery::Search {
                ids,
                terms: [vec![], vec![], vec![]],
                deleted: None,
                source: None,
                filters: Vec::new(),
                copies: if merge {
                    Copies::Merge
                } else {
                    Copies::Physical
                },
            },
        })?
        else {
            unreachable!("book ranking returns candidates");
        };
        Ok(candidates)
    }

    pub(crate) fn lookup_index(&self) -> Result<&Arc<LookupIndex>> {
        self.lookup.get_or_try_init(|| {
            LookupIndex::open_with_cache(&self.directory.join("lookup.redb"), self.budget.lookup)
                .map(Arc::new)
        })
    }

    fn with_lookup<T>(&self, read: impl FnOnce(&LookupIndex) -> Result<T>) -> Result<T> {
        read(self.lookup_index()?)
    }

    fn entity_rows(
        &self,
        query: EntityRowsRequest,
        mut read: impl FnMut(u32) -> Result<Option<EntityBook>>,
    ) -> Result<Vec<EntityBook>> {
        if !matches!(query.table, LookupTable::Author | LookupTable::Series) {
            return Err("invalid catalogue entity table".into());
        }
        let ids = self.with_lookup(|lookup| {
            lookup.entity_book_ids(&query.lookup_generation, query.table, query.name_ids, false)
        })?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let selected = (!query.groups.is_empty())
            .then(|| self.facet_selection(query.groups))
            .transpose()?;
        let mut rows = Vec::new();
        for id in ids {
            if selected.as_ref().is_none_or(|scope| scope.contains(id))
                && let Some(row) = read(id)?
                && row.del.unwrap_or_default() == 0
            {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    fn series_volumes(
        &self,
        query: SeriesVolumesRequest,
        mut read: impl FnMut(u32) -> Result<Option<SeriesVolume>>,
    ) -> Result<SeriesVolumes> {
        let ids = self.with_lookup(|lookup| {
            lookup.entity_book_ids(
                &query.lookup_generation,
                LookupTable::Series,
                query.name_ids,
                true,
            )
        })?;
        let mut books = Vec::<SeriesVolume>::with_capacity(ids.len());
        for id in ids {
            if let Some(book) = read(id)? {
                books.push(book);
            }
        }
        Ok(series_through(books, &query.target, |uid| {
            query.numbers.get(uid).copied()
        }))
    }

    pub fn query(&self, request: StoreRequest) -> Result<StoreResponse> {
        let base = self.base.begin_read()?;
        let patch = self
            .patch
            .as_ref()
            .map(ReadDatabase::begin_read)
            .transpose()?;
        check_snapshot(&base, patch.as_ref(), &request.generation)?;
        let records = base.open_table(RECORDS)?;
        let updated = patch
            .as_ref()
            .map(|tx| tx.open_table(RECORDS))
            .transpose()?;
        let read = |id| {
            if let Some(updated) = &updated
                && let Some(value) = updated.get(id)?
            {
                return Ok(Some(value));
            }
            Ok::<_, Box<dyn std::error::Error>>(records.get(id)?)
        };
        Ok(match request.query {
            StoreQuery::Probe { capabilities } => {
                if capabilities {
                    StoreResponse::Capabilities {
                        advanced_search: true,
                        catalog_scan: true,
                        facets: true,
                        facet_selection: true,
                        catalogue_entities: true,
                        wide_search: true,
                    }
                } else {
                    StoreResponse::Probe(true)
                }
            }
            StoreQuery::FacetLabels { table } => StoreResponse::FacetLabels(
                self.facet(table, |index| Ok(index.map(Postings::labels)))?,
            ),
            StoreQuery::FacetBooks {
                table,
                rows,
                candidates,
            } => StoreResponse::Ids(self.facet(table, |index| {
                index
                    .ok_or("facet index unavailable")?
                    .intersection(rows, candidates)
            })?),
            StoreQuery::FacetSelection { groups } => {
                StoreResponse::FacetSelection(self.facet_selection(groups)?.encode())
            }
            StoreQuery::EntityRows(query) => {
                StoreResponse::EntityRows(self.entity_rows(query, |id| compact_row(read(id)?))?)
            }
            StoreQuery::EntityPage(query) => StoreResponse::EntityPage(query.prepare(|id| {
                let Some(row) = read(id)? else {
                    return Ok(None);
                };
                let data = row.value();
                if data.is_empty() {
                    return Ok(None);
                }
                Ok(Some(project(decode(data)?.0, None)?))
            })?),
            StoreQuery::SeriesVolumes(query) => StoreResponse::SeriesVolumes(
                self.series_volumes(query, |id| compact_row(read(id)?))?,
            ),
            StoreQuery::BookOrder => StoreResponse::Ids(wide_search::source_order(
                &self.directory,
                &request.generation,
            )?),
            StoreQuery::WideSearch(query) => {
                let order = {
                    let mut current = self.wide_order.lock().expect("wide search order");
                    let key = query.order_key();
                    match current.as_ref() {
                        Some((cached, order)) if cached == key => order.clone(),
                        _ => {
                            let order = Arc::new(WideOrder::open(
                                &self.directory,
                                key,
                                &request.generation,
                            )?);
                            *current = Some((key.into(), order.clone()));
                            order
                        }
                    }
                };
                StoreResponse::Ranked(wide_search::search(
                    &records,
                    updated.as_ref(),
                    &order,
                    query,
                )?)
            }
            StoreQuery::Rows { ids, fields } => {
                let mut rows = Vec::new();
                for id in ids {
                    if let Some(row) = read(id)?
                        && !row.value().is_empty()
                    {
                        let record = decode(row.value())?.0;
                        rows.push(project(record, fields.as_deref())?);
                    }
                }
                StoreResponse::Rows(rows)
            }
            StoreQuery::BookGroups {
                table,
                ids,
                lookup_generation,
            } => {
                let postings =
                    self.with_lookup(|lookup| lookup.postings(lookup_generation, table, ids))?;
                let mut groups = Vec::with_capacity(postings.len());
                for row in postings {
                    let mut books = Vec::with_capacity(row.book_ids.len());
                    for id in row.book_ids {
                        if let Some(book) = read(id)?
                            && !book.value().is_empty()
                        {
                            books.push(project(decode(book.value())?.0, None)?);
                        }
                    }
                    groups.push(BookGroup {
                        id: row.id,
                        name: row.name,
                        books,
                    });
                }
                StoreResponse::Groups(groups)
            }
            StoreQuery::Scan {
                after,
                limit,
                fields,
            } => {
                if !(1..=4096).contains(&limit) {
                    return Err("invalid catalogue scan batch size".into());
                }
                let range = (after.map_or(Unbounded, Excluded), Unbounded);
                let mut candidates = BTreeSet::new();
                for entry in records.range::<u32>(range)?.take(limit) {
                    candidates.insert(entry?.0.value());
                }
                if let Some(updated) = &updated {
                    for entry in updated.range::<u32>(range)?.take(limit) {
                        candidates.insert(entry?.0.value());
                    }
                }
                let mut rows = Vec::with_capacity(limit);
                let mut last = None;
                let mut count = 0;
                for id in candidates.into_iter().take(limit) {
                    count += 1;
                    last = Some(id);
                    if let Some(row) = read(id)?
                        && !row.value().is_empty()
                    {
                        rows.push(project(decode(row.value())?.0, fields.as_deref())?);
                    }
                }
                StoreResponse::Page {
                    after: if count == limit { last } else { None },
                    rows,
                }
            }
            StoreQuery::Uids { uids } => {
                let by_uid = base.open_table(UIDS)?;
                let newer = patch.as_ref().map(|tx| tx.open_table(UIDS)).transpose()?;
                let mut rows = Vec::new();
                for uid in uids {
                    let active = match &newer {
                        Some(index) => index.get(uid.as_str())?,
                        None => None,
                    };
                    let id = active.or(by_uid.get(uid.as_str())?);
                    if let Some(id) = id
                        && let Some(row) = read(id.value())?
                        && !row.value().is_empty()
                    {
                        let (record, _) = decode(row.value())?;
                        if serde_json::from_slice::<BookKey>(record)?.uid == uid {
                            rows.push(serde_json::from_slice(record)?);
                        }
                    }
                }
                StoreResponse::Rows(rows)
            }
            StoreQuery::Search {
                ids,
                terms,
                deleted,
                source,
                filters,
                copies,
            } => {
                let mut matches = HashMap::<String, Match>::new();
                for (order, id) in ids.into_iter().enumerate() {
                    let Some(row) = read(id)? else { continue };
                    if row.value().is_empty() {
                        continue;
                    }
                    let (record, search) = decode(row.value())?;
                    let full = if filters.is_empty() && copies == Copies::Physical {
                        None
                    } else {
                        let fields: inpx_reader::Record = serde_json::from_slice(record)?;
                        if !filters.iter().all(|filter| filter.matches(&fields)) {
                            continue;
                        }
                        Some(fields)
                    };
                    let fields: SearchFields = serde_json::from_slice(search)?;
                    if !terms.iter().zip(&fields.words).all(|(wanted, words)| {
                        wanted.iter().all(|term| {
                            words.as_chunks::<2>().0.iter().any(|word| {
                                word[0].starts_with(&term[0]) || word[1].starts_with(&term[1])
                            })
                        })
                    }) {
                        continue;
                    }
                    let book: SearchRow = serde_json::from_slice(record)?;
                    if deleted.is_some() && deleted != book.del
                        || source.as_ref().is_some_and(|s| *s != book.source)
                    {
                        continue;
                    }
                    let candidate = Match {
                        id,
                        order,
                        score: fields.score,
                        author: book.author.into_boxed_str(),
                        title: book.title.into_boxed_str(),
                        series: book.series.into_boxed_str(),
                        serno: book.serno,
                        copy: full
                            .as_ref()
                            .filter(|_| copies == Copies::Ranked)
                            .map(|row| merged_key(row).into_boxed_str()),
                    };
                    let key = if copies == Copies::Merge {
                        merged_key(full.as_ref().expect("complete row when merging copies"))
                    } else {
                        fields.physical
                    };
                    candidate.retain_best(key, &mut matches);
                }
                StoreResponse::Matches(matches.into_values().collect())
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{BookStore, GIB, MIB, ReadBudget};

    #[test]
    fn shares_read_budget_with_and_without_updates() {
        for mb in [4, 8, 16, 32, 96, 1024] {
            for patched in [true, false] {
                let b = ReadBudget::new(mb * MIB, patched);
                assert_eq!(b.base + b.patch + b.lookup + b.search + b.opds, mb * MIB);
                assert_eq!(b.patch > 0, patched);
                assert!(b.base > 0 && b.lookup > 0);
            }
        }
    }

    #[test]
    fn read_cache_scales_with_memory_low_memory_and_budget() {
        // >= 4 GiB or unknown host RAM preserves 96 MiB default.
        assert_eq!(
            BookStore::recommended_read_cache_bytes(false, None, None),
            96 * MIB
        );
        assert_eq!(
            BookStore::recommended_read_cache_bytes(false, None, Some(4 * GIB)),
            96 * MIB
        );
        assert_eq!(
            BookStore::recommended_read_cache_bytes(false, None, Some(16 * GIB)),
            96 * MIB
        );
        // 3 GiB scales to 64 MiB; 2 GiB scales to 32 MiB; <= 1.5 GiB scales to 16 MiB.
        assert_eq!(
            BookStore::recommended_read_cache_bytes(false, None, Some(3 * GIB)),
            64 * MIB
        );
        assert_eq!(
            BookStore::recommended_read_cache_bytes(false, None, Some(2 * GIB)),
            32 * MIB
        );
        assert_eq!(
            BookStore::recommended_read_cache_bytes(false, None, Some(GIB)),
            16 * MIB
        );
        // lowMemoryMode scales cleanly to 16-32 MiB.
        assert_eq!(
            BookStore::recommended_read_cache_bytes(true, None, Some(8 * GIB)),
            32 * MIB
        );
        assert_eq!(
            BookStore::recommended_read_cache_bytes(true, None, Some(GIB)),
            16 * MIB
        );
        // Explicit dbCacheBudgetMb overrides automatic sizing and is clamped safely.
        assert_eq!(
            BookStore::recommended_read_cache_bytes(false, Some(24), Some(16 * GIB)),
            24 * MIB
        );
        assert_eq!(
            BookStore::recommended_read_cache_bytes(false, Some(1), Some(16 * GIB)),
            4 * MIB
        );
        assert_eq!(
            BookStore::recommended_read_cache_bytes(false, Some(4096), Some(16 * GIB)),
            1024 * MIB
        );
        assert_eq!(
            BookStore::recommended_read_cache_bytes(false, Some(0), Some(2 * GIB)),
            32 * MIB
        );
    }
}
