use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use crate::directory_diagnostics::ordered_entries;

pub(crate) struct Input {
    pub file: File,
    pub path: PathBuf,
    pub member: Option<String>,
}

pub(crate) fn resolve(library: &Path, folder: &str, name: &str) -> io::Result<Input> {
    Folder::resolve(library, folder)?.open(member_name(name)?)
}

pub(crate) fn member_name(name: &str) -> io::Result<String> {
    let name = relative(name)?;
    Path::new(&name).file_name().ok_or_else(invalid)?;
    Ok(name)
}

pub(crate) struct Folder {
    root: PathBuf,
    pub(crate) path: PathBuf,
    pub(crate) archived: bool,
}

// INPX often names .zip files while the library actually contains .7z.
// Share the case-insensitive fallback scan across a single page. Retain
// only requested names and the canonical library root for this page.
pub(crate) struct PageFolders {
    root: Option<(PathBuf, PathBuf)>,
    parent: Option<PathBuf>,
    names: HashMap<String, Option<std::ffi::OsString>>,
}

#[test]
fn page_uses_local_archive_names_without_reusing_file_paths_between_libraries() -> io::Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    std::fs::write(first.path().join("a.7z"), b"7z")?;
    std::fs::write(first.path().join("B.ZIP"), b"zip")?;
    std::fs::write(first.path().join("b.7z"), b"other")?;
    std::fs::write(second.path().join("b.7z"), b"second")?;
    let mut page = PageFolders::new(["a.zip", "b.zip"].into_iter());
    let mut read = |root: &Path, name: &str| -> io::Result<String> {
        let folder = Folder::resolve_with_page(root, name, Some(&mut page))?;
        std::io::read_to_string(folder.open_archive()?)
    };
    assert_eq!(read(first.path(), "a.zip")?, "7z");
    assert_eq!(read(first.path(), "b.zip")?, "zip");
    assert_eq!(read(second.path(), "b.zip")?, "second");
    // An exact match created after the scan still wins over the alias.
    std::fs::write(first.path().join("a.zip"), b"new")?;
    assert_eq!(read(first.path(), "a.zip")?, "new");
    assert!(read(first.path(), "../b.zip").is_err());
    Ok(())
}

impl PageFolders {
    pub(crate) fn new<'a>(folders: impl Iterator<Item = &'a str>) -> Self {
        Self {
            root: None,
            parent: None,
            names: folders
                .filter_map(|s| Path::new(s).file_name()?.to_str())
                .map(|s| (s.to_lowercase(), None))
                .collect(),
        }
    }

    fn canonical_root(&mut self, library: &Path) -> io::Result<PathBuf> {
        if let Some((source, root)) = &self.root
            && source == library
        {
            return Ok(root.clone());
        }
        let root = library.canonicalize()?;
        self.root = Some((library.to_owned(), root.clone()));
        Ok(root)
    }

    fn lookup(&mut self, parent: &Path, name: &str) -> io::Result<Option<PathBuf>> {
        if self.parent.as_deref() != Some(parent) {
            self.parent = None;
            self.names.values_mut().for_each(|value| *value = None);
            for entry in ordered_entries(parent)? {
                let (actual, _) = entry?;
                if let Some(slot) = self.names.get_mut(&actual.to_string_lossy().to_lowercase()) {
                    slot.get_or_insert(actual);
                }
            }
            self.parent = Some(parent.to_owned());
        }
        Ok(self.names[name].as_ref().map(|actual| parent.join(actual)))
    }
}

impl Folder {
    pub(crate) fn resolve_with_page(
        library: &Path,
        folder: &str,
        mut page: Option<&mut PageFolders>,
    ) -> io::Result<Self> {
        let folder = relative(folder)?;
        let root = match page.as_deref_mut() {
            Some(page) => page.canonical_root(library)?,
            None => library.canonicalize()?,
        };
        let path = archive_location(&root, &folder, page)?.ok_or_else(|| {
            io::Error::new(ErrorKind::NotFound, "Book folder or archive not found")
        })?;
        Ok(Self {
            archived: !path.is_dir(),
            path,
            root,
        })
    }

    // A join with an empty relative path changes the bytes used to name
    // the catalogue's portable stamps file.
    pub(crate) fn stamp_label(&self, base: &Path) -> PathBuf {
        if self.relative_path().as_os_str().is_empty() {
            base.to_owned()
        } else {
            base.join(self.relative_path())
        }
    }

