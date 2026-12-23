use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

mod solid_isbn;
thread_local! { static LARGE_USED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
pub(crate) fn take_large_use() -> bool {
    LARGE_USED.replace(false)
}
mod budget;
#[cfg(target_os = "linux")]
mod worker;
#[cfg(target_os = "linux")]
pub use worker::{DECODER_WORKER, decoder_worker, enable_decoder_worker};

use serde::Deserialize;
use sevenz_rust2::{Archive, BlockDecoder, Password};
use zip::ZipArchive;
use zip::result::ZipError;

use crate::Result;
use crate::book_metadata::{self, Format};
use crate::book_source::Folder;
use crate::file_stamp::{FileStamp, stamp};
use crate::framed_protocol::{Frames, complete, header};

const READER_BYTES: usize = 128 * 1024;
const SEVEN_ZIP_MEMORY_KIB: usize = 128 * 1024;
// In low-memory mode serialize any 7z decoder above 16 MiB through LARGE_DECODER
// so concurrent archive/cover reads never stack multiple large decoders in RAM.
const LOW_MEMORY_SEVEN_ZIP_KIB: usize = 16 * 1024;
// Flibusta uses PPMd with a 256 MiB model. Only one high-memory decoder
// may run at once, while ordinary archive reads remain independent.
pub(crate) const LARGE_DECODER_KIB: usize = 256 * 1024;
static LARGE_DECODER: Mutex<()> = Mutex::new(());

// This mutex is only a permit. A failed decoder leaves no shared state to repair.
fn try_decoder_permit(lock: &Mutex<()>) -> Option<MutexGuard<'_, ()>> {
    match lock.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(err)) => Some(err.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

pub(crate) fn decoder_available() -> bool {
    try_decoder_permit(&LARGE_DECODER).is_some()
}

static LOW_MEMORY_MODE: AtomicBool = AtomicBool::new(false);
// Exercise the real fallback with the tiny PPMd fixture, without changing
// other tests' thresholds or allocating hundreds of MiB in CI.
#[cfg(test)]
thread_local! {
    static BLOCK_LIMIT_KIB: std::cell::Cell<usize> = const { std::cell::Cell::new(SEVEN_ZIP_MEMORY_KIB) };
}
const ARCHIVES_PER_WORKER: usize = 4;
const MAX_SOLID_SCAN: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    source: PathBuf,
    name: Option<String>,
    legacy_zip_name: Option<String>,
    #[serde(flatten)]
    operation: Operation,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Operation {
    Inspect(Inspect),
    Extract(Extract),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Inspect {
    metadata: Format,
    limit: u64,
    #[serde(default)]
    isbn_only: bool,
}

#[derive(Deserialize)]
struct Extract {
    destination: PathBuf,
    limit: u64,
    prefix: u64,
}

#[derive(Debug)]
pub(crate) enum Failure {
    Unsupported,
    DecoderMemory { needed: usize, limit: usize },
    Missing,
    Limit,
    InvalidType,
    Other(Box<dyn std::error::Error>),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.message().1)
    }
}

impl std::error::Error for Failure {}

impl Failure {
    pub(crate) fn decoder_busy(&self) -> bool {
        matches!(self, Self::Other(error)
            if error.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock))
    }

    fn message(&self) -> (&'static str, String) {
        match self {
            Self::DecoderMemory { needed, limit } => (
                "INPX_ARCHIVE_UNSUPPORTED",
                format!(
                    "Серверу не хватило памяти для распаковки книги. Попробуйте позже или попросите администратора проверить подкачку (swap) и при необходимости перепаковать архив в LZMA2. Модель архива — {} МиБ, доступный лимит — {} МиБ.",
                    needed.div_ceil(1024),
                    limit / 1024
                ),
            ),
            Self::Unsupported => (
                "INPX_ARCHIVE_UNSUPPORTED",
                "Архив требует другого декодера".into(),
            ),
            Self::Missing => ("ENOENT", "Файл отсутствует в архиве".into()),
            Self::Limit => (
                "INPX_RESOURCE_OUTPUT_LIMIT",
                "Превышен размер извлечённого файла".into(),
            ),
            Self::InvalidType => (
                "INPX_ARCHIVE_ENTRY_TYPE",
                "Недопустимый тип записи архива".into(),
            ),
            Self::Other(error) => ("INPX_ARCHIVE_READ", error.to_string()),
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::OutOfMemory {
            return Self::DecoderMemory {
                needed: LARGE_DECODER_KIB,
                limit: budget::available_kib(),
            };
        }
        Self::Other(error.into())
    }
}

impl From<ZipError> for Failure {
    fn from(error: ZipError) -> Self {
        match error {
            ZipError::UnsupportedArchive(_) | ZipError::CompressionMethodNotSupported(_) => {
                Self::Unsupported
            }
            ZipError::FileNotFound => Self::Missing,
            _ => Self::Other(error.into()),
        }
    }
}

impl From<sevenz_rust2::Error> for Failure {
    fn from(error: sevenz_rust2::Error) -> Self {
        use sevenz_rust2::Error::*;
        match error {
            Io(e, _) | MaybeBadPassword(e) if e.kind() == io::ErrorKind::OutOfMemory => {
                Self::from(e)
            }
            ExternalUnsupported
            | Unsupported(_)
            | UnsupportedVersion { .. }
            | UnsupportedCompressionMethod(_)
            | PasswordRequired => Self::Unsupported,
            MaxMemLimited { actaul_kb, max_kb } => Self::DecoderMemory {
                needed: actaul_kb,
                limit: max_kb,
            },
            FileNotFound => Self::Missing,
            _ => Self::Other(error.into()),
        }
    }
}

type Extraction<T> = std::result::Result<T, Failure>;

pub(crate) fn extract_input(
    input: crate::book_source::Input,
    output: &mut impl Write,
    limit: u64,
) -> Extraction<()> {
    #[cfg(target_os = "linux")]
    if worker::enabled(&input) {
        return worker::extract(input, output, limit);
    }
    extract_if(input, output, limit, |_| true).map(|_| ())
}

// Inspect the beginning of a member without reopening a solid block if the
// caller then needs the full book. Only bytes consumed by inspect are replayed.
pub(crate) fn extract_if(
    input: crate::book_source::Input,
    output: &mut impl Write,
    limit: u64,
    mut inspect: impl FnMut(&mut dyn Read) -> bool,
) -> Extraction<bool> {
    struct Prefix<'a> {
        reader: &'a mut dyn Read,
        bytes: Vec<u8>,
    }
    impl Read for Prefix<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.reader.read(buf)?;
            self.bytes.extend_from_slice(&buf[..n]);
            Ok(n)
        }
    }
    let mut copy = |declared: u64, reader: &mut dyn Read| {
        if declared > limit {
            return Err(Failure::Limit);
        }
        let mut prefix = Prefix {
            reader,
            bytes: Vec::new(),
        };
        if !inspect(&mut prefix) {
            return Ok(false);
        }
        let full = prefix.bytes.as_slice().chain(prefix.reader);
        if io::copy(&mut full.take(declared.saturating_add(1)), output)? != declared {
            return Err(io::Error::other("Размер файла книги изменился при извлечении").into());
        }
        Ok(true)
    };
    let crate::book_source::Input { file, path, member } = input;
    if let Some(member) = member {
        read_member(&path, file, &member, copy)
    } else {
        let declared = file.metadata()?.len();
        copy(declared, &mut BufReader::with_capacity(READER_BYTES, file))
    }
}

pub(crate) fn read_member<T>(
    path: &Path,
    file: File,
    member: &str,
    process: impl FnMut(u64, &mut dyn Read) -> Extraction<T>,
) -> Extraction<T> {
    let legacy = legacy_zip_name(member);
    ArchiveReader::open(path, file)?
        .directory
        .read(member, legacy.as_deref(), process)
}

static LOW_MEMORY_TEMP_DIR: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// In low-memory mode, spill staged EPUBs for previews and ISBN indexing to disk
/// (such as `<data-dir>/tmp`) instead of the system `TMPDIR`, which is often `tmpfs`.
pub fn set_low_memory_temp_dir(directory: Option<PathBuf>) {
    LOW_MEMORY_MODE.store(directory.is_some(), Ordering::Relaxed);
    *LOW_MEMORY_TEMP_DIR
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = directory;
}

pub fn is_low_memory_mode() -> bool {
    LOW_MEMORY_MODE.load(Ordering::Relaxed)
}

