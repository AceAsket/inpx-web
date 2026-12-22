use std::cmp::{Ordering, Reverse};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;

use indexmap::IndexSet;
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeSeq};

use crate::{Result, jemba_identity::snapshot};

const BINARY_MAGIC: &[u8; 4] = b"LKO2";
const FLAG_IDENTITY: u8 = 1 << 0;
const FLAG_UTF16_SORTED: u8 = 1 << 1;

/// Compare two UTF-8 strings in exact UTF-16 code unit order without encoding.
///
/// In valid UTF-8, byte order matches UTF-16 code unit order everywhere except
/// that 3-byte scalars in `U+E000..=U+FFFF` (leading bytes `0xEE..=0xEF`) sort
/// *after* 4-byte supplementary scalars `U+10000..=U+10FFFF` (leading bytes
/// `0xF0..=0xF4`, UTF-16 lead surrogates `0xD800..=0xDBFF`).
#[inline]
pub(crate) fn cmp_utf16(a: &str, b: &str) -> Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let mut i = 0;
    let len = ab.len().min(bb.len());
    while i + 8 <= len && ab[i..i + 8] == bb[i..i + 8] {
        i += 8;
    }
    while i < len && ab[i] == bb[i] {
        i += 1;
    }
    if i == len {
        return ab.len().cmp(&bb.len());
    }
    let (x, y) = (ab[i], bb[i]);
    if (0xEE..=0xEF).contains(&x) && y >= 0xF0 {
        Ordering::Greater
    } else if x >= 0xF0 && (0xEE..=0xEF).contains(&y) {
        Ordering::Less
    } else {
        x.cmp(&y)
    }
}

#[derive(Clone)]
enum Runs {
    /// Native catalog order: single run `[0, 1, ..., len - 1]`.
    Identity { len: u32, utf16_sorted: bool },
    /// Legacy / custom permutation or multi-run ICU order.
    Explicit(Vec<Vec<u32>>),
}

struct IdentityRun(u32);

impl Serialize for IdentityRun {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0 as usize))?;
        for i in 0..self.0 {
            seq.serialize_element(&i)?;
        }
        seq.end()
    }
}

impl Serialize for Runs {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Identity { len, .. } => {
                let mut seq = serializer.serialize_seq(Some(1))?;
                seq.serialize_element(&IdentityRun(*len))?;
                seq.end()
            }
            Self::Explicit(runs) => runs.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Runs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        Ok(Self::Explicit(Vec::<Vec<u32>>::deserialize(deserializer)?))
    }
}

#[derive(Clone, Copy)]
enum RunRef<'a> {
    Identity(usize),
    Explicit(&'a [u32]),
}

impl<'a> RunRef<'a> {
    fn len(self) -> usize {
        match self {
            Self::Identity(len) => len,
            Self::Explicit(slice) => slice.len(),
        }
    }

    fn get(self, index: usize) -> Option<u32> {
        match self {
            Self::Identity(len) => (index < len).then_some(index as u32),
            Self::Explicit(slice) => slice.get(index).copied(),
        }
    }

    fn slice(self, start: usize, end: usize) -> Option<RunSlice<'a>> {
        if start > end || end > self.len() {
            return None;
        }
        Some(match self {
            Self::Identity(_) => RunSlice::Identity(start as u32..end as u32),
            Self::Explicit(slice) => RunSlice::Explicit(slice[start..end].iter()),
        })
    }
}

enum RunSlice<'a> {
    Identity(std::ops::Range<u32>),
    Explicit(std::slice::Iter<'a, u32>),
}

impl RunSlice<'_> {
    fn is_empty(&self) -> bool {
        match self {
            Self::Identity(range) => range.is_empty(),
            Self::Explicit(iter) => iter.as_slice().is_empty(),
        }
    }
}

