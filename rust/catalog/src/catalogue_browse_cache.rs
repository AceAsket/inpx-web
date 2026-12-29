use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Seek, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::Result;
use crate::catalog_text::{shorter_search_roots, words};
use crate::isbn_revision::IsbnInputs;
use crate::lookup_discovery::SelectedBooks;
use crate::standalone_catalogue::Catalogue;

// The version covers ranking, physical copy selection, directory responses, and binary layout.
pub(crate) const FILE: &str = "browser-catalogue-v3.bin";
const LEGACY_FILE: &str = "browser-catalogue-v1.cache";
const MAGIC: &[u8; 4] = b"BCV3";
const HEADER_LEN: u64 = 4 + 32 + 32 + 8;

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct ActiveOrders {
    pub(crate) combined: Vec<u32>,
    pub(crate) by_source: HashMap<String, Vec<u32>>,
}

impl ActiveOrders {
    pub(crate) fn ids(&self, source: &str) -> &[u32] {
        if !source.is_empty() {
            return self
                .by_source
                .get(source)
                .map(Vec::as_slice)
                .unwrap_or_default();
        }
        if self.by_source.len() == 1 {
            return self.by_source.values().next().unwrap();
        }
        &self.combined
    }
}

pub(crate) struct ActiveBrowseOrders {
    pub(crate) all: ActiveOrders,
    pub(crate) languages: LanguageOrders,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct LanguageOrders {
    pub(crate) exact: HashMap<String, ActiveOrders>,
    pub(crate) prefixes: HashMap<String, ActiveOrders>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct FacetOrder {
    pub(crate) rows: Vec<u32>,
    pub(crate) physical_copies: Vec<Vec<u32>>,
    pub(crate) ties: Vec<[usize; 2]>,
    #[serde(default)]
    pub(crate) merged_copies: Option<Vec<Vec<u32>>>,
}

impl FacetOrder {
    fn groups(&self, merge: bool) -> &[Vec<u32>] {
        if merge {
            self.merged_copies
                .as_deref()
                .expect("prepared edition groups")
        } else {
            &self.physical_copies
        }
    }

    pub(crate) fn source_counts(
        &self,
        catalogue: &Catalogue,
        active: &ActiveOrders,
        selected: Option<&SelectedBooks>,
        merge: bool,
    ) -> Result<HashMap<String, usize>> {
        let matches = |id| selected.is_none_or(|rows| rows.contains(id));
        // A filter can select a physical copy omitted from the prepared source
        // order. Read only such rows instead of rescanning the entire catalogue.
        let mut extra = HashMap::<String, Vec<u32>>::new();
        if active.by_source.values().map(Vec::len).sum::<usize>() != self.rows.len() {
            let represented = SelectedBooks::from_postings(
                active.by_source.values().map(Vec::as_slice).collect(),
                None,
            );
            let missing: Vec<_> = self
                .physical_copies
                .iter()
                .flatten()
                .copied()
                .filter(|&id| matches(id) && !represented.contains(id))
                .collect();
            if !missing.is_empty() {
                catalogue.store.visit_search_rows(
                    &catalogue.generation,
                    Some(&missing),
                    |id, bytes| {
                        let row = serde_json::from_slice(bytes)?;
                        let source = crate::catalog_text::field(&row, "sourceId");
                        extra.entry(source.to_owned()).or_default().push(id);
                        Ok(())
                    },
                )?;
            }
        }
        // Most books are unique. Only duplicate groups need a reverse index.
        let groups = self.groups(merge);
        let mut group_ids = HashMap::new();
        for (index, group) in groups.iter().enumerate() {
            for &id in group {
                if matches(id) {
                    group_ids.insert(id, index);
                }
            }
        }
        let mut last_source = vec![None; groups.len()];
        let mut counts = HashMap::new();
        for (source, (name, ids)) in active.by_source.iter().enumerate() {
            let count = ids
                .iter()
                .chain(extra.get(name).into_iter().flatten())
                .filter(|&&id| {
                    matches(id)
                        && group_ids
                            .get(&id)
                            .is_none_or(|&group| last_source[group].replace(source) != Some(source))
                })
                .count();
            if count > 0 {
                counts.insert(name.clone(), count);
            }
        }
        Ok(counts)
    }

    pub(crate) fn select(&self, selected: Option<SelectedBooks>, merge: bool) -> Vec<u32> {
        let copies = self.groups(merge);
        let mut selected =
            selected.unwrap_or_else(|| SelectedBooks::from_postings(vec![&self.rows], None));
        let size = selected.len();
        let mut first_ids = HashMap::new();
        for copies in copies {
            // Copies are stored in preference order. The first matching row
            // in catalogue storage order still breaks ties between books.
            let Some(winner) = copies.iter().copied().find(|&id| selected.contains(id)) else {
                continue;
            };
            let mut first = winner;
            for &id in copies {
                if id != winner && selected.contains(id) {
                    first = first.min(id);
                    selected.remove(id);
                }
            }
            if first != winner {
                first_ids.insert(winner, first);
            }
        }

        let mut result = Vec::with_capacity(size.min(self.rows.len()));
        let append = |result: &mut Vec<u32>, rows: &[u32]| {
            result.extend(rows.iter().copied().filter(|&id| selected.contains(id)));
        };
        let mut previous = 0;
        if !first_ids.is_empty() {
            for &[start, end] in &self.ties {
                append(&mut result, &self.rows[previous..start]);
                let offset = result.len();
                append(&mut result, &self.rows[start..end]);
                let tied = &mut result[offset..];
                if tied.iter().any(|id| first_ids.contains_key(id)) {
                    tied.sort_unstable_by_key(|id| first_ids.get(id).copied().unwrap_or(*id));
                }
                previous = end;
            }
        }
        append(&mut result, &self.rows[previous..]);
        result
    }
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct KeywordPostings(BTreeMap<String, Vec<u32>>);

impl KeywordPostings {
    pub(crate) fn add(&mut self, id: u32, keywords: &str) {
        words(keywords, |_, root| {
            let ids = self.0.entry(root.to_owned()).or_default();
            if ids.last() != Some(&id) {
                ids.push(id);
            }
        });
    }

    pub(crate) fn candidates(&self, word: &str, stem: &str) -> HashSet<u32> {
        self.0
            .range(stem.to_owned()..)
            .take_while(|(root, _)| root.starts_with(stem))
            .map(|(_, ids)| ids)
            .chain(shorter_search_roots(word, stem).filter_map(|root| self.0.get(root)))
            .flatten()
            .copied()
            .collect()
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct PreparedBrowse<T = IsbnInputs> {
    generation: String,
    pub(crate) active: ActiveOrders,
    pub(crate) genres: Vec<String>,
    pub(crate) facets: (Vec<String>, Vec<String>),
    pub(crate) authors: Value,
    pub(crate) series: Value,
    // Older prepared caches are rebuilt once without rebuilding the catalogue.
    #[serde(default)]
    pub(crate) languages: Option<LanguageOrders>,
    #[serde(default)]
    pub(crate) facet_order: Option<FacetOrder>,
    #[serde(default)]
    pub(crate) keywords: Option<KeywordPostings>,
    #[serde(default = "Option::default")]
    pub(crate) isbn_inputs: Option<T>,
}

// Hash whole I/O buffers, never individual bytes.
struct Hashed<T>(T, Sha256);

impl<T: Read> Read for Hashed<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.update(&buf[..n]);
        Ok(n)
    }
}

impl<T: Write> Write for Hashed<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.0.write(buf)?;
        self.1.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

struct BinReader<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> BinReader<R> {
    fn new(inner: R, remaining: u64) -> Self {
        Self { inner, remaining }
    }

    fn consume(&mut self, bytes: u64) -> Result<()> {
        if bytes > self.remaining {
            return Err("Truncated catalogue cache".into());
        }
        self.remaining -= bytes;
        Ok(())
    }

    fn read_u32(&mut self) -> Result<u32> {
        self.consume(4)?;
        let mut buf = [0u8; 4];
        self.inner.read_exact(&mut buf)?;
        Ok(u32::from_le_bytes(buf))
    }

    fn read_bytes(&mut self) -> Result<Vec<u8>> {
        let len = self.read_u32()? as usize;
        self.consume(len as u64)?;
        let mut buf = vec![0u8; len];
        self.inner.read_exact(&mut buf)?;
        Ok(buf)
    }

    fn read_string(&mut self) -> Result<String> {
        Ok(String::from_utf8(self.read_bytes()?)?)
    }

    fn read_u32_vec(&mut self) -> Result<Vec<u32>> {
        let len = self.read_u32()? as usize;
        self.consume((len as u64).saturating_mul(4))?;
        let mut out = Vec::with_capacity(len);
        let mut chunk = [0u8; 4 * 4096];
        let mut left = len;
        while left > 0 {
            let take = left.min(4096);
            let slice = &mut chunk[..take * 4];
            self.inner.read_exact(slice)?;
            out.extend(
                slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(u32::from_le_bytes),
            );
            left -= take;
        }
        Ok(out)
    }

    fn read_string_vec(&mut self) -> Result<Vec<String>> {
        let len = self.read_u32()? as usize;
        if (len as u64).saturating_mul(4) > self.remaining {
            return Err("Truncated catalogue cache".into());
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.read_string()?);
        }
        Ok(out)
    }

    fn read_active_orders(&mut self) -> Result<ActiveOrders> {
        let combined = self.read_u32_vec()?;
        let map_len = self.read_u32()? as usize;
        if (map_len as u64).saturating_mul(8) > self.remaining {
            return Err("Truncated catalogue cache".into());
        }
        let mut by_source = HashMap::with_capacity(map_len);
        for _ in 0..map_len {
            let key = self.read_string()?;
            let ids = self.read_u32_vec()?;
            by_source.insert(key, ids);
        }
        Ok(ActiveOrders {
            combined,
            by_source,
        })
    }

    fn read_language_orders(&mut self) -> Result<LanguageOrders> {
        let exact_len = self.read_u32()? as usize;
        if (exact_len as u64).saturating_mul(12) > self.remaining {
            return Err("Truncated catalogue cache".into());
        }
        let mut exact = HashMap::with_capacity(exact_len);
        for _ in 0..exact_len {
            let key = self.read_string()?;
            let orders = self.read_active_orders()?;
            exact.insert(key, orders);
        }
        let prefix_len = self.read_u32()? as usize;
        if (prefix_len as u64).saturating_mul(12) > self.remaining {
            return Err("Truncated catalogue cache".into());
        }
        let mut prefixes = HashMap::with_capacity(prefix_len);
        for _ in 0..prefix_len {
            let key = self.read_string()?;
            let orders = self.read_active_orders()?;
            prefixes.insert(key, orders);
        }
        Ok(LanguageOrders { exact, prefixes })
    }

    fn read_copies(&mut self) -> Result<Vec<Vec<u32>>> {
        let len = self.read_u32()? as usize;
        if (len as u64).saturating_mul(4) > self.remaining {
            return Err("Truncated catalogue cache".into());
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.read_u32_vec()?);
        }
        Ok(out)
    }

    fn read_facet_order(&mut self) -> Result<FacetOrder> {
        let rows = self.read_u32_vec()?;
        let physical_copies = self.read_copies()?;
        let ties_len = self.read_u32()? as usize;
        if ties_len > rows.len() / 2 {
            return Err("invalid catalogue tie count".into());
        }
        self.consume((ties_len as u64).saturating_mul(8))?;
        let mut ties = Vec::with_capacity(ties_len);
        let mut buf = [0u8; 8];
        let mut previous = 0;
        for _ in 0..ties_len {
            self.inner.read_exact(&mut buf)?;
            let start = u32::from_le_bytes(buf[..4].try_into()?) as usize;
            let end = u32::from_le_bytes(buf[4..].try_into()?) as usize;
            if start < previous || end.saturating_sub(start) < 2 || end > rows.len() {
                return Err("invalid catalogue tie range".into());
            }
            ties.push([start, end]);
            previous = end;
        }
        let merged_copies = Some(self.read_copies()?);
        Ok(FacetOrder {
            rows,
            physical_copies,
            ties,
            merged_copies,
        })
    }

    fn read_keywords(&mut self) -> Result<KeywordPostings> {
        let len = self.read_u32()? as usize;
        if (len as u64).saturating_mul(8) > self.remaining {
            return Err("Truncated catalogue cache".into());
        }
        let mut map = BTreeMap::new();
        for _ in 0..len {
            let key = self.read_string()?;
            let ids = self.read_u32_vec()?;
            map.insert(key, ids);
        }
        Ok(KeywordPostings(map))
    }

    fn read_isbn_inputs(&mut self) -> Result<IsbnInputs> {
        let books = self.read_string()?;
        let len = self.read_u32()? as usize;
        if (len as u64).saturating_mul(12) > self.remaining {
            return Err("Truncated catalogue cache".into());
        }
        let mut locations = BTreeSet::new();
        for _ in 0..len {
            let source_id = self.read_string()?;
            let lib_dir = self.read_string()?;
            let folder = self.read_string()?;
            locations.insert((source_id, lib_dir, folder));
        }
        Ok(IsbnInputs { books, locations })
    }

    fn finish_section(self) -> Result<()> {
        if self.remaining != 0 {
            return Err("Unexpected trailing bytes in catalogue cache".into());
        }
        Ok(())
    }
}

fn write_u32(out: &mut impl Write, value: u32) -> Result<()> {
    out.write_all(&value.to_le_bytes())?;
    Ok(())
}

fn write_bytes(out: &mut impl Write, bytes: &[u8]) -> Result<()> {
    write_u32(out, u32::try_from(bytes.len())?)?;
    out.write_all(bytes)?;
    Ok(())
}

fn write_str(out: &mut impl Write, s: &str) -> Result<()> {
    write_bytes(out, s.as_bytes())
}

fn write_u32_slice(out: &mut impl Write, values: &[u32]) -> Result<()> {
    write_u32(out, u32::try_from(values.len())?)?;
    let mut chunk = [0u8; 4 * 4096];
    for part in values.chunks(4096) {
        let mut offset = 0;
        for &v in part {
            chunk[offset..offset + 4].copy_from_slice(&v.to_le_bytes());
            offset += 4;
        }
        out.write_all(&chunk[..offset])?;
    }
    Ok(())
}

fn write_string_slice(out: &mut impl Write, values: &[String]) -> Result<()> {
    write_u32(out, u32::try_from(values.len())?)?;
    for s in values {
        write_str(out, s)?;
    }
    Ok(())
}

fn write_active_orders(out: &mut impl Write, orders: &ActiveOrders) -> Result<()> {
    write_u32_slice(out, &orders.combined)?;
    write_u32(out, u32::try_from(orders.by_source.len())?)?;
    for (k, v) in &orders.by_source {
        write_str(out, k)?;
        write_u32_slice(out, v)?;
    }
    Ok(())
}

fn write_language_orders(out: &mut impl Write, languages: &LanguageOrders) -> Result<()> {
    write_u32(out, u32::try_from(languages.exact.len())?)?;
    for (k, v) in &languages.exact {
        write_str(out, k)?;
        write_active_orders(out, v)?;
    }
    write_u32(out, u32::try_from(languages.prefixes.len())?)?;
    for (k, v) in &languages.prefixes {
        write_str(out, k)?;
        write_active_orders(out, v)?;
    }
    Ok(())
}

fn write_copies(out: &mut impl Write, copies: &[Vec<u32>]) -> Result<()> {
    write_u32(out, u32::try_from(copies.len())?)?;
    for group in copies {
        write_u32_slice(out, group)?;
    }
    Ok(())
}

fn write_facet_order(out: &mut impl Write, order: &FacetOrder) -> Result<()> {
    write_u32_slice(out, &order.rows)?;
    write_copies(out, &order.physical_copies)?;
    write_u32(out, u32::try_from(order.ties.len())?)?;
    for &[start, end] in &order.ties {
        write_u32(out, u32::try_from(start)?)?;
        write_u32(out, u32::try_from(end)?)?;
    }
    write_copies(out, order.merged_copies.as_deref().unwrap_or_default())?;
    Ok(())
}

fn write_keywords(out: &mut impl Write, keywords: &KeywordPostings) -> Result<()> {
    write_u32(out, u32::try_from(keywords.0.len())?)?;
    for (k, v) in &keywords.0 {
        write_str(out, k)?;
        write_u32_slice(out, v)?;
    }
    Ok(())
}

fn write_isbn_inputs(out: &mut impl Write, inputs: &IsbnInputs) -> Result<()> {
    write_str(out, &inputs.books)?;
    write_u32(out, u32::try_from(inputs.locations.len())?)?;
    for (source_id, lib_dir, folder) in &inputs.locations {
        write_str(out, source_id)?;
        write_str(out, lib_dir)?;
        write_str(out, folder)?;
    }
    Ok(())
}

impl PreparedBrowse {
    fn load_binary(directory: &Path, generation: &str, include_isbn: bool) -> Result<Option<Self>> {
        let mut file = match File::open(directory.join(FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let file_len = file.metadata()?.len();
        if file_len < HEADER_LEN {
            return Err("Truncated catalogue cache".into());
        }
        let mut header = [0u8; HEADER_LEN as usize];
        file.read_exact(&mut header)?;
        if &header[0..4] != MAGIC {
            return Err("Invalid catalogue cache header".into());
        }
        let main_digest = &header[4..36];
        let isbn_digest = &header[36..68];
        let isbn_offset = u64::from_le_bytes(header[68..76].try_into()?);
        if isbn_offset < HEADER_LEN || isbn_offset > file_len {
            return Err("Invalid catalogue cache section offset".into());
        }
        let main_len = isbn_offset - HEADER_LEN;
        let isbn_len = file_len - isbn_offset;

        let mut main_hashed = Hashed((&mut file).take(main_len), Sha256::new());
        let saved_main = {
            let mut reader =
                BinReader::new(BufReader::with_capacity(65536, &mut main_hashed), main_len);
            let saved_generation = reader.read_string()?;
            let active = reader.read_active_orders()?;
            let genres = reader.read_string_vec()?;
            let facet_left = reader.read_string_vec()?;
            let facet_right = reader.read_string_vec()?;
            let authors: Value = serde_json::from_slice(&reader.read_bytes()?)?;
            let series: Value = serde_json::from_slice(&reader.read_bytes()?)?;
            let languages = reader.read_language_orders()?;
            let facet_order = reader.read_facet_order()?;
            let keywords = reader.read_keywords()?;
            reader.finish_section()?;
            (
                saved_generation,
                active,
                genres,
                (facet_left, facet_right),
                authors,
                series,
                languages,
                facet_order,
                keywords,
            )
        };
        if main_hashed.1.finalize()[..] != *main_digest {
            return Err("Invalid catalogue cache checksum".into());
        }

        let isbn_inputs = if include_isbn {
            if isbn_len == 0 {
                return Ok(None);
            }
            let mut isbn_hashed = Hashed((&mut file).take(isbn_len), Sha256::new());
            let parsed = {
                let mut reader =
                    BinReader::new(BufReader::with_capacity(65536, &mut isbn_hashed), isbn_len);
                let inputs = reader.read_isbn_inputs()?;
                reader.finish_section()?;
                inputs
            };
            if isbn_hashed.1.finalize()[..] != *isbn_digest {
                return Err("Invalid catalogue cache ISBN checksum".into());
            }
            Some(parsed)
        } else {
            None
        };

        if saved_main.0 != generation {
            return Ok(None);
        }
        Ok(Some(Self {
            generation: saved_main.0,
            active: saved_main.1,
            genres: saved_main.2,
            facets: saved_main.3,
            authors: saved_main.4,
            series: saved_main.5,
            languages: Some(saved_main.6),
            facet_order: Some(saved_main.7),
            keywords: Some(saved_main.8),
            isbn_inputs,
        }))
    }

    pub(crate) fn load(
        directory: &Path,
        generation: &str,
        _low_memory: bool,
    ) -> Result<Option<Self>> {
        Self::load_binary(directory, generation, true)
    }

    // The catalogue already retains the ISBN signature inputs across idle cycles,
    // so wake-up skips reading the trailing ISBN section from disk entirely.
    pub(crate) fn reload(directory: &Path, generation: &str) -> Result<Option<Self>> {
        Self::load_binary(directory, generation, false)
    }

    pub(crate) fn build(catalogue: &Catalogue, low_memory: bool) -> Result<Self> {
        let (orders, facet_order, keywords, isbn_inputs) = if low_memory {
            catalogue.store.compact_browse(&catalogue.generation)?
        } else {
            catalogue
                .store
                .active_browse_and_facet(&catalogue.generation)?
        };
        Ok(Self {
            generation: catalogue.generation.clone(),
            active: orders.all,
            genres: catalogue.opds_genres()?,
            facets: catalogue.browser_facets()?,
            authors: catalogue.browser_browse(&json!({"kind":"author"}))?,
            series: catalogue.browser_browse(&json!({"kind":"series"}))?,
            languages: Some(orders.languages),
            facet_order: Some(facet_order),
            keywords: Some(keywords),
            isbn_inputs: Some(isbn_inputs),
        })
    }

    pub(crate) fn save(&self, directory: &Path) -> Result<()> {
        let languages = self
            .languages
            .as_ref()
            .ok_or("missing prepared language orders")?;
        let facet_order = self
            .facet_order
            .as_ref()
            .ok_or("missing prepared facet order")?;
        let keywords = self
            .keywords
            .as_ref()
            .ok_or("missing prepared keyword postings")?;
        let isbn_inputs = self
            .isbn_inputs
            .as_ref()
            .ok_or("missing prepared ISBN inputs")?;

        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(&[0u8; HEADER_LEN as usize])?;

        let main_digest = {
            let mut writer = Hashed(file.as_file_mut(), Sha256::new());
            {
                let mut out = BufWriter::with_capacity(65536, &mut writer);
                write_str(&mut out, &self.generation)?;
                write_active_orders(&mut out, &self.active)?;
                write_string_slice(&mut out, &self.genres)?;
                write_string_slice(&mut out, &self.facets.0)?;
                write_string_slice(&mut out, &self.facets.1)?;
                write_bytes(&mut out, &serde_json::to_vec(&self.authors)?)?;
                write_bytes(&mut out, &serde_json::to_vec(&self.series)?)?;
                write_language_orders(&mut out, languages)?;
                write_facet_order(&mut out, facet_order)?;
                write_keywords(&mut out, keywords)?;
                out.flush()?;
            }
            writer.1.finalize()
        };
        let isbn_offset = file.stream_position()?;
        let isbn_digest = {
            let mut writer = Hashed(file.as_file_mut(), Sha256::new());
            {
                let mut out = BufWriter::with_capacity(65536, &mut writer);
                write_isbn_inputs(&mut out, isbn_inputs)?;
                out.flush()?;
            }
            writer.1.finalize()
        };

        file.rewind()?;
        file.write_all(MAGIC)?;
        file.write_all(&main_digest)?;
        file.write_all(&isbn_digest)?;
        file.write_all(&isbn_offset.to_le_bytes())?;
        file.as_file().sync_all()?;
        file.persist(directory.join(FILE))?;
        let _ = std::fs::remove_file(directory.join(LEGACY_FILE));
        let _ = std::fs::remove_file(directory.join("browser-catalogue-v2.bin"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn browse_fixture() -> Value {
        serde_json::json!({
            "generation":"current","active":{"combined":[1,2],"by_source":{}},
            "genres":["sf"],"facets":[["fb2"],["ru"]],"authors": ["Автор"],"series": [],
            "languages":{"exact":{},"prefixes":{}},
            "facet_order":{"rows":[1,2],"physical_copies":[[2,1]],"ties":[[0,2]],"merged_copies":[[2,1]]},
            "keywords":{"мир":[1,2]},"isbn_inputs":{"books":"test","locations":[["a","b","c"]]}
        })
    }

    #[test]
    fn legacy_cache_without_current_version_is_a_quiet_miss() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let json = serde_json::to_vec(&browse_fixture())?;
        let mut bytes = Sha256::digest(&json).to_vec();
        bytes.extend_from_slice(&json);
        std::fs::write(dir.path().join(LEGACY_FILE), bytes)?;
        for low_memory in [false, true] {
            assert!(PreparedBrowse::load(dir.path(), "current", low_memory)?.is_none());
        }
        assert!(PreparedBrowse::reload(dir.path(), "current")?.is_none());
        Ok(())
    }

    #[test]
    fn browse_cache_round_trip_and_wake_preserve_integrity() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut value = browse_fixture();
        value["series"] = serde_json::json!(["Я".repeat(80000)]);
        let cache: PreparedBrowse = serde_json::from_value(value.clone())?;
        std::fs::write(dir.path().join(LEGACY_FILE), b"legacy")?;
        cache.save(dir.path())?;
        assert!(!dir.path().join(LEGACY_FILE).exists());
        let path = dir.path().join(FILE);
        let mut bytes = std::fs::read(&path)?;
        assert_eq!(&bytes[..4], MAGIC);
        for low_memory in [false, true] {
            let loaded: PreparedBrowse =
                PreparedBrowse::load(dir.path(), "current", low_memory)?.unwrap();
            assert_eq!(serde_json::to_value(loaded)?, value);
        }
        let reloaded = PreparedBrowse::reload(dir.path(), "current")?.unwrap();
        assert!(reloaded.isbn_inputs.is_none());
        assert_eq!(reloaded.active.ids(""), [1, 2]);
        assert_eq!(reloaded.series, value["series"]);
        assert!(PreparedBrowse::reload(dir.path(), "old")?.is_none());
        // Corrupt main section digest -> fails both load and reload
        bytes[8] ^= 1;
        std::fs::write(&path, &bytes)?;
        assert!(PreparedBrowse::reload(dir.path(), "current").is_err());
        assert!(PreparedBrowse::load(dir.path(), "current", false).is_err());
        // Corrupt only ISBN digest -> reload skips ISBN and succeeds, full load detects corruption
        bytes[8] ^= 1;
        bytes[40] ^= 1;
        std::fs::write(&path, &bytes)?;
        assert!(PreparedBrowse::reload(dir.path(), "current")?.is_some());
        assert!(PreparedBrowse::load(dir.path(), "current", false).is_err());
        // Truncated header -> error
        std::fs::write(&path, &bytes[..12])?;
        assert!(PreparedBrowse::reload(dir.path(), "current").is_err());
        Ok(())
    }

    #[test]
    fn facet_order_uses_the_best_matching_copy_and_its_first_matching_id() {
        let order = FacetOrder {
            rows: vec![8, 1, 2, 3, 4, 5, 9],
            physical_copies: vec![vec![4, 1], vec![5, 9]],
            ties: vec![[1, 6]],
            merged_copies: Some(vec![vec![4, 1, 5, 9]]),
        };
        let select = |ids: &[u32]| {
            order.select(
                Some(SelectedBooks::Ids(HashSet::from_iter(ids.iter().copied()))),
                false,
            )
        };
        assert_eq!(select(&[8, 1, 2, 3, 4, 5, 9]), [8, 4, 2, 3, 5]);
        assert_eq!(select(&[2, 4, 9]), [2, 4, 9]);
        assert_eq!(select(&[1, 2, 5]), [1, 2, 5]);
        assert_eq!(order.select(None, true), [8, 4, 2, 3]);
    }
}
