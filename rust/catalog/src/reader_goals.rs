//! Profile-owned reading goals. Book positions remain in the normal progress journal.
use std::collections::{BTreeSet, HashMap};

use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde_json::{Map, Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::{ReaderState, shelves, string, transfer};
use crate::book_delivery::Book;
use crate::{Result, standalone_catalogue::Catalogue};

#[cfg(test)]
#[path = "reading_goals_tests.rs"]
mod tests;

const DAY: i64 = 86_400;
const MAX_GOALS_BYTES: usize = 12 * 1024 * 1024;
const MAX_SAFE_INTEGER: i64 = (1_i64 << 53) - 1;
const MAX_ACTIVITY_EVENTS: usize = 128;
const MAX_SESSION_SECONDS: i64 = 6 * 3600;
const YEAR_RETRY_SECONDS: i64 = 30 * DAY;
const MAX_YEAR_LOOKUPS: usize = 3;

fn seconds(value: &Value) -> Option<i64> {
    OffsetDateTime::parse(value.as_str()?, &Rfc3339)
        .ok()
        .map(|t| t.unix_timestamp())
}

fn has_year(value: &Value) -> bool {
    value.as_u64().is_some() || !string(value).is_empty()
}

fn is_prototype_key(key: &str) -> bool {
    matches!(
        key,
        "__proto__"
            | "constructor"
            | "prototype"
            | "toString"
            | "toLocaleString"
            | "valueOf"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "__defineGetter__"
            | "__defineSetter__"
            | "__lookupGetter__"
            | "__lookupSetter__"
    )
}

fn valid_key(value: &Value, max_utf16: usize) -> Result<&str> {
    let Some(text) = value.as_str() else {
        return Err("Некорректный идентификатор".into());
    };
    if text.trim().is_empty() || text.encode_utf16().count() > max_utf16 || is_prototype_key(text) {
        return Err("Некорректный идентификатор".into());
    }
    Ok(text)
}

fn safe_integer(value: &Value, min: i64, max: i64) -> Result<i64> {
    let number = if let Some(n) = value.as_i64() {
        (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER)
            .contains(&n)
            .then_some(n)
    } else if let Some(n) = value.as_u64() {
        i64::try_from(n).ok().filter(|&n| n <= MAX_SAFE_INTEGER)
    } else if let Some(f) = value.as_f64() {
        let bound = MAX_SAFE_INTEGER as f64;
        (f.is_finite() && f.fract() == 0.0 && (-bound..=bound).contains(&f)).then_some(f as i64)
    } else {
        None
    };
    match number {
        Some(n) if (min..=max).contains(&n) => Ok(n),
        _ => Err("Число вне допустимого диапазона".into()),
    }
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0),
        _ => true,
    }
}

fn value_to_js_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn slice_utf16(text: &str, max_units: usize) -> &str {
    let mut end = 0;
    let mut units = 0;
    for ch in text.chars() {
        let next = units + ch.len_utf16();
        if next > max_units {
            break;
        }
        units = next;
        end += ch.len_utf8();
    }
    &text[..end]
}

fn ensure_state(state: &mut Value) -> &mut Map<String, Value> {
    if !state.is_object() {
        *state = Value::Object(Map::new());
    }
    let root = state.as_object_mut().expect("reading goals object");
    for key in ["goals", "history", "activity", "waiting", "earned"] {
        if !root.get(key).is_some_and(Value::is_object) {
            root.insert(key.into(), Value::Object(Map::new()));
        }
    }
    root
}

fn ensure_record<'a>(state: &'a mut Value, section: &str, uid: &str) -> &'a mut Map<String, Value> {
    let bucket = ensure_state(state)
        .get_mut(section)
        .and_then(Value::as_object_mut)
        .expect("reading goals section");
    let entry = bucket
        .entry(uid.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry.as_object_mut().expect("reading goals record")
}

