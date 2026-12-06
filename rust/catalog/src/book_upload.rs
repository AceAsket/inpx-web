use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;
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
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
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

fn ensure_target_dir(root: &Path, parts: &[String]) -> Result<PathBuf> {
    let root_meta = fs::symlink_metadata(root).map_err(|_| "Папка источника недоступна")?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
        return Err("Папка источника недоступна".into());
    }
    let mut current = root.to_path_buf();
    for segment in parts {
        current.push(segment);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if !meta.is_dir() || meta.file_type().is_symlink() {
                    return Err("Целевая подпапка недоступна".into());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(current)
}

fn persist_unique(temp: NamedTempFile, dir: &Path, stem: &str, ext: &str) -> Result<String> {
    temp.as_file().sync_all()?;
    let mut temp = temp;
    for attempt in 0u32..1000 {
        let candidate = if attempt == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem} ({}).{ext}", attempt + 1)
        };
        let target = dir.join(&candidate);
        match temp.persist_noclobber(&target) {
            Ok(_) => {
                let _ = crate::atomic_file::sync_directory(dir);
                return Ok(candidate);
            }
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                temp = error.file;
            }
            Err(error) => return Err(error.error.into()),
        }
    }
    Err("Слишком много файлов с таким именем в папке".into())
}

pub fn open_staged_upload() -> io::Result<File> {
    tempfile::tempfile()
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
    let target_dir = ensure_target_dir(root, &parts)?;

    let staged_len = staged.metadata()?.len();
    if staged_len == 0 || staged_len > BOOK_UPLOAD_LIMIT {
        return Err("Некорректный размер файла книги".into());
    }

    let (final_ext, mut temp, size) = match kind {
        UploadKind::Fb2 => {
            validate_fb2(&mut staged)?;
            let mut temp = NamedTempFile::new_in(&target_dir)?;
            let copied = io::copy(&mut staged, &mut temp)?;
            ("fb2", temp, copied)
        }
        UploadKind::Epub => {
            validate_epub(&mut staged)?;
            let mut temp = NamedTempFile::new_in(&target_dir)?;
            let copied = io::copy(&mut staged, &mut temp)?;
            ("epub", temp, copied)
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
                if entry.name().to_ascii_lowercase().ends_with(".fb2") {
                    if fb2_index.is_some() {
                        return Err("В архиве FB2.ZIP должен быть один файл FB2".into());
                    }
                    fb2_index = Some(index);
                }
            }
            let index = fb2_index.ok_or("В архиве не найден файл FB2")?;
            let entry = archive.by_index(index)?;
            let mut temp = NamedTempFile::new_in(&target_dir)?;
            let copied = io::copy(&mut entry.take(BOOK_UPLOAD_LIMIT + 1), &mut temp)?;
            if copied == 0 || copied > BOOK_UPLOAD_LIMIT {
                return Err("Распакованный FB2 превышает допустимый размер".into());
            }
            temp.flush()?;
            validate_fb2(temp.as_file_mut())?;
            ("fb2", temp, copied)
        }
    };
    temp.flush()?;
    let file_name = persist_unique(temp, &target_dir, &stem, final_ext)?;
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
    use std::io::{Seek, SeekFrom, Write};

    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;

    use super::{commit_uploaded_book, sanitize_filename, sanitize_subfolder};

    #[test]
    fn sanitizes_names_and_rejects_traversal() {
        assert!(sanitize_filename("book.pdf").is_err());
        assert!(sanitize_filename("CON.fb2").is_err());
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
                .start_file("nested.fb2", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(fb2).unwrap();
            writer.finish().unwrap();
        }
        zip_file.seek(SeekFrom::Start(0)).unwrap();
        let from_zip =
            commit_uploaded_book(dir.path(), "own", "", "Archive.fb2.zip", zip_file).unwrap();
        assert_eq!(from_zip.relative_path, "Archive.fb2");

        let mut bad = tempfile::tempfile().unwrap();
        bad.write_all(b"not xml at all").unwrap();
        assert!(commit_uploaded_book(dir.path(), "own", "", "bad.fb2", bad).is_err());
    }
}
