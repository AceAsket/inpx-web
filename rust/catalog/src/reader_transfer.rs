use std::collections::{HashMap, HashSet};

use icu_collator::Collator;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::bookmarks::{normalize_rows, words};
use super::preferences::{self, clip, integer, text};
use super::shelves::{
    Entry, entries, items, normalize_filters, opds, owned, pin_ids, shelf_name, truthy, visibility,
};
use super::{
    BookMeta, ReaderState, assign, bounded, discovery, follows, goals, now, number, numeric, string,
};
use crate::{Result, crypto_support};

impl ReaderState {
    pub fn audio_position(
        &self,
        owner: &str,
        stamp: &str,
        uid: &str,
        variant: &str,
        patch: Option<&Value>,
    ) -> Result<Value> {
        let uid = uid.trim();
        if uid.is_empty()
            || uid.encode_utf16().count() > 447
            || variant.is_empty()
            || variant.encode_utf16().count() > 12000
        {
            return Err("Некорректный идентификатор аудио".into());
        }
        let key = format!(
            "{uid}:{}",
            crypto_support::hex(&Sha256::digest(variant.as_bytes()))
        );
        let mut snapshot = self.snapshot(stamp)?;
        let mut positions = normalize_audio(&user(&snapshot.data, owner)?["audioProgress"]);
        let mut current = positions
            .get(&key)
            .cloned()
            .unwrap_or_else(|| json!({"revision":0}));
        if let Some(patch) = patch {
            let rev = revision(&current["revision"]);
            let base = patch.get("baseRevision").and_then(|value| {
                if value.is_null() {
                    Some(0.0)
                } else {
                    numeric(value)
                }
            });
            if base != Some(rev as f64) {
                current["conflict"] = true.into();
            } else {
                let mut next = audio_row(patch);
                next["revision"] = rev.saturating_add(1).into();
                next["updatedAt"] = now().into();
                if positions.len() >= 2000
                    && !positions.contains_key(&key)
                    && let Some(oldest) = positions
                        .iter()
                        .min_by(|a, b| string(&a.1["updatedAt"]).cmp(string(&b.1["updatedAt"])))
                        .map(|(key, _)| key.clone())
                {
                    positions.remove(&oldest);
                }
                positions.insert(key, next.clone());
                user_mut(&mut snapshot.data, owner)?["audioProgress"] = positions.into();
                self.publish(snapshot, stamp)?;
                current = next;
            }
        }
        Ok(json!({"progress":current}))
    }

    pub fn delete_progress(
        &self,
        owner: &str,
        stamp: &str,
        uid: Option<&str>,
        if_hidden: Option<&Value>,
    ) -> Result<Value> {
        let mut snapshot = self.snapshot(stamp)?;
        let user = user_mut(&mut snapshot.data, owner)?;
        let time = now();
        let result = if let Some(uid) = uid {
            let uid = bounded(uid, 512)?;
            if uid.is_empty() {
                return Err("bookUid is empty".into());
            }
            let current = &user["readerProgress"][uid];
            if let Some(expected) = if_hidden {
                if current.is_null() {
                    return Ok(if items(&user["readerBookmarks"][uid]).is_empty() {
                        json!({"success":true})
                    } else {
                        json!({"success":false,"conflict":true})
                    });
                }
                if current["hidden"] != true
                    || expected["revision"].as_u64() != Some(revision(&current["revision"]))
                    || expected["generation"].as_u64()
                        != Some(revision(&user["readerProgressGeneration"]))
                {
                    return Ok(json!({"success":false,"conflict":true}));
                }
                if let Some(bookmarks) = user["readerBookmarks"].as_object_mut() {
                    bookmarks.remove(uid);
                }
            }
            if let Some(progress) = user["readerProgress"].as_object_mut() {
                progress.remove(uid);
            }
            json!({"success":true})
        } else {
            let book_uids: Vec<_> = user["readerProgress"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(uid, _)| uid.clone())
                .collect();
            let generation = revision(&user["readerProgressGeneration"]).saturating_add(1);
            user["readerProgress"] = json!({});
            user["readerProgressGeneration"] = generation.into();
            user["readerProgressResetAt"] = time.as_str().into();
            json!({"success":true,"count":book_uids.len(),"bookUids":book_uids,"resetAt":time,"generation":generation})
        };
        user["updatedAt"] = time.into();
        self.publish(snapshot, stamp)?;
        Ok(result)
    }

