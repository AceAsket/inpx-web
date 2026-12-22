use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{Book, Failure, Preview, Source, open, preview, preview_format, publication_year};
use crate::Result;
use crate::book_source::{Folder, Input, PageFolders, member_name};
use crate::file_stamp::{FileStamp, stamp};

// Each annotation already has a 6000 UTF-16 code unit limit in the parser.
const CAPACITY: usize = 256;
const RETRY_DELAY: Duration = Duration::from_secs(30);
// A feed refresh must not retry a large decoder on every request. Explicit
// previews may have a larger budget and always get a chance immediately.
const MEMORY_RETRY_DELAY: Duration = Duration::from_secs(15);

#[derive(PartialEq, Eq)]
struct Key {
    path: PathBuf,
    member: Option<String>,
    version: FileStamp,
    format: &'static str,
}

/// A checked FB2 description and the complete set of cover archives at that
/// point in time. Keep only file identities, never open files or XML.
pub struct MissingCover {
    library: PathBuf,
    folder: String,
    file: String,
    name: String,
    book: (PathBuf, FileStamp),
    covers: Vec<(PathBuf, FileStamp)>,
}

impl MissingCover {
    pub fn is_current(&self) -> bool {
        let Ok(input) = crate::book_source::resolve(&self.library, &self.folder, &self.name) else {
            return false;
        };
        if input.path != self.book.0 || stamp(&input.file).ok().as_ref() != Some(&self.book.1) {
            return false;
        }
        crate::book_source::cover_inputs_for_book(&self.library, &self.folder, &self.file, &input)
            .is_ok_and(|inputs| {
                inputs.len() == self.covers.len()
                    && inputs
                        .iter()
                        .zip(&self.covers)
                        .all(|(input, (path, version))| {
                            input.path == *path && stamp(&input.file).ok().as_ref() == Some(version)
                        })
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpdsPreview {
    pub annotation: String,
    pub published_year: Option<u16>,
}

#[derive(Default)]
pub struct PagePreviewLimits<'a> {
    pub deadline: Option<Instant>,
    pub solid_scan_limit: Option<u64>,
    pub cancelled: Option<&'a AtomicBool>,
    pub best_effort: bool,
}

impl PagePreviewLimits<'_> {
    fn needs_read(&self, cached: &Cached) -> bool {
        if self.best_effort
            && let Cached::MemoryPressure(until) = cached
        {
            return Instant::now() >= *until;
        }
        cached.needs_read()
    }

    fn lock<'a>(&self, entry: &'a Entry) -> Option<std::sync::MutexGuard<'a, Cached>> {
        if self.best_effort {
            entry.try_lock().ok()
        } else {
            Some(entry.lock().expect("cached annotation"))
        }
    }

    pub fn stopped(&self) -> bool {
        self.cancelled
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
            || self.deadline.is_some_and(|until| Instant::now() >= until)
    }
}

#[derive(Default)]
enum Cached {
    #[default]
    Pending,
    Ready(Preview),
    RetryAfter(Instant),
    MemoryPressure(Instant),
}

type Entry = Arc<Mutex<Cached>>;

struct PageWork<'a> {
    scan_left: Option<u64>,
    folders: PageFolders,
    busy_decoder: HashSet<&'a str>,
    in_flight: Vec<(&'a str, Entry)>,
}

impl PageWork<'_> {
    // Busy entries belong to another request. Collect its results without
    // holding any archive permits or delaying the other hits on this page.
    fn wait(&mut self, limits: &PagePreviewLimits<'_>, emit: &mut impl FnMut(&str, OpdsPreview)) {
        let Some(deadline) = limits.deadline else {
            return;
        };
        while !limits.stopped() {
            self.in_flight
                .retain(|(uid, entry)| match entry.try_lock() {
                    Ok(cached) => {
                        if let Some(data) = cached.result() {
                            emit(uid, data);
                        }
                        false
                    }
                    Err(std::sync::TryLockError::WouldBlock) => true,
                    Err(_) => false,
                });
            if self.busy_decoder.is_empty() {
                if self.in_flight.is_empty() {
                    break;
                }
            } else if crate::book_archive::decoder_available() {
                break;
            }
            std::thread::sleep(
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(10)),
            );
        }
    }
}

struct Member<'a> {
    uid: &'a str,
    name: String,
    format: &'static str,
}

impl Cached {
    fn needs_read(&self) -> bool {
        match self {
            Self::Pending | Self::MemoryPressure(_) => true,
            Self::Ready(value) => value.sidecar.as_ref().is_some_and(|s| !s.current()),
            Self::RetryAfter(until) => Instant::now() >= *until,
        }
    }

