use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use inpx_catalog::Result;
use inpx_catalog::genre_filter::GenreFilter;
use inpx_catalog::library_sources::{Kind, Source};
use inpx_catalog::opds_catalogue::{EntityRequest, EntityView, Field};
use inpx_catalog::standalone_catalogue::{Catalogue, CatalogueFiles, IdlePolicy};
use serde_json::{Value, json};
use zip::{ZipWriter, write::SimpleFileOptions};

fn source(root: &Path, id: &str, lines: &str) -> Result<Source> {
    let dir = root.join(id);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("test.inpx");
    let mut zip = ZipWriter::new(File::create(&path)?);
    zip.start_file("books.inp", SimpleFileOptions::default())?;
    zip.write_all(lines.replace('|', "\x04").as_bytes())?;
    zip.finish()?;
    Ok(Source {
        kind: Some(Kind::Inpx),
        id: id.into(),
        name: id.into(),
        inpx_file: path.clone(),
        inpx: path,
        lib_dir: dir,
        index_dir: None,
        remote: false,
        enabled: true,
    })
}

fn files(root: &Path) -> CatalogueFiles {
    CatalogueFiles {
        data: root.join("data"),
        filter: root.join("absent.json"),
        low_memory: true,
    }
}

fn names(
    catalogue: &Catalogue,
    field: &str,
    query: &Value,
    profile: &GenreFilter,
) -> Result<Value> {
    catalogue.browser_names_restricted(field, query.as_object().unwrap(), profile)
}