pub(crate) fn low_memory_temp_dir() -> Option<PathBuf> {
    LOW_MEMORY_TEMP_DIR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

// The inner EPUB decoder can allocate the full 256 MiB model. Call only after
// the outer archive has been extracted and before opening any sidecars.
pub(crate) fn with_large_decoder<T>(read: impl FnOnce(usize) -> Result<T>) -> Result<T> {
    bounded_decoder(false, read)
}

fn bounded_decoder<T, E: From<Failure>>(
    optional: bool,
    read: impl FnOnce(usize) -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    let result = {
        let _guard = if optional {
            try_decoder_permit(&LARGE_DECODER)
                .ok_or_else(|| Failure::from(io::Error::from(io::ErrorKind::WouldBlock)))?
        } else {
            LARGE_DECODER.lock().unwrap_or_else(|e| e.into_inner())
        };
        let mut cap = budget::available_kib();
        if optional {
            cap = cap.min(initial_seven_zip_memory_kib());
        } else if cap < LARGE_DECODER_KIB {
            crate::standalone_catalogue::collect_unused_memory();
            cap = budget::available_kib();
        }
        let (result, exhausted) = ppmd_rust::with_ppmd_budget(cap as u64 * 1024, || read(cap));
        if exhausted {
            Err(Failure::DecoderMemory {
                needed: LARGE_DECODER_KIB,
                limit: cap,
            }
            .into())
        } else {
            result
        }
    };
    // Collect on the thread that owned the large model. The idle task runs
    // on a different worker and cannot purge this worker's mimalloc heap.
    crate::standalone_catalogue::collect_unused_memory();
    result
}

fn initial_seven_zip_memory_kib() -> usize {
    #[cfg(test)]
    {
        let limit = BLOCK_LIMIT_KIB.get();
        if limit != SEVEN_ZIP_MEMORY_KIB {
            return limit;
        }
    }
    if LOW_MEMORY_MODE.load(Ordering::Relaxed) {
        LOW_MEMORY_SEVEN_ZIP_KIB
    } else {
        SEVEN_ZIP_MEMORY_KIB
    }
}

pub(crate) type StagedEpub = tempfile::SpooledTempFile;

pub(crate) enum PreviewMember<'a> {
    Stream(u64, &'a mut dyn Read),
    Epub(StagedEpub),
}

fn stage_epub(size: u64, reader: &mut dyn Read, memory: usize) -> Extraction<StagedEpub> {
    if size > crate::book_preview::EPUB_BYTES {
        return Err(Failure::Limit);
    }
    stage_epub_file(size, reader, memory)
}

// ISBN extraction validates its own size limit before visiting the block.
fn stage_epub_file(size: u64, reader: &mut dyn Read, memory: usize) -> Extraction<StagedEpub> {
    // Take one snapshot of the live setting, including the directory.
    let temp_dir = low_memory_temp_dir();
    stage_epub_in(size, reader, memory, temp_dir.as_deref())
}

fn stage_epub_in(
    size: u64,
    reader: &mut dyn Read,
    memory: usize,
    low_memory_dir: Option<&Path>,
) -> Extraction<StagedEpub> {
    let mut file = match low_memory_dir {
        Some(dir) => {
            let memory = memory.min(1024 * 1024);
            let mut file = tempfile::spooled_tempfile_in(memory, dir);
            if size > memory as u64 {
                // Start on disk instead of allocating and copying the first MiB.
                fs::create_dir_all(dir)?;
                file.roll()?;
            }
            file
        }
        None => match crate::scratch::custom() {
            Some(dir) => tempfile::spooled_tempfile_in(memory, dir),
            None => tempfile::spooled_tempfile(memory),
        },
    };
    if io::copy(&mut reader.take(size.saturating_add(1)), &mut file)? != size {
        return Err(io::Error::other("Неверный размер EPUB").into());
    }
    file.rewind()?;
    Ok(file)
}

pub(crate) fn preview_epub(path: &Path, file: File, name: &str) -> Extraction<StagedEpub> {
    let mut directory = input_directory(path, file)?;
    let memory = match directory {
        Directory::SevenZip(..) => 1024 * 1024,
        Directory::Zip(..) => crate::book_preview::EPUB_BYTES as usize,
    };
    directory.read(name, legacy_zip_name(name).as_deref(), |size, reader| {
        stage_epub(size, reader, memory)
    })
}

// Keep the decoder permit and walk each requested solid block once, even
// when the page is in a different order or mixes FB2 and EPUB files.
#[allow(dead_code)]
pub(crate) fn visit_preview_members(
    path: &Path,
    file: File,
    members: &[(&str, &str)],
    visit: impl FnMut(usize, std::result::Result<PreviewMember<'_>, &Failure>),
) -> Extraction<()> {
    visit_preview_members_limited(path, file, None, members, None, &|| false, visit)
}

pub(crate) fn visit_preview_members_limited(
    path: &Path,
    file: File,
    prepared: Option<SevenZip>,
    members: &[(&str, &str)],
    solid_scan_left: Option<&mut u64>,
    should_stop: &dyn Fn() -> bool,
    visit: impl FnMut(usize, std::result::Result<PreviewMember<'_>, &Failure>),
) -> Extraction<()> {
    if should_stop() {
        return Ok(());
    }
    // A list reads a directory and usually just a few compressed KiB per
    // member. Avoid 128 KiB of read-ahead on each seek and the initial
    // signature read for .7z (Archive::read validates it again).
    let mut source = BufReader::with_capacity(8192, file);
    let mut directory = if let Some(header) = prepared {
        Directory::SevenZip(source, Arc::new(header))
    } else {
        let seven_zip = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("7z"))
            || source.fill_buf()?.starts_with(b"7\x7a\xbc\xaf\x27\x1c");
        Directory::open(source, seven_zip)?
    };
    visit_members(&mut directory, members, solid_scan_left, should_stop, visit)
}

/// Read each solid block just once. Keep only the current illustration in RAM.
pub(crate) fn visit_images(
    path: &Path,
    file: File,
    names: &[String],
    limit: u64,
    write: impl FnMut(usize, Vec<u8>) -> Result<()>,
) -> Result<()> {
    // Missing or damaged optional image archives must not hide the book.
    let Ok(mut directory) = input_directory(path, file) else {
        return Ok(());
    };
    visit_image_entries(&mut directory, names, limit, write)
}

pub(crate) fn visit_image_entries(
    directory: &mut Directory<impl Read + Seek>,
    names: &[String],
    limit: u64,
    mut write: impl FnMut(usize, Vec<u8>) -> Result<()>,
) -> Result<()> {
    let members: Vec<_> = names.iter().map(|name| (name.as_str(), "image")).collect();
    let failed = std::cell::Cell::new(false);
    let mut result = Ok(());
    visit_members(
        directory,
        &members,
        None,
        &|| failed.get(),
        |index, entry| {
            let Ok(PreviewMember::Stream(size, reader)) = entry else {
                return;
            };
            if size == 0 || size > limit {
                return;
            }
            let mut bytes = Vec::new();
            if reader.take(size + 1).read_to_end(&mut bytes).is_ok() && bytes.len() as u64 == size {
                result = write(index, bytes);
                failed.set(result.is_err());
            }
        },
    )?;
    result
}

fn visit_members(
    directory: &mut Directory<impl Read + Seek>,
    members: &[(&str, &str)],
    mut solid_scan_left: Option<&mut u64>,
    should_stop: &dyn Fn() -> bool,
    mut visit: impl FnMut(usize, std::result::Result<PreviewMember<'_>, &Failure>),
) -> Extraction<()> {
    let Directory::SevenZip(source, seven) = directory else {
        for (i, &(name, kind)) in members.iter().enumerate() {
            if should_stop() {
                break;
            }
            let legacy = legacy_zip_name(name);
            let mut read = |key: &str| {
                // Release any outer ZIP PPMd permit before decoding a nested EPUB.
                let optional = solid_scan_left.is_some();
                if kind == "epub" {
                    let file =
                        directory.read_mode(key, legacy.as_deref(), optional, |size, reader| {
                            stage_epub(size, reader, crate::book_preview::EPUB_BYTES as usize)
                        })?;
                    visit(i, Ok(PreviewMember::Epub(file)));
                    Ok(())
                } else {
                    directory.read_mode(key, legacy.as_deref(), optional, |size, reader| {
                        visit(i, Ok(PreviewMember::Stream(size, reader)));
                        Ok(())
                    })
                }
            };
            let result = match read(name) {
                Err(Failure::Missing) if kind == "image" && name.contains('/') => {
                    read(&name.replace('/', "\\"))
                }
                other => other,
            };
            if let Err(error) = result {
                visit(i, Err(&error));
            }
        }
        return Ok(());
    };
    let mut blocks = std::collections::BTreeMap::<usize, HashMap<usize, usize>>::new();
    for (i, &(name, _)) in members.iter().enumerate() {
        let Some(&index) = seven.names.get(&name.replace('\\', "/")) else {
            visit(i, Err(&Failure::Missing));
            continue;
        };
        let entry = &seven.archive.files[index];
        if regular_7z(entry)
            && entry.has_stream
            && let Some(block) = seven.archive.stream_map.file_block_index[index]
        {
            blocks.entry(block).or_default().insert(index, i);
        } else {
            visit(i, Err(&Failure::InvalidType));
        }
    }
    for (block, mut targets) in blocks {
        if should_stop() {
            break;
        }
        let memory = if targets.len() == 1 { 1024 * 1024 } else { 0 };
        let mut epubs = Vec::new();
        let mut block_left = MAX_SOLID_SCAN;
        let preview_cap = solid_scan_left.is_some().then(|| {
            // PPMd order 32 in FLibrary's annotation index needs more than
            // 16 MiB even for a 240 KiB XML file. Only allow this for the
            // single, bounded auxiliary member, never for a list of books.
            if matches!(members, [(_, "annotation")]) {
                initial_seven_zip_memory_kib().max(32 * 1024)
            } else {
                initial_seven_zip_memory_kib()
            }
        });
        let remaining = solid_scan_left.as_deref_mut().unwrap_or(&mut block_left);
        // A corrupt block should not hide annotations in independent blocks.
        let result = seven.visit_block(source, block, preview_cap, |index, entry, reader, _| {
            if should_stop() {
                return Ok(false);
            }
            if let Some(i) = targets.remove(&index) {
                if members[i].1 == "epub" {
                    // The EPUB container may require the same decoder permit.
                    // Spill the batch instead of retaining a whole shelf in RAM.
                    epubs.push((i, stage_epub(entry.size, reader, memory)));
                } else {
                    visit(i, Ok(PreviewMember::Stream(entry.size, reader)));
                }
            }
            // Only continuing to another entry requires inflating the entire
            // current one. Share that cost across all solid blocks on the page.
            if targets.is_empty() || should_stop() || entry.size > *remaining {
                return Ok(false);
            }
            *remaining -= entry.size;
            Ok(true)
        });
        for (i, epub) in epubs {
            if should_stop() {
                return Ok(());
            }
            match epub {
                Ok(file) => visit(i, Ok(PreviewMember::Epub(file))),
                Err(error) => visit(i, Err(&error)),
            }
        }
        if let Err(error) = result {
            // Report only unread entries of this block. A scan limit is not a read error.
            for i in targets.into_values() {
                visit(i, Err(&error));
            }
        }
    }
    Ok(())
}

pub(crate) fn metadata_input(
    input: crate::book_source::Input,
    format: Format,
    limit: u64,
) -> Extraction<serde_json::Value> {
    let crate::book_source::Input { file, path, member } = input;
    if let Some(member) = member {
        let legacy = legacy_zip_name(&member);
        ArchiveReader::open(&path, file)?.directory.metadata(
            &member,
            legacy.as_deref(),
            format,
            limit,
            false,
        )
    } else if format == Format::Epub {
        book_metadata::read_epub(BufReader::with_capacity(READER_BYTES, file), false)
    } else {
        book_metadata::read_fb2(BufReader::with_capacity(READER_BYTES, file), limit, false)
    }
}

#[derive(Default)]
struct ArchiveCache(VecDeque<CachedArchive>);

#[derive(Default)]
pub(crate) struct IsbnReader {
    archives: ArchiveCache,
    solid: Option<solid_isbn::Cursor>,
}

type IsbnBlock<'a> = (usize, HashMap<usize, Vec<&'a IsbnMember>>);

pub(crate) struct IsbnMember {
    pub row: usize,
    pub name: String,
    pub format: Format,
}

#[derive(Default)]
pub(crate) struct AuditArchive(ArchiveCache);

impl AuditArchive {
    pub(crate) fn check<T>(
        &mut self,
        input: crate::book_source::Input,
        deep: bool,
        mut process: impl FnMut(u64, &mut dyn Read) -> Extraction<T>,
    ) -> Extraction<Option<T>> {
        let crate::book_source::Input { file, path, member } = input;
        let Some(member) = member else {
            return if deep {
                let size = file.metadata()?.len();
                process(size, &mut BufReader::new(file)).map(Some)
            } else {
                Ok(None)
            };
        };
        let archive = self.0.open(&path, file)?;
        let legacy = legacy_zip_name(&member);
        let result = if deep {
            archive
                .directory
                .read(&member, legacy.as_deref(), process)
                .map(Some)
        } else {
            archive
                .directory
                .check_member(&member, legacy.as_deref())
                .map(|()| None)
        };
        archive.source.detach();
        result
    }
}

impl IsbnMember {
    fn loose(&self, folder: &Folder, limit: u64) -> Extraction<Vec<String>> {
        let file = folder.open(self.name.clone())?.file;
        let size = file.metadata()?.len();
        if size > limit {
            return Err(Failure::Limit);
        }
        let mut reader = BufReader::with_capacity(READER_BYTES, file);
        let data = if self.format == Format::Epub {
            book_metadata::read_epub(reader, true)?
        } else {
            book_metadata::read_stream(&self.format, size, &mut reader, limit, true)?
        };
        serde_json::from_value(data).map_err(|e| Failure::Other(e.into()))
    }
}

impl Format {
    fn isbn_numbers(self, size: u64, reader: &mut dyn Read, limit: u64) -> Extraction<Vec<String>> {
        let raw = book_metadata::read_stream(&self, size, reader, limit, true)?;
        serde_json::from_value(raw).map_err(|e| Failure::Other(e.into()))
    }
}

impl IsbnReader {
    pub(crate) fn read_group<P>(
        &mut self,
        folder: &Folder,
        members: &[IsbnMember],
        limit: u64,
        cancel: &Arc<AtomicBool>,
        spare_workers: &impl Fn(usize) -> Vec<P>,
        mut found: impl FnMut(usize, Vec<String>),
    ) -> Extraction<()> {
        let cancelled = &|| cancel.load(Ordering::Acquire);
        // Each EPUB may need a full book buffer; reserve parallel readers for FB2.
        let reserve = |units: usize| {
            let extra = members.len().div_ceil(8).min(units).saturating_sub(1);
            if extra > 0 && members.iter().all(|m| m.format == Format::Fb2) {
                spare_workers(extra)
            } else {
                Vec::new()
            }
        };
        if !folder.archived {
            self.solid = None;
            let permits = reserve(members.len());
            let read = |chunk: &[IsbnMember], found: &mut IsbnFound<'_>| {
                for member in chunk {
                    if cancelled() {
                        break;
                    }
                    if let Ok(numbers) = member.loose(folder, limit) {
                        found(member.row, numbers);
                    }
                }
            };
            isbn_chunks(
                members,
                vec![(); permits.len()],
                read,
                |(), chunk, found| read(chunk, found),
                &mut found,
            );
            return Ok(());
        }
        let archive = self.archives.open(&folder.path, folder.open_archive()?)?;
        match &mut archive.directory {
            Directory::SevenZip(source, seven) => {
                // All members of a solid block must stay on the same decoder.
                let blocks = seven.isbn_blocks(members, limit, &mut found);
                if let [block] = blocks.as_slice()
                    && solid_isbn::read(
                        &mut self.solid,
                        seven,
                        block,
                        limit,
                        cancel,
                        || source.independent_readers(folder, 1).pop(),
                        &mut found,
                    )
                {
                    archive.source.detach();
                    return Ok(());
                }
                self.solid = None;
                let permits = reserve(blocks.len());
                let readers = source.independent_readers(folder, permits.len());
                let seven = seven.as_ref();
                isbn_chunks(
                    &blocks,
                    readers,
                    |chunk, found| seven.read_isbn_blocks(source, chunk, limit, cancelled, found),
                    |mut reader, chunk, found| {
                        seven.read_isbn_blocks(&mut reader, chunk, limit, cancelled, found)
                    },
                    &mut found,
                );
            }
            Directory::Zip(zip, _) => {
                self.solid = None;
                let permits = reserve(members.len());
                let metadata = zip.metadata();
                let readers = archive
                    .source
                    .independent_readers(folder, permits.len())
                    .into_iter()
                    .map(|input| {
                        // independent_readers verifies each open handle against the
                        // same file stamp that ArchiveCache uses for this directory.
                        let zip = unsafe {
                            ZipArchive::unsafe_new_with_metadata(input, metadata.clone())
                        };
                        Directory::Zip(zip, None)
                    })
                    .collect();
                isbn_chunks(
                    members,
                    readers,
                    |chunk, found| {
                        archive
                            .directory
                            .read_zip_isbns(chunk, limit, cancelled, found)
                    },
                    |mut directory, chunk, found| {
                        directory.read_zip_isbns(chunk, limit, cancelled, found)
                    },
                    &mut found,
                );
            }
        }
        archive.source.detach();
        Ok(())
    }
}

type IsbnFound<'a> = dyn FnMut(usize, Vec<String>) + 'a;

// The calling thread owns its cached archive directory. Helpers return results by
// catalogue row so only the caller publishes progress and ordered checkpoints.
fn isbn_chunks<T: Sync, R: Send>(
    items: &[T],
    readers: Vec<R>,
    mut primary: impl FnMut(&[T], &mut IsbnFound<'_>),
    read: impl Fn(R, &[T], &mut IsbnFound<'_>) + Sync,
    found: &mut IsbnFound<'_>,
) {
    if readers.is_empty() || items.is_empty() {
        primary(items, found);
        return;
    }
    let size = items.len().div_ceil(readers.len() + 1);
    let (first, rest) = items.split_at(size);
    let read = &read;
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for (reader, chunk) in readers.into_iter().zip(rest.chunks(size)) {
            let job = std::thread::Builder::new().spawn_scoped(scope, move || {
                let mut result = Vec::with_capacity(chunk.len());
                read(reader, chunk, &mut |i, numbers| result.push((i, numbers)));
                result
            });
            match job {
                Ok(job) => jobs.push(job),
                Err(_) => primary(chunk, found),
            }
        }
        primary(first, found);
        for job in jobs {
            for (row, numbers) in job.join().expect("ISBN worker") {
                found(row, numbers);
            }
        }
    });
}

struct CachedArchive {
    path: PathBuf,
    stamp: FileStamp,
    reader: ArchiveReader,
}

struct ArchiveReader {
    source: ArchiveFile,
    directory: Directory<ArchiveFile>,
}

pub(crate) enum Directory<R: Read + Seek> {
    Zip(ZipArchive<R>, Option<HashMap<String, usize>>),
    SevenZip(R, Arc<SevenZip>),
}

pub(crate) struct SevenZip {
    archive: Archive,
    names: HashMap<String, usize>,
    password: Password,
}

// Keep ZIP directory offsets across requests while releasing the OS handle
// after each read, so another process can replace the archive on Windows.
#[derive(Clone)]
struct ArchiveFile(Rc<RefCell<Option<BufReader<File>>>>);

impl ArchiveFile {
    fn use_reader<T>(
        &self,
        operation: impl FnOnce(&mut BufReader<File>) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut reader = self.0.borrow_mut();
        operation(
            reader
                .as_mut()
                .ok_or_else(|| io::Error::other("Архив закрыт"))?,
        )
    }

    // A cloned file descriptor shares a seek position. Open independent handles
    // and verify that none points to a replacement of the indexed archive.
    fn independent_readers(&self, folder: &Folder, count: usize) -> Vec<BufReader<File>> {
        let mut readers = Vec::with_capacity(count);
        if count > 0
            && let Ok(original) = self.use_reader(|r| stamp(r.get_ref()))
        {
            for _ in 0..count {
                let Ok(file) = folder.open_archive() else {
                    break;
                };
                if stamp(&file).ok().as_ref() != Some(&original) {
                    break;
                }
                readers.push(BufReader::with_capacity(READER_BYTES, file));
            }
        }
        readers
    }

    fn attach(&self, file: File) {
        self.0
            .replace(Some(BufReader::with_capacity(READER_BYTES, file)));
    }

    fn detach(&self) {
        self.0.take();
    }
}

impl Read for ArchiveFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.use_reader(|reader| reader.read(buffer))
    }
}

