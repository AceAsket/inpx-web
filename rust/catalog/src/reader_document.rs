use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::book_archive::Failure;
use crate::fb2_prepare::js_space;
use crate::{Result, book_cache};

mod binary;
mod card;
mod wire;
pub(crate) use card::ReaderImages;

#[path = "reader_speech.rs"]
mod speech;
pub use speech::{SpeechMode, SpeechPart, speech_anchor_key};

const MAX_BYTES: u64 = 500 * 1024 * 1024;
const GALLERY_LIMIT: usize = 18;
pub(crate) const IMAGE_LIMIT: usize = 2 * 1024 * 1024;
// A full cover is served on its own. A decoded JPEG XL cover can be much
// larger than a gallery thumbnail, particularly when encoded as PNG.
pub(crate) const COVER_LIMIT: usize = 16 * 1024 * 1024;
const GALLERY_BYTES: usize = 8 * 1024 * 1024;

enum Node {
    Element(Element),
    Text(u8, String),
}

impl Serialize for Node {
    fn serialize<S: Serializer>(&self, output: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Element(element) => element.serialize(output),
            Self::Text(kind, text) => (kind, text).serialize(output),
        }
    }
}

struct Element {
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<Node>,
}

#[derive(Serialize)]
struct ElementWire<'a>(u8, &'a str, Option<&'a [(String, String)]>, Children<'a>);

impl Serialize for Element {
    fn serialize<S: Serializer>(&self, output: S) -> std::result::Result<S::Ok, S::Error> {
        self.wire(None).serialize(output)
    }
}

impl Element {
    fn from_start(raw: &BytesStart<'_>) -> Result<Self> {
        let name = raw.name().as_ref().to_lowercase();
        let mut attributes = Vec::<(String, String)>::new();
        for attr in raw.attributes().with_checks(false) {
            let attr = attr?;
            let name = attr.key.as_ref().to_lowercase();
            let value = attr.value.replace(['\r', '\n', '\t'], " ");
            if let Some((_, current)) = attributes.iter_mut().find(|(key, _)| key == &name) {
                *current = value;
            } else {
                attributes.push((name, value));
            }
        }
        Ok(Self {
            name,
            attributes,
            children: Vec::new(),
        })
    }

    fn wire<'a>(&'a self, children: Option<Vec<&'a Node>>) -> ElementWire<'a> {
        let attrs = (!self.attributes.is_empty()).then_some(self.attributes.as_slice());
        let children = match children {
            Some(children) if children.is_empty() => Children::Empty,
            Some(children) => Children::Selected(children),
            None if self.children.is_empty() => Children::Empty,
            None => Children::All(&self.children),
        };
        ElementWire(1, &self.name, attrs, children)
    }

    fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Self> {
        self.children.iter().filter_map(move |child| match child {
            Node::Element(element) if element.name == name => Some(element),
            _ => None,
        })
    }

    fn child(&self, name: &str) -> Option<&Self> {
        match self
            .children
            .iter()
            .find(|child| matches!(child, Node::Element(element) if element.name == name))
        {
            Some(Node::Element(element)) => Some(element),
            _ => None,
        }
    }

    fn attr(&self, name: &str) -> &str {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map_or("", |(_, value)| value)
    }

    fn text_chunks(&self, visit: &mut impl FnMut(&str)) {
        for node in &self.children {
            match node {
                Node::Text(2 | 3, text) => visit(text),
                Node::Element(child) => child.text_chunks(visit),
                _ => (),
            }
        }
    }

