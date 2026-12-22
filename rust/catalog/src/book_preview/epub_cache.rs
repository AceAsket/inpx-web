//! Some EPUB members are themselves solid 7z archives. Reaching container.xml
//! can require decoding hundreds of earlier entries, even for a tiny OPF.
//! Hash only the bounded, already staged member. A copied cache can therefore
//! be used on a smaller machine without trusting a path, timestamp or book ID.
use super::{AnnotationCache, Failure, Preview, book_metadata, epub_preview};
use sha2::{Digest, Sha256};
use std::io::{BufRead, Read, Seek, Write};
use std::path::Path;

const MAX_RECORD: u64 = 32 * 1024;

pub(super) fn read(
    mut input: impl BufRead + Seek,
    cache: Option<&AnnotationCache>,
    source: Option<(&Path, &str, bool)>,
) -> Result<Preview, Failure> {
    if !input.fill_buf()?.starts_with(b"7z\xbc\xaf\x27\x1c") {
        return book_metadata::read_epub(input, false).map(epub_preview);
    }
    let path = cache
        .and_then(|c| c.epub_directory.lock().ok()?.clone())
        .filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
        .map(|dir| cache_path(&mut input, &dir))
        .transpose()?;
    if let Some(preview) = path.as_deref().and_then(lookup) {
        return Ok(preview);
    }
    // A list needs the annotation now. Explicit web previews still request
    // the full OPF (year, subjects) if their memory budget permits it.
    let fallback = || source.and_then(|(archive, member, _)| super::sidecar::read(archive, member));
    let list = source.is_some_and(|(_, _, list)| list);
    if list && let Some(preview) = fallback() {
        return Ok(preview);
    }
    let preview = match book_metadata::read_epub(input, false) {
        Ok(data) => epub_preview(data),
        Err(e @ Failure::DecoderMemory { .. }) if !list => return fallback().ok_or(e),
        Err(e) => return Err(e),
    };
    if let Some(path) = path
        && preview.data["annotation"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    {
        // Never publish an auxiliary annotation under the book's content hash.
        let _ = publish(&path, &preview);
    }
    Ok(preview)
}

fn cache_path(
    input: &mut (impl BufRead + Seek),
    directory: &Path,
) -> std::io::Result<std::path::PathBuf> {
    let mut digest = Sha256::new();
    loop {
        let bytes = input.fill_buf()?;
        if bytes.is_empty() {
            break;
        }
        let count = bytes.len();
        digest.update(bytes);
        input.consume(count);
    }
    input.rewind()?;
    Ok(directory.join(format!("{:x}.epub-preview-v1", digest.finalize())))
}

fn lookup(path: &Path) -> Option<Preview> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_RECORD {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_RECORD + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let (digest, json) = bytes.split_at_checked(32)?;
    if bytes.len() as u64 > MAX_RECORD || digest != &Sha256::digest(json)[..] {
        return None;
    }
    let data: serde_json::Value = serde_json::from_slice(json).ok()?;
    if data["annotation"].as_str()?.is_empty() {
        return None;
    }
    Some(Preview {
        data,
        sidecar: None,
        no_cover: false,
    })
}

fn publish(path: &Path, preview: &Preview) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&preview.data)?;
    if bytes.len() as u64 + 32 <= MAX_RECORD {
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        file.write_all(&Sha256::digest(&bytes))?;
        file.write_all(&bytes)?;
        file.persist(path)?;
    }
    Ok(())
}

#[test]
fn nested_preview_is_portable_and_requires_exact_content() -> crate::Result<()> {
    use serde_json::json;
    use std::io::Cursor;
    let dir = tempfile::tempdir()?;
    let input = b"7z\xbc\xaf\x27\x1cfixture";
    let path = dir
        .path()
        .join(format!("{:x}.epub-preview-v1", Sha256::digest(input)));
    let expected = epub_preview(json!({"description": "Annotation", "publishedYear": "1980"}));
    publish(&path, &expected)?;
    let cache = AnnotationCache::default();
    cache.set_epub_directory(Some(dir.path()));
    let hit = read(Cursor::new(input), Some(&cache), None).unwrap();
    assert_eq!(hit.data, expected.data);
    assert!(!hit.no_cover);
    assert!(
        read(
            Cursor::new(b"7z\xbc\xaf\x27\x1cchanged"),
            Some(&cache),
            None
        )
        .is_err()
    );
    cache.set_epub_directory(None);
    assert!(read(Cursor::new(input), Some(&cache), None).is_err());
    std::fs::write(&path, [7; 40])?;
    assert!(lookup(&path).is_none());
    std::fs::write(&path, b"partial")?;
    assert!(lookup(&path).is_none());
    Ok(())
}
