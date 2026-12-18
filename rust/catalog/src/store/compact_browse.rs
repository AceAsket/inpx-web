//! Bound temporary sort data when preparing the web catalogue on small machines.
//! Only positions, scores, and the final lists stay resident across runs.
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::Path;

use super::{BookStore, SearchRank, SearchRow, decode, language_prefix};
use crate::Result;
use crate::catalogue_browse_cache::{
    ActiveBrowseOrders, ActiveOrders, FacetOrder, KeywordPostings, LanguageOrders,
};
use crate::isbn_revision::{IsbnInputBuilder, IsbnInputs};

const RUN: usize = 32768;

fn write_str(out: &mut impl Write, s: &str) -> Result<()> {
    out.write_all(&u32::try_from(s.len())?.to_le_bytes())?;
    out.write_all(s.as_bytes())?;
    Ok(())
}

type RunReader = std::io::Take<BufReader<File>>;

fn read_str(input: &mut RunReader, scratch: &mut Vec<u8>) -> Result<String> {
    let mut len = [0u8; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len as u64 > input.limit() {
        return Err("invalid browse run key length".into());
    }
    scratch.try_reserve(len.saturating_sub(scratch.len()))?;
    scratch.resize(len, 0);
    input.read_exact(scratch)?;
    Ok(std::str::from_utf8(scratch)?.to_owned())
}

trait RunKey: Ord + Sized {
    fn write_binary(&self, out: &mut impl Write) -> Result<()>;
    fn read_binary(input: &mut RunReader, scratch: &mut Vec<u8>) -> Result<Self>;
}

impl RunKey for String {
    fn write_binary(&self, out: &mut impl Write) -> Result<()> {
        write_str(out, self)
    }

    fn read_binary(input: &mut RunReader, scratch: &mut Vec<u8>) -> Result<Self> {
        read_str(input, scratch)
    }
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct FieldKey {
    author: String,
    no_series: bool,
    series: String,
    serno: i64,
    title: String,
}

impl RunKey for FieldKey {
    fn write_binary(&self, out: &mut impl Write) -> Result<()> {
        write_str(out, &self.author)?;
        out.write_all(&[u8::from(self.no_series)])?;
        write_str(out, &self.series)?;
        out.write_all(&self.serno.to_le_bytes())?;
        write_str(out, &self.title)
    }

    fn read_binary(input: &mut RunReader, scratch: &mut Vec<u8>) -> Result<Self> {
        let author = read_str(input, scratch)?;
        let mut flag = [0u8; 1];
        input.read_exact(&mut flag)?;
        let series = read_str(input, scratch)?;
        let mut serno = [0u8; 8];
        input.read_exact(&mut serno)?;
        let title = read_str(input, scratch)?;
        Ok(Self {
            author,
            no_series: flag[0] != 0,
            series,
            serno: i64::from_le_bytes(serno),
            title,
        })
    }
}

struct Runs<'a, K> {
    dir: &'a Path,
    limit: usize,
    buffer: Vec<(K, u32)>,
    files: Vec<File>,
}

impl<'a, K: RunKey> Runs<'a, K> {
    fn new(dir: &'a Path) -> Self {
        Self::with_limit(dir, RUN)
    }

    fn with_limit(dir: &'a Path, limit: usize) -> Self {
        Self {
            dir,
            limit,
            buffer: Vec::new(),
            files: Vec::new(),
        }
    }

    fn push(&mut self, key: K, position: u32) -> Result<()> {
        self.buffer.push((key, position));
        if self.buffer.len() == self.limit {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.buffer.sort_unstable();
        // Anonymous runs do not leave a named sort directory after a crash.
        let mut file = tempfile::tempfile_in(crate::scratch::directory(self.dir))?;
        {
            let mut out = BufWriter::with_capacity(65536, &mut file);
            for (key, pos) in self.buffer.drain(..) {
                key.write_binary(&mut out)?;
                out.write_all(&pos.to_le_bytes())?;
            }
            out.flush()?;
        }
        file.rewind()?;
        self.files.push(file);
        Ok(())
    }

    fn groups(mut self, mut emit: impl FnMut(&mut [u32])) -> Result<()> {
        if self.files.is_empty() {
            self.buffer.sort_unstable();
            let mut group = Vec::new();
            for tied in self.buffer.chunk_by(|a, b| a.0 == b.0) {
                group.clear();
                group.extend(tied.iter().map(|row| row.1));
                emit(&mut group);
            }
            return Ok(());
        }
        if !self.buffer.is_empty() {
            self.flush()?;
        }
        drop(self.buffer);
        let mut inputs = Vec::new();
        let mut heap = BinaryHeap::new();
        let mut scratch = Vec::new();
        let mut advance = |input: &mut RunReader, part, heap: &mut BinaryHeap<_>| -> Result<()> {
            if input.limit() > 0 {
                let key = K::read_binary(input, &mut scratch)?;
                let mut pos = [0u8; 4];
                input.read_exact(&mut pos)?;
                heap.push(Reverse((key, u32::from_le_bytes(pos), part)));
            }
            Ok(())
        };
        for file in self.files {
            let size = file.metadata()?.len();
            let mut input = BufReader::with_capacity(65536, file).take(size);
            advance(&mut input, inputs.len(), &mut heap)?;
            inputs.push(input);
        }
        let mut group = Vec::new();
        while let Some(Reverse((key, pos, part))) = heap.pop() {
            group.push(pos);
            advance(&mut inputs[part], part, &mut heap)?;
            if heap.peek().is_none_or(|Reverse((next, _, _))| key != *next) {
                emit(&mut group);
                group.clear();
            }
        }
        Ok(())
    }
}

pub(super) type Sources = HashMap<String, Vec<u32>>;

pub(super) struct Row {
    pub(super) score: f64,
    pub(super) id: u32,
    pub(super) physical: u32,
    pub(super) rank: u32,
}

pub(super) fn push_language(
    languages: &mut HashMap<String, Sources>,
    lang: &str,
    source: &str,
    position: u32,
) {
    let lang = crate::catalog_text::lower(lang);
    let sources = if let Some(sources) = languages.get_mut(lang.as_ref()) {
        sources
    } else {
        languages.entry(lang.into_owned()).or_default()
    };
    if let Some(positions) = sources.get_mut(source) {
        positions.push(position);
    } else {
        sources.insert(source.to_owned(), vec![position]);
    }
}

// Group only after restricting the scope. A copy with another language or
// source can win globally but must not hide a matching copy in a narrower list.
fn scoped(sources: &Sources, rows: &[Row]) -> ActiveOrders {
    let select = |mut positions: Vec<u32>| {
        positions.sort_unstable_by_key(|&p| (rows[p as usize].physical, p));
        let mut winners = Vec::with_capacity(positions.len());
        for group in
            positions.chunk_by(|&a, &b| rows[a as usize].physical == rows[b as usize].physical)
        {
            let first = group[0];
            let mut best = &rows[first as usize];
            for &p in &group[1..] {
                let row = &rows[p as usize];
                if row.score > best.score || (row.score == best.score && row.id < best.id) {
                    best = row;
                }
            }
            winners.push((best.rank, first, best.id));
        }
        winners.sort_unstable();
        winners.into_iter().map(|(_, _, id)| id).collect()
    };
    ActiveOrders {
        combined: if sources.len() > 1 {
            select(sources.values().flatten().copied().collect())
        } else {
            Vec::new()
        },
        by_source: sources
            .iter()
            .map(|(key, positions)| (key.clone(), select(positions.clone())))
            .collect(),
    }
}

pub(super) fn orders(languages: HashMap<String, Sources>, rows: &[Row]) -> ActiveBrowseOrders {
    let mut exact = HashMap::new();
    let mut variants = HashMap::<String, (usize, Sources)>::new();
    let mut all = Sources::new();
    for (lang, sources) in languages {
        exact.insert(lang.clone(), scoped(&sources, rows));
        let dest = if let Some(prefix) = language_prefix(&lang) {
            let (count, dest) = variants.entry(prefix.to_owned()).or_default();
            *count += 1;
            dest
        } else {
            &mut all
        };
        for (source, positions) in sources {
            dest.entry(source).or_default().extend(positions);
        }
    }
    let mut prefixes = HashMap::new();
    for (prefix, (count, sources)) in variants {
        if count > 1 {
            prefixes.insert(prefix, scoped(&sources, rows));
        }
        for (source, positions) in sources {
            all.entry(source).or_default().extend(positions);
        }
    }
    ActiveBrowseOrders {
        all: scoped(&all, rows),
        languages: LanguageOrders { exact, prefixes },
    }
}

fn copies(keys: Runs<'_, String>, rows: &mut [Row], physical: bool) -> Result<Vec<Vec<u32>>> {
    let mut copies = Vec::new();
    keys.groups(|group| {
        if group.len() < 2 {
            return;
        }
        if physical {
            for &p in group.iter() {
                rows[p as usize].physical = group[0];
            }
        }
        group.sort_unstable_by(|&a, &b| {
            let a = &rows[a as usize];
            let b = &rows[b as usize];
            b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id))
        });
        copies.push(group.iter().map(|&p| rows[p as usize].id).collect());
    })?;
    Ok(copies)
}

