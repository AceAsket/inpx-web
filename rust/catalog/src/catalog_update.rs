use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::Instant;

use base64::{Engine, engine::general_purpose::STANDARD};
use inpx_reader::{Archive, Event, Info, Record};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};
use serde_json::{json, value::RawValue};
use sha2::{Digest, Sha256};

use crate::Result;
use crate::catalog_postings::{CountsSummary, Postings};
use crate::catalog_text::{SearchProjection, field, lower, number, supported_text};
use crate::crypto_support::{hex, parse_hex};
use crate::folder_index::{CacheStaging, FolderCache};
use crate::folder_inventory::Entry;
use crate::inpx_filter::Filter;
use crate::jemba::write_updated_books;
use crate::jemba_identity::{BookRows, FallbackKeys, Identity, fallback_keys, physical_identity};
use crate::store::{BookStore, BookStoreWriter, write_store};
use crate::wide_search::{source_order, write_book_order};

const TEXT_FIELDS: &[&str] = &[
    "author", "series", "title", "file", "genre", "ext", "date", "lang",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRequest {
    previous_book: Option<PathBuf>,
    previous_catalogue: Option<PathBuf>,
    previous_catalogue_generation: Option<String>,
    #[serde(default)]
    native_catalogue: bool,
    #[serde(default)]
    low_memory: bool,
    previous_generation: Option<String>,
    generation: String,
    sources: Vec<Source>,
    include_authors: Option<HashSet<String>>,
    #[serde(default)]
    exclude_authors: HashSet<String>,
    #[serde(skip)]
    record_filter: Option<Filter>,
    #[serde(skip)]
    binary_labels: bool,
}

impl UpdateRequest {
    pub(crate) fn initial(
        generation: String,
        low_memory: bool,
        sources: Vec<Source>,
        include_authors: Option<HashSet<String>>,
        exclude_authors: HashSet<String>,
        record_filter: Option<Filter>,
    ) -> Self {
        Self {
            previous_book: None,
            previous_catalogue: None,
            previous_catalogue_generation: None,
            native_catalogue: true,
            low_memory,
            previous_generation: None,
            generation,
            sources,
            include_authors,
            exclude_authors,
            record_filter,
            binary_labels: true,
        }
    }

    pub(crate) fn set_previous(&mut self, directory: &Path, generation: &str, patch: bool) {
        self.previous_catalogue = Some(directory.into());
        self.previous_catalogue_generation = Some(generation.into());
        self.previous_generation = patch.then(|| generation.into());
    }

    pub(crate) fn set_previous_jemba(&mut self, book_table: &Path) {
        self.previous_book = Some(book_table.into());
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Source {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) inpx: Option<PathBuf>,
    pub(crate) lib_dir: String,
    pub(crate) folder: Option<FolderInput>,
}

#[derive(Deserialize)]
pub(crate) struct FolderInput {
    #[serde(skip)]
    pub(crate) root: Option<PathBuf>,
    pub(crate) inventory: PathBuf,
    pub(crate) cache: PathBuf,
}

struct PreparedFolder {
    entries: Vec<Entry>,
    cache: FolderCache,
}

impl PreparedFolder {
    fn open(source: &Source, folder: &FolderInput) -> Result<Self> {
        let entries: Vec<Entry> = serde_json::from_slice(&fs::read(&folder.inventory)?)?;
        let mut cache = FolderCache::open(
            source.lib_dir.clone(),
            source.id.clone(),
            folder.cache.clone(),
        )?;
        for entry in &entries {
            if !cache.prepare(entry, folder.root.as_deref())? {
                return Err(format!(
                    "folder book requires a compatibility decoder: {}",
                    entry.relative
                )
                .into());
            }
        }
        Ok(Self { entries, cache })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdatedSource<'a> {
    pub(crate) id: &'a str,
    pub(crate) name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) inpx: Option<&'a Path>,
    pub(crate) lib_dir: &'a str,
    pub(crate) info: Info,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSummary<'a> {
    pub(crate) parser_infos: Vec<UpdatedSource<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lookup_postings: Option<&'static str>,
    pub(crate) counts: CountsSummary,
    pub(crate) recs_loaded: u64,
    pub(crate) records_changed: usize,
    pub(crate) records_removed: usize,
}

struct OldBook {
    id: u32,
    uid: Rc<str>,
    identity: Rc<str>,
    hash: Option<[u8; 32]>,
    retained: bool,
    changed: bool,
}

enum ByIdentity {
    Unique(usize),
    #[expect(
        clippy::box_collection,
        reason = "Keep each common Unique entry at two machine words"
    )]
    Ambiguous(Box<HashMap<String, Option<usize>>>),
}

struct Previous {
    books: Vec<OldBook>,
    legacy_uids: Vec<Option<Box<str>>>,
    by_uid: HashMap<Rc<str>, usize>,
    physical: HashMap<Rc<str>, ByIdentity>,
    fallback_libid: HashMap<[u8; 16], Option<usize>>,
    fallback_file: HashMap<[u8; 16], Option<usize>>,
    fallback_folder: HashMap<[u8; 16], Option<usize>>,
    reserved_exact: Vec<bool>,
    max_id: u32,
}

fn insert_unique_fallback(
    map: &mut HashMap<[u8; 16], Option<usize>>,
    key: Option<[u8; 16]>,
    index: usize,
) {
    if let Some(key) = key {
        map.entry(key)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(index));
    }
}

fn record_incoming_fallback(
    previous_map: &mut HashMap<[u8; 16], Option<usize>>,
    seen_map: &mut HashMap<[u8; 16], String>,
    key: Option<[u8; 16]>,
    marker: &str,
    deferred: bool,
) {
    let Some(key) = key else {
        return;
    };
    if !deferred && previous_map.get(&key).copied().flatten().is_none() {
        return;
    }
    match seen_map.get(&key) {
        None => {
            seen_map.insert(key, marker.to_owned());
        }
        Some(existing) if existing == marker => (),
        Some(_) => {
            previous_map.insert(key, None);
        }
    }
}