    pub(crate) fn relative_file<'a>(&self, file: &'a Path) -> Option<&'a Path> {
        file.strip_prefix(&self.root).ok()
    }

    pub(crate) fn relative_path(&self) -> &Path {
        self.path
            .strip_prefix(&self.root)
            .expect("resolved within library")
    }

    pub(crate) fn resolve(library: &Path, folder: &str) -> io::Result<Self> {
        Self::resolve_with_page(library, folder, None)
    }

    pub(crate) fn open_archive(&self) -> io::Result<File> {
        open_within(&self.root, &self.path)
    }

    pub(crate) fn loose_path(&self, name: &str) -> io::Result<PathBuf> {
        existing(&self.root, &self.path.join(name))?
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "Book file not found"))
    }

    pub(crate) fn open(&self, name: String) -> io::Result<Input> {
        let (path, member) = if self.archived {
            (self.path.clone(), Some(name))
        } else {
            (self.loose_path(&name)?, None)
        };
        let file = open_within(&self.root, &path)?;
        Ok(Input { file, path, member })
    }
}

pub(crate) fn cover_inputs(library: &Path, folder: &str, file: &str) -> io::Result<Vec<Input>> {
    let folder = relative(folder)?;
    if folder.is_empty() {
        return Ok(vec![]);
    }
    let root = library.canonicalize()?;
    let archive = archive_location(&root, &folder, None)?.unwrap_or_else(|| root.join(folder));
    asset_inputs(&root, &archive, file, "covers")
}

pub(crate) fn cover_inputs_for_book(
    library: &Path,
    folder: &str,
    file: &str,
    book: &Input,
) -> io::Result<Vec<Input>> {
    if folder.is_empty() {
        return Ok(vec![]);
    }
    let (root, archive) = asset_location(library, folder, book)?;
    asset_inputs(&root, &archive, file, "covers")
}

pub(crate) fn sidecar_inputs(
    library: &Path,
    folder: &str,
    file: &str,
    book: &Input,
) -> io::Result<(Vec<Input>, Vec<Input>)> {
    if folder.is_empty() {
        return Ok((vec![], vec![]));
    }
    let (root, archive) = asset_location(library, folder, book)?;
    Ok((
        asset_inputs(&root, &archive, file, "covers")?,
        asset_inputs(&root, &archive, file, "images")?,
    ))
}

pub(crate) fn image_inputs(
    library: &Path,
    folder: &str,
    file: &str,
    book: &Input,
) -> io::Result<Vec<Input>> {
    if folder.is_empty() {
        return Ok(vec![]);
    }
    let (root, archive) = asset_location(library, folder, book)?;
    asset_inputs(&root, &archive, file, "images")
}

fn asset_location(library: &Path, folder: &str, book: &Input) -> io::Result<(PathBuf, PathBuf)> {
    let root = library.canonicalize()?;
    let archive = if book.member.is_some() {
        book.path.clone()
    } else {
        let folder = relative(folder)?;
        archive_location(&root, &folder, None)?.unwrap_or_else(|| root.join(folder))
    };
    Ok((root, archive))
}

fn asset_inputs(root: &Path, archive: &Path, file: &str, kind: &str) -> io::Result<Vec<Input>> {
    let file = relative(file)?;
    let Some(stem) = Path::new(&file).file_stem().and_then(|name| name.to_str()) else {
        return Ok(Vec::new());
    };
    let parent = root.parent().unwrap_or(root);
    let Some(archive_name) = archive.file_stem() else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    let mut visited = std::collections::HashSet::new();
    for directory in [
        archive.parent().unwrap_or(root).join(kind),
        root.join(kind),
        parent.join(kind),
    ] {
        let Ok(directory) = directory.canonicalize() else {
            continue;
        };
        if !directory.starts_with(parent) || !visited.insert(directory.clone()) {
            continue;
        }
        for ext in ["zip", "7z"] {
            let mut name = archive_name.to_os_string();
            name.push(".");
            name.push(ext);
            let path = directory.join(name);
            let Ok(Some(path)) = existing(parent, &path) else {
                continue;
            };
            if !path.is_file() {
                continue;
            }
            let Ok(file) = open_within(parent, &path) else {
                continue;
            };
            found.push(Input {
                file,
                path,
                member: Some(stem.into()),
            });
        }
    }
    Ok(found)
}
fn invalid() -> io::Error {
    io::Error::new(
        ErrorKind::PermissionDenied,
        "Путь выходит за пределы источника библиотеки",
    )
}

fn relative(value: &str) -> io::Result<String> {
    let value = value.replace('\\', "/");
    if value.starts_with('/')
        || value.bytes().any(|byte| byte == b':' || byte < 32)
        || value
            .split('/')
            .any(|part| part == ".." || cfg!(windows) && part != "." && part.ends_with(['.', ' ']))
    {
        return Err(invalid());
    }
    Ok(value)
}

pub(crate) fn within(root: &Path, path: PathBuf) -> io::Result<PathBuf> {
    if !path.starts_with(root) {
        return Err(invalid());
    }
    Ok(path)
}