    fn summary(&self) -> String {
        let mut words = String::new();
        self.text_chunks(&mut |text| {
            for word in text.split(js_space).filter(|part| !part.is_empty()) {
                if !words.is_empty() {
                    words.push(' ');
                }
                words.push_str(word);
            }
        });
        words
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Children<'a> {
    All(&'a [Node]),
    Selected(Vec<&'a Node>),
    Empty,
}

pub struct Document {
    root: Element,
}

pub struct BookInfoResponse {
    book: Value,
    cover: String,
    document: Option<Document>,
    streamed: Option<wire::Stream>,
    contents: Vec<Value>,
    annotation_meta: Option<Value>,
    content_version: Option<String>,
    gallery_count: Option<usize>,
    lazy_images: Option<Vec<card::Illustration>>,
    card: bool,
}

impl BookInfoResponse {
    pub fn has_annotation(&self) -> Option<bool> {
        self.document.as_ref().map(|doc| {
            doc.root
                .child("description")
                .and_then(|node| node.child("title-info"))
                .and_then(|node| node.child("annotation"))
                .is_some_and(|node| !node.summary().is_empty())
        })
    }

    pub fn unsupported(book: Value, card: bool) -> Self {
        Self {
            book,
            cover: String::new(),
            document: None,
            streamed: None,
            contents: Vec::new(),
            annotation_meta: None,
            content_version: None,
            gallery_count: None,
            lazy_images: None,
            card,
        }
    }

    fn gzip_key(&self) -> std::io::Result<[u8; 32]> {
        Ok(Sha256::digest(serde_json::to_vec(&(
            "reader-gzip-v1",
            &self.content_version,
            &self.book,
            &self.cover,
            &self.annotation_meta,
            &self.contents,
            &self.gallery_count,
            &self.lazy_images,
        ))?)
        .into())
    }

    /// Call only after authorization and metadata overrides, just like write_reader.
    pub fn cached_reader_gzip(&self) -> Option<(std::fs::File, u64)> {
        self.streamed
            .as_ref()?
            .0
            .cached_gzip(&self.gzip_key().ok()?)
    }

    pub fn write_reader(&self, out: &mut impl Write, gzip: bool) -> std::io::Result<()> {
        if !gzip {
            serde_json::to_writer(out, self)?;
            return Ok(());
        }
        let build = |target: &mut dyn Write| -> std::io::Result<()> {
            // JSON emits individual delimiters, tags and attributes. Feed the
            // compressor in blocks without flushing the deflate stream per block.
            let encoder = flate2::write::GzEncoder::new(target, flate2::Compression::fast());
            let mut json = std::io::BufWriter::with_capacity(64 * 1024, encoder);
            serde_json::to_writer(&mut json, self)?;
            json.into_inner().map_err(|e| e.into_error())?.finish()?;
            Ok(())
        };
        if let Some(stream) = &self.streamed {
            stream.0.gzip(&self.gzip_key()?, out, build)
        } else {
            build(out)
        }
    }

    pub fn book_object_mut(&mut self) -> Option<&mut Map<String, Value>> {
        self.book.as_object_mut()
    }
}

struct BookInfoBody<'a>(&'a BookInfoResponse);

impl Serialize for BookInfoBody<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let inner = self.0;
        if inner.document.is_some() || inner.streamed.is_some() {
            let mut map =
                serializer.serialize_map(Some(10 + usize::from(inner.lazy_images.is_some())))?;
            if let Some(images) = &inner.lazy_images {
                map.serialize_entry("lazyImages", images)?;
            }
            map.serialize_entry("annotationMeta", &inner.annotation_meta)?;
            map.serialize_entry("book", &inner.book)?;
            map.serialize_entry("contentVersion", &inner.content_version)?;
            map.serialize_entry("contents", &inner.contents)?;
            map.serialize_entry("cover", &inner.cover)?;
            if let Some(stream) = &inner.streamed {
                map.serialize_entry("fb2", stream)?;
            } else if let Some(document) = &inner.document {
                let selected=inner.card.then(||document.root.children.iter().filter(|node|
                    !matches!(node,Node::Element(element) if matches!(element.name.as_str(),"body"|"binary"))
                ).collect());
                map.serialize_entry("fb2", &[document.root.wire(selected)])?;
            }
            map.serialize_entry("galleryCount", &inner.gallery_count)?;
            map.serialize_entry("libraryRating", &Option::<()>::None)?;
            map.serialize_entry("reviews", &[(); 0][..])?;
            map.serialize_entry("reviewsDeferred", &inner.card)?;
            map.end()
        } else {
            let mut map = serializer.serialize_map(Some(7))?;
            map.serialize_entry("book", &inner.book)?;
            map.serialize_entry("contents", &inner.contents)?;
            map.serialize_entry("cover", &inner.cover)?;
            map.serialize_entry("fb2", &false)?;
            map.serialize_entry("libraryRating", &Option::<()>::None)?;
            map.serialize_entry("reviews", &[(); 0][..])?;
            map.serialize_entry("reviewsDeferred", &inner.card)?;
            map.end()
        }
    }
}

impl Serialize for BookInfoResponse {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut root = serializer.serialize_map(Some(1))?;
        root.serialize_entry("bookInfo", &BookInfoBody(self))?;
        root.end()
    }
}

fn set_book_size(book: &mut Value, size: u64) {
    if book["inpxSize"].is_null() && !book["size"].is_null() && book["size"] != size {
        book["inpxSize"] = book["size"].clone();
    }
    book["size"] = size.into();
}