impl Previous {
    fn new(count: usize) -> Self {
        Self {
            books: Vec::with_capacity(count),
            legacy_uids: Vec::new(),
            by_uid: HashMap::with_capacity(count),
            physical: HashMap::new(),
            fallback_libid: HashMap::new(),
            fallback_file: HashMap::new(),
            fallback_folder: HashMap::new(),
            reserved_exact: Vec::new(),
            max_id: 0,
        }
    }

    fn add(&mut self, id: u32, row: &Identity, deferred_store: Option<&BookStore>) -> Result<()> {
        let previous = self;
        if id != row.id || row.uid.is_empty() || row.uid.encode_utf16().count() > 100 {
            return Err("unsupported book ID or UID in previous catalog".into());
        }
        let uid: Rc<str> = row.uid.as_str().into();
        let physical = row
            .physical_identity()
            .ok_or("unsupported physical book identity")?;
        let identity: Rc<str> = if physical == row.uid {
            uid.clone()
        } else {
            physical.into()
        };
        let index = previous.books.len();
        let legacy_uid = row
            .legacy_uid
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .filter(|uid| !uid.is_empty());
        // Native UIDs normally equal the physical key. Index these only once,
        // promoting the first row if a second copy later makes it ambiguous.
        if !identity.is_empty() {
            use std::collections::hash_map::Entry;
            if let Some(&first) = previous.by_uid.get(&identity)
                && previous.books[first].identity == identity
            {
                previous
                    .physical
                    .entry(identity.clone())
                    .or_insert(ByIdentity::Unique(first));
            }
            let remember = |map: &mut HashMap<String, Option<usize>>, uid: Option<&str>, index| {
                if let Some(uid) = uid {
                    map.entry(uid.into())
                        .and_modify(|value| *value = None)
                        .or_insert(Some(index));
                }
            };
            match previous.physical.entry(identity.clone()) {
                Entry::Vacant(entry) => {
                    if uid != identity {
                        entry.insert(ByIdentity::Unique(index));
                    }
                }
                Entry::Occupied(mut entry) => match entry.get_mut() {
                    ByIdentity::Unique(owner) => {
                        let mut map = HashMap::new();
                        if let Some(store) = deferred_store {
                            // Only a collision needs the first row's legacy UID.
                            // Read that row from the same immutable snapshot.
                            let first = previous.books[*owner].id;
                            store.visit_rows(None, Some(&[first]), |_, raw| {
                                let old: Identity = serde_json::from_slice(raw)?;
                                let legacy = old
                                    .legacy_uid
                                    .as_ref()
                                    .and_then(serde_json::Value::as_str)
                                    .filter(|uid| !uid.is_empty());
                                remember(&mut map, legacy, *owner);
                                Ok(())
                            })?;
                        } else {
                            remember(&mut map, previous.legacy_uids[*owner].as_deref(), *owner);
                        }
                        remember(&mut map, legacy_uid, index);
                        entry.insert(ByIdentity::Ambiguous(Box::new(map)));
                    }
                    ByIdentity::Ambiguous(map) => remember(map, legacy_uid, index),
                },
            }
        }
        if previous.by_uid.insert(uid.clone(), index).is_some() {
            return Err("duplicate book UID in previous catalog".into());
        }
        if deferred_store.is_none() {
            previous.legacy_uids.push(legacy_uid.map(Into::into));
            let fallbacks = row.fallback_keys();
            insert_unique_fallback(&mut previous.fallback_libid, fallbacks.libid, index);
            insert_unique_fallback(&mut previous.fallback_file, fallbacks.file_size, index);
            insert_unique_fallback(&mut previous.fallback_folder, fallbacks.folder_rel, index);
        }
        let hash = row
            .hash
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .and_then(parse_hex);
        previous.max_id = previous.max_id.max(id);
        previous.books.push(OldBook {
            id,
            uid,
            identity,
            hash,
            retained: false,
            changed: false,
        });
        Ok(())
    }

    fn match_exact(&self, parsed: &str, identity: &str) -> (Option<usize>, bool, Option<usize>) {
        let by_uid = self.by_uid.get(parsed).copied();
        let uid_matches =
            by_uid.is_some_and(|index| self.books[index].identity.as_ref() == identity);
        let prior = if identity.is_empty() || uid_matches {
            by_uid
        } else {
            match self.physical.get(identity) {
                Some(ByIdentity::Unique(index)) => Some(*index),
                Some(ByIdentity::Ambiguous(map)) => map.get(parsed).copied().flatten(),
                None => self
                    .by_uid
                    .get(identity)
                    .copied()
                    .filter(|&i| self.books[i].identity.as_ref() == identity),
            }
        };
        (by_uid, uid_matches, prior)
    }