impl Seek for ArchiveFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.use_reader(|reader| reader.seek(position))
    }
}

pub fn serve(mut input: impl BufRead, mut output: impl Write) -> Result<()> {
    let mut archives = ArchiveCache(VecDeque::new());
    while let Some(request) = header::<Request>(&mut input)? {
        match run(&mut archives, &request) {
            Ok(result) => {
                if let Some(result) = result {
                    Frames(&mut output).write_all(&serde_json::to_vec(&result)?)?;
                }
                complete(&mut output, None, None)?;
            }
            Err(error) => {
                let (code, message) = error.message();
                complete(&mut output, Some(message), Some(code))?;
            }
        }
    }
    Ok(())
}

fn run(cache: &mut ArchiveCache, request: &Request) -> Extraction<Option<serde_json::Value>> {
    let process = |size: u64, reader: &mut dyn Read| match &request.operation {
        Operation::Extract(extract) => {
            if extract.limit != 0 && extract.prefix > extract.limit {
                return Err(Failure::Limit);
            }
            extract.write_output(size, reader)?;
            Ok(None)
        }
        Operation::Inspect(settings) => book_metadata::read_stream(
            &settings.metadata,
            size,
            reader,
            settings.limit,
            settings.isbn_only,
        )
        .map(Some),
    };
    let mut file = File::open(&request.source)?;
    if let Some(name) = &request.name {
        let archive = cache.open(&request.source, file)?;
        let legacy = request.legacy_zip_name.as_deref();
        let result = match &request.operation {
            Operation::Inspect(s) => archive
                .directory
                .metadata(name, legacy, s.metadata, s.limit, s.isbn_only)
                .map(Some),
            Operation::Extract(_) => archive.directory.read(name, legacy, process),
        };
        archive.source.detach();
        result
    } else {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(Failure::InvalidType);
        }
        if let Operation::Inspect(settings) = &request.operation {
            match settings.metadata {
                Format::Epub => {
                    if settings.isbn_only && metadata.len() > settings.limit {
                        return Err(Failure::Limit);
                    }
                    return book_metadata::read_epub(
                        BufReader::with_capacity(READER_BYTES, file),
                        settings.isbn_only,
                    )
                    .map(Some);
                }
                Format::FolderFb2 => return process(metadata.len(), &mut file),
                Format::Fb2 => {}
            }
        }
        process(
            metadata.len(),
            &mut BufReader::with_capacity(READER_BYTES, file),
        )
    }
}