fn recoverable(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

fn existing(root: &Path, candidate: &Path) -> io::Result<Option<PathBuf>> {
    existing_for_page(root, candidate, None)
}

fn existing_for_page(
    root: &Path,
    candidate: &Path,
    page: Option<&mut PageFolders>,
) -> io::Result<Option<PathBuf>> {
    match candidate.canonicalize() {
        Ok(path) => return within(root, path).map(Some),
        Err(error) if recoverable(&error) => {}
        Err(error) => return Err(error),
    }
    let Some((parent, name)) = candidate.parent().zip(candidate.file_name()) else {
        return Ok(None);
    };
    let parent = if parent == root {
        root.to_owned()
    } else {
        match parent.canonicalize() {
            Ok(parent) => within(root, parent)?,
            Err(error) if recoverable(&error) => return Ok(None),
            Err(error) => return Err(error),
        }
    };
    let name = name.to_string_lossy().to_lowercase();
    if let Some(page) = page
        && page.names.len() > 1
        && page.names.contains_key(&name)
    {
        return page
            .lookup(&parent, &name)?
            .map(|path| within(root, path.canonicalize()?))
            .transpose();
    }
    for entry in ordered_entries(&parent)? {
        let (actual, entry) = entry?;
        if actual.to_string_lossy().to_lowercase() == name {
            return within(root, entry.path().canonicalize()?).map(Some);
        }
    }
    Ok(None)
}

fn archive_location(
    root: &Path,
    folder: &str,
    page: Option<&mut PageFolders>,
) -> io::Result<Option<PathBuf>> {
    let path = Path::new(folder);
    let candidate = root.join(path);
    if let Some(found) = archive_variant(root, &candidate, page)? {
        return Ok(Some(found));
    }
    let Some(name) = path.file_name() else {
        return Ok(None);
    };
    for subdir in ["", "fb2", "books", "archives"] {
        let directory = root.join(subdir);
        for relative in [path, Path::new(name)] {
            if let Some(found) = archive_variant(root, &directory.join(relative), None)? {
                return Ok(Some(found));
            }
        }
    }
    for entry in ordered_entries(root)? {
        let (subdir, entry) = entry?;
        // Asset archives deliberately share the name of their book archive.
        // Only an explicitly selected folder may resolve into an asset directory.
        if entry.file_type()?.is_dir()
            && !["fb2", "books", "archives", "images", "covers", "authors"]
                .iter()
                .any(|name| subdir.eq_ignore_ascii_case(name))
            && let Some(found) = archive_variant(root, &entry.path().join(name), None)?
        {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn archive_variant(
    root: &Path,
    candidate: &Path,
    page: Option<&mut PageFolders>,
) -> io::Result<Option<PathBuf>> {
    if let Some(found) = existing_for_page(root, candidate, page)? {
        return Ok(Some(found));
    }
    let extension = candidate
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    if extension.eq_ignore_ascii_case("zip") {
        existing(root, &candidate.with_extension("7z"))
    } else if extension.eq_ignore_ascii_case("7z") {
        existing(root, &candidate.with_extension("zip"))
    } else {
        Ok(None)
    }
}

#[cfg(unix)]
pub(crate) fn open_within(root: &Path, path: &Path) -> io::Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
    use std::path::Component;

    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)?;
    let mut parts = path
        .strip_prefix(root)
        .map_err(|_| invalid())?
        .components()
        .peekable();
    while let Some(Component::Normal(part)) = parts.next() {
        let name = CString::new(part.as_bytes()).map_err(|_| invalid())?;
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | if parts.peek().is_some() {
                libc::O_DIRECTORY
            } else {
                0
            };
        // The parent handle stays open and each name is a single component.
        let fd = unsafe { libc::openat(file.as_raw_fd(), name.as_ptr(), flags) };
        if fd == -1 {
            return Err(io::Error::last_os_error());
        }
        // A successful openat returns a new descriptor owned by the caller.
        file = unsafe { File::from_raw_fd(fd) };
    }
    regular(file)
}

#[cfg(windows)]
pub(crate) fn open_within(root: &Path, path: &Path) -> io::Result<File> {
    use std::ffi::OsString;
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, GetFinalPathNameByHandleW,
    };

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    // A zero-length call returns the size needed for the path of this open handle.
    let size =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), std::ptr::null_mut(), 0, 0) };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0; size as usize];
    let used =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), buffer.as_mut_ptr(), size, 0) };
    if used == 0 || used >= size {
        return Err(invalid());
    }
    within(
        root,
        PathBuf::from(OsString::from_wide(&buffer[..used as usize])),
    )?;
    regular(file)
}

fn regular(file: File) -> io::Result<File> {
    let metadata = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(invalid());
        }
    }
    if !metadata.is_file() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "Book source is not a regular file",
        ));
    }
    Ok(file)
}
