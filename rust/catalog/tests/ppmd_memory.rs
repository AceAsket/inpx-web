use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use std::fs;

// Keep this as a separate test binary so the high-water mark belongs to this extraction.
// 7-Zip reduces the model for tiny inputs. This fixture has the PPMd memory property
// set to 2^28 bytes and both header CRCs recomputed. Verified with 7za (PPMD:o32:mem28).
const ARCHIVE: &str = concat!(
    "N3q8ryccAAR/wVh+EgAAAAAAAABGAAAAAAAAAHGz2X8APAzzlY65uwwlzfCs3NgSbAABBAYAAQkSAAcL",
    "AQABIwMEAQUgAAAAEAwOAAgKAZN+VUEAAAUBGQYAAAAAAAARDQBhAC4AZgBiADIAAAAVBgEAIAAAAAAA",
);

#[cfg(target_os = "linux")]
fn peak_kib() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let peak = status.lines().find_map(|s| s.strip_prefix("VmHWM:"))?;
    peak.split_whitespace().next()?.parse().ok()
}

#[test]
fn short_book_does_not_require_a_resident_256_mib_model() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("books.7z");
    let destination = dir.path().join("out.fb2");
    fs::write(&source, STANDARD.decode(ARCHIVE).unwrap()).unwrap();
    let request = json!({
        "source": source, "name": "a.fb2", "destination": destination,
        "prefix": 0, "limit": 1024,
    });
    let mut reply = Vec::new();
    #[cfg(target_os = "linux")]
    let before = peak_kib();
    inpx_catalog::book_archive::serve(format!("{request}\n").as_bytes(), &mut reply).unwrap();
    assert_eq!(fs::read(destination).unwrap(), b"<FictionBook/>");
    #[cfg(target_os = "linux")]
    if let (Some(start), Some(end)) = (before, peak_kib()) {
        assert!(
            end.saturating_sub(start) < 128 * 1024,
            "small PPMd extraction raised peak RSS from {start} to {end} KiB"
        );
    }
}