impl ArchiveCache {
    fn open(&mut self, path: &Path, file: File) -> Extraction<&mut ArchiveReader> {
        let stamp = stamp(&file)?;
        let old = self
            .0
            .iter()
            .position(|entry| entry.path == path)
            .and_then(|index| self.0.remove(index));
        let entry = match old {
            Some(entry) if entry.stamp == stamp => {
                entry.reader.source.attach(file);
                entry
            }
            _ => CachedArchive {
                path: path.to_owned(),
                stamp,
                reader: ArchiveReader::open(path, file)?,
            },
        };
        if self.0.len() >= ARCHIVES_PER_WORKER {
            self.0.pop_back();
        }
        self.0.push_front(entry);
        Ok(&mut self.0.front_mut().expect("opened archive").reader)
    }
}

impl ArchiveReader {
    fn open(path: &Path, file: File) -> Extraction<Self> {
        let source = ArchiveFile(Rc::new(RefCell::new(None)));
        source.attach(file);
        let seven_zip = source
            .use_reader(|reader| Ok(reader.fill_buf()?.starts_with(b"7\x7a\xbc\xaf\x27\x1c")))?
            || path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("7z"));
        let directory = Directory::open(source.clone(), seven_zip)?;
        Ok(Self { source, directory })
    }
}

fn legacy_zip_name(name: &str) -> Option<String> {
    if name.is_ascii() {
        return None;
    }
    // ZIP exposes unflagged names as CP437. Russian archives often store CP866 bytes.
    const CP437_HIGH: [char; 128] = [
        'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ',
        'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú',
        'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡',
        '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟',
        '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘',
        '┌', '█', '▄', '▌', '▐', '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ',
        '∞', 'φ', 'ε', '∩', '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²',
        '■', '\u{a0}',
    ];
    let (bytes, _, unmappable) = encoding_rs::IBM866.encode(name);
    (!unmappable).then(|| {
        bytes
            .iter()
            .map(|&b| {
                if b < 128 {
                    char::from(b)
                } else {
                    CP437_HIGH[usize::from(b - 128)]
                }
            })
            .collect()
    })
}