    pub fn relink_progress(
        &self,
        owner: &str,
        stamp: &str,
        source: &str,
        target: &str,
        base: &Value,
    ) -> Result<Value> {
        self.relink_progress_with_meta(owner, stamp, source, target, base, None)
    }

    pub fn relink_progress_with_meta(
        &self,
        owner: &str,
        stamp: &str,
        source: &str,
        target: &str,
        base: &Value,
        target_book: Option<&Value>,
    ) -> Result<Value> {
        let source = bounded(source, 512)?;
        let target = bounded(target, 512)?;
        if source.is_empty() || target.is_empty() || source == target {
            return Err("Выберите другую книгу".into());
        }
        let mut snapshot = self.snapshot(stamp)?;
        let target_meta = target_book.map(|row| {
            BookMeta::from_catalogue(row, snapshot.data["metadataOverrides"].get(target))
        });
        let on_manual_shelf = items(&snapshot.data["lists"]).iter().any(|list| {
            owned(list, owner)
                && !list["filters"].is_object()
                && entries(list).iter().any(|entry| entry.book_uid == source)
        });
        let user = user_mut(&mut snapshot.data, owner)?;
        let old = user["readerProgress"][source].clone();
        let has_progress = old.is_object();
        let rev = revision(&old["revision"]);
        if has_progress {
            if truthy(&old["relinkedTo"]) || numeric(base) != Some(rev as f64) {
                return Err("Прогресс изменился. Обновите список и повторите выбор книги".into());
            }
        } else if !on_manual_shelf || numeric(base).unwrap_or(0.0) != 0.0 {
            return Err("Прогресс изменился. Обновите список и повторите выбор книги".into());
        }
        let has_bookmarks = !items(&user["readerBookmarks"][source]).is_empty();
        if (has_progress || has_bookmarks)
            && (!user["readerProgress"][target].is_null()
                || !items(&user["readerBookmarks"][target]).is_empty())
        {
            return Err("У выбранной книги уже есть прогресс или закладки. Перенос отменён".into());
        }
        let updated = now();
        if has_bookmarks {
            let mut bookmarks = normalize_rows(items(&user["readerBookmarks"][source]), &updated)?;
            for bookmark in &mut bookmarks {
                bookmark["sectionId"] = "".into();
                if let Some(map) = bookmark.as_object_mut() {
                    map.remove("textOffset");
                }
            }
            let rows = object(user, "readerBookmarks");
            rows.remove(source);
            rows.insert(target.into(), json!(bookmarks));
        }
        let reply_progress = if has_progress {
            let mut progress = old.clone();
            progress["sectionId"] = "".into();
            progress["pageIndex"] = 0.into();
            progress["textOffset"] = (-1).into();
            progress["hidden"] = false.into();
            progress["updatedAt"] = updated.as_str().into();
            progress["revision"] = 1.into();
            progress["generation"] = revision(&user["readerProgressGeneration"]).into();
            if let Some(meta) = &target_meta
                && let Some(map) = progress.as_object_mut()
            {
                meta.write_into(map);
            }
            let mut original = old.clone();
            original["hidden"] = true.into();
            original["relinkedTo"] = target.into();
            original["updatedAt"] = updated.as_str().into();
            original["revision"] = rev.saturating_add(1).into();
            assign(user, source, original, &updated);
            assign(user, target, progress.clone(), &updated);
            progress
        } else {
            user["updatedAt"] = updated.as_str().into();
            Value::Null
        };

        // Migrate audioProgress entries for the relinked book.
        if let Some(audio) = user["audioProgress"].as_object_mut() {
            let prefix = format!("{source}:");
            let moved: Vec<_> = audio
                .keys()
                .filter(|key| key.starts_with(&prefix))
                .cloned()
                .collect();
            for old_key in moved {
                if let Some(entry) = audio.remove(&old_key) {
                    let suffix = &old_key[prefix.len()..];
                    let new_key = format!("{target}:{suffix}");
                    audio.entry(new_key).or_insert(entry);
                }
            }
        }

        // Migrate readingGoals references (history, activity, waiting, goals, earned).
        goals::relink_book(&mut user["readingGoals"], source, target);

        // Migrate manual shelf entries (deduplicating and preserving read flag).
        if let Some(lists) = snapshot.data["lists"].as_array_mut() {
            for list in lists.iter_mut() {
                if !owned(list, owner) || list["filters"].is_object() {
                    continue;
                }
                let current_entries = entries(list);
                if !current_entries.iter().any(|entry| entry.book_uid == source) {
                    continue;
                }
                let target_exists = current_entries.iter().any(|entry| entry.book_uid == target);
                let source_read = current_entries
                    .iter()
                    .find(|entry| entry.book_uid == source)
                    .is_some_and(|entry| entry.read);
                let mut next_entries = Vec::with_capacity(current_entries.len());
                for entry in current_entries {
                    if entry.book_uid == source {
                        if !target_exists {
                            let meta = target_meta.clone().unwrap_or_else(|| entry.meta());
                            next_entries.push(Entry::with_meta(
                                target.to_owned(),
                                entry.read,
                                meta,
                            ));
                        }
                    } else if entry.book_uid == target {
                        let meta = target_meta.clone().unwrap_or_default().merge(entry.meta());
                        next_entries.push(Entry::with_meta(
                            entry.book_uid,
                            entry.read || source_read,
                            meta,
                        ));
                    } else {
                        next_entries.push(entry);
                    }
                }
                list["books"] = serde_json::to_value(&next_entries)?;
                list["updatedAt"] = updated.as_str().into();
            }
        }

        self.publish(snapshot, stamp)?;
        Ok(json!({"bookUid":target,"progress":reply_progress}))
    }

