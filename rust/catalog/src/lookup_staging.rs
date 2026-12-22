use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, Write};
use std::path::Path;

use serde::{Deserialize, Deserializer, Serializer, ser::SerializeSeq};

use crate::Result;
use crate::framed_protocol::header;
use crate::lookup::{Posting, Table, build_lookup_with_cache};
use crate::lookup_order::cmp_utf16;

const MAGIC: &[u8; 4] = b"LKP1";
const LABELS_MAGIC: &[u8; 4] = b"LBL1";
const ROW_HEADER: usize = 24;
const BUCKET_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) struct StagedPosting<'a> {
    pub id: usize,
    pub label: &'a str,
    pub name: &'a str,
    pub active: u32,
    pub deleted: u32,
    pub books: &'a [u32],
}

pub(crate) fn write_table<'a>(
    directory: &Path,
    name: &str,
    binary_labels: bool,
    rows: impl ExactSizeIterator<Item = StagedPosting<'a>>,
) -> Result<()> {
    write_stream(directory, name, rows.len(), binary_labels, |emit| {
        for row in rows {
            emit(row)?;
        }
        Ok(())
    })
}

pub(crate) fn write_stream(
    directory: &Path,
    name: &str,
    count: usize,
    binary_labels: bool,
    produce: impl FnOnce(&mut dyn FnMut(StagedPosting<'_>) -> Result<()>) -> Result<()>,
) -> Result<()> {
    let mut packed = BufWriter::with_capacity(128 * 1024, File::create_new(directory.join(name))?);
    packed.write_all(MAGIC)?;
    packed.write_all(&u32::try_from(count)?.to_le_bytes())?;
    let mut labels = BufWriter::with_capacity(
        128 * 1024,
        File::create_new(directory.join(format!("{name}.labels")))?,
    );
    let mut written = 0;
    if binary_labels {
        labels.write_all(LABELS_MAGIC)?;
        labels.write_all(&u32::try_from(count)?.to_le_bytes())?;
        produce(&mut |row| {
            let lengths = [
                u32::try_from(row.id)?,
                u32::try_from(row.label.len())?,
                u32::try_from(row.name.len())?,
                u32::try_from(row.books.len())?,
                row.active,
                row.deleted,
            ];
            for value in lengths {
                packed.write_all(&value.to_le_bytes())?;
            }
            packed.write_all(row.label.as_bytes())?;
            packed.write_all(row.name.as_bytes())?;
            for book in row.books {
                packed.write_all(&book.to_le_bytes())?;
            }
            labels.write_all(&lengths[1].to_le_bytes())?;
            labels.write_all(row.label.as_bytes())?;
            written += 1;
            Ok(())
        })?;
    } else {
        let mut json = serde_json::Serializer::new(&mut labels);
        let mut sequence = json.serialize_seq(Some(count))?;
        produce(&mut |row| {
            let lengths = [
                u32::try_from(row.id)?,
                u32::try_from(row.label.len())?,
                u32::try_from(row.name.len())?,
                u32::try_from(row.books.len())?,
                row.active,
                row.deleted,
            ];
            for value in lengths {
                packed.write_all(&value.to_le_bytes())?;
            }
            packed.write_all(row.label.as_bytes())?;
            packed.write_all(row.name.as_bytes())?;
            for book in row.books {
                packed.write_all(&book.to_le_bytes())?;
            }
            sequence.serialize_element(row.label)?;
            written += 1;
            Ok(())
        })?;
        sequence.end()?;
    }
    if written != count {
        return Err("incomplete staged posting table".into());
    }
    labels.flush()?;
    packed.flush()?;
    Ok(())
}

struct PackedRow<'a> {
    id: u32,
    label: &'a [u8],
    name: &'a [u8],
    books: &'a [u8],
    active: u32,
    deleted: u32,
}

fn split_row(data: &[u8]) -> Result<(PackedRow<'_>, &[u8])> {
    let (metadata, tail) = data
        .split_first_chunk::<ROW_HEADER>()
        .ok_or("missing staged lookup row")?;
    let fields = metadata.as_chunks::<4>().0;
    let [id, label_len, name_len, book_count, active, deleted]: [u32; 6] =
        std::array::from_fn(|index| u32::from_le_bytes(fields[index]));
    let (label, tail) = tail
        .split_at_checked(label_len as usize)
        .ok_or("invalid staged lookup label length")?;
    let (name, tail) = tail
        .split_at_checked(name_len as usize)
        .ok_or("invalid staged lookup name length")?;
    let book_bytes = (book_count as usize)
        .checked_mul(4)
        .ok_or("staged lookup book count is too large")?;
    let (books, tail) = tail
        .split_at_checked(book_bytes)
        .ok_or("invalid staged lookup book count")?;
    Ok((
        PackedRow {
            id,
            label,
            name,
            books,
            active,
            deleted,
        },
        tail,
    ))
}

fn build_posting(table: Table, row: PackedRow<'_>, omitted: &[u8], rank: u32) -> Result<Posting> {
    let label = std::str::from_utf8(row.label)?.to_owned();
    let word = table == Table::Word;
    let ordinal = (rank - 1) as usize;
    let omit = omitted
        .get(ordinal / 8)
        .is_some_and(|mask| mask & (1 << (ordinal % 8)) != 0);
    Ok(Posting {
        table,
        id: if word { row.id } else { rank },
        name: if word {
            label.clone()
        } else {
            std::str::from_utf8(row.name)?.to_owned()
        },
        value: Some(label),
        count: row.active,
        deleted: (!word).then_some(row.deleted),
        omit_from_book_map: omit,
        book_ids: row
            .books
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect(),
    })
}

fn read_order_and_omitted(
    table: Table,
    length: usize,
    input: &mut impl Read,
) -> Result<(Vec<u32>, Vec<u8>)> {
    // The order uses zero-based ordinals, in the application's stable locale order.
    let mut seen = vec![0u8; length.div_ceil(8)];
    let mut positions = Vec::with_capacity(length);
    let mut chunk = [0u8; 4 * 4096];
    let mut remaining = length;
    while remaining > 0 {
        let take = remaining.min(4096);
        let bytes = &mut chunk[..take * 4];
        input.read_exact(bytes)?;
        for &word in bytes.as_chunks::<4>().0 {
            let position = u32::from_le_bytes(word);
            let idx = position as usize;
            if idx >= length {
                return Err("invalid staged lookup ordinal".into());
            }
            let mask = 1u8 << (idx & 7);
            let slot = &mut seen[idx >> 3];
            if *slot & mask != 0 {
                return Err("duplicate staged lookup ordinal".into());
            }
            *slot |= mask;
            positions.push(position);
        }
        remaining -= take;
    }
    drop(seen);
    let mut omitted = vec![
        0;
        if table == Table::Series {
            length.div_ceil(8)
        } else {
            0
        }
    ];
    input.read_exact(&mut omitted)?;
    Ok((positions, omitted))
}

enum OrderedTable {
    InMemory {
        table: Table,
        data: Vec<u8>,
        offsets: Vec<usize>,
        positions: std::vec::IntoIter<u32>,
        omitted: Vec<u8>,
        rank: u32,
    },
    Bucketed {
        table: Table,
        buckets: std::vec::IntoIter<(u32, usize, File)>,
        current_data: Vec<u8>,
        current_offsets: Vec<usize>,
        current_pos: usize,
        omitted: Vec<u8>,
        rank: u32,
    },
}

impl OrderedTable {
    fn open(
        directory: &Path,
        table: Table,
        count: u32,
        low_memory: bool,
        input: &mut impl Read,
    ) -> Result<Self> {
        Self::open_with_threshold(
            directory,
            table,
            count,
            low_memory,
            BUCKET_THRESHOLD_BYTES,
            input,
        )
    }

    fn open_with_threshold(
        directory: &Path,
        table: Table,
        count: u32,
        low_memory: bool,
        bucket_threshold: u64,
        input: &mut impl Read,
    ) -> Result<Self> {
        let path = directory.join(table.name());
        let file_len = fs::metadata(&path)?.len();
        let length = count as usize;
        if low_memory && length > 0 && file_len > bucket_threshold {
            return Self::open_bucketed(directory, &path, file_len, table, count, input);
        }
        let data = fs::read(&path)?;
        let tail = data
            .strip_prefix(MAGIC)
            .ok_or("invalid staged lookup format")?;
        let (size, mut tail) = tail
            .split_first_chunk::<4>()
            .ok_or("missing staged lookup row count")?;
        if u32::from_le_bytes(*size) != count || tail.len() / ROW_HEADER < length {
            return Err("staged lookup row count differs".into());
        }
        let mut offsets = Vec::with_capacity(length);
        for _ in 0..count {
            offsets.push(data.len() - tail.len());
            tail = split_row(tail)?.1;
        }
        if !tail.is_empty() {
            return Err("unexpected data after staged lookup table".into());
        }
        let (positions, omitted) = read_order_and_omitted(table, length, input)?;
        Ok(Self::InMemory {
            table,
            data,
            offsets,
            positions: positions.into_iter(),
            omitted,
            rank: 0,
        })
    }

    fn open_bucketed(
        directory: &Path,
        path: &Path,
        file_len: u64,
        table: Table,
        count: u32,
        input: &mut impl Read,
    ) -> Result<Self> {
        let length = count as usize;
        let mut reader = BufReader::with_capacity(128 * 1024, File::open(path)?).take(file_len);
        let mut file_header = [0u8; 8];
        reader.read_exact(&mut file_header)?;
        if &file_header[0..4] != MAGIC {
            return Err("invalid staged lookup format".into());
        }
        if u32::from_le_bytes(file_header[4..8].try_into()?) != count
            || (file_len.saturating_sub(8) as usize) / ROW_HEADER < length
        {
            return Err("staged lookup row count differs".into());
        }

        let (positions, omitted) = read_order_and_omitted(table, length, input)?;
        let mut rank_of = vec![0u32; length];
        for (rank, position) in positions.into_iter().enumerate() {
            rank_of[position as usize] = rank as u32;
        }

        let num_buckets =
            ((file_len / BUCKET_THRESHOLD_BYTES.max(1)).clamp(4, 16) as usize).min(length);
        let span = length.div_ceil(num_buckets).max(1);
        let mut writers: Vec<BufWriter<File>> = (0..num_buckets)
            .map(|_| {
                Ok::<_, std::io::Error>(BufWriter::with_capacity(
                    32 * 1024,
                    tempfile::tempfile_in(directory)?,
                ))
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        let mut bucket_counts = vec![0usize; num_buckets];
        let mut header_bytes = [0u8; ROW_HEADER];
        let mut payload = Vec::new();

        for &rank in &rank_of {
            reader.read_exact(&mut header_bytes)?;
            let fields = header_bytes.as_chunks::<4>().0;
            let label_len = u32::from_le_bytes(fields[1]) as usize;
            let name_len = u32::from_le_bytes(fields[2]) as usize;
            let book_count = u32::from_le_bytes(fields[3]) as usize;
            let book_bytes = book_count
                .checked_mul(4)
                .ok_or("staged lookup book count is too large")?;
            let payload_len = label_len
                .checked_add(name_len)
                .and_then(|v| v.checked_add(book_bytes))
                .ok_or("staged lookup row is too large")?;
            if payload_len as u64 > reader.limit() {
                return Err("truncated staged lookup row".into());
            }
            payload.try_reserve(payload_len.saturating_sub(payload.len()))?;
            payload.resize(payload_len, 0);
            reader.read_exact(&mut payload)?;

            let bucket_idx = (rank as usize) / span;
            let writer = &mut writers[bucket_idx];
            writer.write_all(&rank.to_le_bytes())?;
            writer.write_all(&header_bytes)?;
            writer.write_all(&payload)?;
            bucket_counts[bucket_idx] += 1;
        }
        if !reader.fill_buf()?.is_empty() {
            return Err("unexpected data after staged lookup table".into());
        }
        drop(rank_of);
        drop(payload);
        drop(reader);

        let mut buckets = Vec::with_capacity(num_buckets);
        for (idx, (mut writer, bucket_len)) in writers.into_iter().zip(bucket_counts).enumerate() {
            if bucket_len == 0 {
                continue;
            }
            writer.flush()?;
            let mut file = writer.into_inner().map_err(|e| e.into_error())?;
            file.rewind()?;
            buckets.push(((idx * span) as u32, bucket_len, file));
        }

        Ok(Self::Bucketed {
            table,
            buckets: buckets.into_iter(),
            current_data: Vec::new(),
            current_offsets: Vec::new(),
            current_pos: 0,
            omitted,
            rank: 0,
        })
    }
}

impl Iterator for OrderedTable {
    type Item = Result<Posting>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::InMemory {
                table,
                data,
                offsets,
                positions,
                omitted,
                rank,
            } => {
                let position = positions.next()?;
                *rank += 1;
                Some(
                    split_row(&data[offsets[position as usize]..])
                        .and_then(|(row, _)| build_posting(*table, row, omitted, *rank)),
                )
            }
            Self::Bucketed {
                table,
                buckets,
                current_data,
                current_offsets,
                current_pos,
                omitted,
                rank,
            } => {
                while *current_pos >= current_offsets.len() {
                    current_data.clear();
                    current_offsets.clear();
                    let (base, len, mut file) = buckets.next()?;
                    if let Err(error) = file.read_to_end(current_data) {
                        return Some(Err(error.into()));
                    }
                    drop(file);
                    current_offsets.resize(len, usize::MAX);
                    let mut tail = current_data.as_slice();
                    while !tail.is_empty() {
                        let Some((r_bytes, after_rank)) = tail.split_first_chunk::<4>() else {
                            return Some(Err("truncated lookup bucket rank".into()));
                        };
                        let r = u32::from_le_bytes(*r_bytes);
                        let Some(slot_idx) = r.checked_sub(base).map(|v| v as usize) else {
                            return Some(Err("invalid lookup bucket rank".into()));
                        };
                        let row_offset = current_data.len() - after_rank.len();
                        let next_tail = match split_row(after_rank) {
                            Ok((_, rest)) => rest,
                            Err(error) => return Some(Err(error)),
                        };
                        let Some(slot) = current_offsets.get_mut(slot_idx) else {
                            return Some(Err("out-of-range lookup bucket rank".into()));
                        };
                        *slot = row_offset;
                        tail = next_tail;
                    }
                    *current_pos = 0;
                }
                let offset = current_offsets[*current_pos];
                *current_pos += 1;
                *rank += 1;
                if offset == usize::MAX {
                    return Some(Err("missing row in lookup bucket".into()));
                }
                Some(
                    split_row(&current_data[offset..])
                        .and_then(|(row, _)| build_posting(*table, row, omitted, *rank)),
                )
            }
        }
    }
}

fn default_book_maps() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LookupHeader {
    generation: String,
    name_counts: [u32; 4],
    #[serde(default)]
    low_memory: bool,
    #[serde(default = "default_book_maps")]
    book_maps: bool,
}

pub fn publish(path: &Path, mut input: impl BufRead) -> Result<u64> {
    let LookupHeader {
        generation,
        name_counts,
        low_memory,
        book_maps,
    } = header(&mut input)?.ok_or("missing staged lookup header")?;
    let directory = path
        .parent()
        .ok_or("missing catalogue lookup directory")?
        .join(".postings");
    let mut tables = Table::ALL.into_iter().zip(name_counts);
    let mut current: Option<OrderedTable> = None;
    let mut checked_end = false;
    let rows = std::iter::from_fn(|| {
        loop {
            if let Some(row) = current.as_mut().and_then(Iterator::next) {
                return Some(row);
            }
            current = None;
            if let Some((table, count)) = tables.next() {
                match OrderedTable::open(&directory, table, count, low_memory, &mut input) {
                    Ok(table) => current = Some(table),
                    Err(error) => return Some(Err(error)),
                }
            } else {
                if !checked_end {
                    checked_end = true;
                    match input.fill_buf() {
                        Ok([]) => (),
                        Ok(_) => {
                            return Some(Err("unexpected data after staged lookup order".into()));
                        }
                        Err(error) => return Some(Err(error.into())),
                    }
                }
                return None;
            }
        }
    });
    build_lookup_with_cache(
        path,
        &generation,
        name_counts.into_iter().map(u64::from).sum(),
        book_maps,
        low_memory,
        rows,
    )
}

struct FlatLabels {
    text: String,
    ends: Vec<u32>,
}

impl FlatLabels {
    fn get(&self, index: u32) -> &str {
        let i = index as usize;
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.text[start..self.ends[i] as usize]
    }

    fn read(path: &Path, expected: usize) -> Result<Self> {
        let mut reader = BufReader::with_capacity(128 * 1024, File::open(path)?);
        let prefix = reader.fill_buf()?;
        if prefix.starts_with(LABELS_MAGIC) {
            let mut header = [0u8; 8];
            reader.read_exact(&mut header)?;
            let count = u32::from_le_bytes(header[4..8].try_into()?) as usize;
            if count != expected {
                return Err("staged lookup label count differs".into());
            }
            let file_len = reader.get_ref().metadata()?.len();
            let text_cap = file_len
                .checked_sub(8 + 4 * count as u64)
                .ok_or("truncated staged label lengths")?;
            let text_cap = u32::try_from(text_cap)? as usize;
            let mut text = String::new();
            text.try_reserve_exact(text_cap)?;
            let mut ends = Vec::new();
            ends.try_reserve_exact(count)?;
            let mut buf = Vec::new();
            for _ in 0..count {
                let mut len_bytes = [0u8; 4];
                reader.read_exact(&mut len_bytes)?;
                let len = u32::from_le_bytes(len_bytes) as usize;
                if len > text_cap - text.len() {
                    return Err("invalid staged label length".into());
                }
                buf.try_reserve(len.saturating_sub(buf.len()))?;
                buf.resize(len, 0);
                reader.read_exact(&mut buf)?;
                text.push_str(std::str::from_utf8(&buf)?);
                ends.push(u32::try_from(text.len())?);
            }
            if !reader.fill_buf()?.is_empty() {
                return Err("unexpected data after staged lookup labels".into());
            }
            return Ok(Self { text, ends });
        }

        // Fallback: stream legacy JSON array straight into a contiguous pool.
        struct JsonFlatLabels(usize);
        impl<'de> serde::de::DeserializeSeed<'de> for JsonFlatLabels {
            type Value = FlatLabels;
            fn deserialize<D: Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> std::result::Result<Self::Value, D::Error> {
                struct Visitor(usize);
                impl<'de> serde::de::Visitor<'de> for Visitor {
                    type Value = FlatLabels;
                    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                        f.write_str("staged lookup labels")
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(
                        self,
                        mut seq: A,
                    ) -> std::result::Result<FlatLabels, A::Error> {
                        let mut text = String::new();
                        let mut ends = Vec::with_capacity(self.0);
                        while let Some(label) = seq.next_element::<std::borrow::Cow<'de, str>>()? {
                            text.push_str(&label);
                            ends.push(u32::try_from(text.len()).map_err(serde::de::Error::custom)?);
                        }
                        Ok(FlatLabels { text, ends })
                    }
                }
                deserializer.deserialize_seq(Visitor(self.0))
            }
        }
        let mut de = serde_json::Deserializer::from_reader(reader);
        let labels = serde::de::DeserializeSeed::deserialize(JsonFlatLabels(expected), &mut de)?;
        de.end()?;
        if labels.ends.len() != expected {
            return Err("staged lookup label count differs".into());
        }
        Ok(labels)
    }
}

