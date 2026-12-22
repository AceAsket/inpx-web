use std::collections::HashSet;

use inpx_reader::js_whitespace;
use serde_json::{Value, json};

use super::{ReaderState, bounded, now, number, numeric, shelves::truthy, string};
use crate::{Result, crypto_support, library_sources::js_string};

const HIGHLIGHT_COLORS: &[&str] = &["yellow", "green", "blue", "pink", "purple"];

impl ReaderState {
    pub fn bookmark_request(
        &self,
        owner: &str,
        stamp: &str,
        action: &str,
        request: &Value,
    ) -> Result<Value> {
        let uid = bounded(string(&request["bookUid"]), 512)?;
        if uid.is_empty() {
            return Err("bookUid is empty".into());
        }
        let mut snapshot = self.snapshot(stamp)?;
        let user = snapshot.data["users"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .find(|user| user["id"] == owner)
            .ok_or("need_profile_login")?;
        let updated = now();
        let bookmarks = user["readerBookmarks"][uid]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let mut normalized = normalize_rows(bookmarks, &updated)?;
        match action {
            "add-reader-bookmark" => {
                let id = loop {
                    let id = crypto_support::hex(&crypto_support::random::<8>()?);
                    if !normalized.iter().any(|row| row["id"] == id) {
                        break id;
                    }
                };
                let mut bookmark = normalize(&request["bookmark"], id, &updated);
                bookmark["createdAt"] = updated.as_str().into();
                normalized.insert(0, bookmark);
            }
            "update-reader-bookmark" => {
                let id = string(&request["bookmarkId"]).trim_matches(js_whitespace);
                if id.is_empty() {
                    return Err("bookmarkId is empty".into());
                }
                let patch = &request["bookmark"];
                if !patch.is_object() {
                    return Err("Некорректные данные закладки".into());
                }
                let Some(existing) = normalized.iter_mut().find(|row| row["id"] == id) else {
                    return Err("Закладка не найдена".into());
                };
                let mut merged = existing.clone();
                if let (Some(target), Some(source)) = (merged.as_object_mut(), patch.as_object()) {
                    for key in ["title", "note", "color", "excerpt"] {
                        if let Some(value) = source.get(key) {
                            target.insert(key.into(), value.clone());
                        }
                    }
                }
                *existing = normalize(&merged, id.to_owned(), &updated);
            }
            "delete-reader-bookmark" => {
                let id = string(&request["bookmarkId"]).trim_matches(js_whitespace);
                if id.is_empty() {
                    return Err("bookmarkId is empty".into());
                }
                normalized.retain(|row| row["id"] != id);
            }
            _ => return Err("Некорректное действие с закладкой".into()),
        }
        normalized
            .sort_by(|left, right| string(&right["createdAt"]).cmp(string(&left["createdAt"])));
        if !user["readerBookmarks"].is_object() {
            user["readerBookmarks"] = json!({});
        }
        user["readerBookmarks"][uid] = serde_json::to_value(&normalized)?;
        user["updatedAt"] = updated.into();
        self.publish(snapshot, stamp)?;
        Ok(json!({"bookmarks":normalized}))
    }
}

pub(super) fn normalize_rows(rows: &[Value], updated: &str) -> Result<Vec<Value>> {
    let mut ids = HashSet::new();
    let mut normalized = Vec::with_capacity(rows.len());
    for row in rows {
        let mut id = text(&row["id"]).trim_matches(js_whitespace).to_owned();
        if id.is_empty() {
            id = crypto_support::hex(&crypto_support::random::<8>()?);
        }
        if ids.insert(id.clone()) {
            normalized.push(normalize(row, id, updated));
        }
    }
    normalized.sort_by(|left, right| string(&right["createdAt"]).cmp(string(&left["createdAt"])));
    Ok(normalized)
}

fn normalize(row: &Value, id: String, stamp: &str) -> Value {
    let title = words(&row["title"]);
    let created = text(&row["createdAt"]);
    let created = created.trim_matches(js_whitespace);
    let percent = match &row["percent"] {
        Value::Bool(true) => 1.0,
        value => number(value).clamp(0.0, 1.0),
    };
    let mut value = json!({
        "id":id,
        "sectionId":text(&row["sectionId"]).trim_matches(js_whitespace),
        "title":if title.is_empty() { "Закладка" } else { &title },
        "excerpt":words(&row["excerpt"]),
        "note":words(&row["note"]),
        "percent":percent,
        "createdAt":if created.is_empty() { stamp } else { created },
    });
    if let Some(map) = value.as_object_mut() {
        let color = text(&row["color"])
            .trim_matches(js_whitespace)
            .to_lowercase();
        if HIGHLIGHT_COLORS.contains(&color.as_str()) {
            map.insert("color".into(), color.into());
        }
        if let Some(offset) = numeric(&row["textOffset"])
            .map(|n| n.round() as i64)
            .filter(|&n| (0..=100_000_000).contains(&n))
        {
            map.insert("textOffset".into(), offset.into());
        }
        if let Some(length) = numeric(&row["length"])
            .map(|n| n.round() as i64)
            .filter(|&n| (1..=2000).contains(&n))
        {
            map.insert("length".into(), (length as u64).into());
        }
    }
    value
}

pub(super) fn words(value: &Value) -> String {
    text(value)
        .split(js_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn text(value: &Value) -> String {
    if truthy(value) {
        js_string(value)
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::normalize;

    #[test]
    fn normalize_preserves_valid_highlight_fields_and_omits_empty_ones() {
        let plain = normalize(
            &json!({"title": "Глава 1", "percent": 0.25}),
            "b1".into(),
            "2026-01-01T00:00:00Z",
        );
        assert!(plain.get("color").is_none());
        assert!(plain.get("textOffset").is_none());
        assert!(plain.get("length").is_none());

        let highlight = normalize(
            &json!({
                "title": "Глава 2",
                "excerpt": "Цитата",
                "note": "Комментарий",
                "color": "Yellow",
                "textOffset": 420,
                "length": 6,
                "percent": 0.5
            }),
            "b2".into(),
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(highlight["color"], "yellow");
        assert_eq!(highlight["textOffset"], json!(420));
        assert_eq!(highlight["length"], json!(6));

        let invalid = normalize(
            &json!({"color": "neon", "textOffset": -1, "length": 0}),
            "b3".into(),
            "2026-01-01T00:00:00Z",
        );
        assert!(invalid.get("color").is_none());
        assert!(invalid.get("textOffset").is_none());
        assert!(invalid.get("length").is_none());
    }
}
