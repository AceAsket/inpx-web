use std::fs::File;
use std::path::Path;

use djvu_rs::{Document, ParseOptions, ResourceLimits, ThumbnailStrategy};
use inpx_catalog::Result;
use inpx_catalog::legacy_library_files::{CoverSize, MAX_DJVU_BYTES};

/// Run in a child process under the server's image budget and deadline.
/// Only self-contained documents are accepted, never indirect file references.
pub(crate) fn worker(input: &Path, output: &Path, size: CoverSize) -> Result<()> {
    let (width, height) = size.dimensions();
    if input.metadata()?.len() > MAX_DJVU_BYTES {
        return Err("DjVu file too large".into());
    }
    let options = ParseOptions {
        limits: Some(ResourceLimits {
            max_file_bytes: Some(MAX_DJVU_BYTES),
            max_pages: Some(10_000),
            max_components: Some(20_000),
            max_page_pixels: Some(48_000_000),
            max_decoded_bytes: Some(256 * 1024 * 1024),
            max_render_pixels: Some(u64::from(width) * u64::from(height)),
            ..Default::default()
        }),
    };
    let document = Document::open_with_options(input, &options)?;
    let page =
        document
            .page(0)?
            .thumbnail_with_strategy(width, height, ThumbnailStrategy::RenderOnly)?;
    let mut encoder = png::Encoder::new(File::create_new(output)?, page.width, page.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&page.data)?;
    writer.finish()?;
    Ok(())
}
