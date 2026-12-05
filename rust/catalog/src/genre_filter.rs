use std::collections::HashSet;

use inpx_reader::{Record, js_whitespace};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::Result;
use crate::catalog_text::{field, lower};
use crate::crypto_support;

pub const MAX_GENRES: usize = 500;
pub const MAX_GENRE_LENGTH: usize = 80;
pub const MAX_PRESETS: usize = 50;
pub const MAX_PRESET_NAME: usize = 80;
pub const RESTRICTED_BOOK_ERROR: &str = "Книга недоступна из-за ограничений профиля";
pub const RESTRICTED_EXPORT_ERROR: &str =
    "Экспорт полного каталога недоступен из-за ограничений профиля";

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GenreFilterMode {
    #[default]
    None,
    Exclude,
    Allow,
}

impl GenreFilterMode {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim_matches(js_whitespace).to_lowercase().as_str() {
            "" | "none" => Some(Self::None),
            "exclude" => Some(Self::Exclude),
            "allow" => Some(Self::Allow),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Exclude => "exclude",
            Self::Allow => "allow",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenreFilter {
    #[serde(default)]
    pub mode: GenreFilterMode,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub child: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenreFilterPreset {
    pub id: String,
    pub name: String,
    pub mode: GenreFilterMode,
    pub genres: Vec<String>,
    #[serde(default)]
    pub child: bool,
}

impl GenreFilter {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.mode != GenreFilterMode::None && !self.genres.is_empty()
    }

    pub fn is_child(&self) -> bool {
        self.is_active() && self.child
    }

    pub fn from_stored(value: &Value, is_admin: bool) -> Self {
        if is_admin {
            return Self::none();
        }
        let Some(object) = value.as_object() else {
            return Self::none();
        };
        let mode = object
            .get("mode")
            .and_then(Value::as_str)
            .and_then(GenreFilterMode::parse)
            .unwrap_or(GenreFilterMode::None);
        if mode == GenreFilterMode::None {
            return Self::none();
        }
        let genres = normalize_genres(object.get("genres"), false).unwrap_or_default();
        if genres.is_empty() {
            return Self::none();
        }
        Self {
            mode,
            genres,
            child: object.get("child") == Some(&Value::Bool(true)),
        }
    }

    pub fn from_input(value: &Value, is_admin: bool) -> Result<Self> {
        if value.is_null() {
            return Ok(Self::none());
        }
        let object = value.as_object().ok_or("Некорректный фильтр жанров")?;
        let mode_raw = match object.get("mode") {
            None | Some(Value::Null) => "none",
            Some(Value::String(text)) => text.as_str(),
            _ => return Err("Некорректный режим фильтра жанров".into()),
        };
        let mode = GenreFilterMode::parse(mode_raw).ok_or("Некорректный режим фильтра жанров")?;
        if is_admin {
            if mode != GenreFilterMode::None {
                return Err("Нельзя ограничить жанры для профиля администратора".into());
            }
            return Ok(Self::none());
        }
        if mode == GenreFilterMode::None {
            return Ok(Self::none());
        }
        let genres = normalize_genres(object.get("genres"), true)?;
        if genres.is_empty() {
            return Err("Выберите хотя бы один жанр для ограничения профиля".into());
        }
        Ok(Self {
            mode,
            genres,
            child: object.get("child") == Some(&Value::Bool(true)),
        })
    }

    pub fn to_value(&self) -> Value {
        if !self.is_active() {
            return json!({"mode": "none", "genres": [], "child": false});
        }
        json!({
            "mode": self.mode.as_str(),
            "genres": self.genres,
            "child": self.child,
        })
    }

    pub fn contains_genre(&self, code: &str) -> bool {
        let code = code.trim_matches(js_whitespace);
        if code.is_empty() {
            return false;
        }
        let folded = lower(code);
        self.genres
            .binary_search_by(|item| item.as_str().cmp(folded.as_ref()))
            .is_ok()
    }

    pub fn allows_genre_code(&self, code: &str) -> bool {
        if !self.is_active() {
            return true;
        }
        let code = code.trim_matches(js_whitespace);
        if code.is_empty() {
            return self.mode == GenreFilterMode::Exclude;
        }
        let has = self.contains_genre(code);
        match self.mode {
            GenreFilterMode::None => true,
            GenreFilterMode::Allow => has,
            GenreFilterMode::Exclude => !has,
        }
    }

    pub fn allows_book_genres(&self, raw_genre: &str) -> bool {
        if !self.is_active() {
            return true;
        }
        let mut has_match = false;
        for part in raw_genre.split(',') {
            let trimmed = part.trim_matches(js_whitespace);
            if !trimmed.is_empty() && self.contains_genre(trimmed) {
                has_match = true;
                break;
            }
        }
        match self.mode {
            GenreFilterMode::None => true,
            GenreFilterMode::Allow => has_match,
            GenreFilterMode::Exclude => !has_match,
        }
    }

    pub fn allows_book_value(&self, book: &Value) -> bool {
        if !self.is_active() {
            return true;
        }
        let genre = book
            .get("genre")
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.allows_book_genres(genre)
    }

    pub fn allows_book_record(&self, book: &Record) -> bool {
        if !self.is_active() {
            return true;
        }
        self.allows_book_genres(field(book, "genre"))
    }

    pub fn cache_key(&self) -> String {
        if !self.is_active() {
            return String::new();
        }
        let mut hasher = Sha256::new();
        hasher.update(self.mode.as_str().as_bytes());
        for genre in &self.genres {
            hasher.update([0]);
            hasher.update(genre.as_bytes());
        }
        let digest = hasher.finalize();
        format!("{}:{}", self.mode.as_str(), crypto_support::hex(&digest))
    }
}

impl GenreFilterPreset {
    pub fn from_stored_list(value: &Value) -> Vec<Self> {
        let Some(rows) = value.as_array() else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for row in rows {
            if let Ok(preset) = Self::parse(row, false, None)
                && seen.insert(preset.id.clone())
            {
                result.push(preset);
                if result.len() >= MAX_PRESETS {
                    break;
                }
            }
        }
        result
    }

