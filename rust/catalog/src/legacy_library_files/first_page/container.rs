use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use super::{COVER_LIMIT, Failure, Image, MAX_INPUT_BYTES, Result};
use crate::{book_archive::Directory, reader_document::fb2_cover};

mod rar;
pub(super) use rar::rar_cover;

const MAX_ENTRIES: usize = 1024;
const FBD_LIMIT: u64 = COVER_LIMIT as u64 * 2;

pub(super) enum Content {
    Cover(Image),
    Scan(&'static str),
}

#[derive(Default)]
struct Members {
    scan: Option<(String, &'static str)>,
    descriptions: Vec<String>,
    other_stems: HashSet<String>,
}

impl Members {
    fn add(&mut self, name: &str) {
        let Some((stem, ext)) = name.rsplit_once('.') else {
            return;
        };
        match ext.to_ascii_lowercase().as_str() {
            "pdf" | "djvu" | "djv" => {
                let output = if ext.eq_ignore_ascii_case("pdf") {
                    "book.pdf"
                } else {
                    "book.djvu"
                };
                self.scan.get_or_insert_with(|| (name.to_owned(), output));
            }
            "fbd" => self.descriptions.push(name.to_owned()),
            _ => {
                self.other_stems.insert(stem.to_ascii_lowercase());
            }
        }
    }

    fn description(&self) -> Option<&str> {
        if let [only] = self.descriptions.as_slice() {
            return Some(only);
        }
        // Several FBDs: require an unambiguous match, including the directory.
        let mut matches = self.descriptions.iter().filter(|name| {
            let stem = name.rsplit_once('.').unwrap().0;
            if let Some((scan, _)) = &self.scan {
                stem.eq_ignore_ascii_case(scan.rsplit_once('.').unwrap().0)
            } else {
                self.other_stems.contains(&stem.to_ascii_lowercase())
            }
        });
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
}

fn embedded(bytes: &[u8]) -> Option<Image> {
    Image::from_bytes_limited(fb2_cover(bytes)?, COVER_LIMIT)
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
    if !matches!(&zip, Directory::Zip(archive, _) if archive.len() <= MAX_ENTRIES) {
        return Ok(None);
    }
    let mut members = Members::default();
    zip.files(|name| {
        members.add(name);
        prefer_cover || members.scan.is_none()
    });
    if prefer_cover
        && let Some(fbd) = members.description()
        && let Ok(bytes) = zip.read(fbd, None, |len, reader| {
            if len > FBD_LIMIT {
                return Err(Failure::Limit);
            }
            let mut bytes = Vec::new();
            if reader.take(len + 1).read_to_end(&mut bytes)? as u64 != len {
                return Err(Failure::InvalidType);
            }
            Ok(bytes)
        })
        && let Some(image) = embedded(&bytes)
    {
        return Ok(Some(Content::Cover(image)));
    }
    let Some((name, output)) = members.scan else {
        return Ok(None);
    };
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