#[test]
fn series_marking_uses_unread_numbered_volumes_across_pages_and_filters() -> Result<()> {
    let root = tempfile::tempdir()?;
    let sources = [source(
        root.path(),
        "main",
        concat!(
            "Лев:|sf:|Введение|Цикл|0|1|100|11|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|det:|Первый|Цикл|1|2|100|12|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Удалён|Цикл|1|3|100|13|1|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Второй|Цикл|2|4|100|14|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Third|Цикл|3|5|100|15|0|fb2|2024-01-01|en|4|\n",
            "Лев:|sf:|Четвёртый|Цикл|4|6|100|16|0|fb2|2024-01-01|ru|4|\n",
        ),
    )?];
    let cat = files(root.path()).open_or_create(&sources, |_| Ok(()))?;
    let sf = GenreFilter::from_input(&json!({"mode":"allow","genres":["sf"]}), false)?;
    let all = cat.browser_books(json!({"del":0}).as_object().unwrap())?;
    let uid = |id: &str| {
        all["found"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["libid"] == id)
            .unwrap()["_uid"]
            .as_str()
            .unwrap()
    };
    let profile = |id: &str, third: Value| {
        json!({"id":id,"readerProgress":{
            (uid("14")):{"percent":0.999}, (uid("15")):third, (uid("16")):{"percent":1}
        }})
    };
    let file = root.path().join("reading-lists.json");
    let users = [
        profile("partial", json!({"percent":0.59})),
        profile("done", json!({"percent":1})),
        profile("hidden", json!({"percent":1,"hidden":true})),
    ];
    std::fs::write(
        &file,
        json!({"users":users,"metadataOverrides":{(uid("15")):{"serno":2.5}}}).to_string(),
    )?;
    let state = inpx_catalog::reader_state::ReaderState::new(root.path());
    let stamp = inpx_catalog::opds_access::current_stamp(&file)?.unwrap();
    let page = |owner, restriction: &GenreFilter| {
        let reading = state.catalogue_reading(&stamp, owner)?;
        cat.browser_entity_restricted(
            &json!({"kind":"series","name":"Цикл","filters":{"lang":"ru"},"page":3,"limit":1,
                "includeFirstUnreadVolume":true}),
            &reading,
            restriction,
        )
    };
    let partial = page(Some("partial"), &sf)?;
    assert_eq!(partial["books"][0]["title"], "Четвёртый");
    assert_eq!(partial["next"]["title"], "Введение");
    assert_eq!(partial["read"], 2);
    assert_eq!(partial["firstUnreadVolume"], 2.5);
    assert_eq!(page(Some("hidden"), &sf)?["firstUnreadVolume"], 2.5);
    assert_eq!(page(Some("done"), &sf)?["firstUnreadVolume"], Value::Null);
    assert_eq!(
        page(Some("done"), &GenreFilter::none())?["firstUnreadVolume"],
        1.0
    );
    assert!(page(None, &sf)?.get("firstUnreadVolume").is_none());
    let reading = state.catalogue_reading(&stamp, Some("partial"))?;
    let after = |id: &str, filters: Value| {
        cat.browser_entity_restricted(
            &json!({"kind":"series","name":"Цикл","afterBookUid":uid(id),"limit":1,"filters":filters}),
            &reading, &sf,
        )
    };
    assert_eq!(after("14", json!({}))?["next"]["serno"], 2.5);
    assert_eq!(
        after("14", json!({"lang":"ru"}))?["next"]["title"],
        "Четвёртый"
    );
    for id in ["11", "16"] {
        assert!(after(id, json!({}))?["next"].is_null());
    }
    let delivery = state
        .activity_view(&stamp, "hidden", "series")?
        .render(&cat, &json!({"operation":"series","name":"Цикл"}))?;
    let hidden = delivery["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["uid"] == uid("15"))
        .unwrap();
    assert_eq!(hidden["percent"], 0.0);
    Ok(())
}

#[test]
fn series_continuation_follows_visible_activity_across_pages_without_wrapping() -> Result<()> {
    let root = tempfile::tempdir()?;
    let sources = [source(
        root.path(),
        "main",
        concat!(
            "Лев:|sf:|Первый|Цикл|1|1|100|11|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Второй|Цикл|2|2|100|12|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|det:|Third|Цикл|3|3|100|13|0|fb2|2024-01-01|en|4|\n",
            "Лев:|sf:|Четвёртый|Цикл|4|4|100|14|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Пятый|Цикл|5|5|100|15|0|fb2|2024-01-01|ru|4|\n",
        ),
    )?];
    let cat = files(root.path()).open_or_create(&sources, |_| Ok(()))?;
    let all = GenreFilter::none();
    let sf = GenreFilter::from_input(&json!({"mode":"allow","genres":["sf"]}), false)?;
    let books = cat.batch_series_restricted("Цикл", &all)?;
    let [one, two, three, four, five] = books.as_slice() else {
        panic!("expected five volumes");
    };
    let done = json!({"percent":1,"updatedAt":"2026-03-01T10:00:00Z"});
    let recent = json!({"percent":0.59,"updatedAt":"2026-03-02T10:00:00Z"});
    let file = root.path().join("reading-lists.json");
    let state = inpx_catalog::reader_state::ReaderState::new(root.path());
    let reading = |progress: Value, overrides: Value| {
        let data = json!({"users":[{"id":"reader","readerProgress":progress}],"metadataOverrides":overrides});
        std::fs::write(&file, data.to_string())?;
        let stamp = inpx_catalog::opds_access::current_stamp(&file)?.unwrap();
        state.catalogue_reading(&stamp, Some("reader"))
    };
    let options = json!({"kind":"series","name":"Цикл","limit":1,"includeFirstUnreadVolume":true});
    let page =
        |progress| cat.browser_entity_restricted(&options, &reading(progress, json!({}))?, &all);
    let finished = page(json!({(four):done}))?;
    assert_eq!(finished["books"][0]["_uid"], one.as_str());
    assert_eq!(finished["read"], 1);
    assert_eq!(finished["firstUnreadVolume"], 1.0);
    assert_eq!(finished["next"]["_uid"], five.as_str());
    let next = |progress| -> Result<Value> { Ok(page(progress)?["next"]["_uid"].clone()) };
    assert_eq!(next(json!({(four):recent}))?, four.as_str());
    assert_eq!(next(json!({(four):{"percent":1}}))?, five.as_str());
    assert_eq!(
        next(json!({(four):{"percent":0.59},(five):{"percent":1}}))?,
        four.as_str()
    );
    assert!(page(json!({(five):{"percent":1}}))?["next"].is_null());
    assert!(page(json!({(five):done}))?["next"].is_null());
    assert_eq!(next(json!({(two):done,(four):done}))?, five.as_str());
    assert_eq!(next(json!({(two):recent,(four):done}))?, two.as_str());
    let progress = json!({(two):done,(three):recent});
    let scoped = reading(progress, json!({}))?;
    let mut filtered = options.clone();
    filtered["filters"] = json!({"lang":"ru"});
    for (query, profile) in [(&filtered, &all), (&options, &sf)] {
        let result = cat.browser_entity_restricted(query, &scoped, profile)?;
        assert_eq!(result["next"]["_uid"], four.as_str());
    }
    let ignored = json!({(four):done,
        (one):{"percent":0.4,"updatedAt":recent["updatedAt"],"hidden":true},
        (two):{"percent":0.3,"updatedAt":recent["updatedAt"],"relinkedTo":one},
        (three):{"percent":0,"updatedAt":recent["updatedAt"]}});
    assert_eq!(next(ignored)?, five.as_str());
    let revised = reading(json!({(four):done}), json!({(three):{"serno":4.5}}))?;
    let result = cat.browser_entity_restricted(&options, &revised, &all)?;
    assert_eq!(result["next"]["_uid"], three.as_str());
    Ok(())
}

#[test]
fn author_continuation_stays_in_the_last_active_series() -> Result<()> {
    let root = tempfile::tempdir()?;
    let sources = [source(
        root.path(),
        "main",
        concat!(
            "Лев:|sf:|Альманах||0|1|100|11|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Введение|Цикл|0|2|100|12|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Четвёртый|Цикл|4|3|100|13|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|det:|Пятый|Цикл|5|4|100|14|0|fb2|2024-01-01|en|4|\n",
            "Лев:|sf:|Шестой|Цикл|6|5|100|15|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Другой пятый|Другой цикл|5|6|100|16|0|fb2|2024-01-01|ru|4|\n",
        ),
    )?];
    let cat = files(root.path()).open_or_create(&sources, |_| Ok(()))?;
    let all = GenreFilter::none();
    let sf = GenreFilter::from_input(&json!({"mode":"allow","genres":["sf"]}), false)?;
    let books = cat.batch_series_restricted("Цикл", &all)?;
    let [intro, four, five, six] = books.as_slice() else {
        panic!("expected four volumes");
    };
    let done = json!({"percent":1,"updatedAt":"2026-03-01T10:00:00Z"});
    let file = root.path().join("reading-lists.json");
    let state = inpx_catalog::reader_state::ReaderState::new(root.path());
    let reading = |progress: Value, overrides: Value| {
        let data = json!({"users":[{"id":"reader","readerProgress":progress}],"metadataOverrides":overrides});
        std::fs::write(&file, data.to_string())?;
        let stamp = inpx_catalog::opds_access::current_stamp(&file)?.unwrap();
        state.catalogue_reading(&stamp, Some("reader"))
    };
    let author = json!({"kind":"author","name":"Лев","limit":1});
    let finished = reading(json!({(four):done}), json!({}))?;
    let page = cat.browser_entity_restricted(&author, &finished, &all)?;
    assert_eq!(page["books"][0]["title"], "Альманах");
    let standalone = page["books"][0]["_uid"].as_str().unwrap();
    assert_eq!(page["next"]["title"], "Пятый");
    let mut filtered = author.clone();
    filtered["filters"] = json!({"lang":"ru"});
    for (query, profile) in [(&filtered, &all), (&author, &sf)] {
        let result = cat.browser_entity_restricted(query, &finished, profile)?;
        assert_eq!(result["next"]["title"], "Шестой");
    }
    let next = |progress, overrides| -> Result<Value> {
        let profile = reading(progress, overrides)?;
        Ok(cat.browser_entity_restricted(&author, &profile, &all)?["next"]["title"].clone())
    };
    assert_eq!(next(json!({}), json!({}))?, "Альманах");
    assert_eq!(next(json!({(standalone):done}), json!({}))?, "Другой пятый");
    assert_eq!(
        next(json!({(four):done}), json!({(four):{"series":""}}))?,
        "Альманах"
    );
    assert_eq!(next(json!({(intro):done}), json!({}))?, "Четвёртый");
    assert_eq!(
        next(json!({(four):{"percent":0.55}}), json!({}))?,
        "Четвёртый"
    );
    assert_eq!(next(json!({(four):done,(five):done}), json!({}))?, "Шестой");
    assert!(next(json!({(six):done}), json!({}))?.is_null());
    assert_eq!(next(json!({(six):{"percent":1}}), json!({}))?, "Введение");
    let hidden = json!({"percent":0.5,"hidden":true,"updatedAt":"2026-03-02T10:00:00Z"});
    assert_eq!(
        next(json!({(four):done, (standalone):hidden}), json!({}))?,
        "Пятый"
    );
    assert_eq!(
        next(
            json!({(four):done}),
            json!({(five):{"series":"Другой цикл"}})
        )?,
        "Шестой"
    );
    assert_eq!(
        next(
            json!({(four):done}),
            json!({(six):{"series":" ЦИКЛ ","serno":4.5}})
        )?,
        "Шестой"
    );
    Ok(())
}

#[test]
fn series_changes_preserve_positions_and_sync_manual_shelves() -> Result<()> {
    let root = tempfile::tempdir()?;
    let sources = [source(
        root.path(),
        "sample",
        concat!(
            "Лев:|sf:|Первый|Цикл|1|1|100|11|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Второй|Цикл|2|2|100|12|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Удалён|Цикл|3|3|100|13|1|fb2|2024-01-01|ru|4|\n",
            "Лев:|det:|Скрыт жанром|Цикл|4|4|100|14|0|fb2|2024-01-01|ru|4|\n",
        ),
    )?];
    let cat = files(root.path()).open_or_create(&sources, |_| Ok(()))?;
    let uids = cat.batch_series_restricted("Цикл", &GenreFilter::none())?;
    let (a, b) = (&uids[0], &uids[1]);
    let overview = cat.personal_overview(
        &json!({"progress":{(a):{"percent":0.996},(b):{"percent":1,"hidden":true}},
                "lists":[{"books":[{"bookUid":a,"read":true},{"bookUid":b,"read":true}]}]}),
        8,
        None,
        false,
    )?;
    assert_eq!(overview[0]["items"][0]["discoveryReason"], "Прогресс 99%");
    assert_eq!(overview[2]["items"][0]["_uid"], b.as_str());
    assert_eq!(overview[2]["items"][0]["seriesRead"], 0);
    let finished =
        json!({"percent":1,"revision":7,"sectionId":"chapter","updatedAt":"2026-03-01T10:00:00Z"});
    let partial = json!({"percent":0.59,"revision":5,"textSnippet":"Точная позиция в книге"});
    let file = root.path().join("reading-lists.json");
    let data = json!({"users":[{"id":"reader","genreFilter":{"mode":"allow","genres":["sf"]},
        "readerProgress":{(a):finished,(b):partial}}],"lists":[]});
    std::fs::write(&file, data.to_string())?;
    let state = inpx_catalog::reader_state::ReaderState::new(root.path());
    let request = |action: &str, body: Value| {
        let stamp = inpx_catalog::opds_access::current_stamp(&file)?.unwrap();
        state.shelf_request("reader", &stamp, action, &body, &cat)
    };
    let position = |uid: &str| -> Result<Value> {
        let saved: Value = serde_json::from_slice(&std::fs::read(&file)?)?;
        Ok(saved["users"][0]["readerProgress"][uid].clone())
    };
    let one = request("create-reading-list", json!({"name":"Один"}))?["list"]["id"].clone();
    let two = request("create-reading-list", json!({"name":"Два"}))?["list"]["id"].clone();
    let list = request(
        "add-series-to-reading-list",
        json!({"listId":one,"series":"Цикл"}),
    )?;
    assert_eq!(list["addedBooks"], 2);
    assert_eq!(list["list"]["readCount"], 1);
    request(
        "update-reading-list-book",
        json!({"listId":two,"bookUid":a,"enabled":true}),
    )?;
    let counts = || -> Result<Vec<u64>> {
        let lists = request("get-reading-lists", json!({"bookUid":a}))?;
        Ok(lists["lists"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["readCount"].as_u64().unwrap())
            .collect())
    };
    assert_eq!(counts()?, [1, 1]);
    let mark = |read: bool| request("mark-series-read", json!({"series":"Цикл","read":read}));
    let through = request(
        "mark-series-until",
        json!({"options":{"name":"Цикл","bookUid":a}}),
    )?;
    assert_eq!(through["changedBooks"], 0);
    assert_eq!(position(a)?, finished);
    assert_eq!(mark(false)?["changedBooks"], 1);
    assert_eq!(position(b)?, partial);
    assert_eq!(counts()?, [0, 0]);
    request(
        "set-reading-list-book-read",
        json!({"listId":one,"bookUid":a,"read":true}),
    )?;
    assert_eq!(counts()?, [1, 1]);
    let all = mark(true)?;
    assert_eq!(all["bookUids"], json!([a, b]));
    assert_eq!(all["changedBooks"], 1);
    let saved = std::fs::read(&file)?;
    request(
        "set-reading-list-book-read",
        json!({"listId":one,"bookUid":a,"read":true}),
    )?;
    assert_eq!(
        std::fs::read(&file)?,
        saved,
        "A repeated shelf mark must keep the profile checkpoint"
    );
    assert_eq!(mark(true)?["changedBooks"], 0);
    assert_eq!(std::fs::read(&file)?, saved);
    Ok(())
}

#[test]
fn unavailable_shelf_books_only_expose_visible_progress() -> Result<()> {
    let root = tempfile::tempdir()?;
    let sources = [source(
        root.path(),
        "sample",
        "Лев:|sf:|Книга|Цикл|1|1|100|11|0|fb2|2024-01-01|ru|4|\n",
    )?];
    let cat = files(root.path()).open_or_create(&sources, |_| Ok(()))?;
    let file = root.path().join("reading-lists.json");
    let data = json!({"users":[{"id":"reader","readerProgress":{
        "hidden":{"percent":1,"hidden":true,"revision":3},
        "old":{"percent":0.65,"relinkedTo":"new","revision":4},
        "missing":{"percent":0.59,"revision":5}
    }}],"lists":[{"id":"list","userId":"reader","name":"Полка","books":["hidden","old","missing"]}]});
    std::fs::write(&file, data.to_string())?;
    let state = inpx_catalog::reader_state::ReaderState::new(root.path());
    let stamp = inpx_catalog::opds_access::current_stamp(&file)?.unwrap();
    let result = state.shelf_request(
        "reader",
        &stamp,
        "get-reading-list",
        &json!({"listId":"list"}),
        &cat,
    )?;
    let books = result["books"].as_array().unwrap();
    assert_eq!(books.len(), 3);
    for book in &books[..2] {
        assert_eq!(book["unavailable"], true);
        assert!(book.get("percent").is_none());
        assert!(book["_readerProgress"].is_null());
        assert_eq!(book["state"], "hidden");
    }
    assert_eq!(books[1]["revision"], 4.0);
    assert_eq!(books[2]["percent"], 0.59);
    assert_eq!(books[2]["_readerProgress"]["percent"], 0.59);
    Ok(())
}

#[test]
fn editions_follow_profile_and_exclude_other_volumes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let sources = [source(
        root.path(),
        "main",
        concat!(
            "Лев:|sf:|Мир и время|Том|1|1|100|11|0|fb2|2024-01-01|ru|4|лес\n",
            "Лев:|det:|Мир и время|Том|1|2|200|12|0|epub|2023-01-01|en|2|\n",
            "Лев:|sf:|Мир и время|Том|2|3|300|13|0|fb2|2024-01-01|ru|4|\n",
            "Лев:Анна:|sf:|Мир и время|Том|1|4|400|14|0|pdf|2024-01-01|ru|4|\n",
        ),
    )?];
    let cat = files(root.path()).open_or_create(&sources, |_| Ok(()))?;
    let all = cat.browser_books(json!({"del":0}).as_object().unwrap())?;
    let hidden = cat.browser_books(json!({"del":0,"hideCopies":true}).as_object().unwrap())?;
    assert_eq!(
        hidden["totalFound"], 3,
        "different volumes and co-authors stay visible"
    );
    let get = |id: &str| {
        all["found"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["libid"] == id)
            .unwrap()["_uid"]
            .as_str()
            .unwrap()
    };
    let sf = GenreFilter::from_input(&json!({"mode":"allow","genres":["sf"]}), false)?;
    let editions = cat.editions(get("11"), &GenreFilter::none())?;
    assert_eq!(editions["items"].as_array().unwrap().len(), 2, "{editions}");
    assert_eq!(
        cat.editions(get("11"), &sf)?["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(cat.editions(get("12"), &sf).is_err());
    Ok(())
}

#[test]
fn indexed_counts_pages_and_title_books_match_record_checks() -> Result<()> {
    let root = tempfile::tempdir()?;
    let sources = [
        source(
            root.path(),
            "main",
            concat!(
                "Лев:Анна:|sf:det:|Мир и время|Том|1|1|100|11|0|fb2|2024-01-01|ru|4|лес\n",
                "Лев:|sf:|Мир и время|Том|2|2|200|12|0|epub|2023-01-01|en|2|\n",
                "Леонид:|det:|Время и мир|Точка|0|3|300|13|1|fb2|2024-01-03|ru|3|\n",
                "Артём:||Время и мир||0|4|400|14|0|fb2|2024-01-04|ru-RU|5|\n",
                "Лена:|?:|Мир и время|Точка|3|5|100|15|0|fb2|2024-01-05|ru|0|\n",
            ),
        )?,
        source(
            root.path(),
            "other",
            "Лена:|sf:|Мир и время|Том|4|6|600|16|0|fb2|2024-01-06|ru|5|\n",
        )?,
    ];
    let mut catalogue = files(root.path()).open_or_create(&sources, |_| Ok(()))?;
    let before = catalogue.browser_facets()?;
    assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
    assert_eq!(catalogue.browser_facets()?, before);
    assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
    assert!(catalogue.release_if_idle(IdlePolicy::LowMemory));
    assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
    assert_eq!(catalogue.browser_facets()?, before);
    assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
    let profiles = [
        GenreFilter::none(),
        GenreFilter::from_input(&json!({"mode":"allow","genres":["sf"]}), false)?,
        GenreFilter::from_input(&json!({"mode":"exclude","genres":["det"]}), false)?,
        GenreFilter::from_input(&json!({"mode":"allow","genres":["?"]}), false)?,
    ];
    for field in ["author", "series", "title"] {
        for profile in &profiles {
            for mut query in [
                json!({"lang":"ru"}),
                json!({"lang":"=ru","ext":"=fb2"}),
                json!({"lang":"ru,en","ext":"fb2|epub","sourceId":"main"}),
                json!({"sourceId":"MAIN"}),
                json!({"genre":"sf,det","librate":"2..5"}),
                json!({"date":"2024-01-01,2024-01-06","ext":"fb2"}),
                json!({"lang":"ru","author":"Ле"}),
                json!({"lang":"ru","title":"*мир"}),
                json!({"series":"~^то","lang":"ru"}),
                json!({"genre":"sf","title":"=Мир и время"}),
                json!({"librate":"0","lang":"ru"}),
                json!({"lang":"ru","offset":1,"limit":1}),
            ] {
                query["del"] = "0".into();
                let indexed = names(&catalogue, field, &query, profile)?;
                // Size isn't a facet. This lower bound matches every fixture row
                // while forcing the record-by-record verification path.
                query["size"] = "0..".into();
                let checked = names(&catalogue, field, &query, profile)?;
                assert_eq!(indexed, checked, "{field}, {query}, {profile:?}");
            }
        }
    }
    let deleted = names(
        &catalogue,
        "author",
        &json!({"del":"1","lang":"ru"}),
        &profiles[0],
    )?;
    assert_eq!(deleted["totalFound"], 1);
    assert_eq!(deleted["found"][0]["bookDelCount"], 1);
    assert_eq!(deleted["found"][0]["bookCount"], 0);
    let list = names(
        &catalogue,
        "title",
        &json!({"title":"Ми","del":0,"lang":"ru"}),
        &profiles[1],
    )?;
    assert_eq!(list["found"][0]["bookCount"], 2);
    assert_eq!(list["found"][0]["books"].as_array().unwrap().len(), 2);
    for title in ["мир и время", "время мир и", "и мир время"] {
        let q = json!({"title":title,"del":"0","lang":"ru"});
        let page = catalogue.browser_books(q.as_object().unwrap())?;
        assert_eq!(page["totalFound"], 4);
    }
    Ok(())
}

#[test]
fn quiet_catalogue_closes_files_without_releasing_lease_and_wakes_concurrently() -> Result<()> {
    let root = tempfile::tempdir()?;
    let sources = [source(
        root.path(),
        "books",
        "Автор:|sf:|Сон|Цикл|1|10|200|101|0|fb2|2024-01-01|ru|2|лес\n",
    )?];
    let files = files(root.path());
    let mut catalogue = files.open_or_create(&sources, |_| Ok(()))?;
    let query = json!({"title":"=Сон","del":0});
    let expected = catalogue.browser_books(query.as_object().unwrap())?;
    assert_eq!(expected["totalFound"], 1);
    let signature = catalogue.refresh_isbn_signature(&sources)?;
    assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
    assert!(catalogue.release_if_idle(IdlePolicy::LowMemory));
    for _ in 2..5 {
        catalogue.check_maintenance_lease()?;
        assert_eq!(catalogue.refresh_isbn_signature(&sources)?, signature);
        assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
    }
    assert!(catalogue.store.read_cache_bytes() > 0);
    let rebuilding = catalogue.store.clone();
    assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
    drop(rebuilding);
    assert!(catalogue.release_if_idle(IdlePolicy::LowMemory));
    assert_eq!(catalogue.store.read_cache_bytes(), 0);
    assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
    assert!(files.open_or_create(&sources, |_| Ok(())).is_err());
    assert_eq!(catalogue.store.read_cache_bytes(), 0);
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                barrier.wait();
                assert_eq!(
                    catalogue.browser_books(query.as_object().unwrap()).unwrap(),
                    expected
                );
            });
        }
    });
    assert!(catalogue.store.read_cache_bytes() > 0);
    assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
    Ok(())
}

