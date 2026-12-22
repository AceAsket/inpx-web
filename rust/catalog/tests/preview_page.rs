use std::cell::Cell;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use inpx_catalog::Result;
use inpx_catalog::book_delivery::{Book, LocalBooks, cache_directory};
use inpx_catalog::book_preview::{AnnotationCache, PagePreviewLimits};
use inpx_catalog::legacy_library_files::Covers;
use inpx_catalog::library_sources::Source;
use serde_json::json;
use zip::{ZipWriter, write::SimpleFileOptions};

#[test]
fn list_prefetch_keeps_each_header_with_its_archive_and_survives_a_bad_neighbor() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    // Independent 7z archives, each containing <name>.fb2 with <annotation><p>name</p>.
    let one = STANDARD.decode(concat!(
        "N3q8ryccAAQFuJRwTQAAAAAAAABKAAAAAAAAACYDxiTgAHEARV0AHhGJJjPZvDvmec7rTBC/hUZX5HwU",
        "5d1ovSCzhtsidD5+RhO83Ljva6n+vjC0fkZDgNXgouQQ/mvY8HRTXTvvp1XuU8kAAAEEBgABCU0ABwsB",
        "AAEhIQEADHIACAoBgjyYZwAABQEZDAAAAAAAAAAAAAAAABERAG8AbgBlAC4AZgBiADIAAAAVBgEAIAAAAAAA"
    ))?;
    let two = STANDARD.decode(concat!(
        "N3q8ryccAAQpNhfcTgAAAAAAAABKAAAAAAAAACQX/bngAHEARl0AHhGJJjPZvDvmec7rTBC/hUZX5HwU",
        "5d1ovSCzhtsidD5+RhO83Ljva6n+vjC0fj1rI/KcS8Apa2xWxDL66Mcs4R1Eb4QNAAABBAYAAQlOAAcL",
        "AQABISEBAAxyAAgKASxZlBcAAAUBGQwAAAAAAAAAAAAAAAAREQB0AHcAbwAuAGYAYgAyAAAAFQYBACAAAAAAAA=="
    ))?;
    let dir = tempfile::tempdir()?;
    let sources = [Source {
        kind: None,
        id: "local".into(),
        name: "Library".into(),
        lib_dir: dir.path().to_owned(),
        inpx: Default::default(),
        inpx_file: Default::default(),
        index_dir: None,
        remote: false,
        enabled: true,
    }];
    let mut books = Vec::new();
    for (i, name) in ["one", "two", "bad", "one", "two", "one"]
        .iter()
        .enumerate()
    {
        let bytes: &[u8] = match *name {
            "one" => &one,
            "two" => &two,
            _ => b"bad",
        };
        std::fs::write(dir.path().join(format!("{i}.7z")), bytes)?;
        books.push(serde_json::from_value::<Book>(json!({
            "_uid":i.to_string(), "file":name, "ext":"fb2", "folder":format!("{i}.zip")
        }))?);
    }
    for spare in [false, true] {
        let cache = AnnotationCache::default();
        let mut found = std::collections::HashMap::new();
        cache.visit_page_with_prefetch(
            &books,
            &sources,
            &PagePreviewLimits {
                best_effort: true,
                solid_scan_limit: Some(0),
                ..Default::default()
            },
            || Ok(()),
            || spare.then_some(()),
            |uid, value| {
                found.insert(uid.to_owned(), value);
            },
        )?;
        assert_eq!(found.len(), 5);
        for book in books.iter().filter(|b| b.file != "bad") {
            assert_eq!(found[&book.uid].annotation, book.file);
        }
    }
    Ok(())
}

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
        index_dir: None,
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
fn list_emits_warm_archive_before_other_folders_and_checks_the_file_stamp() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let sources = [Source {
        kind: None,
        id: "local".into(),
        name: "Library".into(),
        inpx: Default::default(),
        inpx_file: Default::default(),
        lib_dir: dir.path().to_owned(),
        index_dir: None,
        remote: false,
        enabled: true,
    }];
    create_archive(dir.path(), "Warm annotation")?;
    let mut books = Vec::<Book>::new();
    for (folder, file) in [("other.zip", "b"), ("books.zip", "a")] {
        books.push(serde_json::from_value(json!({
            "_uid":file, "folder":folder, "file":file, "ext":"fb2"
        }))?);
    }
    let cache = AnnotationCache::default();
    let warm = cache.read_page(&books[1..], &sources, || Ok(()))?;
    let other = dir.path().join("other.zip");
    std::fs::copy(dir.path().join("books.zip"), &other)?;
    let limits = PagePreviewLimits {
        best_effort: true,
        ..Default::default()
    };
    // At the time of the hit the other archive must not have been opened yet.
    // Replacing it here makes its old member unavailable to the rest of the page.
    let mut emitted = Vec::new();
    cache.visit_page_limited(
        &books,
        &sources,
        &limits,
        || Ok(()),
        |uid, value| {
            if uid == "a" {
                std::fs::remove_file(&other).unwrap();
            }
            emitted.push((uid.to_string(), value));
        },
    )?;
    assert_eq!(emitted, [("a".to_string(), warm["a"].clone())]);
    create_archive(dir.path(), "Completely different book")?;
    let no_slots =
        cache.read_page_limited(&books, &sources, &limits, || Err::<(), _>("busy".into()))?;
    assert!(no_slots.is_empty());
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
        index_dir: None,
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

