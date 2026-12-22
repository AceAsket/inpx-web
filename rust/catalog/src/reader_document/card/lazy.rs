//! The client can select only a slot in the current book, never an archive path.
use std::collections::VecDeque;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::Value;

use super::super::{BookInfoResponse, CoverScan, GALLERY_LIMIT, Image, gallery_id, scan_binary};
use super::{
    Book, Covers, Failure, Inputs, LocalBooks, Original, Result, Source, Stage, book_source,
    input_directory, visit_image_entries,
};
use crate::fb2_sidecars::ASSET_LIMIT;

#[derive(Clone, Serialize)]
pub(crate) struct Illustration {
    id: String,
    width: u32,
    height: u32,
    #[serde(skip)]
    location: Location,
}

#[derive(Clone)]
enum Location {
    Embedded(Range<u64>),
    External(usize),
}

// The same disk budget covers embedded images and small plain books. An
// in-flight request can finish safely even after idle eviction.
const PLAIN_BOOK_LIMIT: u64 = 8 * 1024 * 1024;
const MAX_MANIFESTS: usize = 8;
const MAX_MANIFEST_BYTES: usize = 256 * 1024;

struct Manifest {
    version: String,
    images: Vec<Illustration>,
    staged: Option<Arc<Stage>>,
    disk_bytes: u64,
    // Encoded so a long contents list cannot retain an unbounded JSON tree.
    // Never cache catalogue rows, user preferences or the current cover URL.
    summary: std::sync::OnceLock<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct ReaderImages {
    entries: Mutex<VecDeque<Arc<Manifest>>>,
    builds: [Mutex<()>; 8],
    pub(super) policy: super::disk::Policy,
}

impl ReaderImages {
    pub(crate) fn release_idle(&self) {
        let entries = std::mem::take(&mut *self.entries.lock().unwrap_or_else(|e| e.into_inner()));
        // Only touch this reader's bounded set of recent files. Release the
        // entries lock first and skip copies still held by an active request.
        #[cfg(target_os = "linux")]
        if crate::book_archive::is_low_memory_mode() {
            for mut manifest in entries {
                if let Some(manifest) = Arc::get_mut(&mut manifest)
                    && let Some(stage) = manifest.staged.as_mut().and_then(Arc::get_mut)
                {
                    stage.release_idle_pages();
                }
            }
            return;
        }
        drop(entries);
    }

    pub(super) fn unpin_disk(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| !m.staged.as_ref().is_some_and(|s| s.persistent()));
    }

    fn lookup(&self, version: &str) -> Option<Arc<Manifest>> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|m| m.version == version)
            .cloned()
    }

    pub(super) fn staged(&self, version: &str) -> Option<Arc<Stage>> {
        self.lookup(version).and_then(|m| m.staged.clone())
    }

    fn build(
        self: &Arc<Self>,
        cache: &Path,
        inputs: Inputs,
        version: &str,
        headers: bool,
    ) -> Result<(Original, Arc<Manifest>)> {
        let existing = self.lookup(version);
        let staged = existing.as_ref().and_then(|m| m.staged.clone());
        let mut original = inputs
            .read_staged(self, cache, false, staged, Some(Vec::new()))?
            .ok_or(Failure::Missing)?;
        let images = original.illustrations(headers);
        let embedded = images
            .iter()
            .any(|i| matches!(i.location, Location::Embedded(_)));
        // Avoid unpacking a text-only book on every reopen. No payload is
        // retained in memory, and sidecar-only books need no backing file.
        let keep_file = original.staged.persistent()
            || embedded
            || (images.is_empty() && original.size <= PLAIN_BOOK_LIMIT);
        let manifest = Arc::new(Manifest {
            version: version.to_owned(),
            images,
            staged: keep_file.then(|| original.staged.clone()),
            disk_bytes: if keep_file { original.size } else { 0 },
            summary: std::sync::OnceLock::new(),
        });
        if (keep_file || !manifest.images.is_empty())
            && manifest
                .images
                .iter()
                .map(|i| i.id.len() + size_of::<Illustration>())
                .sum::<usize>()
                <= MAX_MANIFEST_BYTES
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.retain(|m| m.version != version);
            entries.push_front(manifest.clone());
            let mut disk = 0;
            entries.truncate(MAX_MANIFESTS);
            entries.retain(|m| {
                disk += m.disk_bytes;
                disk <= super::MAX_BYTES
            });
        }
        Ok((original, manifest))
    }

    pub(super) fn lock_build(&self, version: &str) -> std::sync::MutexGuard<'_, ()> {
        self.builds[version.as_bytes()[0] as usize % self.builds.len()]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
}

