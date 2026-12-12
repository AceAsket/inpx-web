use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{Book, Failure, Source, open, preview, preview_format, publication_year};
use crate::Result;
use crate::book_source::{Folder, Input, member_name};
use crate::file_stamp::{FileStamp, stamp};

// Each annotation already has a 6000 UTF-16 code unit limit in the parser.
const CAPACITY: usize = 256;
const RETRY_DELAY: Duration = Duration::from_secs(30);

#[derive(PartialEq, Eq)]
struct Key {
    path: PathBuf,
    member: Option<String>,
    version: FileStamp,
    format: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpdsPreview {
    pub annotation: String,
    pub published_year: Option<u16>,
}

#[derive(Default)]
enum Cached {
    #[default]
    Pending,
    Ready(OpdsPreview),
    RetryAfter(Instant),
}

type Entry = Arc<Mutex<Cached>>;

struct Member<'a> {
    uid: &'a str,
    name: String,
    format: &'static str,
}

impl Cached {
    fn needs_read(&self) -> bool {
        match self {
            Self::Pending => true,
            Self::Ready(_) => false,
            Self::RetryAfter(until) => Instant::now() >= *until,
        }
    }

    fn result(&self) -> Option<OpdsPreview> {
        match self {
            Self::Ready(value)
                if !value.annotation.is_empty() || value.published_year.is_some() =>
            {
                Some(value.clone())
            }
            _ => None,
        }
    }

    fn from_read(result: std::result::Result<serde_json::Value, Failure>) -> Self {
        match result {
            Ok(value) if value["annotationStatus"] == "unavailable" => Self::retry_later(),
            Ok(value) => {
                let annotation = value["annotation"].as_str().unwrap_or_default();
                let published_year = publication_year(&value);
                if annotation.is_empty()
                    && published_year.is_none()
                    && value["annotationStatus"] != "empty"
                {
                    return Self::Pending;
                }
                Self::Ready(OpdsPreview {
                    annotation: annotation.into(),
                    published_year,
                })
            }
            Err(error) => Self::failed(&error),
        }
    }

    fn retry_later() -> Self {
        Self::RetryAfter(Instant::now() + RETRY_DELAY)
    }

    // Only failures tied to the stamped file/member should suppress another extraction.
    // Busy slots, memory pressure and transient filesystem errors must remain retryable.
    fn failed(error: &Failure) -> Self {
        use sevenz_rust2::Error as SevenError;
        use std::io::{Error, ErrorKind};
        use zip::result::ZipError;
        let corrupt =
            |io: &Error| matches!(io.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof);
        let permanent = match error {
            Failure::Missing | Failure::InvalidType | Failure::Unsupported => true,
            Failure::DecoderMemory { .. } | Failure::Limit => false,
            Failure::Other(error) => {
                if let Some(io) = error.downcast_ref::<Error>() {
                    corrupt(io)
                } else if let Some(zip) = error.downcast_ref::<ZipError>() {
                    match zip {
                        ZipError::Io(io) => corrupt(io),
                        _ => true,
                    }
                } else if let Some(seven) = error.downcast_ref::<SevenError>() {
                    match seven {
                        SevenError::Io(io, _) | SevenError::FileOpen(io, _) => corrupt(io),
                        _ => true,
                    }
                } else {
                    false
                }
            }
        };
        if permanent {
            Self::retry_later()
        } else {
            Self::Pending
        }
    }
}

#[derive(Default)]
pub struct AnnotationCache {
    entries: Mutex<VecDeque<(Key, Entry)>>,
}

impl AnnotationCache {
    fn entry(&self, key: Key) -> Entry {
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
    ) -> Result<Option<OpdsPreview>> {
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
    ) -> Result<Option<OpdsPreview>> {
        let entry = stamp(&input.file)
            .map(|version| {
                self.entry(Key {
                    path: input.path.clone(),
                    member: input.member.clone(),
                    version,
                    format,
                })
            })
            .unwrap_or_default();
        // Only readers of this particular book wait for its first extraction.
        let mut cached = entry.lock().expect("cached annotation");
        if cached.needs_read() {
            let _permit = acquire()?;
            *cached = Cached::from_read(preview(input, format));
        }
        Ok(cached.result())
    }

