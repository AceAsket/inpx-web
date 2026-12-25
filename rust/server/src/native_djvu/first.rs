use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use djvu_rs::{Document, ParseOptions, bzz::bzz_decode, iff::parse_form};
use inpx_catalog::Result;

pub(super) const PAGE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_DIRECTORY: u64 = 8 * 1024 * 1024;

fn word(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes[..4].try_into().unwrap())
}

// Offsets in a bundled DIRM point to FORM headers. Charge every component
// read against one budget, including repeated or overlapping references.
fn component(
    file: &mut File,
    end: u64,
    budget: &mut u64,
    offset: u32,
    kind: &[u8; 4],
) -> Result<Vec<u8>> {
    let start = u64::from(offset);
    file.seek(SeekFrom::Start(start))?;
    let mut header = [0; 12];
    file.read_exact(&mut header)?;
    let len = u64::from(word(&header[4..])) + 8;
    if &header[..4] != b"FORM" || &header[8..] != kind || len < 12 || start + len > end {
        return Err("Invalid DjVu component".into());
    }
    *budget = budget.checked_sub(len + 4).ok_or("DjVu cover too large")?;
    let mut bytes = vec![0; len as usize + 4];
    bytes[..4].copy_from_slice(b"AT&T");
    bytes[4..16].copy_from_slice(&header);
    file.read_exact(&mut bytes[16..])?;
    Ok(bytes)
}

// djvu-rs 0.46 converts DIRM IDs and INCL targets to UTF-8. These identifiers
// are opaque bytes in older scans. Only resolve local offsets, never filenames.
struct Directory {
    end: u64,
    pages: Vec<u32>,
    names: HashMap<Vec<u8>, usize>,
    includes: HashMap<Vec<u8>, u32>,
}

fn bundled(end: u64, directory: &[u8]) -> Result<Directory> {
    let n = u16::from_be_bytes([directory[1], directory[2]]) as usize;
    if n == 0 || n > 20_000 || directory.len() <= 3 + n * 4 {
        return Err("Invalid DIRM offset table".into());
    }
    let (offsets, compressed) = directory[3..].split_at(n * 4);
    let meta = bzz_decode(compressed)?;
    if meta.len() < 4 * n || meta.len() as u64 > MAX_DIRECTORY {
        return Err("Invalid DIRM metadata".into());
    }
    // Three-byte sizes, one flag per component, then NUL-terminated fields.
    let mut fields = meta[n * 4..].split(|b| *b == 0);
    let mut pages = Vec::new();
    let mut names = HashMap::new();
    let mut includes = HashMap::new();
    for (&flag, offset) in meta[n * 3..n * 4].iter().zip(offsets.as_chunks::<4>().0) {
        let id = fields.next().ok_or("Missing DIRM ID")?;
        let mut aliases = [id, &[][..], &[][..]];
        for (index, bit) in [0x80, 0x40].iter().enumerate() {
            if flag & bit != 0 {
                aliases[index + 1] = fields.next().ok_or("Missing DIRM name or title")?;
            }
        }
        match flag & 0x3f {
            1 => {
                pages.push(word(offset));
                for alias in aliases.into_iter().filter(|s| !s.is_empty()) {
                    names.entry(alias.to_vec()).or_insert(pages.len());
                }
            }
            0 | 3 if !id.is_empty() => {
                includes.insert(id.to_vec(), word(offset));
            }
            _ => {}
        }
    }

    if pages.is_empty() || pages.len() > 10_000 {
        return Err("Invalid DjVu page count".into());
    }
    Ok(Directory {
        end,
        pages,
        names,
        includes,
    })
}

fn extract(file: &mut File, directory: Directory, index: usize) -> Result<Vec<u8>> {
    let Directory {
        end,
        pages,
        mut includes,
        ..
    } = directory;
    let mut budget = PAGE_BYTES;
    let mut page = component(
        file,
        end,
        &mut budget,
        *pages.get(index).ok_or("No DjVu page")?,
        b"DJVU",
    )?;
    let form = parse_form(&page)?;
    if form.chunks.iter().any(|c| &c.id == b"Djbz") || !form.chunks.iter().any(|c| &c.id == b"Sjbz")
    {
        return Ok(page);
    }
    for link in form.chunks.iter().filter(|c| &c.id == b"INCL") {
        let Some(last) = link
            .data
            .iter()
            .rposition(|b| *b != 0 && !b.is_ascii_whitespace())
        else {
            continue;
        };
        let Some(offset) = includes.remove(&link.data[..=last]) else {
            continue;
        };
        let shared = component(file, end, &mut budget, offset, b"DJVI")?;
        let shared_form = parse_form(&shared)?;
        if let Some(dict) = shared_form.chunks.iter().find(|c| &c.id == b"Djbz") {
            // Inline the dictionary in the standalone page consumed by djvu-rs.
            if page.len() % 2 != 0 {
                page.push(0);
            }
            page.extend_from_slice(b"Djbz");
            page.extend_from_slice(&(dict.data.len() as u32).to_be_bytes());
            page.extend_from_slice(dict.data);
            let len = (page.len() - 12) as u32;
            page[8..12].copy_from_slice(&len.to_be_bytes());
            break;
        }
    }
    Ok(page)
}

