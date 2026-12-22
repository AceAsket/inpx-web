//! Bounded conversion for staged books. Keep the original until the entire
//! stream has been validated, including any gzip trailer and UTF-16 tail.
use super::*;
use crate::book_archive::Failure;
use encoding_rs::{CoderResult, UTF_8};
use std::io::{BufReader, Read, Seek};

const CHUNK: usize = 64 * 1024;
pub(super) fn normalize(source: &Path, limit: u64) -> Result<Option<Prepared>> {
    let dir = source.parent().unwrap_or(Path::new("."));
    let mut input = File::open(source)?;
    let mut head = [0; 1024];
    let mut n = input.read(&mut head)?;
    input.rewind()?;
    let compressed = head[..n].starts_with(b"\x1f\x8b");
    if compressed {
        let mut plain = tempfile::tempfile_in(dir)?;
        if crate::gzip::inflate(BufReader::new(input), &mut plain, limit.saturating_add(1))? > limit
        {
            return Err(Failure::Limit.into());
        }
        plain.rewind()?;
        input = plain;
        n = input.read(&mut head)?;
        input.rewind()?;
    }
    let head = &head[..n];
    let encoding = match head {
        [0xff, 0xfe, ..] | [b'<', 0, _, 0, ..] => UTF_16LE,
        [0xfe, 0xff, ..] | [0, b'<', 0, ..] => UTF_16BE,
        _ => UTF_8,
    };
    let mut output = tempfile::NamedTempFile::new_in(dir)?;
    let mut result = convert(
        &mut input,
        output.as_file_mut(),
        encoding,
        limit,
        compressed,
    )?;
    if result.is_none() && encoding == UTF_8 {
        let plain = head.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(head);
        let offset = head.len() - plain.len();
        let head = plain.trim_ascii_start();
        let declared = head
            .windows(2)
            .position(|w| w == b"?>")
            .and_then(|i| std::str::from_utf8(&head[..i + 2]).ok())
            .and_then(xml_declaration)
            .and_then(encoding_attribute);
        let enc = match declared {
            Some((_, name)) => declared_encoding(name),
            None if head
                .windows(12)
                .any(|w| w.eq_ignore_ascii_case(b"<FictionBook")) =>
            {
                Some(WINDOWS_1251)
            }
            _ => None,
        };
        let Some(enc) = enc else { return Ok(None) };
        input.seek(std::io::SeekFrom::Start(offset as u64))?;
        output.as_file_mut().set_len(0)?;
        output.as_file_mut().rewind()?;
        result = convert(&mut input, output.as_file_mut(), enc, limit, true)?;
    }
    drop(input);
    if let Some((prepared, changed)) = result {
        if compressed || changed {
            output.persist(source)?;
        }
        return Ok(Some(prepared));
    }
    Ok(None)
}

fn convert(
    input: &mut File,
    output: &mut File,
    encoding: &'static Encoding,
    limit: u64,
    force: bool,
) -> Result<Option<(Prepared, bool)>> {
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut src = vec![0; CHUNK];
    let mut text = String::with_capacity(CHUNK * 3 + 16);
    let mut initial = true;
    let mut changed = encoding != UTF_8;
    let mut written = 0u64;
    let mut binary = false;
    let mut tail = Vec::new();
    let mut header = String::new();
    loop {
        let n = input.read(&mut src)?;
        let last = n == 0;
        text.clear();
        let (status, used, bad) = decoder.decode_to_string(&src[..n], &mut text, last);
        if bad && (encoding == UTF_8 || encoding == UTF_16LE || encoding == UTF_16BE) {
            return Ok(None);
        }
        if status != CoderResult::InputEmpty || used != n {
            return Err(Failure::Limit.into());
        }
        let mut chunk = text.as_str();
        if initial {
            if header.is_empty() {
                let clean = chunk.trim_start_matches(js_space);
                changed |= chunk.len() != clean.len();
                chunk = clean;
            }
            header.push_str(chunk);
            if !last && (header.len() < 6 || header.starts_with("<?") && !header.contains("?>")) {
                if header.len() > CHUNK {
                    return Err(Failure::Limit.into());
                }
                continue;
            }
            if let Some((range, _)) = xml_declaration(&header).and_then(encoding_attribute)
                && &header[range.clone()] != "encoding=\"utf-8\""
            {
                header.replace_range(range, "encoding=\"utf-8\"");
                changed = true;
            }
            initial = false;
            chunk = &header;
        }
        written = written.saturating_add(chunk.len() as u64);
        if written > limit {
            return Err(Failure::Limit.into());
        }
        if !binary {
            tail.extend_from_slice(chunk.as_bytes());
            binary = memchr_iter(b'<', &tail)
                .any(|i| (last || i + 7 < tail.len()) && tag_name(&tail[i + 1..], b"binary"));
            tail.drain(..tail.len().saturating_sub(7));
        }
        // Unchanged UTF-8 needs validation only. For gzip the decompressed
        // stream must also replace the source.
        if changed || force {
            output.write_all(chunk.as_bytes())?;
        }
        if last {
            break;
        }
    }
    Ok(Some((Prepared { has_binary: binary }, changed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encodings_gzip_chunk_boundaries_and_limits() -> Result<()> {
        use flate2::{Compression, write::GzEncoder};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("book");
        let text = format!(
            "<?xml version='1.0' encoding='windows-1251'?><FictionBook><body>{}</body><binary/></FictionBook>",
            "Книга ".repeat(60000)
        );
        let cp = WINDOWS_1251.encode(&text).0.into_owned();
        let with_bom = [b"\xef\xbb\xbf".as_slice(), &cp].concat();
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(&cp)?;
        let compressed = gz.finish()?;
        let utf16: Vec<_> = std::iter::once(0xfeff)
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        let expected = text.replace("encoding='windows-1251'", "encoding=\"utf-8\"");
        for input in [&cp, &with_bom, &compressed, &utf16] {
            fs::write(&path, input)?;
            assert!(normalize(&path, 10000).is_err());
            assert_eq!(&fs::read(&path)?, input);
            assert!(normalize(&path, 2_000_000)?.unwrap().has_binary);
            assert_eq!(fs::read_to_string(&path)?, expected);
        }
        let text = format!("{}<binary/>", "x".repeat(CHUNK - 5));
        fs::write(&path, &text)?;
        assert!(normalize(&path, 2_000_000)?.unwrap().has_binary);
        assert_eq!(fs::read_to_string(&path)?, text);
        Ok(())
    }
}
