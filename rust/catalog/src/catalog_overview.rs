use std::borrow::Cow;
use std::cmp::Reverse;
use std::fmt::Write;

use indexmap::IndexSet;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use icu_collator::Collator;
use serde::Deserialize;
use serde_json::{Value, json};
use time::{Date, OffsetDateTime, format_description::well_known::Iso8601};

use crate::Result;
use crate::facets::{Facet, Label};
use crate::genre_filter::GenreFilter;
use crate::reader_state::number;
use crate::standalone_catalogue::Catalogue;

const WINDOWS: [i64; 5] = [7, 30, 90, 180, 365];
const TTL: Duration = Duration::from_secs(15 * 60);
const MAX_VARIANTS: usize = 16;
const MAX_VARIANT_BYTES: usize = 2 * 1024 * 1024;
type ShelfKey = (usize, usize, Date, String);

struct Variant {
    key: ShelfKey,
    created: Instant,
    json: Arc<[u8]>,
}

#[derive(Default)]
pub(crate) struct ShelfCache {
    // Serialize cold builds, but let warm requests use a different lock.
    pool: Mutex<Option<Pool>>,
    variants: Mutex<VecDeque<Variant>>,
}

impl ShelfCache {
    fn get(&self, key: &ShelfKey) -> Result<Option<Arc<[u8]>>> {
        let mut variants = self.variants.lock().map_err(|_| "Кэш Обзора недоступен")?;
        let Some(index) = variants.iter().position(|v| &v.key == key) else {
            return Ok(None);
        };
        let variant = variants.remove(index).unwrap();
        if variant.created.elapsed() >= TTL {
            return Ok(None);
        }
        let json = Arc::clone(&variant.json);
        variants.push_front(variant);
        Ok(Some(json))
    }

