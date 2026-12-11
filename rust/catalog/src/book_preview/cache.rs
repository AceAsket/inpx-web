use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::{Book, Source, open, preview, preview_format};
use crate::Result;
use crate::book_source::Input;
use crate::file_stamp::{FileStamp, stamp};

// Each annotation already has a 6000 UTF-16 code unit limit in the parser.
const CAPACITY: usize = 256;

#[derive(PartialEq, Eq)]
struct Key {
    path: PathBuf,
    member: Option<String>,
    version: FileStamp,
    format: &'static str,
}

// None means the book still needs reading. An empty string is a verified empty annotation.
type Entry = Arc<Mutex<Option<String>>>;

struct ArchivePage {
    path: PathBuf,
    version: FileStamp,
    file: File,
    members: Vec<(String, Entry)>,
}

fn annotation(value: &serde_json::Value) -> Option<String> {
    let text = value["annotation"].as_str().unwrap_or_default();
    (!text.is_empty() || value["annotationStatus"] == "empty").then(|| text.to_owned())
}

#[derive(Default)]
pub struct AnnotationCache {
    entries: Mutex<VecDeque<(Key, Entry)>>,
}

impl AnnotationCache {
    fn entry(&self, input: &Input, format: &'static str, version: FileStamp) -> Entry {
        let key = Key {
            path: input.path.clone(),
            member: input.member.clone(),
            version,
            format,
        };
        let mut entries = self.entries.lock().expect("annotation cache");
        let entry = if let Some(i) = entries.iter().position(|(existing, _)| existing == &key) {
            entries.remove(i).unwrap().1
        } else {
            if entries.len() == CAPACITY {
                entries.pop_back();
            }
            Entry::default()
        };
        entries.push_front((key, entry.clone()));
        entry
    }

    pub fn read<P>(
        &self,
        book: &Book,
        sources: &[Source],
        acquire: impl FnOnce() -> Result<P>,
    ) -> Result<Option<String>> {
        let Some(format) = preview_format(&book.ext) else {
            return Ok(None);
        };
        let Ok(input) = open(book, sources) else {
            return Ok(None);
        };
        self.read_input(input, format, acquire)
    }

    fn read_input<P>(
        &self,
        input: Input,
        format: &'static str,
        acquire: impl FnOnce() -> Result<P>,
    ) -> Result<Option<String>> {
        let entry = stamp(&input.file)
            .map(|version| self.entry(&input, format, version))
            .unwrap_or_default();
        // Only readers of this particular book wait for its first extraction.
        let mut cached = entry.lock().expect("cached annotation");
        if let Some(text) = cached.as_ref() {
            return Ok((!text.is_empty()).then(|| text.clone()));
        }
        let _permit = acquire()?;
        let Ok(value) = preview(input, format) else {
            return Ok(None);
        };
        *cached = annotation(&value);
        Ok(cached.clone().filter(|text| !text.is_empty()))
    }

    pub fn read_page<P>(
        &self,
        books: &[Book],
        sources: &[Source],
        acquire: impl Fn() -> Result<P>,
    ) -> Result<HashMap<String, String>> {
        let mut result = HashMap::new();
        let mut archives: Vec<ArchivePage> = Vec::new();
        let mut pending = Vec::new();
        for book in books {
            if books.len() == 1 || preview_format(&book.ext) != Some("fb2") {
                if let Some(text) = self.read(book, sources, &acquire)? {
                    result.insert(book.uid.clone(), text);
                }
                continue;
            }
            let Ok(input) = open(book, sources) else {
                continue;
            };
            let (Some(member), Ok(version)) = (input.member.as_ref(), stamp(&input.file)) else {
                if let Some(text) = self.read_input(input, "fb2", &acquire)? {
                    result.insert(book.uid.clone(), text);
                }
                continue;
            };
            let entry = self.entry(&input, "fb2", version.clone());
            pending.push((&book.uid, entry.clone()));
            if entry.lock().expect("cached annotation").is_some() {
                continue;
            }
            if let Some(page) = archives
                .iter_mut()
                .find(|p| p.path == input.path && p.version == version)
            {
                page.members.push((member.clone(), entry));
            } else {
                archives.push(ArchivePage {
                    path: input.path,
                    version,
                    file: input.file,
                    members: vec![(member.clone(), entry)],
                });
            }
        }
        for mut page in archives {
            // Concurrent pages can overlap in arbitrary order, and a book can
            // appear twice. Lock each entry once and always in the same order.
            page.members
                .sort_unstable_by_key(|(_, entry)| Arc::as_ptr(entry));
            page.members.dedup_by_key(|(_, entry)| Arc::as_ptr(entry));
            let (members, mut slots): (Vec<_>, Vec<_>) = page
                .members
                .iter()
                .filter_map(|(name, entry)| {
                    let slot = entry.lock().expect("cached annotation");
                    slot.is_none().then_some((name.as_str(), slot))
                })
                .unzip();
            if members.is_empty() {
                continue;
            }
            let _permit = acquire()?;
            let _ = crate::book_archive::visit_fb2_members(
                &page.path,
                page.file,
                &members,
                |i, reader| {
                    if let Ok(value) = super::fb2(BufReader::new(reader)) {
                        *slots[i] = annotation(&value);
                    }
                },
            );
        }
        for (uid, entry) in pending {
            if let Some(text) = entry.lock().expect("cached annotation").as_ref()
                && !text.is_empty()
            {
                result.insert(uid.clone(), text.clone());
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn retries_busy_reads_and_reuses_only_the_current_file_version() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let sources = [Source {
            kind: None,
            id: "local".into(),
            name: "Library".into(),
            inpx: PathBuf::new(),
            inpx_file: PathBuf::new(),
            lib_dir: dir.path().into(),
            remote: false,
            enabled: true,
        }];
        let book: Book = serde_json::from_value(json!({
            "_uid":"1", "folder":"", "file":"sample", "ext":"fb2"
        }))?;
        let path = dir.path().join("sample.fb2");
        let cache = AnnotationCache::default();
        for text in ["first", "replacement", ""] {
            fs::write(
                &path,
                format!(
                    "<FictionBook><description><title-info><annotation><p>{text}</p></annotation></title-info></description></FictionBook>"
                ),
            )?;
            assert!(
                cache
                    .read(&book, &sources, || Err::<(), _>("busy".into()))
                    .is_err()
            );
            let expected = (!text.is_empty()).then(|| text.to_owned());
            assert_eq!(cache.read(&book, &sources, || Ok(()))?, expected);
            assert_eq!(
                cache.read::<()>(&book, &sources, || panic!("cache hit took an archive slot"))?,
                expected
            );
        }
        Ok(())
    }
}
