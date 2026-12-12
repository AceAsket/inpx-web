//! Native low-memory builds keep the input order but aggregate one hash partition
//! at a time. Never use the hash itself as the identity of a label.
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::rc::Rc;

use tempfile::TempDir;

use super::{
    Counts, EMPTY, Result, SearchProjection, SmallVec, StagedPosting, Table, lower, words,
};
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
        self.record(SERIES, series, id, deleted)?;
        self.record(TITLE, title, id, deleted)?;
        let mut key = std::mem::take(&mut self.key);
        for (prefix, value) in [("title:", title), ("author:", author), ("series:", series)] {
            let mut add = |root: &str| {
                key.clear();
                key.push_str(prefix);
                key.push_str(root);
                self.record(WORD, &key, id, false)
            };
            if prefix == "title:"
                && let Some(projection) = projection
            {
                for root in projection.title_roots() {
                    add(root)?;
                }
            } else {
                let mut result = Ok(());
                words(value, |_, root| {
                    if result.is_ok() {
                        result = add(root);
                    }
                });
                result?;
            }
        }
        self.key = key;
        Ok(())
    }

    pub(super) fn finish(mut self, output: &Path) -> Result<([usize; 4], usize)> {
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
        for (table, size) in TABLES.into_iter().zip(sizes) {
            merge(dir, &parts, output, table, size)?;
        }
        Ok((sizes, authors))
    }
}

fn aggregate(path: &Path, dir: &Path, part: usize, sizes: &mut [usize; 4]) -> Result<usize> {
    let mut input = BufReader::with_capacity(BUFFER, File::open(path)?);
    let mut tables: [Table<Rc<str>>; 4] = Default::default();
    let mut first: [Vec<u64>; 4] = Default::default();
    let mut bytes = Vec::new();
    let mut authors = 0;
    while !input.fill_buf()?.is_empty() {
        let mut header = [0; 18];
        input.read_exact(&mut header)?;
        let ordinal = u64::from_le_bytes(header[..8].try_into()?);
        let id = u32::from_le_bytes(header[8..12].try_into()?);
        let kind = header[12] as usize;
        let deleted = header[13] != 0;
        let length = u32::from_le_bytes(header[14..].try_into()?) as usize;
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
            run.write_all(&ordinal.to_le_bytes())?;
            serde_json::to_writer(&mut run, &(row.value, row.counts, row.book_ids))?;
            run.write_all(b"\n")?;
        }
        run.flush()?;
    }
    Ok(authors)
}

// Each run is ordered by first occurrence. Merge by that ordinal, not the
// random partition number, so label IDs and tie breaking match the RAM path.
fn merge(dir: &Path, parts: &[usize], output: &Path, table: &str, count: usize) -> Result<()> {
    let mut inputs = Vec::new();
    let mut pending = BinaryHeap::new();
    let advance = |input: &mut BufReader<File>, part, heap: &mut BinaryHeap<_>| -> Result<()> {
        if !input.fill_buf()?.is_empty() {
            let mut bytes = [0; 8];
            input.read_exact(&mut bytes)?;
            heap.push(Reverse((u64::from_le_bytes(bytes), part)));
        }
        Ok(())
    };
    for part in parts {
        let mut input =
            BufReader::with_capacity(BUFFER, File::open(dir.join(format!("{table}-{part}")))?);
        advance(&mut input, inputs.len(), &mut pending)?;
        inputs.push(input);
    }
    write_stream(output, table, count, |emit| {
        let mut line = Vec::new();
        let mut id = 0;
        while let Some(Reverse((_, part))) = pending.pop() {
            let input = &mut inputs[part];
            line.clear();
            input.read_until(b'\n', &mut line)?;
            let (label, counts, books): (String, Option<Counts>, SmallVec<[u32; 1]>) =
                serde_json::from_slice(&line)?;
            emit(StagedPosting {
                id,
                label: &label,
                name: counts.as_ref().map_or("", |row| row.name.as_str()),
                active: counts.as_ref().map_or(0, |row| row.book_count),
                deleted: counts.as_ref().map_or(0, |row| row.book_del_count),
                books: &books,
            })?;
            id += 1;
            advance(input, part, &mut pending)?;
        }
        Ok(())
    })
}