    pub fn export_reading_lists(&self, owner: &str, stamp: &str) -> Result<Value> {
        let snapshot = self.snapshot(stamp)?;
        let data = &snapshot.data;
        let user = user(data, owner)?;
        let collator =
            Collator::try_new(icu_locale_core::locale!("ru").into(), Default::default())?;
        let mut shelves: Vec<_> = items(&data["lists"])
            .iter()
            .filter(|list| owned(list, owner))
            .collect();
        shelves.sort_by(|a, b| collator.compare(string(&a["name"]), string(&b["name"])));
        let names: HashMap<_, _> = shelves
            .iter()
            .map(|line| (string(&line["id"]), string(&line["name"])))
            .collect();
        let lists: Vec<_> = shelves.into_iter().map(|shelf| {
            Ok(json!({"name":shelf["name"],"visibility":visibility(&shelf["visibility"]),
                "createdAt":shelf["createdAt"],"updatedAt":shelf["updatedAt"],
                "books":entries(shelf),"filters":normalize_filters(&shelf["filters"])?,"opds":opds(&shelf["opds"])}))
        }).collect::<Result<_>>()?;
        let pinned: Vec<_> = pin_ids(data, owner, items(&user["overviewShelfIds"]))
            .into_iter()
            .filter_map(|id| names.get(id))
            .collect();
        let mut preferences = preferences::normalize(&user["readerPreferences"]);
        self.inline_preferences(owner, &mut preferences)?;
        let updated = now();
        let bookmarks = all_bookmarks(&user["readerBookmarks"], &updated)?;
        let default_format = format(&user["defaultDownloadFormat"]);
        let channel = |key| user.get(key).map_or(default_format, format);
        Ok(json!({"version":4,"exportedAt":updated,"user":{
            "id":owner,"name":user["name"],"emailTo":text(&user["emailTo"]).trim(),
            "telegramChatId":text(&user["telegramChatId"]).trim(),
            "defaultDownloadFormat":default_format,"defaultEmailFormat":channel("defaultEmailFormat"),
            "defaultTelegramFormat":channel("defaultTelegramFormat"),"defaultOpdsFormat":format(&user["defaultOpdsFormat"]),
            "emailAsZip":user["emailAsZip"]==true,"telegramAsZip":user["telegramAsZip"]==true,
            "opdsEnabled":user["opdsEnabled"]!=false,"opdsAuthEnabled":user["opdsAuthEnabled"]==true,
            "overviewShelfLayout":overview_layout(&user["overviewShelfLayout"]),
            "uiPreferences":super::ui_preferences::normalize(&user["uiPreferences"]),
            "personalRecommendationsEnabled":user["personalRecommendationsEnabled"]!=false,
            "readingGoals":user["readingGoals"],"readerPreferences":preferences,"readerProgress":normalize_progress(&user["readerProgress"]),
            "readerBookmarks":bookmarks,"audioProgress":normalize_audio(&user["audioProgress"]),
            "discoveryPreferences":discovery::preferences(&user["discoveryPreferences"]),
            "libraryFollows":follows::normalize_follows(&user["libraryFollows"]),"overviewShelfNames":pinned,
        },"lists":lists}))
    }