fn interval_bound(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|f| f.is_finite() && f.fract() == 0.0)
            .map(|f| f as i64)
    })
}

fn merge_intervals(existing: Option<&Value>, added: (i64, i64)) -> Value {
    let mut pairs = Vec::new();
    if let Some(items) = existing.and_then(Value::as_array) {
        pairs.reserve(items.len() + 1);
        for item in items {
            if let Some(pair) = item.as_array()
                && pair.len() >= 2
                && let (Some(start), Some(end)) =
                    (interval_bound(&pair[0]), interval_bound(&pair[1]))
            {
                pairs.push((start, end));
            }
        }
    }
    pairs.push(added);
    pairs.sort_unstable_by_key(|&(start, _)| start);
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(pairs.len());
    for (start, end) in pairs {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    Value::Array(merged.into_iter().map(|(s, e)| json!([s, e])).collect())
}

fn apply_activity(state: &mut Value, request: &Value, now: i64) -> Result<()> {
    let Some(events) = request["events"]
        .as_array()
        .filter(|list| list.len() <= MAX_ACTIVITY_EVENTS)
    else {
        return Err("Слишком много событий".into());
    };
    ensure_state(state);
    let max_timestamp = now.saturating_add(300);
    for event in events {
        if !event.is_object() {
            return Err("Число вне допустимого диапазона".into());
        }
        let uid = valid_key(&event["uid"], 512)?;
        let mode = event["mode"]
            .as_str()
            .filter(|mode| matches!(*mode, "text" | "audio"))
            .ok_or("Неизвестный режим чтения")?;
        let start = safe_integer(&event["start"], 1, max_timestamp)?;
        let end = safe_integer(&event["end"], 1, max_timestamp)?;
        if end <= start {
            return Err("Пустой сеанс".into());
        }
        if end - start > MAX_SESSION_SECONDS {
            return Err("Слишком длинный сеанс".into());
        }
        let book = ensure_record(state, "activity", uid);
        let merged = merge_intervals(book.get(mode), (start, end));
        book.insert(mode.into(), merged);
        if event.get("chapter").is_some_and(is_truthy) && mode == "text" {
            let history = ensure_record(state, "history", uid);
            let previous = history.get("chapter").and_then(interval_bound).unwrap_or(0);
            history.insert("chapter".into(), previous.max(end).into());
        }
    }
    Ok(())
}

fn apply_visit(state: &mut Value, marks: &Value, request: &Value, now: i64) -> Result<()> {
    ensure_state(state);
    let uid = valid_key(&request["bookUid"], 512)?;
    let mark_id = &request["markId"];
    if mark_id.is_null() {
        return Ok(());
    }
    let note = marks
        .get(uid)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|mark| mark.get("id") == Some(mark_id) && mark.get("note").is_some_and(is_truthy));
    if let Some(note) = note
        && let Some(created) = seconds(&note["createdAt"])
        && created > 0
        && now - created >= 30 * DAY
    {
        let raw_detail = if note.get("excerpt").is_some_and(is_truthy) {
            value_to_js_string(&note["excerpt"])
        } else {
            value_to_js_string(&note["note"])
        };
        let detail = slice_utf16(&raw_detail, 1024).to_owned();
        let earned = ensure_state(state)
            .get_mut("earned")
            .and_then(Value::as_object_mut)
            .expect("earned map");
        if !earned.get("letter").is_some_and(is_truthy) {
            let badge = json!({"at": now, "books": [uid], "detail": detail});
            earned.insert("letter".into(), badge);
        }
    }
    Ok(())
}

