use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use super::{
    Book, COVER_LIMIT, Covers, Image, Result, Source, extract_input, read_png, run_status,
};
use crate::{
    book_archive::Failure, book_cache, book_source, crypto_support::hex, file_stamp, scratch,
};
use sha2::{Digest, Sha256};

pub const DJVU_WORKER: &str = "--inpx-djvu-cover";
pub const MAX_DJVU_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PDF_BYTES: u64 = 512 * 1024 * 1024;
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
}

impl PageSource {
    pub fn is_current(&self) -> bool {
        file_stamp::path_stamp(&self.path).is_ok_and(|stamp| stamp == self.stamp)
    }
}

// Keep the PNG in the usual content-addressed store. The small reference
// shares its eviction/cleanup policy and never contains a filesystem path.
fn reference(
    cache: &Path,
    input: &book_source::Input,
    stamp: &file_stamp::FileStamp,
    size: CoverSize,
) -> PathBuf {
    let (width, height) = size.dimensions();
    let mut hash = Sha256::new();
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
    (image.content_type == "image/png" && hex(&Sha256::digest(&image.bytes)) == digest)
        .then_some((image, path))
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
        let pdf = book.ext.eq_ignore_ascii_case("pdf");
        if !pdf && !book.ext.eq_ignore_ascii_case("djvu") && !book.ext.eq_ignore_ascii_case("djv") {
            return Ok(None);
        }
        let input = book_source::resolve(
            &source.lib_dir,
            &book.folder,
            &format!("{}.{}", book.file, book.ext),
        )?;
        let stamp = file_stamp::stamp(&input.file)?;
        let path = input.path.clone();
        let key = reference(cache, &input, &stamp, size);
        // A second request for the same page waits for the first publication.
        let _decoder = self.decoders.enter(&key)?;
        if rebuild {
            for variant in [CoverSize::Full, CoverSize::Thumbnail] {
                let file = reference(cache, &input, &stamp, variant);
                if book_cache::regular_file(&file, false)?.is_some() {
                    std::fs::remove_file(file)?;
                }
            }
        } else if let Some((image, image_path)) = cached(&key) {
            return Ok(Some((
                image,
                PageSource {
                    path,
                    stamp,
                    image_path,
                },
            )));
        }
        let Some(image) = self.render_page(input, cache, size, pdf)? else {
            return Ok(None);
        };
        if file_stamp::path_stamp(&path)? != stamp {
            return Err("Book changed while rendering its cover".into());
        }
        let image_path = image.stage(cache)?;
        let mut link = tempfile::NamedTempFile::new_in(cache)?;
        link.write_all(image_path.file_stem().unwrap().as_encoded_bytes())?;
        link.persist(&key)?;
        Ok(Some((
            image,
            PageSource {
                path,
                stamp,
                image_path,
            },
        )))
    }

    fn render_page(
        &self,
        input: book_source::Input,
        cache: &Path,
        size: CoverSize,
        pdf: bool,
    ) -> Result<Option<Image>> {
        let (name, limit, pdf_tool) = if pdf {
            let Some(tool) = &self.mutool else {
                return Ok(None);
            };
            ("book.pdf", MAX_PDF_BYTES, Some(tool))
        } else {
            ("book.djvu", MAX_DJVU_BYTES, None)
        };
        let temp = scratch::workspace(".image-", cache)?;
        let path = temp.path().join(name);
        let mut file = BufWriter::new(File::create_new(&path)?);
        match extract_input(input, &mut file, limit) {
            Ok(()) => file.flush()?,
            Err(Failure::Limit) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        drop(file);
        let command = if let Some(tool) = pdf_tool {
            let (width, height) = size.dimensions();
            // MuPDF auto-detects other formats too. Only accept a PDF header.
            let mut prefix = Vec::new();
            File::open(&path)?.take(1024).read_to_end(&mut prefix)?;
            if !prefix.windows(5).any(|s| s == b"%PDF-") {
                return Ok(None);
            }
            let mut command = tool.command(temp.path());
            command
                .args(["draw", "-q", "-L", "-m", "134217728", "-F", "png", "-w"])
                .arg(width.to_string())
                .arg("-h")
                .arg(height.to_string())
                .args(["-o", "cover.png", name, "1"]);
            command
        } else {
            let mut command = Command::new(std::env::current_exe()?);
            command
                .current_dir(temp.path())
                .arg(DJVU_WORKER)
                .arg(match size {
                    CoverSize::Full => "full",
                    CoverSize::Thumbnail => "thumb",
                })
                .arg(name)
                .arg("cover.png");
            command
        };
        let status = run_status(command, Instant::now() + Duration::from_secs(15))?;
        if !status.success() {
            return Ok(None);
        }
        read_png(&temp.path().join("cover.png"), COVER_LIMIT)
    }
}