impl Document {
    pub fn read(path: &Path) -> Result<Self> {
        let file = book_cache::regular_file(path, true)?.ok_or(Failure::Missing)?;
        if file.metadata()?.len() > MAX_BYTES {
            return Err(Failure::Limit.into());
        }
        parse_reader(BufReader::with_capacity(
            64 * 1024,
            file.take(MAX_BYTES + 1),
        ))
    }

    /// Streams an FB2 XML file to extract only the cover `<binary>` payload
    /// without building the full document DOM in memory.
    pub fn read_cover_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
        let file = book_cache::regular_file(path, true)?.ok_or(Failure::Missing)?;
        if file.metadata()?.len() > MAX_BYTES {
            return Err(Failure::Limit.into());
        }
        match scan_cover_bytes(BufReader::with_capacity(
            64 * 1024,
            file.take(MAX_BYTES + 1),
        ))? {
            CoverScan::Found(bytes) => Ok(bytes),
            CoverScan::Fallback => Ok(Self::read(path)?.cover_bytes()),
        }
    }

    pub fn into_book_info(
        self,
        mut book: Value,
        size: u64,
        version: String,
        cover: String,
        card: bool,
    ) -> BookInfoResponse {
        set_book_size(&mut book, size);
        let contents = self.contents();
        let annotation_meta = Some(self.annotation());
        let gallery_count = Some(self.images().count().min(GALLERY_LIMIT));
        BookInfoResponse {
            book,
            cover,
            document: Some(self),
            streamed: None,
            contents,
            annotation_meta,
            content_version: Some(version),
            gallery_count,
            lazy_images: None,
            card,
        }
    }

    pub fn book_info(
        &self,
        mut book: Value,
        size: u64,
        version: &str,
        cover: &str,
        card: bool,
    ) -> Result<Value> {
        let selected = card.then(|| self.root.children.iter().filter(|node|
            !matches!(node, Node::Element(element) if matches!(element.name.as_str(), "body" | "binary")))
            .collect());
        let fb2 = serde_json::to_value([self.root.wire(selected)])?;
        set_book_size(&mut book, size);
        let mut response = json!({"bookInfo":{
            "book":book,"cover":cover,"contents":self.contents(),
            "annotationMeta":self.annotation(),"contentVersion":version,
            "galleryCount":self.images().count().min(GALLERY_LIMIT),
            "reviews":[],"libraryRating":null,"reviewsDeferred":card,
        }});
        response["bookInfo"]["fb2"] = fb2;
        Ok(response)
    }

    fn contents(&self) -> Vec<Value> {
        fn collect(section: &Element, level: usize, rows: &mut Vec<Value>) {
            if rows.len() >= 200 {
                return;
            }
            if let Some(title) = section
                .child("title")
                .map(Element::summary)
                .filter(|title| !title.is_empty())
            {
                rows.push(json!({"title":title,"level":level}));
            }
            for child in section.children("section") {
                collect(child, level + 1, rows);
            }
        }
        let mut rows = Vec::new();
        for body in self
            .root
            .children("body")
            .filter(|body| !body.attr("name").trim().eq_ignore_ascii_case("notes"))
        {
            for section in body.children("section") {
                collect(section, 0, &mut rows);
            }
        }
        rows
    }

    fn annotation(&self) -> Value {
        let mut letters = 0;
        let mut words = 0;
        let mut epigraph = Vec::new();
        let mut author = String::new();
        for body in self.root.children("body") {
            body.text_chunks(&mut |text| {
                for word in text.split(js_space).filter(|part| !part.is_empty()) {
                    words += 1;
                    letters += word.encode_utf16().count();
                }
            });
            for entry in body.children("epigraph") {
                epigraph.extend(
                    entry
                        .children("p")
                        .map(Element::summary)
                        .filter(|part| !part.is_empty())
                        .take(12usize.saturating_sub(epigraph.len())),
                );
                if author.is_empty() {
                    author = entry
                        .child("text-author")
                        .map(Element::summary)
                        .unwrap_or_default();
                }
            }
        }
        let pages = if words == 0 {
            0.0
        } else {
            ((words as f64 / 25.0).round() / 10.0).max(1.0)
        };
        let images = self
            .root
            .children("binary")
            .filter(|node| {
                node.attr("content-type")
                    .to_ascii_lowercase()
                    .starts_with("image/")
            })
            .count();
        json!({"epigraph":epigraph,"epigraphAuthor":author,"stats":{"letters":letters,"words":words,"pages":pages,"images":images}})
    }

    fn cover_id(&self) -> &str {
        let Some(image) = self
            .root
            .child("description")
            .and_then(|node| node.child("title-info"))
            .and_then(|node| node.child("coverpage"))
            .and_then(|node| node.child("image"))
        else {
            return "";
        };
        image
            .attributes
            .iter()
            .find(|(key, _)| key == "href" || key.ends_with(":href"))
            .map_or("", |(_, value)| value.strip_prefix('#').unwrap_or(value))
            .trim()
    }

    pub fn cover(&self) -> Option<Image> {
        Image::from_bytes_limited(self.cover_bytes()?, COVER_LIMIT)
    }

    pub(crate) fn cover_bytes(&self) -> Option<Vec<u8>> {
        let cover = self.cover_id();
        if cover.is_empty() {
            return None;
        }
        self.root
            .children("binary")
            .find(|node| node.attr("id") == cover)
            .and_then(|node| image_bytes(node, COVER_LIMIT))
    }

    fn images(&self) -> impl Iterator<Item = &Element> {
        let cover = self.cover_id();
        self.root.children("binary").filter(move |node| {
            let id = node.attr("id");
            let mime = node.attr("content-type").to_ascii_lowercase();
            gallery_id(id)
                && id != cover
                && (mime.starts_with("image/") || mime == "application/octet-stream")
        })
    }

    pub fn gallery(&self) -> Value {
        self.embedded_gallery().response()
    }

    fn embedded_gallery(&self) -> Gallery {
        let mut gallery = Gallery::default();
        let mut seen = HashSet::new();
        for node in self.images() {
            let id = node.attr("id");
            if !seen.insert(id) {
                continue;
            }
            if seen.len() > GALLERY_LIMIT {
                gallery.omitted += 1;
                break;
            }
            gallery.add(id, decode_image(node));
        }
        gallery
    }
}

