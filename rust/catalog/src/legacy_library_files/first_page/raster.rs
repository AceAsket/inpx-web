use std::fs::File;
use std::io::Read;
use std::path::Path;

use jpeg_encoder::{ColorType, Encoder};

use super::{COVER_LIMIT, CoverSize, Image, Result};

fn number(data: &mut &[u8]) -> Option<u16> {
    loop {
        *data = data.trim_ascii_start();
        if !data.starts_with(b"#") {
            break;
        }
        *data = &data[data.iter().position(|&b| b == b'\n')? + 1..];
    }
    let end = data.iter().position(u8::is_ascii_whitespace)?;
    let value = std::str::from_utf8(&data[..end]).ok()?.parse().ok()?;
    *data = &data[end..];
    Some(value)
}

// All three renderers emit 8-bit binary PPM. Require an exact, bounded
// raster before passing dimensions to the encoder. Pixels can be whitespace.
fn parse(data: &[u8], (mw, mh): (u32, u32)) -> Option<(u16, u16, &[u8])> {
    let mut data = data.strip_prefix(b"P6")?;
    if !data.first()?.is_ascii_whitespace() {
        return None;
    }
    let (w, h) = (number(&mut data)?, number(&mut data)?);
    if w == 0 || h == 0 || u32::from(w) > mw || u32::from(h) > mh || number(&mut data)? != 255 {
        return None;
    }
    let len = usize::from(w) * usize::from(h) * 3;
    let pixels = if data.len() == len + 2 && data.starts_with(b"\r\n") {
        &data[2..]
    } else {
        &data[1..]
    };
    (pixels.len() == len).then_some((w, h, pixels))
}

pub(super) fn jpeg(path: &Path, size: CoverSize) -> Result<Option<Image>> {
    encode(path, size.dimensions(), 85)
}

pub(super) fn encode(path: &Path, (w, h): (u32, u32), quality: u8) -> Result<Option<Image>> {
    let limit = u64::from(w) * u64::from(h) * 3 + 4096;
    let mut data = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut data)?;
    let Some((width, height, pixels)) = parse(&data, (w, h)) else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    Encoder::new(&mut bytes, quality).encode(pixels, width, height, ColorType::Rgb)?;
    Ok(Image::from_bytes_limited(bytes, COVER_LIMIT))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_raster_preserves_leading_whitespace() {
        let size = CoverSize::Thumbnail.dimensions();
        assert_eq!(
            parse(b"P6\n# comment\n1 1\n255\n \n#", size),
            Some((1, 1, &b" \n#"[..]))
        );
        assert!(parse(b"P6\n1 1\n255\nabcx", size).is_none());
        assert!(parse(b"P6\n1 1\n255\nab", size).is_none());
        assert!(parse(b"P6\n0 0\n255\n", size).is_none());
        assert!(parse(b"P6\n1 1\n256\nabc", size).is_none());
        assert!(parse(b"P6\n65535 65535\n255\nabc", size).is_none());
    }
}