#[test]
fn balanced_closes_after_twenty_quiet_minutes_and_preserves_search_and_shelves() -> Result<()> {
    let root = tempfile::tempdir()?;
    let sources = [source(
        root.path(),
        "books",
        "Автор:|sf:|Сон|Цикл|1|10|200|101|0|fb2|2024-01-01|ru|2|лес\n",
    )?];
    let mut files = files(root.path());
    files.low_memory = false;
    let mut catalogue = files.open_or_create(&sources, |_| Ok(()))?;
    let query = json!({"title":"=Сон","del":0});
    let books = |c: &Catalogue| c.browser_books(query.as_object().unwrap());
    let shelves = |c: &Catalogue| -> Result<_> {
        let response = c.local_overview(10, 10, &HashMap::new())?;
        Ok(response["shelves"]
            .as_array()
            .unwrap()
            .iter()
            .map(|shelf| shelf["items"].clone())
            .collect::<Vec<_>>())
    };
    let expected = books(&catalogue)?;
    let overview = shelves(&catalogue)?;
    assert_eq!(expected["totalFound"], 1);
    for _ in 0..2 {
        // The minute containing the last read isn't a full quiet interval.
        assert!(!catalogue.release_if_idle(IdlePolicy::Balanced));
        for _ in 1..20 {
            catalogue.check_maintenance_lease()?;
            assert!(!catalogue.release_if_idle(IdlePolicy::Balanced));
        }
        assert!(catalogue.store.read_cache_bytes() > 0);
        assert_eq!(books(&catalogue)?, expected);
    }
    // A read resets the idle clock. A shared snapshot prevents even the
    // lightweight trim, and the next quiet tick retries without a rebuild.
    assert!(!catalogue.release_if_idle(IdlePolicy::KeepWarm));
    let snapshot = catalogue.store.clone();
    assert!(!catalogue.release_if_idle(IdlePolicy::KeepWarm));
    assert!(snapshot.read_cache_bytes() > 0);
    drop(snapshot);
    for _ in 0..25 {
        assert!(!catalogue.release_if_idle(IdlePolicy::KeepWarm));
        assert_eq!(catalogue.store.read_cache_bytes(), 0);
    }
    assert_eq!(books(&catalogue)?, expected);
    assert_eq!(shelves(&catalogue)?, overview);
    assert!(catalogue.store.read_cache_bytes() > 0);
    assert!(!catalogue.release_if_idle(IdlePolicy::Balanced));
    for _ in 1..20 {
        assert!(!catalogue.release_if_idle(IdlePolicy::Balanced));
    }
    let rebuilding = catalogue.store.clone();
    assert!(!catalogue.release_if_idle(IdlePolicy::Balanced));
    drop(rebuilding);
    assert!(catalogue.release_if_idle(IdlePolicy::Balanced));
    assert_eq!(catalogue.store.read_cache_bytes(), 0);
    assert!(!catalogue.release_if_idle(IdlePolicy::Balanced));
    assert!(files.open_or_create(&sources, |_| Ok(())).is_err());
    // A diagnostic run must not wake the user's database, reset its idle
    // counter or acquire a second lease. Each run starts with new handles.
    for _ in 0..2 {
        catalogue.with_benchmark_view(16 * 1024 * 1024, false, |view| {
            assert!(!std::sync::Arc::ptr_eq(&view.store, &catalogue.store));
            assert_eq!(books(view)?, expected);
            assert_eq!(shelves(view)?, overview);
            assert!(view.store.read_cache_bytes() > 0);
            assert_eq!(catalogue.store.read_cache_bytes(), 0);
            Ok(())
        })?;
        assert_eq!(catalogue.store.read_cache_bytes(), 0);
    }
    assert_eq!(books(&catalogue)?, expected);
    assert_eq!(shelves(&catalogue)?, overview);
    assert!(catalogue.store.read_cache_bytes() > 0);
    Ok(())
}