// Track actual transitions, including shelf actions. Position retries cannot create a second finish.
pub(super) fn transition(user: &mut Value, uid: &str, next: &Value) -> bool {
    if next["hidden"] == true || next["relinkedTo"].is_string() {
        return false;
    }
    let Some(at) = seconds(&next["updatedAt"]) else {
        return false;
    };
    let complete = next["percent"].as_f64().unwrap_or(0.0) >= 0.999;
    let row = &user["readingGoals"]["history"][uid];
    if complete && row["first"].is_null() {
        user["readingGoals"]["history"][uid]["first"] = at.into();
        return true;
    }
    let started = row["reread"].as_i64().unwrap_or(i64::MAX);
    if at >= started && !row["first"].is_null() && row["again"].is_null() {
        if !complete && row["reopened"].is_null() {
            user["readingGoals"]["history"][uid]["reopened"] = at.into();
            return true;
        }
        if complete && row["reopened"].as_i64().is_some_and(|start| at >= start) {
            user["readingGoals"]["history"][uid]["again"] = at.into();
            return true;
        }
    }
    false
}

fn engine(input: Value) -> Result<Value> {
    let rt = Runtime::new()?;
    rt.set_memory_limit(96 * 1024 * 1024);
    rt.set_max_stack_size(512 * 1024);
    let start = std::time::Instant::now();
    rt.set_interrupt_handler(Some(Box::new(move || start.elapsed().as_secs() >= 4)));
    let ctx = Context::full(&rt)?;
    ctx.with(|ctx| -> Result<Value> {
        let function: Function = ctx
            .eval(include_str!("reading_goals.js"))
            .catch(&ctx)
            .map_err(|e| format!("Reading goals: {e}"))?;
        let input = ctx.json_parse(serde_json::to_vec(&input)?)?;
        let result: String = function
            .call((input,))
            .catch(&ctx)
            .map_err(|e| format!("{e}"))?;
        Ok(serde_json::from_str(&result)?)
    })
}

pub(super) fn merge_import(user: &mut Value, exported: &Value) -> Result<()> {
    if !exported.is_null() {
        let result = engine(json!({
            "op": "import",
            "state": user["readingGoals"],
            "incoming": exported,
            "now": OffsetDateTime::now_utc().unix_timestamp(),
        }))?;
        if serde_json::to_vec(&result)?.len() > MAX_GOALS_BYTES {
            return Err("Превышен размер истории целей".into());
        }
        user["readingGoals"] = result;
    }
    Ok(())
}

fn replace_uid_in_array(value: &mut Value, source: &str, target: &str) {
    let Some(items) = value.as_array_mut() else {
        return;
    };
    if !items.iter().any(|item| item.as_str() == Some(source)) {
        return;
    }
    let mut seen_target = false;
    let mut updated = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        match item.as_str() {
            Some(uid) if uid == source || uid == target => {
                if !seen_target {
                    seen_target = true;
                    updated.push(Value::String(target.to_owned()));
                }
            }
            _ => updated.push(item),
        }
    }
    *items = updated;
}

