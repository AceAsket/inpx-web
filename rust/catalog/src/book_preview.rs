use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};
use std::sync::LazyLock;

use flate2::bufread::MultiGzDecoder;
use quick_xml::{Reader, escape, events::Event};
use regex::Regex;
use serde_json::{Value, json};

use crate::book_archive::{Failure, PreviewMember, preview_epub, read_member};
use crate::book_delivery::Book;
use crate::book_metadata::{self, FB2_PREFIX, trim_incomplete_utf8};
use crate::library_sources::Source;
use crate::{book_source, fb2_prepare};

mod cache;
mod epub_cache;
mod sidecar;
pub use cache::{AnnotationCache, MissingCover, OpdsPreview, PagePreviewLimits};

pub(crate) const EPUB_BYTES: u64 = 32 * 1024 * 1024;
const ANNOTATION_CHARS: usize = 6000;
// Most FB2 descriptions fit in the first few KiB. Keep the decoder's
// read-ahead in step with the parser, including for solid PPMd archives.
const FB2_FIRST_READ: usize = 2048;

struct Preview {
    data: Value,
    sidecar: Option<sidecar::Source>,
    // Only a fully parsed FB2 description can rule out an embedded cover.
    no_cover: bool,
}

fn web_response(
    uid: &str,
    book: Option<&Book>,
    sources: &[Source],
    read: impl FnOnce(book_source::Input, &'static str) -> Result<Value, Failure>,
) -> Value {
    let result = book.map_or_else(
        || Ok(response("unavailable", "")),
        |book| {
            let Some(ext) = preview_format(&book.ext) else {
                return Ok(response("unsupported", ""));
            };
            read(open(book, sources)?, ext)
        },
    );
    let mut result = match result {
        Ok(value) => value,
        Err(Failure::Limit) => response("limited", ""),
        Err(_) => response("unavailable", ""),
    };
    result["bookUid"] = uid.into();
    json!({"bookPreview":result})
}

pub fn read(uid: &str, book: Option<&Book>, sources: &[Source]) -> Value {
    web_response(uid, book, sources, |input, ext| {
        preview(input, ext, None).map(|preview| preview.data)
    })
}

fn preview_format(ext: &str) -> Option<&'static str> {
    ["fb2", "epub"]
        .into_iter()
        .find(|format| ext.eq_ignore_ascii_case(format))
}

fn open(book: &Book, sources: &[Source]) -> Result<book_source::Input, Failure> {
    let source = book.source(sources).ok_or(Failure::Missing)?;
    let extension = book.extension().ok_or(Failure::InvalidType)?;
    Ok(book_source::resolve(
        &source.lib_dir,
        &book.folder,
        &format!("{}.{extension}", book.file),
    )?)
}

fn preview(
    input: book_source::Input,
    ext: &str,
    cache: Option<&AnnotationCache>,
) -> Result<Preview, Failure> {
    if let Some(member) = input.member {
        if ext == "epub" {
            let file = preview_epub(&input.path, input.file, &member)?;
            return epub_cache::read(
                BufReader::new(file),
                cache,
                Some((&input.path, &member, false)),
            );
        }
        return read_member(&input.path, input.file, &member, |_, reader| {
            fb2(BufReader::with_capacity(FB2_FIRST_READ, reader))
        });
    }
    if ext == "fb2" {
        return fb2(BufReader::new(input.file));
    }
    if input.file.metadata()?.len() > EPUB_BYTES {
        return Err(Failure::Limit);
    }
    Ok(epub_preview(book_metadata::read_epub(
        BufReader::new(input.file),
        false,
    )?))
}

fn member_preview(
    ext: &str,
    member: PreviewMember<'_>,
    cache: Option<&AnnotationCache>,
    source: Option<(&std::path::Path, &str, bool)>,
) -> Result<Preview, Failure> {
    match member {
        PreviewMember::Epub(file) => epub_cache::read(BufReader::new(file), cache, source),
        PreviewMember::Stream(_, reader) if ext == "fb2" => {
            fb2(BufReader::with_capacity(FB2_FIRST_READ, reader))
        }
        PreviewMember::Stream(size, reader) => {
            let bytes = book_metadata::bounded(size, EPUB_BYTES, reader)?;
            epub_cache::read(std::io::Cursor::new(bytes), cache, None)
        }
    }
}

