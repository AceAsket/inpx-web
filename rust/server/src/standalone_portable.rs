//! Paths for a standalone installation that moves as a unit.
//! Only index labels may refer to a previous drive, never file operations.
use std::path::{Component, Path, PathBuf};

use inpx_catalog::{Result, library_sources::Source};
use serde_json::Value;

// A double click on the original executable must not switch a portable
// installation back to the caller's working directory or a different index.
pub(super) fn installed(exe: &Path) -> bool {
    let path = exe.join(".inpx-web/config.json");
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|cfg| cfg["portableIndexBase"].is_string() && cfg["dataDir"] == ".inpx-web")
}

// The executable can be next to the library or one directory below it.
// Leave paths outside this layout (e.g. another drive or a NAS) alone.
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

fn portable_path(value: &mut Value, base: &Path) -> bool {
    if let Some(path) = value.as_str().map(Path::new)
        && path.is_absolute()
        && let Some(local) = relative(path, base)
        && let Some(name) = local.to_str()
    {
        *value = name.into();
        return true;
    }
    false
}

pub(super) fn paths(config: &mut Value, base: &Path) -> bool {
    let mut changed = false;
    for key in [
        "libDir",
        "inpx",
        "inpxFilterFile",
        "tempDir",
        "logDir",
        "fb2cngConfigPath",
        "kindlingPath",
    ] {
        if let Some(path) = config.get_mut(key) {
            changed |= portable_path(path, base);
        }
    }
    if let Some(rows) = config
        .get_mut("librarySources")
        .and_then(Value::as_array_mut)
    {
        for row in rows {
            for key in ["libDir", "libraryDir", "inpx", "inpxFile"] {
                if let Some(path) = row.get_mut(key) {
                    changed |= portable_path(path, base);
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
        paths(config, &previous);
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
    let local_data = serde_json::to_value(relative(data, exe).as_deref().unwrap_or(data))?;
    if config["dataDir"] != local_data {
        config["dataDir"] = local_data;
        changed = true;
    }
    Ok(paths(config, exe) || changed)
}

pub(super) fn label_sources(sources: &mut [Source], exe: &Path, config: &Value) {
    let legacy = config["portableIndexBase"]
        .as_str()
        .map(Path::new)
        .filter(|p| p.is_absolute());
    for source in sources {
        if let Some(local) = relative(&source.lib_dir, exe) {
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
