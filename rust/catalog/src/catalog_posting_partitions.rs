//! Native low-memory builds keep the input order but aggregate one hash partition
//! at a time. Never use the hash itself as the identity of a label.
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::rc::Rc;

use tempfile::TempDir;

use super::{EMPTY, Result, SearchProjection, StagedPosting, Table, lower, words};
use crate::lookup_staging::write_stream;

const N: usize = 32;
const BUFFER: usize = 32 * 1024;
const AUTHOR: usize = 0;
const SERIES: usize = 1;
const TITLE: usize = 2;
const WORD: usize = 3;
const TABLES: [&str; 4] = ["author", "series", "title", "word"];

pub(super) struct Partitions {
    directory: TempDir,
    hash: RandomState,
    writers: Vec<Option<BufWriter<File>>>,
    ordinal: u64,
    key: String,
    empty_series: Option<(u64, u32, u32)>,
}

impl Partitions {
    pub(super) fn new(parent: &Path) -> Result<Self> {
        Ok(Self {
            directory: tempfile::Builder::new()
                .prefix(".terms-")
                .tempdir_in(parent)?,
            hash: RandomState::new(),
            writers: (0..N).map(|_| None).collect(),
            ordinal: 0,
            key: String::new(),
            empty_series: None,
        })
    }

    fn record(&mut self, table: usize, name: &str, id: u32, deleted: bool) -> Result<()> {
        let label = lower(if name.is_empty() { EMPTY } else { name });
        let part = self.hash.hash_one((table, label.as_ref())) as usize % N;
        let writer = &mut self.writers[part];
        if writer.is_none() {
            let path = self.directory.path().join(part.to_string());
            *writer = Some(BufWriter::with_capacity(BUFFER, File::create_new(path)?));
        }
        let writer = writer.as_mut().expect("open partition");
        writer.write_all(&self.ordinal.to_le_bytes())?;
        writer.write_all(&id.to_le_bytes())?;
        writer.write_all(&[table as u8, u8::from(deleted)])?;
        writer.write_all(&u32::try_from(name.len())?.to_le_bytes())?;
        writer.write_all(name.as_bytes())?;
        self.ordinal += 1;
        Ok(())
    }

    pub(super) fn add(
        &mut self,
        id: u32,
        deleted: bool,
        author: &str,
        series: &str,
        title: &str,
        projection: Option<&SearchProjection>,
    ) -> Result<()> {
        let author_name = if author.is_empty() { EMPTY } else { author };
        for name in author_name.split(',') {
            self.record(AUTHOR, name, id, deleted)?;
        }
        if author_name.contains(',') {
            self.record(AUTHOR, author_name, id, deleted)?;
        }
        if series.is_empty() || series == EMPTY {
            let entry = self.empty_series.get_or_insert((self.ordinal, 0, 0));
            if deleted {
                entry.2 += 1;
            } else {
                entry.1 += 1;
            }
            self.ordinal += 1;
        } else {
            self.record(SERIES, series, id, deleted)?;
        }
        self.record(TITLE, title, id, deleted)?;
        let mut key = std::mem::take(&mut self.key);
        if let Some(projection) = projection {
            for root in projection.title_roots() {
                key.clear();
                key.push_str("title:");
                key.push_str(root);
                self.record(WORD, &key, id, false)?;
            }
            for root in projection.author_roots() {
                key.clear();
                key.push_str("author:");
                key.push_str(root);
                self.record(WORD, &key, id, false)?;
            }
            for root in projection.series_roots() {
                key.clear();
                key.push_str("series:");
                key.push_str(root);
                self.record(WORD, &key, id, false)?;
            }
        } else {
            for (prefix, value) in [("title:", title), ("author:", author), ("series:", series)] {
                let mut result = Ok(());
                words(value, |_, root| {
                    if result.is_ok() {
                        key.clear();
                        key.push_str(prefix);
                        key.push_str(root);
                        result = self.record(WORD, &key, id, false);
                    }
                });
                result?;
            }
        }
        self.key = key;
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        output: &Path,
        binary_labels: bool,
    ) -> Result<([usize; 4], usize)> {
        let mut parts = Vec::new();
        for (part, slot) in self.writers.iter_mut().enumerate() {
            if let Some(mut writer) = slot.take() {
                writer.flush()?;
                parts.push(part);
            }
        }
        let mut sizes = [0; 4];
        let mut authors = 0;
        let dir = self.directory.path();
        for &part in &parts {
            let path = dir.join(part.to_string());
            authors += aggregate(&path, dir, part, &mut sizes)?;
            fs::remove_file(path)?;
        }
        if self.empty_series.is_some() {
            sizes[SERIES] += 1;
        }
        for (i, (table, size)) in TABLES.into_iter().zip(sizes).enumerate() {
            let extra = (i == SERIES).then_some(self.empty_series).flatten();
            merge(dir, &parts, output, table, size, binary_labels, extra)?;
        }
        Ok((sizes, authors))
    }
}

type PartitionReader = std::io::Take<BufReader<File>>;

fn partition_reader(path: &Path) -> Result<PartitionReader> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    Ok(BufReader::with_capacity(BUFFER, file).take(size))
}