    pub fn read_page<P>(
        &self,
        books: &[Book],
        sources: &[Source],
        acquire: impl Fn() -> Result<P>,
    ) -> Result<HashMap<String, OpdsPreview>> {
        let mut result = HashMap::new();
        let mut folders = HashMap::new();
        for book in books {
            let (Some(format), Some(source)) = (preview_format(&book.ext), book.source(sources))
            else {
                continue;
            };
            let Ok(name) = member_name(&format!("{}.{}", book.file, book.ext)) else {
                continue;
            };
            folders
                .entry((&source.lib_dir, &book.folder))
                .or_insert_with(Vec::new)
                .push(Member {
                    uid: &book.uid,
                    name,
                    format,
                });
        }
        let mut archives = HashMap::new();
        for ((root, name), members) in folders {
            let Ok(folder) = Folder::resolve(root, name) else {
                continue;
            };
            if folder.archived {
                // Use canonical paths so ZIP-to-7z aliases share one open file too.
                archives
                    .entry(folder.path.clone())
                    .or_insert_with(|| (folder, Vec::new()))
                    .1
                    .extend(members);
            } else {
                for member in members {
                    if let Ok(input) = folder.open(member.name)
                        && let Some(data) = self.read_input(input, member.format, &acquire)?
                    {
                        result.insert(member.uid.to_owned(), data);
                    }
                }
            }
        }
        let mut pending = Vec::new();
        for (path, (folder, books)) in archives {
            let Ok(file) = folder.open_archive() else {
                continue;
            };
            let version = stamp(&file).ok();
            let mut reads = Vec::new();
            for member in books {
                let entry = version
                    .as_ref()
                    .map(|version| {
                        self.entry(Key {
                            path: path.clone(),
                            member: Some(member.name.clone()),
                            version: version.clone(),
                            format: member.format,
                        })
                    })
                    .unwrap_or_default();
                pending.push((member.uid, entry.clone()));
                if entry.lock().expect("cached annotation").needs_read() {
                    reads.push((member, entry));
                }
            }
            // Overlapping pages must acquire locks in the same order, once per entry.
            reads.sort_unstable_by_key(|(_, entry)| Arc::as_ptr(entry));
            reads.dedup_by_key(|(_, entry)| Arc::as_ptr(entry));
            let (members, mut slots): (Vec<_>, Vec<_>) = reads
                .iter()
                .filter_map(|(member, entry)| {
                    let slot = entry.lock().expect("cached annotation");
                    slot.needs_read()
                        .then_some((member.name.as_str(), (member.format, slot)))
                })
                .unzip();
            if members.is_empty() {
                continue;
            }
            let _permit = acquire()?;
            let extraction =
                crate::book_archive::visit_preview_members(&path, file, &members, |i, reader| {
                    let (format, slot) = &mut slots[i];
                    **slot = match reader {
                        Ok((size, reader)) => {
                            Cached::from_read(super::member_preview(format, size, reader))
                        }
                        Err(error) => Cached::failed(error),
                    }
                });
            if let Err(error) = extraction {
                // The archive directory itself could not be opened.
                for (_, mut slot) in slots {
                    *slot = Cached::failed(&error);
                }
            }
        }
        for (uid, entry) in pending {
            if let Some(preview) = entry.lock().expect("cached annotation").result() {
                result.insert(uid.to_owned(), preview);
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
    fn retries_expire_and_do_not_hide_transient_failures() {
        use std::io::{Error, ErrorKind};
        assert!(!Cached::failed(&Failure::Missing).needs_read());
        assert!(Cached::RetryAfter(Instant::now()).needs_read());
        for error in [
            Failure::Limit,
            Failure::DecoderMemory {
                needed: 2,
                limit: 1,
            },
            Error::from(ErrorKind::TimedOut).into(),
            Error::from(ErrorKind::PermissionDenied).into(),
            zip::result::ZipError::Io(Error::from(ErrorKind::Interrupted)).into(),
        ] {
            assert!(Cached::failed(&error).needs_read());
        }
        assert!(
            !Cached::failed(&sevenz_rust2::Error::ChecksumVerificationFailed.into()).needs_read()
        );
    }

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
            let expected = (!text.is_empty()).then(|| OpdsPreview {
                annotation: text.into(),
                published_year: None,
            });
            assert_eq!(cache.read(&book, &sources, || Ok(()))?, expected);
            assert_eq!(
                cache.read::<()>(&book, &sources, || panic!("cache hit took an archive slot"))?,
                expected
            );
        }
        Ok(())
    }
}