fn gallery_id(id: &str) -> bool {
    !id.is_empty()
        && id.encode_utf16().count() <= 128
        && !id
            .chars()
            .any(|c| c <= ' ' || "\u{7f}<>\u{22}'&\\".contains(c))
}

#[derive(Default)]
struct Gallery {
    images: Vec<Value>,
    omitted: usize,
    size: usize,
}

impl Gallery {
    fn add(&mut self, id: &str, image: Option<Image>) {
        if let Some(image) = image.filter(|image| self.size + image.bytes.len() <= GALLERY_BYTES) {
            self.size += image.bytes.len();
            self.images.push(json!({"id":id,"contentType":image.content_type,"data":STANDARD.encode(&image.bytes)}));
        } else {
            self.omitted += 1;
        }
    }

    fn response(self) -> Value {
        json!({"images":self.images,"limited":self.omitted>0,"omitted":self.omitted})
    }
}

pub struct Image {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

impl Image {
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        Self::from_bytes_limited(bytes, IMAGE_LIMIT)
    }

    pub(crate) fn from_bytes_limited(bytes: Vec<u8>, limit: usize) -> Option<Self> {
        if bytes.len() > limit {
            return None;
        }
        Some(Self {
            content_type: Self::detect_type(&bytes)?,
            bytes,
        })
    }

    pub(crate) fn detect_type(bytes: &[u8]) -> Option<&'static str> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some("image/png")
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            Some("image/jpeg")
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some("image/gif")
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Some("image/webp")
        } else {
            None
        }
    }

    pub fn stage(&self, directory: &Path) -> Result<PathBuf> {
        let target = self.stage_path(directory);
        if let Some(mut existing) = book_cache::regular_file(&target, false)? {
            let mut bytes = Vec::new();
            if existing.metadata()?.len() == self.bytes.len() as u64 {
                (&mut existing)
                    .take(self.bytes.len() as u64 + 1)
                    .read_to_end(&mut bytes)?;
            }
            if bytes != self.bytes {
                drop(existing);
                self.rebuild(directory)?;
            }
        } else {
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            file.write_all(&self.bytes)?;
            match file.persist_noclobber(&target) {
                Ok(_) => (),
                Err(error)
                    if error.error.kind() == std::io::ErrorKind::AlreadyExists
                        && book_cache::regular_file(&target, true)?.is_some() => {}
                Err(error) => return Err(error.error.into()),
            }
        }
        Ok(target)
    }

    fn stage_path(&self, directory: &Path) -> PathBuf {
        let digest = crate::crypto_support::hex(&Sha256::digest(&self.bytes));
        directory.join(format!("{digest}.reader-cover"))
    }

    pub fn rebuild(&self, directory: &Path) -> Result<bool> {
        let target = self.stage_path(directory);
        let existed = book_cache::regular_file(&target, false)?.is_some();
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        staged.write_all(&self.bytes)?;
        staged.persist(&target)?;
        Ok(existed)
    }
}

