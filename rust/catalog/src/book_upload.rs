use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use zip::ZipArchive;

use crate::Result;

pub const BOOK_UPLOAD_LIMIT: u64 = 64 * 1024 * 1024;
const MAX_SUBFOLDER_DEPTH: usize = 6;
const MAX_SEGMENT_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadKind {
    Fb2,
    Epub,
    Fb2Zip,
}

#[derive(Debug, Clone)]
pub struct UploadedBook {
    pub source_id: String,
    pub file_name: String,
    pub relative_path: String,
    pub size: u64,
}

fn is_reserved_windows_stem(stem: &str) -> bool {
    let upper = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "CONIN$"
            | "CONOUT$"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn sanitize_segment(raw: &str) -> Result<String> {
    let cleaned: String = raw
        .chars()
        .filter(|&ch| {
            !ch.is_control() && !matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("Некорректное имя файла или папки".into());
    }
    let truncated: String = trimmed.chars().take(MAX_SEGMENT_CHARS).collect();
    let truncated = truncated.trim().trim_matches('.');
    if truncated.is_empty() || is_reserved_windows_stem(truncated) {
        return Err("Недопустимое имя файла или папки".into());
    }
    Ok(truncated.to_owned())
}

pub fn sanitize_subfolder(raw: &str) -> Result<Vec<String>> {
    let normalized = raw.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Ok(Vec::new());
    }
    if normalized.starts_with('/') || normalized.contains(':') || normalized.contains('\0') {
        return Err("Некорректная подпапка".into());
    }
    let mut parts = Vec::new();
    for segment in normalized.split('/') {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        if segment == "." || segment == ".." {
            return Err("Некорректная подпапка".into());
        }
        parts.push(sanitize_segment(segment)?);
        if parts.len() > MAX_SUBFOLDER_DEPTH {
            return Err("Слишком глубокая вложенность подпапок".into());
        }
    }
    Ok(parts)
}

pub fn sanitize_filename(raw: &str) -> Result<(String, UploadKind)> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    let lower = base.to_ascii_lowercase();
    let (stem, kind) = if lower.ends_with(".fb2.zip") {
        (&base[..base.len() - 8], UploadKind::Fb2Zip)
    } else if lower.ends_with(".fb2") {
        (&base[..base.len() - 4], UploadKind::Fb2)
    } else if lower.ends_with(".epub") {
        (&base[..base.len() - 5], UploadKind::Epub)
    } else {
        return Err("Поддерживаются только файлы FB2, EPUB и FB2.ZIP".into());
    };
    let safe_stem = sanitize_segment(stem)?;
    Ok((safe_stem, kind))
}

fn looks_like_fb2_bytes(head: &[u8]) -> bool {
    if head.is_empty() {
        return false;
    }
    let ascii_lower: Vec<u8> = if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF])
    {
        let big_endian = head[0] == 0xFE;
        let (pairs, _) = head[2..].as_chunks::<2>();
        pairs
            .iter()
            .map(|pair| {
                let code = if big_endian {
                    u16::from_be_bytes(*pair)
                } else {
                    u16::from_le_bytes(*pair)
                };
                if code < 128 {
                    (code as u8).to_ascii_lowercase()
                } else {
                    b' '
                }
            })
            .collect()
    } else {
        head.iter().map(u8::to_ascii_lowercase).collect()
    };
    ascii_lower
        .windows(12)
        .any(|window| window == b"<fictionbook")
}

fn validate_fb2(file: &mut File) -> Result<()> {
    file.seek(SeekFrom::Start(0))?;
    let mut head = vec![0u8; 16 * 1024];
    let read = file.read(&mut head)?;
    head.truncate(read);
    if !looks_like_fb2_bytes(&head) {
        return Err("Файл не похож на корректный FB2".into());
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(())
}

fn validate_epub(file: &mut File) -> Result<()> {
    file.seek(SeekFrom::Start(0))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)
        .map_err(|_| "Файл не является корректным EPUB")?;
    if &magic != b"PK\x03\x04" {
        return Err("Файл не является корректным EPUB".into());
    }
    file.seek(SeekFrom::Start(0))?;
    let mut archive = ZipArchive::new(&mut *file).map_err(|_| "Не удалось открыть архив EPUB")?;
    if archive.by_name("META-INF/container.xml").is_err() {
        return Err("В EPUB отсутствует META-INF/container.xml".into());
    }
    drop(archive);
    file.seek(SeekFrom::Start(0))?;
    Ok(())
}

