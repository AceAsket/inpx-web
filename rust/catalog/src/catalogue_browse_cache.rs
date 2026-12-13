use std::collections::{BTreeMap, HashMap, HashSet};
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

// The version covers ranking, physical copy selection and the directory responses.
pub(crate) const FILE: &str = "browser-catalogue-v1.cache";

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
    pub(crate) fn select(&self, selected: Option<SelectedBooks>, merge: bool) -> Vec<u32> {
        let copies = if merge {
            self.merged_copies
                .as_deref()
                .expect("prepared edition groups")
        } else {
            &self.physical_copies
        };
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

// Hash whole I/O buffers, never individual bytes from serde_json's reader.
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

impl<T: serde::de::DeserializeOwned> PreparedBrowse<T> {
    pub(crate) fn load(
        directory: &Path,
        generation: &str,
        low_memory: bool,
    ) -> Result<Option<Self>> {
        let mut file = match File::open(directory.join(FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut digest = [0; 32];
        file.read_exact(&mut digest)?;
        let saved: Self = if low_memory {
            let mut reader = Hashed(file, Sha256::new());
            let value = serde_json::from_reader(BufReader::with_capacity(65536, &mut reader))?;
            if reader.1.finalize()[..] != digest {
                return Err("Invalid catalogue cache checksum".into());
            }
            value
        } else {
            let mut json = Vec::with_capacity(file.metadata()?.len().saturating_sub(32) as usize);
            file.read_to_end(&mut json)?;
            if Sha256::digest(&json)[..] != digest {
                return Err("Invalid catalogue cache checksum".into());
            }
            serde_json::from_slice(&json)?
        };
        Ok((saved.generation == generation
            && saved.languages.is_some()
            && saved
                .facet_order
                .as_ref()
                .is_some_and(|order| order.merged_copies.is_some())
            && saved.keywords.is_some()
            && saved.isbn_inputs.is_some())
        .then_some(saved))
    }
}

impl PreparedBrowse {
    // The catalogue already retains the ISBN signature inputs across idle cycles.
    pub(crate) fn reload(directory: &Path, generation: &str) -> Result<Option<Self>> {
        let saved = PreparedBrowse::<serde::de::IgnoredAny>::load(directory, generation, true)?;
        Ok(saved.map(|v| Self {
            generation: v.generation,
            active: v.active,
            genres: v.genres,
            facets: v.facets,
            authors: v.authors,
            series: v.series,
            languages: v.languages,
            facet_order: v.facet_order,
            keywords: v.keywords,
            isbn_inputs: None,
        }))
    }

    pub(crate) fn build(catalogue: &Catalogue, low_memory: bool) -> Result<Self> {
        let (orders, facet_order, keywords, isbn_inputs) = if low_memory {
            catalogue.store.compact_browse(&catalogue.generation)?
        } else {
            let orders = catalogue
                .store
                .active_browser_orders(&catalogue.generation)?;
            let (facet_order, keywords, isbn_inputs) = catalogue
                .store
                .active_facet_order(&catalogue.generation, orders.all.ids("").len())?;
            (orders, facet_order, keywords, isbn_inputs)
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
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(&[0; 32])?;
        let mut writer = Hashed(file.as_file_mut(), Sha256::new());
        {
            let mut out = BufWriter::with_capacity(65536, &mut writer);
            serde_json::to_writer(&mut out, self)?;
            out.flush()?;
        }
        let digest = writer.1.finalize();
        file.rewind()?;
        file.write_all(&digest)?;
        file.as_file().sync_all()?;
        file.persist(directory.join(FILE))?;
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
            "genres":[],"facets":[[],[]],"authors": ["Автор"],"series": [],
            "languages":{"exact":{},"prefixes":{}},
            "facet_order":{"rows":[1,2],"physical_copies":[],"ties":[],"merged_copies":[]},
            "keywords":{},"isbn_inputs":{"books":"test","locations":[["a","b","c"]]}
        })
    }

    #[test]
    fn cache_without_isbn_inputs_is_a_quiet_miss() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut value = browse_fixture();
        value
            .as_object_mut()
            .unwrap()
            .remove("isbn_inputs")
            .unwrap();
        let json = serde_json::to_vec(&value)?;
        let mut bytes = Sha256::digest(&json).to_vec();
        bytes.extend_from_slice(&json);
        std::fs::write(dir.path().join(FILE), bytes)?;
        for low_memory in [false, true] {
            assert!(
                PreparedBrowse::<IsbnInputs>::load(dir.path(), "current", low_memory)?.is_none()
            );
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
        cache.save(dir.path())?;
        let path = dir.path().join(FILE);
        let mut bytes = std::fs::read(&path)?;
        assert_eq!(&bytes[..32], &Sha256::digest(&bytes[32..])[..]);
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
        bytes[0] ^= 1;
        std::fs::write(&path, &bytes)?;
        assert!(PreparedBrowse::reload(dir.path(), "current").is_err());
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