fn decode_image(node: &Element) -> Option<Image> {
    Image::from_bytes(image_bytes(node, IMAGE_LIMIT)?)
}

pub(crate) fn fb2_cover(bytes: &[u8]) -> Option<Vec<u8>> {
    let xml = crate::fb2_prepare::decode(bytes)?;
    match scan_cover_bytes(std::io::Cursor::new(xml.as_bytes())).ok()? {
        CoverScan::Found(bytes) => bytes,
        CoverScan::Fallback => parse(&xml).ok()?.cover_bytes(),
    }
}

enum CoverScan {
    Found(Option<Vec<u8>>),
    Fallback,
}

fn scan_cover_bytes(input: impl BufRead) -> Result<CoverScan> {
    scan_binary(input, None, COVER_LIMIT)
}

fn scan_binary(input: impl BufRead, id: Option<&str>, limit: usize) -> Result<CoverScan> {
    let mut reader = Reader::from_reader(binary::Input::new(input));
    let mut buf = Vec::with_capacity(4096);
    let mut depth = 0usize;
    let mut root_seen = false;
    let mut desc_state = if id.is_some() { 2u8 } else { 0u8 };
    let mut ti_state = 0u8;
    let mut cp_state = 0u8;
    let mut img_seen = false;
    let mut cover_id = id.map(str::to_owned);
    let mut early_binary = false;
    let maximum = limit.div_ceil(3) * 4;

    loop {
        buf.clear();
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|_| Failure::Unsupported)?;
        if reader.buffer_position() > MAX_BYTES {
            return Err(Failure::Limit.into());
        }
        let (raw, empty) = match event {
            Event::Start(raw) => (raw, false),
            Event::Empty(raw) => (raw, true),
            Event::End(_) => {
                if depth == 0 {
                    return Err(Failure::Unsupported.into());
                }
                if cp_state == 1 && depth == 4 {
                    cp_state = 2;
                } else if ti_state == 1 && depth == 3 {
                    ti_state = 2;
                } else if desc_state == 1 && depth == 2 {
                    desc_state = 2;
                    if cover_id.is_none() {
                        return Ok(CoverScan::Found(None));
                    }
                    if early_binary {
                        // The first matching binary wins, including out-of-order FB2.
                        return Ok(CoverScan::Fallback);
                    }
                }
                depth -= 1;
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        if !empty && depth >= 128 {
            return Err(Failure::Limit.into());
        }
        match depth {
            0 => {
                if root_seen || !raw.name().as_ref().eq_ignore_ascii_case("fictionbook") {
                    return Err(Failure::Unsupported.into());
                }
                root_seen = true;
                if empty {
                    return Ok(CoverScan::Found(None));
                }
                depth = 1;
            }
            1 => {
                let name = raw.name();
                let name = name.as_ref();
                if desc_state == 0 && name.eq_ignore_ascii_case("description") {
                    if empty {
                        return Ok(CoverScan::Found(None));
                    }
                    desc_state = 1;
                    depth = 2;
                } else if name.eq_ignore_ascii_case("binary") {
                    if desc_state < 2 {
                        early_binary = true;
                    } else if let Some(target) = cover_id.as_deref() {
                        let elem = Element::from_start(&raw)?;
                        if elem.attr("id") == target {
                            if empty {
                                return Ok(CoverScan::Found(Some(Vec::new())));
                            }
                            let mut encoded = Vec::new();
                            binary::visit(&mut reader, &mut buf, |chunk| {
                                let left = (maximum + 1).saturating_sub(encoded.len());
                                if left > 0 {
                                    encoded.extend(
                                        chunk
                                            .iter()
                                            .copied()
                                            .filter(|b| !b.is_ascii_whitespace())
                                            .take(left),
                                    );
                                }
                            })?;
                            let decoded = (encoded.len() <= maximum)
                                .then(|| STANDARD.decode(encoded).ok())
                                .flatten()
                                .filter(|bytes| bytes.len() <= limit);
                            return Ok(CoverScan::Found(decoded));
                        }
                    }
                    if !empty {
                        binary::visit(&mut reader, &mut buf, |_| {})?;
                    }
                } else if !empty {
                    depth = 2;
                }
            }
            2 => {
                if desc_state == 1
                    && ti_state == 0
                    && raw.name().as_ref().eq_ignore_ascii_case("title-info")
                {
                    if empty {
                        ti_state = 2;
                    } else {
                        ti_state = 1;
                        depth = 3;
                    }
                } else if !empty {
                    depth = 3;
                }
            }
            3 => {
                if ti_state == 1
                    && cp_state == 0
                    && raw.name().as_ref().eq_ignore_ascii_case("coverpage")
                {
                    if empty {
                        cp_state = 2;
                    } else {
                        cp_state = 1;
                        depth = 4;
                    }
                } else if !empty {
                    depth = 4;
                }
            }
            4 => {
                if cp_state == 1 && !img_seen && raw.name().as_ref().eq_ignore_ascii_case("image") {
                    img_seen = true;
                    let elem = Element::from_start(&raw)?;
                    let href = elem
                        .attributes
                        .iter()
                        .find(|(key, _)| key == "href" || key.ends_with(":href"))
                        .map_or("", |(_, value)| value.strip_prefix('#').unwrap_or(value))
                        .trim();
                    if !href.is_empty() {
                        cover_id = Some(href.to_owned());
                    }
                }
                if !empty {
                    depth = 5;
                }
            }
            _ => {
                if !empty {
                    depth += 1;
                }
            }
        }
    }
    if !root_seen || depth != 0 {
        return Err(Failure::Unsupported.into());
    }
    Ok(CoverScan::Found(None))
}

fn image_bytes(node: &Element, limit: usize) -> Option<Vec<u8>> {
    let maximum = limit.div_ceil(3) * 4;
    let mut encoded = String::new();
    node.text_chunks(&mut |text| {
        if encoded.len() <= maximum {
            encoded.extend(
                text.chars()
                    .filter(|ch| !js_space(*ch))
                    .take(maximum + 1 - encoded.len()),
            );
        }
    });
    if encoded.len() > maximum {
        return None;
    }
    STANDARD
        .decode(encoded)
        .ok()
        .filter(|bytes| bytes.len() <= limit)
}

fn parse(xml: &str) -> Result<Document> {
    let mut reader = Reader::from_str(xml);
    let mut stack = Vec::<Element>::new();
    let mut root = None;
    let mut text_start = None;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|_| Failure::Unsupported)?;
        if matches!(event, Event::Text(_) | Event::GeneralRef(_)) {
            text_start.get_or_insert(start);
            continue;
        }
        if let Some(first) = text_start.take()
            && let Some(element) = stack.last_mut()
        {
            let text = &xml[first..start];
            if !text.trim_matches(js_space).is_empty() {
                element.children.push(Node::Text(2, text.to_owned()));
            }
        }
        match event {
            Event::Start(raw) => {
                if stack.len() >= 128 {
                    return Err(Failure::Limit.into());
                }
                stack.push(Element::from_start(&raw)?);
            }
            Event::Empty(raw) => attach(&mut root, &mut stack, Element::from_start(&raw)?)?,
            Event::End(_) => {
                let element = stack.pop().ok_or(Failure::Unsupported)?;
                attach(&mut root, &mut stack, element)?;
            }
            Event::CData(text) => {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::Text(3, text.as_ref().into()));
                }
            }
            Event::Comment(text) => {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::Text(4, text.as_ref().into()));
                }
            }
            Event::Eof => break,
            _ => (),
        }
    }
    let root = root
        .filter(|element| element.name == "fictionbook" && stack.is_empty())
        .ok_or(Failure::Unsupported)?;
    Ok(Document { root })
}

