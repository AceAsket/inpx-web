use super::{
    ReaderState,
    activity::{allowed, books},
    bounded, now, profiles, string, transfer,
};
use crate::{Result, crypto_support, genre_filter::GenreFilter, standalone_catalogue::Catalogue};
use serde_json::{Value, json};

fn rows(list: &Value) -> impl Iterator<Item = &Value> {
    list["rows"].as_array().into_iter().flatten()
}

pub(super) fn view(user: &Value, cat: &Catalogue, filter: &GenreFilter) -> Result<Value> {
    let mut lists = user["liveCollections"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let found = books(
        cat,
        filter,
        lists
            .iter()
            .flat_map(rows)
            .filter_map(|row| row["uid"].as_str())
            .filter(|id| !id.is_empty()),
    )?;
    for list in &mut lists {
        for row in list["rows"].as_array_mut().into_iter().flatten() {
            if let Some(book) = found.get(string(&row["uid"])) {
                row["ext"] = book["ext"].clone();
            } else {
                row["uid"] = Value::Null;
            }
        }
    }
    Ok(json!({"items":lists}))
}

pub(super) fn change(
    user: &mut Value,
    cat: &Catalogue,
    filter: &GenreFilter,
    request: &Value,
) -> Result<()> {
    let mut lists = user["liveCollections"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if request["operation"] == "saveCollection" {
        let waiting = request["waiting"] == true;
        let existing = lists
            .iter()
            .position(|list| list["id"] == "waiting")
            .filter(|_| waiting);
        let name = if waiting {
            "Список ожидания"
        } else {
            bounded(string(&request["name"]), 90)?
        };
        let size = rows(request).count();
        if name.is_empty()
            || size == 0
            || size + lists.iter().map(|l| rows(l).count()).sum::<usize>() > 1000
            || (lists.len() >= 50 && existing.is_none())
            || (waiting && size != 1)
        {
            return Err(
                "Укажите название и книги. В профиле доступно до 50 подборок и 1000 позиций".into(),
            );
        }
        let mut clean = Vec::new();
        let found = books(
            cat,
            filter,
            rows(request)
                .filter_map(|row| row["uid"].as_str())
                .filter(|id| !id.is_empty()),
        )?;
        for row in rows(request) {
            let title = bounded(string(&row["title"]), 512)?;
            let author = bounded(string(&row["author"]), 512)?;
            let isbn = bounded(string(&row["isbn"]), 20)?;
            let uid = string(&row["uid"]);
            if title.is_empty() || (!uid.is_empty() && !found.contains_key(uid)) {
                return Err("Проверьте название и доступность выбранной книги".into());
            }
            clean.push(json!({"title":title,"author":author,"isbn":isbn,"uid":uid,"choices":row["choices"]==true}));
        }
        if let Some(position) = existing {
            let previous = lists.remove(position);
            if rows(&previous).any(|row| {
                words(string(&row["title"])) == words(string(&clean[0]["title"]))
                    && words(string(&row["author"])) == words(string(&clean[0]["author"]))
            }) {
                return Err("Эта книга уже в списке ожидания".into());
            }
            clean.extend(rows(&previous).cloned());
        }
        let id = if waiting {
            "waiting".to_owned()
        } else {
            crypto_support::hex(&crypto_support::random::<16>()?)
        };
        lists.insert(0, json!({"name":name,"id":id,"rows":clean}));
    } else {
        let index = lists
            .iter()
            .position(|l| l["id"] == request["id"])
            .ok_or("Подборка не найдена")?;
        if request["operation"] == "removeCollection" {
            lists.remove(index);
        } else {
            let n = request["index"]
                .as_u64()
                .filter(|n| *n < 1000)
                .ok_or("Неверная позиция")?;
            let entries = lists[index]["rows"]
                .as_array_mut()
                .ok_or("Позиция не найдена")?;
            let row = entries.get_mut(n as usize).ok_or("Позиция не найдена")?;
            if row["title"] != request["title"] || row["author"] != request["author"] {
                return Err("Список изменился. Откройте его заново".into());
            }
            if request["operation"] == "removeWaiting" {
                if request["id"] != "waiting" {
                    return Err("Укажите список ожидания".into());
                }
                entries.remove(n as usize);
                if entries.is_empty() {
                    lists.remove(index);
                }
            } else {
                let uid = string(&request["bookUid"]);
                cat.browser_book(uid)?
                    .filter(|b| filter.allows_book_value(b))
                    .ok_or("Книга недоступна")?;
                row["uid"] = uid.into();
                row["choices"] = false.into();
            }
        }
    }
    user["liveCollections"] = lists.into();
    Ok(())
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
fn same_author(requested: &str, candidate: &str) -> bool {
    let names = words(candidate);
    let mut wanted = words(requested);
    wanted.retain(|w| w.chars().count() > 1 && w != "and");
    !wanted.is_empty() && wanted.iter().all(|word| names.contains(word))
}

fn resolve(cat: &Catalogue, filter: &GenreFilter, row: &mut Value) -> Result<()> {
    if let Some(isbn) = crate::isbn::normalize(string(&row["isbn"]))
        && cat.isbn_filter_ready()
    {
        let query = json!({"isbn":isbn, "del":0, "limit":2});
        let matches = cat.browser_books_restricted(query.as_object().unwrap(), filter)?;
        if matches["totalFound"] == 1 {
            row["uid"] = matches["found"][0]["_uid"].clone();
            row["choices"] = false.into();
            return Ok(());
        }
        if matches["totalFound"].as_u64().unwrap_or_default() > 1 {
            row["choices"] = true.into();
            row["uid"] = Value::Null;
            return Ok(());
        }
    }
    let title = string(&row["title"]);
    let query = json!({"title":format!("={title}"),"del":0,"limit":60});
    let result = cat.browser_books_restricted(query.as_object().unwrap(), filter)?;
    let mut exact = result["found"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|book| {
            words(string(&book["title"])) == words(title)
                && same_author(string(&row["author"]), string(&book["author"]))
        });
    let uid = exact.next().map(|book| book["_uid"].clone());
    let ambiguous = exact.next().is_some() || result["totalFound"].as_u64().unwrap_or(0) > 60;
    row["choices"] = (ambiguous || (uid.is_none() && result["totalFound"] != 0)).into();
    row["uid"] = uid.filter(|_| !ambiguous).unwrap_or_default();
    Ok(())
}

// The expensive lookups run outside the profile lock. A concurrent edit wins.
impl ReaderState {
    pub fn pending_collections(&self, stamp: &str, only: Option<&str>) -> Result<Vec<Value>> {
        let snapshot = self.snapshot(stamp)?;
        let users = snapshot.data["users"].as_array().into_iter().flatten();
        let mut jobs = Vec::new();
        for user in users {
            if profiles::anonymous(user)
                || user["blocked"] == true
                || only.is_some_and(|owner| user["id"] != owner)
                || !user["liveCollections"]
                    .as_array()
                    .is_some_and(|lists| !lists.is_empty())
            {
                continue;
            }
            jobs.push(json!({
                "id": user["id"], "genreFilter": user["genreFilter"],
                "isAdmin": user["isAdmin"], "before": user["liveCollections"]
            }));
        }
        Ok(jobs)
    }

    pub fn resolve_collections(cat: &Catalogue, job: &mut Value) -> Result<()> {
        let filter = allowed(job);
        let mut lists = job["before"].clone();
        let found = books(
            cat,
            &filter,
            lists
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(rows)
                .filter_map(|row| row["uid"].as_str())
                .filter(|id| !id.is_empty()),
        )?;
        let mut added = 0;
        for list in lists.as_array_mut().into_iter().flatten() {
            for row in list["rows"].as_array_mut().into_iter().flatten() {
                if found.contains_key(string(&row["uid"])) {
                    continue;
                }
                resolve(cat, &filter, row)?;
                if row["uid"].is_string() {
                    added += 1;
                }
            }
        }
        job["after"] = lists;
        job["added"] = added.into();
        Ok(())
    }

    pub fn apply_collections(&self, stamp: &str, job: &Value) -> Result<()> {
        if job["before"] == job["after"] {
            return Ok(());
        }
        let mut snapshot = self.snapshot(stamp)?;
        let user = transfer::user_mut(&mut snapshot.data, string(&job["id"]))?;
        if user["liveCollections"] != job["before"]
            || user["genreFilter"] != job["genreFilter"]
            || user["isAdmin"] != job["isAdmin"]
            || user["blocked"] == true
        {
            return Err("Подборка изменилась во время проверки".into());
        }
        user["liveCollections"] = job["after"].clone();
        if job["added"].as_u64().unwrap_or_default() > 0 {
            let at = now();
            let id = crypto_support::hex(&crypto_support::random::<16>()?);
            super::notifications::append(
                user,
                &json!({"id":format!("collection:{id}"),"at":at,"kind":"collection",
                "title":"Обновились живые подборки","body":format!("Новых совпадений — {}. Откройте список ожидания.",job["added"])}),
            );
        }
        self.publish(snapshot, stamp)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn author_is_required_and_order_independent() {
        assert!(super::same_author("И. Семёнов", "Семенов, Иван"));
        assert!(!super::same_author("", "Иван Семёнов"));
        assert!(!super::same_author("Иван Семёнов", "Пётр Семёнов"));
    }
}
