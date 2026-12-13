use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

use indexmap::IndexSet;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Result, jemba_identity::snapshot};

#[derive(Clone, Deserialize, Serialize)]
pub struct LabelOrder {
    // The label list retains insertion order for predicates that iterate the index.
    labels: Labels,
    runs: Vec<Vec<u32>>,
    #[serde(skip)]
    utf16_ordered: OnceLock<bool>,
    #[serde(skip)]
    insertion_order: OnceLock<bool>,
}

// Keep the persisted sequence of (id, label) pairs unchanged. Decode directly
// into a UTF-8 pool instead of retaining a heap allocation per catalogue name.
#[derive(Clone, Default)]
pub(crate) struct Labels {
    text: String,
    entries: Vec<(u32, u32)>,
}

impl Labels {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn push(&mut self, id: u32, label: &str) -> Result<()> {
        self.text.push_str(label);
        self.entries.push((id, self.text.len().try_into()?));
        Ok(())
    }

    fn pack(rows: Vec<(u32, String)>) -> Result<Self> {
        let mut labels = Self {
            text: String::with_capacity(rows.iter().map(|(_, label)| label.len()).sum()),
            entries: Vec::with_capacity(rows.len()),
        };
        for (id, label) in rows {
            labels.push(id, &label)?;
        }
        Ok(labels)
    }

    fn get(&self, index: usize) -> Option<(u32, &str)> {
        let &(id, end) = self.entries.get(index)?;
        let start = if index == 0 {
            0
        } else {
            self.entries[index - 1].1
        };
        Some((id, &self.text[start as usize..end as usize]))
    }

    fn iter(&self) -> impl Iterator<Item = (u32, &str)> {
        let mut start = 0;
        self.entries.iter().map(move |&(id, end)| {
            let label = &self.text[start..end as usize];
            start = end as usize;
            (id, label)
        })
    }
}

impl Serialize for Labels {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for Labels {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Labels;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("catalogue labels")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Labels, A::Error> {
                #[derive(Deserialize)]
                struct Label<'a>(u32, #[serde(borrow)] std::borrow::Cow<'a, str>);
                let mut labels = Labels::default();
                while let Some(Label(id, label)) = seq.next_element()? {
                    labels.push(id, &label).map_err(serde::de::Error::custom)?;
                }
                labels.text.shrink_to_fit();
                labels.entries.shrink_to_fit();
                Ok(labels)
            }
        }
        deserializer.deserialize_seq(Visitor)
    }
}

/// A bounded directory of comparison points in the saved order. The application
/// compares these labels with the same ICU collation as its legacy range search.
#[derive(Serialize)]
pub struct NameRunDirectory {
    length: usize,
    pivots: Vec<(usize, String)>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum NameSelection {
    All,
    Windows {
        ranges: Vec<Vec<[usize; 2]>>,
    },
    Contains {
        text: String,
        #[serde(default)]
        symbol: bool,
    },
}

#[derive(Deserialize)]
pub struct SuggestionWindows {
    exact: Vec<[usize; 2]>,
    prefix: Option<Vec<[usize; 2]>>,
}

const NAME_PAGE: usize = 128;
const ORDINARY_INITIALS: &str = "абвгдеёжзийклмнопрстуфхцчшщъыьэюяabcdefghijklmnopqrstuvwxyz";

impl LabelOrder {
    pub(crate) fn sorted(labels: Labels) -> Result<Self> {
        let indices = (0..u32::try_from(labels.entries.len())?).collect();
        Ok(Self {
            labels,
            runs: vec![indices],
            utf16_ordered: OnceLock::new(),
            insertion_order: OnceLock::new(),
        })
    }

    pub(crate) fn directory(&self) -> Result<Vec<NameRunDirectory>> {
        self.runs
            .iter()
            .map(|run| {
                let mut pivots = Vec::new();
                let mut intervals = vec![(0, run.len())];
                while let Some((left, right)) = intervals.pop() {
                    if right - left <= NAME_PAGE {
                        continue;
                    }
                    let middle = left + (right - left) / 2;
                    pivots.push((middle, self.label(run[middle])?.1.to_owned()));
                    intervals.push((middle + 1, right));
                    intervals.push((left, middle));
                }
                Ok(NameRunDirectory {
                    length: run.len(),
                    pivots,
                })
            })
            .collect()
    }

    fn label(&self, position: u32) -> Result<(u32, &str)> {
        self.labels
            .get(position as usize)
            .ok_or_else(|| "invalid name index position".into())
    }

    pub(crate) fn visit_in_order(
        &self,
        prefix: Option<&str>,
        visit: impl FnMut((u32, &str)) -> Result<()>,
    ) -> Result<()> {
        // Legacy indexes may use a permutation even for a single sorted run.
        // Pagination of name lists follows insertion order, including ties.
        if let Some(prefix) = prefix
            && *self.insertion_order.get_or_init(|| matches!(&self.runs[..], [run]
                if run.len() == self.labels.entries.len() && run.iter().copied().eq(0..run.len() as u32)))
        {
            return self.visit_prefix(prefix, visit);
        }
        self.visit_selected(NameSelection::All, visit)
    }