    fn result(&self) -> Option<OpdsPreview> {
        let Self::Ready(value) = self else {
            return None;
        };
        let annotation = value.data["annotation"].as_str().unwrap_or_default();
        let published_year = publication_year(&value.data);
        (!annotation.is_empty() || published_year.is_some()).then(|| OpdsPreview {
            annotation: annotation.into(),
            published_year,
        })
    }

    fn from_read(result: std::result::Result<Preview, Failure>) -> Self {
        match result {
            Ok(value) if value.data["annotationStatus"] == "unavailable" => Self::retry_later(),
            Ok(preview) => {
                let value = &preview.data;
                let annotation = value["annotation"].as_str().unwrap_or_default();
                let published_year = publication_year(value);
                if annotation.is_empty()
                    && published_year.is_none()
                    && value["annotationStatus"] != "empty"
                {
                    return Self::Pending;
                }
                Self::Ready(preview)
            }
            Err(error) => Self::failed(&error),
        }
    }

    fn retry_later() -> Self {
        Self::RetryAfter(Instant::now() + RETRY_DELAY)
    }

    // Busy slots and transient filesystem errors must remain retryable.
    fn failed(error: &Failure) -> Self {
        use sevenz_rust2::Error as SevenError;
        use std::io::{Error, ErrorKind};
        use zip::result::ZipError;
        let corrupt =
            |io: &Error| matches!(io.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof);
        let permanent = match error {
            Failure::Missing | Failure::InvalidType | Failure::Unsupported => true,
            Failure::DecoderMemory { .. } => {
                return Self::MemoryPressure(Instant::now() + MEMORY_RETRY_DELAY);
            }
            Failure::Limit => false,
            Failure::Other(error) => {
                if let Some(io) = error.downcast_ref::<Error>() {
                    corrupt(io)
                } else if let Some(zip) = error.downcast_ref::<ZipError>() {
                    match zip {
                        ZipError::Io(io) => corrupt(io),
                        _ => true,
                    }
                } else if let Some(seven) = error.downcast_ref::<SevenError>() {
                    match seven {
                        SevenError::Io(io, _) | SevenError::FileOpen(io, _) => corrupt(io),
                        _ => true,
                    }
                } else {
                    false
                }
            }
        };
        if permanent {
            Self::retry_later()
        } else {
            Self::Pending
        }
    }
}

#[derive(Default)]
pub struct AnnotationCache {
    entries: Mutex<VecDeque<(Key, Entry)>>,
    pub(super) epub_directory: Mutex<Option<PathBuf>>,
}

impl AnnotationCache {
    /// Share the download cache's size limit and cleanup policy.
    pub fn set_epub_directory(&self, directory: Option<&std::path::Path>) {
        *self.epub_directory.lock().expect("EPUB preview directory") = directory.map(PathBuf::from);
    }

    pub(crate) fn release_idle(&self) {
        if let Ok(mut entries) = self.entries.try_lock() {
            entries.retain(|(_, entry)| Arc::strong_count(entry) > 1);
            entries.shrink_to_fit();
        }
    }

    fn entry(&self, key: Key) -> Entry {
        let mut entries = self.entries.lock().expect("annotation cache");
        let entry = if let Some(i) = entries.iter().position(|(existing, _)| existing == &key) {
            entries.remove(i).unwrap().1
        } else {
            if entries.len() == CAPACITY {
                entries.pop_back();
            }
            Entry::default()
        };
        entries.push_front((key, entry.clone()));
        entry
    }

    fn input_entry(&self, input: &Input, format: &'static str) -> Entry {
        stamp(&input.file)
            .map(|version| {
                self.entry(Key {
                    path: input.path.clone(),
                    member: input.member.clone(),
                    version,
                    format,
                })
            })
            .unwrap_or_default()
    }

    pub fn read_web(
        &self,
        uid: &str,
        book: Option<&Book>,
        sources: &[Source],
    ) -> serde_json::Value {
        super::web_response(uid, book, sources, |input, format| {
            let entry = self.input_entry(&input, format);
            let mut cached = entry.lock().expect("cached annotation");
            if let Cached::Ready(value) = &*cached
                && value.sidecar.as_ref().is_none_or(|s| {
                    s.retry_after.is_some_and(|until| Instant::now() < until) && s.current()
                })
            {
                return Ok(value.data.clone());
            }
            if !matches!(*cached, Cached::Ready(_)) && !cached.needs_read() {
                return Ok(super::response("unavailable", ""));
            }
            match preview(input, format, Some(self)) {
                Ok(mut value) => {
                    if let Some(aux) = &mut value.sidecar {
                        aux.retry_after = Some(Instant::now() + MEMORY_RETRY_DELAY);
                    }
                    let data = value.data.clone();
                    *cached = Cached::from_read(Ok(value));
                    Ok(data)
                }
                Err(error) => {
                    if let Cached::Ready(value) = &mut *cached
                        && let Some(aux) = &mut value.sidecar
                        && aux.current()
                    {
                        aux.retry_after = Some(Instant::now() + MEMORY_RETRY_DELAY);
                        return Ok(value.data.clone());
                    }
                    *cached = Cached::failed(&error);
                    Err(error)
                }
            }
        })
    }