fn parse_reader(input: impl BufRead) -> Result<Document> {
    parse_document(input, false, None, None)
}

fn parse_document(
    input: impl BufRead,
    metadata_only: bool,
    mut spans: Option<&mut Vec<std::ops::Range<u64>>>,
    mut summary: Option<&mut card::Summary>,
) -> Result<Document> {
    let mut reader = Reader::from_reader(binary::Input::new(input));
    let mut buf = Vec::with_capacity(4096);
    let mut stack = Vec::<Element>::new();
    let mut root = None;
    let mut text_buf = String::new();
    let mut has_text = false;
    loop {
        buf.clear();
        let start = reader.buffer_position();
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|_| Failure::Unsupported)?;
        if reader.buffer_position() > MAX_BYTES {
            return Err(Failure::Limit.into());
        }
        match event {
            Event::Text(raw) => {
                text_buf.push_str(raw.as_ref());
                has_text = true;
                continue;
            }
            Event::GeneralRef(raw) => {
                text_buf.push('&');
                text_buf.push_str(raw.as_ref());
                text_buf.push(';');
                has_text = true;
                continue;
            }
            other => {
                if has_text {
                    if !text_buf.trim_matches(js_space).is_empty()
                        && card::keep_text(&stack, summary.as_deref_mut(), &text_buf)
                        && let Some(element) = stack.last_mut()
                    {
                        element.children.push(Node::Text(2, text_buf.clone()));
                    }
                    text_buf.clear();
                    has_text = false;
                }
                match other {
                    Event::Start(raw) => {
                        if stack.len() >= 128 {
                            return Err(Failure::Limit.into());
                        }
                        let mut node = Element::from_start(&raw)?;
                        if metadata_only && stack.len() == 1 && node.name == "binary" {
                            // Only the first 258 decoded bytes are needed to size an image.
                            let mut header = Vec::new();
                            binary::visit(&mut reader, &mut buf, |chunk| {
                                if header.len() < 344 {
                                    header.extend(
                                        chunk
                                            .iter()
                                            .copied()
                                            .filter(|b| !b.is_ascii_whitespace())
                                            .take(344 - header.len()),
                                    );
                                }
                            })?;
                            if !header.is_empty() {
                                node.children.push(Node::Text(
                                    2,
                                    String::from_utf8_lossy(&header).into_owned(),
                                ));
                            }
                            if let Some(index) = &mut spans {
                                index.push(start..reader.buffer_position());
                            }
                            attach(&mut root, &mut stack, node)?;
                        } else {
                            stack.push(node);
                        }
                    }
                    Event::Empty(raw) => {
                        let node = Element::from_start(&raw)?;
                        if stack.len() == 1
                            && node.name == "binary"
                            && let Some(index) = &mut spans
                        {
                            index.push(start..reader.buffer_position());
                        }
                        if card::keep_node(&stack, &node, summary.as_deref_mut()) {
                            attach(&mut root, &mut stack, node)?;
                        }
                    }
                    Event::End(_) => {
                        let element = stack.pop().ok_or(Failure::Unsupported)?;
                        if card::keep_node(&stack, &element, summary.as_deref_mut()) {
                            attach(&mut root, &mut stack, element)?;
                        }
                    }
                    Event::CData(text) => {
                        if card::keep_text(&stack, summary.as_deref_mut(), text.as_ref())
                            && let Some(parent) = stack.last_mut()
                        {
                            parent.children.push(Node::Text(3, text.as_ref().into()));
                        }
                    }
                    Event::Comment(text) => {
                        if (summary.is_none() || !card::in_body(&stack))
                            && let Some(parent) = stack.last_mut()
                        {
                            parent.children.push(Node::Text(4, text.as_ref().into()));
                        }
                    }
                    Event::Eof => break,
                    _ => (),
                }
            }
        }
    }
    let root = root
        .filter(|element| element.name == "fictionbook" && stack.is_empty())
        .ok_or(Failure::Unsupported)?;
    Ok(Document { root })
}