impl BookStore {
    pub(crate) fn compact_browse(
        &self,
        generation: &str,
    ) -> Result<(ActiveBrowseOrders, FacetOrder, KeywordPostings, IsbnInputs)> {
        let mut physical = Runs::new(&self.directory);
        let mut merged = Runs::new(&self.directory);
        let mut fields = Runs::new(&self.directory);
        let mut rows = Vec::new();
        let mut languages = HashMap::<String, Sources>::new();
        let mut keywords = KeywordPostings::default();
        let mut isbn = IsbnInputBuilder::default();
        self.visit_stored_rows(Some(generation), None, |id, bytes| {
            let (record, projection) = decode(bytes)?;
            let row: SearchRow = serde_json::from_slice(record)?;
            isbn.add(
                id,
                row.del.unwrap_or_default() != 0,
                &row.ext,
                &row.folder,
                &row.file,
                &row.source,
                &row.source_lib_dir,
                row.isbn,
            );
            if let Some(raw) = row
                .keywords
                .filter(|value| value.get().len() > 2 && value.get().starts_with('"'))
            {
                keywords.add(id, &serde_json::from_str::<String>(raw.get())?);
            }
            if row.del == Some(0) {
                let rank: SearchRank = serde_json::from_slice(projection)?;
                let position = u32::try_from(rows.len())?;
                rows.push(Row {
                    score: rank.score,
                    id,
                    physical: position,
                    rank: 0,
                });
                physical.push(rank.physical, position)?;
                merged.push(row.merged_key(record)?, position)?;
                push_language(
                    &mut languages,
                    row.lang.as_deref().unwrap_or_default(),
                    &row.source,
                    position,
                );
                // Same field order as Match::catalogue_fields_order, including
                // f64::total_cmp's signed ordering of volume numbers.
                let bits = row.serno.to_bits() as i64;
                let serno = if bits < 0 { bits ^ i64::MAX } else { bits };
                fields.push(
                    FieldKey {
                        author: row.author,
                        no_series: row.series.is_empty(),
                        series: row.series,
                        serno,
                        title: row.title,
                    },
                    position,
                )?;
            }
            Ok(())
        })?;
        let physical_copies = copies(physical, &mut rows, true)?;
        let merged_copies = Some(copies(merged, &mut rows, false)?);
        let mut ids = Vec::with_capacity(rows.len());
        let mut ties = Vec::new();
        fields.groups(|group| {
            let start = ids.len();
            for &position in group.iter() {
                let row = &mut rows[position as usize];
                row.rank = start as u32;
                ids.push(row.id);
            }
            if group.len() > 1 {
                ties.push([start, ids.len()]);
            }
        })?;
        let facets = FacetOrder {
            rows: ids,
            physical_copies,
            ties,
            merged_copies,
        };
        Ok((orders(languages, &rows), facets, keywords, isbn.finish()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_keys_across_runs_remain_in_storage_order() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut runs = Runs::with_limit(temp.path(), 2);
        for (i, key) in ["б", "а", "б", "в", "а"].into_iter().enumerate() {
            runs.push(key.to_owned(), i as u32)?;
        }
        #[cfg(unix)]
        assert_eq!(temp.path().read_dir()?.count(), 0);
        let mut groups = Vec::new();
        runs.groups(|group| groups.push(group.to_vec()))?;
        assert_eq!(groups, [vec![1, 4], vec![0, 2], vec![3]]);
        assert_eq!(temp.path().read_dir()?.count(), 0);
        Ok(())
    }
}
