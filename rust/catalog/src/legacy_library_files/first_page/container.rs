use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use super::{COVER_LIMIT, Failure, Image, MAX_INPUT_BYTES, Result};
use crate::{book_archive::Directory, reader_document::fb2_cover};

pub(super) enum Content {
    Cover(Image),
    Scan(&'static str),
}

// One inner ZIP only. Never materialize entry paths from the archive.
pub(super) fn open(
    input: &Path,
    dir: &Path,
    pdf_enabled: bool,
    prefer_cover: bool,
) -> Result<Option<Content>> {
    let source = BufReader::new(File::open(input)?);
    let Ok(mut zip) = Directory::open(source, false) else {
        return Ok(None);
    };
    if !matches!(&zip, Directory::Zip(archive, _) if archive.len() <= 1024) {
        return Ok(None);
    }
    let mut scan = None;
    let mut descriptions = Vec::new();
    zip.files(|name| {
        if let Some((_, ext)) = name.rsplit_once('.') {
            match ext.to_ascii_lowercase().as_str() {
                "pdf" if scan.is_none() => scan = Some((name.to_owned(), "book.pdf")),
                "djvu" | "djv" if scan.is_none() => scan = Some((name.to_owned(), "book.djvu")),
                "fbd" if prefer_cover => descriptions.push(name.to_owned()),
                _ => {}
            }
        }
        true
    });
    let Some((name, output)) = scan else {
        return Ok(None);
    };
    let stem = name.rsplit_once('.').unwrap().0;
    let fbd = descriptions
        .iter()
        .find(|f| {
            f.rsplit_once('.')
                .is_some_and(|(base, _)| base.eq_ignore_ascii_case(stem))
        })
        .or_else(|| {
            if descriptions.len() == 1 {
                descriptions.first()
            } else {
                None
            }
        });
    if let Some(fbd) = fbd
        && let Ok(bytes) = zip.read(fbd, None, |len, reader| {
            if len > COVER_LIMIT as u64 * 2 {
                return Err(Failure::Limit);
            }
            let mut bytes = Vec::new();
            if reader.take(len + 1).read_to_end(&mut bytes)? as u64 != len {
                return Err(Failure::InvalidType);
            }
            Ok(bytes)
        })
        && let Some(bytes) = fb2_cover(&bytes)
        && let Some(image) = Image::from_bytes_limited(bytes, COVER_LIMIT)
    {
        return Ok(Some(Content::Cover(image)));
    }
    if output == "book.pdf" && !pdf_enabled {
        return Ok(None);
    }
    let mut target = BufWriter::new(File::create_new(dir.join(output))?);
    match zip.read(&name, None, |len, reader| {
        if len > MAX_INPUT_BYTES {
            return Err(Failure::Limit);
        }
        if io::copy(&mut reader.take(len + 1), &mut target)? != len {
            return Err(Failure::InvalidType);
        }
        Ok(())
    }) {
        Ok(()) => target.flush()?,
        Err(Failure::Limit | Failure::InvalidType) => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    Ok(Some(Content::Scan(output)))
}
