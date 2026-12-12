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
            "<FictionBook><description><title-info><annotation><p>{body}</p></annotation></title-info><publish-info><year>2018</year></publish-info></description><body>{}</body></FictionBook>",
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
    zip.start_file("broken.fb2", options)?;
    zip.write_all(b"not an FB2")?;
    let mut epub = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    epub.start_file("META-INF/container.xml", options)?;
    epub.write_all(
        br#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
    )?;
    epub.start_file("book.opf", options)?;
    epub.write_all(br#"<package><metadata><date>2012-01-05</date><description>EPUB text</description></metadata></package>"#)?;
    zip.start_file("edition.epub", options)?;
    zip.write_all(&epub.finish()?.into_inner())?;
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
    let mut books: Vec<Book> = ["b", "a", "c", "a", "d", "broken", "missing"]
        .iter()
        .enumerate()
        .map(|(i, name)| {
            serde_json::from_value(
                json!({"_uid":i.to_string(),"folder":"books.zip","file":name,"ext":"fb2"}),
            )
            .unwrap()
        })
        .collect();
    books.push(serde_json::from_value(json!({
        "_uid":"epub", "file":"edition", "folder":"books.zip", "ext":"epub"
    }))?);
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
        assert_eq!(result.len(), 6);
        assert_eq!(result["epub"].annotation, "EPUB text");
        assert_eq!(result["epub"].published_year, Some(2012));
        assert_eq!(result["0"].annotation, "Второй");
        assert_eq!(result["0"].published_year, None);
        assert_eq!(result["1"].annotation, text);
        assert_eq!(result["1"].published_year, Some(2018));
        assert_eq!(result["2"].annotation, "");
        assert_eq!(result["2"].published_year, Some(2018));
        assert_eq!(result["3"], result["1"]);
        assert_eq!(result["4"].annotation, "Страница");
        assert!(!result.contains_key("5"));
        assert!(!result.contains_key("6"));
        let hit = cache.read_page::<()>(&books, &sources, || panic!("cache hit used a slot"))?;
        assert_eq!(result, hit);
    }
    Ok(())
}

#[test]
fn corrupt_directory_backs_off_until_the_archive_is_replaced() -> Result<()> {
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
    let books: Vec<Book> = ["a", "b"]
        .iter()
        .map(|name| {
            serde_json::from_value(
                json!({"_uid":name, "folder":"books.zip", "file":name,"ext":"fb2"}),
            )
        })
        .collect::<serde_json::Result<_>>()?;
    let cache = AnnotationCache::default();
    for batch in [&books[..], &books[..1]] {
        std::fs::write(dir.path().join("books.zip"), b"broken zip")?;
        assert!(cache.read_page(batch, &sources, || Ok(()))?.is_empty());
        assert!(
            cache
                .read_page::<()>(batch, &sources, || panic!("damaged archive reopened"))?
                .is_empty()
        );
        create_archive(dir.path(), "Restored")?;
        let result = cache.read_page(batch, &sources, || Ok(()))?;
        assert_eq!(result["a"].annotation, "Restored");
    }
    Ok(())
}