    pub fn confirmed_missing_cover(&self, book: &Book, sources: &[Source]) -> bool {
        self.missing_cover_evidence(book, sources).is_some()
    }

    // A missing annotation or an incomplete prefix says nothing about covers.
    pub fn missing_cover_evidence(&self, book: &Book, sources: &[Source]) -> Option<MissingCover> {
        let source = book.source(sources).filter(|s| !s.remote)?;
        if !book.ext.eq_ignore_ascii_case("fb2") {
            return None;
        }
        // A page can include many archives we never reached within its time
        // budget. Skip those without any filesystem work. Names are only a
        // hint; the exact file identity is checked below.
        let name = member_name(&format!("{}.{}", book.file, book.ext)).ok()?;
        if !self
            .entries
            .lock()
            .expect("annotation cache")
            .iter()
            .any(|(key, entry)| {
                key.format == "fb2"
                    && key
                        .member
                        .as_ref()
                        .map_or_else(|| key.path.ends_with(&name), |m| m == &name)
                    && entry.try_lock().is_ok_and(
                        |cached| matches!(&*cached, Cached::Ready(preview) if preview.no_cover),
                    )
            })
        {
            return None;
        }
        let input = open(book, sources).ok()?;
        let version = stamp(&input.file).ok()?;
        let key = Key {
            path: input.path.clone(),
            member: input.member.clone(),
            version: version.clone(),
            format: "fb2",
        };
        let entry = self
            .entries
            .lock()
            .expect("annotation cache")
            .iter()
            .find(|(candidate, _)| candidate == &key)?
            .1
            .clone();
        if !entry
            .try_lock()
            .is_ok_and(|cached| matches!(&*cached, Cached::Ready(preview) if preview.no_cover))
        {
            return None;
        }
        let mut covers = Vec::new();
        for sidecar in crate::book_source::cover_inputs_for_book(
            &source.lib_dir,
            &book.folder,
            &book.file,
            &input,
        )
        .ok()?
        {
            let stamp = stamp(&sidecar.file).ok()?;
            if crate::book_archive::input_directory(&sidecar.path, sidecar.file)
                .ok()?
                .has_image(&sidecar.member?)
            {
                return None;
            }
            covers.push((sidecar.path, stamp));
        }
        Some(MissingCover {
            library: source.lib_dir.clone(),
            folder: book.folder.clone(),
            file: book.file.clone(),
            name,
            book: (input.path, version),
            covers,
        })
    }

    // Called only for a local FB2 after the separate cover lookup missed.
    // A missing annotation says nothing about the presence of a cover.
    pub(crate) fn extract_for_cover(
        &self,
        input: Input,
        output: &mut impl Write,
        limit: u64,
    ) -> Result<bool> {
        let entry = self.input_entry(&input, "fb2");
        let cached = entry.lock().expect("cached annotation");
        if let Cached::Ready(value) = &*cached {
            if value.no_cover {
                return Ok(false);
            }
            drop(cached);
            crate::book_archive::extract_input(input, output, limit)?;
            return Ok(true);
        }
        let mut guard = Some(cached);
        Ok(crate::book_archive::extract_if(
            input,
            output,
            limit,
            |reader| {
                // Release the annotation as soon as the prefix is inspected,
                // before extract_if copies the rest of the book to disk.
                let Some(mut cached) = guard.take() else {
                    return true;
                };
                let Ok(value) = super::fb2(BufReader::new(reader.take(super::FB2_PREFIX))) else {
                    return true;
                };
                let need_book = !value.no_cover;
                *cached = Cached::from_read(Ok(value));
                need_book
            },
        )?)
    }

    pub fn read<P>(
        &self,
        book: &Book,
        sources: &[Source],
        acquire: impl FnOnce() -> Result<P>,
    ) -> Result<Option<OpdsPreview>> {
        let Some(format) = preview_format(&book.ext) else {
            return Ok(None);
        };
        let Ok(input) = open(book, sources) else {
            return Ok(None);
        };
        self.read_input(input, format, acquire)
    }

