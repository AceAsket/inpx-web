use std::collections::VecDeque;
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

#[derive(Default)]
pub struct AnnotationCache {
    entries: Mutex<VecDeque<(Key, Entry)>>,
}

impl AnnotationCache {
    fn entry(&self, input: &Input, format: &'static str) -> Entry {
        let Ok(version) = stamp(&input.file) else {
            return Entry::default();
        };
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
        let entry = self.entry(&input, format);
        // Only readers of this particular book wait for its first extraction.
        let mut cached = entry.lock().expect("cached annotation");
        if let Some(text) = cached.as_ref() {
            return Ok((!text.is_empty()).then(|| text.clone()));
        }
        let _permit = acquire()?;
        let Ok(value) = preview(input, format) else {
            return Ok(None);
        };
        let text = value["annotation"].as_str().filter(|s| !s.is_empty());
        if text.is_some() || value["annotationStatus"] == "empty" {
            *cached = Some(text.unwrap_or_default().into());
        }
        Ok(text.map(str::to_owned))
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
