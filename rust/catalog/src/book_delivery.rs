use std::collections::VecDeque;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::book_archive::{Failure, extract_input};
use crate::book_cache::{self, Descriptor, Staging};
use crate::book_metadata::Format;
use crate::library_sources::Source;
use crate::{Result, book_names, book_source, crypto_support, fb2_prepare, jemba_identity};

const ASSET_VERSION: &str = "rust-original-v1";
const MAX_FB2: u64 = 500 * 1024 * 1024;

fn asset_version(extension: &str) -> &'static str {
    if extension.eq_ignore_ascii_case("epub") {
        "rust-epub-v2"
    } else {
        ASSET_VERSION
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Book {
    #[serde(rename = "_uid")]
    pub uid: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub series: String,
    #[serde(default)]
    pub genre: String,
    pub serno: Option<f64>,
    pub folder: String,
    pub file: String,
    pub ext: String,
    #[serde(default)]
    insno: i64,
    #[serde(default)]
    libid: String,
    #[serde(default)]
    sourcelib: String,
    #[serde(default, rename = "_legacyUid")]
    legacy_uid: String,
    #[serde(default)]
    source_id: String,
    #[serde(default)]
    source_lib_dir: String,
}

impl Book {
    pub fn source<'a>(&self, sources: &'a [Source]) -> Option<&'a Source> {
        book_source(sources, &self.source_id, &self.source_lib_dir)
    }

    pub fn extension(&self) -> Option<&str> {
        (!self.ext.is_empty()
            && self.ext.len() <= 32
            && self
                .ext
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
        .then_some(self.ext.as_str())
    }

    pub fn filename(&self, template: &str) -> Result<String> {
        book_names::filename(
            self,
            template,
            self.extension().ok_or("Invalid book extension")?,
        )
    }

    pub fn caption(&self, template: &str) -> Result<String> {
        book_names::render(self, template, &self.ext)
    }

    pub fn remote_ids(&self, source: &str) -> Result<(String, Option<&str>)> {
        let physical = jemba_identity::physical_identity(
            source,
            &self.folder,
            &self.file,
            &self.ext,
            self.insno,
            &self.libid,
            &self.sourcelib,
        )?;
        let primary = if physical.is_empty() {
            self.uid.clone()
        } else {
            physical
        };
        let legacy = (!self.legacy_uid.is_empty() && self.legacy_uid != primary)
            .then_some(self.legacy_uid.as_str());
        Ok((primary, legacy))
    }
}

pub(crate) fn book_source<'a>(
    sources: &'a [Source],
    id: &str,
    directory: &str,
) -> Option<&'a Source> {
    if !id.is_empty() {
        return sources.iter().find(|source| {
            source.id == id && (directory.is_empty() || source.index_dir() == Path::new(directory))
        });
    }
    if !directory.is_empty() {
        return sources
            .iter()
            .find(|source| source.index_dir() == Path::new(directory));
    }
    match sources {
        [source] => Some(source),
        _ => None,
    }
}

pub fn archive_attachment(directory: &Path, source: &Path, name: &str) -> Result<PathBuf> {
    let digest = Sha256::digest(name.as_bytes());
    let target = source.with_extension(format!(
        "{}.delivery-v1-{}.zip",
        source
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default(),
        crypto_support::hex(&digest[..12])
    ));
    let token = crypto_support::hex(&crypto_support::random::<16>()?);
    book_cache::zip_book(source, &target, &Staging::new(directory, &token)?, name)?;
    Ok(target)
}

pub fn metadata(book: &Book, source: &Source) -> Result<serde_json::Value> {
    let extension = book.extension().ok_or(Failure::InvalidType)?;
    let format = if extension.eq_ignore_ascii_case("fb2") {
        Format::Fb2
    } else if extension.eq_ignore_ascii_case("epub") {
        Format::Epub
    } else {
        return Ok(serde_json::Value::Null);
    };
    let input = book_source::resolve(
        &source.lib_dir,
        &book.folder,
        &format!("{}.{extension}", book.file),
    )?;
    Ok(crate::book_archive::metadata_input(
        input,
        format,
        64 * 1024 * 1024,
    )?)
}

pub struct Cached {
    pub hash: String,
    descriptor: Descriptor,
}