#[cfg(unix)]
mod dir_pin {
    use std::ffi::CString;
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use crate::{Result, crypto_support};

    fn to_cstring(bytes: &[u8]) -> Result<CString> {
        CString::new(bytes).map_err(|_| "Некорректное имя файла или папки".into())
    }

    pub(super) struct PinnedDir {
        fd: OwnedFd,
    }

    struct TempCleanup<'a> {
        dir: &'a PinnedDir,
        name: Option<CString>,
    }

    impl Drop for TempCleanup<'_> {
        fn drop(&mut self) {
            if let Some(name) = self.name.take() {
                unsafe {
                    libc::unlinkat(self.dir.fd.as_raw_fd(), name.as_ptr(), 0);
                }
            }
        }
    }

    impl PinnedDir {
        pub(super) fn open(root: &Path, parts: &[String]) -> Result<Self> {
            let root_c = to_cstring(root.as_os_str().as_bytes())?;
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            let raw = unsafe { libc::open(root_c.as_ptr(), flags) };
            if raw < 0 {
                return Err("Папка источника недоступна".into());
            }
            let mut dir = unsafe { OwnedFd::from_raw_fd(raw) };
            for segment in parts {
                let seg_c = to_cstring(segment.as_bytes())?;
                let mk = unsafe { libc::mkdirat(dir.as_raw_fd(), seg_c.as_ptr(), 0o755) };
                if mk < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::AlreadyExists {
                        return Err(err.into());
                    }
                }
                let next = unsafe { libc::openat(dir.as_raw_fd(), seg_c.as_ptr(), flags) };
                if next < 0 {
                    return Err("Целевая подпапка недоступна".into());
                }
                dir = unsafe { OwnedFd::from_raw_fd(next) };
            }
            Ok(Self { fd: dir })
        }

        pub(super) fn write_and_publish(
            &self,
            stem: &str,
            ext: &str,
            write_fn: impl FnOnce(&mut File) -> Result<u64>,
        ) -> Result<(String, u64)> {
            let mut temp_file = None;
            let mut temp_name = None;
            let open_flags =
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            for _ in 0..32 {
                let suffix = crypto_support::hex(&crypto_support::random::<8>()?);
                let name = format!(".inpx-upload-{suffix}.tmp");
                let c_name = to_cstring(name.as_bytes())?;
                let fd = unsafe {
                    libc::openat(
                        self.fd.as_raw_fd(),
                        c_name.as_ptr(),
                        open_flags,
                        0o644 as libc::c_uint,
                    )
                };
                if fd >= 0 {
                    temp_file = Some(unsafe { File::from_raw_fd(fd) });
                    temp_name = Some(c_name);
                    break;
                }
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::AlreadyExists {
                    return Err(err.into());
                }
            }
            let mut file = temp_file.ok_or("Не удалось создать временный файл")?;
            let tmp_c = temp_name.ok_or("Не удалось создать временный файл")?;
            let cleanup = TempCleanup {
                dir: self,
                name: Some(tmp_c.clone()),
            };
            let size = write_fn(&mut file)?;
            file.sync_all()?;
            drop(file);

            for attempt in 0u32..1000 {
                let candidate = if attempt == 0 {
                    format!("{stem}.{ext}")
                } else {
                    format!("{stem} ({}).{ext}", attempt + 1)
                };
                let target_c = to_cstring(candidate.as_bytes())?;
                let published = unsafe {
                    libc::linkat(
                        self.fd.as_raw_fd(),
                        tmp_c.as_ptr(),
                        self.fd.as_raw_fd(),
                        target_c.as_ptr(),
                        0,
                    )
                };
                // Some USB and network filesystems cannot create hardlinks.
                // Keep both the pinned directory and atomic no-overwrite semantics.
                #[cfg(target_os = "linux")]
                let published = if published != 0
                    && matches!(
                        io::Error::last_os_error().raw_os_error(),
                        Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS)
                    ) {
                    unsafe {
                        libc::syscall(
                            libc::SYS_renameat2,
                            self.fd.as_raw_fd(),
                            tmp_c.as_ptr(),
                            self.fd.as_raw_fd(),
                            target_c.as_ptr(),
                            libc::RENAME_NOREPLACE,
                        ) as i32
                    }
                } else {
                    published
                };
                if published == 0 {
                    drop(cleanup);
                    unsafe {
                        libc::fsync(self.fd.as_raw_fd());
                    }
                    return Ok((candidate, size));
                }
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::AlreadyExists {
                    return Err(err.into());
                }
            }
            Err("Слишком много файлов с таким именем в папке".into())
        }
    }
}