fn read_directory(file: &mut File) -> Result<Option<Directory>> {
    let mut header = [0; 24];
    file.read_exact(&mut header)?;
    if &header[..8] != b"AT&TFORM" {
        return Err("Invalid DjVu header".into());
    }
    let file_size = file.metadata()?.len();
    if &header[12..16] == b"DJVM" && &header[16..20] == b"DIRM" {
        let end = u64::from(word(&header[8..])) + 12;
        let size = u64::from(word(&header[20..]));
        if end > file_size || !(3..=MAX_DIRECTORY).contains(&size) || 24 + size > end {
            return Err("Invalid DIRM size".into());
        }
        let mut directory = vec![0; size as usize];
        file.read_exact(&mut directory)?;
        if directory[0] & 0x80 == 0 {
            return Err("Indirect DjVu is unsupported".into());
        }
        if directory[0] == 0x81 {
            return Ok(Some(bundled(end, &directory)?));
        }
    }
    // Single-page and legacy layouts retain the original decoder limits.
    if file_size > PAGE_BYTES {
        return Err("DjVu file too large".into());
    }
    Ok(None)
}

pub(super) fn open(
    input: &Path,
    options: &ParseOptions,
    index: usize,
) -> Result<(Document, usize)> {
    let mut file = File::open(input)?;
    if let Some(directory) = read_directory(&mut file)? {
        let bytes = extract(&mut file, directory, index)?;
        return Ok((Document::from_bytes_with_options(bytes, options)?, 0));
    }
    Ok((Document::open_with_options(input, options)?, index))
}

pub(super) fn metadata(input: &Path, options: &ParseOptions) -> Result<serde_json::Value> {
    let mut file = File::open(input)?;
    let Some(directory) = read_directory(&mut file)? else {
        file.seek(SeekFrom::Start(12))?;
        let mut kind = [0; 4];
        file.read_exact(&mut kind)?;
        if &kind == b"DJVU" {
            return Ok(serde_json::json!({"pages":1,"outline":[]}));
        }
        let count = Document::open_with_options(input, options)?.page_count();
        return Ok(serde_json::json!({"pages":count,"outline":[]}));
    };
    // NAVM immediately follows the padded DIRM. A broken or absent outline
    // must not prevent opening the document.
    let outline = outline(&mut file, &directory).unwrap_or_default();
    Ok(serde_json::json!({"pages":directory.pages.len(),"outline":outline}))
}

fn outline(file: &mut File, directory: &Directory) -> Result<Vec<serde_json::Value>> {
    let pos = file.stream_position()?.next_multiple_of(2);
    file.seek(SeekFrom::Start(pos))?;
    let mut header = [0; 8];
    file.read_exact(&mut header)?;
    let length = u64::from(word(&header[4..]));
    if &header[..4] != b"NAVM" || length > MAX_DIRECTORY || pos + 8 + length > directory.end {
        return Ok(Vec::new());
    }
    let mut compressed = vec![0; length as usize];
    file.read_exact(&mut compressed)?;
    let decoded = bzz_decode(&compressed)?;
    parse_outline(&decoded, directory)
}

fn field<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = input.split_off(..3).ok_or("Missing NAVM length")?;
    let len = u32::from_be_bytes([0, len[0], len[1], len[2]]) as usize;
    input
        .split_off(..len)
        .ok_or_else(|| "Invalid NAVM field".into())
}

fn parse_outline(mut input: &[u8], directory: &Directory) -> Result<Vec<serde_json::Value>> {
    let size = input.split_off(..2).ok_or("Missing NAVM count")?;
    let count = u16::from_be_bytes([size[0], size[1]]);
    let mut rows = Vec::new();
    let mut remaining = Vec::<u8>::new();
    // A flat preorder list avoids recursive parsing of untrusted trees.
    for _ in 0..count.min(4096) {
        while remaining.last() == Some(&0) {
            remaining.pop();
        }
        let depth = remaining.len().min(12);
        if let Some(parent) = remaining.last_mut() {
            *parent -= 1;
        }
        remaining.push(*input.split_off_first().ok_or("Missing NAVM entry")?);
        let title = field(&mut input)?;
        let link = field(&mut input)?;
        let Some(id) = link.strip_prefix(b"#") else {
            continue;
        };
        let page = std::str::from_utf8(id)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .or_else(|| directory.names.get(id).copied());
        if let Some(page) = page.filter(|p| (1..=directory.pages.len()).contains(p)) {
            let title = String::from_utf8_lossy(&title[..title.len().min(384)]);
            rows.push(serde_json::json!({"title":title,"page":page,"depth":depth}));
        }
    }
    Ok(rows)
}

#[test]
fn navigation_uses_local_destinations_and_preserves_depth() {
    let dir = Directory {
        end: 0,
        pages: vec![10, 20],
        names: HashMap::from([(b"page.djvu".to_vec(), 2)]),
        includes: HashMap::new(),
    };
    let mut input = vec![0, 4];
    for (children, title, target) in [
        (1, "Начало", "#1"),
        (0, "Далее", "#page.djvu"),
        (0, "Ссылка", "https://example.org"),
        (0, "Нет", "#3"),
    ] {
        input.push(children);
        for field in [title, target] {
            input.extend_from_slice(&[0, 0, field.len() as u8]);
            input.extend_from_slice(field.as_bytes());
        }
    }
    let rows = parse_outline(&input, &dir).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0],
        serde_json::json!({"page":1,"title":"Начало","depth":0})
    );
    assert_eq!(
        rows[1],
        serde_json::json!({"page":2,"title":"Далее","depth":1})
    );
    input.pop();
    assert!(parse_outline(&input, &dir).is_err());
}
