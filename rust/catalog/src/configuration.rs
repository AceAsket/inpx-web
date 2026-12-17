use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use tempfile::NamedTempFile;

use crate::backup_transaction::BackupTransaction;
use crate::crypto_support::Sensitive;
use crate::secret_store::{self, Envelope};
use crate::startup_paths::{absolute, realpath};
use crate::{Result, atomic_file, upgrade_data};

type Settings = IndexMap<String, Value>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fields {
    properties: Vec<String>,
    rust_properties: Vec<String>,
    secrets: Vec<String>,
    rust_secrets: Vec<String>,
}

fn fields() -> &'static Fields {
    static FIELDS: OnceLock<Fields> = OnceLock::new();
    FIELDS.get_or_init(|| {
        serde_json::from_str(include_str!("../config-fields.json"))
            .expect("valid persisted configuration schema")
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Load {
    pub file: PathBuf,
    pub default_data_dir: PathBuf,
    pub exec_dir: PathBuf,
    pub name: String,
    pub version: Option<String>,
}

#[derive(Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Loaded {
    Ready {
        config: Option<Settings>,
        needs_save: bool,
    },
    Legacy,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Save {
    file: PathBuf,
    data_dir: PathBuf,
    config: Value,
}

enum ReadConfig {
    Missing,
    Json(Value),
    Legacy,
}

pub fn load(options: Load, runtime: &str) -> Result<Loaded> {
    load_inner(options, runtime, false)
}

/// Recovery, snapshots and secrets must follow the portable data, even if
/// the saved configuration still names another drive.
pub fn load_portable(options: Load, runtime: &str) -> Result<Loaded> {
    load_inner(options, runtime, true)
}

fn load_inner(options: Load, runtime: &str, portable: bool) -> Result<Loaded> {
    let initial = read(&options.file)?;
    let recovery_dir = match &initial {
        ReadConfig::Missing => &options.default_data_dir,
        ReadConfig::Json(_) if portable => &options.default_data_dir,
        ReadConfig::Json(config) => {
            match data_dir(config.get("dataDir"), &options.default_data_dir) {
                Some(directory) => directory,
                None => return Ok(Loaded::Legacy),
            }
        }
        ReadConfig::Legacy => return Ok(Loaded::Legacy),
    };
    if !BackupTransaction::new(recovery_dir, &options.file).recover_startup()? {
        return Ok(Loaded::Legacy);
    }
    let mut raw = match read(&options.file)? {
        ReadConfig::Missing => None,
        ReadConfig::Json(value) => Some(select(&value, runtime == "rust")),
        ReadConfig::Legacy => return Ok(Loaded::Legacy),
    };
    let mut needs_save = false;
    if !portable && let Some(config) = &mut raw {
        needs_save = relocate(&options, config)?;
    }
    let Some(directory) = data_dir(
        raw.as_ref()
            .filter(|_| !portable)
            .and_then(|config| config.get("dataDir")),
        &options.default_data_dir,
    ) else {
        return Ok(Loaded::Legacy);
    };
    let directory = directory.to_path_buf();
    if let Some(version) = &options.version
        && matches!(
            upgrade_data::snapshot(&directory, &options.file, version, runtime)?,
            upgrade_data::Upgrade::Legacy
        )
    {
        return Ok(Loaded::Legacy);
    }
    if let Some(config) = &mut raw {
        if !portable {
            config.insert("dataDir".into(), serde_json::to_value(&directory)?);
        }
        needs_save |= secrets(config, &directory, false)?;
        needs_save |= release_links(config);
    }
    Ok(Loaded::Ready {
        config: raw,
        needs_save,
    })
}

pub fn save_from(mut input: impl Read) -> Result<bool> {
    let mut bytes = Sensitive(Vec::new());
    input.read_to_end(&mut bytes.0)?;
    let request = match serde_json::from_slice::<Save>(&bytes.0) {
        Ok(request) => request,
        Err(_) if serde_json::from_slice::<&RawValue>(&bytes.0).is_ok() => return Ok(false),
        Err(_) => return Err("Invalid configuration save request".into()),
    };
    save_config(&request.file, &request.data_dir, &request.config, false)?;
    Ok(true)
}

pub fn save(file: &Path, directory: &Path, value: &Value) -> Result<()> {
    save_config(file, directory, value, true)
}

fn save_config(file: &Path, directory: &Path, value: &Value, standalone: bool) -> Result<()> {
    if !value.is_object() {
        return Err("Invalid configuration save request".into());
    }
    let file = absolute(file)?;
    let expected = atomic_file::current_stamp(&file)?;
    let mut config = select(value, standalone);
    secrets(&mut config, directory, true)?;
    let parent = file.parent().ok_or("Missing configuration directory")?;
    fs::create_dir_all(parent)?;
    let mut staged = NamedTempFile::new_in(parent)?;
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    config.serialize(&mut serde_json::Serializer::with_formatter(
        &mut staged,
        formatter,
    ))?;
    if atomic_file::publish(staged, &file, expected.as_deref())?.is_none() {
        return Err("Файл настроек изменился, повторите сохранение".into());
    }
    Ok(())
}

pub(crate) fn stage_backup(
    mut config: Value,
    current: &Value,
    data: &Path,
    folder: &Path,
    validate: impl FnOnce(&Value) -> Result<()>,
) -> Result<()> {
    let fields = config
        .as_object_mut()
        .ok_or("Неверный формат config.json")?;
    // The local installation owns the data root and the labels embedded
    // in the catalogue. A backup may have come from a different drive.
    let local_data = if current["portableIndexBase"].is_string() && current["dataDir"].is_string() {
        current["dataDir"].clone()
    } else {
        serde_json::to_value(data)?
    };
    fields.insert("dataDir".into(), local_data);
    for name in [
        "portableIndexBase",
        "tempDir",
        "logDir",
        "converterPaths",
        "kindlingPath",
        "fb2cngConfigPath",
        "inpxFilterFile",
        "opdsFeedsFile",
    ] {
        if let Some(path) = current.get(name) {
            fields.insert(name.into(), path.clone());
        } else {
            fields.remove(name);
        }
    }
    let mut decoded = select(&config, true);
    secrets(&mut decoded, folder, false)?;
    let decoded = serde_json::to_value(decoded)?;
    validate(&decoded)?;
    save(&folder.join("config.json"), folder, &decoded)
}

fn read(file: &Path) -> Result<ReadConfig> {
    let bytes = match fs::read(file) {
        Ok(bytes) => Sensitive(bytes),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(ReadConfig::Missing),
        Err(error) => return Err(error.into()),
    };
    let text = String::from_utf8_lossy(&bytes.0);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Null) => Err("Invalid config.json".into()),
        Ok(value) => Ok(ReadConfig::Json(value)),
        Err(_) if serde_json::from_str::<&RawValue>(text).is_ok() => Ok(ReadConfig::Legacy),
        Err(error) => Err(format!(
            "Invalid config.json at line {}, column {}",
            error.line(),
            error.column()
        )
        .into()),
    }
}

