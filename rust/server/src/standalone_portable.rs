//! Paths for a standalone installation that moves as a unit.
//! Only index labels may refer to a previous drive, never file operations.
use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

use inpx_catalog::{Result, library_sources::Source};
use serde_json::Value;

// cmd can start the executable through an 8.3 alias while the UI supplies
// long names. Expand the existing prefix even for a not-yet-created log,
// temp directory or tool. A missing previous volume keeps its old spelling.
pub(super) fn comparison_path(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    for parent in path.ancestors() {
        match inpx_catalog::realpath(parent) {
            Ok(mut long) => {
                if parent != path {
                    long.push(path.strip_prefix(parent).expect("ancestor of path"));
                }
                return Cow::Owned(long);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => break,
        }
    }
    Cow::Borrowed(path)
}

// A double click on the original executable must not switch a portable
// installation back to the caller's working directory or a different index.
pub(super) fn installed(exe: &Path, args: &super::Args) -> bool {
    let data = exe.join(".inpx-web");
    let path = data.join("config.json");
    let same = |value: &str, expected: &Path| {
        let value = Path::new(value);
        value == expected
            || matches!(
                (value.canonicalize(), expected.canonicalize()),
                (Ok(actual), Ok(default)) if actual == default
            )
    };
    if args.nonempty("--config").is_some_and(|p| !same(p, &path))
        || args
            .nonempty("--data-dir")
            .or_else(|| args.nonempty("--app-dir"))
            .is_some_and(|p| !same(p, &data))
    {
        return false;
    }
    std::fs::read(&path)
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice::<Value>(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .ok()
        })
        .is_some_and(|cfg| {
            cfg["portableIndexBase"].is_string()
                && cfg["dataDir"].as_str().is_some_and(|dir| {
                    Path::new(dir) == Path::new(".inpx-web")
                        || (Path::new(dir).is_absolute() && same(dir, &data))
                })
        })
}

// Runtime tools, logs and other installation settings stay local.
fn relative(path: &Path, base: &Path) -> Option<PathBuf> {
    if let Ok(tail) = path.strip_prefix(base) {
        return Some(if tail.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            tail.to_owned()
        });
    }
    let tail = path.strip_prefix(base.parent()?).ok()?;
    Some(Path::new("..").join(tail))
}

// A library can be several levels away. Keep unrelated volumes and UNC
// shares external. On Unix compare the device with the common ancestor
// as well, so two sibling mount points don't become one portable library.
fn library_relative(path: &Path, base: &Path, _exe: &Path) -> Option<PathBuf> {
    // On Unix even a single ".." can leave a mount point.
    if let Some(local) = relative(path, base)
        && (!cfg!(unix) || !local.starts_with(".."))
    {
        return Some(local);
    }
    #[cfg(windows)]
    if !matches!(base.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return None;
    }
    let mut up = PathBuf::new();
    for ancestor in base.ancestors().skip(1) {
        up.push("..");
        #[cfg(unix)]
        if ancestor.parent().is_none() {
            break;
        }
        if let Ok(tail) = path.strip_prefix(ancestor) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                // During direct migration the old mount may be gone. Verify the
                // same layout on the new disk, including the common ancestor.
                let root = if base != _exe && !base.try_exists().ok()? {
                    _exe
                } else {
                    base
                };
                let common = root.ancestors().nth(up.components().count())?;
                common.parent()?;
                let device = root.metadata().ok()?.dev();
                if common.metadata().ok()?.dev() != device
                    || common.join(tail).metadata().ok()?.dev() != device
                {
                    return None;
                }
            }
            return Some(up.join(tail));
        }
    }
    None
}

fn portable_path(value: &mut Value, base: &Path, library_exe: Option<&Path>) -> bool {
    let resolve = |path: &Path| match library_exe {
        Some(exe) => library_relative(path, base, exe),
        None => relative(path, base),
    };
    if let Some(path) = value.as_str().map(Path::new)
        && path.is_absolute()
        && let Some(local) = resolve(&comparison_path(path))
        && let Some(name) = local.to_str()
    {
        *value = name.into();
        return true;
    }
    false
}

fn portable_tool(value: &mut Value, base: &Path) -> bool {
    if !portable_path(value, base, None) {
        return false;
    }
    // A plain file name means "search PATH" to Tool::find.
    if let Some(name) = value.as_str()
        && Path::new(name).components().count() == 1
    {
        *value = Path::new(".").join(name).to_string_lossy().as_ref().into();
    }
    true
}

pub(super) fn paths(config: &mut Value, base: &Path) -> bool {
    paths_from(config, base, base)
}