    pub fn import_reading_lists(
        &self,
        owner: &str,
        stamp: &str,
        data: &Value,
        root: &str,
        limit: usize,
    ) -> Result<Value> {
        if serde_json::to_vec(data)?.len() > limit {
            return Err("Превышен размер файла импорта".into());
        }
        let lists = data["lists"]
            .as_array()
            .ok_or("Некорректный файл импорта списков")?;
        if lists.len() > 1000 {
            return Err("В импорте больше 1000 списков".into());
        }
        if lists
            .iter()
            .map(|row| items(&row["books"]).len())
            .sum::<usize>()
            > 100000
        {
            return Err("В импорте больше 100000 записей книг".into());
        }
        let mut snapshot = self.snapshot(stamp)?;
        let updated = now();
        let incoming = &data["user"];
        let mut summary = ImportCounts::default();
        let imported = import_shelves(&mut snapshot.data, owner, lists, &updated, &mut summary)?;
        let name = incoming.get("name").map(words);
        let name = if let Some(name) = name {
            if name.is_empty() {
                return Err("Имя пользователя не должно быть пустым".into());
            }
            if name.encode_utf16().count() > 80 {
                return Err("Имя пользователя слишком длинное".into());
            }
            let lower = name.to_lowercase();
            (!items(&snapshot.data["users"])
                .iter()
                .any(|row| row["id"] != owner && string(&row["name"]).to_lowercase() == lower))
            .then_some(name)
        } else {
            None
        };
        let pins = incoming["overviewShelfNames"]
            .as_array()
            .map(|names| {
                let user = user(&snapshot.data, owner)?;
                let ids = names
                    .iter()
                    .take(8)
                    .filter_map(|value| {
                        imported
                            .get(&string(value).trim().to_lowercase())
                            .cloned()
                            .map(Value::String)
                    })
                    .chain(items(&user["overviewShelfIds"]).iter().cloned())
                    .collect::<Vec<_>>();
                Ok::<_, Box<dyn std::error::Error>>(json!(pin_ids(&snapshot.data, owner, &ids)))
            })
            .transpose()?;
        let user = user_mut(&mut snapshot.data, owner)?;
        if let Some(name) = name {
            user["name"] = name.into();
        }
        if let Some(pins) = pins {
            user["overviewShelfIds"] = pins;
        }
        super::goals::merge_import(user, &incoming["readingGoals"])?;
        import_settings(user, incoming)?;
        import_positions(user, incoming, &updated, &mut summary)?;
        if incoming.get("readerPreferences").is_some() {
            let mut preferences = preferences::normalize(&incoming["readerPreferences"]);
            self.externalize_preferences(owner, root, &mut preferences)?;
            user["readerPreferences"] = preferences;
        }
        user["updatedAt"] = updated.into();
        self.publish(snapshot, stamp)?;
        Ok(
            json!({"importedLists":summary.lists,"importedBooks":summary.books,
            "importedProgress":summary.progress,"importedBookmarks":summary.bookmarks}),
        )
    }
}

#[derive(Default)]
struct ImportCounts {
    lists: usize,
    books: usize,
    progress: usize,
    bookmarks: usize,
}