fn merge_interval_arrays(existing: Option<&Value>, incoming: Option<&Value>) -> Value {
    let mut pairs = Vec::new();
    for list in [existing, incoming].into_iter().flatten() {
        for item in list.as_array().into_iter().flatten() {
            if let Some(pair) = item.as_array()
                && pair.len() >= 2
                && let (Some(start), Some(end)) =
                    (interval_bound(&pair[0]), interval_bound(&pair[1]))
            {
                pairs.push((start, end));
            }
        }
    }
    pairs.sort_unstable_by_key(|&(start, _)| start);
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(pairs.len());
    for (start, end) in pairs {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    Value::Array(merged.into_iter().map(|(s, e)| json!([s, e])).collect())
}

pub(super) fn relink_book(state: &mut Value, source: &str, target: &str) {
    let Some(root) = state.as_object_mut() else {
        return;
    };
    if let Some(history) = root.get_mut("history").and_then(Value::as_object_mut)
        && let Some(src) = history.remove(source)
        && let Some(src_obj) = src.as_object()
    {
        let entry = history
            .entry(target.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        let dst = entry.as_object_mut().expect("history target");
        if let Some(first) = src_obj.get("first").and_then(interval_bound) {
            let merged = dst
                .get("first")
                .and_then(interval_bound)
                .map_or(first, |prev| prev.min(first));
            dst.insert("first".into(), merged.into());
        }
        for key in ["reread", "reopened", "again", "chapter", "yearChecked"] {
            if let Some(val) = src_obj.get(key).and_then(interval_bound) {
                let merged = dst
                    .get(key)
                    .and_then(interval_bound)
                    .map_or(val, |prev| prev.max(val));
                dst.insert(key.into(), merged.into());
            }
        }
        if !dst.get("publicationYear").is_some_and(has_year)
            && let Some(year) = src_obj.get("publicationYear").filter(|v| has_year(v))
        {
            dst.insert("publicationYear".into(), year.clone());
        }
    }
    if let Some(activity) = root.get_mut("activity").and_then(Value::as_object_mut)
        && let Some(src) = activity.remove(source)
        && let Some(src_obj) = src.as_object()
    {
        let entry = activity
            .entry(target.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        let dst = entry.as_object_mut().expect("activity target");
        for mode in ["text", "audio"] {
            if src_obj.get(mode).is_some() {
                let merged = merge_interval_arrays(dst.get(mode), src_obj.get(mode));
                dst.insert(mode.into(), merged);
            }
        }
    }
    if let Some(waiting) = root.get_mut("waiting").and_then(Value::as_object_mut)
        && let Some(src) = waiting.remove(source)
    {
        let replace = match waiting.get(target) {
            None => true,
            Some(dst) => match (seconds(&src), seconds(dst)) {
                (Some(s), Some(d)) => s < d,
                (Some(_), None) => true,
                _ => false,
            },
        };
        if replace {
            waiting.insert(target.to_owned(), src);
        }
    }
    if let Some(goals) = root.get_mut("goals").and_then(Value::as_object_mut) {
        for goal in goals.values_mut() {
            if let Some(obj) = goal.as_object_mut() {
                if let Some(books) = obj.get_mut("books") {
                    replace_uid_in_array(books, source, target);
                }
                if obj.get("choice").and_then(Value::as_str) == Some(source) {
                    obj.insert("choice".into(), Value::String(target.to_owned()));
                }
            }
        }
    }
    if let Some(earned) = root.get_mut("earned").and_then(Value::as_object_mut) {
        for badge in earned.values_mut() {
            if let Some(books) = badge.as_object_mut().and_then(|o| o.get_mut("books")) {
                replace_uid_in_array(books, source, target);
            }
        }
    }
}

#[cfg(test)]
mod relink_tests {
    use serde_json::json;

    use super::relink_book;

    #[test]
    fn relink_book_migrates_history_activity_waiting_goals_and_earned() {
        let mut state = json!({
            "history": {
                "old": {"first": 100, "chapter": 150, "publicationYear": 1998},
                "new": {"first": 200, "chapter": 120}
            },
            "activity": {
                "old": {"text": [[10, 20], [30, 40]], "audio": [[5, 15]]},
                "new": {"text": [[18, 32]]}
            },
            "waiting": {"old": "2025-01-01T00:00:00Z"},
            "goals": {
                "g1": {"kind": "series", "books": ["old", "other", "new"], "choice": "old"}
            },
            "earned": {
                "ink": {"at": 100, "books": ["old", "b2"]}
            }
        });
        relink_book(&mut state, "old", "new");
        assert!(state["history"]["old"].is_null());
        assert_eq!(state["history"]["new"]["first"], 100);
        assert_eq!(state["history"]["new"]["chapter"], 150);
        assert_eq!(state["history"]["new"]["publicationYear"], 1998);
        assert!(state["activity"]["old"].is_null());
        assert_eq!(state["activity"]["new"]["text"], json!([[10, 40]]));
        assert_eq!(state["activity"]["new"]["audio"], json!([[5, 15]]));
        assert!(state["waiting"]["old"].is_null());
        assert_eq!(state["waiting"]["new"], "2025-01-01T00:00:00Z");
        assert_eq!(state["goals"]["g1"]["books"], json!(["new", "other"]));
        assert_eq!(state["goals"]["g1"]["choice"], "new");
        assert_eq!(state["earned"]["ink"]["books"], json!(["new", "b2"]));
    }
}

impl ReaderState {
    pub fn reading_goals_year_candidates(
        &self,
        owner: &str,
        stamp: &str,
        catalogue: &Catalogue,
    ) -> Result<Vec<(String, Book)>> {
        let snapshot = self.snapshot(stamp)?;
        let user = transfer::user(&snapshot.data, owner)?;
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let cutoff = now - YEAR_RETRY_SECONDS;
        let mut ids: BTreeSet<&str> = BTreeSet::new();
        for map in [&user["readerProgress"], &user["readingGoals"]["history"]] {
            ids.extend(
                map.as_object()
                    .into_iter()
                    .flatten()
                    .map(|(uid, _)| uid.as_str()),
            );
        }
        let pending: Vec<&str> = ids
            .into_iter()
            .filter(|&uid| {
                let history = &user["readingGoals"]["history"][uid];
                let completed = history["first"].is_number()
                    || user["readerProgress"][uid]["percent"]
                        .as_f64()
                        .unwrap_or_default()
                        >= 0.999;
                completed
                    && !has_year(&history["publicationYear"])
                    && history["yearChecked"].as_i64().unwrap_or_default() < cutoff
            })
            .collect();
        if pending.is_empty() {
            return Ok(Vec::new());
        }
        let mut candidates = Vec::new();
        for chunk in pending.chunks(500) {
            for row in catalogue.browser_books_by_uid(chunk.iter().copied())? {
                if has_year(&row["publishedYear"]) || has_year(&row["year"]) {
                    continue;
                }
                let uid = string(&row["_uid"]).to_owned();
                if uid.is_empty() {
                    continue;
                }
                if let Ok(book) = serde_json::from_value::<Book>(row) {
                    candidates.push((uid, book));
                    if candidates.len() >= MAX_YEAR_LOOKUPS {
                        return Ok(candidates);
                    }
                }
            }
        }
        Ok(candidates)
    }

    pub fn reading_goals(
        &self,
        owner: &str,
        stamp: &str,
        request: &Value,
        catalogue: Option<&Catalogue>,
        fetched_years: &[(String, Value)],
    ) -> Result<Value> {
        let mut snapshot = self.snapshot(stamp)?;
        let op = request["operation"].as_str().unwrap_or("get");
        if !matches!(
            op,
            "get" | "save" | "remove" | "activity" | "visit" | "pick" | "taste"
        ) {
            return Err("Неизвестная операция с целями".into());
        }
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if matches!(op, "activity" | "visit") {
            let user = transfer::user(&snapshot.data, owner)?;
            let mut next_state = user["readingGoals"].clone();
            if op == "activity" {
                apply_activity(&mut next_state, request, now)?;
            } else {
                apply_visit(&mut next_state, &user["readerBookmarks"], request, now)?;
            }
            if next_state != user["readingGoals"] {
                if serde_json::to_vec(&next_state)?.len() > MAX_GOALS_BYTES {
                    return Err("Превышен размер истории целей".into());
                }
                let user = transfer::user_mut(&mut snapshot.data, owner)?;
                user["readingGoals"] = next_state;
                self.publish(snapshot, stamp)?;
            }
            return Ok(json!({"accepted": true}));
        }
        let user = transfer::user(&snapshot.data, owner)?;
        let shelves: Vec<_> = shelves::items(&snapshot.data["lists"])
            .iter()
            .filter(|s| shelves::owned(s, owner) && !s["filters"].is_object())
            .map(|s| {
                json!({
                    "id": s["id"],
                    "name": s["name"],
                    "books": shelves::entries(s).iter().map(|e| &e.book_uid).collect::<Vec<_>>(),
                })
            })
            .collect();
        let mut config = request["goal"].clone();
        if op == "save" && config["kind"] == "series" {
            let name = super::bounded(string(&config["value"]), 256)?;
            let restriction = crate::genre_filter::GenreFilter::from_stored(
                &user["genreFilter"],
                super::profiles::is_admin(user),
            );
            config["books"] = json!(
                catalogue
                    .ok_or("Каталог недоступен")?
                    .batch_series_restricted(name, &restriction)?
            );
        }
        let fetched: HashMap<&str, &Value> = fetched_years
            .iter()
            .map(|(uid, year)| (uid.as_str(), year))
            .collect();
        let mut metadata = Vec::new();
        if let Some(catalogue) = catalogue {
            let mut ids: BTreeSet<&str> = BTreeSet::new();
            for map in [
                &user["readerProgress"],
                &user["readerBookmarks"],
                &user["readingGoals"]["history"],
                &user["readingGoals"]["activity"],
            ] {
                ids.extend(
                    map.as_object()
                        .into_iter()
                        .flatten()
                        .map(|(s, _)| s.as_str()),
                );
            }
            for books in shelves
                .iter()
                .map(|s| &s["books"])
                .chain(std::iter::once(&config["books"]))
                .chain(
                    user["readingGoals"]["goals"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(_, g)| &g["books"]),
                )
            {
                ids.extend(
                    books
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str),
                );
            }
            let ids: Vec<_> = ids.into_iter().collect();
            for chunk in ids.chunks(500) {
                for row in catalogue.browser_books_by_uid(chunk.iter().copied())? {
                    let uid = string(&row["_uid"]);
                    let history = &user["readingGoals"]["history"][uid];
                    let year = [
                        Some(&row["publishedYear"]),
                        Some(&row["year"]),
                        Some(&history["publicationYear"]),
                        fetched.get(uid).copied(),
                    ]
                    .into_iter()
                    .flatten()
                    .find(|value| has_year(value))
                    .cloned()
                    .unwrap_or(Value::Null);
                    let adapted = &snapshot.data["metadataOverrides"][uid];
                    metadata.push(json!({
                        "uid": uid,
                        "title": adapted.get("title").unwrap_or(&row["title"]),
                        "author": adapted.get("author").unwrap_or(&row["author"]),
                        "genre": row["genre"],
                        "series": adapted.get("series").unwrap_or(&row["series"]),
                        "year": year,
                    }));
                }
            }
        }
        let user = transfer::user_mut(&mut snapshot.data, owner)?;
        let checked_publication_years = !fetched_years.is_empty();
        for (uid, year) in fetched_years {
            let h = &mut user["readingGoals"]["history"][uid.as_str()];
            h["yearChecked"] = now.into();
            if !year.is_null() {
                h["publicationYear"] = year.clone();
            }
        }
        let out = engine(json!({
            "op": op,
            "request": {
                "id": request["id"],
                "zone": request["zone"],
                "events": request["events"],
                "replace": request["replace"] == true,
                "bookUid": request["bookUid"],
                "markId": request["markId"],
            },
            "goal": config,
            "state": user["readingGoals"],
            "progress": &user["readerProgress"],
            "marks": &user["readerBookmarks"],
            "meta": metadata,
            "shelves": shelves,
            "now": OffsetDateTime::now_utc().unix_timestamp(),
        }))?;
        if checked_publication_years || out["state"] != user["readingGoals"] {
            if serde_json::to_vec(&out["state"])?.len() > MAX_GOALS_BYTES {
                return Err("Превышен размер истории целей".into());
            }
            user["readingGoals"] = out["state"].clone();
            self.publish(snapshot, stamp)?;
        }
        Ok(out["view"].clone())
    }
}