#[cfg(windows)]
mod dir_pin {
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::mem::{offset_of, size_of};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileDispositionInfo, SetFileInformationByHandle,
    };

    use crate::{Result, crypto_support};

    const DELETE_ACCESS: u32 = 0x0001_0000;
    const SYNCHRONIZE_ACCESS: u32 = 0x0010_0000;
    const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;
    const FILE_CREATE: u32 = 0x0000_0002;
    const FILE_OPEN_IF: u32 = 0x0000_0003;
    const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
    const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
    const FILE_NON_DIRECTORY_FILE: u32 = 0x0000_0040;
    const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_RENAME_INFORMATION: u32 = 10;
    const STATUS_OBJECT_NAME_COLLISION: i32 = 0xC000_0035u32 as i32;
    const STATUS_NOT_SUPPORTED: i32 = 0xC000_00BBu32 as i32;

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u16,
    }

    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root_directory: HANDLE,
        object_name: *mut UnicodeString,
        attributes: u32,
        security_descriptor: *mut c_void,
        security_quality_of_service: *mut c_void,
    }

    #[repr(C)]
    struct IoStatusBlock {
        status_or_pointer: *mut c_void,
        information: usize,
    }

    #[repr(C)]
    struct FileRenameInfoPrefix {
        flags: u32,
        root_directory: HANDLE,
        file_name_length: u32,
        file_name: [u16; 1],
    }

    #[repr(C)]
    struct FileDispositionFlag {
        delete_file: u8,
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtCreateFile(
            file_handle: *mut HANDLE,
            desired_access: u32,
            object_attributes: *mut ObjectAttributes,
            io_status_block: *mut IoStatusBlock,
            allocation_size: *mut i64,
            file_attributes: u32,
            share_access: u32,
            create_disposition: u32,
            create_options: u32,
            ea_buffer: *mut c_void,
            ea_length: u32,
        ) -> i32;

        fn NtSetInformationFile(
            file_handle: HANDLE,
            io_status_block: *mut IoStatusBlock,
            file_information: *mut c_void,
            length: u32,
            file_information_class: u32,
        ) -> i32;
    }

    fn nt_open_relative(
        dir: &OwnedHandle,
        name: &str,
        desired_access: u32,
        file_attributes: u32,
        share_access: u32,
        create_disposition: u32,
        create_options: u32,
    ) -> std::result::Result<File, i32> {
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        let byte_len = wide
            .len()
            .checked_mul(2)
            .and_then(|n| u16::try_from(n).ok())
            .ok_or(-1i32)?;
        let mut object_name = UnicodeString {
            length: byte_len,
            maximum_length: byte_len,
            buffer: wide.as_mut_ptr(),
        };
        let mut attrs = ObjectAttributes {
            length: size_of::<ObjectAttributes>() as u32,
            root_directory: dir.as_raw_handle(),
            object_name: &raw mut object_name,
            attributes: OBJ_CASE_INSENSITIVE,
            security_descriptor: ptr::null_mut(),
            security_quality_of_service: ptr::null_mut(),
        };
        let mut iosb = IoStatusBlock {
            status_or_pointer: ptr::null_mut(),
            information: 0,
        };
        let mut handle: HANDLE = ptr::null_mut();
        let status = unsafe {
            NtCreateFile(
                &raw mut handle,
                desired_access,
                &raw mut attrs,
                &raw mut iosb,
                ptr::null_mut(),
                file_attributes,
                share_access,
                create_disposition,
                create_options,
                ptr::null_mut(),
                0,
            )
        };
        if status < 0 {
            return Err(status);
        }
        Ok(unsafe { File::from_raw_handle(handle) })
    }

    fn nt_rename_with_root(file: &File, root: HANDLE, candidate: &str) -> io::Result<i32> {
        let wide: Vec<u16> = candidate.encode_utf16().collect();
        let name_bytes = wide
            .len()
            .checked_mul(2)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "name too long"))?;
        let header_offset = offset_of!(FileRenameInfoPrefix, file_name);
        let total_bytes = header_offset + (wide.len() + 1) * 2;
        let words = total_bytes.div_ceil(size_of::<usize>());
        let mut buf = vec![0usize; words];
        let base = buf.as_mut_ptr().cast::<u8>();
        let mut iosb = IoStatusBlock {
            status_or_pointer: ptr::null_mut(),
            information: 0,
        };
        let status = unsafe {
            let header = base.cast::<FileRenameInfoPrefix>();
            (*header).flags = 0;
            (*header).root_directory = root;
            (*header).file_name_length = name_bytes;
            let dst = base.add(header_offset).cast::<u16>();
            ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            *dst.add(wide.len()) = 0;
            NtSetInformationFile(
                file.as_raw_handle(),
                &raw mut iosb,
                base.cast(),
                total_bytes as u32,
                FILE_RENAME_INFORMATION,
            )
        };
        Ok(status)
    }

    fn rename_in_dir(file: &File, dir: &OwnedHandle, candidate: &str) -> io::Result<()> {
        let mut status = nt_rename_with_root(file, dir.as_raw_handle(), candidate)?;
        if status == STATUS_NOT_SUPPORTED {
            // Remote SMB shares reject non-null RootDirectory; bare filename stays in the same dir.
            status = nt_rename_with_root(file, ptr::null_mut(), candidate)?;
        }
        if status >= 0 {
            return Ok(());
        }
        if status == STATUS_OBJECT_NAME_COLLISION {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        Err(io::Error::other(format!(
            "NtSetInformationFile failed (0x{:08x})",
            status as u32
        )))
    }

    struct TempCleanup {
        file: Option<File>,
    }

    impl Drop for TempCleanup {
        fn drop(&mut self) {
            if let Some(file) = self.file.take() {
                let info = FileDispositionFlag { delete_file: 1 };
                unsafe {
                    SetFileInformationByHandle(
                        file.as_raw_handle(),
                        FileDispositionInfo,
                        (&raw const info).cast(),
                        size_of::<FileDispositionFlag>() as u32,
                    );
                }
            }
        }
    }

    pub(super) struct PinnedDir {
        handle: OwnedHandle,
    }

    impl PinnedDir {
        pub(super) fn open(root: &Path, parts: &[String]) -> Result<Self> {
            let dir_access = FILE_LIST_DIRECTORY
                | FILE_ADD_FILE
                | FILE_ADD_SUBDIRECTORY
                | FILE_READ_ATTRIBUTES
                | SYNCHRONIZE_ACCESS;
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
            let root_file = OpenOptions::new()
                .access_mode(dir_access)
                .share_mode(share)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(root)
                .map_err(|_| "Папка источника недоступна")?;
            let root_meta = root_file
                .metadata()
                .map_err(|_| "Папка источника недоступна")?;
            if !root_meta.is_dir()
                || (root_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                return Err("Папка источника недоступна".into());
            }
            let mut dir = OwnedHandle::from(root_file);
            let dir_options =
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
            for segment in parts {
                let next_file = nt_open_relative(
                    &dir,
                    segment,
                    dir_access,
                    FILE_ATTRIBUTE_DIRECTORY,
                    share,
                    FILE_OPEN_IF,
                    dir_options,
                )
                .map_err(|_| "Целевая подпапка недоступна")?;
                let meta = next_file
                    .metadata()
                    .map_err(|_| "Целевая подпапка недоступна")?;
                if !meta.is_dir() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    return Err("Целевая подпапка недоступна".into());
                }
                dir = OwnedHandle::from(next_file);
            }
            Ok(Self { handle: dir })
        }

        pub(super) fn write_and_publish(
            &self,
            stem: &str,
            ext: &str,
            write_fn: impl FnOnce(&mut File) -> Result<u64>,
        ) -> Result<(String, u64)> {
            let file_access = GENERIC_READ | GENERIC_WRITE | DELETE_ACCESS | SYNCHRONIZE_ACCESS;
            let file_options =
                FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
            let mut created = None;
            for _ in 0..32 {
                let suffix = crypto_support::hex(&crypto_support::random::<8>()?);
                let name = format!(".inpx-upload-{suffix}.tmp");
                match nt_open_relative(
                    &self.handle,
                    &name,
                    file_access,
                    FILE_ATTRIBUTE_NORMAL,
                    0,
                    FILE_CREATE,
                    file_options,
                ) {
                    Ok(file) => {
                        created = Some(file);
                        break;
                    }
                    Err(status) if status == STATUS_OBJECT_NAME_COLLISION => continue,
                    Err(status) => {
                        return Err(io::Error::other(format!(
                            "Не удалось создать временный файл (0x{:08x})",
                            status as u32
                        ))
                        .into());
                    }
                }
            }
            let mut guard = TempCleanup {
                file: Some(created.ok_or("Не удалось создать временный файл")?),
            };
            let size = {
                let file = guard.file.as_mut().expect("temp file present");
                let size = write_fn(file)?;
                file.sync_all()?;
                size
            };

            for attempt in 0u32..1000 {
                let candidate = if attempt == 0 {
                    format!("{stem}.{ext}")
                } else {
                    format!("{stem} ({}).{ext}", attempt + 1)
                };
                let result = rename_in_dir(
                    guard.file.as_ref().expect("temp file present"),
                    &self.handle,
                    &candidate,
                );
                match result {
                    Ok(()) => {
                        let published = guard.file.take();
                        drop(published);
                        return Ok((candidate, size));
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error.into()),
                }
            }
            Err("Слишком много файлов с таким именем в папке".into())
        }
    }
}