#[test]
fn low_memory_repack_preserves_uid_and_matches_standard_orders() -> Result<()> {
    let root = tempfile::tempdir()?;
    let original = concat!(
        "Автор:|sf:|Переезд|Цикл|1|10|200|101|0|fb2|2024-01-01|ru|2|лес\n",
        "Автор:|sf:|Копия|Цикл|2|11|300|102|0|fb2|2024-01-02|ru-RU|3|\n",
        "Автор:|sf:|Копия|Цикл|2|12|300|103|0|fb2|2024-01-03|en|4|\n",
        "Автор:|sf:|Копия|Цикл|2|13|300|104|1|fb2|2024-01-04|ru|5|\n",
    );
    let mut runs = Vec::new();
    for low_memory in [false, true] {
        let mut files = files(root.path());
        files.low_memory = low_memory;
        files.data = root
            .path()
            .join(if low_memory { "low" } else { "standard" });
        let mut sources = [
            source(root.path(), "one", original)?,
            source(
                root.path(),
                "two",
                "Автор:|sf:|Копия|Цикл|2|14|500|105|0|fb2|2024-01-05|ru|4|\n",
            )?,
        ];
        let previous = files.open_or_create(&sources, |_| Ok(()))?;
        let moved = json!({"title":"=Переезд","del":0});
        let before = previous.browser_books(moved.as_object().unwrap())?;
        assert_eq!(before["totalFound"], 1);
        sources[0] = source(
            root.path(),
            "one",
            &original.replace("|10|200|", "|20|200|"),
        )?;
        let stage = files.prepare(&sources, &previous.generation, &previous.store, |_| Ok(()))?;
        let mut active = Some(previous);
        files.publish(stage, &mut active)?;
        let mut catalogue = active.unwrap();
        let after = catalogue.browser_books(moved.as_object().unwrap())?;
        assert_eq!(after["found"][0]["_uid"], before["found"][0]["_uid"]);
        assert_eq!(after["found"][0]["file"], "20");
        let mut results = Vec::new();
        for query in [
            json!({"del":0}),
            json!({"del":0,"lang":"ru"}),
            json!({"del":0,"lang":"=ru"}),
            json!({"del":0,"lang":"ru","sourceId":"one"}),
            json!({"del":0,"sourceId":"two"}),
            json!({"del":0,"hideCopies":true}),
            json!({"del":0,"keywords":"лес"}),
        ] {
            let page = catalogue.browser_books(query.as_object().unwrap())?;
            if low_memory {
                assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
                assert!(catalogue.release_if_idle(IdlePolicy::LowMemory));
                for _ in 2..5 {
                    assert!(!catalogue.release_if_idle(IdlePolicy::LowMemory));
                }
                assert!(catalogue.release_if_idle(IdlePolicy::LowMemory));
                assert_eq!(catalogue.store.read_cache_bytes(), 0);
                assert_eq!(catalogue.browser_books(query.as_object().unwrap())?, page);
            }
            results.push(
                page["found"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|b| b["_uid"].clone())
                    .collect::<Vec<_>>(),
            );
        }
        runs.push(results);
    }
    assert_eq!(runs[0], runs[1]);
    Ok(())
}

