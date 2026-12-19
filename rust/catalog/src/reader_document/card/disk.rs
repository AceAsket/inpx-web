//! Persistent, versioned staging for expensive FB2s only. Files are immutable
//! while in use. A shared lock pins a book during serialization and image reads.
use super::*;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{
    Mutex, Weak,
    atomic::{AtomicU64, Ordering},
};
use std::time::SystemTime;

static WRITES: Mutex<()> = Mutex::new(());
const MIN_SIZE: u64 = 8 << 20;

const DIRECTORY: &str = "reader-fb2-v1";
const MIB: u64 = 1 << 20;
pub(super) struct Policy {
    limit: AtomicU64,
    hits: AtomicU64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            limit: AtomicU64::new(capacity(None)),
            hits: AtomicU64::new(0),
        }
    }
}
impl Policy {
    fn limit(&self) -> u64 {
        self.limit.load(Ordering::Acquire)
    }
}

impl LocalBooks {
    pub fn reader_cache_env_mib() -> Option<u64> {
        parse_limit(&std::env::var("INPX_READER_CACHE_MIB").ok()?)
    }

    pub fn configure_reader_cache(&self, cache: &Path, mib: Option<u64>) {
        let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
        let limit = capacity(mib);
        let reader = &self.reader_images;
        reader.policy.limit.store(limit, Ordering::Release);
        // Disabling leaves previously prepared books available for explicit clearing.
        if limit == 0 {
            reader.unpin_disk();
        } else {
            room(reader, &cache.join(DIRECTORY), 0, limit);
        }
    }

    pub fn reader_cache_stats(&self, cache: &Path) -> Value {
        let policy = &self.reader_images.policy;
        let entries = inventory(&cache.join(DIRECTORY));
        let available = entries.is_ok();
        let entries = entries.unwrap_or_default();
        let bytes = total_bytes(&entries);
        json!({"limitMiB": policy.limit()/MIB, "bytes":bytes, "books":entries.len(),
            "hits":policy.hits.load(Ordering::Relaxed),
            "locked":Self::reader_cache_env_mib().is_some(),
            "available":available && disk_ok(cache, 0), "readable":available})
    }

    pub fn clear_reader_cache(&self, cache: &Path) -> Result<Value> {
        self.clean_reader_cache(cache, true)
    }

    pub fn clean_reader_cache(&self, cache: &Path, force: bool) -> Result<Value> {
        let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
        let root = cache.join(DIRECTORY);
        let mut entries = inventory(&root)?;
        if force && root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            for dir in fs::read_dir(&root)?.flatten() {
                let name = dir.file_name();
                let id = name.to_string_lossy();
                if id.len() == 64
                    && id.bytes().all(|b| b.is_ascii_hexdigit())
                    && dir.file_type().is_ok_and(|t| t.is_dir())
                    && dir
                        .path()
                        .join("book")
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                {
                    remove_stale_temps(&dir.path());
                    let _ = fs::remove_dir(dir.path());
                }
            }
        }
        let before = entries.len();
        let mut bytes = total_bytes(&entries);
        let reader = &self.reader_images;
        let limit = reader.policy.limit();
        // A disabled cache keeps its files until an explicit cleanup.
        if (force && before > 0) || (limit > 0 && bytes > limit) {
            evict(reader, entries, bytes, if force { 0 } else { limit });
            entries = inventory(&root)?;
            bytes = total_bytes(&entries);
        }
        Ok(json!({
            "removed": before.saturating_sub(entries.len()),
            "remaining": entries.len(),
            "after": bytes
        }))
    }
}

