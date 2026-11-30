//! Profile-owned reading goals. Book positions remain in the normal progress journal.
use super::{ReaderState, shelves, string, transfer};
use crate::{Result, standalone_catalogue::Catalogue};
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[cfg(test)]
#[path = "reading_goals_tests.rs"]
mod tests;

fn seconds(value: &Value) -> Option<i64> {
    OffsetDateTime::parse(value.as_str()?, &Rfc3339)
        .ok()
        .map(|t| t.unix_timestamp())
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
        let result = engine(
            json!({"op":"import","state":user["readingGoals"],"incoming":exported,
            "now":OffsetDateTime::now_utc().unix_timestamp()}),
        )?;
        user["readingGoals"] = result;
    }
    Ok(())
}

impl ReaderState {
    pub fn reading_goals(
        &self,
        owner: &str,
        stamp: &str,
        request: &Value,
        catalogue: Option<&Catalogue>,
        preview_sources: Option<&[crate::library_sources::Source]>,
    ) -> Result<Value> {
        let mut snapshot = self.snapshot(stamp)?;
        let op = request["operation"].as_str().unwrap_or("get");
        if !matches!(
            op,
            "get" | "save" | "remove" | "activity" | "visit" | "pick" | "taste"
        ) {
            return Err("Неизвестная операция с целями".into());
        }
        let user = transfer::user(&snapshot.data, owner)?;
        let shelves: Vec<_> = if matches!(op, "get" | "save" | "pick" | "taste" | "remove") {
            shelves::items(&snapshot.data["lists"]).iter().filter(|s| shelves::owned(s,owner) && !s["filters"].is_object())
                .map(|s| json!({"id":s["id"],"name":s["name"],"books":shelves::entries(s).iter().map(|e| &e.book_uid).collect::<Vec<_>>() })).collect()
        } else {
            vec![]
        };
        let mut config = request["goal"].clone();
        if op == "save" && config["kind"] == "series" {
            let name = super::bounded(string(&config["value"]), 256)?;
            config["books"] = json!(catalogue.ok_or("Каталог недоступен")?.batch_series(name)?);
        }
        let mut metadata = Vec::new();
        let mut publication_years = Vec::new();
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if let Some(catalogue) = catalogue.filter(|_| !matches!(op, "activity" | "visit")) {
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
                    let mut year = [
                        &row["publishedYear"],
                        &row["year"],
                        &history["publicationYear"],
                    ]
                    .into_iter()
                    .find(|value| value.as_u64().is_some() || !string(value).is_empty())
                    .cloned()
                    .unwrap_or(Value::Null);
                    // Some indexes have no publication year. Reuse the bounded book preview and
                    // remember unsuccessful lookups so reopening the panel does not reread the archive.
                    let completed = history["first"].is_number()
                        || user["readerProgress"][uid]["percent"]
                            .as_f64()
                            .unwrap_or_default()
                            >= 0.999;
                    if op == "get"
                        && completed
                        && year.is_null()
                        && publication_years.len() < 3
                        && history["yearChecked"].as_i64().unwrap_or_default() < now - 30 * 86400
                        && let Some(sources) = preview_sources
                        && let Ok(book) =
                            serde_json::from_value::<crate::book_delivery::Book>(row.clone())
                    {
                        let preview = crate::book_preview::read(uid, Some(&book), sources);
                        year = preview["bookPreview"]["publishedYear"].clone();
                        publication_years.push((uid.to_owned(), year.clone()));
                    }
                    let adapted = &snapshot.data["metadataOverrides"][uid];
                    metadata.push(json!({"uid":uid,"title":adapted.get("title").unwrap_or(&row["title"]),
                        "author":adapted.get("author").unwrap_or(&row["author"]),"genre":row["genre"],
                        "series":adapted.get("series").unwrap_or(&row["series"]),"year":year}));
                }
            }
        }
        let user = transfer::user_mut(&mut snapshot.data, owner)?;
        let checked_publication_years = !publication_years.is_empty();
        for (uid, year) in publication_years {
            let h = &mut user["readingGoals"]["history"][uid];
            h["yearChecked"] = now.into();
            if !year.is_null() {
                h["publicationYear"] = year;
            }
        }
        let lightweight = matches!(op, "activity" | "visit");
        let out = engine(
            json!({"op":op,"request":{"id":request["id"],"zone":request["zone"],"events":request["events"],
                "replace":request["replace"]==true,"bookUid":request["bookUid"],"markId":request["markId"]},"goal":config,"state":user["readingGoals"],
            "progress":if lightweight {&Value::Null} else {&user["readerProgress"]},
            "marks":if op=="activity" {&Value::Null} else {&user["readerBookmarks"]},
            "meta":metadata,"shelves":shelves,"now":OffsetDateTime::now_utc().unix_timestamp()}),
        )?;
        if checked_publication_years || out["state"] != user["readingGoals"] {
            if serde_json::to_vec(&out["state"])?.len() > 12 * 1024 * 1024 {
                return Err("Превышен размер истории целей".into());
            }
            user["readingGoals"] = out["state"].clone();
            self.publish(snapshot, stamp)?;
        }
        Ok(out["view"].clone())
    }
}