    pub(crate) fn visit_prefix(
        &self,
        prefix: &str,
        mut visit: impl FnMut((u32, &str)) -> Result<()>,
    ) -> Result<()> {
        if let Some(run) = self.native_run() {
            for &position in self.prefix_run(run, prefix)? {
                let row = self.label(position)?;
                if !row.1.starts_with(prefix) {
                    break;
                }
                visit(row)?;
            }
            return Ok(());
        }
        // Compatibility indexes can contain overlapping runs sorted with ICU collation.
        self.labels
            .iter()
            .filter(|(_, label)| label.starts_with(prefix))
            .try_for_each(visit)
    }

    fn native_run(&self) -> Option<&[u32]> {
        let [run] = self.runs.as_slice() else {
            return None;
        };
        self.utf16_ordered
            .get_or_init(|| {
                run.is_sorted_by(|left, right| {
                    self.label(*left)
                        .ok()
                        .zip(self.label(*right).ok())
                        .is_some_and(|((_, left), (_, right))| {
                            left.encode_utf16().cmp(right.encode_utf16()).is_le()
                        })
                })
            })
            .then_some(run.as_slice())
    }

    fn prefix_run<'a>(&self, run: &'a [u32], prefix: &str) -> Result<&'a [u32]> {
        let (mut start, mut end) = (0, run.len());
        while start < end {
            let middle = start + (end - start) / 2;
            let (_, label) = self.label(run[middle])?;
            if label.encode_utf16().cmp(prefix.encode_utf16()).is_lt() {
                start = middle + 1;
            } else {
                end = middle;
            }
        }
        Ok(&run[start..])
    }

    pub(crate) fn browser_samples(
        &self,
        keys: &[String],
        prefix: bool,
        limit: usize,
    ) -> Result<(Vec<u32>, bool)> {
        let Some(run) = self.native_run() else {
            return Ok((Vec::new(), true));
        };
        let mut ids = IndexSet::new();
        for key in keys {
            for &position in self.prefix_run(run, key)? {
                let (id, label) = self.label(position)?;
                if label != key {
                    break;
                }
                ids.insert(id);
                if ids.len() > limit {
                    return Ok((ids.into_iter().take(limit).collect(), true));
                }
            }
        }
        if prefix {
            for key in keys {
                for &position in self.prefix_run(run, key)? {
                    let (id, label) = self.label(position)?;
                    if !label.starts_with(key) {
                        break;
                    }
                    ids.insert(id);
                    if ids.len() > limit {
                        return Ok((ids.into_iter().take(limit).collect(), true));
                    }
                }
            }
        }
        Ok((ids.into_iter().collect(), false))
    }

    pub(crate) fn slices(&self, windows: Vec<[usize; 3]>) -> Result<Vec<Vec<String>>> {
        if windows.len() > 32 {
            return Err("too many name label slices".into());
        }
        windows
            .into_iter()
            .map(|[run, start, end]| {
                let labels = self
                    .runs
                    .get(run)
                    .and_then(|row| row.get(start..end))
                    .ok_or("invalid name label slice")?;
                if labels.len() > NAME_PAGE {
                    return Err("name label slice is too wide".into());
                }
                labels
                    .iter()
                    .map(|&position| Ok(self.label(position)?.1.to_owned()))
                    .collect()
            })
            .collect()
    }

    pub(crate) fn select(&self, selection: NameSelection) -> Result<Vec<u32>> {
        let mut ids = Vec::with_capacity(if matches!(selection, NameSelection::All) {
            self.labels.entries.len()
        } else {
            0
        });
        self.visit_selected(selection, |(id, _)| {
            ids.push(id);
            Ok(())
        })?;
        Ok(ids)
    }

    pub(crate) fn visit_selected(
        &self,
        selection: NameSelection,
        mut visit: impl FnMut((u32, &str)) -> Result<()>,
    ) -> Result<()> {
        match selection {
            NameSelection::All => self.labels.iter().try_for_each(visit),
            NameSelection::Contains { text, symbol } => self
                .labels
                .iter()
                .filter(|(_, label)| {
                    *label != "?"
                        && (!symbol
                            || label
                                .chars()
                                .next()
                                .is_some_and(|ch| !ORDINARY_INITIALS.contains(ch)))
                        && label.contains(&text)
                })
                .try_for_each(visit),
            NameSelection::Windows { ranges } => {
                let mut seen = HashSet::new();
                for range in ranges {
                    if range.len() != self.runs.len() {
                        return Err("name run count differs".into());
                    }
                    let mut groups: Vec<Vec<(u32, &str)>> = Vec::with_capacity(range.len());
                    let mut largest = 0;
                    for (run, [start, end]) in self.runs.iter().zip(range) {
                        if start > run.len() || end > run.len() {
                            return Err("invalid name range".into());
                        }
                        let mut group = Vec::new();
                        let mut unique = HashSet::new();
                        for &position in &run[start..end.max(start)] {
                            let row = self.label(position)?;
                            if unique.insert(row.0) {
                                group.push(row);
                            }
                        }
                        if !groups.is_empty() && group.len() > groups[largest].len() {
                            largest = groups.len();
                        }
                        groups.push(group);
                    }
                    // The legacy merge starts with the largest run, with first run on ties.
                    for group in groups.get(largest).into_iter().chain(
                        groups
                            .iter()
                            .enumerate()
                            .filter_map(|(index, group)| (index != largest).then_some(group)),
                    ) {
                        for row in group.iter().copied().filter(|row| seen.insert(row.0)) {
                            visit(row)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    pub(crate) fn suggestions(
        &self,
        queries: Vec<SuggestionWindows>,
        limit: usize,
    ) -> Result<Option<(Vec<u32>, bool)>> {
        // Multiple legacy runs need ICU comparisons to interleave equal-range labels.
        let [run] = self.runs.as_slice() else {
            return Ok(None);
        };
        let mut ids = IndexSet::new();
        let mut limited = false;
        for query in queries {
            let (exact, truncated) = self.suggestion_range(run, &query.exact, limit)?;
            ids.extend(exact);
            limited |= truncated;
            if let Some(prefix) = query.prefix {
                let (matches, truncated) = self.suggestion_range(run, &prefix, limit)?;
                limited |= truncated;
                for id in matches {
                    if ids.len() < limit {
                        ids.insert(id);
                    } else {
                        limited = true;
                    }
                }
            }
        }
        Ok(Some((
            ids.iter().copied().take(limit).collect(),
            limited || ids.len() > limit,
        )))
    }

    fn suggestion_range(
        &self,
        run: &[u32],
        windows: &[[usize; 2]],
        limit: usize,
    ) -> Result<(IndexSet<u32>, bool)> {
        let &[[start, end]] = windows else {
            return Err("name run count differs".into());
        };
        let window = run.get(start..end.max(start)).ok_or("invalid name range")?;
        let mut ids = IndexSet::with_capacity(limit);
        let mut positions = window.iter();
        for _ in 0..limit * 4 + 128 {
            if ids.len() == limit {
                break;
            }
            let Some(&position) = positions.next() else {
                break;
            };
            ids.insert(self.label(position)?.0);
        }
        Ok((ids, !positions.as_slice().is_empty()))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Dump {
    hash: Vec<(String, u32)>,
    sorted: Vec<Vec<String>>,
    del_count: usize,
}

pub(crate) fn load_order(table: &Path) -> Result<LabelOrder> {
    let schema = snapshot(&table.join("meta.0"))?.ok_or("missing name index schema")?;
    let schema: serde_json::Value = serde_json::from_slice(&schema)?;
    let index = &schema["index"][0];
    if index["field"] != "value"
        || index["type"] != "string"
        || index["unique"] != true
        || index["fileName"] != "index1"
        || index["depth"] != 1_000_000
    {
        return Err("unsupported name index schema".into());
    }
    let dump = snapshot(&table.join("index1.0"))?.ok_or("missing name index")?;
    let Dump {
        hash,
        mut sorted,
        mut del_count,
    } = serde_json::from_slice(&dump)?;
    let values: HashMap<_, _> = hash.iter().map(|(key, id)| (key.as_str(), *id)).collect();
    if values.len() != hash.len() {
        return Err("duplicate name index key".into());
    }
    let mut removed = HashSet::new();
    if let Some(data) = snapshot(&table.join("index1.1"))? {
        for (value, id, add) in serde_json::from_slice::<Vec<(String, u32, u8)>>(&data)? {
            match add {
                1 if values.get(value.as_str()) == Some(&id) && !removed.contains(&id) => (),
                0 => {
                    if values.get(value.as_str()) == Some(&id) && removed.insert(id) {
                        del_count += 1;
                    }
                    if del_count > sorted.first().map_or(0, Vec::len) / 4 {
                        for run in &mut sorted {
                            run.retain(|key| {
                                values
                                    .get(key.as_str())
                                    .is_some_and(|id| !removed.contains(id))
                            });
                        }
                        sorted.retain(|run| !run.is_empty());
                        if sorted.is_empty() {
                            sorted.push(Vec::new());
                        } else {
                            sorted.sort_by_key(|run| Reverse(run.len()));
                        }
                        del_count = 0;
                    }
                }
                _ => return Err("name index has unpublished additions".into()),
            }
        }
    }
    let labels: Vec<_> = hash
        .into_iter()
        .filter_map(|(value, id)| (!removed.contains(&id)).then_some((id, value)))
        .collect();
    let positions: HashMap<_, _> = labels
        .iter()
        .enumerate()
        .map(|(offset, (_, value))| (value.as_str(), offset as u32))
        .collect();
    let runs: Vec<Vec<u32>> = sorted
        .iter()
        .map(|run| {
            run.iter()
                .filter_map(|value| positions.get(value.as_str()).copied())
                .collect()
        })
        .collect();
    if runs.iter().flatten().copied().collect::<HashSet<_>>().len() != labels.len() {
        return Err("name index runs are incomplete".into());
    }
    Ok(LabelOrder {
        labels: Labels::pack(labels)?,
        runs,
        utf16_ordered: OnceLock::new(),
        insertion_order: OnceLock::new(),
    })
}