#[test]
fn illustrated_card_and_bounded_gallery_do_not_prepare_a_download() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = cache_directory(dir.path())?;
    let covers = Covers::new(dir.path(), &json!({}), 1, std::time::Duration::from_secs(5));
    let source = Source {
        kind: None,
        id: "local".into(),
        name: "Library".into(),
        inpx: Default::default(),
        inpx_file: Default::default(),
        lib_dir: dir.path().to_owned(),
        index_dir: None,
        remote: false,
        enabled: true,
    };
    let row = json!({"_uid":"u","folder":"books.zip","file":"823809","ext":"fb2","size":100});
    let book: Book = serde_json::from_value(row.clone())?;
    let mut zip = ZipWriter::new(File::create(dir.path().join("books.zip"))?);
    zip.start_file("823809.fb2", SimpleFileOptions::default())?;
    write!(
        zip,
        r##"<FictionBook xmlns:l="http://www.w3.org/1999/xlink"><description><title-info><book-title>Тест</book-title></title-info></description><body><section><title><p>Глава</p></title><p>Текст</p><image l:href="#missing"/><image l:href="#000"/>"##
    )?;
    for i in 0..183 {
        write!(zip, r##"<image l:href="#{i:03}"/>"##)?;
    }
    zip.write_all(b"</section></body></FictionBook>")?;
    zip.finish()?;
    let images = dir.path().join("images");
    std::fs::create_dir(&images)?;
    let mut zip = ZipWriter::new(File::create(images.join("books.zip"))?);
    for i in 0..183 {
        zip.start_file(format!("823809/{i:03}"), SimpleFileOptions::default())?;
        zip.write_all(b"\x89PNG\r\n\x1a\n")?;
        zip.write_all(&[i])?;
    }
    zip.finish()?;
    let local = LocalBooks::default();
    let card = serde_json::to_value(local.fb2_card(&cache, &book, &source, row.clone())?)?;
    let info = &card["bookInfo"];
    assert_eq!(info["galleryCount"], 18);
    assert_eq!(info["annotationMeta"]["stats"]["images"], 183);
    assert_eq!(info["contents"][0]["title"], "Глава");
    assert!(!info["fb2"].to_string().contains("binary"));
    assert!(
        local
            .fb2_embedded_cover(&cache, &book, &source, &covers)?
            .is_none()
    );
    let gallery = local.fb2_gallery(&cache, &book, &source, &covers)?;
    assert_eq!(gallery["images"].as_array().unwrap().len(), 18);
    assert_eq!(gallery["images"][0]["id"], "000");
    assert_eq!(gallery["images"][17]["id"], "017");
    assert_eq!(gallery["limited"], true);
    let response = serde_json::to_value(local.fb2_reader(
        &cache,
        &book,
        &source,
        row.clone(),
        "cover".into(),
    )?)?;
    let reader = &response["bookInfo"];
    assert_eq!(reader["lazyImages"].as_array().unwrap().len(), 183);
    assert_eq!(reader["cover"], "");
    assert_eq!(reader["contents"], info["contents"]);
    assert_eq!(reader["annotationMeta"], info["annotationMeta"]);
    assert!(!reader["fb2"].to_string().contains("binary"));
    let version = reader["contentVersion"].as_str().unwrap();
    let image = |slot| local.fb2_image(&cache, &book, &source, &covers, version, slot);
    assert_eq!(image(0)?.unwrap().bytes[8], 0);
    assert!(image(183)?.is_none());
    local.release_idle();
    assert_eq!(image(182)?.unwrap().bytes[8], 182);
    assert_eq!(std::fs::read_dir(&cache)?.count(), 0);
    let full = local.prepare(&cache, &book, &source, &covers, None)?;
    let xml = std::fs::read_to_string(full.reader_file(&cache, "fb2")?)?;
    assert_eq!(xml.matches("<binary ").count(), 183);
    std::fs::remove_file(images.join("books.zip"))?;
    assert!(image(0)?.is_none());
    let changed = serde_json::to_value(local.fb2_card(&cache, &book, &source, row)?)?;
    assert_eq!(changed["bookInfo"]["galleryCount"], 0);
    assert_ne!(
        changed["bookInfo"]["contentVersion"],
        info["contentVersion"]
    );
    Ok(())
}

