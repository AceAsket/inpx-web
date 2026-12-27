use super::{ReaderState, now, profiles, string, transfer};
use crate::{Result, genre_filter::GenreFilter, standalone_catalogue::Catalogue};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use crate::delivery_journal::{History, LIMIT as HISTORY_LIMIT};

pub(super) fn allowed(user: &Value) -> GenreFilter {
    GenreFilter::from_stored(&user["genreFilter"], profiles::is_admin(user))
}

pub(super) fn books<'a>(
    cat: &Catalogue,
    filter: &GenreFilter,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, Value>> {
    let ids: Vec<_> = ids
        .into_iter()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut found = HashMap::new();
    for chunk in ids.chunks(400) {
        for row in cat.browser_books_by_uid(chunk.iter().copied())? {
            if filter.allows_book_value(&row) {
                found.insert(string(&row["_uid"]).to_owned(), row);
            }
        }
    }
    Ok(found)
}

fn history(user: &Value, cat: &Catalogue, filter: &GenreFilter, request: &Value) -> Result<Value> {
    let uid = string(&request["bookUid"]);
    let channel = string(&request["channel"]);
    let rows: Vec<_> = user["deliveryHistory"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| {
            (uid.is_empty() || r["uid"] == uid) && (channel.is_empty() || r["channel"] == channel)
        })
        .collect();
    let by_uid = books(cat, filter, rows.iter().map(|r| string(&r["uid"])))?;
    let visible: Vec<_> = rows
        .into_iter()
        .filter(|r| by_uid.contains_key(string(&r["uid"])))
        .collect();
    let items: Vec<_> = visible
        .iter()
        .skip(
            request["offset"]
                .as_u64()
                .unwrap_or_default()
                .min(HISTORY_LIMIT as u64) as usize,
        )
        .take(50)
        .map(|row| {
            let book = &by_uid[string(&row["uid"])];
            let mut item = (*row).clone();
            item["title"] = book["title"].clone();
            item["author"] = book["author"].clone();
            item
        })
        .collect();
    Ok(
        json!({"items":items, "total":visible.len(), "recommend":user["deliveryRecommendations"]!=false}),
    )
}

fn series(user: &Value, cat: &Catalogue, filter: &GenreFilter, name: &str) -> Result<Value> {
    let uids = cat.batch_series_restricted(name, filter)?;
    if uids.len() > 5000 {
        return Err("В серии больше 5000 книг. Выберите более узкую серию".into());
    }
    let by_uid = books(cat, filter, uids.iter().map(String::as_str))?;
    let mut sent = HashMap::new();
    for row in user["deliveryHistory"].as_array().into_iter().flatten() {
        let channels: &mut Vec<&str> = sent.entry(string(&row["uid"])).or_default();
        let kind = string(&row["channel"]);
        if !channels.contains(&kind) {
            channels.push(kind);
        }
    }
    let mut items = Vec::new();
    for uid in uids {
        if let Some(book) = by_uid.get(&uid) {
            items.push(json!({
                "uid": uid, "title": book["title"], "author": book["author"], "ext": book["ext"],
                "lang": book["lang"], "source": book["sourceName"], "libid": book["libid"],
                "number": book["serno"], "channels": sent.get(uid.as_str()).cloned().unwrap_or_default(),
                "percent": super::visible_progress(&user["readerProgress"][uid.as_str()])
            }));
        }
    }
    Ok(json!({"items":items}))
}

fn annual(user: &Value, cat: &Catalogue, filter: &GenreFilter) -> Result<Value> {
    let mut dates = HashMap::new();
    for (uid, row) in user["readingGoals"]["history"]
        .as_object()
        .into_iter()
        .flatten()
    {
        for field in ["first", "again"] {
            if let Some(at) = row[field].as_i64() {
                dates.insert((uid.as_str(), field == "again"), at);
            }
        }
    }
    for (uid, row) in user["readerProgress"].as_object().into_iter().flatten() {
        if row["percent"].as_f64().unwrap_or_default() >= 0.999
            && row["hidden"] != true
            && !row["relinkedTo"].is_string()
            && let Ok(at) = time::OffsetDateTime::parse(
                string(&row["updatedAt"]),
                &time::format_description::well_known::Rfc3339,
            )
        {
            dates.entry((uid, false)).or_insert(at.unix_timestamp());
        }
    }
    let by_uid = books(cat, filter, dates.keys().map(|(uid, _)| *uid))?;
    let items: Vec<_> = dates.into_iter().filter_map(|((uid,again),at)|{
        let book=by_uid.get(uid)?;
        Some(json!({"uid":uid,"at":at,"again":again,"author":book["author"],"title":book["title"],"genre":book["genre"]}))
    }).collect();
    Ok(json!({"items":items}))
}

pub struct ActivityView {
    filter: GenreFilter,
    user: Value,
    deliveries: Option<History>,
}

impl ActivityView {
    pub fn render(mut self, cat: &Catalogue, request: &Value) -> Result<Value> {
        if let Some(history) = self.deliveries {
            self.user["deliveryHistory"] = history.rows()?.into();
        }
        let user = &self.user;
        match string(&request["operation"]) {
            "history" => history(user, cat, &self.filter, request),
            "series" => series(user, cat, &self.filter, string(&request["name"])),
            "annual" => annual(user, cat, &self.filter),
            "collections" => super::collections::view(user, cat, &self.filter),
            _ => Err("Неизвестная операция".into()),
        }
    }
}

impl ReaderState {
    pub fn record_deliveries(
        &self,
        owner: &str,
        channel: &str,
        entries: &[(String, String)],
    ) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let at = now();
        let rows: Vec<_> = entries
            .iter()
            .take(HISTORY_LIMIT)
            .map(|(uid, format)| json!({"uid":uid,"channel":channel,"format":format,"at":at}))
            .collect();
        self.deliveries.append(owner, &rows)
    }

    pub fn activity_view(&self, stamp: &str, owner: &str, operation: &str) -> Result<ActivityView> {
        let mut snapshot = self.snapshot(stamp)?;
        let profile = transfer::user_mut(&mut snapshot.data, owner)?;
        let filter = allowed(profile);
        let mut user = json!({});
        let deliveries = if matches!(operation, "history" | "series") {
            user["deliveryRecommendations"] = profile["deliveryRecommendations"].take();
            self.deliveries.snapshot(owner)?
        } else {
            None
        };
        if matches!(operation, "series" | "annual") {
            user["readerProgress"] = profile["readerProgress"].take();
        }
        if operation == "annual" {
            user["readingGoals"] = profile["readingGoals"].take();
        }
        if operation == "collections" {
            user["liveCollections"] = profile["liveCollections"].take();
        }
        Ok(ActivityView {
            filter,
            user,
            deliveries,
        })
    }

    pub fn change_library_activity(
        &self,
        stamp: &str,
        owner: &str,
        cat: &Catalogue,
        request: &Value,
    ) -> Result<Value> {
        if request["operation"] == "clear" {
            self.deliveries.clear(owner)?;
            return Ok(json!({"success":true}));
        }
        let mut snapshot = self.snapshot(stamp)?;
        let user = transfer::user_mut(&mut snapshot.data, owner)?;
        let filter = allowed(user);
        match string(&request["operation"]) {
            "recommend" => user["deliveryRecommendations"] = (request["enabled"] == true).into(),
            "saveCollection" | "removeCollection" | "removeWaiting" | "selectEdition" => {
                super::collections::change(user, cat, &filter, request)?
            }
            _ => return Err("Неизвестная операция".into()),
        }
        self.publish(snapshot, stamp)?;
        Ok(json!({"success":true}))
    }
}
