use std::fs::File;
use std::io::{BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use super::{Book, COVER_LIMIT, Covers, Image, Result, Source, extract_input, run_status};
use crate::{
    book_archive::{self, Failure},
    book_cache,
    book_conversion::run_status_with_input,
    book_source,
    crypto_support::hex,
    file_stamp, scratch,
};
use sha2::{Digest, Sha256};

mod container;
mod raster;

pub const DJVU_WORKER: &str = "--inpx-djvu-cover";
pub const DJVU_READER: &str = "--inpx-djvu-reader";
const MAX_INPUT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_DJVU_BYTES: u64 = MAX_INPUT_BYTES;
const PREFIX: &str = "page-v1-";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CoverSize {
    Full,
    Thumbnail,
}

impl CoverSize {
    pub fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Full => (512, 768),
            Self::Thumbnail => (200, 300),
        }
    }
}

pub struct PageSource {
    path: PathBuf,
    stamp: file_stamp::FileStamp,
    pub image_path: PathBuf,
    pub generated: bool,
}

impl PageSource {
    pub fn is_current(&self) -> bool {
        file_stamp::path_stamp(&self.path).is_ok_and(|stamp| stamp == self.stamp)
    }
}

// Keep the image in the usual content-addressed store. The small reference
// shares its eviction/cleanup policy and never contains a filesystem path.
fn reference(
    cache: &Path,
    input: &book_source::Input,
    stamp: &file_stamp::FileStamp,
    size: Option<CoverSize>,
) -> PathBuf {
    let (width, height) = size.map_or((0, 0), CoverSize::dimensions);
    let mut hash = Sha256::new();
    // Keep the pointer format but retire the original, unfiltered PNG renders.
    hash.update(b"scan-jpeg-v2\0");
    hash.update(input.path.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(input.member.as_deref().unwrap_or_default().as_bytes());
    hash.update([0]);
    hash.update(format!("{stamp}:{width}x{height}"));
    cache.join(format!("{PREFIX}{}.reader-cover", hex(&hash.finalize())))
}

fn target(reference: &Path) -> Option<(String, PathBuf)> {
    let mut file = book_cache::regular_file(reference, false).ok()??;
    let mut bytes = [0; 64];
    if file.metadata().ok()?.len() != 64 {
        return None;
    }
    file.read_exact(&mut bytes).ok()?;
    let digest = String::from_utf8(bytes.to_vec()).ok()?;
    if !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let path = reference.with_file_name(format!("{digest}.reader-cover"));
    Some((digest, path))
}

pub(crate) fn page_reference(name: &str) -> Option<&str> {
    name.strip_prefix(PREFIX)?.strip_suffix(".reader-cover")
}

pub(crate) fn valid_page_reference(directory: &Path, name: &str) -> bool {
    page_reference(name)
        .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
        && target(&directory.join(name)).is_some_and(|(_, path)| {
            book_cache::regular_file(&path, false)
                .ok()
                .flatten()
                .is_some()
        })
}

fn cached(reference: &Path) -> Option<(Image, PathBuf)> {
    let (digest, path) = target(reference)?;
    let file = book_cache::regular_file(&path, false).ok()??;
    let mut bytes = Vec::new();
    file.take(COVER_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let image = Image::from_bytes_limited(bytes, COVER_LIMIT)?;
    (hex(&Sha256::digest(&image.bytes)) == digest).then_some((image, path))
}

impl Covers {
    /// Only reached after checking the library's own cover. A preview must
    /// never stage an entire scanned book in the permanent download cache.
    pub fn first_page(
        &self,
        book: &Book,
        source: &Source,
        cache: &Path,
        size: CoverSize,
        rebuild: bool,
    ) -> Result<Option<(Image, PageSource)>> {
        let name = match book.ext.to_ascii_lowercase().as_str() {
            "pdf" => "book.pdf",
            "djvu" | "djv" => "book.djvu",
            "zip" => "book.zip",
            "rar" if self.seven_zip.is_some() => "book.rar",
            _ => return Ok(None),
        };
        let input = book_source::resolve(
            &source.lib_dir,
            &book.folder,
            &format!("{}.{}", book.file, book.ext),
        )?;
        let stamp = file_stamp::stamp(&input.file)?;
        let path = input.path.clone();
        let key = reference(cache, &input, &stamp, Some(size));
        // A cover embedded in an FBD is shared by both sizes.
        let embedded =
            matches!(name, "book.zip" | "book.rar").then(|| reference(cache, &input, &stamp, None));
        let _decoder = self.decoders.enter(embedded.as_ref().unwrap_or(&key))?;
        if rebuild {
            for file in [Some(CoverSize::Full), Some(CoverSize::Thumbnail), None]
                .map(|variant| reference(cache, &input, &stamp, variant))
            {
                if book_cache::regular_file(&file, false)?.is_some() {
                    std::fs::remove_file(file)?;
                }
            }
        } else {
            for link in embedded.iter().chain([&key]) {
                if let Some((image, image_path)) = cached(link) {
                    return Ok(Some((
                        image,
                        PageSource {
                            path,
                            stamp,
                            image_path,
                            generated: link == &key,
                        },
                    )));
                }
            }
        }
        let Some((image, generated)) = self.render_page(input, cache, size, name)? else {
            return Ok(None);
        };
        if file_stamp::path_stamp(&path)? != stamp {
            return Err("Book changed while rendering its cover".into());
        }
        let image_path = image.stage(cache)?;
        let mut link = tempfile::NamedTempFile::new_in(cache)?;
        link.write_all(image_path.file_stem().unwrap().as_encoded_bytes())?;
        link.persist(if generated {
            &key
        } else {
            embedded.as_ref().ok_or("Missing FBD cache key")?
        })?;
        Ok(Some((
            image,
            PageSource {
                path,
                stamp,
                image_path,
                generated,
            },
        )))
    }

    fn render_page(
        &self,
        input: book_source::Input,
        cache: &Path,
        size: CoverSize,
        name: &str,
    ) -> Result<Option<(Image, bool)>> {
        if name == "book.pdf" && self.mutool.is_none() {
            return Ok(None);
        }
        let temp = scratch::workspace(".image-", cache)?;
        let dir = temp.path();
        let mut file = BufWriter::new(File::create_new(dir.join(name))?);
        match extract_input(input, &mut file, MAX_INPUT_BYTES) {
            Ok(()) => file.flush()?,
            Err(Failure::Limit) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        drop(file);
        let name = if matches!(name, "book.zip" | "book.rar") {
            let content = if name == "book.rar" {
                container::rar_cover(dir, self.seven_zip.as_ref(), self.mutool.is_some())?
            } else {
                container::open(&dir.join(name), dir, self.mutool.is_some(), true)?
            };
            match content {
                Some(container::Content::Cover(image)) => return Ok(Some((image, false))),
                Some(container::Content::Scan(name)) => name,
                None => return Ok(None),
            }
        } else {
            name
        };
        let image = if name == "book.pdf" {
            self.pdf(dir, size)?
        } else {
            self.djvu(dir, size)?
        };
        Ok(image.map(|image| (image, true)))
    }

    fn pdf(&self, dir: &Path, size: CoverSize) -> Result<Option<Image>> {
        let Some(tool) = &self.mutool else {
            return Ok(None);
        };
        let (width, height) = size.dimensions();
        // MuPDF auto-detects other formats too. Only accept a PDF header.
        let mut prefix = Vec::new();
        File::open(dir.join("book.pdf"))?
            .take(1024)
            .read_to_end(&mut prefix)?;
        if !prefix.windows(5).any(|s| s == b"%PDF-") {
            return Ok(None);
        }
        let memory = if book_archive::is_low_memory_mode() {
            "134217728"
        } else {
            "268435456"
        };
        let mut command = tool.command(dir);
        command
            .args(["draw", "-q", "-L", "-m", memory, "-F", "ppm", "-w"])
            .arg(width.to_string())
            .arg("-h")
            .arg(height.to_string())
            .args(["-o", "cover.ppm", "book.pdf", "1"]);
        if !run_status(command, Instant::now() + Duration::from_secs(40))?.success() {
            return Ok(None);
        }
        raster::jpeg(&dir.join("cover.ppm"), size)
    }

    fn djvu(&self, dir: &Path, size: CoverSize) -> Result<Option<Image>> {
        let native = || -> Result<Option<Image>> {
            let mut command = Command::new(std::env::current_exe()?);
            command
                .current_dir(dir)
                .arg(DJVU_WORKER)
                .arg(match size {
                    CoverSize::Full => "full",
                    CoverSize::Thumbnail => "thumb",
                })
                .args(["book.djvu", "cover.ppm"]);
            if !run_status(command, Instant::now() + Duration::from_secs(15))?.success() {
                return Ok(None);
            }
            raster::jpeg(&dir.join("cover.ppm"), size)
        };
        let result = native();
        if matches!(result, Ok(Some(_))) {
            return result;
        }
        if self.ddjvu.is_none() {
            return result;
        }
        self.external_page(&dir.join("book.djvu"), dir, 1, size.dimensions(), 85)
    }

    fn external_page(
        &self,
        input: &Path,
        dir: &Path,
        page: usize,
        (width, height): (u32, u32),
        quality: u8,
    ) -> Result<Option<Image>> {
        let Some(tool) = &self.ddjvu else {
            return Ok(None);
        };
        let mut file = File::open(input)?;
        let mut header = [0; 25];
        if file.read_exact(&mut header).is_err()
            || &header[..8] != b"AT&TFORM"
            || !(&header[12..16] == b"DJVU"
                || (&header[12..20] == b"DJVMDIRM" && header[24] & 0x80 != 0))
        {
            return Ok(None);
        }
        // Streaming input gives DjVuLibre no base path for external components.
        file.rewind()?;
        let mut command = tool.command(dir);
        command
            .arg("-format=ppm")
            .arg(format!("-page={page}"))
            .arg(format!("-size={width}x{height}"))
            .args(["-", "fallback.ppm"]);
        log::debug!(target: "inpx::cover", "decoder=native-djvu status=failed fallback=ddjvu");
        if !run_status_with_input(
            command,
            file.into(),
            Instant::now() + Duration::from_secs(40),
        )?
        .success()
        {
            return Ok(None);
        }
        raster::encode(&dir.join("fallback.ppm"), (width, height), quality)
    }

    /// Decode in an isolated child. Page zero requests metadata, edge zero requests text.
    pub fn djvu_reader(
        &self,
        input: &Path,
        cache: &Path,
        page: usize,
        edge: u32,
    ) -> Result<(Vec<u8>, bool)> {
        if page > 10_000 || edge > 2560 || input.metadata()?.len() > MAX_DJVU_BYTES {
            return Err(Failure::Limit.into());
        }
        let temp = scratch::workspace(".image-", cache)?;
        let dir = temp.path();
        let _decoder = self.decoders.enter(dir)?;
        let output = dir.join("page");
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg(DJVU_READER)
            .arg(page.to_string())
            .arg(edge.to_string())
            .arg(input)
            .arg(&output);
        let status = run_status(command, Instant::now() + Duration::from_secs(30));
        if page == 0 || edge == 0 {
            if !status?.success() {
                return Err(Failure::InvalidType.into());
            }
            let mut data = Vec::new();
            File::open(output)?
                .take(4 * 1024 * 1024 + 1)
                .read_to_end(&mut data)?;
            if data.len() > 4 * 1024 * 1024 {
                return Err(Failure::Limit.into());
            }
            return Ok((data, false));
        }
        if status.is_ok_and(|s| s.success())
            && let Some(image) = raster::encode(&output, (edge, edge), 91)?
        {
            return Ok((image.bytes, output.with_extension("ocr").is_file()));
        }
        self.external_page(input, dir, page, (edge, edge), 91)?
            .map(|image| (image.bytes, false))
            .ok_or_else(|| Failure::InvalidType.into())
    }
}

pub fn unpack_scan(input: &Path, dir: &Path) -> Result<PathBuf> {
    match container::open(input, dir, true, false)? {
        Some(container::Content::Scan(name)) => Ok(dir.join(name)),
        _ => Err(Failure::Unsupported.into()),
    }
}
