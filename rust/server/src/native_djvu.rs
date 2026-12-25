use std::fs::File;
use std::io::Write;
use std::path::Path;

use djvu_rs::{Bitmap, ParseOptions, ResourceLimits, Rotation, ThumbnailStrategy};
use inpx_catalog::Result;
use inpx_catalog::legacy_library_files::{CoverSize, MAX_DJVU_BYTES};
use serde_json::{Value, json};

mod first;
#[cfg(test)]
mod tests;

/// Run in a child process under the server's image budget and deadline.
/// Only self-contained documents are accepted, never indirect file references.
pub(crate) fn worker(input: &Path, output: &Path, size: CoverSize) -> Result<()> {
    render(input, output, 1, size.dimensions())
}

// Keep coordinates in display pixels, independent of the requested JPEG size.
// Prefer word boxes over individual letters, fall back to whole lines.
fn text_overlay(layer: &djvu_rs::TextLayer, w: u32, h: u32, rotation: Rotation) -> Value {
    use djvu_rs::TextZoneKind::{Character, Line, Word};
    let mut stack: Vec<_> = layer.zones.iter().rev().collect();
    let mut boxes = Vec::new();
    let mut remaining = 128 * 1024;
    while let Some(zone) = stack.pop() {
        if zone.kind != Word && !zone.children.is_empty() {
            stack.extend(zone.children.iter().rev());
            continue;
        }
        let text = zone.text.trim();
        if text.is_empty() || !matches!(zone.kind, Line | Word | Character) {
            continue;
        }
        if boxes.len() == 4096 || text.len() > remaining {
            break;
        }
        remaining -= text.len();
        let r = zone.rect.rotate(w, h, rotation);
        boxes.push(json!([r.x, r.y, r.width, r.height, text]));
    }
    let (width, height) = if matches!(rotation, Rotation::Cw90 | Rotation::Ccw90) {
        (h, w)
    } else {
        (w, h)
    };
    json!({"width":width,"height":height,"boxes":boxes,
        "text":layer.text.chars().take(128 * 1024).collect::<String>()})
}

pub(crate) fn render(
    input: &Path,
    output: &Path,
    number: usize,
    (width, height): (u32, u32),
) -> Result<()> {
    if number > 10_000 || width > 2560 || height > 2560 {
        return Err("Invalid DjVu page request".into());
    }
    if input.metadata()?.len() > MAX_DJVU_BYTES {
        return Err("DjVu file too large".into());
    }
    let options = ParseOptions {
        limits: Some(ResourceLimits {
            max_file_bytes: Some(first::PAGE_BYTES),
            max_pages: Some(10_000),
            max_components: Some(20_000),
            max_page_pixels: Some(48_000_000),
            max_decoded_bytes: Some(256 * 1024 * 1024),
            max_render_pixels: Some(u64::from(width.max(1)) * u64::from(height.max(1))),
            ..Default::default()
        }),
    };
    if number == 0 {
        let metadata = first::metadata(input, &options)?;
        serde_json::to_writer(File::create_new(output)?, &metadata)?;
        return Ok(());
    }
    let (document, index) = first::open(input, &options, number - 1)?;
    let page = document.page(index)?;
    let raw = document.inner().page(index)?;
    if width == 0 {
        let data = match raw.text_layer_shared()? {
            Some(layer) => text_overlay(&layer, page.width(), page.height(), page.rotation()),
            None => json!({"text":"","boxes":[]}),
        };
        serde_json::to_writer(File::create_new(output)?, &data)?;
        return Ok(());
    }
    // Signal only the presence of OCR to the parent. Decode it separately so
    // neither broken text nor text-free scans slow down page rendering.
    if width == height && (raw.raw_chunk(b"TXTz").is_some() || raw.raw_chunk(b"TXTa").is_some()) {
        let _ = File::create_new(output.with_extension("ocr"));
    }
    let bilevel = raw.raw_chunk(b"Sjbz").is_some()
        && [
            b"BG44", b"FG44", b"FGbz", b"BGjp", b"FGjp", b"BG2k", b"FG2k",
        ]
        .iter()
        .all(|id| raw.raw_chunk(id).is_none());
    let (w, h, rgb) = if bilevel && (page.display_width() > width || page.display_height() > height)
    {
        let mask = page.decode_mask()?.ok_or("Missing JB2 mask")?;
        if mask.width != page.width()
            || mask.height != page.height()
            || mask.width == 0
            || mask.height == 0
        {
            return Err("Invalid JB2 dimensions".into());
        }
        downsample(&mask, page.rotation(), width, height)
    } else {
        let pixmap = page.thumbnail_with_strategy(width, height, ThumbnailStrategy::RenderOnly)?;
        let rgb = pixmap
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        (pixmap.width, pixmap.height, rgb)
    };
    let mut file = File::create_new(output)?;
    write!(file, "P6\n{w} {h}\n255\n")?;
    file.write_all(&rgb)?;
    Ok(())
}

// Average the actual ink coverage of each destination pixel, including
// fractional edges. A single sample aliases badly on halftone scans.
fn downsample(mask: &Bitmap, rotation: Rotation, max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
    let swap = matches!(rotation, Rotation::Cw90 | Rotation::Ccw90);
    let (mw, mh) = if swap { (max_h, max_w) } else { (max_w, max_h) };
    let (sw, sh) = (mask.width, mask.height);
    let scale = (mw as f64 / sw as f64).min(mh as f64 / sh as f64);
    let w = ((sw as f64 * scale).round() as u32).max(1);
    let h = ((sh as f64 * scale).round() as u32).max(1);
    let mut ink = vec![0u64; (w * h) as usize];
    let mut prefix = vec![0; mask.row_stride() + 1];
    for (y, row) in mask.data.chunks_exact(mask.row_stride()).enumerate() {
        for (i, b) in row.iter().enumerate() {
            prefix[i + 1] = prefix[i] + b.count_ones();
        }
        // Horizontal integral up to an edge in units of 1/w source pixels.
        let integral = |edge: u32| {
            let x = edge / w;
            let byte = (x / 8) as usize;
            let bits = u32::from(row.get(byte).copied().unwrap_or(0));
            let rest = 8 - x % 8;
            (prefix[byte] + (bits >> rest).count_ones()) * w
                + ((bits >> (rest - 1)) & 1) * (edge % w)
        };
        let top = y as u32 * h;
        for dy in top / sh..=(top + h - 1) / sh {
            let overlap = (top + h).min((dy + 1) * sh) - top.max(dy * sh);
            let mut left = 0;
            for dx in 0..w {
                let right = integral((dx + 1) * sw);
                ink[(dy * w + dx) as usize] += u64::from(right - left) * u64::from(overlap);
                left = right;
            }
        }
    }
    let area = u64::from(sw) * u64::from(sh);
    let mut rgb = vec![0; ink.len() * 3];
    for y in 0..h {
        for x in 0..w {
            let black = ink[(y * w + x) as usize];
            let gray = (((area - black) * 255 + area / 2) / area) as u8;
            let index = match rotation {
                Rotation::None => y * w + x,
                Rotation::Rot180 => (h - 1 - y) * w + (w - 1 - x),
                Rotation::Cw90 => x * h + (h - 1 - y),
                Rotation::Ccw90 => (w - 1 - x) * h + y,
            } as usize
                * 3;
            rgb[index..index + 3].fill(gray);
        }
    }
    if swap { (h, w, rgb) } else { (w, h, rgb) }
}