fn epub_preview(data: Value) -> Preview {
    let mut result = annotation(data["description"].as_str().unwrap_or_default(), false);
    let tags = tokens(
        data["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str),
    );
    details(
        &mut result,
        year(data["publishedYear"].as_str().unwrap_or_default()),
        tags,
        Vec::new(),
    );
    Preview {
        data: result,
        sidecar: None,
        no_cover: false,
    }
}

fn fb2(mut input: impl BufRead) -> Result<Preview, Failure> {
    if input.fill_buf()?.starts_with(b"\x1f\x8b") {
        fb2_prefix(MultiGzDecoder::new(input))
    } else {
        fb2_prefix(input)
    }
}

fn fb2_prefix(mut input: impl Read) -> Result<Preview, Failure> {
    let mut bytes = Vec::with_capacity(FB2_FIRST_READ);
    // A closing tag in a comment or CDATA is not enough. Stop only when
    // the XML parser has actually reached the end of the description.
    loop {
        let chunk = bytes
            .len()
            .max(FB2_FIRST_READ)
            .min(FB2_PREFIX as usize - bytes.len());
        let read = input.by_ref().take(chunk as u64).read_to_end(&mut bytes)?;
        let done = read < chunk || bytes.len() == FB2_PREFIX as usize;
        if (done || memchr::memmem::find(&bytes, b"description").is_some())
            && let Some(xml) = fb2_prepare::decode(trim_incomplete_utf8(&bytes))
        {
            let (preview, complete) = parse_fb2(&xml);
            if complete || done {
                return Ok(preview);
            }
        }
        if done {
            return Err(Failure::Unsupported);
        }
    }
}

#[test]
fn preview_stops_early_but_reads_past_a_false_closing_tag() {
    for padding in [0, 9000] {
        let book = format!(
            "<FictionBook><description><!-- </description> {} --><title-info><annotation><p>Полный текст</p></annotation></title-info></description><body>{}</body></FictionBook>",
            " ".repeat(padding),
            "x".repeat(65536)
        );
        let mut reader = std::io::Cursor::new(book.as_bytes());
        let preview = member_preview(
            "fb2",
            PreviewMember::Stream(book.len() as u64, &mut reader),
            None,
            None,
        )
        .unwrap();
        assert_eq!(preview.data["annotation"], "Полный текст");
        assert_eq!(reader.position(), if padding == 0 { 2048 } else { 16384 });
    }
}

fn parse_fb2(xml: &str) -> (Preview, bool) {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut path = Vec::<String>::new();
    let mut preview = Fb2Preview::default();
    let mut complete = false;
    let mut description_closed = false;
    let mut cover_image = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) => {
                let label = local_name(tag.name().as_ref());
                path.push(label);
                if path.len() > 128 {
                    break;
                }
                if path.len() == 1 {
                    preview.root = path[0] == "fictionbook";
                }
                if path.len() == 5 && path[3] == "coverpage" && path[4] == "image" {
                    cover_image = true;
                }
                if path.len() == 2 && preview.root && matches!(path[1].as_str(), "body" | "binary")
                {
                    complete = true;
                    preview.finished = !preview.found;
                    break;
                }
                if let [root, description, info, field] = path.as_slice()
                    && root == "fictionbook"
                    && description == "description"
                    && info == "title-info"
                {
                    if field == "annotation" {
                        preview.found = true;
                    }
                    if field == "date" {
                        for attr in tag
                            .attributes()
                            .flatten()
                            .filter(|attr| attr.key.as_ref() == "value")
                        {
                            if let Ok(value) =
                                attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            {
                                preview.date_value = value.into_owned();
                            }
                        }
                    }
                }
                if preview.in_annotation(&path) && path.len() > 4 && block(path.last().unwrap()) {
                    preview.annotation.push_str("\n\n");
                }
            }
            Ok(Event::End(_)) => {
                if preview.in_annotation(&path) {
                    if path.len() == 4 {
                        preview.finished = true;
                    } else if block(path.last().unwrap()) {
                        preview.annotation.push_str("\n\n");
                    }
                }
                if let [root, description, info, field] = path.as_slice()
                    && root == "fictionbook"
                    && description == "description"
                    && info == "title-info"
                    && field == "genre"
                {
                    if !preview.genre.trim().is_empty() && preview.genres.len() < 12 {
                        preview.genres.push(std::mem::take(&mut preview.genre));
                    }
                    preview.genre.clear();
                }
                if path.len() == 2 && preview.root && path[1] == "description" {
                    complete = true;
                    description_closed = true;
                    preview.finished |= !preview.found;
                    break;
                }
                path.pop();
            }
            Ok(Event::Text(data)) => preview.text(&path, data.as_ref()),
            Ok(Event::CData(data)) => preview.text(&path, data.as_ref()),
            Ok(Event::GeneralRef(data)) => {
                if let Ok(Some(ch)) = data.resolve_char_ref() {
                    preview.text(&path, ch.encode_utf8(&mut [0; 4]));
                } else if let Some(value) = escape::resolve_predefined_entity(data.as_ref()) {
                    preview.text(&path, value);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => (),
        }
    }
    if !preview.root {
        return (
            Preview {
                data: response("unavailable", ""),
                sidecar: None,
                no_cover: false,
            },
            false,
        );
    }
    let mut result = annotation(&preview.annotation, !preview.finished || preview.limited);
    let year = [&preview.publication, &preview.date_value, &preview.date]
        .into_iter()
        .map(|value| year(value))
        .find(|year| !year.is_empty())
        .unwrap_or_default();
    details(
        &mut result,
        year,
        tokens(preview.keywords.split([',', ';', '\n'])),
        tokens(preview.genres.iter().map(String::as_str)),
    );
    (
        Preview {
            data: result,
            sidecar: None,
            no_cover: description_closed && !cover_image,
        },
        complete,
    )
}