    fn reserve_incoming(
        &mut self,
        request: &UpdateRequest,
        folders: &[Option<PreparedFolder>],
        deferred_store: Option<&BookStore>,
    ) -> Result<()> {
        if self.books.is_empty() {
            return Ok(());
        }
        // All ambiguities have been resolved into the physical identity map.
        self.legacy_uids = Vec::new();
        self.reserved_exact = vec![false; self.books.len()];
        let mut seen_libid = HashMap::new();
        let mut seen_file = HashMap::new();
        let mut seen_folder = HashMap::new();
        let deferred = deferred_store.is_some();
        let mut inspect_row = |mut row: Record, source: &Source, is_folder: bool| -> Result<()> {
            let parsed = field(&row, "_uid").to_owned();
            if parsed.is_empty() {
                return Ok(());
            }
            let identity = if is_folder {
                String::new()
            } else {
                physical_identity(
                    &source.id,
                    field(&row, "folder"),
                    field(&row, "file"),
                    field(&row, "ext"),
                    number(&row, "insno"),
                    field(&row, "libid"),
                    field(&row, "sourcelib"),
                )?
            };
            row.insert("sourceId".into(), source.id.as_str().into());
            row.insert("sourceName".into(), source.name.as_str().into());
            row.insert("sourceLibDir".into(), source.lib_dir.as_str().into());
            if !row_passes_filters(request, &row)? {
                return Ok(());
            }
            let (_, _, exact) = self.match_exact(&parsed, &identity);
            if let Some(index) = exact {
                self.reserved_exact[index] = true;
                return Ok(());
            }
            let fallbacks = fallback_keys(
                &source.id,
                field(&row, "folder"),
                field(&row, "file"),
                field(&row, "ext"),
                number(&row, "size"),
                field(&row, "libid"),
                field(&row, "sourcelib"),
            )?;
            let marker = if identity.is_empty() {
                parsed.as_str()
            } else {
                identity.as_str()
            };
            if is_folder {
                record_incoming_fallback(
                    &mut self.fallback_folder,
                    &mut seen_folder,
                    fallbacks.folder_rel,
                    marker,
                    deferred,
                );
                record_incoming_fallback(
                    &mut self.fallback_file,
                    &mut seen_file,
                    fallbacks.file_size,
                    marker,
                    deferred,
                );
            } else {
                record_incoming_fallback(
                    &mut self.fallback_libid,
                    &mut seen_libid,
                    fallbacks.libid,
                    marker,
                    deferred,
                );
                record_incoming_fallback(
                    &mut self.fallback_file,
                    &mut seen_file,
                    fallbacks.file_size,
                    marker,
                    deferred,
                );
            }
            Ok(())
        };

        for (source, folder) in request.sources.iter().zip(folders.iter()) {
            if let Some(folder) = folder {
                for entry in &folder.entries {
                    let row = serde_json::from_str(folder.cache.record(&entry.relative)?.get())?;
                    inspect_row(row, source, true)?;
                }
            } else {
                let path = source.inpx.as_ref().ok_or("missing INPX source path")?;
                let mut archive = Archive::open(BufReader::new(File::open(path)?))?;
                archive
                    .scan(|event| {
                        if let Event::Record(row) = event {
                            inspect_row(row, source, false)
                                .map_err(|e| io::Error::other(e.to_string()))?;
                        }
                        Ok(())
                    })
                    .map_err(|error| error.to_string())?;
            }
        }
        // An unchanged native library needs no fallback tables at all. For a
        // repack, check only the unmatched keys against *all* old rows so that
        // an already reserved copy still makes a fallback ambiguous.
        if let Some(store) = deferred_store
            && !(seen_libid.is_empty() && seen_file.is_empty() && seen_folder.is_empty())
        {
            let mut index = 0;
            store.visit(|id, raw| {
                if self.books.get(index).is_none_or(|old| old.id != id) {
                    return Err("previous catalogue order changed".into());
                }
                let keys = serde_json::from_slice::<Identity>(raw)?.fallback_keys();
                for (key, seen, map) in [
                    (keys.libid, &seen_libid, &mut self.fallback_libid),
                    (keys.file_size, &seen_file, &mut self.fallback_file),
                    (keys.folder_rel, &seen_folder, &mut self.fallback_folder),
                ] {
                    insert_unique_fallback(map, key.filter(|k| seen.contains_key(k)), index);
                }
                index += 1;
                Ok(())
            })?;
            if index != self.books.len() {
                return Err("previous catalogue count changed".into());
            }
        }
        for map in [
            &mut self.fallback_libid,
            &mut self.fallback_file,
            &mut self.fallback_folder,
        ] {
            map.retain(|_, slot| slot.is_some_and(|index| !self.reserved_exact[index]));
            if map.is_empty() {
                *map = HashMap::new();
            } else if request.low_memory && map.len() < map.capacity() / 4 {
                map.shrink_to_fit();
            }
        }
        Ok(())
    }

    fn resolve_fallback(
        &self,
        map: &HashMap<[u8; 16], Option<usize>>,
        key: Option<[u8; 16]>,
        has_seen: &impl Fn(&str) -> Result<bool>,
    ) -> Result<Option<usize>> {
        let Some(index) = key.and_then(|key| map.get(&key).copied().flatten()) else {
            return Ok(None);
        };
        if self.reserved_exact.get(index).copied().unwrap_or(false)
            || self.books[index].retained
            || has_seen(self.books[index].uid.as_ref())?
        {
            return Ok(None);
        }
        Ok(Some(index))
    }

    #[cfg(test)]
    fn identify(
        &self,
        parsed: &str,
        identity: &str,
        fallbacks: &FallbackKeys,
        is_folder: bool,
        seen: &HashSet<Box<str>>,
    ) -> (String, Option<usize>) {
        self.identify_with(parsed, identity, fallbacks, is_folder, |uid| {
            Ok(seen.contains(uid))
        })
        .expect("in-memory seen lookup")
    }