pub(crate) fn publish_sorted(
    path: &Path,
    generation: &str,
    name_counts: [usize; 4],
    low_memory: bool,
    mut report: impl FnMut(Option<&str>) -> Result<()>,
) -> Result<usize> {
    let directory = path
        .parent()
        .ok_or("missing catalogue lookup directory")?
        .join(".postings");
    let mut input = serde_json::to_vec(
        &serde_json::json!({"generation":generation,"nameCounts":name_counts,"lowMemory":low_memory,"bookMaps":false}),
    )?;
    input.push(b'\n');
    let mut series = name_counts[1];
    for (table, count) in Table::ALL.into_iter().zip(name_counts) {
        report(Some(table.name()))?;
        let labels = FlatLabels::read(&directory.join(format!("{}.labels", table.name())), count)?;
        let mut positions = (0..u32::try_from(count)?).collect::<Vec<_>>();
        let has_non_bmp = labels.text.as_bytes().iter().any(|&b| b >= 0xF0);
        if has_non_bmp {
            positions.sort_by(|&left, &right| cmp_utf16(labels.get(left), labels.get(right)));
        } else {
            positions.sort_by(|&left, &right| {
                labels
                    .get(left)
                    .as_bytes()
                    .cmp(labels.get(right).as_bytes())
            });
        }
        let mut omitted = (table == Table::Series).then(|| vec![0u8; count.div_ceil(8)]);
        for (rank, position) in positions.into_iter().enumerate() {
            input.extend_from_slice(&position.to_le_bytes());
            if let Some(omitted) = &mut omitted
                && labels.get(position) == "?"
            {
                omitted[rank / 8] |= 1 << (rank % 8);
                series -= 1;
            }
        }
        if let Some(omitted) = omitted {
            input.extend_from_slice(&omitted);
        }
    }
    report(None)?;
    publish(path, input.as_slice())?;
    Ok(series)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_binary_labels_are_rejected_before_allocation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("series.labels");
        let mut bytes = LABELS_MAGIC.to_vec();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        fs::write(&path, bytes)?;
        assert!(FlatLabels::read(&path, 1).is_err());
        Ok(())
    }

    #[test]
    fn duplicate_ordinals_leave_the_lookup_unpublished() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let staging = temporary.path().join(".postings");
        fs::create_dir(&staging)?;
        write_table(
            &staging,
            "author",
            false,
            ["first", "second"]
                .into_iter()
                .enumerate()
                .map(|(id, name)| StagedPosting {
                    id,
                    label: name,
                    name,
                    active: 1,
                    deleted: 0,
                    books: &[1],
                }),
        )?;
        let mut input = b"{\"generation\":\"fixture\",\"nameCounts\":[2,0,0,0]}\n".to_vec();
        input.extend_from_slice(&0u32.to_le_bytes());
        input.extend_from_slice(&0u32.to_le_bytes());
        let path = temporary.path().join("lookup.redb");
        assert!(
            publish(&path, input.as_slice())
                .unwrap_err()
                .to_string()
                .contains("duplicate staged lookup ordinal")
        );
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn bucketed_ordered_table_matches_in_memory_stream() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let staging = temporary.path().join(".postings");
        fs::create_dir(&staging)?;
        let items: Vec<(String, String, Vec<u32>)> = (0..50usize)
            .map(|i| {
                let label = if i == 17 {
                    "?".to_owned()
                } else {
                    format!("series-{:03}", (i * 37) % 50)
                };
                let name = label.to_uppercase();
                let books = vec![i as u32 + 1, (i as u32 + 1) * 10];
                (label, name, books)
            })
            .collect();
        write_table(
            &staging,
            "series",
            true,
            items
                .iter()
                .enumerate()
                .map(|(id, (label, name, books))| StagedPosting {
                    id,
                    label,
                    name,
                    active: books.len() as u32,
                    deleted: (id % 3) as u32,
                    books,
                }),
        )?;
        let mut order: Vec<u32> = (0..items.len() as u32).collect();
        order.sort_by(|&a, &b| cmp_utf16(&items[a as usize].0, &items[b as usize].0));
        let mut raw_input = Vec::new();
        let mut omitted = vec![0u8; items.len().div_ceil(8)];
        for (rank, &pos) in order.iter().enumerate() {
            raw_input.extend_from_slice(&pos.to_le_bytes());
            if items[pos as usize].0 == "?" {
                omitted[rank / 8] |= 1 << (rank % 8);
            }
        }
        raw_input.extend_from_slice(&omitted);

        let mem: Vec<_> = OrderedTable::open_with_threshold(
            &staging,
            Table::Series,
            items.len() as u32,
            false,
            0,
            &mut raw_input.as_slice(),
        )?
        .collect::<Result<Vec<_>>>()?;
        let bucketed: Vec<_> = OrderedTable::open_with_threshold(
            &staging,
            Table::Series,
            items.len() as u32,
            true,
            0,
            &mut raw_input.as_slice(),
        )?
        .collect::<Result<Vec<_>>>()?;

        assert_eq!(mem.len(), bucketed.len());
        for (a, b) in mem.iter().zip(&bucketed) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.name, b.name);
            assert_eq!(a.value, b.value);
            assert_eq!(a.count, b.count);
            assert_eq!(a.deleted, b.deleted);
            assert_eq!(a.omit_from_book_map, b.omit_from_book_map);
            assert_eq!(a.book_ids, b.book_ids);
        }
        Ok(())
    }
}