pub(in crate::reader_document) enum Stage {
    Temporary(tempfile::TempDir),
    Disk {
        path: PathBuf,
        pin: File,
        owner: Weak<ReaderImages>,
        writing: Mutex<()>,
    },
}
impl Stage {
    pub(in crate::reader_document) fn path(&self) -> &Path {
        match self {
            Self::Temporary(t) => t.path(),
            Self::Disk { path, .. } => path,
        }
    }
    pub(super) fn persistent(&self) -> bool {
        matches!(self, Self::Disk { .. })
    }
    #[cfg(target_os = "linux")]
    pub(super) fn release_idle_pages(&self) {
        // Keep the shared pin while advising the kernel. Do not remove the
        // prepared FB2 or gzip response, change their LRU age or force a sync.
        if let Self::Disk { path, pin, .. } = self
            && pin
                .metadata()
                .is_ok_and(|m| same_book(&m, &path.join("book")))
        {
            crate::index::release_cached_pages(&path.join("book"));
            crate::index::release_cached_pages(&path.join("response"));
        }
    }
    pub(super) fn hit(&self) {
        if let Self::Disk { pin, owner, .. } = self
            && let Some(reader) = owner.upgrade()
        {
            reader.policy.hits.fetch_add(1, Ordering::Relaxed);
            let _ = pin.set_modified(SystemTime::now());
        }
    }
    fn open(reader: &Arc<ReaderImages>, path: &Path) -> Option<Self> {
        if !path.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        let book = path.join("book");
        if !book.symlink_metadata().ok()?.is_file() {
            return None;
        }
        // Refresh needs FILE_WRITE_ATTRIBUTES on Windows. A read-only
        // mount can still serve the cached book without updating its age.
        let pin = crate::book_cache::regular_file(&book, true)
            .or_else(|_| crate::book_cache::regular_file(&book, false))
            .ok()??;
        pin.try_lock_shared().ok()?;
        let metadata = pin.metadata().ok()?;
        let size = metadata.len();
        if size == 0 || size > MAX_BYTES || !same_book(&metadata, &book) {
            return None;
        }
        let _ = pin.set_modified(SystemTime::now());
        Some(Self::Disk {
            path: path.to_owned(),
            pin,
            owner: Arc::downgrade(reader),
            writing: Mutex::new(()),
        })
    }

    /// Keep the validated descriptor open at the first compressed byte. A
    /// concurrent replacement of the path must not change the body or length.
    pub(in crate::reader_document) fn cached_gzip(&self, key: &[u8]) -> Option<(File, u64)> {
        let Self::Disk { owner, .. } = self else {
            return None;
        };
        if owner.upgrade()?.policy.limit() == 0 {
            return None;
        }
        let target = self.path().join("response");
        if !target.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let mut file = File::open(target).ok()?;
        let mut prefix = [0; 32];
        file.read_exact(&mut prefix).ok()?;
        let len = file
            .metadata()
            .ok()?
            .len()
            .checked_sub(prefix.len() as u64)?;
        (key == prefix && len > 0).then_some((file, len))
    }

    pub(in crate::reader_document) fn gzip(
        &self,
        key: &[u8],
        output: &mut impl Write,
        build: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<()> {
        let Self::Disk { writing, owner, .. } = self else {
            return build(output);
        };
        let Some(reader) = owner.upgrade() else {
            return build(output);
        };
        let limit = reader.policy.limit();
        if limit == 0 {
            return build(output);
        }
        let target = self.path().join("response");
        if let Some((mut file, _)) = self.cached_gzip(key) {
            io::copy(&mut file, output)?;
            return Ok(());
        }
        // A second client must neither wait on the first client's socket
        // nor write another full copy of the same payload.
        let Ok(_writer) = writing.try_lock() else {
            return build(output);
        };
        let root = self.path().parent().unwrap();
        let size = fs::metadata(self.path().join("book"))?.len();
        if size < MIN_SIZE || size.saturating_mul(2) > limit || !disk_ok(root, size) {
            return build(output);
        }
        // A failed cache write must never truncate the HTTP response.
        struct Tee<'a, W> {
            out: &'a mut W,
            cache: Option<io::BufWriter<tempfile::NamedTempFile>>,
            left: u64,
        }
        impl<W: Write> Write for Tee<'_, W> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.out.write_all(bytes)?;
                if bytes.len() as u64 > self.left
                    || self
                        .cache
                        .as_mut()
                        .is_some_and(|f| f.write_all(bytes).is_err())
                {
                    self.cache = None;
                }
                self.left = self.left.saturating_sub(bytes.len() as u64);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.out.flush()
            }
        }
        let mut tee = Tee {
            out: output,
            cache: tempfile::NamedTempFile::new_in(self.path())
                .ok()
                .map(|file| io::BufWriter::with_capacity(128 * 1024, file)),
            left: size,
        };
        if let Some(temp) = tee.cache.as_mut()
            && temp.write_all(key).is_err()
        {
            tee.cache = None;
        }
        build(&mut tee)?;
        // A late disk error must not publish a partial response or fail HTTP.
        if let Some(cache) = tee.cache
            && let Ok(temp) = cache.into_inner()
        {
            let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
            let limit = reader.policy.limit();
            // The old response, if present, is replaced atomically.
            let old = target.symlink_metadata().map_or(0, |m| m.len());
            if limit > 0
                && room(
                    &reader,
                    root,
                    (size - tee.left + 32).saturating_sub(old),
                    limit,
                )
            {
                let _ = temp.persist(target);
            }
        }
        Ok(())
    }
}