fn import_shelves(
    data: &mut Value,
    owner: &str,
    lists: &[Value],
    updated: &str,
    summary: &mut ImportCounts,
) -> Result<HashMap<String, String>> {
    if data["lists"].is_null() {
        data["lists"] = json!([]);
    }
    let existing = data["lists"]
        .as_array_mut()
        .ok_or("Некорректный файл профилей")?;
    let mut ids: HashSet<_> = existing
        .iter()
        .map(|row| string(&row["id"]).to_owned())
        .collect();
    let mut by_name = HashMap::new();
    for (index, row) in existing
        .iter()
        .enumerate()
        .filter(|(_, row)| owned(row, owner))
    {
        by_name
            .entry(string(&row["name"]).to_lowercase())
            .or_insert(index);
    }
    let mut imported = HashMap::new();
    for incoming in lists {
        let name = shelf_name(&Value::String(words(&incoming["name"])))?;
        let lower = name.to_lowercase();
        let filters = normalize_filters(&incoming["filters"])?;
        // Manual and smart shelves cannot be merged without hiding data.
        let mut candidate = name.clone();
        let mut suffix = 1;
        while let Some(&index) = by_name.get(&candidate.to_lowercase()) {
            if existing[index]["filters"].is_object() == filters.is_object() {
                break;
            }
            suffix += 1;
            let ending = format!(" ({suffix})");
            candidate = name.clone();
            while candidate.encode_utf16().count() + ending.len() > 120 {
                candidate.pop();
            }
            candidate.push_str(&ending);
        }
        let index = if let Some(&index) = by_name.get(&candidate.to_lowercase()) {
            index
        } else {
            let id = loop {
                let id = crypto_support::hex(&crypto_support::random::<8>()?);
                if ids.insert(id.clone()) {
                    break id;
                }
            };
            let index = existing.len();
            existing.push(json!({"id":id,"userId":owner,"name":candidate,
                "visibility":visibility(&incoming["visibility"]),"books":[],
                "createdAt":timestamp(&incoming["createdAt"], updated)}));
            by_name.insert(candidate.to_lowercase(), index);
            summary.lists += 1;
            index
        };
        let shelf = &mut existing[index];
        imported.insert(lower, string(&shelf["id"]).to_owned());
        let mut books = entries(shelf);
        let mut positions: HashMap<_, _> = books
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.book_uid.clone(), index))
            .collect();
        for entry in entries(incoming) {
            if let Some(&index) = positions.get(&entry.book_uid) {
                books[index].read |= entry.read;
            } else {
                positions.insert(entry.book_uid.clone(), books.len());
                books.push(entry);
                summary.books += 1;
            }
        }
        shelf["visibility"] = visibility(if truthy(&shelf["visibility"]) {
            &shelf["visibility"]
        } else {
            &incoming["visibility"]
        })
        .into();
        shelf["books"] = json!(books);
        shelf["filters"] = filters;
        if let Some(value) = incoming.get("opds") {
            shelf["opds"] = opds(value);
        }
        shelf["updatedAt"] = updated.into();
    }
    Ok(imported)
}

fn import_settings(user: &mut Value, incoming: &Value) -> Result<()> {
    for key in ["emailTo", "telegramChatId"] {
        if let Some(value) = incoming.get(key) {
            user[key] = text(value).trim().into();
        }
    }
    for key in [
        "defaultDownloadFormat",
        "defaultEmailFormat",
        "defaultTelegramFormat",
        "defaultOpdsFormat",
    ] {
        if let Some(value) = incoming.get(key) {
            user[key] = format(value).into();
        }
    }
    for key in ["emailAsZip", "telegramAsZip", "opdsAuthEnabled"] {
        if let Some(value) = incoming.get(key) {
            user[key] = (value == true).into();
        }
    }
    if let Some(layout) = incoming.get("overviewShelfLayout") {
        user["overviewShelfLayout"] = overview_layout(layout);
    }
    if let Some(settings) = incoming.get("uiPreferences") {
        user["uiPreferences"] = super::ui_preferences::normalize(settings);
    }
    for key in ["opdsEnabled", "personalRecommendationsEnabled"] {
        if let Some(value) = incoming.get(key) {
            user[key] = (value != false).into();
        }
    }
    if truthy(&user["isAdmin"]) {
        user["opdsEnabled"] = false.into();
        user["opdsAuthEnabled"] = false.into();
    }
    if user["opdsEnabled"] == false
        || incoming.get("opdsAuthEnabled").is_some() && user["opdsAuthEnabled"] == false
    {
        user.as_object_mut()
            .expect("user")
            .remove("opdsAppPasswordHash");
    }
    if let Some(value) = incoming.get("discoveryPreferences") {
        user["discoveryPreferences"] = discovery::preferences(value);
    }
    if let Some(value) = incoming.get("libraryFollows") {
        user["libraryFollows"] = serde_json::to_value(follows::normalize_follows(value))?;
    }
    Ok(())
}