pub fn open_staged_upload() -> io::Result<File> {
    crate::scratch::custom().map_or_else(tempfile::tempfile, tempfile::tempfile_in)
}

pub fn commit_uploaded_book(
    root: &Path,
    source_id: &str,
    subfolder: &str,
    original_name: &str,
    mut staged: File,
) -> Result<UploadedBook> {
    let (stem, kind) = sanitize_filename(original_name)?;
    let parts = sanitize_subfolder(subfolder)?;
    let target_dir = dir_pin::PinnedDir::open(root, &parts)?;

    let staged_len = staged.metadata()?.len();
    if staged_len == 0 || staged_len > BOOK_UPLOAD_LIMIT {
        return Err("Некорректный размер файла книги".into());
    }

    let (file_name, size) = match kind {
        UploadKind::Fb2 => {
            validate_fb2(&mut staged)?;
            target_dir.write_and_publish(&stem, "fb2", |out| Ok(io::copy(&mut staged, out)?))?
        }
        UploadKind::Epub => {
            validate_epub(&mut staged)?;
            target_dir.write_and_publish(&stem, "epub", |out| Ok(io::copy(&mut staged, out)?))?
        }
        UploadKind::Fb2Zip => {
            staged.seek(SeekFrom::Start(0))?;
            let mut archive =
                ZipArchive::new(&mut staged).map_err(|_| "Не удалось открыть архив FB2.ZIP")?;
            let mut fb2_index = None;
            for index in 0..archive.len() {
                let entry = archive.by_index(index)?;
                if entry.is_dir() {
                    continue;
                }
                if entry.name()?.to_ascii_lowercase().ends_with(".fb2") {
                    if fb2_index.is_some() {
                        return Err("В архиве FB2.ZIP должен быть один файл FB2".into());
                    }
                    fb2_index = Some(index);
                }
            }
            let index = fb2_index.ok_or("В архиве не найден файл FB2")?;
            let entry = archive.by_index(index)?;
            target_dir.write_and_publish(&stem, "fb2", |out| {
                let copied = io::copy(&mut entry.take(BOOK_UPLOAD_LIMIT + 1), out)?;
                if copied == 0 || copied > BOOK_UPLOAD_LIMIT {
                    return Err("Распакованный FB2 превышает допустимый размер".into());
                }
                out.flush()?;
                validate_fb2(out)?;
                Ok(copied)
            })?
        }
    };
    let relative_path = if parts.is_empty() {
        file_name.clone()
    } else {
        format!("{}/{file_name}", parts.join("/"))
    };
    Ok(UploadedBook {
        source_id: source_id.to_owned(),
        file_name,
        relative_path,
        size,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek, SeekFrom, Write};

    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;

    use super::{commit_uploaded_book, sanitize_filename, sanitize_subfolder};

    #[test]
    fn sanitizes_names_and_rejects_traversal() {
        assert!(sanitize_filename("book.pdf").is_err());
        assert!(sanitize_filename("CON.fb2").is_err());
        for name in [
            "CON.part1.fb2",
            "conin$.fb2",
            "CONOUT$.part2.epub",
            "LPT1 .a.epub",
        ] {
            assert!(sanitize_filename(name).is_err(), "{name}");
        }
        assert!(sanitize_subfolder("valid/CON.books").is_err());
        assert!(sanitize_subfolder("../etc").is_err());
        assert!(sanitize_subfolder("/abs").is_err());
        assert_eq!(
            sanitize_subfolder("Фантастика\\Новое/").unwrap(),
            vec!["Фантастика", "Новое"]
        );
    }

    #[test]
    fn commits_fb2_fb2_zip_and_deduplicates_collisions() {
        let dir = tempdir().unwrap();
        let fb2 = concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<FictionBook><body></body></FictionBook>"
        )
        .as_bytes();

        let mut f1 = tempfile::tempfile().unwrap();
        f1.write_all(fb2).unwrap();
        let first = commit_uploaded_book(dir.path(), "own", "SciFi", "Dune.fb2", f1).unwrap();
        assert_eq!(first.relative_path, "SciFi/Dune.fb2");

        let mut f2 = tempfile::tempfile().unwrap();
        f2.write_all(fb2).unwrap();
        let second = commit_uploaded_book(dir.path(), "own", "SciFi", "Dune.fb2", f2).unwrap();
        assert_eq!(second.relative_path, "SciFi/Dune (2).fb2");

        let mut zip_file = tempfile::tempfile().unwrap();
        {
            let mut writer = zip::ZipWriter::new(&mut zip_file);
            writer
                .start_file("é.txt", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"sidecar").unwrap();
            writer
                .start_file("nested.fb2", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(fb2).unwrap();
            writer.finish().unwrap();
        }
        // A legacy sidecar with an incorrect UTF-8 flag must not hide the book.
        zip_file.rewind().unwrap();
        let mut bytes = Vec::new();
        zip_file.read_to_end(&mut bytes).unwrap();
        let mut changed = 0;
        for (i, name) in bytes.windows(6).enumerate() {
            if name == "é.txt".as_bytes() {
                zip_file.seek(SeekFrom::Start(i as u64)).unwrap();
                zip_file.write_all(&[0xff, 0xfe]).unwrap();
                changed += 1;
            }
        }
        assert_eq!(changed, 2);
        zip_file.rewind().unwrap();
        let from_zip =
            commit_uploaded_book(dir.path(), "own", "", "Archive.fb2.zip", zip_file).unwrap();
        assert_eq!(from_zip.relative_path, "Archive.fb2");

        let mut bad = tempfile::tempfile().unwrap();
        bad.write_all(b"not xml at all").unwrap();
        assert!(commit_uploaded_book(dir.path(), "own", "", "bad.fb2", bad).is_err());
    }

    #[test]
    fn commits_fb2_in_nested_subfolder() {
        let dir = tempdir().unwrap();
        let body = b"<?xml version=\"1.0\"?><FictionBook><body><p>Hello</p></body></FictionBook>";
        let mut f = tempfile::tempfile().unwrap();
        f.write_all(body).unwrap();
        let saved = commit_uploaded_book(dir.path(), "own", "Новое/2026", "Novel.fb2", f).unwrap();
        assert_eq!(saved.relative_path, "Новое/2026/Novel.fb2");
        assert!(dir.path().join("Новое/2026/Novel.fb2").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_subfolder_with_openat_nofollow() {
        use std::os::unix::fs::symlink;

        let dir = tempdir().unwrap();
        let outside = tempdir().unwrap();
        symlink(outside.path(), dir.path().join("escape")).unwrap();
        let mut f = tempfile::tempfile().unwrap();
        let body = b"<FictionBook><body></body></FictionBook>";
        f.write_all(body).unwrap();
        assert!(commit_uploaded_book(dir.path(), "own", "escape", "book.fb2", f).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn rejects_junction_subfolder_with_reparse_check() {
        use std::process::Command;

        let dir = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let junction = dir.path().join("escape");
        let status = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                junction.to_str().unwrap(),
                outside.path().to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success());
        let mut f = tempfile::tempfile().unwrap();
        let body = b"<FictionBook><body></body></FictionBook>";
        f.write_all(body).unwrap();
        assert!(commit_uploaded_book(dir.path(), "own", "escape", "book.fb2", f).is_err());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}