#[derive(Default)]
struct Fb2Preview {
    annotation: String,
    publication: String,
    date: String,
    date_value: String,
    keywords: String,
    genre: String,
    genres: Vec<String>,
    root: bool,
    found: bool,
    finished: bool,
    limited: bool,
}

impl Fb2Preview {
    fn in_annotation(&self, path: &[String]) -> bool {
        self.found
            && path.get(3).is_some_and(|field| field == "annotation")
            && path[2] == "title-info"
            && path[1] == "description"
            && self.root
    }

    fn text(&mut self, path: &[String], value: &str) {
        if self.in_annotation(path) && !self.limited {
            static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\t\r\n ]+").unwrap());
            let value = SPACE.replace_all(value, " ");
            self.annotation.push_str(if self.annotation.is_empty() {
                value.trim_start()
            } else {
                &value
            });
            if self.annotation.encode_utf16().count() > ANNOTATION_CHARS {
                self.limited = true;
            }
        }
        let [root, description, info, field] = path else {
            return;
        };
        if root != "fictionbook" || description != "description" {
            return;
        }
        let (value_for_field, limit): (_, usize) = match (info.as_str(), field.as_str()) {
            ("title-info", "keywords") => (&mut self.keywords, 1200),
            ("title-info", "date") => (&mut self.date, 64),
            ("title-info", "genre") => (&mut self.genre, 120),
            ("publish-info", "year") => (&mut self.publication, 32),
            _ => return,
        };
        value_for_field.push_str(clip(
            value,
            limit.saturating_sub(value_for_field.encode_utf16().count()),
        ));
    }
}

fn local_name(tag: &str) -> String {
    tag.rsplit(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn block(tag: &str) -> bool {
    matches!(tag, "p" | "subtitle" | "empty-line" | "stanza")
}

fn annotation(value: &str, limited: bool) -> Value {
    static CONTROLS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]").unwrap());
    static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\t\r ]+").unwrap());
    static EDGES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" *\n *").unwrap());
    static LINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());
    let clean = CONTROLS.replace_all(value, "");
    let clean = SPACE.replace_all(&clean, " ");
    let clean = EDGES.replace_all(&clean, "\n");
    let clean = LINES.replace_all(&clean, "\n\n");
    let clean = clean.trim_matches(fb2_prepare::js_space);
    let text = clip(clean, ANNOTATION_CHARS);
    let status = if limited || text.len() < clean.len() {
        "limited"
    } else if text.is_empty() {
        "empty"
    } else {
        "ready"
    };
    response(status, text)
}

fn clip(value: &str, limit: usize) -> &str {
    let mut count = 0;
    for (index, ch) in value.char_indices() {
        count += ch.len_utf16();
        if count > limit {
            return &value[..index];
        }
    }
    value
}

fn tokens<'a>(values: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    values
        .map(|value| clip(value.trim(), 120))
        .filter(|value| !value.is_empty() && seen.insert(*value))
        .take(12)
        .collect()
}

pub fn publication_year(row: &Value) -> Option<u16> {
    ["publishedYear", "year"].iter().find_map(|field| {
        let value = &row[*field];
        if let Some(number) = value.as_u64() {
            return (1000..=9999).contains(&number).then_some(number as u16);
        }
        year(value.as_str()?).parse().ok()
    })
}

fn year(value: &str) -> &str {
    let value = value.trim();
    value
        .get(..4)
        .filter(|year| {
            !year.starts_with('0')
                && year.bytes().all(|byte| byte.is_ascii_digit())
                && value[4..]
                    .chars()
                    .next()
                    .is_none_or(|ch| matches!(ch, '-' | '/' | '.') || fb2_prepare::js_space(ch))
        })
        .unwrap_or_default()
}

fn details(value: &mut Value, year: &str, tags: Vec<&str>, genres: Vec<&str>) {
    if !year.is_empty() {
        value["publishedYear"] = year.into();
    }
    if !tags.is_empty() {
        value["keywords"] = tags.join(", ").into();
    }
    if !genres.is_empty() {
        value["genres"] = json!(genres);
    }
}

fn response(status: &str, text: &str) -> Value {
    json!({"annotation":text,"annotationStatus":status,"annotationLimited":status=="limited"})
}