fn import_positions(
    user: &mut Value,
    incoming: &Value,
    updated: &str,
    summary: &mut ImportCounts,
) -> Result<()> {
    if let Some(value) = incoming.get("audioProgress") {
        let target = object(user, "audioProgress");
        for (key, mut row) in normalize_audio(value) {
            row["revision"] = next_revision(target.get(&key)).into();
            target.insert(key, row);
        }
    }
    if let Some(value) = incoming.get("readerProgress") {
        let generation = revision(&user["readerProgressGeneration"]);
        let target = object(user, "readerProgress");
        for (uid, mut row) in normalize_progress(value) {
            row["revision"] = next_revision(target.get(&uid)).into();
            row["generation"] = generation.into();
            target.insert(uid, row);
            summary.progress += 1;
        }
    }
    if let Some(value) = incoming.get("readerBookmarks") {
        let target = object(user, "readerBookmarks");
        for (uid, incoming) in all_bookmarks(value, updated)? {
            let mut merged = normalize_rows(target.get(&uid).map_or(&[], items), updated)?;
            let mut ids: HashSet<_> = merged
                .iter()
                .map(|row| string(&row["id"]).to_owned())
                .collect();
            for row in incoming {
                if ids.insert(string(&row["id"]).to_owned()) {
                    merged.push(row);
                    summary.bookmarks += 1;
                }
            }
            target.insert(uid, json!(normalize_rows(&merged, updated)?));
        }
    }
    Ok(())
}

fn normalize_progress(value: &Value) -> Map<String, Value> {
    value.as_object().into_iter().flatten().filter_map(|(uid, row)| {
        let uid = uid.trim();
        if uid.is_empty() || !row.is_object() { return None; }
        let mut normalized = json!({
            "percent":number(&row["percent"]).clamp(0.0,1.0),"sectionId":text(&row["sectionId"]).trim(),
            "pageIndex":(number(&row["pageIndex"])+0.5).floor().max(0.0) as u64,
            "textOffset":(numeric(&row["textOffset"]).unwrap_or(-1.0)+0.5).floor().max(-1.0) as i64,
            "textSnippet":clip(text(&row["textSnippet"]).trim(),240),
            "updatedAt":text(&row["updatedAt"]).trim(),"hidden":row["hidden"]==true,
            "generation":revision(&row["generation"]),"revision":revision(&row["revision"]),
        });
        if truthy(&row["relinkedTo"]) { normalized["relinkedTo"] = text(&row["relinkedTo"]).trim().into(); }
        if let Some(map) = normalized.as_object_mut() {
            BookMeta::from_saved(row).write_into(map);
        }
        Some((uid.into(),normalized))
    }).collect()
}

fn normalize_audio(value: &Value) -> Map<String, Value> {
    value
        .as_object()
        .into_iter()
        .rev()
        .flat_map(|map| map.iter().rev())
        .take(2000)
        .filter(|(key, row)| key.encode_utf16().count() <= 512 && row.is_object())
        .map(|(key, row)| (key.clone(), audio_row(row)))
        .collect()
}

fn audio_row(row: &Value) -> Value {
    let rate = number(&row["rate"]);
    json!({
        "chapter":number(&row["chapter"]).floor().clamp(0.0,100000.0) as u64,
        "time":number(&row["time"]).clamp(0.0,604800.0),
        "rate":(if rate==0.0 {1.0} else {rate}).clamp(0.5,3.0),
        "revision":revision(&row["revision"]),
        "updatedAt":clip(&text(&row["updatedAt"]),40),
    })
}

fn all_bookmarks(value: &Value, updated: &str) -> Result<HashMap<String, Vec<Value>>> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(uid, rows)| {
            let uid = uid.trim();
            let rows = rows.as_array()?;
            (!uid.is_empty())
                .then(|| normalize_rows(rows, updated).map(|rows| (uid.to_owned(), rows)))
        })
        .collect()
}