    fn read_input<P>(
        &self,
        input: Input,
        format: &'static str,
        acquire: impl FnOnce() -> Result<P>,
    ) -> Result<Option<OpdsPreview>> {
        let entry = self.input_entry(&input, format);
        {
            let cached = entry.lock().expect("cached annotation");
            if !cached.needs_read() {
                return Ok(cached.result());
            }
        }
        // Web previews already hold a resource permit when consulting this cache.
        // Never wait for a permit with a book locked.
        let _permit = acquire()?;
        // Only readers of this particular book wait for its first extraction.
        let mut cached = entry.lock().expect("cached annotation");
        if cached.needs_read() {
            *cached = Cached::from_read(preview(input, format, Some(self)));
        }
        Ok(cached.result())
    }

    pub fn read_page<P>(
        &self,
        books: &[Book],
        sources: &[Source],
        acquire: impl Fn() -> Result<P>,
    ) -> Result<HashMap<String, OpdsPreview>> {
        self.read_page_limited(books, sources, &PagePreviewLimits::default(), acquire)
    }

    pub fn read_page_limited<P>(
        &self,
        books: &[Book],
        sources: &[Source],
        limits: &PagePreviewLimits<'_>,
        acquire: impl Fn() -> Result<P>,
    ) -> Result<HashMap<String, OpdsPreview>> {
        let mut result = HashMap::new();
        self.visit_page_limited(books, sources, limits, acquire, |uid, value| {
            result.insert(uid.to_owned(), value);
        })?;
        Ok(result)
    }

    pub fn visit_page_limited<P>(
        &self,
        books: &[Book],
        sources: &[Source],
        limits: &PagePreviewLimits<'_>,
        acquire: impl Fn() -> Result<P>,
        emit: impl FnMut(&str, OpdsPreview),
    ) -> Result<()> {
        self.visit_page_with_prefetch(books, sources, limits, acquire, || None, emit)
    }

    pub fn visit_page_with_prefetch<P>(
        &self,
        books: &[Book],
        sources: &[Source],
        limits: &PagePreviewLimits<'_>,
        acquire: impl Fn() -> Result<P>,
        try_spare: impl Fn() -> Option<P>,
        mut emit: impl FnMut(&str, OpdsPreview),
    ) -> Result<()> {
        let permits = (acquire, try_spare);
        let mut work = PageWork {
            scan_left: limits.solid_scan_limit,
            folders: PageFolders::new(books.iter().map(|book| book.folder.as_str())),
            busy_decoder: HashSet::new(),
            in_flight: Vec::new(),
        };
        self.visit_pass(
            books.iter(),
            sources,
            limits,
            &permits,
            &mut emit,
            &mut work,
        )?;
        work.wait(limits, &mut emit);
        if !work.busy_decoder.is_empty() && limits.deadline.is_some() && !limits.stopped() {
            // Retry only entries skipped before decoding, once. Both passes
            // share the original deadline and the remaining solid scan budget.
            let retry = std::mem::take(&mut work.busy_decoder);
            self.visit_pass(
                books
                    .iter()
                    .filter(|book| retry.contains(book.uid.as_str())),
                sources,
                limits,
                &permits,
                &mut emit,
                &mut work,
            )?;
            work.busy_decoder.clear();
            work.wait(limits, &mut emit);
        }
        Ok(())
    }