impl Original {
    fn illustrations(&mut self, headers: bool) -> Vec<Illustration> {
        let mut ids = std::mem::take(&mut self.summary.ids);
        let mut images = Vec::new();
        for (node, span) in self.doc.root.children("binary").zip(self.spans.drain(..)) {
            let Some(id) = ids.take(node.attr("id")) else {
                continue;
            };
            let mut prefix = String::new();
            if headers {
                node.text_chunks(&mut |s| prefix.push_str(s));
            }
            let (width, height) = STANDARD
                .decode(prefix)
                .ok()
                .and_then(|b| dimensions(&b))
                .unwrap_or_default();
            images.push(Illustration {
                id,
                width,
                height,
                location: Location::Embedded(span),
            });
        }
        for (index, input) in self.images.drain(..).enumerate() {
            if ids.is_empty() {
                break;
            }
            let Some(stem) = input.member else { continue };
            let Ok(mut directory) = input_directory(&input.path, input.file) else {
                continue;
            };
            ids.retain(|id| {
                let name = format!("{stem}/{id}");
                if !directory.has_image(&name) {
                    return true;
                }
                let (width, height) = if headers && images.len() < 256 {
                    directory
                        .image_header(&name)
                        .as_deref()
                        .and_then(dimensions)
                        .unwrap_or_default()
                } else {
                    (0, 0)
                };
                images.push(Illustration {
                    id: id.clone(),
                    width,
                    height,
                    location: Location::External(index),
                });
                false
            });
        }
        images
    }
}

impl LocalBooks {
    pub fn fb2_reader(
        &self,
        cache: &Path,
        book: &Book,
        source: &Source,
        row: Value,
        mut cover: String,
    ) -> Result<BookInfoResponse> {
        let inputs = Inputs::open(book, source)?;
        let version = format!("{}:fb2-lazy-v1", inputs.version);
        let (mut info, manifest, cover_id) = {
            let _guard = self.reader_images.lock_build(&version);
            if let Some(found) = self.reader_images.lookup(&version)
                && let Some(data) = found.summary.get()
                && let Some(stage) = &found.staged
                && stage.path().join("book").is_file()
            {
                stage.hit();
                let (contents, annotation_meta, id): (Vec<Value>, Option<Value>, String) =
                    serde_json::from_slice(data)?;
                let mut book = row;
                super::super::set_book_size(&mut book, found.disk_bytes);
                let mut result = BookInfoResponse::unsupported(book, false);
                result.streamed = Some(super::super::wire::Stream(stage.clone()));
                result.contents = contents;
                result.annotation_meta = annotation_meta;
                result.content_version = Some(version);
                (result, found, id)
            } else {
                let (original, manifest) =
                    self.reader_images.build(cache, inputs, &version, true)?;
                let id = original.doc.cover_id().to_owned();
                let mut result =
                    original
                        .doc
                        .into_book_info(row, original.size, version, String::new(), false);
                original.summary.apply(&mut result);
                result.document = None;
                result.streamed = Some(super::super::wire::Stream(original.staged));
                if manifest.staged.is_some() {
                    let data =
                        serde_json::to_vec(&(&result.contents, &result.annotation_meta, &id))?;
                    if data.len() <= 128 * 1024 {
                        let _ = manifest.summary.set(data);
                    }
                }
                (result, manifest, id)
            }
        };
        let images = &manifest.images;
        if !images.iter().any(|i| i.id == cover_id)
            && !book_source::cover_inputs(&source.lib_dir, &book.folder, &book.file)?
                .into_iter()
                .any(|part| {
                    part.member.is_some_and(|stem| {
                        input_directory(&part.path, part.file)
                            .is_ok_and(|mut dir| dir.has_image(&stem))
                    })
                })
        {
            cover.clear();
        }
        let gallery = images
            .iter()
            .filter(|i| i.id != cover_id && gallery_id(&i.id))
            .count();
        info.cover = cover;
        if let Some(meta) = &mut info.annotation_meta {
            meta["stats"]["images"] = images.len().into();
        }

        info.gallery_count = Some(gallery.min(GALLERY_LIMIT));
        info.lazy_images = Some(images.clone());
        Ok(info)
    }

