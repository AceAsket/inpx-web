//! Metadata and thumbnails for local FB2s. Never publish a partial book in the
//! download cache: the reader and downloads must still get the complete FB2.
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    BookInfoResponse, Document, Element, GALLERY_BYTES, GALLERY_LIMIT, IMAGE_LIMIT, MAX_BYTES,
    Node, parse_document,
};
use crate::book_archive::{Failure, extract_input, input_directory, visit_image_entries};
use crate::book_delivery::{Book, LocalBooks};
use crate::book_source::{self, Input};
use crate::legacy_library_files::Covers;
use crate::library_sources::Source;
use crate::{Result, book_preview::AnnotationCache, fb2_prepare, file_stamp};

const GALLERY_SOURCE_LIMIT: u64 = 32 * 1024 * 1024;
mod disk;
mod lazy;
pub(super) use disk::Stage;
pub(crate) use lazy::{Illustration, ReaderImages};

fn references(node: &Element, ids: &mut BTreeSet<String>) {
    if node.name == "image" {
        for (key, value) in &node.attributes {
            if key.rsplit(':').next() == Some("href")
                && let Some(id) = value.trim().strip_prefix('#')
                && let Ok(id) = quick_xml::escape::unescape(id)
                && !id.is_empty()
                && id.len() <= 512
                && !id.contains(['/', '\\'])
                && !id.chars().any(char::is_control)
            {
                ids.insert(id.into_owned());
            }
        }
    }
    for child in &node.children {
        if let Node::Element(child) = child {
            references(child, ids);
        }
    }
}

#[derive(Default)]
pub(super) struct Summary {
    ids: BTreeSet<String>,
    words: u64,
    letters: u64,
}

impl Summary {
    pub(super) fn apply(&self, info: &mut BookInfoResponse) {
        if let Some(meta) = &mut info.annotation_meta {
            let stats = &mut meta["stats"];
            stats["words"] = self.words.into();
            stats["letters"] = self.letters.into();
            stats["pages"] = if self.words == 0 {
                0.0
            } else {
                ((self.words as f64 / 25.).round() / 10.).max(1.)
            }
            .into();
        }
    }
}

pub(super) fn in_body(stack: &[Element]) -> bool {
    stack.get(1).is_some_and(|e| e.name == "body")
}

fn descriptive(stack: &[Element]) -> bool {
    stack.get(2).is_some_and(|e| e.name == "epigraph")
        || stack.iter().skip(2).any(|e| e.name == "title")
}

pub(super) fn keep_text(stack: &[Element], summary: Option<&mut Summary>, text: &str) -> bool {
    let Some(s) = summary else { return true };
    if !in_body(stack) {
        return true;
    }
    for word in text.split(super::js_space).filter(|word| !word.is_empty()) {
        s.words += 1;
        s.letters += word.encode_utf16().count() as u64;
    }
    descriptive(stack)
}

pub(super) fn keep_node(stack: &[Element], node: &Element, summary: Option<&mut Summary>) -> bool {
    let Some(s) = summary else { return true };
    if node.name == "image" {
        references(node, &mut s.ids);
    }
    !in_body(stack)
        || descriptive(stack)
        || node.name == "title"
        || node.name == "epigraph"
        || (node.name == "section" && !node.children.is_empty())
}

struct Original {
    summary: Summary,
    doc: Document,
    size: u64,
    images: Vec<Input>,
    version: String,
    staged: Arc<Stage>,
    spans: Vec<std::ops::Range<u64>>,
}

fn resolve(book: &Book, source: &Source) -> Result<Input> {
    let name = format!(
        "{}.{}",
        book.file,
        book.extension().ok_or(Failure::InvalidType)?
    );
    Ok(book_source::resolve(&source.lib_dir, &book.folder, &name)?)
}

fn extract(
    cache: &Path,
    input: Input,
    preview: Option<&AnnotationCache>,
) -> Result<Option<tempfile::TempDir>> {
    let temp = tempfile::Builder::new()
        .prefix(".extract-")
        .tempdir_in(cache)?;
    let path = temp.path().join("book");
    let mut writer = BufWriter::new(File::create_new(&path)?);
    if let Some(preview) = preview {
        if !preview.extract_for_cover(input, &mut writer, MAX_BYTES)? {
            return Ok(None);
        }
    } else {
        extract_input(input, &mut writer, MAX_BYTES)?;
    }
    writer.flush()?;
    drop(writer);
    if fb2_prepare::normalize_bounded(&path, MAX_BYTES)?.is_none() {
        return Err(Failure::Unsupported.into());
    }
    Ok(Some(temp))
}

struct Inputs {
    input: Input,
    images: Vec<Input>,
    version: String,
}

impl Inputs {
    fn open(book: &Book, source: &Source) -> Result<Self> {
        let input = resolve(book, source)?;
        let images = book_source::image_inputs(&source.lib_dir, &book.folder, &book.file, &input)?;
        let mut digest = Sha256::new();
        digest.update(book.uid.as_bytes());
        for part in std::iter::once(&input).chain(&images) {
            digest.update(file_stamp::stamp(&part.file)?.to_string());
        }
        Ok(Self {
            input,
            images,
            version: format!("{:x}", digest.finalize()),
        })
    }