// Local fixed-layout books have no sidecar inputs. Use the same resolver and
// open-file stamp as LocalBooks, without staging or inflating a cache entry.
#[derive(PartialEq, Eq)]
pub struct ScanStamp {
    uid: String,
    path: PathBuf,
    member: Option<String>,
    stamp: crate::file_stamp::FileStamp,
}

impl Book {
    pub fn scan_stamp(&self, source: &Source) -> Result<Option<ScanStamp>> {
        if source.remote {
            return Ok(None);
        }
        let ext = self.extension().ok_or(Failure::InvalidType)?;
        let input = book_source::resolve(
            &source.lib_dir,
            &self.folder,
            &format!("{}.{ext}", self.file),
        )?;
        Ok(Some(ScanStamp {
            uid: self.uid.clone(),
            path: input.path,
            member: input.member,
            stamp: crate::file_stamp::stamp(&input.file)?,
        }))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Representation {
    Raw,
    Gzip,
    Zip,
}

pub fn cache_directory(data: &Path) -> Result<PathBuf> {
    let root = data.canonicalize()?;
    let mut directory = root.clone();
    for part in ["public-files", "source-verified-v1", "book"] {
        directory.push(part);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let metadata = fs::symlink_metadata(&directory)?;
        if !metadata.is_dir()
            || metadata.is_symlink()
            || !directory.canonicalize()?.starts_with(&root)
        {
            return Err("Invalid book cache directory".into());
        }
    }
    Ok(directory)
}

pub fn cached(directory: &Path, hash: &str) -> Result<Option<Cached>> {
    lookup_cached(directory, hash, false)
}

fn lookup_cached(directory: &Path, hash: &str, refresh: bool) -> Result<Option<Cached>> {
    let value = book_cache::inspect(directory, hash, None, refresh, false)?;
    Ok(serde_json::from_value(value).ok().map(|descriptor| Cached {
        hash: hash.into(),
        descriptor,
    }))
}

struct LocalEntry {
    uid: String,
    inputs: Vec<(PathBuf, Option<String>, crate::file_stamp::FileStamp)>,
    hash: String,
    extracted_size: u64,
}

#[derive(Default)]
pub struct LocalBooks {
    shards: [Mutex<VecDeque<LocalEntry>>; 32],
    pub(crate) reader_images: std::sync::Arc<crate::reader_document::ReaderImages>,
    pub previews: crate::book_preview::AnnotationCache,
}

impl LocalBooks {
    pub fn release_idle(&self) {
        self.previews.release_idle();
        self.reader_images.release_idle();
        for shard in &self.shards {
            if let Ok(mut entries) = shard.try_lock() {
                *entries = VecDeque::new();
            }
        }
    }

    pub fn prepare(
        &self,
        directory: &Path,
        book: &Book,
        source: &Source,
        decoder: &crate::legacy_library_files::Covers,
        limit: Option<u64>,
    ) -> Result<Cached> {
        self.prepare_inner(directory, book, source, decoder, limit, false)?
            .ok_or_else(|| Failure::Missing.into())
    }

    pub fn prepare_for_cover(
        &self,
        directory: &Path,
        book: &Book,
        source: &Source,
        decoder: &crate::legacy_library_files::Covers,
    ) -> Result<Option<Cached>> {
        self.prepare_inner(directory, book, source, decoder, None, true)
    }

    fn prepare_inner(
        &self,
        directory: &Path,
        book: &Book,
        source: &Source,
        decoder: &crate::legacy_library_files::Covers,
        limit: Option<u64>,
        cover_only: bool,
    ) -> Result<Option<Cached>> {
        const MAX_BOOK: u64 = 2 * 1024 * 1024 * 1024;
        let extension = book.extension().ok_or(Failure::InvalidType)?;
        let fb2 = extension.eq_ignore_ascii_case("fb2");
        let epub = extension.eq_ignore_ascii_case("epub");
        let cap = limit.unwrap_or(if fb2 { MAX_FB2 } else { MAX_BOOK });
        let mut key = DefaultHasher::new();
        book.uid.hash(&mut key);
        let mut entries = self.shards[key.finish() as usize % self.shards.len()]
            .lock()
            .map_err(|_| "Book cache unavailable")?;
        let lib_file = format!("{}.{extension}", book.file);
        let input = book_source::resolve(&source.lib_dir, &book.folder, &lib_file)?;
        let (covers, images) = if fb2 || epub {
            book_source::sidecar_inputs(&source.lib_dir, &book.folder, &book.file, &input)?
        } else {
            (vec![], vec![])
        };
        let inputs = std::iter::once(&input)
            .chain(&covers)
            .chain(&images)
            .map(|item| {
                Ok((
                    item.path.clone(),
                    item.member.clone(),
                    crate::file_stamp::stamp(&item.file)?,
                ))
            })
            .collect::<io::Result<Vec<_>>>()?;
        if let Some(i) = entries
            .iter()
            .position(|entry| entry.uid == book.uid && entry.inputs == inputs)
            && let Some(hit) = lookup_cached(directory, &entries[i].hash, true)?
            && hit.matches(book, source)
        {
            if hit.size().max(entries[i].extracted_size) > cap {
                return Err(Failure::Limit.into());
            }
            let entry = entries.remove(i).expect("existing cached book");
            entries.push_front(entry);
            return Ok(Some(hit));
        }
        let temp = crate::scratch::workspace(".extract-", directory)?;
        let raw = temp.path().join("book");
        let mut output = BufWriter::new(File::create_new(&raw)?);
        if cover_only && fb2 {
            if !self.previews.extract_for_cover(input, &mut output, cap)? {
                return Ok(None);
            }
        } else {
            extract_input(input, &mut output, cap)?;
        }
        output.flush()?;
        let extracted_size = output.get_ref().metadata()?.len();
        drop(output);
        if fb2 && fb2_prepare::normalize_bounded(&raw, cap)?.is_none() {
            return Err(Failure::Unsupported.into());
        }
        if epub {
            crate::epub_prepare::restore(&raw, decoder, directory, covers, images, cap)?;
        } else if fb2 && (!covers.is_empty() || !images.is_empty()) {
            crate::fb2_sidecars::restore(&raw, decoder, directory, covers, images, cap)?;
        }
        let result = publish(directory, book, source, &raw)?;
        entries.retain(|entry| entry.uid != book.uid);
        entries.push_front(LocalEntry {
            uid: book.uid.clone(),
            inputs,
            hash: result.hash.clone(),
            extracted_size,
        });
        entries.truncate(16);
        Ok(Some(result))
    }
}

pub fn too_large() -> Box<dyn std::error::Error> {
    Failure::Limit.into()
}

pub fn prepare_remote(
    directory: &Path,
    book: &Book,
    source: &Source,
    download: impl FnOnce(&Path, &dyn Fn(&str) -> bool) -> Result<String>,
) -> Result<Cached> {
    let temporary = crate::scratch::workspace(".remote-", directory)?;
    let check = |hash: &str| {
        cached(directory, hash)
            .ok()
            .flatten()
            .is_some_and(|file| file.matches(book, source))
    };
    let hash = download(temporary.path(), &check)?;
    let raw = temporary.path().join("book");
    if !raw.exists() {
        return cached(directory, &hash)?
            .filter(|file| file.matches(book, source))
            .ok_or_else(|| Failure::Missing.into());
    }
    publish(directory, book, source, &raw)
}

fn publish(directory: &Path, book: &Book, source: &Source, raw: &Path) -> Result<Cached> {
    let extension = book.extension().ok_or(Failure::InvalidType)?;
    let mut descriptor = Descriptor {
        book_uid: book.uid.clone(),
        lib_folder: book.folder.clone(),
        lib_file: format!("{}.{extension}", book.file),
        source_lib_dir: source
            .index_dir()
            .to_str()
            .ok_or("Invalid library directory")?
            .into(),
        down_file_name: book_names::filename(book, "", extension)?,
        asset_version: asset_version(extension).into(),
        size: 0,
    };
    let token = crypto_support::hex(&crypto_support::random::<16>()?);
    let stage = Staging::new(directory, &token)?;
    let published = book_cache::publish(raw, &stage, descriptor.clone(), true)?;
    descriptor.size = published.size;
    Ok(Cached {
        hash: published.hash,
        descriptor,
    })
}

impl Cached {
    pub fn size(&self) -> u64 {
        self.descriptor.size
    }

    pub fn uid(&self) -> &str {
        &self.descriptor.book_uid
    }

    pub fn reader_file(&self, directory: &Path, extension: &str) -> Result<PathBuf> {
        self.document_file(directory, extension, false)
    }

    pub fn online_reader_file(&self, directory: &Path, extension: &str) -> Result<PathBuf> {
        self.document_file(directory, extension, true)
    }

    fn document_file(&self, directory: &Path, extension: &str, online: bool) -> Result<PathBuf> {
        let raw = self.file(directory, "", Representation::Raw)?;
        if extension.eq_ignore_ascii_case("fb2") {
            return Ok(raw);
        }
        if !extension.eq_ignore_ascii_case("epub") {
            return Err(Failure::Unsupported.into());
        }
        let target = directory.join(format!("{}.reader-epub-fb2-v1.fb2", self.hash));
        let partial =
            online.then(|| directory.join(format!("{}.partial-epub-fb2-v1.fb2", self.hash)));
        let existing = || -> Result<Option<PathBuf>> {
            for path in std::iter::once(&target).chain(&partial) {
                if book_cache::regular_file(path, true)?.is_some() {
                    return Ok(Some(path.clone()));
                }
            }
            Ok(None)
        };
        if let Some(path) = existing()? {
            return Ok(path);
        }
        let source = book_cache::regular_file(&raw, false)?.ok_or(Failure::Missing)?;
        let token = crypto_support::hex(&crypto_support::random::<16>()?);
        match book_cache::render_epub(
            std::io::BufReader::new(source),
            &target,
            &token,
            crate::epub_fb2::MAX_OUTPUT,
            partial.as_deref(),
        ) {
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|error| error.kind() == ErrorKind::AlreadyExists) =>
            {
                existing()?.ok_or(error)
            }
            result => result,
        }
    }

    pub fn matches(&self, book: &Book, source: &Source) -> bool {
        self.descriptor.asset_version == asset_version(&book.ext)
            && self.uid() == book.uid
            && self.descriptor.lib_folder == book.folder
            && Path::new(&self.descriptor.source_lib_dir) == source.index_dir()
            && book
                .extension()
                .is_some_and(|ext| self.descriptor.lib_file == format!("{}.{ext}", book.file))
    }

    pub fn file(&self, directory: &Path, name: &str, kind: Representation) -> Result<PathBuf> {
        let gzip = directory.join(&self.hash);
        if kind == Representation::Gzip {
            return Ok(gzip);
        }
        let token = crypto_support::hex(&crypto_support::random::<16>()?);
        let stage = Staging::new(directory, &token)?;
        let raw = directory.join(format!("{}.raw", self.hash));
        book_cache::inflate(&gzip, &raw, &stage, self.descriptor.size)?;
        if kind == Representation::Raw {
            return Ok(raw);
        }
        let digest = Sha256::digest(name.as_bytes());
        let zip = directory.join(format!(
            "{}.download-v3-{}.zip",
            self.hash,
            crypto_support::hex(&digest[..8])
        ));
        book_cache::zip_book(&raw, &zip, &stage, name)?;
        Ok(zip)
    }
}

pub enum DownloadError {
    Missing,
    Limit,
    Unsupported,
    DecoderMemory,
    StorageFull,
    Internal,
}

pub const STORAGE_FULL: &str = "На диске сервера не хватает места для подготовки книги. Попросите администратора освободить место в каталоге данных или временных файлов.";

pub fn classify(error: &(dyn std::error::Error + 'static)) -> DownloadError {
    if error
        .downcast_ref::<io::Error>()
        .is_some_and(|e| matches!(e.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded))
    {
        return DownloadError::StorageFull;
    }
    if error.is::<crate::epub_prepare::OutputLimit>() {
        return DownloadError::Limit;
    }
    if error.is::<crate::epub_fb2::Invalid>() {
        return DownloadError::Unsupported;
    }
    if let Some(archive) = error.downcast_ref::<Failure>() {
        return match archive {
            Failure::Missing | Failure::InvalidType => DownloadError::Missing,
            Failure::Limit => DownloadError::Limit,
            Failure::Unsupported => DownloadError::Unsupported,
            Failure::DecoderMemory { .. } => DownloadError::DecoderMemory,
            Failure::Other(cause) => classify(cause.as_ref()),
        };
    }
    if error.downcast_ref::<io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::PermissionDenied
        )
    }) {
        DownloadError::Missing
    } else {
        DownloadError::Internal
    }
}

pub fn ascii_name(name: &str) -> String {
    book_names::ascii_name(name)
}

pub fn disposition(name: &str, ascii_only: bool) -> String {
    book_names::disposition(name, ascii_only)
}