    pub fn from_input(value: &Value, existing_ids: &HashSet<String>) -> Result<Self> {
        Self::parse(value, true, Some(existing_ids))
    }

    fn parse(value: &Value, strict: bool, existing_ids: Option<&HashSet<String>>) -> Result<Self> {
        let object = value.as_object().ok_or("Некорректные данные пресета")?;
        let name = normalize_preset_name(object.get("name"), strict)?;
        let filter = if strict {
            GenreFilter::from_input(value, false)?
        } else {
            GenreFilter::from_stored(value, false)
        };
        if !filter.is_active() {
            return Err("Выберите режим и хотя бы один жанр для пресета".into());
        }
        let raw_id = object
            .get("id")
            .and_then(Value::as_str)
            .map(|id| id.trim_matches(js_whitespace))
            .unwrap_or_default();
        let id = if raw_id.is_empty() {
            if let Some(existing) = existing_ids {
                loop {
                    let suffix = crypto_support::hex(&crypto_support::random::<8>()?);
                    let candidate = format!("preset-{suffix}");
                    if !existing.contains(&candidate) {
                        break candidate;
                    }
                }
            } else {
                return Err("Некорректный идентификатор пресета".into());
            }
        } else if valid_preset_id(raw_id) {
            if raw_id.starts_with("builtin-") {
                return Err("Нельзя перезаписать встроенный пресет".into());
            }
            raw_id.to_owned()
        } else {
            return Err("Некорректный идентификатор пресета".into());
        };
        Ok(Self {
            id,
            name,
            mode: filter.mode,
            genres: filter.genres,
            child: filter.child,
        })
    }

    pub fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "mode": self.mode.as_str(),
            "genres": self.genres,
            "child": self.child,
        })
    }
}

pub fn valid_preset_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn normalize_preset_name(raw: Option<&Value>, strict: bool) -> Result<String> {
    let text = raw.and_then(Value::as_str).unwrap_or_default();
    if text.chars().any(|ch| ch < ' ' || ch == '\u{7f}') {
        return Err("Название пресета содержит недопустимые символы".into());
    }
    let name = text
        .split(js_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() {
        return Err("Укажите название пресета".into());
    }
    if name.encode_utf16().count() > MAX_PRESET_NAME {
        if strict {
            return Err(
                format!("Название пресета не должно превышать {MAX_PRESET_NAME} символов").into(),
            );
        }
        return Ok(name.chars().take(MAX_PRESET_NAME).collect());
    }
    Ok(name)
}

fn normalize_genre_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(js_whitespace);
    if trimmed.is_empty() || trimmed.encode_utf16().count() > MAX_GENRE_LENGTH {
        return None;
    }
    if trimmed.contains(',') || trimmed.chars().any(|ch| ch < ' ' || ch == '\u{7f}') {
        return None;
    }
    Some(lower(trimmed).into_owned())
}