    fn identify_with(
        &self,
        parsed: &str,
        identity: &str,
        fallbacks: &FallbackKeys,
        is_folder: bool,
        has_seen: impl Fn(&str) -> Result<bool>,
    ) -> Result<(String, Option<usize>)> {
        let (by_uid, uid_matches, prior) = self.match_exact(parsed, identity);
        if let Some(index) = prior
            && !self.books[index].retained
            && !has_seen(self.books[index].uid.as_ref())?
        {
            return Ok((self.books[index].uid.to_string(), Some(index)));
        }
        if prior.is_none() {
            let fallback = if is_folder {
                match self.resolve_fallback(
                    &self.fallback_folder,
                    fallbacks.folder_rel,
                    &has_seen,
                )? {
                    Some(index) => Some(index),
                    None => {
                        self.resolve_fallback(&self.fallback_file, fallbacks.file_size, &has_seen)?
                    }
                }
            } else {
                match self.resolve_fallback(&self.fallback_libid, fallbacks.libid, &has_seen)? {
                    Some(index) => Some(index),
                    None => {
                        self.resolve_fallback(&self.fallback_file, fallbacks.file_size, &has_seen)?
                    }
                }
            };
            if let Some(index) = fallback {
                return Ok((self.books[index].uid.to_string(), Some(index)));
            }
        }
        if !identity.is_empty() {
            if !self.physical.contains_key(identity)
                && !has_seen(identity)?
                && !self.by_uid.contains_key(identity)
            {
                return Ok((identity.into(), None));
            }
            if by_uid.is_some() && !uid_matches {
                let mut hash = Sha256::new();
                hash.update(b"inpx-record-v1:");
                hash.update(identity.as_bytes());
                hash.update(b":");
                hash.update(parsed.as_bytes());
                let variant = STANDARD.encode(hash.finalize());
                let prior = self
                    .by_uid
                    .get(variant.as_str())
                    .copied()
                    .filter(|&i| self.books[i].identity.as_ref() == identity);
                return Ok((variant, prior));
            }
        }
        Ok((parsed.into(), None))
    }
}

fn row_passes_filters(request: &UpdateRequest, row: &Record) -> Result<bool> {
    if let Some(filter) = &request.record_filter
        && !filter.includes(row)?
    {
        return Ok(false);
    }
    let author = field(row, "author");
    if request.include_authors.is_some() || !request.exclude_authors.is_empty() {
        let author = lower(if author.is_empty() { "?" } else { author });
        if request
            .include_authors
            .as_ref()
            .is_some_and(|included| !included.contains(author.as_ref()))
            || author
                .split(',')
                .any(|name| request.exclude_authors.contains(name))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

enum SeenUids {
    // On a fresh base store every accepted UID is written into `store.uids` right away.
    // Checking a 64-bit hash first avoids heap-allocating every UID string, and any hit
    // verifies exact membership in `store.uids`.
    Hashed {
        state: RandomState,
        hashes: HashSet<u64>,
    },
    Exact(HashSet<Box<str>>),
}

impl SeenUids {
    fn contains(&self, uid: &str, store: &BookStoreWriter<'_>) -> Result<bool> {
        match self {
            Self::Hashed { state, hashes } => {
                Ok(hashes.contains(&state.hash_one(uid)) && store.has_uid(uid)?)
            }
            Self::Exact(set) => Ok(set.contains(uid)),
        }
    }

    fn insert(&mut self, uid: &str, store: &BookStoreWriter<'_>) -> Result<bool> {
        match self {
            Self::Hashed { state, hashes } => {
                if hashes.insert(state.hash_one(uid)) {
                    Ok(true)
                } else {
                    Ok(!store.has_uid(uid)?)
                }
            }
            Self::Exact(set) => Ok(set.insert(Box::from(uid))),
        }
    }
}

struct ChangedBook {
    uid: String,
    raw: Box<RawValue>,
}

struct Import<'a> {
    request: &'a UpdateRequest,
    previous: Previous,
    new_count: usize,
    changed_ids: Vec<u32>,
    seen: SeenUids,
    changes: HashMap<u32, ChangedBook>,
    postings: Postings,
    serialized: Vec<u8>,
}

impl Import<'_> {
    fn add(
        &mut self,
        mut row: Record,
        source: &Source,
        store: &mut BookStoreWriter<'_>,
        projection: Option<SearchProjection>,
    ) -> Result<()> {
        let parsed = field(&row, "_uid").to_owned();
        if TEXT_FIELDS.iter().any(|key| {
            row.get(*key)
                .and_then(serde_json::Value::as_str)
                .is_none_or(|value| !supported_text(value))
        }) || !supported_text(field(&row, "folder"))
        {
            return Err("unsupported INPX text field or Unicode version".into());
        }
        let folder = source.folder.is_some();
        if parsed.is_empty()
            || (!folder && !safe_integer(&row, "serno"))
            || ["size", "del", "insno", "librate"]
                .iter()
                .any(|key| !safe_integer(&row, key))
        {
            return Err("unsupported INPX numeric value or UID".into());
        }
        let identity = if folder {
            String::new()
        } else {
            physical_identity(
                &source.id,
                field(&row, "folder"),
                field(&row, "file"),
                field(&row, "ext"),
                number(&row, "insno"),
                field(&row, "libid"),
                field(&row, "sourcelib"),
            )?
        };
        let fallbacks = if self.previous.fallback_file.is_empty()
            && self.previous.fallback_libid.is_empty()
            && self.previous.fallback_folder.is_empty()
        {
            FallbackKeys::default()
        } else {
            fallback_keys(
                &source.id,
                field(&row, "folder"),
                field(&row, "file"),
                field(&row, "ext"),
                number(&row, "size"),
                field(&row, "libid"),
                field(&row, "sourcelib"),
            )?
        };
        row.insert("sourceId".into(), source.id.as_str().into());
        row.insert("sourceName".into(), source.name.as_str().into());
        row.insert("sourceLibDir".into(), source.lib_dir.as_str().into());
        if !identity.is_empty() {
            row.insert("_legacyUid".into(), parsed.as_str().into());
        }
        let (uid, prior) =
            self.previous
                .identify_with(&parsed, &identity, &fallbacks, folder, |uid| {
                    self.seen.contains(uid, store)
                })?;
        if uid != parsed {
            row.insert("_uid".into(), uid.as_str().into());
        }
        if !row_passes_filters(self.request, &row)? {
            return Ok(());
        }
        // The retained flag already tracks previously known UIDs. Keep only
        // newly assigned UIDs in the set during an incremental rebuild.
        let id = match prior {
            Some(index) => {
                let old = &mut self.previous.books[index];
                if old.retained || self.seen.contains(uid.as_str(), store)? {
                    return Ok(());
                }
                old.retained = true;
                old.id
            }
            None => {
                if self
                    .previous
                    .by_uid
                    .get(uid.as_str())
                    .is_some_and(|&i| self.previous.books[i].retained)
                    || !self.seen.insert(uid.as_str(), store)?
                {
                    return Ok(());
                }
                let id = self
                    .previous
                    .max_id
                    .checked_add(1)
                    .ok_or("book ID limit reached")?;
                self.previous.max_id = id;
                self.new_count += 1;
                id
            }
        };
        self.serialized.clear();
        if folder {
            serde_json::to_writer(&mut self.serialized, &FolderRow(&row))?;
        } else {
            serde_json::to_writer(&mut self.serialized, &row)?;
        }
        let hash: [u8; 32] = Sha256::digest(&self.serialized).into();
        let changed = prior.is_none_or(|i| self.previous.books[i].hash != Some(hash));
        if changed {
            if let Some(position) = prior {
                self.previous.books[position].changed = true;
            }
            self.changed_ids.push(id);
        }
        let projection = (changed || !store.is_patch())
            .then(|| projection.unwrap_or_else(|| SearchProjection::from_book(&row)));
        if let Some(projection) = &projection {
            self.serialized.pop();
            write_json_suffix(&mut self.serialized, &hex(&hash), id)?;
            store.add_bytes(id, &uid, &self.serialized, projection)?;
            if changed && !self.request.native_catalogue {
                let raw = RawValue::from_string(String::from_utf8(self.serialized.clone())?)?;
                self.changes.insert(id, ChangedBook { uid, raw });
            }
        }
        self.postings.add(&row, id, projection.as_ref())?;
        Ok(())
    }
}