fn paths_from(config: &mut Value, base: &Path, exe: &Path) -> bool {
    let base = &*comparison_path(base);
    let mut changed = false;
    for key in [
        "libDir",
        "inpx",
        "inpxFilterFile",
        "tempDir",
        "logDir",
        "fb2cngConfigPath",
    ] {
        if let Some(path) = config.get_mut(key) {
            changed |= portable_path(path, base, matches!(key, "libDir" | "inpx").then_some(exe));
        }
    }
    if let Some(path) = config.get_mut("kindlingPath") {
        changed |= portable_tool(path, base);
    }
    if let Some(tools) = config
        .get_mut("converterPaths")
        .and_then(Value::as_object_mut)
    {
        for value in tools.values_mut() {
            let paths = match value {
                Value::Array(paths) => paths.as_mut_slice(),
                path => std::slice::from_mut(path),
            };
            for path in paths {
                changed |= portable_tool(path, base);
            }
        }
    }
    if let Some(rows) = config
        .get_mut("librarySources")
        .and_then(Value::as_array_mut)
    {
        for row in rows {
            for key in ["libDir", "libraryDir", "inpx", "inpxFile"] {
                if let Some(path) = row.get_mut(key) {
                    changed |= portable_path(path, base, Some(exe));
                }
            }
        }
    }
    changed
}

pub(super) fn configure(
    config: &mut Value,
    exe: &Path,
    data: &Path,
    args: &super::Args,
) -> Result<bool> {
    let mut changed = false;
    let previous = config["dataDir"]
        .as_str()
        .map(Path::new)
        .filter(|dir| dir.is_absolute() && dir.file_name() == data.file_name())
        .and_then(Path::parent)
        .unwrap_or(exe)
        .to_owned();
    if !config["portableIndexBase"].is_string() {
        // Preserve the label already embedded in every RC22 book record.
        // New catalogues use relative labels and need no drive letter.
        let label = if data.join("db/catalogue.json").try_exists()? {
            &previous
        } else {
            Path::new(".")
        };
        config["portableIndexBase"] = serde_json::to_value(label)?;
        paths_from(config, &previous, exe);
        changed = true;
    }
    // Keep an initial single-library setup usable via the launcher. Subsequent
    // command-line overrides remain temporary, as in a regular installation.
    if config["librarySources"]
        .as_array()
        .is_none_or(Vec::is_empty)
        && ["libDir", "inpx"]
            .iter()
            .all(|key| config[*key].as_str().is_none_or(str::is_empty))
        && args.nonempty("--library-sources").is_none()
        && config["remoteLib"].is_null()
    {
        for (field, flag) in [("libDir", "--lib-dir"), ("inpx", "--inpx")] {
            if let Some(value) = args.nonempty(flag) {
                config[field] = value.into();
                changed = true;
            }
        }
    }
    let local = relative(&comparison_path(data), &comparison_path(exe));
    let local_data = serde_json::to_value(local.as_deref().unwrap_or(data))?;
    if config["dataDir"] != local_data {
        config["dataDir"] = local_data;
        changed = true;
    }
    Ok(paths(config, exe) || changed)
}