fn timestamp(value: &Value, updated: &str) -> String {
    if truthy(value) {
        text(value)
    } else {
        updated.into()
    }
}

fn revision(value: &Value) -> u64 {
    integer(value).max(0) as u64
}

fn next_revision(row: Option<&Value>) -> u64 {
    row.map_or(0, |row| revision(&row["revision"]))
        .saturating_add(1)
}

pub(super) fn overview_layout(value: &Value) -> Value {
    let mut seen = HashSet::new();
    Value::Array(
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let id = row["id"].as_str()?;
                if id.is_empty()
                    || id.encode_utf16().count() > 200
                    || id.bytes().any(|b| b < 32 || b == 127)
                    || !seen.insert(id)
                {
                    return None;
                }
                Some(json!({"id":id, "hidden":row["hidden"] == true}))
            })
            .take(256)
            .collect(),
    )
}

pub(super) fn format(value: &Value) -> &'static str {
    match text(value).trim().to_lowercase().as_str() {
        "fb2" => "fb2",
        "epub" => "epub",
        "epub3" => "epub3",
        "kepub" => "kepub",
        "kfx" => "kfx",
        "azw3" => "azw3",
        "azw8" => "azw8",
        "pdf" => "pdf",
        "mobi" => "mobi",
        _ => "original",
    }
}

fn object<'a>(user: &'a mut Value, field: &str) -> &'a mut Map<String, Value> {
    if !user[field].is_object() {
        user[field] = json!({});
    }
    user[field].as_object_mut().expect("profile field")
}

pub(super) fn user<'a>(data: &'a Value, owner: &str) -> Result<&'a Value> {
    items(&data["users"])
        .iter()
        .find(|row| row["id"] == owner)
        .ok_or_else(|| "need_profile_login".into())
}

pub(super) fn user_mut<'a>(data: &'a mut Value, owner: &str) -> Result<&'a mut Value> {
    data["users"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .find(|row| row["id"] == owner)
        .ok_or_else(|| "need_profile_login".into())
}

#[cfg(test)]
mod review_tests {
    use super::*;

    #[test]
    fn importing_a_manual_shelf_preserves_the_existing_smart_shelf() -> Result<()> {
        let mut data =
            json!({"lists":[{"id":"a","userId":"reader","name":"Travel","filters":{"lang":"en"}}]});
        let incoming = [json!({"name":"Travel","books":["one"]})];
        let mut counts = ImportCounts::default();
        for _ in 0..2 {
            import_shelves(&mut data, "reader", &incoming, "2026-01-01", &mut counts)?;
        }
        assert_eq!(data["lists"][0]["filters"]["lang"], "en");
        assert_eq!(data["lists"][1]["name"], "Travel (2)");
        assert_eq!(data["lists"][1]["books"][0]["bookUid"], "one");
        assert_eq!(counts.lists, 1);
        Ok(())
    }

    #[test]
    fn relink_moves_bookmarks_once_even_without_progress() -> Result<()> {
        for progress in [Value::Null, json!({"revision":0,"percent":0.4})] {
            let dir = tempfile::tempdir()?;
            let file = dir.path().join("reading-lists.json");
            let data = json!({"users":[{"id":"alice","readerProgress":{"old":progress},
                "readerBookmarks":{"old":[{"id":"n","note":"kept","textOffset":44}]}}],
                "lists":[{"userId":"alice","name":"A","books":["old"]}]});
            std::fs::write(&file, data.to_string())?;
            let state = ReaderState::new(dir.path());
            let stamp = crate::atomic_file::current_stamp(&file)?.unwrap();
            state.relink_progress("alice", &stamp, "old", "new", &json!(0))?;
            let saved: Value = serde_json::from_slice(&std::fs::read(&file)?)?;
            let marks = &saved["users"][0]["readerBookmarks"];
            assert!(marks.get("old").is_none());
            assert_eq!(marks["new"][0]["note"], "kept");
            assert!(marks["new"][0].get("textOffset").is_none());
        }
        Ok(())
    }
}