fn zip_member_index<R: Read + Seek>(
    archive: &ZipArchive<R>,
    decoded: &mut Option<HashMap<String, usize>>,
    name: &str,
    alternate: Option<&str>,
) -> Option<usize> {
    archive.index_for_name(name).or_else(|| {
        if name.is_ascii() {
            return None;
        }
        // index_for_name compares raw UTF-8 bytes. Build the decoded-name index once,
        // from the central directory only, when a legacy lookup is actually needed.
        let index = decoded.get_or_insert_with(|| {
            let mut index = HashMap::new();
            for (i, display) in archive.file_names().enumerate() {
                if let Ok(display) = display
                    && !display.is_ascii()
                {
                    index.entry(display.into_owned()).or_insert(i);
                }
            }
            index
        });
        index
            .get(name)
            .or_else(|| alternate.and_then(|alias| index.get(alias)))
            .copied()
    })
}

impl<R: Read + Seek> Directory<R> {
    // Never inflate a solid 7z block just to lay out an illustration.
    pub(crate) fn image_header(&mut self, name: &str) -> Option<Vec<u8>> {
        if !matches!(self, Self::Zip(..)) {
            return None;
        }
        let legacy = legacy_zip_name(name);
        let mut read = |key: &str| {
            self.read(key, legacy.as_deref(), |_, reader| {
                let mut prefix = Vec::new();
                reader.take(256).read_to_end(&mut prefix)?;
                Ok(prefix)
            })
        };
        match read(name) {
            Err(Failure::Missing) => read(&name.replace('/', "\\")).ok(),
            result => result.ok(),
        }
    }

    // A card only needs the central directory. Opening each individual member
    // here would turn a metadata request into hundreds of seeks on a NAS.
    pub(crate) fn has_image(&mut self, name: &str) -> bool {
        match self {
            Self::Zip(zip, decoded) => {
                let legacy = legacy_zip_name(name);
                zip_member_index(zip, decoded, name, legacy.as_deref()).is_some()
                    || zip_member_index(zip, decoded, &name.replace('/', "\\"), legacy.as_deref())
                        .is_some()
            }
            Self::SevenZip(_, seven) => seven.names.get(name).is_some_and(|&index| {
                let entry = &seven.archive.files[index];
                regular_7z(entry) && entry.has_stream
            }),
        }
    }

    fn check_member(&mut self, member: &str, legacy: Option<&str>) -> Extraction<()> {
        let regular = match self {
            Self::Zip(archive, decoded) => {
                let index =
                    zip_member_index(archive, decoded, member, legacy).ok_or(Failure::Missing)?;
                let entry = archive.by_index_raw(index)?;
                !entry.is_dir() && !entry.is_symlink()
            }
            Self::SevenZip(_, archive) => {
                let name = member.replace('\\', "/");
                let index = *archive.names.get(&name).ok_or(Failure::Missing)?;
                regular_7z(&archive.archive.files[index])
            }
        };
        if regular {
            Ok(())
        } else {
            Err(Failure::InvalidType)
        }
    }

    pub(crate) fn open(mut source: R, seven_zip: bool) -> Extraction<Self> {
        if seven_zip {
            let directory = SevenZip::open(&mut source)?;
            return Ok(Self::SevenZip(source, Arc::new(directory)));
        }
        Ok(Self::Zip(ZipArchive::new(source)?, None))
    }

    pub(crate) fn find_file(&mut self, predicate: impl Fn(&str) -> bool) -> Option<String> {
        match self {
            Self::Zip(zip, _) => (0..zip.len()).find_map(|index| {
                let entry = zip.by_index_raw(index).ok()?;
                let name = entry.name().ok()?;
                (!entry.is_dir() && !entry.is_symlink() && predicate(&name))
                    .then(|| name.into_owned())
            }),
            Self::SevenZip(_, archive) => archive
                .archive
                .files
                .iter()
                .find(|entry| regular_7z(entry) && predicate(&entry.name))
                .map(|entry| entry.name.clone()),
        }
    }

    fn read_zip_isbns(
        &mut self,
        members: &[IsbnMember],
        limit: u64,
        cancelled: &impl Fn() -> bool,
        found: &mut IsbnFound<'_>,
    ) {
        for member in members {
            if cancelled() {
                break;
            }
            let legacy = legacy_zip_name(&member.name);
            let numbers = if member.format == Format::Epub {
                self.metadata(&member.name, legacy.as_deref(), member.format, limit, true)
                    .and_then(|v| serde_json::from_value(v).map_err(|e| Failure::Other(e.into())))
            } else {
                self.read(&member.name, legacy.as_deref(), |size, reader| {
                    member.format.isbn_numbers(size, reader, limit)
                })
            };
            if let Ok(numbers) = numbers {
                found(member.row, numbers);
            }
        }
    }

    fn metadata(
        &mut self,
        name: &str,
        legacy: Option<&str>,
        format: Format,
        limit: u64,
        isbn_only: bool,
    ) -> Extraction<serde_json::Value> {
        if format == Format::Epub {
            let bytes = self.read(name, legacy, |size, reader| {
                if size > limit && !isbn_only {
                    return Err(Failure::Unsupported);
                }
                book_metadata::bounded(size, limit, reader)
            })?;
            return book_metadata::read_epub(Cursor::new(bytes), isbn_only);
        }
        self.read(name, legacy, |size, reader| {
            book_metadata::read_stream(&format, size, reader, limit, isbn_only)
        })
    }

    pub(crate) fn read<T>(
        &mut self,
        name: &str,
        legacy_name: Option<&str>,
        process: impl FnMut(u64, &mut dyn Read) -> Extraction<T>,
    ) -> Extraction<T> {
        self.read_mode(name, legacy_name, false, process)
    }

    fn read_mode<T>(
        &mut self,
        name: &str,
        legacy_name: Option<&str>,
        optional: bool,
        mut process: impl FnMut(u64, &mut dyn Read) -> Extraction<T>,
    ) -> Extraction<T> {
        match self {
            Self::Zip(archive, decoded) => {
                let index = zip_member_index(archive, decoded, name, legacy_name)
                    .ok_or(Failure::Missing)?;
                let ppmd =
                    archive.by_index_data(index)?.compression() == zip::CompressionMethod::PPMD;
                let mut read = || {
                    let mut file = archive.by_index(index)?;
                    if file.is_dir() || file.is_symlink() {
                        return Err(Failure::InvalidType);
                    }
                    process(file.size(), &mut file)
                };
                // Method 98 constructs a PPMd8 model inside by_index. Ordinary
                // Deflate archives don't need a permit or a memory snapshot.
                if ppmd {
                    bounded_decoder(optional, |_| {
                        LARGE_USED.set(true);
                        read()
                    })
                } else {
                    read()
                }
            }
            Self::SevenZip(source, archive) => archive.read(source, name, process),
        }
    }
}

pub(crate) fn open_directory(path: &Path) -> Extraction<Directory<impl Read + Seek>> {
    input_directory(path, File::open(path)?)
}

pub(crate) fn input_directory(
    path: &Path,
    file: File,
) -> Extraction<Directory<impl Read + Seek + use<>>> {
    let archive = ArchiveReader::open(path, file)?;
    Ok(archive.directory)
}

impl<R: Read + Seek> Directory<R> {
    pub(crate) fn files(&mut self, mut visit: impl FnMut(&str) -> bool) {
        match self {
            Self::Zip(archive, _) => {
                for index in 0..archive.len() {
                    if let Ok(entry) = archive.by_index_raw(index)
                        && !entry.is_dir()
                        && !entry.is_symlink()
                        && let Ok(name) = entry.name()
                        && !visit(&name)
                    {
                        break;
                    }
                }
            }
            Self::SevenZip(_, archive) => {
                for entry in archive
                    .archive
                    .files
                    .iter()
                    .filter(|entry| regular_7z(entry))
                {
                    if !visit(&entry.name) {
                        break;
                    }
                }
            }
        }
    }
}

