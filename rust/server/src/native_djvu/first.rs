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
fn bundled(file: &mut File, end: u64, directory: &[u8]) -> Result<Vec<u8>> {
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
    let mut page_offset = None;
    let mut includes = HashMap::new();
    for (&flag, offset) in meta[n * 3..n * 4].iter().zip(offsets.as_chunks::<4>().0) {
        let id = fields.next().ok_or("Missing DIRM ID")?;
        for bit in [0x80, 0x40] {
            if flag & bit != 0 {
                fields.next().ok_or("Missing DIRM name or title")?;
            }
        }
        match flag & 0x3f {
            1 if page_offset.is_none() => page_offset = Some(word(offset)),
            0 | 3 if !id.is_empty() => {
                includes.insert(id, word(offset));
            }
            _ => {}
        }
    }

    let mut budget = PAGE_BYTES;
    let mut page = component(
        file,
        end,
        &mut budget,
        page_offset.ok_or("No DjVu page")?,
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

pub(super) fn open(input: &Path, options: &ParseOptions) -> Result<Document> {
    let mut file = File::open(input)?;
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
            let bytes = bundled(&mut file, end, &directory)?;
            return Ok(Document::from_bytes_with_options(bytes, options)?);
        }
    }
    // Single-page and legacy layouts retain the original decoder limits.
    if file_size > PAGE_BYTES {
        return Err("DjVu file too large".into());
    }
    Ok(Document::open_with_options(input, options)?)
}