    fn visit_pass<'a, P>(
        &self,
        books: impl Iterator<Item = &'a Book>,
        sources: &[Source],
        limits: &PagePreviewLimits<'_>,
        (acquire, try_spare): &(impl Fn() -> Result<P>, impl Fn() -> Option<P>),
        emit: &mut impl FnMut(&str, OpdsPreview),
        work: &mut PageWork<'a>,
    ) -> Result<()> {
        // A caller may explicitly request warm hits only. During an active
        // request stop even metadata lookups when the client or deadline wins.
        let cache_only = limits.stopped();
        let expired = || !cache_only && limits.stopped();
        let mut folders = HashMap::new();
        for book in books {
            let (Some(format), Some(source)) = (preview_format(&book.ext), book.source(sources))
            else {
                continue;
            };
            let Ok(name) = member_name(&format!("{}.{}", book.file, book.ext)) else {
                continue;
            };
            folders
                .entry((&source.lib_dir, &book.folder))
                .or_insert_with(Vec::new)
                .push(Member {
                    uid: &book.uid,
                    name,
                    format,
                });
        }
        // On network shares resolving every folder can consume the whole list
        // budget. Names only prioritize work. Always recheck path and stamp.
        let mut folders: Vec<_> = folders.into_iter().collect();
        if limits.best_effort
            && folders.len() > 1
            && let Ok(entries) = self.entries.try_lock()
        {
            let warm: std::collections::HashSet<_> = entries
                .iter()
                .filter(|(_, entry)| {
                    entry
                        .try_lock()
                        .is_ok_and(|v| matches!(&*v, Cached::Ready(_)))
                })
                .filter_map(|(key, _)| {
                    key.member
                        .as_deref()
                        .or_else(|| key.path.file_name()?.to_str())
                })
                .collect();
            folders.sort_by_cached_key(|(_, members)| {
                !members
                    .iter()
                    .any(|member| warm.contains(member.name.as_str()))
            });
        }
        let mut archives = HashMap::new();
        let mut loose_pending = Vec::new();
        for ((root, name), members) in folders {
            if expired() {
                return Ok(());
            }
            let Ok(folder) = Folder::resolve_with_page(root, name, Some(&mut work.folders)) else {
                continue;
            };
            if folder.archived {
                // Use canonical paths so ZIP-to-7z aliases share one open file too.
                use std::collections::hash_map::Entry;
                let (_, version, reads) = match archives.entry(folder.path.clone()) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let Ok(file) = folder.open_archive() else {
                            continue;
                        };
                        let version = stamp(&file).ok();
                        entry.insert((file, version, Vec::new()))
                    }
                };
                for member in members {
                    let entry = version
                        .as_ref()
                        .map(|version| {
                            self.entry(Key {
                                path: folder.path.clone(),
                                member: Some(member.name.clone()),
                                version: version.clone(),
                                format: member.format,
                            })
                        })
                        .unwrap_or_default();
                    let Some(cached) = limits.lock(&entry) else {
                        work.in_flight.push((member.uid, entry.clone()));
                        continue;
                    };
                    if limits.needs_read(&cached) {
                        drop(cached);
                        reads.push((member, entry));
                    } else if let Some(data) = cached.result() {
                        emit(member.uid, data);
                    }
                }
            } else {
                for member in members {
                    if expired() {
                        return Ok(());
                    }
                    let Ok(input) = folder.open(member.name) else {
                        continue;
                    };
                    let entry = self.input_entry(&input, member.format);
                    let cached_hit = {
                        let Some(cached) = limits.lock(&entry) else {
                            work.in_flight.push((member.uid, entry.clone()));
                            continue;
                        };
                        (!limits.needs_read(&cached)).then(|| cached.result())
                    };
                    if let Some(hit) = cached_hit {
                        if let Some(data) = hit {
                            emit(member.uid, data);
                        }
                    } else {
                        loose_pending.push((member.uid, input, member.format, entry));
                    }
                }
            }
        }
        // All verified cache hits have been emitted before starting extraction.
        for (uid, input, format, entry) in loose_pending {
            if limits.stopped() {
                break;
            }
            let _permit = match acquire() {
                Ok(permit) => permit,
                Err(_) if limits.best_effort => break,
                Err(error) => return Err(error),
            };
            if limits.stopped() {
                break;
            }
            let Some(mut cached) = limits.lock(&entry) else {
                work.in_flight.push((uid, entry.clone()));
                continue;
            };
            if limits.needs_read(&cached) {
                *cached = Cached::from_read(preview(input, format, Some(self)));
            }
            if let Some(data) = cached.result() {
                emit(uid, data);
            }
        }
        let stopped = || limits.stopped();
        let mut pending: Vec<_> = archives
            .into_iter()
            .filter(|(_, (_, _, reads))| !reads.is_empty())
            .collect();
        if limits.best_effort {
            // A nested EPUB can require a full solid block to reach its OPF.
            // Publish inexpensive FB2 prefixes before spending that time.
            pending.sort_by_key(|(_, (_, _, reads))| {
                reads.iter().any(|(member, _)| member.format == "epub")
            });
        }
        let mut archives = pending.into_iter();
        let mut prepared = VecDeque::new();
        while let Some((path, (file, _, mut reads))) = archives.next() {
            let header = prepared.pop_front().flatten();
            if stopped() {
                break;
            }
            let _permit = match acquire() {
                Ok(permit) => permit,
                Err(_) if limits.best_effort => break,
                Err(error) => return Err(error),
            };
            if stopped() {
                break;
            }
            // Overlapping pages must acquire locks in the same order, once per entry.
            reads.sort_unstable_by_key(|(_, entry)| Arc::as_ptr(entry));
            let mut members = Vec::new();
            let mut slots = Vec::new();
            for group in reads.chunk_by(|a, b| Arc::ptr_eq(&a.1, &b.1)) {
                let (member, entry) = &group[0];
                let Some(slot) = limits.lock(entry) else {
                    work.in_flight
                        .extend(group.iter().map(|(book, entry)| (book.uid, entry.clone())));
                    continue;
                };
                if limits.needs_read(&slot) {
                    members.push((member.name.as_str(), member.format));
                    slots.push((group, slot));
                } else if let Some(data) = slot.result() {
                    for (book, _) in group {
                        emit(book.uid, data.clone());
                    }
                }
            }
            if members.is_empty() {
                continue;
            }
            // Only directories may overlap. Decode members serially to share
            // the scan budget and avoid contention for the PPMd decoder.
            let extract = || {
                crate::book_archive::visit_preview_members_limited(
                    &path,
                    file,
                    header,
                    &members,
                    work.scan_left.as_mut(),
                    &stopped,
                    |i, reader| {
                        let (group, slot) = &mut slots[i];
                        **slot = match reader {
                            Ok(member) => Cached::from_read(super::member_preview(
                                members[i].1,
                                member,
                                Some(self),
                                Some((&path, members[i].0, limits.best_effort)),
                            )),
                            Err(error) if error.decoder_busy() => {
                                work.busy_decoder
                                    .extend(group.iter().map(|(book, _)| book.uid));
                                Cached::Pending
                            }
                            Err(error) => Cached::failed(error),
                        };
                        if let Some(data) = slot.result() {
                            for (book, _) in group.iter() {
                                emit(book.uid, data.clone());
                            }
                        }
                    },
                )
            };
            let extraction = if prepared.is_empty() && !crate::book_archive::is_low_memory_mode() {
                std::thread::scope(|scope| {
                    // Bound both memory and outstanding I/O. Stop at the first
                    // gap so a header always belongs to the very next file.
                    let mut jobs = Vec::new();
                    for (next, (source, _, _)) in archives.as_slice().iter().take(2) {
                        if stopped()
                            || !next
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("7z"))
                        {
                            break;
                        }
                        let Some(spare) = try_spare() else { break };
                        let Ok(task) = std::thread::Builder::new().spawn_scoped(scope, || {
                            crate::book_archive::SevenZip::preview_header(source)
                        }) else {
                            break;
                        };
                        jobs.push((spare, task));
                    }
                    let result = extract();
                    for (_spare, task) in jobs {
                        prepared.push_back(task.join().ok().flatten());
                    }
                    result
                })
            } else {
                extract()
            };
            if let Err(error) = extraction {
                // The archive directory itself could not be opened.
                for (_, mut slot) in slots {
                    if limits.needs_read(&slot) {
                        *slot = Cached::failed(&error);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn cover_copy_releases_preview_lock_before_writing() -> Result<()> {
        struct Sink(Entry);
        impl Write for Sink {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                let slot = self.0.try_lock().expect("preview locked while copying FB2");
                assert!(matches!(*slot, Cached::Ready(_)));
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("book.fb2");
        fs::write(
            &path,
            r##"<FictionBook><description><title-info><coverpage><image href="#cover"/></coverpage></title-info></description><body/></FictionBook>"##,
        )?;
        let input = Input {
            file: fs::File::open(&path)?,
            path,
            member: None,
        };
        let cache = AnnotationCache::default();
        let mut output = Sink(cache.input_entry(&input, "fb2"));
        assert!(cache.extract_for_cover(input, &mut output, 65536)?);
        Ok(())
    }

    #[test]
    fn cover_probe_stops_early_and_replays_ambiguous_or_compressed_books() -> Result<()> {
        use std::io::Seek;
        let dir = tempfile::tempdir()?;
        let cache = AnnotationCache::default();
        let check = |name: &str, data: &[u8], need_book: bool| -> Result<()> {
            let path = dir.path().join(name);
            fs::write(&path, data)?;
            let file = fs::File::open(&path)?;
            let mut cursor = file.try_clone()?;
            let input = Input {
                file,
                path,
                member: None,
            };
            let mut output = Vec::new();
            assert_eq!(
                cache.extract_for_cover(input, &mut output, data.len() as u64)?,
                need_book
            );
            if need_book {
                assert_eq!(output, data);
            } else {
                assert!(output.is_empty());
                assert!(cursor.stream_position()? < data.len() as u64);
            }
            Ok(())
        };
        let body = "x".repeat(512 * 1024);
        let plain = format!(
            "<FictionBook><description><title-info><annotation>Text</annotation></title-info></description><body>{body}</body></FictionBook>"
        );
        check("absent.fb2", plain.as_bytes(), false)?;
        check(
            "broken.fb2",
            b"<FictionBook><description><title-info>",
            true,
        )?;
        let xml = format!(
            r##"<FictionBook><description><title-info><!-- </description> {body} --><coverpage><image href="#cover"/></coverpage></title-info></description><body/></FictionBook>"##
        );
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(xml.as_bytes())?;
        check("embedded.fb2", &gz.finish()?, true)?;
        Ok(())
    }

    #[test]
    fn retries_expire_and_do_not_hide_transient_failures() {
        use std::io::{Error, ErrorKind};
        assert!(!Cached::failed(&Failure::Missing).needs_read());
        assert!(Cached::RetryAfter(Instant::now()).needs_read());
        for error in [
            Failure::Limit,
            Failure::DecoderMemory {
                needed: 2,
                limit: 1,
            },
            Error::from(ErrorKind::TimedOut).into(),
            Error::from(ErrorKind::PermissionDenied).into(),
            zip::result::ZipError::Io(Error::from(ErrorKind::Interrupted)).into(),
        ] {
            assert!(Cached::failed(&error).needs_read());
        }
        assert!(
            !Cached::failed(&sevenz_rust2::Error::ChecksumVerificationFailed.into()).needs_read()
        );
    }

    #[test]
    fn decoder_pressure_only_backs_off_best_effort_lists() -> Result<()> {
        let limits = PagePreviewLimits {
            best_effort: true,
            ..Default::default()
        };
        let failure = || {
            Cached::failed(&Failure::DecoderMemory {
                needed: 256 * 1024,
                limit: 16 * 1024,
            })
        };
        assert!(!limits.needs_read(&failure()));
        assert!(limits.needs_read(&Cached::MemoryPressure(Instant::now())));
        assert!(PagePreviewLimits::default().needs_read(&failure()));
        assert!(limits.needs_read(&Cached::failed(&Failure::Limit)));
        let dir = tempfile::tempdir()?;
        let sources = [Source {
            kind: None,
            id: "local".into(),
            name: "Library".into(),
            inpx: PathBuf::new(),
            inpx_file: PathBuf::new(),
            lib_dir: dir.path().into(),
            index_dir: None,
            remote: false,
            enabled: true,
        }];
        let book: Book = serde_json::from_value(json!({
            "_uid":"1", "folder":"", "file":"sample", "ext":"fb2"
        }))?;
        let cache = AnnotationCache::default();
        let path = dir.path().join("sample.fb2");
        let write = |text: &str| {
            fs::write(
                &path,
                format!(
                    "<FictionBook><description><title-info><annotation><p>{text}</p></annotation></title-info></description></FictionBook>"
                ),
            )
        };
        write("preview")?;
        let entry = cache.input_entry(&open(&book, &sources)?, "fb2");
        *entry.lock().unwrap() = failure();
        let list = || {
            cache.read_page_limited::<()>(std::slice::from_ref(&book), &sources, &limits, || {
                panic!("a throttled or cached preview must not take a permit")
            })
        };
        assert!(list()?.is_empty());
        assert_eq!(
            cache.read_web("1", Some(&book), &sources)["bookPreview"]["annotation"],
            "preview"
        );
        assert_eq!(list()?["1"].annotation, "preview");
        *entry.lock().unwrap() = failure();
        write("new version")?;
        let updated =
            cache.read_page_limited(std::slice::from_ref(&book), &sources, &limits, || Ok(()))?;
        assert_eq!(updated["1"].annotation, "new version");
        Ok(())
    }

    #[test]
    fn retries_busy_reads_and_reuses_only_the_current_file_version() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let sources = [Source {
            kind: None,
            id: "local".into(),
            name: "Library".into(),
            inpx: PathBuf::new(),
            inpx_file: PathBuf::new(),
            lib_dir: dir.path().into(),
            index_dir: None,
            remote: false,
            enabled: true,
        }];
        let book: Book = serde_json::from_value(json!({
            "_uid":"1", "folder":"", "file":"sample", "ext":"fb2"
        }))?;
        let path = dir.path().join("sample.fb2");
        let cache = AnnotationCache::default();
        for text in ["first", "replacement", ""] {
            fs::write(
                &path,
                format!(
                    "<FictionBook><description><title-info><annotation><p>{text}</p></annotation></title-info></description></FictionBook>"
                ),
            )?;
            assert!(
                cache
                    .read(&book, &sources, || Err::<(), _>("busy".into()))
                    .is_err()
            );
            let expected = (!text.is_empty()).then(|| OpdsPreview {
                annotation: text.into(),
                published_year: None,
            });
            assert_eq!(cache.read(&book, &sources, || Ok(()))?, expected);
            assert_eq!(
                cache.read::<()>(&book, &sources, || panic!("cache hit took an archive slot"))?,
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn read_page_limited_respects_deadline_and_cancel_while_preserving_cache_hits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let sources = [Source {
            kind: None,
            id: "local".into(),
            name: "Library".into(),
            inpx: PathBuf::new(),
            inpx_file: PathBuf::new(),
            lib_dir: dir.path().into(),
            index_dir: None,
            remote: false,
            enabled: true,
        }];
        let mut books = Vec::new();
        for i in 1..=3 {
            fs::write(
                dir.path().join(format!("book{i}.fb2")),
                format!(
                    "<FictionBook><description><title-info><annotation><p>Text {i}</p></annotation></title-info></description></FictionBook>"
                ),
            )?;
            books.push(serde_json::from_value::<Book>(json!({
                "_uid": format!("u{i}"), "folder": "", "file": format!("book{i}"), "ext": "fb2"
            }))?);
        }
        let cache = AnnotationCache::default();
        // Warm only book 2 into the cache.
        assert_eq!(
            cache
                .read(&books[1], &sources, || Ok(()))?
                .unwrap()
                .annotation,
            "Text 2"
        );
        // Cancelled request still returns the warm cache hit and skips uncached reads.
        let cancelled = AtomicBool::new(true);
        let hits = cache.read_page_limited::<()>(
            &books,
            &sources,
            &PagePreviewLimits {
                deadline: None,
                solid_scan_limit: None,
                cancelled: Some(&cancelled),
                best_effort: true,
            },
            || panic!("cancelled read_page must not acquire archive permits"),
        )?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits["u2"].annotation, "Text 2");

        // Expired deadline + best_effort also returns cache hit and leaves unread books Pending.
        let expired = cache.read_page_limited::<()>(
            &books,
            &sources,
            &PagePreviewLimits {
                deadline: Some(Instant::now() - Duration::from_secs(1)),
                solid_scan_limit: None,
                cancelled: None,
                best_effort: true,
            },
            || panic!("expired deadline must not acquire archive permits"),
        )?;
        assert_eq!(expired.len(), 1);
        assert_eq!(expired["u2"].annotation, "Text 2");

        // A reader holds book 1, and no archive slot is free for book 3.
        // The list still gets book 2 without caching the other two as missing.
        let entry = cache.input_entry(&open(&books[0], &sources)?, "fb2");
        let reader = entry.lock().unwrap();
        let busy = cache.read_page_limited::<()>(
            &books,
            &sources,
            &PagePreviewLimits {
                best_effort: true,
                ..Default::default()
            },
            || Err("busy".into()),
        )?;
        drop(reader);
        assert_eq!(busy.len(), 1);
        assert_eq!(busy["u2"].annotation, "Text 2");

        // A refresh should pick up an overlapping preview once the first
        // owner finishes, without spending another archive slot on book 2.
        let warm = cache.input_entry(&open(&books[1], &sources)?, "fb2");
        let (ready, held) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let overlapping = std::thread::scope(|scope| {
            scope.spawn(move || {
                let _guard = warm.lock().unwrap();
                ready.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(3)).unwrap();
            });
            held.recv().unwrap();
            cache.read_page_limited::<()>(
                &books,
                &sources,
                &PagePreviewLimits {
                    deadline: Some(Instant::now() + Duration::from_secs(2)),
                    best_effort: true,
                    ..Default::default()
                },
                || {
                    release.send(()).unwrap();
                    Err("busy".into())
                },
            )
        })?;
        assert_eq!(overlapping, busy);

        // Subsequent normal read still reads the previously skipped books cleanly.
        let full = cache.read_page(&books, &sources, || Ok(()))?;
        assert_eq!(full.len(), 3);
        assert_eq!(full["u1"].annotation, "Text 1");
        assert_eq!(full["u3"].annotation, "Text 3");
        cancelled.store(false, Ordering::Relaxed);
        let mut emitted = 0;
        cache.visit_page_limited(
            &books,
            &sources,
            &PagePreviewLimits {
                cancelled: Some(&cancelled),
                best_effort: true,
                ..Default::default()
            },
            || Ok(()),
            |_, _| {
                emitted += 1;
                cancelled.store(true, Ordering::Relaxed);
            },
        )?;
        assert_eq!(emitted, 1);
        Ok(())
    }
}