impl SevenZip {
    fn isbn_blocks<'a>(
        &self,
        members: &'a [IsbnMember],
        limit: u64,
        mut found: impl FnMut(usize, Vec<String>),
    ) -> Vec<IsbnBlock<'a>> {
        let mut blocks =
            std::collections::BTreeMap::<usize, HashMap<usize, Vec<&IsbnMember>>>::new();
        for member in members {
            let Some(&index) = self.names.get(&member.name) else {
                continue;
            };
            let entry = &self.archive.files[index];
            if !regular_7z(entry) || entry.size > limit {
                continue;
            }
            if !entry.has_stream {
                if let Ok(numbers) = member
                    .format
                    .isbn_numbers(entry.size, &mut io::empty(), limit)
                {
                    found(member.row, numbers);
                }
            } else if let Some(block) = self.archive.stream_map.file_block_index[index] {
                blocks
                    .entry(block)
                    .or_default()
                    .entry(index)
                    .or_default()
                    .push(member);
            }
        }
        blocks.into_iter().collect()
    }

    fn read_isbn_blocks(
        &self,
        source: &mut (impl Read + Seek),
        blocks: &[IsbnBlock<'_>],
        limit: u64,
        cancelled: &impl Fn() -> bool,
        mut found: impl FnMut(usize, Vec<String>),
    ) {
        for (block, targets) in blocks {
            let mut remaining = targets.len();
            if cancelled() {
                break;
            }
            let mut epubs = Vec::new();
            let _ = self.visit_block(source, *block, None, |index, entry, reader, large| {
                if cancelled() {
                    return Ok(false);
                }
                if let Some(matches) = targets.get(&index) {
                    remaining -= 1;
                    let format = matches[0].format;
                    if large && format == Format::Epub {
                        // EPUB members may themselves be 7z archives. Parse them only after
                        // releasing the outer decoder permit. Spill multi-book solid blocks
                        // to disk so the batch never buffers a whole shelf of EPUBs in RAM.
                        let memory = if targets.len() == 1 {
                            entry.size as usize
                        } else {
                            0
                        };
                        if let Ok(file) = stage_epub_file(entry.size, reader, memory) {
                            epubs.push((index, file));
                        }
                    } else if let Ok(numbers) = format.isbn_numbers(entry.size, reader, limit) {
                        for member in matches {
                            found(member.row, numbers.clone());
                        }
                    }
                }
                Ok(remaining != 0)
            });
            for (index, file) in epubs {
                if cancelled() {
                    break;
                }
                if let Ok(data) = book_metadata::read_epub(BufReader::new(file), true)
                    && let Ok(numbers) = serde_json::from_value::<Vec<String>>(data)
                {
                    for member in &targets[&index] {
                        found(member.row, numbers.clone());
                    }
                }
            }
        }
    }

    fn open(reader: &mut (impl Read + Seek)) -> Extraction<Self> {
        let password = Password::empty();
        let limit = initial_seven_zip_memory_kib();
        let archive = match Archive::read_with_memory_limit(reader, &password, limit) {
            Err(sevenz_rust2::Error::MaxMemLimited { .. }) => {
                let result = {
                    let _guard = LARGE_DECODER.lock().unwrap_or_else(|e| e.into_inner());
                    reader.rewind()?;
                    Archive::read_with_memory_limit(reader, &password, budget::available_kib())
                };
                crate::standalone_catalogue::collect_unused_memory();
                result?
            }
            result => result?,
        };
        Self::from_archive(archive, password)
    }

    // Speculative header reads must never contend for LARGE_DECODER with
    // the current book. On fallback Archive::read_with_memory_limit seeks
    // to the start before reading the signature, even on the same handle.
    pub(crate) fn preview_header(file: &File) -> Option<Self> {
        let password = Password::empty();
        let archive = Archive::read_with_memory_limit(
            &mut BufReader::new(file),
            &password,
            LOW_MEMORY_SEVEN_ZIP_KIB,
        )
        .ok()?;
        Self::from_archive(archive, password).ok()
    }

    fn from_archive(archive: Archive, password: Password) -> Extraction<Self> {
        let mut names = HashMap::with_capacity(archive.files.len());
        for (index, entry) in archive.files.iter().enumerate() {
            let name = entry.name.replace('\\', "/");
            if names.insert(name, index).is_some() {
                // 7-Zip can return multiple entries with the same name in archive order.
                return Err(Failure::Unsupported);
            }
        }
        Ok(Self {
            archive,
            names,
            password,
        })
    }

    fn read<T>(
        &self,
        source: &mut (impl Read + Seek),
        name: &str,
        process: impl FnMut(u64, &mut dyn Read) -> Extraction<T>,
    ) -> Extraction<T> {
        self.read_with_prior(source, name, |_, _| Ok(()), process)
    }

    // A solid block already has to decode the entries before the target.
    // Allow a caller to retain a small earlier member during that same pass.
    pub(crate) fn read_with_prior<T>(
        &self,
        source: &mut (impl Read + Seek),
        name: &str,
        mut prior: impl FnMut(&sevenz_rust2::ArchiveEntry, &mut dyn Read) -> io::Result<()>,
        mut process: impl FnMut(u64, &mut dyn Read) -> Extraction<T>,
    ) -> Extraction<T> {
        let name = name.replace('\\', "/");
        let index = self.names.get(&name).copied().ok_or(Failure::Missing)?;
        let entry = &self.archive.files[index];
        if !regular_7z(entry) {
            return Err(Failure::InvalidType);
        }
        if !entry.has_stream {
            return process(entry.size, &mut io::empty());
        }
        let block = self.archive.stream_map.file_block_index[index].ok_or(Failure::Missing)?;
        let mut result = Err(Failure::Missing);
        let mut scanned = 0u64;
        self.visit_block(
            source,
            block,
            None,
            |position, candidate, reader, _large| {
                if position != index {
                    scanned = scanned.saturating_add(candidate.size);
                    if scanned > MAX_SOLID_SCAN {
                        result = Err(Failure::Limit);
                        return Ok(false);
                    }
                    if candidate.has_stream && regular_7z(candidate) {
                        prior(candidate, reader)?;
                    }
                    return Ok(true);
                }
                result = process(entry.size, reader);
                Ok(false)
            },
        )?;
        result
    }

    fn visit_block(
        &self,
        source: &mut (impl Read + Seek),
        block: usize,
        preview_cap: Option<usize>,
        mut visit: impl FnMut(
            usize,
            &sevenz_rust2::ArchiveEntry,
            &mut dyn Read,
            bool,
        ) -> std::result::Result<bool, sevenz_rust2::Error>,
    ) -> Extraction<()> {
        let mut decode = |limit, large| {
            let decoder = BlockDecoder::new_with_memory_limit(
                1,
                limit,
                block,
                &self.archive,
                &self.password,
                &mut *source,
            );
            // Resolve by identity in archive order, even if a decoder skips
            // empty entries. Reset the cursor on a memory-limit retry.
            let map = &self.archive.stream_map;
            let mut positions = map.block_first_file_index[block]..self.archive.files.len();
            decoder.for_each_entries(&mut |entry, reader| {
                let index = positions
                    .find(|&i| std::ptr::eq(entry, &self.archive.files[i]))
                    .ok_or_else(|| sevenz_rust2::Error::Other("unexpected 7z entry".into()))?;
                visit(index, entry, reader, large)
            })
        };
        let limit = initial_seven_zip_memory_kib().min(preview_cap.unwrap_or(usize::MAX));
        let optional = preview_cap.is_some();
        match decode(limit, false) {
            Err(sevenz_rust2::Error::MaxMemLimited { .. }) => {
                let result = {
                    let coders = &self.archive.blocks[block].coders;
                    // PPMd7 reserves virtual address space. A single model can
                    // use the header's full range subject to the live budget.
                    let ppmd = coders.len() == 1 && coders[0].encoder_method_id() == [3, 4, 1];
                    let _guard = if optional {
                        // Only PPMd7 can enforce a smaller working set than
                        // its declared dictionary. Never queue behind a reader.
                        if !ppmd {
                            return Ok(());
                        }
                        let Some(permit) = try_decoder_permit(&LARGE_DECODER) else {
                            // Let the page defer just the affected members. Do not
                            // wait here with the archive permit and book locks held.
                            return Err(io::Error::from(io::ErrorKind::WouldBlock).into());
                        };
                        permit
                    } else {
                        LARGE_DECODER.lock().unwrap_or_else(|e| e.into_inner())
                    };
                    LARGE_USED.set(true);
                    let mut available = budget::available_kib();
                    if ppmd && !optional && available < LARGE_DECODER_KIB {
                        // The same worker may still own free pages from a book
                        // or a previous decoder. Recheck the real headroom after
                        // returning them, without dipping into the safety reserve.
                        crate::standalone_catalogue::collect_unused_memory();
                        available = budget::available_kib();
                    }
                    let cap = available.min(preview_cap.unwrap_or(available));
                    let header_limit = if ppmd { LARGE_DECODER_KIB } else { cap };
                    let bytes = if cap == LARGE_DECODER_KIB {
                        u64::MAX
                    } else {
                        cap as u64 * 1024
                    };
                    let (result, exhausted) =
                        ppmd_rust::with_ppmd7_budget(bytes, || decode(header_limit, true));
                    if exhausted {
                        Err(Failure::DecoderMemory {
                            needed: LARGE_DECODER_KIB,
                            limit: cap,
                        })
                    } else {
                        result.map_err(Failure::from)
                    }
                };
                crate::standalone_catalogue::collect_unused_memory();
                result?;
            }
            other => {
                other?;
            }
        };
        Ok(())
    }
}