#[test]
fn lazy_plain_reader_reuses_the_extraction_until_source_change_or_idle() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = cache_directory(dir.path())?;
    let source = Source {
        kind: None,
        id: "local".into(),
        name: "Library".into(),
        inpx: Default::default(),
        inpx_file: Default::default(),
        lib_dir: dir.path().to_owned(),
        index_dir: None,
        remote: false,
        enabled: true,
    };
    let row = json!({"_uid":"plain","folder":"books.zip","file":"a","ext":"fb2"});
    let book: Book = serde_json::from_value(row.clone())?;
    let local = LocalBooks::default();
    let open = || local.fb2_reader(&cache, &book, &source, row.clone(), String::new());
    create_archive(dir.path(), "First edition")?;
    let first = serde_json::to_value(open()?)?;
    assert_eq!(first["bookInfo"]["lazyImages"], json!([]));
    let first_file = std::fs::read_dir(&cache)?.next().unwrap()?.path();
    assert_eq!(serde_json::to_value(open()?)?, first);
    assert!(first_file.join("book").is_file());
    assert_eq!(std::fs::read_dir(&cache)?.count(), 1);
    create_archive(dir.path(), "Second edition with a new annotation")?;
    let changed = serde_json::to_value(open()?)?;
    assert_ne!(
        first["bookInfo"]["contentVersion"],
        changed["bookInfo"]["contentVersion"]
    );
    assert!(
        changed["bookInfo"]["fb2"]
            .to_string()
            .contains("Second edition")
    );
    local.release_idle();
    assert_eq!(std::fs::read_dir(&cache)?.count(), 0);
    Ok(())
}

