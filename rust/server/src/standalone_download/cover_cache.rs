use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use hyper::body::Bytes;
use inpx_catalog::book_preview::MissingCover;
use inpx_catalog::legacy_library_files::{CoverSize, PageSource};
use inpx_catalog::reader_document::Image;

const CAPACITY: usize = 1024;
const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const MEMORY_TTL: Duration = Duration::from_secs(600);
const FOUND_TTL: Duration = Duration::from_secs(900);
const MISSING_TTL: Duration = Duration::from_secs(120);

#[derive(Clone)]
pub(super) struct CoverFile {
    pub path: PathBuf,
    pub content_type: &'static str,
    pub bytes: Option<Bytes>,
    len: u64,
    pub modified: SystemTime,
    page: Option<Arc<PageSource>>,
}

impl CoverFile {
    pub(super) fn stage(
        image: Image,
        directory: &Path,
        page: Option<PageSource>,
    ) -> inpx_catalog::Result<Self> {
        let path = match &page {
            Some(source) => source.image_path.clone(),
            None => image.stage(directory)?,
        };
        let meta = fs::symlink_metadata(&path)?;
        Ok(Self {
            path,
            content_type: image.content_type,
            bytes: Some(Bytes::from(image.bytes.into_boxed_slice())),
            len: meta.len(),
            modified: meta.modified()?,
            page: page.map(Arc::new),
        })
    }

    pub(super) fn is_first_page(&self) -> bool {
        self.page.as_ref().is_some_and(|page| page.generated)
    }

    pub(super) fn available(&self) -> bool {
        self.page.as_ref().is_none_or(|page| page.is_current())
            && (self.bytes.is_some()
                || fs::symlink_metadata(&self.path).is_ok_and(|meta| {
                    meta.is_file()
                        && meta.len() == self.len
                        && meta.modified().ok() == Some(self.modified)
                }))
    }
}

struct Entry {
    generation: u64,
    uid: String,
    size: CoverSize,
    stored: Instant,
    file: Option<CoverFile>,
    evidence: Option<Arc<MissingCover>>,
}

pub(super) struct CoverCache {
    rows: VecDeque<Entry>,
    pub epoch: u64,
    budget: usize,
}

impl Default for CoverCache {
    fn default() -> Self {
        Self {
            rows: VecDeque::new(),
            epoch: 0,
            budget: MEMORY_LIMIT,
        }
    }
}

impl CoverCache {
    // Called on a blocking worker. Never hold the cache lock while checking
    // network files or renew a row replaced by a concurrent request.
    pub(super) fn revalidate(cache: &Mutex<Self>, generation: u64, uid: &str) {
        let evidence = {
            let cache = cache.lock().expect("cover cache");
            let Some(evidence) = cache
                .rows
                .iter()
                .find(|e| {
                    e.generation == generation
                        && e.uid == uid
                        && e.size == CoverSize::Full
                        && e.stored.elapsed() >= MISSING_TTL
                })
                .and_then(|e| e.evidence.clone())
            else {
                return;
            };
            evidence
        };
        let current = evidence.is_current();
        let mut cache = cache.lock().expect("cover cache");
        if let Some(index) = cache.rows.iter().position(|e| {
            e.evidence
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, &evidence))
        }) {
            if current {
                cache.rows[index].stored = Instant::now();
            } else {
                cache.rows.remove(index);
            }
        }
    }

    pub(super) fn missing(&self, generation: u64, uid: &str) -> bool {
        self.rows.iter().any(|e| {
            e.generation == generation
                && e.uid == uid
                && e.size == CoverSize::Full
                && e.file.is_none()
                && e.stored.elapsed() < MISSING_TTL
        })
    }

    // OPDS links address full covers. The thumbnail also knows the type of
    // an unmodified sidecar, including covers stored in solid 7z blocks.
    pub(super) fn content_type(&self, generation: u64, uid: &str) -> Option<&'static str> {
        self.rows.iter().find_map(|row| {
            if row.generation != generation || row.uid != uid || row.stored.elapsed() >= FOUND_TTL {
                return None;
            }
            row.file.as_ref().map(|file| file.content_type)
        })
    }

    pub(super) fn get(&mut self, generation: u64, uid: &str) -> Option<Option<CoverFile>> {
        self.get_size(generation, uid, CoverSize::Full)
    }

    pub(super) fn get_size(
        &mut self,
        generation: u64,
        uid: &str,
        size: CoverSize,
    ) -> Option<Option<CoverFile>> {
        let now = Instant::now();
        let index = self
            .rows
            .iter()
            .position(|e| e.generation == generation && e.uid == uid && e.size == size)?;
        let mut entry = self.rows.remove(index)?;
        if !entry.retain(now) {
            return None;
        }
        let file = entry.file.clone();
        self.rows.push_front(entry);
        Some(file)
    }

    #[cfg(test)]
    fn put(&mut self, epoch: u64, generation: u64, uid: &str, file: Option<CoverFile>) {
        self.store(epoch, (generation, uid, CoverSize::Full), file, None);
    }

    pub(super) fn store(
        &mut self,
        epoch: u64,
        (generation, uid, size): (u64, &str, CoverSize),
        file: Option<CoverFile>,
        evidence: Option<MissingCover>,
    ) {
        // A request already reading an archive must not undo an admin cache clear.
        if self.epoch != epoch {
            return;
        }
        self.rows
            .retain(|e| e.generation != generation || e.uid != uid || e.size != size);
        self.rows.push_front(Entry {
            generation,
            uid: uid.to_owned(),
            size,
            stored: Instant::now(),
            file,
            evidence: evidence.map(Arc::new),
        });
        self.rows.truncate(CAPACITY);
        self.trim(self.budget);
    }

    pub(super) fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
        self.trim(budget);
    }

    fn trim(&mut self, mut budget: usize) {
        self.expire();
        for row in &mut self.rows {
            if let Some(file) = &mut row.file
                && let Some(bytes) = &file.bytes
            {
                if bytes.len() <= budget {
                    budget -= bytes.len();
                } else {
                    file.bytes = None;
                }
            }
        }
    }

    pub(super) fn expire(&mut self) {
        let now = Instant::now();
        self.rows.retain_mut(|entry| entry.retain(now));
    }
    pub(super) fn clear(&mut self) {
        self.rows.clear();
        self.rows.shrink_to_fit();
        self.epoch = self.epoch.wrapping_add(1);
    }
}

