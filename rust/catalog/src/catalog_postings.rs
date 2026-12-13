use std::collections::HashMap;
use std::fs::File;
use std::hash::Hash;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::rc::Rc;

#[path = "catalog_posting_partitions.rs"]
mod partitions;
use partitions::Partitions;
use smallvec::SmallVec;

use inpx_reader::Record;
use serde::Serialize;

use crate::Result;
use crate::catalog_files::{FileCounter, FileTotals};
use crate::catalog_text::{SearchProjection, field, lower, number, words};
use crate::lookup_staging::{StagedPosting, write_table};

const EMPTY: &str = "?";

#[derive(serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Counts {
    name: String,
    book_count: u32,
    book_del_count: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Posting<K> {
    id: usize,
    value: K,
    book_ids: SmallVec<[u32; 1]>,
    #[serde(flatten)]
    counts: Option<Counts>,
}

struct Table<K> {
    positions: HashMap<K, usize>,
    rows: Vec<Posting<K>>,
}

impl<K> Default for Table<K> {
    fn default() -> Self {
        Self {
            positions: HashMap::new(),
            rows: Vec::new(),
        }
    }
}

impl<K: Eq + Hash + Clone> Table<K> {
    fn position(&mut self, value: K, name: Option<&str>) -> usize {
        *self.positions.entry(value.clone()).or_insert_with(|| {
            let id = self.rows.len();
            let counts = name.map(|name| Counts {
                name: name.into(),
                book_count: 0,
                book_del_count: 0,
            });
            self.rows.push(Posting {
                id,
                value,
                book_ids: SmallVec::new(),
                counts,
            });
            id
        })
    }

    fn append(&mut self, position: usize, id: u32) {
        let ids = &mut self.rows[position].book_ids;
        if ids.last() != Some(&id) {
            ids.push(id);
        }
    }

    fn add(&mut self, value: K, id: u32) {
        let position = self.position(value, None);
        self.append(position, id);
    }
}

impl Table<Rc<str>> {
    fn text(&mut self, value: &str, name: Option<&str>) -> usize {
        let key = lower(if value.is_empty() { EMPTY } else { value });
        if let Some(&position) = self.positions.get(key.as_ref()) {
            return position;
        }
        self.position(key.as_ref().into(), name)
    }

    fn add_named(&mut self, name: &str, id: u32, deleted: bool, omit_empty: bool) {
        let name = if name.is_empty() { EMPTY } else { name };
        let position = self.text(name, Some(name));
        let counts = self.rows[position]
            .counts
            .as_mut()
            .expect("named posting count");
        if deleted {
            counts.book_del_count += 1;
        } else {
            counts.book_count += 1;
        }
        if !omit_empty || name != EMPTY {
            self.append(position, id);
        }
    }

    fn add_text(&mut self, value: &str, id: u32) {
        let position = self.text(value, None);
        self.append(position, id);
    }
}

#[derive(Default)]
pub(crate) struct Postings {
    author: Table<Rc<str>>,
    series: Table<Rc<str>>,
    title: Table<Rc<str>>,
    word: Table<Rc<str>>,
    genre: Table<Rc<str>>,
    lang: Table<Rc<str>>,
    del: Table<i64>,
    date: Table<Rc<str>>,
    librate: Table<i64>,
    ext: Table<Rc<str>>,
    source: Table<Rc<str>>,
    word_cache: [HashMap<String, Vec<usize>>; 2],
    key: String,
    files: FileCounter,
    author_count: usize,
    book_count: usize,
    deleted_count: usize,
    no_author_count: usize,
    low_memory: bool,
    partitions: Option<Partitions>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CountsSummary {
    #[serde(flatten)]
    files: FileTotals,
    author_count: usize,
    book_count: usize,
    book_del_count: usize,
    no_author_book_count: usize,
    genre_count: usize,
    lang_count: usize,
    pub(crate) name_counts: [usize; 4],
}

impl Postings {
    pub fn new(directory: &Path, low_memory: bool, native: bool) -> Result<Self> {
        Ok(Self {
            files: FileCounter::new(directory, low_memory)?,
            low_memory,
            partitions: (low_memory && native)
                .then(|| Partitions::new(directory))
                .transpose()?,
            ..Default::default()
        })
    }