fn select(value: &Value, standalone: bool) -> Settings {
    let fields = fields();
    let standalone_fields = if standalone {
        fields.rust_properties.as_slice()
    } else {
        &[]
    };
    fields
        .properties
        .iter()
        .chain(standalone_fields)
        .filter_map(|name| {
            value
                .get(name.as_str())
                .map(|field| (name.clone(), field.clone()))
        })
        .collect()
}

fn data_dir<'a>(setting: Option<&'a Value>, fallback: &'a Path) -> Option<&'a Path> {
    match setting.filter(|setting| truthy(setting)) {
        Some(Value::String(name)) => Some(Path::new(name)),
        Some(_) => None,
        None => Some(fallback),
    }
}

fn relocate(options: &Load, config: &mut Settings) -> Result<bool> {
    let Some(directory) = config
        .get("dataDir")
        .and_then(Value::as_str)
        .filter(|dir| !dir.is_empty())
    else {
        return Ok(false);
    };
    let directory = Path::new(directory);
    let cwd = std::env::current_dir()?;
    if directory.has_root() || absolute(directory)? != cwd {
        return Ok(false);
    }
    let source = realpath(&cwd)?;
    let mut destination = absolute(&options.default_data_dir)?;
    fs::create_dir_all(&destination)?;
    if realpath(&destination)? == source {
        destination = options.exec_dir.join(format!(".{}", options.name));
        fs::create_dir_all(&destination)?;
    }
    let migrated = upgrade_data::migrate(&destination, &source, &absolute(&options.file)?)?;
    config.insert("dataDir".into(), serde_json::to_value(migrated)?);
    for (setting, folder) in [("tempDir", "tmp"), ("logDir", "log")] {
        if let Some(path) = config
            .get(setting)
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
        {
            let previous = absolute(Path::new(path))?;
            if previous == cwd || previous == cwd.join(folder) {
                config.insert(setting.into(), Value::String(String::new()));
            }
        }
    }
    Ok(true)
}