fn attach(root: &mut Option<Element>, stack: &mut [Element], element: Element) -> Result<()> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(Node::Element(element));
    } else if root.is_some() {
        return Err(Failure::Unsupported.into());
    } else {
        *root = Some(element);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_parse_and_book_info_match_dom_value() -> Result<()> {
        let xml = r##"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns:l="http://www.w3.org/1999/xlink">
  <description>
    <title-info>
      <book-title>Книга &amp; Тест &#160; 1</book-title>
      <coverpage><image l:href="#c.png"/></coverpage>
    </title-info>
  </description>
  <body>
    <section>
      <title><p>Глава 1</p></title>
      <p>Привет &lt;мир&gt;<!-- comment --><![CDATA[cdata]]></p>
      <empty-line/>
    </section>
  </body>
  <binary id="c.png" content-type="image/png">iVBORw0KGgo=</binary>
</FictionBook>"##;
        let from_str = parse(xml)?;
        let from_reader = parse_reader(BufReader::new(xml.as_bytes()))?;
        for card in [false, true] {
            let book = json!({"_uid":"u1","size":10,"title":"T"});
            let expected = from_str.book_info(book.clone(), 42, "v1", "/c", card)?;
            let streamed = parse_reader(BufReader::new(xml.as_bytes()))?.into_book_info(
                book,
                42,
                "v1".into(),
                "/c".into(),
                card,
            );
            let actual: Value = serde_json::from_slice(&serde_json::to_vec(&streamed)?)?;
            assert_eq!(actual, expected);
        }
        assert_eq!(
            serde_json::to_value(&from_reader.root)?,
            serde_json::to_value(&from_str.root)?
        );
        Ok(())
    }

    #[test]
    fn two_pass_wire_and_card_match_original() -> Result<()> {
        let xml = r##"<?xml version="1.0"?><!-- preface --><FictionBook xmlns:l="l">
        <description><title-info><book-title>A &amp; B</book-title></title-info></description>
        <body><epigraph><p>First <emphasis>words</emphasis></p><text-author>Writer</text-author></epigraph>
        <section><title><p>Chapter 1</p></title><p>One &amp; two<!-- comment -->👍<![CDATA[three]]></p>
        <section><title>Sub</title><p></p><empty-line/><image l:href="#pic"/></section></section></body>
        <body name="notes"><section><title>Note</title><p>Note text</p></section></body>
        <binary id="pic" content-type="image/png">iVBORw0KGgo=</binary><binary id="skip"/>
        </FictionBook>"##;
        let temp = tempfile::tempdir()?;
        std::fs::write(temp.path().join("book"), xml)?;
        let stage = std::sync::Arc::new(card::Stage::Temporary(temp));
        let mut original = parse_reader(xml.as_bytes())?;
        let expected = original.book_info(json!({}), 42, "v", "", true)?;
        let mut summary = card::Summary::default();
        let result = parse_document(xml.as_bytes(), true, None, Some(&mut summary))?;
        let mut card = result.into_book_info(json!({}), 42, "v".to_string(), String::new(), true);
        summary.apply(&mut card);
        assert_eq!(serde_json::to_value(card)?, expected);
        original
            .root
            .children
            .retain(|n| !matches!(n,Node::Element(e) if e.name=="binary"));
        let stream = wire::Stream(stage);
        assert_eq!(
            serde_json::to_vec(&stream)?,
            serde_json::to_vec(&[original.root.wire(None)])?
        );
        Ok(())
    }

    #[test]
    fn targeted_binary_is_bounded_even_across_cdata_chunks() -> Result<()> {
        let input = br#"<FictionBook><binary id="a">YW<![CDATA[Jj]]></binary></FictionBook>"#;
        for size in 1..16 {
            let read = |limit| {
                scan_binary(
                    std::io::BufReader::with_capacity(size, input.as_slice()),
                    Some("a"),
                    limit,
                )
            };
            assert!(matches!(read(3)?, CoverScan::Found(Some(bytes)) if bytes == b"abc"));
            assert!(matches!(read(2)?, CoverScan::Found(None)));
        }
        Ok(())
    }

    #[test]
    fn streaming_cover_matches_dom_cover_across_cases() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cases = [
            // Normal cover with leading whitespace, other binaries before and after.
            r##"<FictionBook xmlns:l="http://www.w3.org/1999/xlink">
              <description><title-info><coverpage><image l:href="#cover.png"/></coverpage></title-info></description>
              <body><section><p>Large body text</p></section></body>
              <binary id="other.png">AAAA</binary>
              <binary id="cover.png" content-type="image/png">
                iVBORw0K Ggo=
              </binary>
              <binary id="tail.png">BBBB</binary>
            </FictionBook>"##,
            // No coverpage at all — stops right after </description>.
            r##"<FictionBook><description><title-info><book-title>No cover</book-title></title-info></description>
              <body><p>Body</p></body><binary id="x">iVBORw0KGgo=</binary></FictionBook>"##,
            // Non-empty <image></image> with duplicate href (last wins) and second description ignored.
            r##"<FictionBook>
              <description><title-info><coverpage><image href="#wrong" href="#right"></image></coverpage></title-info></description>
              <description><title-info><coverpage><image href="#ignored"/></coverpage></title-info></description>
              <binary id="right">iVBORw0KGgo=</binary>
            </FictionBook>"##,
            // Early <binary> before <description> triggers fallback and still matches DOM.
            r##"<FictionBook>
              <binary id="early.png">iVBORw0KGgo=</binary>
              <description><title-info><coverpage><image href="#early.png"/></coverpage></title-info></description>
            </FictionBook>"##,
            r##"<FictionBook>
              <binary id="dup">AAEE</binary>
              <description><title-info><coverpage><image href="#dup"/></coverpage></title-info></description>
              <binary id="dup">AAEC</binary>
            </FictionBook>"##,
            // Missing target binary.
            r##"<FictionBook>
              <description><title-info><coverpage><image href="#missing.png"/></coverpage></title-info></description>
              <binary id="other">iVBORw0KGgo=</binary>
            </FictionBook>"##,
        ];
        for (i, xml) in cases.iter().enumerate() {
            let path = dir.path().join(format!("case-{i}.fb2"));
            std::fs::write(&path, xml)?;
            let expected = Document::read(&path)?.cover_bytes();
            let actual = Document::read_cover_bytes(&path)?;
            assert_eq!(actual, expected, "case {i} mismatch");
            assert_eq!(fb2_cover(xml.as_bytes()), expected, "fb2_cover case {i}");
        }
        Ok(())
    }
}