fn safe_integer(row: &Record, key: &str) -> bool {
    row.get(key)
        .and_then(serde_json::Value::as_i64)
        .is_some_and(|value| value.unsigned_abs() < 1 << 53)
}

struct FolderRow<'a>(&'a Record);

impl Serialize for FolderRow<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in self.0 {
            if key == "serno"
                && let Some(number) = value.as_f64()
            {
                // JSON.stringify normalizes floating-point series numbers before the row is hashed.
                let text = if number == 0.0 {
                    "0".to_owned()
                } else if number.abs() >= 1e21 {
                    format!("{number:e}").replace('e', "e+")
                } else if number.abs() < 1e-6 {
                    format!("{number:e}")
                } else {
                    number.to_string()
                };
                let raw = RawValue::from_string(text).map_err(serde::ser::Error::custom)?;
                map.serialize_entry(key, &raw)?;
            } else {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

fn write_json_suffix(row: &mut Vec<u8>, hash: &str, id: u32) -> Result<()> {
    write!(row, ",\"_recordHash\":\"{hash}\",\"id\":{id}}}")?;
    Ok(())
}

fn report_source(
    output: &mut impl FnMut(serde_json::Value) -> Result<()>,
    source: &Source,
    total_files: usize,
    current: usize,
) -> Result<()> {
    output(
        json!({"job":"load inpx","jobMessage":format!("Loading INPX: {}",source.name),"jobStep":1,
        "sourceId":source.id,"sourceName":source.name,"totalFiles":total_files,"current":current,"progress":0}),
    )
}

const ARCHIVE_BATCH_SIZE: usize = 512;
const LOW_MEMORY_BATCH_SIZE: usize = 128;

enum ArchiveBatch {
    File(String),
    Records(Vec<(Record, Option<SearchProjection>)>),
}

fn read_archive_batches(
    mut archive: Archive<BufReader<File>>,
    sender: SyncSender<ArchiveBatch>,
    projection_source: Option<&str>,
    batch_size: usize,
) -> std::result::Result<Info, String> {
    let mut batch = Vec::with_capacity(batch_size);
    let send = |event| {
        sender
            .send(event)
            .map_err(|_| io::Error::other("catalogue importer closed"))
    };
    let flush = |rows: &mut Vec<_>| -> io::Result<()> {
        if !rows.is_empty() {
            send(ArchiveBatch::Records(std::mem::replace(
                rows,
                Vec::with_capacity(batch_size),
            )))?;
        }
        Ok(())
    };
    archive
        .scan(|event| {
            match event {
                Event::File(name) => {
                    flush(&mut batch)?;
                    send(ArchiveBatch::File(name.to_owned()))?;
                }
                Event::Record(row) => {
                    let projection =
                        projection_source.map(|source| SearchProjection::for_source(&row, source));
                    batch.push((row, projection));
                    if batch.len() == batch_size {
                        flush(&mut batch)?;
                    }
                }
            }
            Ok(())
        })
        .and_then(|_| flush(&mut batch))
        .map_err(|error| error.to_string())?;
    Ok(archive.into_info())
}

fn scan_archive(
    source: &Source,
    import: &mut Import<'_>,
    store: &mut BookStoreWriter<'_>,
    output: &mut impl FnMut(serde_json::Value) -> Result<()>,
    recs_loaded: &mut u64,
) -> Result<Info> {
    let path = source.inpx.as_ref().ok_or("missing INPX source path")?;
    let archive = Archive::open(BufReader::new(File::open(path)?))?;
    let columns: HashSet<_> = archive.columns().collect();
    if !TEXT_FIELDS.iter().all(|key| columns.contains(key))
        || columns.iter().any(|key| {
            matches!(*key, "id" | "_uid")
                || !key.is_empty() && key.bytes().all(|c| c.is_ascii_digit())
        })
    {
        return Err("unsupported INPX structure for native update".into());
    }
    let total_files = archive.input_files() + 3;
    report_source(output, source, total_files, 3)?;
    let mut current = 3;
    let mut last = Instant::now();
    let mut file_name = String::new();
    std::thread::scope(|scope| {
        let request = import.request;
        let (batch_size, depth) = if request.low_memory {
            (LOW_MEMORY_BATCH_SIZE, 2)
        } else {
            (ARCHIVE_BATCH_SIZE, 4)
        };
        let (sender, receiver) = sync_channel(depth);
        // With a filter, build the search fields only for books that survive it.
        let projection_source = (!store.is_patch()
            && request.record_filter.is_none()
            && request.include_authors.is_none()
            && request.exclude_authors.is_empty())
        .then_some(source.id.as_str());
        let reading = scope
            .spawn(move || read_archive_batches(archive, sender, projection_source, batch_size));
        let imported = (|| -> Result<()> {
            for batch in &receiver {
                match batch {
                    ArchiveBatch::File(name) => {
                        current += 1;
                        file_name = name;
                    }
                    ArchiveBatch::Records(rows) => {
                        for (row, projection) in rows {
                            *recs_loaded += 1;
                            import.add(row, source, store, projection)?;
                        }
                    }
                }
                if last.elapsed().as_millis() >= 125 {
                    output(
                        json!({"fileName":file_name,"current":current,"totalFiles":total_files,"recsLoaded":*recs_loaded,
                        "sourceId":source.id,"sourceName":source.name,"progress":current as f64 / total_files as f64}),
                    )?;
                    last = Instant::now();
                }
            }
            Ok(())
        })();
        drop(receiver);
        let info = reading.join().map_err(|_| "INPX reader thread failed")?;
        imported?;
        info.map_err(Into::into)
    })
}

fn scan_folder(
    source: &Source,
    folder: PreparedFolder,
    import: &mut Import<'_>,
    store: &mut BookStoreWriter<'_>,
    output: &mut impl FnMut(serde_json::Value) -> Result<()>,
    recs_loaded: &mut u64,
    caches: &mut CacheStaging,
) -> Result<Info> {
    let total_files = folder.entries.len();
    report_source(output, source, total_files, 0)?;
    let mut last = Instant::now();
    for (index, entry) in folder.entries.iter().enumerate() {
        let row = serde_json::from_str(folder.cache.record(&entry.relative)?.get())?;
        import.add(row, source, store, None)?;
        *recs_loaded += 1;
        let current = index + 1;
        if current == total_files || last.elapsed().as_millis() >= 125 {
            output(
                json!({"fileName":entry.relative,"current":current,"totalFiles":total_files,"recsLoaded":*recs_loaded,
                "sourceId":source.id,"sourceName":source.name,"progress":current as f64 / total_files as f64}),
            )?;
            last = Instant::now();
        }
    }
    caches.stage(folder.cache)?;
    Ok(Info::folder(source.name.clone()))
}

pub fn prepare_update<'a>(
    directory: &Path,
    request: &'a UpdateRequest,
    mut output: impl Write,
) -> Result<UpdateSummary<'a>> {
    prepare_update_reporting(directory, request, None, |value| {
        serde_json::to_writer(&mut output, &value)?;
        output.write_all(b"\n")?;
        output.flush()?;
        Ok(())
    })
}