fn parse_limit(value: &str) -> Option<u64> {
    value.trim().parse::<u64>().ok().filter(|n| *n <= 65536)
}

fn capacity(config: Option<u64>) -> u64 {
    LocalBooks::reader_cache_env_mib()
        .or(config)
        .unwrap_or(512)
        .saturating_mul(1 << 20)
}

#[cfg(target_os = "linux")]
fn disk_ok(dir: &Path, bytes: u64) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: path is NUL-terminated, statfs initializes stat on success.
    let stat = unsafe {
        if libc::statfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return false;
        }
        stat.assume_init()
    };
    !matches!(stat.f_type as u32, 0x01021994 | 0x858458f6)
        && (stat.f_bavail as u64).saturating_mul(stat.f_bsize as u64)
            > bytes.saturating_add(64 << 20)
}
#[cfg(not(target_os = "linux"))]
fn disk_ok(_dir: &Path, _bytes: u64) -> bool {
    true
}

type Entry = (Option<SystemTime>, PathBuf, u64);
fn same_book(pinned: &fs::Metadata, path: &Path) -> bool {
    let Ok(current) = path.symlink_metadata() else {
        return false;
    };
    if !current.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        current.dev() == pinned.dev() && current.ino() == pinned.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = pinned;
        true
    }
}

// A crashed gzip writer may leave a NamedTempFile behind. Call only while
// holding the exclusive book lock, or when there is no book left to pin.
fn remove_stale_temps(dir: &Path) {
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(files) = fs::read_dir(dir) else { return };
    for file in files.flatten() {
        if file.file_name().to_string_lossy().starts_with(".tmp")
            && file.file_type().is_ok_and(|kind| kind.is_file())
        {
            let _ = fs::remove_file(file.path());
        }
    }
}

fn inventory(root: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    match root.symlink_metadata() {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(entries),
        Err(err) => return Err(err),
        Ok(m) if !m.is_dir() => return Err(io::Error::other("Недоступен каталог кэша читалки")),
        _ => {}
    }
    for d in fs::read_dir(root)? {
        let d = d?;
        let id = d.file_name();
        let id = id.to_string_lossy();
        if id.len() != 64
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || !d.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let p = d.path();
        let Ok(m) = p.join("book").symlink_metadata() else {
            continue;
        };
        if !m.is_file() {
            continue;
        }
        let n = m
            .len()
            .saturating_add(p.join("response").symlink_metadata().map_or(0, |m| m.len()));
        entries.push((m.modified().ok(), p, n));
    }
    Ok(entries)
}

fn total_bytes(entries: &[Entry]) -> u64 {
    entries
        .iter()
        .fold(0, |sum, entry| sum.saturating_add(entry.2))
}

fn room(reader: &ReaderImages, root: &Path, incoming: u64, max: u64) -> bool {
    if incoming > max {
        return false;
    }
    let Ok(entries) = inventory(root) else {
        return false;
    };
    let total = incoming.saturating_add(total_bytes(&entries));
    evict(reader, entries, total, max)
}

// Caller holds WRITES. Drop only the idle manifest references before trying
// exclusive locks. An in-flight response or illustration keeps its own pin.
fn evict(reader: &ReaderImages, mut entries: Vec<Entry>, mut total: u64, max: u64) -> bool {
    if total <= max {
        return true;
    }
    reader.unpin_disk();
    entries.sort_unstable();
    for (_, dir, size) in entries {
        if total <= max {
            break;
        }
        let path = dir.join("book");
        let Ok(file) = File::open(&path) else {
            continue;
        };
        if file.try_lock().is_err() || !file.metadata().is_ok_and(|m| same_book(&m, &path)) {
            continue;
        }
        remove_stale_temps(&dir);
        let reply = dir.join("response");
        if reply.exists() && fs::remove_file(reply).is_err() {
            continue;
        }
        if fs::remove_file(path).is_ok() {
            drop(file);
            let _ = fs::remove_dir(dir);
            total = total.saturating_sub(size);
        }
    }
    total <= max
}