#[test]
fn disk_reader_cache_respects_current_metadata_and_source_version() -> Result<()> {
    use std::io::Read;
    let dir = tempfile::tempdir()?;
    let cache = cache_directory(dir.path())?;
    let source = Source {
        kind: None,
        id: "local".into(),
        name: "Library".into(),
        inpx: Default::default(),
        inpx_file: Default::default(),
        lib_dir: dir.path().to_owned(),
        index_dir: None,
        remote: false,
        enabled: true,
    };
    let row = json!({"_uid":"large","folder":"","file":"b","ext":"fb2","title":"A","size":10});
    let book: Book = serde_json::from_value(row.clone())?;
    let filename = dir.path().join("b.fb2");
    let mut file = File::create(&filename)?;
    write!(
        file,
        "<FictionBook><body><section><title>Chapter</title><p>"
    )?;
    for _ in 0..2048 {
        file.write_all(&[b'x'; 4096])?;
    }
    write!(file, "</p></section></body></FictionBook>")?;
    drop(file);
    let local = LocalBooks::default();
    let open = |title: &str| -> Result<Vec<u8>> {
        let mut info = local.fb2_reader(&cache, &book, &source, row.clone(), String::new())?;
        info.book_object_mut()
            .unwrap()
            .insert("title".into(), title.into());
        let mut data = Vec::new();
        info.write_reader(&mut data, true)?;
        Ok(data)
    };
    let first = open("First")?;
    let second = open("First")?;
    assert_eq!(first, second);
    local.release_idle();
    let third = open("Changed")?;
    let mut json = Vec::new();
    flate2::read::GzDecoder::new(third.as_slice()).read_to_end(&mut json)?;
    let value: serde_json::Value = serde_json::from_slice(&json)?;
    assert_eq!(value["bookInfo"]["book"]["title"], "Changed");
    assert_eq!(value["bookInfo"]["book"]["inpxSize"], 10);
    assert_eq!(value["bookInfo"]["contents"][0]["title"], "Chapter");
    std::fs::write(
        &filename,
        "<FictionBook><body><p>new edition</p></body></FictionBook>",
    )?;
    let mut changed = String::new();
    flate2::read::GzDecoder::new(open("Changed")?.as_slice()).read_to_string(&mut changed)?;
    assert!(changed.contains("new edition"));
    Ok(())
}

#[test]
fn lazy_embedded_fb2_keeps_only_referenced_images_and_reserves_their_size() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let dir = tempfile::tempdir()?;
    let cache = cache_directory(dir.path())?;
    let covers = Covers::new(dir.path(), &json!({}), 1, std::time::Duration::from_secs(5));
    let source = Source {
        kind: None,
        id: "local".into(),
        name: "Library".into(),
        inpx: Default::default(),
        inpx_file: Default::default(),
        lib_dir: dir.path().to_owned(),
        index_dir: None,
        remote: false,
        enabled: true,
    };
    let row = json!({"_uid":"u","folder":"books.zip","file":"1","ext":"fb2"});
    let book: Book = serde_json::from_value(row.clone())?;
    let mut zip = ZipWriter::new(File::create(dir.path().join("books.zip"))?);
    zip.start_file("1.fb2", SimpleFileOptions::default())?;
    let png = include_bytes!("../../../client/assets/reader-icon-192.png");
    let encoded = STANDARD.encode(png);
    write!(
        zip,
        r##"<FictionBook><description/><body><section><image href="#pic"/><image href="#pic"/></section></body>
        <binary id="empty"/><binary id="unused">Zg==</binary><binary id="pic" content-type="image/png"><![CDATA[{encoded}]]></binary></FictionBook>"##
    )?;
    zip.finish()?;
    let local = LocalBooks::default();
    let value =
        serde_json::to_value(local.fb2_reader(&cache, &book, &source, row, String::new())?)?;
    let info = &value["bookInfo"];
    assert_eq!(
        info["lazyImages"],
        json!([{"id":"pic","width":192,"height":192}])
    );
    assert!(!info["fb2"].to_string().contains("binary"));
    let version = info["contentVersion"].as_str().unwrap();
    let image = local
        .fb2_image(&cache, &book, &source, &covers, version, 0)?
        .unwrap();
    assert_eq!(image.bytes, png);
    let staged = std::fs::read_dir(&cache)?.next().unwrap()?.path();
    assert_eq!(
        local
            .fb2_image(&cache, &book, &source, &covers, version, 0)?
            .unwrap()
            .bytes,
        png
    );
    assert!(staged.join("book").is_file());
    local.release_idle();
    assert!(!staged.exists());
    assert_eq!(
        local
            .fb2_image(&cache, &book, &source, &covers, version, 0)?
            .unwrap()
            .bytes,
        png
    );
    local.release_idle();
    assert_eq!(std::fs::read_dir(&cache)?.count(), 0);
    Ok(())
}