#[test]
fn wide_text_pages_match_full_checks_for_copies_profiles_and_deleted_rows() -> Result<()> {
    use std::fmt::Write as _;
    let root = tempfile::tempdir()?;
    let mut lines = String::new();
    for i in 0..4250 {
        let genre = if i % 53 == 0 { "det" } else { "sf" };
        let del = i32::from(i % 149 == 0);
        let title = if i % 2 == 0 {
            "Учениям"
        } else {
            "Учения"
        };
        writeln!(
            lines,
            "Лев:Анна:|{genre}:|Книга {title} {}|Цикл|{}|{i}|100|{i}|{del}|fb2|2024-01-01|ru|4|",
            i / 4,
            i % 13
        )?;
    }
    let input = source(root.path(), "books", &lines)?;
    let catalog = files(root.path()).open_or_create(&[input], |_| Ok(()))?;
    let sf = GenreFilter::from_input(&json!({"mode":"allow","genres":["sf"]}), false)?;
    let unrestricted = GenreFilter::none();
    for (mut query, profile) in [
        (
            json!({"del":"0","title":"*нига","offset":4077}),
            &unrestricted,
        ),
        (json!({"title":"*Книга","offset":4200}), &unrestricted),
        (json!({"title":"Книга","hideCopies":true,"del":0}), &sf),
        (
            json!({"title":"Книга","hideCopies":true,"del":0,"includeSourceCounts":true}),
            &sf,
        ),
        (
            json!({"title":"Книга","series":"=Цикл","del":0,"sourceId":"books","lang":"ru"}),
            &sf,
        ),
        (json!({"title":"Учениям","del":0}), &unrestricted),
        (json!({"author":"=Анна","del":0}), &unrestricted),
    ] {
        let indexed = catalog.browser_books_restricted(query.as_object().unwrap(), profile)?;
        // A non-indexed, always true size check forces complete record verification.
        query["size"] = "0..".into();
        let checked = catalog.browser_books_restricted(query.as_object().unwrap(), profile)?;
        assert_eq!(indexed["totalFound"], checked["totalFound"], "{query}");
        assert_eq!(indexed["sourceCounts"], checked["sourceCounts"], "{query}");
        let uids = |page: &Value| {
            page["found"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["_uid"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(uids(&indexed), uids(&checked), "{query}");
    }
    Ok(())
}

#[test]
fn mid_size_search_verifies_ambiguous_stems_and_preserves_page_order() -> Result<()> {
    use std::fmt::Write as _;
    let root = tempfile::tempdir()?;
    let mut lines = String::new();
    for i in 0..1800 {
        // The last two titles both have the indexed stem "учен". Only one
        // starts with "учениям". Neither may change the other matches.
        let word = match i {
            1798 => "Учениями",
            1799 => "Учены",
            _ => "Учениям",
        };
        writeln!(
            lines,
            "Анна:|sf:|Книга {word} {i}|Цикл|1|{i}|100|{i}|0|fb2|2024-01-01|ru|4|"
        )?;
    }
    let input = source(root.path(), "books", &lines)?;
    let catalog = files(root.path()).open_or_create(&[input], |_| Ok(()))?;
    for offset in [0, 900, 1780] {
        let mut query = json!({"title":"Книга Учениям","del":0,"offset":offset,"limit":30});
        let indexed = catalog.browser_books(query.as_object().unwrap())?;
        query["size"] = "0..".into();
        let verified = catalog.browser_books(query.as_object().unwrap())?;
        assert_eq!(indexed["totalFound"], 1799);
        assert_eq!(indexed["totalFound"], verified["totalFound"]);
        assert_eq!(indexed["found"], verified["found"]);
    }
    Ok(())
}

#[test]
fn opds_pages_filter_before_sorting_and_isolate_profile_and_author() -> Result<()> {
    let root = tempfile::tempdir()?;
    let input = source(
        root.path(),
        "books",
        concat!(
            "Лев:|sf:|Том без номера|Мир|0|1|100|11|0|fb2|2025-01-01|ru|4|\n",
            "Анна:|det:|Том второй|Мир|2|2|100|12|0|fb2|2024-01-01|ru|4|\n",
            "Лев:Анна:|sf:|Том первый|Мир|1|3|100|13|0|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Том первый|Мир|1|4|100|14|0|epub|2024-01-01|ru|4|\n",
            "Лев:|sf:|Удалён|Мир|1|5|100|15|1|fb2|2024-01-01|ru|4|\n",
            "Лев:|sf:|Отдельная||0|6|100|16|0|fb2|2024-01-01|ru|4|\n",
        ),
    )?;
    let catalog = files(root.path()).open_or_create(&[input], |_| Ok(()))?;
    let sf = GenreFilter::from_input(&json!({"mode":"exclude","genres":["det"]}), false)?;
    let all = GenreFilter::none();
    let page = |author, genre, restriction, range| {
        catalog.opds_entity_page(
            EntityRequest {
                field: Field::Series,
                name: "МИР",
                author,
                genre,
                restriction,
            },
            EntityView::Books,
            range,
        )
    };
    let first = page(None, "", &all, 0..2)?;
    assert_eq!(first.total, 4);
    assert_eq!(first.books[0]["ext"], "epub");
    assert_eq!(first.books[1]["ext"], "fb2");
    let second = page(None, "", &all, 2..4)?;
    assert_eq!(second.books[0]["title"], "Том второй");
    assert_eq!(second.books[1]["title"], "Том без номера");
    assert!(
        page(None, "", &all, usize::MAX..usize::MAX)?
            .books
            .is_empty()
    );
    let visible = page(None, "", &sf, 0..20)?;
    assert_eq!(visible.total, 3);
    assert!(!visible.filtered_series);
    assert!(page(None, "sf", &all, 0..20)?.filtered_series);
    let author = page(Some("анна"), "", &sf, 0..20)?;
    assert_eq!(author.total, 1);
    assert!(author.filtered_series);
    assert_eq!(page(None, "", &all, 0..20)?.total, 4);
    let author_page = |view, range| {
        catalog.opds_entity_page(
            EntityRequest {
                field: Field::Author,
                name: "Лев",
                author: None,
                genre: "",
                restriction: &all,
            },
            view,
            range,
        )
    };
    let menu = author_page(EntityView::Menu, 0..20)?;
    assert_eq!(
        (menu.total, menu.series_count, menu.standalone_count),
        (4, 1, 1)
    );
    assert!(menu.books.is_empty() && menu.series.is_empty());
    let grouped = author_page(EntityView::Series, 0..1)?;
    assert_eq!(grouped.series, ["Мир"]);
    assert_eq!(grouped.total, 1);
    assert!(grouped.books.is_empty());
    assert!(author_page(EntityView::Series, 1..2)?.series.is_empty());
    let single = author_page(EntityView::Standalone, 0..1)?;
    assert_eq!(single.books[0]["title"], "Отдельная");
    assert_eq!(single.total, 1);
    let first = author_page(EntityView::Books, 0..2)?;
    let second = author_page(EntityView::Books, 2..4)?;
    assert!(first.series.is_empty() && second.series.is_empty());
    assert_eq!(first.books[0]["title"], "Отдельная");
    assert_eq!(first.books.len() + second.books.len(), 4);
    assert_ne!(first.books[1]["_uid"], second.books[0]["_uid"]);
    assert_eq!(
        author_page(EntityView::Recent, 0..1)?.books[0]["title"],
        "Том без номера"
    );
    assert_eq!(
        author_page(EntityView::Books, 0..1)?.books,
        first.books[..1]
    );
    Ok(())
}

#[test]
fn legacy_permutation_does_not_change_prefix_page_order() -> Result<()> {
    let root = tempfile::tempdir()?;
    let input = source(
        root.path(),
        "books",
        concat!(
            "Анна:|sf:|А||0|1|100|11|0|fb2|2024-01-01|ru|4|\n",
            "Ася:|sf:|Б||0|2|100|12|0|fb2|2024-01-01|ru|4|\n",
        ),
    )?;
    let files = files(root.path());
    drop(files.open_or_create(&[input], |_| Ok(()))?);
    {
        let db = redb::Database::builder().open(files.data.join("db/lookup.redb"))?;
        let tx = db.begin_write()?;
        {
            let mut bin_table = tx.open_table(redb::TableDefinition::<u8, &[u8]>::new(
                "lookup_label_order_v2",
            ))?;
            bin_table.remove(0)?;
            let mut legacy = tx.open_table(redb::TableDefinition::<u8, &[u8]>::new(
                "lookup_label_order_v1",
            ))?;
            let order = json!({"labels":[[2,"ася"],[1,"анна"]],"runs":[[1,0]]});
            legacy.insert(0, serde_json::to_vec(&order)?.as_slice())?;
        }
        tx.commit()?;
    }
    let catalogue = files.open_or_create(&[], |_| Ok(()))?;
    for (offset, name) in ["Ася", "Анна"].into_iter().enumerate() {
        let value = names(
            &catalogue,
            "author",
            &json!({"author":"А","limit":1,"offset":offset}),
            &GenreFilter::none(),
        )?;
        assert_eq!(value["totalFound"], 2);
        assert_eq!(value["found"][0]["author"], name);
    }
    Ok(())
}

#[test]
fn overview_keeps_ties_copy_priority_diversity_and_profile_boundaries() -> Result<()> {
    let root = tempfile::tempdir()?;
    let day = time::OffsetDateTime::now_utc().date();
    let mut lines = String::new();
    for i in (0..160).rev() {
        lines.push_str(&format!(
            "А:|sf:|Книга {i:03}|Серия|0|{i}|100|{i}|0|fb2|{day}|ru|4|\n"
        ));
    }
    for (i, author, genre, ext, libid) in [
        (161, "Б", "sf", "epub", 200),
        (162, "Б", "sf", "fb2", 200),
        (163, "В", "det", "fb2", 201),
        (164, "Г", "sf", "fb2", 202),
    ] {
        lines.push_str(&format!(
            "{author}:|{genre}:|Книга {i}||0|{i}|100|{libid}|0|{ext}|{day}|ru|4|\n"
        ));
    }
    let input = source(root.path(), "books", &lines)?;
    let catalogue = files(root.path()).open_or_create(&[input], |_| Ok(()))?;
    let scores = HashMap::new();
    let titles = |shelf: &Value| {
        shelf["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["title"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let empty = catalogue.local_overview(0, 0, &scores)?;
    assert_eq!(empty["shelves"], json!([]));
    let popular = catalogue.local_overview(0, 2, &scores)?;
    assert_eq!(popular["shelves"].as_array().unwrap().len(), 1);
    assert_eq!(popular["shelves"][0]["id"], "popular");
    assert_eq!(titles(&popular["shelves"][0]).len(), 2);
    let first = catalogue.local_overview(4, 4, &scores)?;
    assert!(
        catalogue.store.read_cache_bytes() > 0,
        "redb cache metrics must be enabled"
    );
    assert_eq!(
        titles(&first["shelves"][0]),
        ["Книга 000", "Книга 001", "Книга 162", "Книга 163"]
    );
    assert_eq!(
        titles(&first["shelves"][1]),
        ["Книга 002", "Книга 003", "Книга 161", "Книга 164"]
    );
    let wider = catalogue.local_overview(8, 8, &scores)?;
    let top = wider["shelves"].as_array().unwrap().last().unwrap();
    assert_eq!(
        titles(top),
        [
            "Книга 000",
            "Книга 001",
            "Книга 162",
            "Книга 163",
            "Книга 164"
        ]
    );
    let uid = top["items"][4]["_uid"].as_str().unwrap().to_owned();
    let active = catalogue.local_overview(3, 3, &HashMap::from([(uid, 100)]))?;
    assert_eq!(
        titles(active["shelves"].as_array().unwrap().last().unwrap())[0],
        "Книга 164"
    );
    let filter = GenreFilter::from_input(&json!({"mode":"allow","genres":["det"]}), false)?;
    let restricted = catalogue.local_overview_restricted(4, 4, &scores, &filter)?;
    for shelf in restricted["shelves"].as_array().unwrap() {
        assert_eq!(titles(shelf), ["Книга 163"]);
    }
    Ok(())
}

#[test]
fn source_counts_keep_case_distinct_sources_sharing_a_physical_book() -> Result<()> {
    let root = tempfile::tempdir()?;
    let first = source(
        root.path(),
        "First",
        concat!(
            "Author:|sf:|Atlas|||10|500|101|0|fb2|2024-01-01|ru|2|\n",
            "Author:|sf:|Companion|||10|500|102|0|fb2|2024-01-01|ru|1|\n",
        ),
    )?;
    // Keep distinct directories even on case-insensitive filesystems.
    let mut second = source(
        root.path(),
        "second",
        "Author:|sf:|Atlas|||10|500|103|0|fb2|2024-01-01|ru|5|\n",
    )?;
    second.id = "first".into();
    let sources = [first, second];
    for low_memory in [false, true] {
        let index = tempfile::tempdir()?;
        let mut files = files(index.path());
        files.low_memory = low_memory;
        let catalogue = files.open_or_create(&sources, |_| Ok(()))?;
        let search = |q: &Value| catalogue.browser_books(q.as_object().unwrap());
        let mut query = json!({"del":0,"includeSourceCounts":true});
        let physical = search(&query)?;
        assert_eq!(physical["found"][0]["sourceId"], "first");
        assert_eq!(
            physical["sourceCounts"],
            json!({"total":1,"bySource":{"First":1,"first":1}})
        );
        // Grouping by edition needs the other title omitted from the physical order.
        query["hideCopies"] = true.into();
        assert_eq!(
            search(&query)?["sourceCounts"],
            json!({"total":2,"bySource":{"First":2,"first":1}})
        );
    }
    Ok(())
}

#[test]
fn book_source_counts_ignore_only_source_and_pagination() -> Result<()> {
    let root = tempfile::tempdir()?;
    let sources = [
        source(
            root.path(),
            "First",
            concat!(
                "Автор:|sf:|Quantum Atlas|||10|500|101|0|fb2|2024-01-01|ru|5|\n",
                "Автор:|sf:|Quantum Atlas|||11|300|102|0|epub|2024-01-02|ru|4|\n",
                "Автор:|det:|Quantum Mystery|||12|300|103|0|fb2|2024-01-03|ru|4|\n",
                "Автор:|sf:|Other|||13|300|104|0|fb2|2024-01-04|en|4|\n",
                "Автор:|sf:|Quantum Deleted|||14|300|105|1|fb2|2024-01-05|ru|4|\n",
            ),
        )?,
        source(
            root.path(),
            "second",
            concat!(
                "Автор:|sf:|Quantum Atlas|||15|200|106|0|fb2|2024-01-01|ru|2|\n",
                "Автор:|sf:|Quantum Handbook|||16|300|107|0|fb2|2024-01-02|en|4|\n",
            ),
        )?,
    ];
    let catalogue = files(root.path()).open_or_create(&sources, |_| Ok(()))?;
    let unrestricted = GenreFilter::none();
    let sf = GenreFilter::from_input(&json!({"mode":"allow","genres":["sf"]}), false)?;
    let search = |q: &Value, profile: &GenreFilter| {
        catalogue.browser_books_restricted(q.as_object().unwrap(), profile)
    };
    for (query, profile, total, first, second) in [
        (json!({"del":0}), &unrestricted, 6, 4, 2),
        (json!({"del":0,"lang":"ru"}), &unrestricted, 4, 3, 1),
        (json!({"del":0,"lang":"en"}), &unrestricted, 2, 1, 1),
        (json!({"del":0,"title":"quantum"}), &unrestricted, 5, 3, 2),
        (json!({"del":0,"title":"quantum"}), &sf, 4, 2, 2),
        (json!({"del":0,"hideCopies":true}), &unrestricted, 4, 3, 2),
        (
            json!({"del":0,"title":"quantum","hideCopies":true}),
            &sf,
            2,
            1,
            2,
        ),
    ] {
        for (source, expected) in [
            ("", total),
            ("First", first),
            ("second", second),
            ("missing", 0),
        ] {
            let mut q = query.clone();
            q["limit"] = 1.into();
            q["offset"] = 1.into();
            if !source.is_empty() {
                q["sourceId"] = source.into();
            }
            let original = search(&q, profile)?;
            assert!(original.get("sourceCounts").is_none());
            assert_eq!(original["totalFound"], expected, "{q}");
            q["includeSourceCounts"] = true.into();
            let result = search(&q, profile)?;
            assert_eq!(result["found"], original["found"], "{q}");
            assert_eq!(result["totalFound"], expected, "{q}");
            assert_eq!(
                result["sourceCounts"],
                json!({"total":total,"bySource":{"First":first,"second":second}}),
                "{q}"
            );
        }
    }
    // The global winner is in First. Its copy must remain available in second.
    let page = search(
        &json!({"del":0,"title":"Atlas","sourceId":"second",
        "hideCopies":true,"includeSourceCounts":true}),
        &sf,
    )?;
    assert_eq!(page["found"][0]["sourceId"], "second");
    assert_eq!(
        page["sourceCounts"],
        json!({"total":1,"bySource":{"First":1,"second":1}})
    );
    let empty = search(
        &json!({"del":0,"title":"Mystery","includeSourceCounts":true}),
        &sf,
    )?;
    assert_eq!(empty["sourceCounts"], json!({"total":0,"bySource":{}}));
    Ok(())
}