/// Copy privately when the configured scratch disk and the cache are on
/// different volumes. A failed copy must leave the original stage readable.
fn copy_to_cache(source: &Path, cache: &Path, target: &Path, size: u64) -> io::Result<()> {
    if !disk_ok(cache, size) {
        return Err(io::ErrorKind::StorageFull.into());
    }
    let stage = tempfile::Builder::new()
        .prefix(".extract-")
        .tempdir_in(cache)?;
    let book = stage.path().join("book");
    let input = File::open(source.join("book"))?;
    let mut output = File::create_new(&book)?;
    if io::copy(&mut input.take(size + 1), &mut output)? != size {
        return Err(io::ErrorKind::InvalidData.into());
    }
    drop(output);
    if File::open(book)?.try_lock_shared().is_err() {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    fs::rename(stage.path(), target)?;
    let _ = stage.keep();
    Ok(())
}

pub(super) fn prepare(
    reader: &Arc<ReaderImages>,
    cache: &Path,
    input: Input,
    version: &str,
) -> Result<Arc<Stage>> {
    let root = cache.join(DIRECTORY);
    let path = root.join(version);
    let enabled = reader.policy.limit() > 0;
    let valid_root = || root.symlink_metadata().is_ok_and(|m| m.is_dir());
    if enabled
        && valid_root()
        && disk_ok(cache, 0)
        && let Some(stage) = Stage::open(reader, &path)
    {
        stage.hit();
        return Ok(Arc::new(stage));
    }
    crate::book_archive::take_large_use();
    let temp = extract(cache, input, None)?.ok_or(Failure::Missing)?;
    let large = crate::book_archive::take_large_use();
    let size = temp.path().join("book").metadata()?.len();
    if enabled && (large || size >= MIN_SIZE) && size > 0 && disk_ok(cache, 0) {
        let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
        if !valid_root() && fs::create_dir(&root).is_err() {
            return Ok(Arc::new(Stage::Temporary(temp)));
        }
        if let Some(stage) = Stage::open(reader, &path) {
            return Ok(Arc::new(stage));
        }
        if path
            .join("book")
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            remove_stale_temps(&path);
            let _ = fs::remove_dir(&path);
        }
        // File locking may be unavailable on network filesystems. In that
        // case keep the temporary stage and never publish an unpinnable one.
        let can_pin = File::open(temp.path().join("book"))?
            .try_lock_shared()
            .is_ok();
        if can_pin && room(reader, &root, size, reader.policy.limit()) {
            match fs::rename(temp.path(), &path) {
                Ok(()) => {
                    let _ = temp.keep();
                }
                Err(error)
                    if error.kind() == io::ErrorKind::CrossesDevices
                        && copy_to_cache(temp.path(), cache, &path, size).is_ok() => {}
                Err(_) => return Ok(Arc::new(Stage::Temporary(temp))),
            }
            if let Some(stage) = Stage::open(reader, &path) {
                return Ok(Arc::new(stage));
            }
            return Err(io::Error::other("cannot pin cached FB2").into());
        }
    }
    Ok(Arc::new(Stage::Temporary(temp)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_volume_copy_publishes_only_a_complete_book() -> io::Result<()> {
        let source = tempfile::tempdir()?;
        let cache = tempfile::tempdir()?;
        if !disk_ok(cache.path(), 4) {
            return Ok(());
        }
        fs::write(source.path().join("book"), b"text")?;
        let target = cache.path().join("published");
        assert!(copy_to_cache(source.path(), cache.path(), &target, 5).is_err());
        assert_eq!(fs::read_dir(cache.path())?.count(), 0);
        copy_to_cache(source.path(), cache.path(), &target, 4)?;
        assert_eq!(fs::read(target.join("book"))?, b"text");
        assert_eq!(fs::read(source.path().join("book"))?, b"text");
        Ok(())
    }
    fn entry(cache: &Path, id: char, age: u64) -> PathBuf {
        let path = cache.join(DIRECTORY).join(id.to_string().repeat(64));
        fs::create_dir_all(&path).unwrap();
        let f = File::create(path.join("book")).unwrap();
        f.set_len(1024).unwrap();
        f.set_modified(SystemTime::now() - std::time::Duration::from_secs(age))
            .unwrap();
        fs::write(path.join("response"), [0u8; 128]).unwrap();
        path
    }

    #[test]
    fn response_cache_publishes_only_complete_buffered_writes() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let books = LocalBooks::default();
        let path = entry(dir.path(), 'a', 1);
        if !disk_ok(&path, MIN_SIZE) {
            return Ok(());
        }
        File::options()
            .write(true)
            .open(path.join("book"))?
            .set_len(MIN_SIZE)?;
        books
            .reader_images
            .policy
            .limit
            .store(64 * MIB, Ordering::Release);
        let stage = Stage::open(&books.reader_images, &path).unwrap();
        let mut first = Vec::new();
        stage.gzip(&[1; 32], &mut first, |out| {
            for _ in 0..2049 {
                out.write_all(&[7; 64])?;
            }
            Ok(())
        })?;
        assert_eq!(first, vec![7; 2049 * 64]);
        assert!(stage.cached_gzip(&[2; 32]).is_none());
        let (mut file, len) = stage.cached_gzip(&[1; 32]).unwrap();
        assert_eq!(len, first.len() as u64);
        let mut payload = Vec::new();
        file.read_to_end(&mut payload)?;
        assert_eq!(payload, first);
        drop(file);
        let failed = stage.gzip(&[2; 32], &mut io::sink(), |out| {
            out.write_all(b"partial")?;
            Err(io::ErrorKind::BrokenPipe.into())
        });
        assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        let mut second = Vec::new();
        stage.gzip(&[1; 32], &mut second, |_| panic!("lost cached response"))?;
        assert_eq!(first, second);
        Ok(())
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn idle_advice_preserves_reader_files_and_lru_age() {
        let dir = tempfile::tempdir().unwrap();
        let books = LocalBooks::default();
        let path = entry(dir.path(), 'a', 1);
        let stage = Stage::open(&books.reader_images, &path).unwrap();
        let book = path.join("book");
        let before = fs::metadata(&book).unwrap().modified().unwrap();
        let bytes = fs::read(&book).unwrap();
        stage.release_idle_pages();
        assert_eq!(fs::metadata(&book).unwrap().modified().unwrap(), before);
        assert_eq!(fs::read(&book).unwrap(), bytes);
        assert_eq!(fs::read(path.join("response")).unwrap(), [0; 128]);
        fs::remove_file(path.join("response")).unwrap();
        stage.release_idle_pages();
        assert!(!path.join("response").exists());
    }

    #[test]
    fn only_valid_limits_lock_the_reader_cache() {
        for invalid in ["", "  ", "-1", "512MiB", "65537"] {
            assert_eq!(parse_limit(invalid), None);
        }
        assert_eq!(parse_limit("0"), Some(0));
        assert_eq!(parse_limit(" 65536 "), Some(65536));
    }

    #[test]
    fn a_hit_refreshes_the_eviction_order_after_the_pin_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path();
        let books = LocalBooks::default();
        let a = entry(cache, 'a', 90);
        let b = entry(cache, 'b', 60);
        let active = Stage::open(&books.reader_images, &a).unwrap();
        active.hit();
        drop(active);
        let policy = &books.reader_images.policy;
        for limit in [0, 2304] {
            policy.limit.store(limit, Ordering::Release);
            assert_eq!(
                books.clean_reader_cache(cache, false).unwrap()["remaining"],
                2
            );
        }
        policy.limit.store(1152, Ordering::Release);
        assert_eq!(
            books.clean_reader_cache(cache, false).unwrap()["after"],
            1152
        );
        assert!(a.exists());
        assert!(!b.exists());
    }

    #[test]
    fn evicts_oldest_book_with_its_response_and_respects_pins() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path();
        let books = LocalBooks::default();
        let a = entry(cache, 'a', 90);
        let b = entry(cache, 'b', 60);
        fs::write(b.join(".tmpAbc123"), b"partial").unwrap();
        let c = entry(cache, 'c', 30);
        let active = Stage::open(&books.reader_images, &a).unwrap();
        active.hit();
        assert!(room(&books.reader_images, &cache.join(DIRECTORY), 0, 2304));
        assert!(!b.exists());
        assert!(c.join("response").is_file());
        let stats = books.reader_cache_stats(cache);
        assert_eq!(stats["bytes"], 2304);
        assert_eq!(stats["hits"], 1);
        assert_eq!(
            books.clean_reader_cache(cache, true).unwrap()["remaining"],
            1
        );
        assert!(a.join("book").is_file());
        assert!(a.join("response").is_file());
        drop(active);
        assert_eq!(
            books.clean_reader_cache(cache, true).unwrap()["remaining"],
            0
        );
    }

    #[test]
    fn clear_never_removes_downloads_or_other_directories() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path();
        let books = LocalBooks::default();
        let other = entry(cache, 'x', 30);
        fs::write(cache.join("download"), b"keep").unwrap();
        assert_eq!(books.clean_reader_cache(cache, true).unwrap()["removed"], 0);
        assert!(other.join("book").exists());
        assert!(cache.join("download").exists());
        assert!(!room(&books.reader_images, &cache.join(DIRECTORY), 100, 99));
    }

    #[cfg(unix)]
    #[test]
    fn refuse_to_clean_redirected_reader_root() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let book = entry(outside.path(), 'c', 60);
        std::os::unix::fs::symlink(outside.path().join(DIRECTORY), dir.path().join(DIRECTORY))
            .unwrap();
        assert!(
            LocalBooks::default()
                .clean_reader_cache(dir.path(), true)
                .is_err()
        );
        assert!(book.join("book").exists());
    }
}