fn normalize_genres(raw: Option<&Value>, strict: bool) -> Result<Vec<String>> {
    let items: Vec<String> = match raw {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => {
            let mut out = Vec::with_capacity(list.len());
            for item in list {
                match item.as_str() {
                    Some(text) => out.push(text.to_owned()),
                    None if strict => return Err("Некорректный код жанра".into()),
                    None => (),
                }
            }
            out
        }
        Some(Value::String(text)) => text.split(',').map(str::to_owned).collect(),
        Some(_) if strict => return Err("Список жанров должен быть массивом".into()),
        Some(_) => Vec::new(),
    };
    let mut seen = HashSet::new();
    for item in items {
        let trimmed = item.trim_matches(js_whitespace);
        if trimmed.is_empty() {
            continue;
        }
        match normalize_genre_code(trimmed) {
            Some(code) => {
                seen.insert(code);
                if seen.len() > MAX_GENRES {
                    if strict {
                        return Err(format!("Можно выбрать не более {MAX_GENRES} жанров").into());
                    }
                    break;
                }
            }
            None if strict => return Err("Некорректный код жанра".into()),
            None => (),
        }
    }
    let mut result: Vec<_> = seen.into_iter().collect();
    result.sort();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclude_and_allow_book_matching() {
        let exclude = GenreFilter::from_input(
            &json!({"mode": "exclude", "genres": ["LOVE_EROTICA", "home_sex"], "child": false}),
            false,
        )
        .expect("exclude filter");
        assert!(exclude.is_active());
        assert!(!exclude.is_child());
        assert!(exclude.allows_book_genres("sf_fantasy,adventure"));
        assert!(exclude.allows_book_genres(""));
        assert!(!exclude.allows_book_genres("sf_fantasy, love_erotica"));
        assert!(!exclude.allows_book_genres("HOME_SEX"));
        assert!(!exclude.allows_genre_code("love_erotica"));
        assert!(exclude.allows_genre_code("sf_fantasy"));

        let allow = GenreFilter::from_input(
            &json!({"mode": "allow", "genres": ["children", "child_tale"], "child": true}),
            false,
        )
        .expect("allow filter");
        assert!(allow.is_active());
        assert!(allow.is_child());
        assert!(allow.allows_book_genres("child_tale,adventure"));
        assert!(!allow.allows_book_genres("sf_fantasy,love_erotica"));
        assert!(!allow.allows_book_genres(""));
        assert!(allow.allows_genre_code("children"));
        assert!(!allow.allows_genre_code("sf_fantasy"));
    }

    #[test]
    fn admin_cannot_be_restricted() {
        assert!(
            GenreFilter::from_input(
                &json!({"mode": "exclude", "genres": ["love_erotica"]}),
                true
            )
            .is_err()
        );
        let decoded = GenreFilter::from_stored(
            &json!({"mode": "allow", "genres": ["children"], "child": true}),
            true,
        );
        assert!(!decoded.is_active());
    }

    #[test]
    fn preset_validation_rejects_builtin_and_empty() {
        let existing = HashSet::new();
        assert!(
            GenreFilterPreset::from_input(
                &json!({
                    "id": "builtin-children",
                    "name": "Test",
                    "mode": "allow",
                    "genres": ["children"],
                }),
                &existing
            )
            .is_err()
        );
        assert!(
            GenreFilterPreset::from_input(
                &json!({"name": "Empty", "mode": "exclude", "genres": []}),
                &existing
            )
            .is_err()
        );
        let preset = GenreFilterPreset::from_input(
            &json!({
                "name": "  Детям  ",
                "mode": "allow",
                "genres": ["child_tale", "children"],
                "child": true,
            }),
            &existing,
        )
        .expect("valid preset");
        assert!(preset.id.starts_with("preset-"));
        assert_eq!(preset.name, "Детям");
        assert_eq!(preset.genres, vec!["child_tale", "children"]);
        assert!(preset.child);
    }
}