fn release_links(config: &mut Settings) -> bool {
    let mut changed = false;
    for (field, legacy, current) in [
        (
            "latestReleaseLink",
            "https://github.com/bookpauk/inpx-web/releases/latest",
            "https://github.com/AceAsket/inpx-web/releases/latest",
        ),
        (
            "checkReleaseLink",
            "https://api.github.com/repos/bookpauk/inpx-web/releases/latest",
            "https://api.github.com/repos/AceAsket/inpx-web/releases/latest",
        ),
    ] {
        let value = config.get(field);
        if !value.is_some_and(truthy) || value.and_then(Value::as_str) == Some(legacy) {
            config.insert(field.into(), Value::String(current.into()));
            changed = true;
        }
    }
    changed
}

fn secrets(config: &mut Settings, directory: &Path, encrypt: bool) -> Result<bool> {
    let file = directory.join("secret.key");
    let mut key = None;
    let mut needs_save = false;
    for path in fields().secrets.iter().chain(&fields().rust_secrets) {
        let value = match path.split_once('.') {
            Some((object, property)) => config
                .get_mut(object)
                .and_then(|object| object.get_mut(property)),
            None => config.get_mut(path.as_str()),
        };
        let Some(value) = value else { continue };
        let text = Sensitive(if truthy(value) {
            crate::library_sources::js_string(value).into_bytes()
        } else {
            Vec::new()
        });
        let encrypted = text.0.starts_with(secret_store::PREFIX.as_bytes());
        if encrypt && (text.0.is_empty() || encrypted) {
            *value = Value::String(std::str::from_utf8(&text.0)?.into());
        } else if encrypt || encrypted {
            let envelope = (!encrypt).then(|| Envelope::parse(&text.0)).transpose()?;
            let key = match &key {
                Some(key) => key,
                None => key.insert(secret_store::key(&file, encrypt)?),
            };
            let data = if let Some(envelope) = envelope {
                envelope.open(&key.0)?
            } else {
                secret_store::seal(&key.0, &text.0)?
            };
            *value = Value::String(String::from_utf8_lossy(&data.0).into_owned());
        } else {
            needs_save |= !text.0.is_empty();
        }
    }
    Ok(needs_save)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Load, Loaded, load, save};

    #[test]
    fn rust_config_save_and_load_preserves_tts_provider_and_voices() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        let file = data.join("config.json");
        let config = json!({
            "dataDir": data,
            "ttsEnabled": true,
            "ttsProvider": "openai",
            "ttsUrl": "http://127.0.0.1:8880",
            "ttsModel": "kokoro",
            "ttsVoices": "af_heart,af_bella",
        });
        save(&file, &data, &config).expect("save config");

        let Loaded::Ready {
            config: Some(loaded),
            ..
        } = load(
            Load {
                file: file.clone(),
                default_data_dir: data.clone(),
                exec_dir: dir.path().to_path_buf(),
                name: "inpx-web".into(),
                version: None,
            },
            "rust",
        )
        .expect("load rust config")
        else {
            panic!("expected ready rust config");
        };
        assert_eq!(loaded.get("ttsProvider"), Some(&json!("openai")));
        assert_eq!(loaded.get("ttsVoices"), Some(&json!("af_heart,af_bella")));
        assert_eq!(loaded.get("ttsEnabled"), Some(&json!(true)));
        assert_eq!(loaded.get("ttsModel"), Some(&json!("kokoro")));

        // Node compatibility runtime excludes rustProperties consistently across all tts* fields.
        let Loaded::Ready {
            config: Some(node_loaded),
            ..
        } = load(
            Load {
                file,
                default_data_dir: data,
                exec_dir: dir.path().to_path_buf(),
                name: "inpx-web".into(),
                version: None,
            },
            "node",
        )
        .expect("load node config")
        else {
            panic!("expected ready node config");
        };
        assert!(!node_loaded.contains_key("ttsEnabled"));
        assert!(!node_loaded.contains_key("ttsProvider"));
        assert!(!node_loaded.contains_key("ttsVoices"));
    }
}