fn aggregate(path: &Path, dir: &Path, part: usize, sizes: &mut [usize; 4]) -> Result<usize> {
    let mut input = partition_reader(path)?;
    let mut tables: [Table<Rc<str>>; 4] = Default::default();
    let mut first: [Vec<u64>; 4] = Default::default();
    let mut bytes = Vec::new();
    let mut authors = 0;
    while input.limit() > 0 {
        let mut header = [0; 18];
        input.read_exact(&mut header)?;
        let ordinal = u64::from_le_bytes(header[..8].try_into()?);
        let id = u32::from_le_bytes(header[8..12].try_into()?);
        let kind = header[12] as usize;
        let deleted = header[13] != 0;
        let length = u32::from_le_bytes(header[14..].try_into()?) as usize;
        if length as u64 > input.limit() {
            return Err("invalid partition label length".into());
        }
        bytes.try_reserve(length.saturating_sub(bytes.len()))?;
        bytes.resize(length, 0);
        input.read_exact(&mut bytes)?;
        let name = std::str::from_utf8(&bytes)?;
        let table = tables.get_mut(kind).ok_or("invalid partition table")?;
        if kind == WORD {
            table.add_text(name, id);
        } else {
            if kind == AUTHOR
                && !name.contains(',')
                && !table.positions.contains_key(lower(name).as_ref())
            {
                authors += 1;
            }
            table.add_named(name, id, deleted, kind == SERIES);
        }
        if table.rows.len() > first[kind].len() {
            first[kind].push(ordinal);
        }
    }

    for (i, (table, ordinals)) in tables.into_iter().zip(first).enumerate() {
        sizes[i] += table.rows.len();
        let mut run = BufWriter::with_capacity(
            BUFFER,
            File::create_new(dir.join(format!("{}-{part}", TABLES[i])))?,
        );
        for (ordinal, row) in ordinals.into_iter().zip(table.rows) {
            let (name, active, deleted) = match row.counts.as_ref() {
                Some(counts) => (
                    counts.name.as_str(),
                    counts.book_count,
                    counts.book_del_count,
                ),
                None => ("", 0, 0),
            };
            run.write_all(&ordinal.to_le_bytes())?;
            run.write_all(&u32::try_from(row.value.len())?.to_le_bytes())?;
            run.write_all(&u32::try_from(name.len())?.to_le_bytes())?;
            run.write_all(&active.to_le_bytes())?;
            run.write_all(&deleted.to_le_bytes())?;
            run.write_all(&u32::try_from(row.book_ids.len())?.to_le_bytes())?;
            run.write_all(row.value.as_bytes())?;
            run.write_all(name.as_bytes())?;
            for book in &row.book_ids {
                run.write_all(&book.to_le_bytes())?;
            }
        }
        run.flush()?;
    }
    Ok(authors)
}

// Each run is ordered by first occurrence. Merge by that ordinal, not the
// random partition number, so label IDs and tie breaking match the RAM path.
fn merge(
    dir: &Path,
    parts: &[usize],
    output: &Path,
    table: &str,
    count: usize,
    binary_labels: bool,
    empty_series: Option<(u64, u32, u32)>,
) -> Result<()> {
    let mut inputs = Vec::new();
    let mut pending = BinaryHeap::new();
    let advance = |input: &mut PartitionReader, part, heap: &mut BinaryHeap<_>| -> Result<()> {
        if input.limit() > 0 {
            let mut bytes = [0; 8];
            input.read_exact(&mut bytes)?;
            heap.push(Reverse((u64::from_le_bytes(bytes), part)));
        }
        Ok(())
    };
    for part in parts {
        let mut input = partition_reader(&dir.join(format!("{table}-{part}")))?;
        advance(&mut input, inputs.len(), &mut pending)?;
        inputs.push(input);
    }
    let extra_slot = inputs.len();
    if let Some((ordinal, _, _)) = empty_series {
        pending.push(Reverse((ordinal, extra_slot)));
    }
    write_stream(output, table, count, binary_labels, |emit| {
        let mut label_buf = Vec::new();
        let mut name_buf = Vec::new();
        let mut books_raw = Vec::new();
        let mut books = Vec::new();
        let mut id = 0;
        while let Some(Reverse((_, part))) = pending.pop() {
            if part == extra_slot {
                let (_, active, deleted) = empty_series.expect("empty series summary");
                emit(StagedPosting {
                    id,
                    label: EMPTY,
                    name: EMPTY,
                    active,
                    deleted,
                    books: &[],
                })?;
                id += 1;
                continue;
            }
            let input = &mut inputs[part];
            let mut header = [0u8; 20];
            input.read_exact(&mut header)?;
            let label_len = u32::from_le_bytes(header[0..4].try_into()?) as usize;
            let name_len = u32::from_le_bytes(header[4..8].try_into()?) as usize;
            let active = u32::from_le_bytes(header[8..12].try_into()?);
            let deleted = u32::from_le_bytes(header[12..16].try_into()?);
            let book_count = u32::from_le_bytes(header[16..20].try_into()?) as usize;
            let book_bytes = book_count
                .checked_mul(4)
                .ok_or("partition book count overflow")?;
            if label_len as u64 + name_len as u64 + book_bytes as u64 > input.limit() {
                return Err("truncated posting partition".into());
            }
            label_buf.try_reserve(label_len.saturating_sub(label_buf.len()))?;
            name_buf.try_reserve(name_len.saturating_sub(name_buf.len()))?;
            books_raw.try_reserve(book_bytes.saturating_sub(books_raw.len()))?;
            label_buf.resize(label_len, 0);
            input.read_exact(&mut label_buf)?;
            name_buf.resize(name_len, 0);
            input.read_exact(&mut name_buf)?;
            books_raw.resize(book_bytes, 0);
            input.read_exact(&mut books_raw)?;
            books.clear();
            books.extend(
                books_raw
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(u32::from_le_bytes),
            );
            emit(StagedPosting {
                id,
                label: std::str::from_utf8(&label_buf)?,
                name: std::str::from_utf8(&name_buf)?,
                active,
                deleted,
                books: &books,
            })?;
            id += 1;
            advance(input, part, &mut pending)?;
        }
        Ok(())
    })
}