    fn add_words(&mut self, field: &str, value: &str, id: u32, cache: Option<usize>) {
        if let Some(saved) = cache.and_then(|index| self.word_cache[index].get(value)) {
            for &position in saved {
                self.word.append(position, id);
            }
            return;
        }
        let mut positions = Vec::new();
        let mut key = String::new();
        words(value, |_, root| {
            key.clear();
            key.push_str(field);
            key.push(':');
            key.push_str(root);
            let position = self.word.text(&key, None);
            self.word.append(position, id);
            if cache.is_some() {
                positions.push(position);
            }
        });
        if let Some(index) = cache
            && value.encode_utf16().take(513).count() <= 512
        {
            let cache = &mut self.word_cache[index];
            let limit = if self.low_memory { 4096 } else { 32768 };
            if cache.len() >= limit {
                cache.clear();
            }
            cache.insert(value.into(), positions);
        }
    }

    pub fn add(
        &mut self,
        row: &Record,
        id: u32,
        projection: Option<&SearchProjection>,
    ) -> Result<()> {
        let author = field(row, "author");
        let title = field(row, "title");
        let series = field(row, "series");
        let ext = field(row, "ext");
        let del = number(row, "del");
        let deleted = del != 0;
        if deleted {
            self.deleted_count += 1;
        } else {
            self.book_count += 1;
            if author.is_empty() {
                self.no_author_count += 1;
            }
        }
        self.files
            .add(field(row, "folder"), field(row, "file"), ext, deleted)?;

        if let Some(partitions) = &mut self.partitions {
            partitions.add(id, deleted, author, series, title, projection)?;
        } else {
            if let Some(projection) = projection {
                let mut key = std::mem::take(&mut self.key);
                for root in projection.title_roots() {
                    key.clear();
                    key.push_str("title:");
                    key.push_str(root);
                    self.word.add_text(&key, id);
                }
                for root in projection.author_roots() {
                    key.clear();
                    key.push_str("author:");
                    key.push_str(root);
                    self.word.add_text(&key, id);
                }
                for root in projection.series_roots() {
                    key.clear();
                    key.push_str("series:");
                    key.push_str(root);
                    self.word.add_text(&key, id);
                }
                self.key = key;
            } else {
                self.add_words("title", title, id, None);
                self.add_words("author", author, id, Some(0));
                self.add_words("series", series, id, Some(1));
            }
            let author = if author.is_empty() { EMPTY } else { author };
            for name in author.split(',') {
                let before = self.author.rows.len();
                self.author.add_named(name, id, deleted, false);
                if name.is_empty() || self.author.rows.len() > before {
                    self.author_count += 1;
                }
            }
            if author.contains(',') {
                self.author.add_named(author, id, deleted, false);
            }
            self.series.add_named(series, id, deleted, true);
            self.title.add_named(title, id, deleted, false);
        }
        for genre in field(row, "genre").split(',') {
            self.genre.add_text(genre, id);
        }
        self.lang.add_text(field(row, "lang"), id);
        self.del.add(del, id);
        self.date.add_text(field(row, "date"), id);
        self.librate.add(number(row, "librate"), id);
        self.ext.add_text(ext, id);
        self.source.add_text(field(row, "sourceId"), id);
        Ok(())
    }