fn regular_7z(entry: &sevenz_rust2::ArchiveEntry) -> bool {
    let attrs = entry.windows_attributes;
    !entry.is_directory
        && !entry.is_anti_item
        && attrs & 0x400 == 0
        && (attrs >> 16) & 0xf000 != 0xa000
}

impl Extract {
    fn write_output(&self, declared: u64, input: impl Read) -> Extraction<()> {
        let partial = self.prefix != 0 && self.prefix < declared;
        let expected = if partial { self.prefix } else { declared };
        if self.limit != 0 && expected > self.limit {
            return Err(Failure::Limit);
        }
        let file = File::create_new(&self.destination)?;
        let mut output = BufWriter::with_capacity(READER_BYTES, file);
        let result = (|| {
            let maximum = if partial {
                expected
            } else {
                expected.saturating_add(1)
            };
            let bytes = io::copy(&mut input.take(maximum), &mut output)?;
            if bytes != expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Размер распакованного файла не совпадает с оглавлением",
                )
                .into());
            }
            output.flush()?;
            Ok(())
        })();
        drop(output);
        if result.is_err() {
            let _ = fs::remove_file(&self.destination);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn nested_epubs() -> Vec<u8> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        // Two EPUBs in one solid block. Both levels use 64 KiB PPMd models.
        let encoded = concat!(
            "N3q8ryccAASXDnfLgQEAAAAAAAAhAAAAAAAAAFvBid0AN0ULYgmdpFnSjWgR+/vA2gJGYes3Dc6fbRwzmcp0pZlVBi9a",
            "IOvgWchIcSj4JQO4vCMmVFjPZJgBjhQyvDlsD8/ZFj0exdfPJx+r0TmfqcDQmMLecu7Su0qSnfosrQIfF7N+bHwMxedr",
            "AqjD3oy8DCt7l8JnlAi1i4yXQWOG4u9Cp1hzbrQE3sTS+n+egtIdpNtMk3KFZTJbe0w8jrdb4THnAnBdlhGIRxv8woKD",
            "scTPK1uo0tsNKk/qEsy/KzBd//GsjBs72FyI/3XcBDs0xJfzw5vtYobco1/E9mJH631nVSzKT6BDoFZH1GOz3QlYgf0z",
            "K64AT7cRb7mOK/Lf7318kEhGbFXa9BwUKRpNKgbF7yIjH4tvh9AVRVTzNwAAAAAAAAAAAAAAAAAAgTMHrg/VOMW/1yTT",
            "/rN+MfOgfQi9PDL8+uX85MWnFCjRKruayzUbn8qTRc0Q6TOK1oSo6O5B6D51AdPX0tByCcnsJNRc2ee9ahhZI9HP2+2Y",
            "0eYAFwaBKwEJVgAHCwEAASMDAQEFXQAQAAAMcgoBXLv88QAA",
        );
        STANDARD.decode(encoded).unwrap()
    }

    #[test]
    fn ppmd_budget_aborts_without_short_success_and_resets() {
        use ppmd_rust::{Ppmd7Decoder, Ppmd7Encoder, with_ppmd7_budget};
        let input: Vec<u8> = (0u32..40_000)
            .flat_map(|i| i.wrapping_mul(123456789).to_le_bytes())
            .collect();
        let mut writer = Ppmd7Encoder::new(Vec::new(), 8, 1 << 20).unwrap();
        writer.write_all(&input).unwrap();
        let data = writer.finish(true).unwrap();
        let decode = || {
            let mut reader = Ppmd7Decoder::new(data.as_slice(), 8, 1 << 20).unwrap();
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).map(|_| bytes)
        };
        let (failure, hit) = with_ppmd7_budget(16 * 1024, decode);
        assert!(hit);
        let err = failure.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::OutOfMemory);
        assert!(matches!(
            Failure::from(sevenz_rust2::Error::Io(err, "".into())),
            Failure::DecoderMemory { .. }
        ));
        assert_eq!(decode().unwrap(), input);
        let (created, hit) =
            with_ppmd7_budget(0, || Ppmd7Decoder::new(data.as_slice(), 8, 1 << 20));
        assert!(created.is_err() && hit);
    }

    #[test]
    fn zip_ppmd_budget_stops_decode_and_releases_permit() {
        let data: Vec<u8> = (0u32..40_000)
            .flat_map(|i| i.wrapping_mul(123456789).to_le_bytes())
            .collect();
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(
                "book.fb2",
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::PPMD),
            )
            .unwrap();
        writer.write_all(&data).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        let decode = || {
            let mut dir = Directory::open(Cursor::new(bytes.as_slice()), false).unwrap();
            dir.read("book.fb2", None, |size, reader| {
                book_metadata::bounded(size, data.len() as u64, reader)
            })
        };
        let (failure, _) = ppmd_rust::with_ppmd_budget(16 * 1024, decode);
        assert!(matches!(failure, Err(Failure::DecoderMemory { .. })));
        assert_eq!(decode().unwrap(), data);
    }

    #[test]
    fn low_memory_staging_uses_the_data_disk_and_rewinds() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().join("tmp");
        let size = 1024 * 1024 + 1;
        let stage = |path| {
            stage_epub_in(
                size as u64,
                &mut io::repeat(7).take(size as u64),
                size,
                path,
            )
        };
        assert!(!stage(None).unwrap().is_rolled());
        let mut file = stage(Some(&tmp)).unwrap();
        assert!(tmp.is_dir());
        assert!(file.is_rolled());
        let mut byte = [0];
        file.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [7]);
        let invalid = dir.path().join("file");
        fs::write(&invalid, b"").unwrap();
        assert!(stage(Some(&invalid)).is_err());
    }

    #[test]
    fn optional_preview_can_reuse_a_poisoned_decoder_permit() {
        let lock = Mutex::new(());
        let _ = std::panic::catch_unwind(|| {
            let _guard = lock.lock().unwrap();
            panic!("decoder failed");
        });
        assert!(lock.is_poisoned());
        let permit = try_decoder_permit(&lock).unwrap();
        assert!(try_decoder_permit(&lock).is_none());
        drop(permit);
        assert!(try_decoder_permit(&lock).is_some());
    }

    #[test]
    fn optional_ppmd_preview_skips_busy_decoder_and_retries_with_a_page_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("books.7z");
        fs::write(&path, nested_epubs()).unwrap();
        let members = [("one.epub", "epub")];
        let old_limit = BLOCK_LIMIT_KIB.replace(32);
        let mut budget = u64::MAX;
        let busy = LARGE_DECODER.lock().unwrap_or_else(|e| e.into_inner());
        visit_preview_members_limited(
            &path,
            File::open(&path).unwrap(),
            None,
            &members,
            Some(&mut budget),
            &|| false,
            |_, result| {
                assert!(result.is_err_and(Failure::decoder_busy));
            },
        )
        .unwrap();
        drop(busy);
        // Other tests may briefly hold the shared decoder. Retry just as a
        // second page request would, without ever making the worker wait.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut listed = false;
        while !listed && std::time::Instant::now() < until {
            visit_preview_members_limited(
                &path,
                File::open(&path).unwrap(),
                None,
                &members,
                Some(&mut budget),
                &|| false,
                |_, result| {
                    if result.as_ref().is_err_and(|e| e.decoder_busy()) {
                        return;
                    }
                    result.unwrap();
                    listed = true;
                },
            )
            .unwrap();
            if !listed {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        assert!(listed, "a 64 KiB header must not hide a small preview");
        let mut read = false;
        visit_preview_members(&path, File::open(&path).unwrap(), &members, |_, result| {
            read = result.is_ok();
        })
        .unwrap();
        BLOCK_LIMIT_KIB.set(old_limit);
        assert!(read);
    }

    #[test]
    fn preview_retries_a_large_7z_header_on_the_same_file() -> crate::Result<()> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        // Two small FB2 files. Only the encoded header declares a 24 MiB
        // LZMA dictionary, above the 16 MiB speculative limit.
        let archive = STANDARD.decode(concat!(
            "N3q8ryccAATX1P207wAAAAAAAAAhAAAAAAAAANMZvNbgAHMASF0AHhGJJjPZvDvmec9to3EqFkDfLoTPW1",
            "56hzN+Db6/Lm5zhyfweQPZwGOKqNiGGETkHemCDuXmtJn9GWvbxEqYWQkCD7SguuEAAOAAcQBFXQAeEYkm",
            "M9m8O+Z5z22jcSoWQN8uhM9bXnqHM34Nvr8ubnOHJ/B5A9nAY4qo2IYYR23zHFMGQNm5yhq4MgGWq1qe7V",
            "d/L6AAAACBMweuMZy2iAf4hb54MfIctD/tUY3+FzzQhJqrp5szp0kBA0ZmDMw3jYGLmUSIKXnBvhuTxoTF",
            "Ivkycj40CS2/1T4eQIQr56VSopN8E3ngABcGgJ0BCVIABwsBAAEjAwEBBV0AAIABDGIKAbSwrf8AAA=="
        ))?;
        assert!(matches!(
            Archive::read_with_memory_limit(
                &mut Cursor::new(&archive),
                &Password::empty(),
                LOW_MEMORY_SEVEN_ZIP_KIB
            ),
            Err(sevenz_rust2::Error::MaxMemLimited { .. })
        ));
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("books.7Z");
        fs::write(&path, archive)?;
        let mut file = File::open(&path)?;
        let prepared = SevenZip::preview_header(&file);
        assert!(prepared.is_none());
        assert!(file.stream_position()? > 0);
        let mut xml = String::new();
        visit_preview_members_limited(
            &path,
            file,
            prepared,
            &[("two.fb2", "fb2")],
            Some(&mut 0),
            &|| false,
            |_, result| {
                if let Ok(PreviewMember::Stream(_, reader)) = result {
                    reader.read_to_string(&mut xml).unwrap();
                }
            },
        )?;
        assert!(xml.contains("<annotation><p>two</p></annotation>"));
        Ok(())
    }

    #[test]
    fn solid_scan_budget_is_shared_across_archives_and_keeps_direct_hits() {
        let dir = tempfile::tempdir().unwrap();
        let archive = nested_epubs();
        let seven = SevenZip::open(&mut Cursor::new(&archive)).unwrap();
        let mut left = seven
            .archive
            .files
            .iter()
            .find(|f| f.has_stream)
            .unwrap()
            .size;
        assert!(left > 0);
        for (name, expected) in [("first.7z", 2), ("second.7z", 1)] {
            let path = dir.path().join(name);
            fs::write(&path, &archive).unwrap();
            let mut count = 0;
            let file = File::open(&path).unwrap();
            let header = SevenZip::preview_header(&file).unwrap();
            visit_preview_members_limited(
                &path,
                file,
                Some(header),
                &[("one.epub", "epub"), ("two.epub", "epub")],
                Some(&mut left),
                &|| false,
                |_, result| {
                    assert!(result.is_ok());
                    count += 1;
                },
            )
            .unwrap();
            assert_eq!(count, expected);
            assert_eq!(left, 0);
        }
    }

    fn check_nested_previews(page: bool) {
        use crate::book_delivery::Book;
        use crate::book_preview::AnnotationCache;
        use crate::library_sources::Source;
        use std::{sync::mpsc, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("books.7z"), nested_epubs()).unwrap();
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
        let books = ["two", "one"].map(|name| {
            serde_json::from_value::<Book>(serde_json::json!({
                "_uid": name, "folder": "books.7z", "file": name, "ext": "epub"
            }))
            .unwrap()
        });
        let (done, result) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            BLOCK_LIMIT_KIB.set(32);
            let cache = AnnotationCache::default();
            if page {
                // Simulate a competing decoder until the first archive
                // permit is dropped. A retry while holding it would stall.
                let busy = std::cell::Cell::new(Some(
                    LARGE_DECODER.lock().unwrap_or_else(|e| e.into_inner()),
                ));
                let attempts = std::cell::Cell::new(0);
                cache
                    .read_page_limited(
                        &books,
                        &sources,
                        &crate::book_preview::PagePreviewLimits {
                            deadline: Some(std::time::Instant::now() + Duration::from_secs(5)),
                            solid_scan_limit: Some(65536),
                            best_effort: true,
                            ..Default::default()
                        },
                        || {
                            attempts.set(attempts.get() + 1);
                            Ok(busy.take())
                        },
                    )
                    .unwrap();
                assert_eq!(attempts.get(), 2);
                cache.read_page(&books, &sources, || Ok(())).unwrap();
                // Both books lack a description. A second page must hit the cache.
                cache
                    .read_page(&books, &sources, || -> crate::Result<()> {
                        panic!("page missed cached previews")
                    })
                    .unwrap();
            }
            for book in &books {
                let result = cache.read_web(&book.uid, Some(book), &sources);
                assert_eq!(
                    result["bookPreview"]["annotationStatus"], "empty",
                    "{result}"
                );
            }
            done.send(()).unwrap();
        });
        result
            .recv_timeout(Duration::from_secs(30))
            .expect("nested preview timed out");
        worker.join().unwrap();
    }

    #[test]
    fn nested_epub_web_preview() {
        check_nested_previews(false);
    }

    #[test]
    fn nested_epub_opds_preview() {
        check_nested_previews(true);
    }

    #[test]
    fn zip_ppmd_releases_permit_before_nested_preview_and_isbn() {
        let mut source = Directory::open(Cursor::new(nested_epubs()), true).unwrap();
        let nested = source
            .read("one.epub", None, |size, input| {
                book_metadata::bounded(size, 65536, input)
            })
            .unwrap();
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(
                "one.epub",
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::PPMD),
            )
            .unwrap();
        writer.write_all(&nested).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        let mut dir = Directory::open(Cursor::new(bytes), false).unwrap();
        let mut staged = false;
        visit_members(
            &mut dir,
            &[("one.epub", "epub")],
            None,
            &|| false,
            |_, member| {
                let PreviewMember::Epub(file) = member.unwrap() else {
                    panic!("nested decoder still live")
                };
                let meta = book_metadata::read_epub(BufReader::new(file), false).unwrap();
                assert_eq!(meta["isbns"], serde_json::json!(["9780306406157"]));
                staged = true;
            },
        )
        .unwrap();
        assert!(staged);
        let mut found = Vec::new();
        dir.read_zip_isbns(
            &[IsbnMember {
                name: "one.epub".into(),
                row: 0,
                format: Format::Epub,
            }],
            65536,
            &|| false,
            &mut |_, values| found.extend(values),
        );
        assert_eq!(found, ["9780306406157"]);
    }

    #[test]
    fn nested_high_memory_epubs_release_the_outer_decoder() {
        use std::{sync::mpsc, time::Duration};
        let bytes = nested_epubs();
        let (done, result) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            BLOCK_LIMIT_KIB.set(32);
            let mut input = Cursor::new(bytes);
            let archive = SevenZip::open(&mut input).unwrap();
            let members = ["one.epub", "two.epub"].map(|name| IsbnMember {
                name: name.to_owned(),
                row: usize::from(name == "two.epub"),
                format: Format::Epub,
            });
            let mut found = Vec::new();
            let blocks = archive.isbn_blocks(&members, 65536, |_, _| unreachable!());
            archive.read_isbn_blocks(&mut input, &blocks, 65536, &|| false, &mut |row, values| {
                found.push((row, values))
            });
            found.sort();
            assert_eq!(
                found,
                [
                    (0, vec!["9780306406157".to_owned()]),
                    (1, vec!["9780306406157".to_owned()])
                ]
            );
            let mut directory = Directory::SevenZip(input, Arc::new(archive));
            let data = directory
                .metadata("one.epub", None, Format::Epub, 65536, false)
                .unwrap();
            assert_eq!(data["isbns"], serde_json::json!(["9780306406157"]));
            done.send(()).unwrap();
        });
        result
            .recv_timeout(Duration::from_secs(30))
            .expect("nested EPUB decoder did not finish");
        worker.join().unwrap();
    }

    #[test]
    fn standalone_audit_and_read_find_cp866_members() {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("ABCDE.fb2", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"content").unwrap();
        let mut bytes = writer.finish().unwrap().into_inner();
        let offsets: Vec<_> = bytes
            .windows(9)
            .enumerate()
            .filter_map(|(at, name)| (name == b"ABCDE.fb2").then_some(at))
            .collect();
        assert_eq!(offsets.len(), 2);
        let name = "Книга.fb2";
        for at in offsets {
            bytes[at..at + 9].copy_from_slice(&encoding_rs::IBM866.encode(name).0);
        }
        let mut directory = Directory::open(Cursor::new(bytes), false).unwrap();
        let alias = legacy_zip_name(name);
        directory.check_member(name, alias.as_deref()).unwrap();
        let mut body = Vec::new();
        directory
            .read(name, alias.as_deref(), |_, reader| {
                reader.read_to_end(&mut body)?;
                Ok(())
            })
            .unwrap();
        assert_eq!(body, b"content");
    }
}