    fn insert(&self, key: ShelfKey, result: &Value) -> Result<()> {
        // Store compact bytes so that large cards cannot multiply the memory budget.
        let json = serde_json::to_vec(result)?;
        if json.len() > MAX_VARIANT_BYTES {
            return Ok(());
        }
        let mut variants = self.variants.lock().map_err(|_| "Кэш Обзора недоступен")?;
        variants.retain(|v| v.key.2 == key.2 && v.key != key && v.created.elapsed() < TTL);
        let mut bytes = variants.iter().map(|v| v.json.len()).sum::<usize>() + json.len();
        while variants.len() >= MAX_VARIANTS || bytes > MAX_VARIANT_BYTES {
            bytes -= variants.pop_back().unwrap().json.len();
        }
        variants.push_front(Variant {
            key,
            created: Instant::now(),
            json: json.into(),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(limit: usize) -> ShelfKey {
        (limit, limit, Date::MIN, "allowed".into())
    }

    #[test]
    fn retains_recent_widths_and_separates_profiles_and_dates() -> Result<()> {
        let cache = ShelfCache::default();
        for limit in 1..=MAX_VARIANTS {
            cache.insert(key(limit), &json!({"width":limit}))?;
        }
        let first = cache.get(&key(1))?.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&first)?["width"], 1);
        cache.insert(key(17), &json!(17))?;
        assert!(cache.get(&key(2))?.is_none());
        assert!(cache.get(&key(1))?.is_some());
        for limit in 8..=16 {
            assert!(cache.get(&key(limit))?.is_some());
        }
        assert!(
            cache
                .get(&(1, 1, Date::MIN, "restricted".into()))?
                .is_none()
        );
        assert!(cache.get(&(1, 1, Date::MAX, "allowed".into()))?.is_none());
        cache.variants.lock().unwrap()[0].created -= TTL;
        assert!(cache.get(&key(16))?.is_none());
        Ok(())
    }

    #[test]
    fn payload_budget_evicts_only_as_much_as_needed() -> Result<()> {
        let cache = ShelfCache::default();
        let half = Value::String("x".repeat(MAX_VARIANT_BYTES / 2));
        cache.insert(key(1), &half)?;
        cache.insert(key(2), &json!("small"))?;
        cache.insert(key(3), &half)?;
        cache.insert(key(4), &Value::String("x".repeat(MAX_VARIANT_BYTES)))?;
        assert!(cache.get(&key(1))?.is_none());
        assert!(cache.get(&key(2))?.is_some());
        assert!(cache.get(&key(3))?.is_some());
        assert!(cache.get(&key(4))?.is_none());
        Ok(())
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Candidate<'a> {
    #[serde(borrow, rename = "_uid")]
    uid: Cow<'a, str>,
    #[serde(borrow)]
    date: Cow<'a, str>,
    #[serde(borrow)]
    title: Cow<'a, str>,
    librate: i64,
    #[serde(borrow)]
    source_id: Cow<'a, str>,
    #[serde(borrow)]
    libid: Cow<'a, str>,
    #[serde(borrow)]
    folder: Cow<'a, str>,
    #[serde(borrow)]
    file: Cow<'a, str>,
    #[serde(borrow)]
    ext: Cow<'a, str>,
    insno: i64,
    size: i64,
}

struct Rank {
    id: u32,
    group: u32,
    date: u32,
    rating: i64,
    quality: i64,
}

struct Pool {
    day: Date,
    restriction: String,
    activity: HashMap<u32, u64>,
    dates: IndexSet<Box<str>>,
    groups: usize,
    rows: Vec<Rank>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Card {
    id: u32,
    title: String,
    author: String,
    series: String,
    date: String,
}

impl Pool {
    fn build(
        catalogue: &Catalogue,
        today: Date,
        scores: &HashMap<String, u64>,
        restriction: &GenreFilter,
    ) -> Result<Self> {
        let last = (today - time::Duration::days(WINDOWS[WINDOWS.len() - 1])).to_string();
        let latest = today.to_string();
        let active = catalogue
            .store
            .apply_genre_restriction(catalogue.store.opds_books(&[])?, restriction)?;
        let mut ids = Vec::new();
        catalogue
            .store
            .select_facet(
                Facet::Date,
                Some(&active),
                |label| matches!(label, Label::Text(date) if date >= &last && date <= &latest),
            )?
            .extend_ids(&mut ids);
        catalogue
            .store
            .select_facet(
                Facet::Librate,
                Some(&active),
                |label| matches!(label, Label::Number(rating) if *rating > 0),
            )?
            .extend_ids(&mut ids);
        let scored: Vec<_> = scores.keys().map(String::as_str).collect();
        for batch in scored.chunks(1000) {
            ids.extend(
                catalogue
                    .browser_books_by_uid(batch.iter().copied())?
                    .into_iter()
                    .filter_map(|book| book["id"].as_u64().and_then(|id| u32::try_from(id).ok()))
                    .filter(|id| active.contains(*id)),
            );
        }
        ids.sort_unstable();
        ids.dedup();

        let mut rows = Vec::with_capacity(ids.len());
        let mut groups = HashMap::<Box<str>, u32>::new();
        let mut dates = IndexSet::<Box<str>>::new();
        let mut activity = HashMap::new();
        let mut key = String::new();
        catalogue
            .store
            .visit_search_rows(&catalogue.generation, Some(&ids), |id, bytes| {
                let book: Candidate = serde_json::from_slice(bytes)?;
                if book.uid.is_empty() || book.title.is_empty() {
                    return Ok(());
                }
                if let Some(&score) = scores.get(book.uid.as_ref()) {
                    activity.insert(id, score);
                }
                key.clear();
                if book.libid.is_empty() {
                    write!(
                        key,
                        "file:{}|{}|{}|{}|{}",
                        book.source_id, book.folder, book.file, book.ext, book.insno
                    )?;
                } else {
                    write!(key, "libid:{}:{}", book.source_id, book.libid)?;
                }
                let group = match groups.get(key.as_str()) {
                    Some(&group) => group,
                    None => {
                        let group = u32::try_from(groups.len())?;
                        groups.insert(key.as_str().into(), group);
                        group
                    }
                };
                let date = dates
                    .get_index_of(book.date.as_ref())
                    .unwrap_or_else(|| dates.insert_full(book.date.as_ref().into()).0);
                let format = match book.ext.as_ref() {
                    "fb2" => 120,
                    "epub" => 90,
                    "mobi" => 70,
                    "pdf" => 50,
                    _ => 0,
                };
                rows.push(Rank {
                    id,
                    group,
                    date: date.try_into()?,
                    rating: book.librate,
                    quality: (format + book.librate * 10) * 1_000_000 + book.size.min(50_000_000),
                });
                Ok(())
            })?;
        Ok(Self {
            day: today,
            restriction: restriction.cache_key(),
            groups: groups.len(),
            dates,
            activity,
            rows,
        })
    }

    fn score(&self, id: u32) -> u64 {
        self.activity.get(&id).copied().unwrap_or_default()
    }

    fn date(&self, row: &Rank) -> &str {
        &self.dates[row.date as usize]
    }

    // Filter before choosing a copy. A previous shelf can exclude the best
    // edition without excluding other editions with the same library ID.
    fn winners(&self, include: impl Fn(&Rank) -> bool) -> Vec<&Rank> {
        let mut groups: Vec<Option<&Rank>> = vec![None; self.groups];
        for row in self.rows.iter().filter(|row| include(row)) {
            let current = &mut groups[row.group as usize];
            if current
                .is_none_or(|old| (row.quality, Reverse(row.id)) > (old.quality, Reverse(old.id)))
            {
                *current = Some(row);
            }
        }
        groups.into_iter().flatten().collect()
    }
}

impl Catalogue {
    pub fn local_overview(
        &self,
        newest_limit: usize,
        popular_limit: usize,
        scores: &HashMap<String, u64>,
    ) -> Result<Value> {
        self.local_overview_restricted(newest_limit, popular_limit, scores, &GenreFilter::none())
    }

    pub fn local_overview_restricted(
        &self,
        newest_limit: usize,
        popular_limit: usize,
        scores: &HashMap<String, u64>,
        restriction: &GenreFilter,
    ) -> Result<Value> {
        self.check_lease()?;
        let updated = crate::access_runtime::now_ms();
        let today = OffsetDateTime::from_unix_timestamp(updated / 1000)?.date();
        let key = (newest_limit, popular_limit, today, restriction.cache_key());
        let cache = &self.overview_cache;
        if let Some(json) = cache.get(&key)? {
            return Ok(serde_json::from_slice(&json)?);
        }
        let mut saved_pool = cache.pool.lock().map_err(|_| "Кэш Обзора недоступен")?;
        // A concurrent request may have finished the same variant while we waited.
        if let Some(json) = cache.get(&key)? {
            drop(saved_pool);
            return Ok(serde_json::from_slice(&json)?);
        }
        let limits: Vec<_> = WINDOWS
            .iter()
            .map(|days| (today - time::Duration::days(*days)).to_string())
            .collect();

        let latest = today.to_string();
        // Keep at most one compact set for resizing the shelves. Rebuild when
        // access changes and never cache a pool calculated with activity scores.
        let fresh;
        let pool = if scores.is_empty()
            && saved_pool
                .as_ref()
                .is_some_and(|pool| pool.day == today && pool.restriction == key.3)
        {
            saved_pool.as_ref().unwrap()
        } else {
            *saved_pool = None;
            fresh = Pool::build(self, today, scores, restriction)?;
            if scores.is_empty()
                && fresh.rows.capacity() * size_of::<Rank>() <= 16 * 1024 * 1024
                && fresh.dates.len() <= 65536
                && fresh.dates.iter().map(|d| d.len()).sum::<usize>() <= 1024 * 1024
            {
                saved_pool.insert(fresh)
            } else {
                &fresh
            }
        };
        let russian = Collator::try_new(icu_locale_core::locale!("ru").into(), Default::default())?;
        let mut seen = HashSet::new();
        let mut shelves = Vec::new();
        for (days, limit) in WINDOWS.into_iter().zip(limits) {
            let window = pool.winners(|row| {
                let date = pool.date(row);
                date >= limit.as_str() && date <= latest.as_str() && !seen.contains(&row.id)
            });
            let selected = self.select_overview(window, newest_limit, &russian, |a, b| {
                (pool.date(b), b.rating).cmp(&(pool.date(a), a.rating))
            })?;
            if selected.is_empty() {
                continue;
            }
            seen.extend(selected.iter().map(|row| row.id));
            let items = self.overview_books(&selected, |book, _, row| {
                let age = Date::parse(&row.date, &Iso8601::PARSING)
                    .map_or(0, |date| (today - date).whole_days());
                book["discoveryReason"] = match age {
                    0 => "Добавлена сегодня".into(),
                    1 => "Добавлена вчера".into(),
                    days => format!("Добавлена {days} дн. назад").into(),
                };
            })?;
            shelves.push(json!({
                "id":format!("newest-{days}d"),"title":format!("Новинки за {days} дней"),
                "subtitle":format!("Книги, добавленные за последние {days} дней"),"mode":"newest",
                "source":"local","sourceName":"Локальная библиотека","updatedAt":updated,"items":items,
            }));
        }
        if shelves.is_empty() {
            shelves.push(json!({
                "id":"newest-0d","title":"Новинки не найдены","mode":"newest","source":"local",
                "subtitle":"В индексе нет книг с датой поступления за последний год",
                "sourceName":"Локальная библиотека","updatedAt":updated,"items":[],
                "emptyMessage":"Нет книг с датой поступления за последний год. Обновите индекс или используйте раздел «Книги».",
            }));
        }

        let ranked = pool.winners(|row| row.rating > 0 || pool.score(row.id) > 0);
        let selected = self.select_overview(ranked, popular_limit, &russian, |a, b| {
            (pool.score(b.id), b.rating, pool.date(b)).cmp(&(
                pool.score(a.id),
                a.rating,
                pool.date(a),
            ))
        })?;
        if !selected.is_empty() {
            let items = self.overview_books(&selected, |book, rating, row| {
                let mut reasons = Vec::new();
                if pool.score(row.id) > 0 {
                    reasons.push("Популярно у читателей".into());
                }
                if rating > 0.0 {
                    reasons.push(format!("Оценка библиотеки {rating}/5"));
                }
                book["discoveryReason"] = reasons.join(" · ").into();
            })?;
            shelves.push(json!({
                "id":"popular","title":"Популярное в библиотеке","mode":"popular","source":"local",
                "subtitle":"Локальный рейтинг по чтению, спискам и оценкам","sourceName":"Локальная библиотека",
                "updatedAt":updated,"items":items,
            }));
        }
        let result = json!({"shelves":shelves});
        cache.insert(key, &result)?;
        Ok(result)
    }

    fn overview_books(
        &self,
        selected: &[Card],
        decorate: impl Fn(&mut Value, f64, &Card),
    ) -> Result<Vec<Value>> {
        let ids = selected.iter().map(|row| row.id).collect();
        let mut books: HashMap<_, _> = self
            .store
            .catalogue_rows(&self.generation, ids)?
            .into_iter()
            .filter_map(|book| book.get("id")?.as_u64().map(|id| (id as u32, book)))
            .collect();
        Ok(selected
            .iter()
            .filter_map(|row| {
                let mut book = serde_json::to_value(books.remove(&row.id)?).expect("catalogue row");
                let rating = number(&book["librate"]);
                decorate(&mut book, rating, row);
                Some(book)
            })
            .collect())
    }

    fn select_overview(
        &self,
        mut rows: Vec<&Rank>,
        limit: usize,
        russian: &icu_collator::CollatorBorrowed<'_>,
        compare: impl Fn(&Rank, &Rank) -> Ordering,
    ) -> Result<Vec<Card>> {
        // Load strings only for the leading ranks, including the entire tie
        // at the boundary. Keep a bounded top set even for identical dates.
        let batch = 64.max(limit.saturating_mul(8));
        let mut selected = Vec::new();
        let mut authors = HashMap::<String, usize>::new();
        let mut series = HashMap::<String, usize>::new();
        let mut start = 0usize;
        let mut span = batch;
        while start < rows.len() {
            let mut end = rows.len().min(start.saturating_add(span));
            if end < rows.len() {
                rows[start..].select_nth_unstable_by(span - 1, |a, b| compare(a, b));
                let boundary = rows[end - 1];
                let tail = end..rows.len();
                for i in tail {
                    if compare(rows[i], boundary).is_eq() {
                        rows.swap(end, i);
                        end += 1;
                    }
                }
            }
            let mut leaders = Vec::<(&Rank, Card)>::new();
            let order = |(a, x): &(&Rank, Card), (b, y): &(&Rank, Card)| {
                compare(a, b)
                    .then_with(|| russian.compare(&x.author, &y.author))
                    .then_with(|| russian.compare(&x.title, &y.title))
                    .then_with(|| a.id.cmp(&b.id))
            };
            rows[start..end].sort_unstable_by_key(|row| row.id);
            let ids: Vec<_> = rows[start..end].iter().map(|row| row.id).collect();
            let mut candidates = rows[start..end].iter();
            let mut eligible = 0;
            self.store
                .visit_search_rows(&self.generation, Some(&ids), |id, bytes| {
                    let row = *candidates
                        .next()
                        .filter(|row| row.id == id)
                        .ok_or("missing overview candidate")?;
                    if selected.iter().any(|card: &Card| card.id == id) {
                        return Ok(());
                    }
                    let mut card: Card = serde_json::from_slice(bytes)?;
                    if !authors.is_empty()
                        && authors.get(&card.author.trim().to_lowercase()) == Some(&2)
                        || !series.is_empty()
                            && series.get(&card.series.trim().to_lowercase()) == Some(&2)
                    {
                        return Ok(());
                    }
                    card.id = id;
                    eligible += 1;
                    leaders.push((row, card));
                    if leaders.len() >= batch.saturating_mul(2) {
                        leaders.select_nth_unstable_by(batch, order);
                        leaders.truncate(batch);
                    }
                    Ok(())
                })?;
            leaders.sort_unstable_by(order);
            for (_, row) in leaders.into_iter().take(batch) {
                let author = row.author.trim().to_lowercase();
                let collection = row.series.trim().to_lowercase();
                if authors.get(&author) == Some(&2) || series.get(&collection) == Some(&2) {
                    continue;
                }
                if !author.is_empty() {
                    *authors.entry(author).or_default() += 1;
                }
                if !collection.is_empty() {
                    *series.entry(collection).or_default() += 1;
                }
                selected.push(row);
                if selected.len() == limit {
                    return Ok(selected);
                }
            }
            if eligible <= batch {
                start = end;
                span = span.saturating_mul(2);
            }
        }
        Ok(selected)
    }
}