    fn read(self, books: &LocalBooks, cache: &Path, gallery: bool) -> Result<Option<Original>> {
        let version = format!("{}:fb2-lazy-v1", self.version);
        let _lock = books.reader_images.lock_build(&version);
        let staged = books.reader_images.staged(&version);
        self.read_staged(&books.reader_images, cache, gallery, staged, None)
    }

    fn read_staged(
        self,
        reader: &Arc<ReaderImages>,
        cache: &Path,
        gallery: bool,
        staged: Option<Arc<Stage>>,
        mut spans: Option<Vec<std::ops::Range<u64>>>,
    ) -> Result<Option<Original>> {
        let Self {
            input,
            images,
            version,
        } = self;
        let temp = match staged {
            Some(existing) => {
                existing.hit();
                existing
            }
            None => disk::prepare(reader, cache, input, &version)?,
        };
        let file = File::open(temp.path().join("book"))?;
        let size = file.metadata()?.len();
        if gallery && size > GALLERY_SOURCE_LIMIT {
            return Ok(None);
        }
        let mut summary = Summary::default();
        let doc = parse_document(
            BufReader::with_capacity(64 * 1024, file),
            !gallery,
            spans.as_mut(),
            Some(&mut summary),
        )?;
        Ok(Some(Original {
            summary,
            doc,
            staged: temp,
            spans: spans.unwrap_or_default(),
            size,
            images,
            version,
        }))
    }
}

impl Original {
    fn missing(&self) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        if !self.images.is_empty() {
            ids.clone_from(&self.summary.ids);
            ids.remove(self.doc.cover_id());
            for binary in self.doc.root.children("binary") {
                ids.remove(binary.attr("id"));
            }
        }
        ids
    }
}

impl LocalBooks {
    pub fn fb2_embedded_cover(
        &self,
        cache: &Path,
        book: &Book,
        source: &Source,
        decoder: &Covers,
    ) -> Result<Option<super::Image>> {
        let Some(temp) = extract(cache, resolve(book, source)?, Some(&self.previews))? else {
            return Ok(None);
        };
        decoder.embedded_file(&temp.path().join("book"), cache)
    }

    pub fn fb2_card(
        &self,
        cache: &Path,
        book: &Book,
        source: &Source,
        row: Value,
    ) -> Result<BookInfoResponse> {
        let original = Inputs::open(book, source)?
            .read(self, cache, false)?
            .ok_or(Failure::Missing)?;
        let mut missing = original.missing();
        let mut count = 0;
        let mut thumbnails = 0;
        for image in original.images {
            if missing.is_empty() {
                break;
            }
            let Some(stem) = image.member else { continue };
            let Ok(mut directory) = input_directory(&image.path, image.file) else {
                continue;
            };
            missing.retain(|id| {
                if !directory.has_image(&format!("{stem}/{id}")) {
                    return true;
                }
                count += 1;
                thumbnails += usize::from(super::gallery_id(id));
                false
            });
        }
        let mut card = original.doc.into_book_info(
            row,
            original.size,
            format!("{}:fb2-card-v1", original.version),
            String::new(),
            true,
        );
        original.summary.apply(&mut card);
        if let Some(meta) = &mut card.annotation_meta {
            let n = meta["stats"]["images"].as_u64().unwrap_or_default();
            meta["stats"]["images"] = (n + count).into();
        }
        card.gallery_count =
            Some((card.gallery_count.unwrap_or_default() + thumbnails).min(GALLERY_LIMIT));
        Ok(card)
    }

    pub fn fb2_gallery(
        &self,
        cache: &Path,
        book: &Book,
        source: &Source,
        decoder: &Covers,
    ) -> Result<Value> {
        let Some(original) = Inputs::open(book, source)?.read(self, cache, true)? else {
            return Ok(json!({"images":[],"limited":true,"omitted":1}));
        };
        let mut gallery = original.doc.embedded_gallery();
        let mut missing = original.missing();
        missing.retain(|id| super::gallery_id(id));
        for image in original.images {
            if missing.is_empty() {
                break;
            }
            let Some(stem) = image.member else { continue };
            let Ok(mut directory) = input_directory(&image.path, image.file) else {
                continue;
            };
            let remaining = GALLERY_LIMIT.saturating_sub(gallery.images.len() + gallery.omitted);
            let mut names = Vec::new();
            for id in &missing {
                let name = format!("{stem}/{id}");
                if !directory.has_image(&name) {
                    continue;
                }
                if names.len() == remaining {
                    gallery.omitted += 1;
                    break;
                }
                names.push(name);
            }
            let before = gallery.images.len() + gallery.omitted;
            visit_image_entries(
                &mut directory,
                &names,
                IMAGE_LIMIT as u64,
                |index, bytes| {
                    let id = &names[index][stem.len() + 1..];
                    let remaining = (GALLERY_BYTES - gallery.size).min(IMAGE_LIMIT);
                    let image = if remaining > 0 {
                        decoder
                            .browser_image(bytes, cache, remaining)
                            .ok()
                            .flatten()
                    } else {
                        None
                    };
                    gallery.add(id, image);
                    Ok(())
                },
            )?;
            gallery.omitted += before + names.len() - (gallery.images.len() + gallery.omitted);
            for name in &names {
                missing.remove(&name[stem.len() + 1..]);
            }
            if gallery.images.len() + gallery.omitted > GALLERY_LIMIT {
                break;
            }
        }
        Ok(gallery.response())
    }
}
