use std::cell::Cell;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use inpx_catalog::Result;
use inpx_catalog::book_delivery::Book;
use inpx_catalog::book_preview::AnnotationCache;
use inpx_catalog::library_sources::Source;
use serde_json::json;
use zip::{ZipWriter, write::SimpleFileOptions};

fn create_archive(root: &Path, text: &str) -> Result<()> {
    let mut zip = ZipWriter::new(File::create(root.join("books.zip"))?);
    let options = SimpleFileOptions::default();
    let fb2 = |body: &str| {
        format!(
            "<FictionBook><description><title-info><annotation><p>{body}</p></annotation></title-info></description><body>{}</body></FictionBook>",
            "x".repeat(65536)
        )
    };
    zip.start_file("a.fb2", options)?;
    zip.write_all(fb2(text).as_bytes())?;
    zip.start_file("b.fb2", options)?;
    let long = format!(
        "<FictionBook><!-- </description> {} --><f:description><f:title-info><f:annotation>Второй</f:annotation></f:title-info></f:description></FictionBook>",
        "x".repeat(9000)
    );
    let mut gzip = flate2::write::GzEncoder::new(&mut zip, flate2::Compression::fast());
    gzip.write_all(long.as_bytes())?;
    gzip.finish()?;
    zip.start_file("c.fb2", options)?;
    zip.write_all(fb2("").as_bytes())?;
    zip.start_file("d.fb2", options)?;
    zip.write_all(&encoding_rs::WINDOWS_1251.encode(&fb2("Страница")).0)?;
    zip.finish()?;
    Ok(())
}

#[test]
fn archive_page_shares_permit_preserves_order_and_rechecks_replaced_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let sources = [Source {
        kind: None,
        id: "local".into(),
        name: "Library".into(),
        inpx: Default::default(),
        inpx_file: Default::default(),
        lib_dir: dir.path().to_owned(),
        remote: false,
        enabled: true,
    }];
    let books: Vec<Book> = ["b", "a", "c", "a", "d"]
        .iter()
        .enumerate()
        .map(|(i, name)| {
            serde_json::from_value(
                json!({"_uid":i.to_string(),"folder":"books.zip","file":name,"ext":"fb2"}),
            )
            .unwrap()
        })
        .collect();
    let cache = AnnotationCache::default();
    for text in ["Первый", "Замена книги"] {
        create_archive(dir.path(), text)?;
        assert!(
            cache
                .read_page(&books, &sources, || Err::<(), _>("busy".into()))
                .is_err()
        );
        let acquired = Cell::new(0);
        let result = cache.read_page(&books, &sources, || {
            acquired.set(acquired.get() + 1);
            Ok(())
        })?;
        assert_eq!(acquired.get(), 1);
        assert_eq!(result.len(), 4);
        assert_eq!(result["0"], "Второй");
        assert_eq!(result["1"], text);
        assert!(!result.contains_key("2"));
        assert_eq!(result["3"], text);
        assert_eq!(result["4"], "Страница");
        let hit = cache.read_page::<()>(&books, &sources, || panic!("cache hit used a slot"))?;
        assert_eq!(result, hit);
    }
    Ok(())
}
