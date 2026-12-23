use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use super::{
    Book, COVER_LIMIT, Covers, Image, Result, Source, extract_input, read_png, run_status,
};
use crate::{book_archive::Failure, book_source, scratch};

pub const DJVU_WORKER: &str = "--inpx-djvu-cover";
pub const PAGE_WIDTH: u32 = 512;
pub const PAGE_HEIGHT: u32 = 768;
pub const MAX_DJVU_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PDF_BYTES: u64 = 512 * 1024 * 1024;

impl Covers {
    /// Only reached after checking the library's own cover. A preview must
    /// never stage an entire scanned book in the permanent download cache.
    pub fn first_page(&self, book: &Book, source: &Source, cache: &Path) -> Result<Option<Image>> {
        let (name, limit, pdf_tool) = if book.ext.eq_ignore_ascii_case("pdf") {
            let Some(tool) = &self.mutool else {
                return Ok(None);
            };
            ("book.pdf", MAX_PDF_BYTES, Some(tool))
        } else if book.ext.eq_ignore_ascii_case("djvu") || book.ext.eq_ignore_ascii_case("djv") {
            ("book.djvu", MAX_DJVU_BYTES, None)
        } else {
            return Ok(None);
        };
        let input = book_source::resolve(
            &source.lib_dir,
            &book.folder,
            &format!("{}.{}", book.file, book.ext),
        )?;
        let temp = scratch::workspace(".image-", cache)?;
        let _decoder = self.decoders.enter(temp.path())?;
        let path = temp.path().join(name);
        let mut file = BufWriter::new(File::create_new(&path)?);
        match extract_input(input, &mut file, limit) {
            Ok(()) => file.flush()?,
            Err(Failure::Limit) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        drop(file);
        let command = if let Some(tool) = pdf_tool {
            // MuPDF auto-detects other formats too. Only accept a PDF header.
            let mut prefix = Vec::new();
            File::open(&path)?.take(1024).read_to_end(&mut prefix)?;
            if !prefix.windows(5).any(|s| s == b"%PDF-") {
                return Ok(None);
            }
            let mut command = tool.command(temp.path());
            command
                .args(["draw", "-q", "-L", "-m", "134217728", "-F", "png", "-w"])
                .arg(PAGE_WIDTH.to_string())
                .arg("-h")
                .arg(PAGE_HEIGHT.to_string())
                .args(["-o", "cover.png", name, "1"]);
            command
        } else {
            let mut command = Command::new(std::env::current_exe()?);
            command
                .current_dir(temp.path())
                .arg(DJVU_WORKER)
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