    pub fn fb2_image(
        &self,
        cache: &Path,
        book: &Book,
        source: &Source,
        decoder: &Covers,
        version: &str,
        slot: usize,
    ) -> Result<Option<Image>> {
        let mut inputs = Inputs::open(book, source)?;
        if version != format!("{}:fb2-lazy-v1", inputs.version) {
            return Ok(None);
        }
        let manifest = if let Some(found) = self.reader_images.lookup(version) {
            found
        } else {
            // Coalesce a burst of requests when an old tab wakes after idle.
            let _guard = self.reader_images.lock_build(version);
            if let Some(found) = self.reader_images.lookup(version) {
                found
            } else {
                let fresh = Inputs::open(book, source)?;
                if fresh.version != inputs.version {
                    return Ok(None);
                }
                self.reader_images.build(cache, fresh, version, false)?.1
            }
        };
        let Some(image) = manifest.images.get(slot) else {
            return Ok(None);
        };
        let bytes = match &image.location {
            Location::External(index) => {
                if *index >= inputs.images.len() {
                    return Ok(None);
                }
                let input = inputs.images.swap_remove(*index);
                let Some(stem) = input.member else {
                    return Ok(None);
                };
                let mut dir = input_directory(&input.path, input.file)?;
                let mut data = None;
                visit_image_entries(
                    &mut dir,
                    &[format!("{stem}/{}", image.id)],
                    ASSET_LIMIT as u64,
                    |_, bytes| {
                        data = Some(bytes);
                        Ok(())
                    },
                )?;
                data
            }
            Location::Embedded(span) => {
                let temp = manifest.staged.as_ref().ok_or(Failure::Missing)?;
                let mut file = std::fs::File::open(temp.path().join("book"))?;
                file.seek(SeekFrom::Start(span.start))?;
                // Reuse the bounded FB2 decoder on exactly this element, including CDATA.
                let fragment = b"<FictionBook>"
                    .as_slice()
                    .chain(file.take(span.end - span.start))
                    .chain(b"</FictionBook>".as_slice());
                match scan_binary(BufReader::new(fragment), Some(&image.id), ASSET_LIMIT)? {
                    CoverScan::Found(data) => data,
                    CoverScan::Fallback => None,
                }
            }
        };
        match bytes {
            Some(bytes) => decoder.browser_image(bytes, cache, ASSET_LIMIT),
            None => Ok(None),
        }
    }
}

// Read only the size fields, never decode a frame during pagination.
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((
            u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?),
            u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?),
        ));
    }
    if bytes.starts_with(b"GIF") {
        return Some((
            u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?) as u32,
            u16::from_le_bytes(bytes.get(8..10)?.try_into().ok()?) as u32,
        ));
    }
    if bytes.starts_with(b"\xff\xd8") {
        let mut rest = bytes.get(2..)?;
        while rest.first() == Some(&0xff) {
            let marker = *rest.get(1)?;
            let len = u16::from_be_bytes(rest.get(2..4)?.try_into().ok()?) as usize;
            if matches!(marker,0xc0..=0xc3|0xc9..=0xcb) {
                return Some((
                    u16::from_be_bytes(rest.get(7..9)?.try_into().ok()?) as u32,
                    u16::from_be_bytes(rest.get(5..7)?.try_into().ok()?) as u32,
                ));
            }
            rest = rest.get(2 + len..)?;
        }
        return None;
    }
    // JPEG XL SizeHeader. The bit fields use at most 68 bits in little-endian order.
    let stream = if bytes.starts_with(b"\0\0\0\x0cJXL ") {
        let pos = bytes
            .windows(4)
            .position(|s| s == b"jxlc" || s == b"jxlp")?;
        bytes.get(
            pos + if &bytes[pos..pos + 4] == b"jxlp" {
                8
            } else {
                4
            }..,
        )?
    } else {
        bytes
    };
    let mut bits = u128::from_le_bytes(
        stream
            .strip_prefix(b"\xff\x0a")?
            .get(..16)?
            .try_into()
            .ok()?,
    );
    let mut read = |n: u32| {
        let value = bits as u32 & ((1 << n) - 1);
        bits >>= n;
        value
    };
    let small = read(1) != 0;
    let size = |read: &mut dyn FnMut(u32) -> u32| {
        if small {
            (read(5) + 1) * 8
        } else {
            let n = [9, 13, 18, 30][read(2) as usize];
            read(n) + 1
        }
    };
    let height = size(&mut read);
    if height > 65536 {
        return None;
    }
    let width = match read(3) {
        0 => size(&mut read),
        1 => height,
        2 => height * 12 / 10,
        3 => height * 4 / 3,
        4 => height * 3 / 2,
        5 => height * 16 / 9,
        6 => height * 5 / 4,
        _ => height * 2,
    };
    Some((width, height))
}
