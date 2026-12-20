//! FLibrary's optional etc/annotations.7z contains one XML file per
//! physical book archive. Never look up a book by its numeric ID alone.
use super::{Preview, annotation, book_metadata};
use crate::book_archive::{PreviewMember, visit_preview_members_limited};
use crate::book_source::open_within;
use crate::file_stamp::{FileStamp, stamp};
use quick_xml::{Reader, events::Event};
use std::path::{Path, PathBuf};

const MAX_FOLDER: u64 = 4 * 1024 * 1024;
const MAX_TEXT: usize = 64 * 1024;

pub(super) struct Source {
    path: PathBuf,
    version: FileStamp,
    pub(super) retry_after: Option<std::time::Instant>,
}

impl Source {
    pub(super) fn current(&self) -> bool {
        self.path
            .parent()
            .and_then(Path::parent)
            .and_then(|root| open_within(root, &self.path).ok())
            .and_then(|file| stamp(&file).ok())
            .is_some_and(|version| version == self.version)
    }
}

pub(super) fn read(archive: &Path, member: &str) -> Option<Preview> {
    let root = archive.parent()?;
    let folder = archive.file_name()?.to_str()?;
    // Only the format check ignores case. Keep exact archive and member
    // names for both the 7z lookup and the XML match below.
    if !archive.extension()?.eq_ignore_ascii_case("7z")
        || !Path::new(member).extension()?.eq_ignore_ascii_case("epub")
    {
        return None;
    }
    let path = root.join("etc/annotations.7z");
    let file = open_within(root, &path).ok()?;
    let version = stamp(&file).ok()?;
    let mut text = None;
    // FLibrary uses independent blocks. Don't scan preceding solid members
    // or wait for another reader's high-memory decoder.
    visit_preview_members_limited(
        &path,
        file,
        None,
        &[(folder, "annotation")],
        Some(&mut 0),
        &|| false,
        |_, result| {
            if let Ok(PreviewMember::Stream(size, stream)) = result
                && let Ok(xml) = book_metadata::bounded(size, MAX_FOLDER, stream)
            {
                text = extract(&xml, folder, member);
            }
        },
    )
    .ok()?;
    let data = annotation(&book_metadata::clean_plain(&text?), false);
    if data["annotation"].as_str()?.is_empty() {
        return None;
    }
    Some(Preview {
        data,
        no_cover: false,
        sidecar: Some(Source {
            path,
            version,
            retry_after: None,
        }),
    })
}

fn extract(xml: &[u8], folder: &str, member: &str) -> Option<String> {
    let mut reader = Reader::from_str(std::str::from_utf8(xml).ok()?);
    let mut depth = 0;
    let mut selected = false;
    let mut text = String::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(node) => {
                let name = node.try_get_attribute("name").ok()??;
                let name = name
                    .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .ok()?;
                match (depth, node.name().as_ref()) {
                    (0, "folder") if name == folder => (),
                    (1, "file") => selected = name == member,
                    _ => return None,
                }
                depth += 1;
            }
            Event::Text(data) if selected => text.push_str(data.as_ref()),
            Event::CData(data) if selected => text.push_str(data.as_ref()),
            Event::GeneralRef(data) if selected => {
                if let Some(ch) = data.resolve_char_ref().ok()? {
                    text.push(ch);
                } else {
                    text.push_str(quick_xml::escape::resolve_predefined_entity(data.as_ref())?);
                }
            }
            Event::End(_) if selected => return Some(text),
            Event::End(_) if depth == 2 => depth -= 1,
            Event::End(_) | Event::DocType(_) | Event::Eof => return None,
            _ => (),
        }
        if text.len() > MAX_TEXT {
            return None;
        }
    }
}

#[test]
fn uppercase_extensions_keep_exact_sidecar_names() -> crate::Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    // A real annotations.7z with one XML entry named Books.7Z.
    let data = STANDARD.decode(concat!(
        "N3q8ryccAARxf8x8SgAAAAAAAAA+AAAAAAAAAEzxX/w8Zm9sZGVyIG5hbWU9IkJvb2tzLjdaIj48",
        "ZmlsZSBuYW1lPSIxMjMuRVBVQiI+RnJvbSBzaWRlY2FyPC9maWxlPjwvZm9sZGVyPgEEBgABCUoA",
        "BwsBAAEBAAxKAAgKAbUge3gAAAUBERMAQgBvAG8AawBzAC4ANwBaAAAAGQAVBgEAIAAAAAAA"
    ))?;
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    std::fs::create_dir(root.join("etc"))?;
    std::fs::write(root.join("etc/annotations.7z"), data)?;
    let archive = root.join("Books.7Z");
    let preview = read(&archive, "123.EPUB").expect("uppercase sidecar annotation");
    assert_eq!(preview.data["annotation"], "From sidecar");
    assert!(read(&archive, "124.EPUB").is_none());
    assert!(read(&root.join("Other.7Z"), "123.EPUB").is_none());
    Ok(())
}

#[test]
fn cached_text_expires_with_its_source() {
    let dir = tempfile::tempdir().unwrap();
    // Folder::resolve supplies the canonical library root (including the
    // verbatim prefix used by Windows handle checks).
    let folder = dir.path().canonicalize().unwrap().join("etc");
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("annotations.7z");
    std::fs::write(&path, "first").unwrap();
    let version = stamp(&std::fs::File::open(&path).unwrap()).unwrap();
    let source = Source {
        path,
        version,
        retry_after: None,
    };
    assert!(source.current());
    std::fs::write(&source.path, "new description").unwrap();
    assert!(!source.current());
    std::fs::remove_file(&source.path).unwrap();
    assert!(!source.current());
}

#[test]
fn match_both_names_and_decode_xml_without_html() {
    let xml = br#"<folder name="a.7z"><file name="1.epub">other</file><file name="2.epub">&lt;p&gt;A &#38; B&lt;/p&gt;&lt;p&gt;C&lt;/p&gt;</file></folder>"#;
    let text = extract(xml, "a.7z", "2.epub").unwrap();
    assert_eq!(book_metadata::clean_plain(&text), "A & B\nC");
    assert!(extract(xml, "b.7z", "2.epub").is_none());
    assert!(extract(xml, "a.7z", "3.epub").is_none());
    assert!(extract(&xml[..xml.len() - 20], "a.7z", "2.epub").is_none());
}
