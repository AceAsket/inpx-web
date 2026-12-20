//! quick-xml buffers an entire Text or CDATA event, even with read_to_end_into.
//! Consume base64 directly through Reader::stream so image offsets stay exact.
//! Keep markup parsing (including nested elements) in quick-xml.
use super::*;
use std::collections::VecDeque;
use std::io;

pub(super) struct Input<R> {
    inner: R,
    pending: VecDeque<u8>,
}

impl<R: BufRead> Input<R> {
    pub(super) fn new(inner: R) -> Self {
        Self {
            inner,
            pending: VecDeque::new(),
        }
    }

    // Only need lookahead if a CDATA delimiter straddles a buffer boundary.
    fn starts_with(&mut self, delimiter: &[u8]) -> io::Result<bool> {
        let bytes = self.fill_buf()?;
        if bytes.len() >= delimiter.len() || !delimiter.starts_with(bytes) {
            return Ok(bytes.starts_with(delimiter));
        }
        while self.pending.len() < delimiter.len() {
            let bytes = self.inner.fill_buf()?;
            if bytes.is_empty() {
                return Ok(false);
            }
            let n = bytes.len().min(delimiter.len() - self.pending.len());
            self.pending.extend(&bytes[..n]);
            self.inner.consume(n);
        }
        Ok(self.pending.make_contiguous().starts_with(delimiter))
    }
}
impl<R: BufRead> Read for Input<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_empty() {
            self.inner.read(out)
        } else {
            self.pending.read(out)
        }
    }
}
impl<R: BufRead> BufRead for Input<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pending.is_empty() {
            self.inner.fill_buf()
        } else {
            Ok(self.pending.make_contiguous())
        }
    }
    fn consume(&mut self, n: usize) {
        if self.pending.is_empty() {
            self.inner.consume(n)
        } else {
            self.pending.consume(n)
        }
    }
}

/// Called just after a top-level binary start. Stop at its matching end.
pub(super) fn visit<R: BufRead>(
    reader: &mut Reader<Input<R>>,
    buf: &mut Vec<u8>,
    mut payload: impl FnMut(&[u8]),
) -> Result<()> {
    let mut depth = 2;
    let mut cdata = false;
    loop {
        if reader.buffer_position() > MAX_BYTES {
            return Err(Failure::Limit.into());
        }
        let mut raw = reader.stream();
        let bytes = raw.fill_buf()?;
        if bytes.is_empty() {
            return Err(Failure::Unsupported.into());
        }
        let n = if cdata {
            memchr::memchr(b']', bytes)
        } else {
            memchr::memchr2(b'<', b'&', bytes)
        }
        .unwrap_or(bytes.len());
        if n > 0 {
            payload(&bytes[..n]);
            raw.consume(n);
            continue;
        }
        if cdata {
            if raw.get_mut().starts_with(b"]]>")? {
                raw.consume(3);
                cdata = false;
            } else {
                payload(b"]");
                raw.consume(1);
            }
            continue;
        }
        if raw.get_mut().starts_with(b"<![CDATA[")? {
            raw.consume(9);
            cdata = true;
            continue;
        }
        buf.clear();
        match reader
            .read_event_into(buf)
            .map_err(|_| Failure::Unsupported)?
        {
            Event::End(_) if depth == 2 => {
                if reader.buffer_position() > MAX_BYTES {
                    return Err(Failure::Limit.into());
                }
                return Ok(());
            }
            Event::End(_) => depth -= 1,
            Event::Start(_) if depth >= 128 => return Err(Failure::Limit.into()),
            Event::Start(_) => depth += 1,
            Event::GeneralRef(reference) => {
                // FB2 exporters also wrap base64 with numeric XML line breaks.
                // CDATA above must stay literal. Never expand named entities.
                if let Ok(Some(ch)) = reference.resolve_char_ref() {
                    payload(ch.encode_utf8(&mut [0; 4]).as_bytes());
                } else {
                    payload(b"&");
                    let name: &str = reference.as_ref();
                    payload(name.as_bytes());
                    payload(b";");
                }
            }
            Event::Eof => return Err(Failure::Unsupported.into()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_large_events_without_growing_the_xml_buffer() -> Result<()> {
        let run = 16 * 1024 * 1024;
        let xml = b"<binary>"
            .as_slice()
            .chain(io::repeat(b'A').take(run))
            .chain(b"<binary><x/><![CDATA[".as_slice())
            .chain(io::repeat(b'B').take(run))
            .chain(b"]]></binary></binary><body/>".as_slice());
        let mut reader = Reader::from_reader(Input::new(BufReader::new(xml)));
        let mut buf = Vec::new();
        assert!(matches!(reader.read_event_into(&mut buf)?, Event::Start(_)));
        let mut total = 0;
        visit(&mut reader, &mut buf, |chunk| total += chunk.len() as u64)?;
        assert_eq!(total, run * 2);
        assert!(buf.capacity() < 4096);
        assert!(matches!(reader.read_event_into(&mut buf)?, Event::Empty(_)));
        Ok(())
    }

    #[test]
    fn preserves_offsets_and_header_across_split_delimiters() -> Result<()> {
        let binary = "<binary id='a'> AA<![CDATA[ B B]]><!--x--><nested>CC</nested>DD</binary>";
        let xml = format!("<FictionBook>{binary}<binary id='b'/><body/></FictionBook>");
        for n in 1..=16 {
            let mut offsets = Vec::new();
            let doc = parse_document(
                BufReader::with_capacity(n, xml.as_bytes()),
                true,
                Some(&mut offsets),
                None,
            )?;
            assert_eq!(offsets.len(), 2);
            assert_eq!(
                &xml[offsets[0].start as usize..offsets[0].end as usize],
                binary
            );
            assert_eq!(
                &xml[offsets[1].start as usize..offsets[1].end as usize],
                "<binary id='b'/>"
            );
            let mut header = String::new();
            doc.root
                .child("binary")
                .unwrap()
                .text_chunks(&mut |s| header.push_str(s));
            assert_eq!(header, "AABBCCDD");
            assert!(doc.root.child("body").is_some());
        }
        Ok(())
    }

    #[test]
    fn numeric_xml_line_breaks_in_embedded_images() -> Result<()> {
        let xml = "<FictionBook><binary id='x'>QU&#xd;&#xa;JD&#13;&#10;RA==</binary></FictionBook>";
        for n in 1..16 {
            let input = BufReader::with_capacity(n, xml.as_bytes());
            assert!(matches!(scan_binary(input, Some("x"), 4)?,
                CoverScan::Found(Some(bytes)) if bytes == b"ABCD"));
        }
        Ok(())
    }

    #[test]
    fn rejects_truncated_or_mismatched_binary() {
        for tail in ["AAAA", "<![CDATA[AAAA</binary>", "<x></binary>", "</bad>"] {
            let xml = format!("<FictionBook><binary>{tail}</FictionBook>");
            assert!(parse_document(xml.as_bytes(), true, None, None).is_err());
        }
    }
}