#[test]
fn missing_fb2_cover_and_empty_preview_share_one_read_in_either_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = cache_directory(dir.path())?;
    let covers = Covers::new(dir.path(), &json!({}), 1, std::time::Duration::from_secs(5));
    let sources = [Source {
        kind: None,
        id: "local".into(),
        name: "Library".into(),
        inpx: Default::default(),
        inpx_file: Default::default(),
        lib_dir: dir.path().to_owned(),
        index_dir: None,
        remote: false,
        enabled: true,
    }];
    let books: Vec<Book> = ["823809", "second", "third"]
        .iter()
        .map(|name| {
            serde_json::from_value(
                json!({"_uid":name, "folder":"books.zip", "file":name,"ext":"fb2"}),
            )
        })
        .collect::<serde_json::Result<_>>()?;
    let path = dir.path().join("books.zip");
    let mut zip = ZipWriter::new(File::create(&path)?);
    for book in &books {
        zip.start_file(format!("{}.fb2", book.file), SimpleFileOptions::default())?;
        write!(
            zip,
            "<FictionBook><description><title-info><keywords>test</keywords></title-info></description><body><section><p>{}</p></section></body></FictionBook>",
            "x".repeat(262144)
        )?;
    }
    zip.finish()?;
    let local = LocalBooks::default();
    let preview = &local.previews;
    for (index, book) in books.iter().enumerate() {
        let rows = std::slice::from_ref(book);
        assert!(!preview.confirmed_missing_cover(book, &sources));
        let web = || preview.read_web(&book.uid, Some(book), &sources);
        if index == 0 {
            assert!(preview.read_page(rows, &sources, || Ok(()))?.is_empty());
        } else if index == 1 {
            assert_eq!(web()["bookPreview"]["annotationStatus"], "empty");
        }
        assert!(
            local
                .prepare_for_cover(&cache, book, &sources[0], &covers)?
                .is_none()
        );
        assert!(
            preview
                .read_page::<()>(rows, &sources, || panic!("duplicate extraction"))?
                .is_empty()
        );
        let data = web();
        assert!(preview.confirmed_missing_cover(book, &sources));
        assert_eq!(data["bookPreview"]["annotationStatus"], "empty");
        assert_eq!(data["bookPreview"]["keywords"], "test");
        assert_eq!(data["bookPreview"]["bookUid"], book.uid);
    }
    assert!(std::fs::read_dir(&cache)?.next().is_none());
    // An external image takes precedence over a cached FB2 with no coverpage.
    let before_sidecar = preview.missing_cover_evidence(&books[1], &sources).unwrap();
    assert!(before_sidecar.is_current());
    let external = dir.path().join("covers");
    std::fs::create_dir(&external)?;
    let mut sidecar = ZipWriter::new(File::create(external.join("books.zip"))?);
    sidecar.start_file("second", SimpleFileOptions::default())?;
    sidecar.write_all(b"external cover")?;
    sidecar.finish()?;
    assert!(!before_sidecar.is_current());
    assert!(!preview.confirmed_missing_cover(&books[1], &sources));
    let before_book = preview.missing_cover_evidence(&books[0], &sources).unwrap();
    assert!(before_book.is_current());
    // Missing covers must never suppress a download or a replacement archive.
    let book = &books[0];
    assert!(
        local
            .prepare(&cache, book, &sources[0], &covers, None)?
            .size()
            > 262144
    );
    let mut zip = ZipWriter::new(File::create(&path)?);
    zip.start_file("823809.fb2", SimpleFileOptions::default())?;
    let xml = format!(
        r##"<FictionBook><description><title-info><coverpage><image l:href="#c"/></coverpage></title-info><publish-info><year>1998</year></publish-info></description><body><section><p>{}</p></section></body><binary id="c" content-type="image/png">iVBORw0KGgo=</binary></FictionBook>"##,
        "y".repeat(65536)
    );
    zip.write_all(xml.as_bytes())?;
    zip.finish()?;
    assert!(!before_book.is_current());
    let restored = local
        .prepare_for_cover(&cache, book, &sources[0], &covers)?
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(restored.reader_file(&cache, "fb2")?)?,
        xml
    );
    let web = preview.read_web("alias", Some(book), &sources);
    assert!(!preview.confirmed_missing_cover(book, &sources));
    assert_eq!(web["bookPreview"]["bookUid"], "alias");
    assert_eq!(web["bookPreview"]["publishedYear"], "1998");
    Ok(())
}
