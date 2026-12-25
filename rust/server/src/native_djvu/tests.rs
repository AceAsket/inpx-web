use super::*;
use djvu_rs::{
    Document, bzz::bzz_decode, bzz_encode::bzz_encode,
    jb2_encode::encode_djvm_bundle_jb2_with_shared,
};

fn fixture() -> Vec<u8> {
    let mut symbol = Bitmap::new(4, 5);
    let mut page = Bitmap::new(64, 96);
    for y in 0..5 {
        for x in 0..4 {
            symbol.set_black(x, y);
            page.set_black(9 + x, 10 + y);
        }
    }
    encode_djvm_bundle_jb2_with_shared(&[page, Bitmap::new(10, 10)], &[symbol], 300)
}

fn read_word(bytes: &[u8]) -> usize {
    u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize
}

// Rename both INCLs and the BZZ-compressed DIRM entry to "Стол0001.djvi"
// in Windows-1251. Recompression may shift every absolute component offset.
fn legacy_name(bytes: &[u8]) -> Vec<u8> {
    fn rename(data: &mut [u8]) {
        while let Some(i) = data.windows(13).position(|s| s == b"dict0001.djvi") {
            data[i..i + 4].copy_from_slice(b"\xd1\xf2\xee\xeb");
        }
    }
    let old_len = read_word(&bytes[20..]);
    let old_end = 24 + old_len.next_multiple_of(2);
    let start = 27 + 4 * usize::from(u16::from_be_bytes([bytes[25], bytes[26]]));
    let mut meta = bzz_decode(&bytes[start..24 + old_len]).unwrap();
    rename(&mut meta);
    let mut out = bytes[..start].to_vec();
    out.extend(bzz_encode(&meta));
    let len = (out.len() - 24) as u32;
    out[20..24].copy_from_slice(&len.to_be_bytes());
    out.resize(out.len().next_multiple_of(2), 0);
    let new_end = out.len();
    for off in out[27..start].as_chunks_mut::<4>().0 {
        let shifted = read_word(off) - old_end + new_end;
        off.copy_from_slice(&(shifted as u32).to_be_bytes());
    }
    out.extend_from_slice(&bytes[old_end..]);
    rename(&mut out[new_end..]);
    let len = (out.len() - 12) as u32;
    out[8..12].copy_from_slice(&len.to_be_bytes());
    out
}

#[test]
fn shared_dictionary_ids_are_bytes() {
    let bytes = fixture();
    let expected = Document::from_bytes(bytes.clone())
        .unwrap()
        .page(0)
        .unwrap()
        .decode_mask()
        .unwrap()
        .unwrap();
    assert!(expected.get(9, 10));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan.djvu");
    for data in [legacy_name(&bytes), bytes] {
        std::fs::write(&path, data).unwrap();
        let (doc, _) = first::open(&path, &ParseOptions::default(), 0).unwrap();
        let actual = doc.page(0).unwrap().decode_mask().unwrap().unwrap();
        assert_eq!(actual.data, expected.data);
        let (second, index) = first::open(&path, &ParseOptions::default(), 1).unwrap();
        let page = second.page(index).unwrap();
        assert_eq!((page.width(), page.height()), (10, 10));
        assert!(page.decode_mask().unwrap().is_some());
        assert!(first::open(&path, &ParseOptions::default(), 2).is_err());
    }
}

#[test]
fn different_non_utf8_ids_do_not_match() {
    let mut bytes = legacy_name(&fixture());
    let link = bytes.windows(4).position(|s| s == b"INCL").unwrap();
    bytes[link + 8] = 0xff;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan.djvu");
    std::fs::write(&path, bytes).unwrap();
    let (doc, _) = first::open(&path, &ParseOptions::default(), 0).unwrap();
    assert!(doc.page(0).unwrap().decode_mask().is_err());
}

#[test]
fn only_first_page_counts_towards_pixel_limit() {
    let mut bytes = fixture();
    let info = bytes.windows(4).rposition(|b| b == b"INFO").unwrap();
    bytes[info + 8..info + 12].copy_from_slice(&[0x20, 0, 0x20, 0]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan.djvu");
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(
        first::metadata(&path, &ParseOptions::default()).unwrap()["pages"],
        2
    );
    worker(&path, &dir.path().join("cover.ppm"), CoverSize::Thumbnail).unwrap();
    assert!(render(&path, &dir.path().join("large.ppm"), 2, (1024, 1024)).is_err());
    bytes[24] &= 0x7f;
    std::fs::write(&path, bytes).unwrap();
    assert!(
        worker(
            &path,
            &dir.path().join("indirect.ppm"),
            CoverSize::Thumbnail
        )
        .is_err()
    );
}

#[test]
fn halftones_keep_ink_coverage() {
    let mut mask = Bitmap::new(18, 12);
    for y in 0..12 {
        for x in (y % 2..18).step_by(2) {
            mask.set_black(x, y);
        }
    }
    for rotation in [
        Rotation::None,
        Rotation::Cw90,
        Rotation::Ccw90,
        Rotation::Rot180,
    ] {
        let (w, h, rgb) = downsample(&mask, rotation, 3, 3);
        assert_eq!(w * h, 6);
        assert!(rgb.iter().all(|&b| b == 128));
    }
    let (_, _, rgb) = downsample(&mask, Rotation::None, 5, 4);
    assert!(rgb.iter().all(|&b| (120..=135).contains(&b)));
}
