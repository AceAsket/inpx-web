use super::{State, exchange::allowed_book};
use inpx_catalog::{Result, genre_filter::GenreFilter};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_RESPONSE: usize = 2 * 1024 * 1024;
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
static CACHE: Mutex<Vec<(String, Instant, Value)>> = Mutex::new(Vec::new());

pub(super) fn providers(state: &State) -> Result<Value> {
    let enabled = !std::env::var("INPX_EXTERNAL_REVIEWS").is_ok_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off"
        )
    });
    let settings = state.access.shared_discovery_config()?;
    Ok(
        json!({"enabled":enabled,"fantlab":enabled && settings["reviewsFantlab"]!=false,
        "litres":enabled && settings["reviewsLitres"]!=false}),
    )
}

pub(super) fn lookup(state: &State, request: &Value, restriction: &GenreFilter) -> Result<Value> {
    let provider = request["provider"].as_str().unwrap_or_default();
    if providers(state)?[provider] != true {
        return Err("Внешние отзывы отключены администратором".into());
    }
    let book = allowed_book(
        state,
        request["bookUid"].as_str().unwrap_or_default(),
        restriction,
    )?
    .ok_or("Книга недоступна")?;
    let title = book.title.trim();
    if title.is_empty() || title.len() > 1024 {
        return Err("Проверьте название книги".into());
    }
    let id = request["workId"].as_u64().filter(|n| *n > 0);
    let page = request["page"].as_u64().unwrap_or(1).clamp(1, 100);
    let fantlab = match request["provider"].as_str() {
        Some("fantlab") => true,
        Some("litres") => false,
        _ => return Err("Неизвестный источник".into()),
    };
    let q = percent_encoding::utf8_percent_encode(title, percent_encoding::NON_ALPHANUMERIC);
    let url = match (fantlab, id) {
        (true, None) => format!("https://api.fantlab.ru/search-works.json?q={q}"),
        (true, Some(work)) => {
            format!("https://api.fantlab.ru/work/{work}/responses?page={page}&sort=rating")
        }
        (false, None) => {
            format!("https://api.litres.ru/foundation/api/search?q={q}&types=text_book&limit=10")
        }
        (false, Some(work)) => format!(
            "https://api.litres.ru/foundation/api/arts/{work}/reviews?limit=15&offset={}&o=popular",
            (page - 1) * 15
        ),
    };
    if let Some((_, _, value)) = CACHE
        .lock()
        .unwrap()
        .iter()
        .find(|(key, time, _)| key == &url && time.elapsed() < Duration::from_secs(900))
    {
        return Ok(value.clone());
    }
    let _slot = SLOTS
        .try_acquire()
        .map_err(|_| "Поиск отзывов занят, попробуйте позже")?;
    let data = tokio::runtime::Handle::current()
        .block_on(fetch(&url))
        .map_err(|_| "Источник отзывов не отвечает или вернул неверные данные")?;
    let result = normalize(&data, fantlab, id.is_some())?;
    if serde_json::to_vec(&result)?.len() < 128 * 1024 {
        let mut cache = CACHE.lock().unwrap();
        if cache.len() >= 24 {
            cache.remove(0);
        }
        cache.push((url, Instant::now(), result.clone()));
    }
    Ok(result)
}

async fn fetch(url: &str) -> Result<Value> {
    let client = reqwest::Client::builder()
        .user_agent("INPX-Web/2")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let mut res = client.get(url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        if bytes.len() + chunk.len() > MAX_RESPONSE {
            return Err("Слишком большой ответ".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn normalize(data: &Value, fantlab: bool, reviews: bool) -> Result<Value> {
    let rows = if fantlab {
        &data[if reviews { "items" } else { "matches" }]
    } else {
        &data["payload"]["data"]
    };
    let rows = rows
        .as_array()
        .ok_or("Неизвестный формат ответа сервиса отзывов")?;
    let mut items = Vec::new();
    for row in rows.iter().take(30) {
        if reviews {
            if row["is_removed_by_moderator"] == true {
                continue;
            }
            let (author, body, score, date) = if fantlab {
                ("user_name", "response_text", "mark", "response_date")
            } else {
                ("user_display_name", "text", "item_rating", "created_at")
            };
            if let Some(text) = row[body].as_str().filter(|s| !s.trim().is_empty()) {
                items.push(
                    json!({"author":row[author],"text":text.chars().take(8000).collect::<String>(),
                    "score":row[score],"date":row[date]}),
                );
            }
        } else if fantlab {
            if row["work_id"].is_u64() {
                let score = row["rating"].get(0).unwrap_or(&row["rating"]);
                items.push(json!({"id":row["work_id"],"title":row["rusname"],"original":row["name"],
                    "author":row["all_autor_rusname"],"score":score,"votes":row["markcount"],"year":row["year"]}));
            }
        } else {
            let item = row.get("instance").unwrap_or(row);
            if !item["id"].is_u64() {
                continue;
            }
            let authors = item["persons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|person| person["role"] == "author")
                .filter_map(|p| p["full_name"].as_str())
                .collect::<Vec<_>>();
            items.push(
                json!({"id":item["id"],"title":item["title"],"author":authors.join(", "),
                "score":item["rating"]["rated_avg"],"votes":item["rating"]["rated_total_count"]}),
            );
        }
    }
    Ok(json!({"items":items,"more":reviews && rows.len()>=15}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_formats() -> Result<()> {
        let f = json!({"matches":[{"work_id":42,"rating":[8.5],"rusname":"Дюна"}]});
        assert_eq!(normalize(&f, true, false)?["items"][0]["score"], 8.5);
        let l = json!({"payload":{"data":[{"instance":{"id":1,"title":"Test","persons":[{"role":"author","full_name":"Writer"}]}}]}});
        assert_eq!(normalize(&l, false, false)?["items"][0]["author"], "Writer");
        let reviews = json!({"payload":{"data":[{"text":"removed","is_removed_by_moderator":true},{"text":"ok"}]}});
        assert_eq!(
            normalize(&reviews, false, true)?["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        Ok(())
    }
}
