//! Bound temporary sort data when preparing the web catalogue on small machines.
//! Only positions, scores, and the final lists stay resident across runs.
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Seek, Write};
use std::path::Path;

use serde::{Serialize, de::DeserializeOwned};

use super::{BookStore, SearchRank, SearchRow, decode, language_prefix};
use crate::Result;
use crate::catalogue_browse_cache::{
    ActiveBrowseOrders, ActiveOrders, FacetOrder, KeywordPostings, LanguageOrders,
};
use crate::isbn_revision::{IsbnInputBuilder, IsbnInputs};

#[cfg(not(test))]
const RUN: usize = 32768;
#[cfg(test)]
const RUN: usize = 2;

struct Runs<'a, K> {
    dir: &'a Path,
    buffer: Vec<(K, u32)>,
    files: Vec<File>,
}

impl<'a, K: Ord + Serialize + DeserializeOwned> Runs<'a, K> {
    fn new(dir: &'a Path) -> Self {
        Self {
            dir,
            buffer: Vec::new(),
            files: Vec::new(),
        }
    }

    fn push(&mut self, key: K, position: u32) -> Result<()> {
        self.buffer.push((key, position));
        if self.buffer.len() == RUN {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.buffer.sort_unstable();
        // Anonymous runs do not leave a named sort directory after a crash.
        let mut file = tempfile::tempfile_in(self.dir)?;
        {
            let mut out = BufWriter::with_capacity(65536, &mut file);
            for row in self.buffer.drain(..) {
                serde_json::to_writer(&mut out, &row)?;
                out.write_all(b"\n")?;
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
        let mut line = Vec::new();
        let mut advance =
            |input: &mut BufReader<File>, part, heap: &mut BinaryHeap<_>| -> Result<()> {
                line.clear();
                if input.read_until(b'\n', &mut line)? != 0 {
                    let (key, pos): (K, u32) = serde_json::from_slice(&line)?;
                    heap.push(Reverse((key, pos, part)));
                }
                Ok(())
            };
        for file in self.files {
            let mut input = BufReader::with_capacity(65536, file);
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

type Sources = HashMap<String, Vec<u32>>;

struct Row {
    score: f64,
    id: u32,
    physical: u32,
    rank: u32,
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

fn orders(languages: HashMap<String, Sources>, rows: &[Row]) -> ActiveBrowseOrders {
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
            isbn.add(id, row.del.unwrap_or_default() != 0, record)?;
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
                let lang = crate::catalog_text::lower(row.lang.as_deref().unwrap_or_default());
                languages
                    .entry(lang.into_owned())
                    .or_default()
                    .entry(row.source)
                    .or_default()
                    .push(position);
                // Same field order as Match::catalogue_fields_order, including
                // f64::total_cmp's signed ordering of volume numbers.
                let bits = row.serno.to_bits() as i64;
                let serno = if bits < 0 { bits ^ i64::MAX } else { bits };
                fields.push(
                    (
                        row.author,
                        row.series.is_empty(),
                        row.series,
                        serno,
                        row.title,
                    ),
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
        let mut runs = Runs::new(temp.path());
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