impl Iterator for RunSlice<'_> {
    type Item = u32;
    fn next(&mut self) -> Option<u32> {
        match self {
            Self::Identity(range) => range.next(),
            Self::Explicit(iter) => iter.next().copied(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct LabelOrder {
    // The label list retains insertion order for predicates that iterate the index.
    labels: Labels,
    runs: Runs,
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

    fn is_utf16_sorted(&self) -> bool {
        let mut prev: Option<&str> = None;
        for (_, label) in self.iter() {
            if let Some(p) = prev
                && cmp_utf16(p, label).is_gt()
            {
                return false;
            }
            prev = Some(label);
        }
        true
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
    pub(crate) fn into_labels(self) -> Labels {
        self.labels
    }

    pub(crate) fn sorted(labels: Labels) -> Result<Self> {
        let len = u32::try_from(labels.entries.len())?;
        let utf16_sorted = labels.is_utf16_sorted();
        Ok(Self {
            labels,
            runs: Runs::Identity { len, utf16_sorted },
            utf16_ordered: OnceLock::new(),
            insertion_order: OnceLock::new(),
        })
    }

    pub(crate) fn encode_binary_len(&self) -> Result<usize> {
        let base = 4usize
            .checked_add(1)
            .and_then(|v| v.checked_add(4))
            .and_then(|v| v.checked_add(4))
            .and_then(|v| v.checked_add(self.labels.text.len()))
            .and_then(|v| v.checked_add(self.labels.entries.len().checked_mul(8)?))
            .ok_or("label order binary size overflow")?;
        match &self.runs {
            Runs::Identity { .. } => Ok(base),
            Runs::Explicit(runs) => {
                let mut total = base
                    .checked_add(4)
                    .ok_or("label order binary size overflow")?;
                for run in runs {
                    total = total
                        .checked_add(4)
                        .and_then(|v| v.checked_add(run.len().checked_mul(4)?))
                        .ok_or("label order binary size overflow")?;
                }
                Ok(total)
            }
        }
    }

    pub(crate) fn encode_binary(&self, out: &mut impl Write) -> Result<()> {
        let flags = match self.runs {
            Runs::Identity { utf16_sorted, .. } => {
                FLAG_IDENTITY | if utf16_sorted { FLAG_UTF16_SORTED } else { 0 }
            }
            Runs::Explicit(_) => 0,
        };
        out.write_all(BINARY_MAGIC)?;
        out.write_all(&[flags])?;
        out.write_all(&u32::try_from(self.labels.entries.len())?.to_le_bytes())?;
        out.write_all(&u32::try_from(self.labels.text.len())?.to_le_bytes())?;
        out.write_all(self.labels.text.as_bytes())?;
        let mut chunk = [0u8; 8 * 2048];
        for part in self.labels.entries.chunks(2048) {
            let mut offset = 0;
            for &(id, end) in part {
                chunk[offset..offset + 4].copy_from_slice(&id.to_le_bytes());
                chunk[offset + 4..offset + 8].copy_from_slice(&end.to_le_bytes());
                offset += 8;
            }
            out.write_all(&chunk[..offset])?;
        }
        if let Runs::Explicit(runs) = &self.runs {
            out.write_all(&u32::try_from(runs.len())?.to_le_bytes())?;
            for run in runs {
                out.write_all(&u32::try_from(run.len())?.to_le_bytes())?;
                for part in run.chunks(4096) {
                    let mut offset = 0;
                    for &pos in part {
                        chunk[offset..offset + 4].copy_from_slice(&pos.to_le_bytes());
                        offset += 4;
                    }
                    out.write_all(&chunk[..offset])?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn decode_binary(bytes: &[u8]) -> Result<Self> {
        let (header, tail) = bytes
            .split_first_chunk::<13>()
            .ok_or("truncated binary label order")?;
        if &header[0..4] != BINARY_MAGIC {
            return Err("invalid binary label order magic".into());
        }
        let flags = header[4];
        if flags & !(FLAG_IDENTITY | FLAG_UTF16_SORTED) != 0 || flags == FLAG_UTF16_SORTED {
            return Err("invalid binary label order flags".into());
        }
        let entry_count = u32::from_le_bytes(header[5..9].try_into()?) as usize;
        let text_len = u32::from_le_bytes(header[9..13].try_into()?) as usize;
        let (text_bytes, tail) = tail
            .split_at_checked(text_len)
            .ok_or("truncated binary label order text")?;
        let text = std::str::from_utf8(text_bytes)?;
        let entry_bytes_len = entry_count
            .checked_mul(8)
            .ok_or("binary label order entry overflow")?;
        let (entry_bytes, mut tail) = tail
            .split_at_checked(entry_bytes_len)
            .ok_or("truncated binary label order entries")?;
        let mut entries = Vec::new();
        entries.try_reserve_exact(entry_count)?;
        let mut prev_end = 0u32;
        for pair in entry_bytes.as_chunks::<8>().0 {
            let id = u32::from_le_bytes(pair[0..4].try_into()?);
            let end = u32::from_le_bytes(pair[4..8].try_into()?);
            if end < prev_end || (end as usize) > text_len || !text.is_char_boundary(end as usize) {
                return Err("invalid binary label order entry offset".into());
            }
            prev_end = end;
            entries.push((id, end));
        }
        if prev_end as usize != text_len {
            return Err("unreferenced binary label order text".into());
        }
        let runs = if flags & FLAG_IDENTITY != 0 {
            if !tail.is_empty() {
                return Err("unexpected trailing bytes in binary label order".into());
            }
            Runs::Identity {
                len: u32::try_from(entry_count)?,
                utf16_sorted: flags & FLAG_UTF16_SORTED != 0,
            }
        } else {
            let (rc, rest) = tail
                .split_first_chunk::<4>()
                .ok_or("missing binary label order run count")?;
            tail = rest;
            let run_count = u32::from_le_bytes(*rc) as usize;
            if run_count > tail.len() / 4 {
                return Err("invalid binary label order run count".into());
            }
            let mut explicit = Vec::new();
            explicit.try_reserve_exact(run_count)?;
            for _ in 0..run_count {
                let (rl, rest) = tail
                    .split_first_chunk::<4>()
                    .ok_or("missing binary label order run length")?;
                let run_len = u32::from_le_bytes(*rl) as usize;
                let byte_len = run_len
                    .checked_mul(4)
                    .ok_or("binary label order run overflow")?;
                let (data, rest) = rest
                    .split_at_checked(byte_len)
                    .ok_or("truncated binary label order run")?;
                tail = rest;
                let mut run = Vec::new();
                run.try_reserve_exact(run_len)?;
                for &word in data.as_chunks::<4>().0 {
                    let position = u32::from_le_bytes(word);
                    if position as usize >= entry_count {
                        return Err("invalid binary label order position".into());
                    }
                    run.push(position);
                }
                explicit.push(run);
            }
            if !tail.is_empty() {
                return Err("unexpected trailing bytes in binary label order".into());
            }
            Runs::Explicit(explicit)
        };
        Ok(Self {
            labels: Labels {
                text: text.to_owned(),
                entries,
            },
            runs,
            utf16_ordered: OnceLock::new(),
            insertion_order: OnceLock::new(),
        })
    }

    fn run_count(&self) -> usize {
        match &self.runs {
            Runs::Identity { .. } => 1,
            Runs::Explicit(runs) => runs.len(),
        }
    }

    fn run_ref(&self, index: usize) -> Option<RunRef<'_>> {
        match &self.runs {
            Runs::Identity { len, .. } => (index == 0).then_some(RunRef::Identity(*len as usize)),
            Runs::Explicit(runs) => runs.get(index).map(|r| RunRef::Explicit(r.as_slice())),
        }
    }

    pub(crate) fn directory(&self) -> Result<Vec<NameRunDirectory>> {
        (0..self.run_count())
            .map(|i| {
                let run = self.run_ref(i).expect("valid run index");
                let mut pivots = Vec::new();
                let mut intervals = vec![(0, run.len())];
                while let Some((left, right)) = intervals.pop() {
                    if right - left <= NAME_PAGE {
                        continue;
                    }
                    let middle = left + (right - left) / 2;
                    let pos = run.get(middle).ok_or("invalid name index position")?;
                    pivots.push((middle, self.label(pos)?.1.to_owned()));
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
            && *self.insertion_order.get_or_init(|| match &self.runs {
                Runs::Identity { len, .. } => *len as usize == self.labels.entries.len(),
                Runs::Explicit(runs) => matches!(
                    runs.as_slice(),
                    [run] if run.len() == self.labels.entries.len()
                        && run.iter().copied().eq(0..run.len() as u32)
                ),
            })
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
            for position in self.prefix_run(run, prefix)? {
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

    fn native_run(&self) -> Option<RunRef<'_>> {
        match &self.runs {
            Runs::Identity { len, utf16_sorted } => {
                utf16_sorted.then_some(RunRef::Identity(*len as usize))
            }
            Runs::Explicit(runs) => {
                let [run] = runs.as_slice() else {
                    return None;
                };
                self.utf16_ordered
                    .get_or_init(|| {
                        run.is_sorted_by(|left, right| {
                            self.label(*left)
                                .ok()
                                .zip(self.label(*right).ok())
                                .is_some_and(|((_, left), (_, right))| {
                                    cmp_utf16(left, right).is_le()
                                })
                        })
                    })
                    .then_some(RunRef::Explicit(run.as_slice()))
            }
        }
    }

    fn prefix_run<'a>(&self, run: RunRef<'a>, prefix: &str) -> Result<RunSlice<'a>> {
        let (mut start, mut end) = (0, run.len());
        while start < end {
            let middle = start + (end - start) / 2;
            let pos = run.get(middle).ok_or("invalid name index position")?;
            let (_, label) = self.label(pos)?;
            if cmp_utf16(label, prefix).is_lt() {
                start = middle + 1;
            } else {
                end = middle;
            }
        }
        run.slice(start, run.len())
            .ok_or_else(|| "invalid name range".into())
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
            for position in self.prefix_run(run, key)? {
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
                for position in self.prefix_run(run, key)? {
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
                    .run_ref(run)
                    .and_then(|row| row.slice(start, end))
                    .ok_or("invalid name label slice")?;
                if end - start > NAME_PAGE {
                    return Err("name label slice is too wide".into());
                }
                labels
                    .map(|position| Ok(self.label(position)?.1.to_owned()))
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
                    if range.len() != self.run_count() {
                        return Err("name run count differs".into());
                    }
                    let mut groups: Vec<Vec<(u32, &str)>> = Vec::with_capacity(range.len());
                    let mut largest = 0;
                    for (run_idx, [start, end]) in range.into_iter().enumerate() {
                        let run = self.run_ref(run_idx).expect("valid run index");
                        let slice = run
                            .slice(start, end.max(start))
                            .ok_or("invalid name range")?;
                        let mut group = Vec::new();
                        let mut unique = HashSet::new();
                        for position in slice {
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
        if self.run_count() != 1 {
            return Ok(None);
        }
        let run = self.run_ref(0).expect("single run");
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
        run: RunRef<'_>,
        windows: &[[usize; 2]],
        limit: usize,
    ) -> Result<(IndexSet<u32>, bool)> {
        let &[[start, end]] = windows else {
            return Err("name run count differs".into());
        };
        let mut positions = run
            .slice(start, end.max(start))
            .ok_or("invalid name range")?;
        let mut ids = IndexSet::with_capacity(limit);
        for _ in 0..limit * 4 + 128 {
            if ids.len() == limit {
                break;
            }
            let Some(position) = positions.next() else {
                break;
            };
            ids.insert(self.label(position)?.0);
        }
        Ok((ids, !positions.is_empty()))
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
        runs: Runs::Explicit(runs),
        utf16_ordered: OnceLock::new(),
        insertion_order: OnceLock::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::{LabelOrder, Labels, cmp_utf16};

    #[test]
    fn binary_orders_preserve_json_and_reject_corrupt_runs() -> crate::Result<()> {
        let mut labels = Labels::default();
        labels.push(7, "А")?;
        labels.push(11, "Я")?;
        let expected = serde_json::json!({"labels":[[7,"А"],[11,"Я"]],"runs":[[0,1]]});
        for value in [
            LabelOrder::sorted(labels)?,
            serde_json::from_value(expected.clone())?,
        ] {
            let mut raw = Vec::new();
            value.encode_binary(&mut raw)?;
            assert_eq!(raw.len(), value.encode_binary_len()?);
            assert_eq!(
                serde_json::to_value(LabelOrder::decode_binary(&raw)?)?,
                expected
            );
            for i in 0..raw.len() {
                assert!(LabelOrder::decode_binary(&raw[..i]).is_err());
            }
            for (index, byte) in [(4, 128), (13, 255), (21, 1), (29, 2)] {
                let mut invalid = raw.clone();
                invalid[index] = byte;
                assert!(LabelOrder::decode_binary(&invalid).is_err());
            }
            if raw[4] == 0 {
                for pos in [33, 37, raw.len() - 4] {
                    let mut bad = raw.clone();
                    bad[pos..pos + 4].copy_from_slice(&u32::MAX.to_le_bytes());
                    assert!(LabelOrder::decode_binary(&bad).is_err());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn cmp_utf16_matches_encode_utf16_across_unicode_boundaries() {
        let samples = [
            "",
            "\u{0000}",
            "!",
            "A",
            "a",
            "\u{007F}",
            "\u{0080}",
            "А",
            "Я",
            "а",
            "ё",
            "я",
            "\u{07FF}",
            "\u{0800}",
            "\u{D7FF}",
            "\u{E000}",
            "\u{EFF0}",
            "\u{FFFD}",
            "\u{FFFF}",
            "\u{10000}",
            "\u{10001}",
            "\u{103FF}",
            "\u{10400}",
            "🐈",
            "🚀",
            "\u{10FFFF}",
            "имя\u{E000}",
            "имя\u{10000}",
            "имя 🚀 001",
            "имя 🐈 001",
            "имя\u{FFFF}a",
            "имя\u{10000}a",
        ];
        for a in samples {
            for b in samples {
                assert_eq!(
                    cmp_utf16(a, b),
                    a.encode_utf16().cmp(b.encode_utf16()),
                    "mismatch comparing {a:?} vs {b:?}"
                );
            }
        }
    }
}