pub(crate) fn prepare_update_reporting<'a>(
    directory: &Path,
    request: &'a UpdateRequest,
    previous_store: Option<&BookStore>,
    mut output: impl FnMut(serde_json::Value) -> Result<()>,
) -> Result<UpdateSummary<'a>> {
    if request.sources.is_empty() {
        return Err("missing catalogue sources".into());
    }
    // Check folder metadata ahead of reading previous identities or streaming large INPX archives.
    let folders = request
        .sources
        .iter()
        .map(|source| {
            source
                .folder
                .as_ref()
                .map(|folder| PreparedFolder::open(source, folder))
                .transpose()
        })
        .collect::<Result<Vec<_>>>()?;
    output(
        json!({"job":"previous identities","jobMessage":"Чтение идентификаторов Rust","jobStep":1,"progress":0}),
    )?;
    let rows = request
        .previous_book
        .as_deref()
        .map(BookRows::open)
        .transpose()?;
    let mut previous = Previous::new(rows.as_ref().map_or(0, |rows| rows.count));
    let native_order = if let Some(path) = &request.previous_catalogue {
        let generation = request
            .previous_catalogue_generation
            .as_deref()
            .ok_or("missing previous catalogue generation")?;
        let order = source_order(path, generation)?;
        previous = Previous::new(order.len());
        let opened;
        let store = match previous_store {
            Some(store) => store,
            None => {
                opened = if request.low_memory {
                    BookStore::open_low_memory(path)?
                } else {
                    BookStore::open(path)?
                };
                &opened
            }
        };
        let deferred_store = request.low_memory.then_some(store);
        store.visit(|id, raw| previous.add(id, &serde_json::from_slice(raw)?, deferred_store))?;
        if previous.books.len() != order.len() {
            return Err("previous catalogue order count differs".into());
        }
        previous.reserve_incoming(request, &folders, deferred_store)?;
        Some(order)
    } else {
        if let Some(rows) = &rows {
            let mut loaded = 0;
            rows.visit(|id, row: &Identity| {
                previous.add(id, row, None)?;
                loaded += 1;
                if loaded % 16384 == 0 || loaded == rows.count {
                    output(json!({"recsLoaded":loaded,"totalRecords":rows.count,
                        "progress":loaded as f64 / rows.count as f64}))?;
                }
                Ok(())
            })?;
        }
        previous.reserve_incoming(request, &folders, None)?;
        None
    };
    let previous_count = previous.books.len();
    let seen = if previous_count == 0 && request.previous_generation.is_none() {
        SeenUids::Hashed {
            state: RandomState::new(),
            hashes: HashSet::new(),
        }
    } else {
        SeenUids::Exact(HashSet::new())
    };
    let mut caches = CacheStaging::new(directory);
    let mut import = Import {
        request,
        previous,
        new_count: 0,
        changed_ids: Vec::new(),
        seen,
        changes: HashMap::new(),
        postings: Postings::new(directory, request.low_memory, request.native_catalogue)?,
        serialized: Vec::with_capacity(1024),
    };
    let (parser_infos, recs_loaded, records_removed) = write_store(
        directory,
        &request.generation,
        request.previous_generation.as_deref(),
        request.low_memory,
        |store| {
            let mut parser_infos = Vec::new();
            let mut recs_loaded = 0;
            for (source, folder) in request.sources.iter().zip(folders) {
                let info = match folder {
                    Some(folder) => scan_folder(
                        source,
                        folder,
                        &mut import,
                        store,
                        &mut output,
                        &mut recs_loaded,
                        &mut caches,
                    )?,
                    None => {
                        scan_archive(source, &mut import, store, &mut output, &mut recs_loaded)?
                    }
                };
                parser_infos.push(UpdatedSource {
                    id: &source.id,
                    name: &source.name,
                    inpx: source.inpx.as_deref(),
                    lib_dir: &source.lib_dir,
                    info,
                });
            }
            output(
                json!({"job":"book save","jobMessage":"Сохранение обновлённых книг Rust","jobStep":1,
        "recsLoaded":recs_loaded,"recordsChanged":import.changed_ids.len(),"progress":0}),
            )?;
            let mut records_removed = 0;
            for row in import.previous.books.iter().filter(|row| !row.retained) {
                if store.is_patch() {
                    store.remove(row.id)?;
                }
                records_removed += 1;
            }
            Ok((parser_infos, recs_loaded, records_removed))
        },
    )?;
    let Import {
        previous,
        new_count,
        changed_ids,
        mut changes,
        postings,
        seen,
        ..
    } = import;
    drop(seen);
    let records_changed = changed_ids.len();
    let Previous {
        books,
        by_uid,
        physical,
        fallback_libid,
        fallback_file,
        fallback_folder,
        reserved_exact,
        ..
    } = previous;
    drop((
        by_uid,
        physical,
        fallback_libid,
        fallback_file,
        fallback_folder,
        reserved_exact,
    ));
    let expected = previous_count - records_removed + new_count;
    output(
        json!({"job":"book order","jobMessage":"Сохранение порядка книг","jobStep":1,"progress":0}),
    )?;
    if request.native_catalogue {
        let unchanged = |row: &&OldBook| row.retained && !row.changed;
        let mut kept: Vec<u32> = match native_order {
            Some(order) => {
                let max_id = books
                    .iter()
                    .filter(unchanged)
                    .map(|row| row.id as usize)
                    .max()
                    .unwrap_or(0);
                let mut existing = vec![0u64; (max_id + 1).div_ceil(64)];
                for row in books.iter().filter(unchanged) {
                    let id = row.id as usize;
                    existing[id >> 6] |= 1u64 << (id & 63);
                }
                order
                    .into_iter()
                    .filter(|&id| {
                        let idx = id as usize;
                        existing
                            .get(idx >> 6)
                            .is_some_and(|word| word & (1u64 << (idx & 63)) != 0)
                    })
                    .collect()
            }
            None => books.iter().filter(unchanged).map(|row| row.id).collect(),
        };
        kept.extend(changed_ids);
        if kept.len() != expected {
            return Err("book sequence differs from the native snapshot".into());
        }
        write_book_order(directory, &request.generation, kept)?;
    } else {
        let rows = rows.ok_or("missing catalogue compatibility source")?;
        let updated = write_updated_books(&directory.join("book"), |writer| {
            let mut previous = books.iter();
            rows.visit::<Box<RawValue>>(|id, raw| {
                let row = previous.next().ok_or("previous book count changed")?;
                if id != row.id {
                    return Err("previous book order changed".into());
                }
                if row.retained && !changes.contains_key(&id) {
                    writer.add(id, &row.uid.as_ref(), raw, false)?;
                }
                Ok(())
            })?;
            // JembaDB moves replaced IDs to the end in the same order as new IDs.
            for id in changed_ids {
                let book = changes
                    .remove(&id)
                    .ok_or("changed book missing from the update")?;
                writer.add(id, &book.uid, &book.raw, false)?;
            }
            Ok(())
        })?;
        if !changes.is_empty() || updated as usize != expected {
            return Err("book change count or row count differs from prepared snapshot".into());
        }
    }
    // The disk-backed index can now aggregate its partitions without the old UIDs.
    drop(books);
    drop(changes);
    let posting_path = directory.join(".postings");
    output(
        json!({"job":"postings","jobMessage":"Сохранение списков поискового индекса","jobStep":1,"progress":0}),
    )?;
    fs::create_dir(&posting_path)?;
    let facet_path = if request.native_catalogue {
        let path = directory.join("facets");
        fs::create_dir(&path)?;
        path
    } else {
        posting_path.clone()
    };
    let counts = postings.save(
        &posting_path,
        &facet_path,
        request.native_catalogue,
        request.binary_labels,
    )?;
    caches.finish()?;
    Ok(UpdateSummary {
        parser_infos,
        lookup_postings: request.native_catalogue.then_some("packed-v1"),
        counts,
        recs_loaded,
        records_changed,
        records_removed,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;

    use super::{Previous, record_incoming_fallback};
    use crate::jemba_identity::{Identity, fallback_keys, physical_identity};

    fn identity_row(value: serde_json::Value) -> Identity {
        serde_json::from_value(value).expect("valid identity row")
    }

    #[test]
    fn shared_physical_uid_promotes_to_legacy_lookup_in_either_order() {
        let key = physical_identity("main", "same.zip", "1", "fb2", 0, "", "").unwrap();
        for uids in [[key.as_str(), "other"], ["other", key.as_str()]] {
            let mut previous = Previous::new(2);
            for (i, uid) in uids.into_iter().enumerate() {
                let row = identity_row(json!({
                    "id":i+1, "_uid":uid, "_legacyUid":format!("old-{i}"), "sourceId":"main",
                    "folder":"same.zip", "file":"1", "ext":"fb2", "insno":0, "size":500
                }));
                previous.add(i as u32 + 1, &row, None).unwrap();
                if i == 0 {
                    assert_eq!(previous.match_exact("unrelated", &key).2, Some(0));
                    assert_eq!(previous.physical.is_empty(), uid == key);
                }
            }
            assert_eq!(previous.match_exact("unrelated", &key).2, None);
            assert_eq!(previous.match_exact("old-0", &key).2, Some(0));
            assert_eq!(previous.match_exact("old-1", &key).2, Some(1));
        }
    }

    #[test]
    fn fallback_preserves_uid_on_repack_and_prevents_duplicate_theft() {
        let mut previous = Previous::new(4);
        previous
            .add(
                1,
                &identity_row(json!({
                    "id": 1, "_uid": "uid-libid", "sourceId": "main",
                    "folder": "d.fb2-001.zip", "file": "101", "ext": "fb2",
                    "insno": 0, "size": 5000, "libid": "L101", "sourcelib": "flibusta"
                })),
                None,
            )
            .unwrap();
        previous
            .add(
                2,
                &identity_row(json!({
                    "id": 2, "_uid": "uid-size", "sourceId": "main",
                    "folder": "d.fb2-002.zip", "file": "202", "ext": "fb2",
                    "insno": 0, "size": 7777, "libid": "", "sourcelib": ""
                })),
                None,
            )
            .unwrap();
        previous
            .add(
                3,
                &identity_row(json!({
                    "id": 3, "_uid": "uid-kept", "sourceId": "main",
                    "folder": "keep.zip", "file": "303", "ext": "fb2",
                    "insno": 0, "size": 9999, "libid": "L303", "sourcelib": "flibusta"
                })),
                None,
            )
            .unwrap();
        previous
            .add(
                4,
                &identity_row(json!({
                    "id": 4, "_uid": "uid-folder", "sourceId": "own",
                    "folder": "sci-fi", "file": "dune", "ext": "epub",
                    "insno": 0, "size": 12345, "libid": "", "sourcelib": ""
                })),
                None,
            )
            .unwrap();
        // Mark book 3 as reserved because its exact physical archive still exists.
        previous.reserved_exact = vec![false, false, true, false];
        for map in [
            &mut previous.fallback_libid,
            &mut previous.fallback_file,
            &mut previous.fallback_folder,
        ] {
            map.retain(|_, slot| slot.is_some_and(|index| !previous.reserved_exact[index]));
        }

        let seen = HashSet::new();
        // 1. Repacked archive matches via libid fallback.
        let phys1 =
            physical_identity("main", "fb2-001.zip", "101", "fb2", 0, "L101", "flibusta").unwrap();
        let fb1 = fallback_keys(
            "main",
            "fb2-001.zip",
            "101",
            "fb2",
            5000,
            "L101",
            "flibusta",
        )
        .unwrap();
        assert_eq!(
            previous.identify("new-parsed-1", &phys1, &fb1, false, &seen),
            ("uid-libid".into(), Some(0))
        );

        // 2. Repacked archive without libid matches via (source, file, ext, size).
        let phys2 = physical_identity("main", "fb2-002.zip", "202", "fb2", 0, "", "").unwrap();
        let fb2 = fallback_keys("main", "fb2-002.zip", "202", "fb2", 7777, "", "").unwrap();
        assert_eq!(
            previous.identify("new-parsed-2", &phys2, &fb2, false, &seen),
            ("uid-size".into(), Some(1))
        );

        // 3. Duplicate copy in a new archive must NOT steal uid-kept while keep.zip remains.
        let phys3_dup =
            physical_identity("main", "a-dup.zip", "303", "fb2", 0, "L303", "flibusta").unwrap();
        let fb3_dup =
            fallback_keys("main", "a-dup.zip", "303", "fb2", 9999, "L303", "flibusta").unwrap();
        let (dup_uid, dup_prior) =
            previous.identify("new-parsed-3", &phys3_dup, &fb3_dup, false, &seen);
        assert_ne!(dup_uid, "uid-kept");
        assert_eq!(dup_prior, None);
        let phys3_exact =
            physical_identity("main", "keep.zip", "303", "fb2", 0, "L303", "flibusta").unwrap();
        assert_eq!(
            previous.identify("old-parsed-3", &phys3_exact, &fb3_dup, false, &seen),
            ("uid-kept".into(), Some(2))
        );

        // 4. Folder source relocated to another mount path keeps its UID via relative fallback.
        let fb4 = fallback_keys("own", "sci-fi", "dune", "epub", 12345, "", "").unwrap();
        assert_eq!(
            previous.identify("new-folder-mount-uid", "", &fb4, true, &seen),
            ("uid-folder".into(), Some(3))
        );

        // 5. Two different incoming copies with the same fallback key invalidate 1:1 matching.
        let mut seen_in = std::collections::HashMap::new();
        record_incoming_fallback(
            &mut previous.fallback_libid,
            &mut seen_in,
            fb1.libid,
            "a",
            false,
        );
        record_incoming_fallback(
            &mut previous.fallback_libid,
            &mut seen_in,
            fb1.libid,
            "b",
            false,
        );
        assert_eq!(
            previous.fallback_libid.get(&fb1.libid.unwrap()),
            Some(&None)
        );
    }
}
