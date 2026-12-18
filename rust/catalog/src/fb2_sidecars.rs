use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::path::Path;

use base64::{engine::general_purpose::STANDARD, write::EncoderWriter};
use quick_xml::{Reader, events::Event};

use crate::Result;
use crate::book_archive::{Failure, visit_images};
use crate::book_source::Input;
use crate::legacy_library_files::{Covers, JXL_BATCH_COUNT, read_png};
use crate::reader_document::Image;

// Keep full-sized illustrations in the downloaded book. The gallery applies
// its own thumbnail and response limits when it reads the prepared document.
pub(crate) const ASSET_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Default)]
struct Layout {
    images: BTreeSet<String>,
    binaries: BTreeSet<String>,
    cover: Option<String>,
    title_start: Option<usize>,
    cover_tag: Option<(usize, usize, bool)>,
    end: usize,
}

fn layout(input: &File) -> Option<Layout> {
    let mut reader = Reader::from_reader(BufReader::new(input));
    let mut buf = Vec::new();
    let mut result = Layout::default();
    let mut stack = Vec::new();
    loop {
        let start = reader.buffer_position() as usize;
        buf.clear();
        let event = reader.read_event_into(&mut buf).ok()?;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let name = tag.name().as_ref().to_ascii_lowercase();
                let end = reader.buffer_position() as usize;
                let in_title = stack.iter().map(String::as_str).eq([
                    "fictionbook",
                    "description",
                    "title-info",
                ]);
                if name == "title-info"
                    && !empty
                    && stack
                        .iter()
                        .map(String::as_str)
                        .eq(["fictionbook", "description"])
                {
                    result.title_start.get_or_insert(end);
                }
                if name == "coverpage" && in_title {
                    result.cover_tag.get_or_insert((start, end, empty));
                }
                if name == "image" || name == "binary" {
                    for attr in tag.attributes().flatten() {
                        let key = attr.key.as_ref().rsplit(':').next()?;
                        if !matches!((name.as_str(), key), ("image", "href") | ("binary", "id")) {
                            continue;
                        }
                        let Ok(value) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        else {
                            continue;
                        };
                        let id = value.trim();
                        if name == "binary" && key == "id" {
                            result.binaries.insert(id.to_owned());
                        } else if name == "image"
                            && key == "href"
                            && let Some(id) = id.strip_prefix('#')
                        {
                            if stack.iter().map(String::as_str).eq([
                                "fictionbook",
                                "description",
                                "title-info",
                                "coverpage",
                            ]) && result.cover.is_none()
                            {
                                result.cover = Some(id.to_owned());
                            }
                            result.images.insert(id.to_owned());
                        }
                    }
                }
                if !empty {
                    stack.push(name);
                }
            }
            Event::End(_) => {
                if stack.len() == 1 && stack[0] == "fictionbook" {
                    result.end = start;
                }
                stack.pop()?;
            }
            Event::Eof => return (result.end > 0 && stack.is_empty()).then_some(result),
            _ => (),
        }
    }
}

