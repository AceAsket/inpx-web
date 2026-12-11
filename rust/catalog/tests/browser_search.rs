use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use inpx_catalog::Result;
use inpx_catalog::genre_filter::GenreFilter;
use inpx_catalog::library_sources::{Kind, Source};
use inpx_catalog::standalone_catalogue::{Catalogue, CatalogueFiles};
use redb::ReadableTable;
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
    let catalogue = files(root.path()).open_or_create(&sources, |_| Ok(()))?;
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
            let mut table = tx.open_table(redb::TableDefinition::<u8, &[u8]>::new(
                "lookup_label_order_v1",
            ))?;
            let mut order: Value = serde_json::from_slice(table.get(0)?.unwrap().value())?;
            order["labels"].as_array_mut().unwrap().reverse();
            order["runs"] = json!([[1, 0]]);
            table.insert(0, serde_json::to_vec(&order)?.as_slice())?;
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
    let first = catalogue.local_overview(4, 4, &scores)?;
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