pub(super) fn label_sources(sources: &mut [Source], exe: &Path, config: &Value) {
    let exe = &*comparison_path(exe);
    let legacy = config["portableIndexBase"]
        .as_str()
        .map(Path::new)
        .filter(|p| p.is_absolute());
    for source in sources {
        if let Some(local) = library_relative(&comparison_path(&source.lib_dir), exe, exe) {
            source.index_dir = Some(if let Some(old) = legacy {
                let mut label = old.to_owned();
                for part in local.components() {
                    match part {
                        Component::ParentDir => {
                            label.pop();
                        }
                        Component::CurDir => {}
                        _ => label.push(part),
                    }
                }
                label
            } else {
                local
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn autodetect_only_the_local_installation() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join(".inpx-web");
        fs::create_dir(&data).unwrap();
        let config = data.join("config.json");
        let mut args = super::super::Args::default();
        fs::write(&config, br#"{"dataDir":".inpx-web"}"#).unwrap();
        assert!(!installed(root.path(), &args));
        fs::write(
            &config,
            json!({"portableIndexBase":".","dataDir":data}).to_string(),
        )
        .unwrap();
        for flag in ["--data-dir", "--app-dir", "--config"] {
            let target = if flag == "--config" { &config } else { &data };
            args.values.clear();
            args.values
                .insert(flag.into(), target.display().to_string());
            assert!(installed(root.path(), &args));
            args.values.insert(
                flag.into(),
                root.path().join("external").display().to_string(),
            );
            assert!(!installed(root.path(), &args));
        }
    }

    #[test]
    fn nested_libraries_and_converter_paths() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("Apps").join("Web");
        let books = root.path().join("Books");
        fs::create_dir_all(&exe).unwrap();
        fs::create_dir(&books).unwrap();
        let mut cfg = json!({"librarySources":[{"libDir":books}],
            "converterPaths":{"fbc":exe.join("fbc"),"mutool":[exe.join("bin").join("mutool"),"custom"]},
            "kindlingPath":exe.join("kindling.exe"), "opdsFeedsFile":"feeds.json"});
        assert!(paths(&mut cfg, &exe));
        assert_eq!(
            cfg["kindlingPath"],
            json!(Path::new(".").join("kindling.exe"))
        );
        assert_eq!(
            cfg["librarySources"][0]["libDir"],
            json!(Path::new("..").join("..").join("Books"))
        );
        assert_eq!(
            cfg["converterPaths"]["fbc"],
            json!(Path::new(".").join("fbc"))
        );
        assert_eq!(
            cfg["converterPaths"]["mutool"],
            json!([Path::new("bin").join("mutool"), "custom"])
        );
        assert_eq!(cfg["opdsFeedsFile"], "feeds.json");
        assert!(!paths(&mut cfg, &exe));
        cfg["kindlingPath"] = "kindling".into();
        assert!(!paths(&mut cfg, &exe));
    }

    #[test]
    #[cfg(windows)]
    fn windows_portable_paths_expand_existing_parents_for_missing_tools() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("Мои книги");
        let exe = base.join("inpx-web");
        let library = base.join("LibFlib");
        fs::create_dir_all(&exe).unwrap();
        fs::create_dir(&library).unwrap();
        let alias = exe.canonicalize().unwrap();
        let mut config = json!({
            "libDir": library,
            "tempDir": exe.join("work/tmp"),
            "kindlingPath": exe.join("kindling.exe"),
            "converterPaths": {"fbc":exe.join("bin/fbc.exe")},
            "inpxFilterFile":alias.join("filters/test.json")
        });
        assert!(paths(&mut config, &alias));
        for (field, expected) in [
            ("libDir", "../LibFlib"),
            ("tempDir", "work/tmp"),
            ("kindlingPath", "./kindling.exe"),
            ("inpxFilterFile", "filters/test.json"),
        ] {
            assert_eq!(
                Path::new(config[field].as_str().unwrap()),
                Path::new(expected)
            );
        }
        assert_eq!(
            Path::new(config["converterPaths"]["fbc"].as_str().unwrap()),
            Path::new("bin/fbc.exe")
        );
        assert!(!paths(&mut config, &exe));
    }

    #[test]
    #[cfg(unix)]
    fn sibling_libraries_must_share_the_device_with_their_parent() {
        use std::os::unix::fs::{MetadataExt, symlink};

        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("inpx-web");
        let books = root.path().join("Books");
        fs::create_dir(&exe).unwrap();
        fs::create_dir(&books).unwrap();
        assert_eq!(
            library_relative(&books, &exe, &exe),
            Some("../Books".into())
        );

        // A symlink lets the test exercise different devices without mounting a volume.
        if fs::metadata("/dev").unwrap().dev() != root.path().metadata().unwrap().dev() {
            let external = root.path().join("other-volume");
            symlink("/dev", &external).unwrap();
            assert_eq!(library_relative(&external, &exe, &exe), None);
            assert_eq!(library_relative(&books, &external, &external), None);
        }
    }

    #[test]
    fn legacy_nested_library_after_direct_move() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("old-drive");
        let new = root.path().join("new-drive");
        let exe = new.join("Apps/Web");
        let data = exe.join(".inpx-web");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(new.join("Books")).unwrap();
        fs::write(new.join("Books/library.inpx"), b"").unwrap();
        let mut cfg = json!({"dataDir":old.join("Apps/Web/.inpx-web"),
            "libDir":old.join("Books"), "inpx":old.join("Books/library.inpx")});
        let args = super::super::Args::default();
        assert!(configure(&mut cfg, &exe, &data, &args).unwrap());
        let books = Path::new("..").join("..").join("Books");
        assert_eq!(cfg["libDir"], json!(books));
        assert_eq!(
            Path::new(cfg["inpx"].as_str().unwrap()),
            books.join("library.inpx")
        );
        assert!(!configure(&mut cfg, &exe, &data, &args).unwrap());
        #[cfg(unix)]
        assert!(library_relative(&old.join("Missing"), &old.join("Apps/Web"), &exe).is_none());
    }
}