    pub fn save(
        self,
        directory: &Path,
        facets: &Path,
        packed_lookup: bool,
        binary_labels: bool,
    ) -> Result<CountsSummary> {
        let mut author_count = self.author_count;
        let files = self.files.finish()?;
        let genre_count = self.genre.rows.len();
        let lang_count = self.lang.rows.len();
        let mut name_counts = [
            self.author.rows.len(),
            self.series.rows.len(),
            self.title.rows.len(),
            self.word.rows.len(),
        ];
        fn write<K: Serialize>(directory: &Path, name: &str, rows: &[Posting<K>]) -> Result<()> {
            let mut output =
                BufWriter::with_capacity(128 * 1024, File::create_new(directory.join(name))?);
            serde_json::to_writer(&mut output, rows)?;
            output.flush()?;
            Ok(())
        }
        if let Some(partitions) = self.partitions {
            (name_counts, author_count) = partitions.finish(directory, binary_labels)?;
        } else {
            for (name, table) in [
                ("author", self.author),
                ("series", self.series),
                ("title", self.title),
                ("word", self.word),
            ] {
                if packed_lookup {
                    write_table(
                        directory,
                        name,
                        binary_labels,
                        table.rows.iter().map(|row| {
                            let counts = row.counts.as_ref();
                            StagedPosting {
                                id: row.id,
                                label: &row.value,
                                name: counts.map_or("", |row| row.name.as_str()),
                                active: counts.map_or(0, |row| row.book_count),
                                deleted: counts.map_or(0, |row| row.book_del_count),
                                books: &row.book_ids,
                            }
                        }),
                    )?;
                } else {
                    write(directory, name, &table.rows)?;
                }
            }
        }
        trait FacetKey {
            fn write_facet_key(&self, out: &mut impl Write) -> Result<()>;
        }
        impl FacetKey for Rc<str> {
            fn write_facet_key(&self, out: &mut impl Write) -> Result<()> {
                out.write_all(&[0u8])?;
                out.write_all(&u32::try_from(self.len())?.to_le_bytes())?;
                out.write_all(self.as_bytes())?;
                Ok(())
            }
        }
        impl FacetKey for i64 {
            fn write_facet_key(&self, out: &mut impl Write) -> Result<()> {
                out.write_all(&[1u8])?;
                out.write_all(&self.to_le_bytes())?;
                Ok(())
            }
        }
        fn write_facet<K: Serialize + FacetKey>(
            directory: &Path,
            name: &str,
            rows: &[Posting<K>],
            binary: bool,
        ) -> Result<()> {
            let mut output =
                BufWriter::with_capacity(128 * 1024, File::create_new(directory.join(name))?);
            if binary {
                output.write_all(crate::facets::FACET_MAGIC)?;
                output.write_all(&u32::try_from(rows.len())?.to_le_bytes())?;
                let mut chunk = [0u8; 4 * 4096];
                for row in rows {
                    output.write_all(&u32::try_from(row.id)?.to_le_bytes())?;
                    row.value.write_facet_key(&mut output)?;
                    output.write_all(&u32::try_from(row.book_ids.len())?.to_le_bytes())?;
                    for part in row.book_ids.chunks(4096) {
                        let mut offset = 0;
                        for &id in part {
                            chunk[offset..offset + 4].copy_from_slice(&id.to_le_bytes());
                            offset += 4;
                        }
                        output.write_all(&chunk[..offset])?;
                    }
                }
            } else {
                serde_json::to_writer(&mut output, rows)?;
            }
            output.flush()?;
            Ok(())
        }
        for (name, table) in [
            ("genre", self.genre),
            ("lang", self.lang),
            ("date", self.date),
            ("ext", self.ext),
            ("source", self.source),
        ] {
            write_facet(facets, name, &table.rows, packed_lookup)?;
        }
        write_facet(facets, "del", &self.del.rows, packed_lookup)?;
        write_facet(facets, "librate", &self.librate.rows, packed_lookup)?;
        Ok(CountsSummary {
            files,
            author_count,
            book_count: self.book_count,
            book_del_count: self.deleted_count,
            no_author_book_count: self.no_author_count,
            genre_count,
            lang_count,
            name_counts,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn snapshot(
        low_memory: bool,
        binary_labels: bool,
        count: u32,
    ) -> (serde_json::Value, BTreeMap<String, Vec<u8>>) {
        let dir = tempfile::tempdir().unwrap();
        let mut postings = Postings::new(dir.path(), low_memory, true).unwrap();
        for i in 0..count {
            let id = (i * 13) % 1009 + 1;
            let mut row: Record = serde_json::from_value(json!({
                "file":(i/2).to_string(),"folder":"a","ext":"fb2","lang":"ru",
                "title":format!("Книга № {} — ёж Ёж",i % 115),
                "author":(["Имя,Соавтор","имя","", "Соавтор,Соавтор", "A,,B"][i as usize % 5]),
                "series":(["", "?", "Том", "том"][i as usize % 4]),
                "del":i % 3, "genre":"prose,prose", "librate":i % 5
            }))
            .unwrap();
            if i % 11 == 0 {
                row.insert("title".into(), json!("Строка\nс \"кавычками\""));
            }
            let projection = (i % 2 == 0).then(|| SearchProjection::from_book(&row));
            postings.add(&row, id, projection.as_ref()).unwrap();
        }
        let counts = postings
            .save(dir.path(), dir.path(), true, binary_labels)
            .unwrap();
        let files = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|file| {
                let file = file.unwrap();
                (
                    file.file_name().into_string().unwrap(),
                    std::fs::read(file.path()).unwrap(),
                )
            })
            .collect();
        (serde_json::to_value(counts).unwrap(), files)
    }

    #[test]
    fn partitioned_and_memory_indexes_are_byte_identical() {
        for binary_labels in [false, true] {
            for count in [0, 1, 1000] {
                let (expected, files) = snapshot(false, binary_labels, count);
                let (actual, mut parts) = snapshot(true, binary_labels, count);
                assert_eq!(actual, expected);
                for (file, bytes) in files {
                    assert!(
                        parts.remove(&file).unwrap() == bytes,
                        "different index file {file}"
                    );
                }
                assert!(parts.is_empty());
            }
        }
    }
}