impl Entry {
    fn retain(&mut self, now: Instant) -> bool {
        let age = now.duration_since(self.stored);
        if let Some(file) = &mut self.file {
            if age >= MEMORY_TTL {
                file.bytes = None;
            }
            age < FOUND_TTL
        } else {
            self.evidence.is_some() || age < MISSING_TTL
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_images_fall_back_to_disk_after_expiry_or_memory_pressure() {
        let path = PathBuf::from("example.reader-cover");
        let file = CoverFile {
            path: path.clone(),
            content_type: "image/png",
            bytes: Some(Bytes::from_static(b"12345678")),
            len: 8,
            modified: SystemTime::UNIX_EPOCH,
            page: None,
        };
        let mut cache = CoverCache::default();
        cache.put(0, 1, "first", Some(file.clone()));
        cache.put(0, 1, "second", Some(file.clone()));
        assert!(cache.get(1, "first").unwrap().unwrap().bytes.is_some());
        cache.trim(8);
        assert!(cache.get(1, "first").unwrap().unwrap().bytes.is_some());
        let cold = cache.get(1, "second").unwrap().unwrap();
        assert!(cold.bytes.is_none());
        assert_eq!(cold.path, path);
        cache.put(0, 1, "book", Some(file));
        assert!(cache.get(2, "book").is_none());
        cache.rows[0].stored -= MEMORY_TTL;
        cache.expire();
        let cold = cache.get(1, "book").unwrap().unwrap();
        assert!(cold.bytes.is_none());
        assert_eq!(cold.path, path);
        cache.rows[0].stored -= FOUND_TTL - MEMORY_TTL;
        assert!(cache.get(1, "book").is_none());
    }

    #[test]
    fn cover_budget_respects_explicit_settings_in_both_modes() {
        use crate::standalone_download::cover_memory_mb;
        use serde_json::json;
        assert_eq!(cover_memory_mb(&json!({}), true), 8);
        assert_eq!(cover_memory_mb(&json!({}), false), 64);
        for mb in [0_u64, 16, 64] {
            for compact in [true, false] {
                assert_eq!(cover_memory_mb(&json!({"coverMemoryMb": mb}), compact), mb);
            }
        }
    }

    #[test]
    fn confirmed_miss_survives_expiry_only_while_source_matches() -> inpx_catalog::Result<()> {
        use inpx_catalog::book_delivery::Book;
        use inpx_catalog::book_preview::AnnotationCache;
        use inpx_catalog::library_sources::Source;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("823809.fb2");
        fs::write(
            &path,
            "<FictionBook><description><title-info></title-info></description><body/></FictionBook>",
        )?;
        let sources = [Source {
            kind: None,
            id: "local".into(),
            name: "Library".into(),
            inpx: Default::default(),
            inpx_file: Default::default(),
            lib_dir: dir.path().to_owned(),
            index_dir: None,
            remote: false,
            enabled: true,
        }];
        let book: Book = serde_json::from_value(serde_json::json!({
            "_uid":"book", "folder":"", "file":"823809", "ext":"fb2"
        }))?;
        let previews = AnnotationCache::default();
        previews.read_web(&book.uid, Some(&book), &sources);
        let evidence = previews.missing_cover_evidence(&book, &sources).unwrap();
        let cache = Mutex::new(CoverCache::default());
        cache
            .lock()
            .unwrap()
            .store(0, (1, "book", CoverSize::Full), None, Some(evidence));
        for unchanged in [true, false] {
            if !unchanged {
                fs::write(
                    &path,
                    "<FictionBook><description><title-info><coverpage><image href='#c'/></coverpage></title-info></description></FictionBook>",
                )?;
            }
            cache.lock().unwrap().rows[0].stored -= MISSING_TTL;
            cache.lock().unwrap().expire();
            CoverCache::revalidate(&cache, 1, "book");
            let mut rows = cache.lock().unwrap();
            assert_eq!(rows.missing(1, "book"), unchanged);
            assert_eq!(matches!(rows.get(1, "book"), Some(None)), unchanged);
            assert!(!rows.missing(2, "book"));
        }
        Ok(())
    }

    #[test]
    fn missing_cover_expires_and_cannot_survive_reindex_or_clear() {
        let mut cache = CoverCache::default();
        let epoch = cache.epoch;
        cache.put(epoch, 1, "book", None);
        assert!(cache.missing(1, "book"));
        assert!(!cache.missing(2, "book"));
        assert!(matches!(cache.get(1, "book"), Some(None)));
        assert!(cache.get(2, "book").is_none());
        cache.rows[0].stored -= MISSING_TTL;
        assert!(!cache.missing(1, "book"));
        assert!(cache.get(1, "book").is_none());
        cache.clear();
        cache.put(epoch, 1, "book", None);
        assert!(cache.get(1, "book").is_none());
    }
}