pub(crate) fn restore(
    raw: &Path,
    decoder: &Covers,
    cache: &Path,
    covers: Vec<Input>,
    images: Vec<Input>,
    limit: u64,
) -> Result<()> {
    let mut xml = File::open(raw)?;
    let Some(mut layout) = layout(&xml) else {
        return Ok(());
    };
    let mut binaries = BufWriter::new(tempfile::tempfile_in(crate::scratch::directory(cache))?);
    let mut size = xml.metadata()?.len();
    let mut append = |id: &str, image: Image| -> Result<()> {
        let tag = format!(
            "<binary id=\"{}\" content-type=\"{}\">",
            quick_xml::escape::escape(id),
            image.content_type
        );
        size += (tag.len() + image.bytes.len().div_ceil(3) * 4 + "</binary>".len()) as u64;
        if size > limit {
            return Err(Failure::Limit.into());
        }
        binaries.write_all(tag.as_bytes())?;
        let mut encoded = EncoderWriter::new(&mut binaries, &STANDARD);
        encoded.write_all(&image.bytes)?;
        encoded.finish()?.write_all(b"</binary>")?;
        Ok(())
    };
    let mut link = None;
    if layout
        .cover
        .as_ref()
        .is_none_or(|id| !layout.binaries.contains(id))
        && let Some(image) = decoder
            .read_sidecars(covers, cache, ASSET_LIMIT)
            .ok()
            .flatten()
    {
        let id = layout.cover.clone().unwrap_or_else(|| {
            let mut id = String::from("sidecar-cover");
            while layout.images.contains(&id) || layout.binaries.contains(&id) {
                id.push('_');
            }
            id
        });
        if layout.cover.is_none()
            && let Some(start) = layout.title_start
        {
            let image_tag =
                format!("<image xmlns:l=\"http://www.w3.org/1999/xlink\" l:href=\"#{id}\"/>");
            link = Some(match layout.cover_tag {
                Some((a, b, true)) => (a, b, format!("<coverpage>{image_tag}</coverpage>")),
                Some((_, b, false)) => (b, b, image_tag),
                None => (start, start, format!("<coverpage>{image_tag}</coverpage>")),
            });
        }
        append(&id, image)?;
        layout.binaries.insert(id);
    }
    layout.images.retain(|id| {
        !layout.binaries.contains(id)
            && !id.is_empty()
            && id.len() <= 512
            && !id.contains(['/', '\\'])
            && !id.chars().any(char::is_control)
    });
    for input in images {
        if layout.images.is_empty() {
            break;
        }
        let Some(stem) = input.member else { continue };
        let ids: Vec<_> = layout.images.iter().collect();
        let names: Vec<_> = ids.iter().map(|id| format!("{stem}/{id}")).collect();
        let mut found = Vec::new();
        let mut pending = Vec::new();
        let mut buffered = 0;
        let mut flush = |pending: &mut Vec<(usize, Vec<u8>)>| -> Result<()> {
            let batch = if pending.len() > 1 {
                decoder.fb2_batch(cache, pending, ASSET_LIMIT).ok()
            } else {
                None
            };
            for (n, (index, bytes)) in pending.drain(..).enumerate() {
                let image = batch
                    .as_ref()
                    .and_then(|dir| {
                        read_png(&dir.path().join(format!("{n}.png")), ASSET_LIMIT)
                            .ok()
                            .flatten()
                    })
                    .or_else(|| {
                        decoder
                            .browser_image(bytes, cache, ASSET_LIMIT)
                            .ok()
                            .flatten()
                    });
                if let Some(image) = image {
                    append(ids[index], image)?;
                    found.push(ids[index].clone());
                }
            }
            Ok(())
        };
        // Bound compressed inputs too. Large images and non-native formats
        // still use the single-image path and retain their original ordering.
        const BATCH_BYTES: usize = 1024 * 1024;
        visit_images(
            &input.path,
            input.file,
            &names,
            ASSET_LIMIT as u64,
            |index, bytes| {
                let single = bytes.len() > BATCH_BYTES || !decoder.batchable(&bytes);
                if single
                    || pending.len() == JXL_BATCH_COUNT
                    || buffered + bytes.len() > BATCH_BYTES
                {
                    flush(&mut pending)?;
                    buffered = 0;
                }
                buffered += bytes.len();
                pending.push((index, bytes));
                if single {
                    flush(&mut pending)?;
                    buffered = 0;
                }
                Ok(())
            },
        )?;
        flush(&mut pending)?;
        for id in found {
            layout.images.remove(&id);
        }
    }
    let mut binaries = binaries.into_inner().map_err(|error| error.into_error())?;
    if binaries.stream_position()? == 0 {
        return Ok(());
    }
    if let Some((a, b, tag)) = &link
        && size + tag.len() as u64 - (b - a) as u64 > limit
    {
        return Err(Failure::Limit.into());
    }
    binaries.rewind()?;
    // raw is private staging. Preserve the original markup outside the two insertions.
    xml.rewind()?;
    let mut staged = tempfile::NamedTempFile::new_in(raw.parent().unwrap_or(cache))?;
    let mut output = BufWriter::new(staged.as_file_mut());
    let mut start = 0;
    if let Some((a, b, tag)) = link {
        io::copy(&mut (&mut xml).take(a as u64), &mut output)?;
        xml.seek(io::SeekFrom::Start(b as u64))?;
        output.write_all(tag.as_bytes())?;
        start = b;
    }
    io::copy(
        &mut (&mut xml).take((layout.end - start) as u64),
        &mut output,
    )?;
    io::copy(&mut binaries, &mut output)?;
    io::copy(&mut xml, &mut output)?;
    output.flush()?;
    drop(output);
    drop(xml);
    staged.persist(raw)?;
    Ok(())
}

#[test]
fn layout_ignores_unrelated_image_attributes() -> Result<()> {
    let mut file = tempfile::tempfile()?;
    file.write_all(br##"<FictionBook><body><image alt="A &amp; B & C &mdash;" href="#test"/></body><binary title="&mdash;" id="other">AAAA</binary></FictionBook>"##)?;
    file.rewind()?;
    let result = layout(&file).unwrap();
    assert!(result.images.contains("test"));
    assert!(result.binaries.contains("other"));
    Ok(())
}

#[test]
fn layout_skips_only_malformed_image_references() -> Result<()> {
    let mut file = tempfile::tempfile()?;
    file.write_all(
        br##"<FictionBook>
        <description><title-info><coverpage>
            <image l:href="#bad&cover"/><image l:href="#a&amp;b"/>
        </coverpage></title-info></description>
        <body><image href="#next"/></body>
        <binary id="bad&id">AAAA</binary><binary id="a&amp;b">BBBB</binary>
    </FictionBook>"##,
    )?;
    file.rewind()?;
    let result = layout(&file).unwrap();
    assert_eq!(result.cover.as_deref(), Some("a&b"));
    assert_eq!(result.images, BTreeSet::from(["a&b".into(), "next".into()]));
    assert_eq!(result.binaries, BTreeSet::from(["a&b".into()]));
    Ok(())
}
