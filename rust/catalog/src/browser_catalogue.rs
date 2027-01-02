use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use inpx_reader::{Record, js_whitespace};
use once_cell::sync::OnceCell;
use serde_json::{Map, Value, json};

use crate::catalog_entity::{
    EntityBook, EntitySelection, SeriesVolume, SeriesVolumes, normalize_entity_text, order_entity,
    series_through,
};
use crate::catalog_query::Filter;
use crate::catalog_text::{field, lower, number, shorter_search_roots, words};
use crate::catalogue_browse_cache::{ActiveOrders, FacetOrder};
use crate::facets::{Facet, Label};
use crate::genre_filter::{GenreFilter, GenreFilterMode};
use crate::lookup::Table;
use crate::lookup_discovery::{BrowseResults, SelectedBooks};
use crate::opds_catalogue::NameQuery;
use crate::reader_state::{CatalogueReading, number as query_number};
use crate::standalone_catalogue::Catalogue;
use crate::{Result, StoreResponse};

#[path = "catalog_suggest.rs"]
mod suggestions;

struct Search {
    filters: Vec<Filter>,
    comparisons: Vec<(String, NameQuery)>,
    source: String,
    start: usize,
    limit: usize,
    hide_copies: bool,
    ratings: Option<(u64, u64)>,
    isbn: Option<String>,
    restriction_key: String,
}

struct FacetSearch<'a> {
    selected: Option<SelectedBooks>,
    filters: Vec<&'a Filter>,
    comparisons: Vec<&'a (String, NameQuery)>,
    active_only: bool,
    source_exact: bool,
}

impl FacetSearch<'_> {
    // Above SHORT_LIST all terms have been intersected. Matches from shorter
    // roots still need to be verified against the original text.
    fn can_use_postings(&self) -> bool {
        self.source_exact
            && self.comparisons.iter().all(|(field, name)| {
                // Author labels also include individual co-authors.
                matches!(field.as_str(), "title" | "series")
                    && !name.matches("")
                    && !name.matches("?")
            })
            && self.filters.iter().all(|filter| {
                matches!(filter, Filter::Terms { field, .. }
                    if matches!(field.as_str(), "author" | "title" | "series"))
            })
    }
}

enum NameScope<'a> {
    All,
    Active(Cow<'a, SelectedBooks>),
    Filtered(SelectedBooks),
    Checked(HashMap<u32, bool>),
}

impl NameScope<'_> {
    fn contains(&self, id: u32) -> bool {
        match self {
            Self::All => true,
            Self::Active(active) => active.contains(id),
            Self::Filtered(selected) => selected.contains(id),
            Self::Checked(matches) => matches.contains_key(&id),
        }
    }

    fn counts(&self, ids: &[[u8; 4]], active: usize) -> (usize, usize) {
        match self {
            Self::All => (active, ids.len().saturating_sub(active)),
            Self::Active(_) => (active, 0),
            Self::Filtered(selected) => (
                ids.iter()
                    .filter(|id| selected.contains(u32::from_le_bytes(**id)))
                    .count(),
                0,
            ),
            Self::Checked(matching) => count_matching(ids, matching),
        }
    }
}

// Order belongs to one published catalogue. A cell shares an in-flight search
// across pages without holding the cache mutex while reading the store.
pub(crate) struct SearchOrder {
    ids: Vec<u32>,
    by_source: Option<HashMap<String, usize>>,
}

impl SearchOrder {
    fn bytes(&self) -> usize {
        self.ids.capacity() * size_of::<u32>()
            + self.by_source.as_ref().map_or(0, |counts| {
                counts.capacity() * size_of::<(String, usize)>()
                    + counts.keys().map(String::capacity).sum::<usize>()
            })
    }
}

enum BookOrder<'a> {
    Prepared(&'a ActiveOrders),
    Search(Arc<SearchOrder>),
}

impl BookOrder<'_> {
    fn ids(&self, source: &str) -> &[u32] {
        match self {
            Self::Prepared(order) => order.ids(source),
            Self::Search(order) => &order.ids,
        }
    }

    fn source_counts(&self) -> Value {
        let by_source = match self {
            Self::Prepared(order) => Value::Object(
                order
                    .by_source
                    .iter()
                    .map(|(name, ids)| (name.clone(), ids.len().into()))
                    .collect(),
            ),
            Self::Search(order) => json!(order.by_source),
        };
        json!({"total":self.ids("").len(), "bySource":by_source})
    }
}

pub(crate) type SearchOrders = VecDeque<(String, Arc<OnceCell<Arc<SearchOrder>>>)>;
const DIRECT_ROW_LIMIT: usize = 65_536;
const PREPARED_ORDER_MIN: usize = 4_096;
const SHORT_LIST: usize = 1_024;

impl Search {
    fn with_restriction(
        query: &Map<String, Value>,
        except: &str,
        restriction: &GenreFilter,
    ) -> Result<Self> {
        let mut filters = Vec::new();
        let mut comparisons = Vec::new();
        let ratings = query
            .get("ratingCount")
            .filter(|value| !value.is_null())
            .map(|value| {
                crate::library_media::rating_range(&crate::library_sources::js_string(value))
            })
            .transpose()?
            .flatten();
        let isbn = query
            .get("isbn")
            .filter(|value| !value.is_null() && *value != "")
            .map(|value| {
                value
                    .as_str()
                    .and_then(crate::isbn::normalize)
                    .ok_or("Укажите корректный ISBN-10 или ISBN-13")
            })
            .transpose()?;
        for (key, value) in query {
            if key == except {
                continue;
            }
            let value = match value {
                Value::String(value) => value.trim().to_owned(),
                Value::Number(number) => number.to_string(),
                _ => continue,
            };
            if value.is_empty() {
                continue;
            }
            let text = value.as_str();
            let expression = text.starts_with(['=', '*', '#', '~']);
            match key.as_str() {
                "sz" | "size" | "serno" | "del" | "insno" | "librate" => {
                    let field = if key == "sz" {
                        "size".to_owned()
                    } else {
                        key.clone()
                    };
                    if let Some((from, to)) = text.split_once("..") {
                        let parse_bound = |part: &str, open: f64| -> Result<f64> {
                            let part = part.trim();
                            if part.is_empty() {
                                Ok(open)
                            } else {
                                let parsed = part.parse::<f64>()?;
                                if !parsed.is_finite() {
                                    return Err("Некорректный числовой фильтр".into());
                                }
                                Ok(parsed)
                            }
                        };
                        filters.push(Filter::NumberRange {
                            field,
                            from: parse_bound(from, f64::NEG_INFINITY)?,
                            to: parse_bound(to, f64::INFINITY)?,
                        });
                    } else {
                        let values: Vec<f64> = text
                            .split(',')
                            .map(|value| value.trim().parse())
                            .collect::<std::result::Result<_, _>>()?;
                        if values.iter().any(|value| !value.is_finite()) {
                            return Err("Некорректный числовой фильтр".into());
                        }
                        filters.push(Filter::NumberValues { field, values });
                    }
                }
                "genre" if !expression => filters.push(Filter::Genre {
                    values: split_values(text, &[',']),
                }),
                "date" if !expression => {
                    let (from, to) = text.split_once(',').unwrap_or((text, ""));
                    filters.push(Filter::Date {
                        from: from.into(),
                        to: to.into(),
                    });
                }
                "lang" | "ext" if !expression && text.contains([',', '|']) => {
                    filters.push(Filter::TextValues {
                        field: key.clone(),
                        values: split_values(text, &[',', '|']),
                        empty_alias: true,
                    })
                }
                "title" | "author" | "series" | "keywords" if !expression && text != "?" => {
                    let mut terms: Vec<[String; 2]> = Vec::new();
                    words(text, |word, root| terms.push([word.into(), root.into()]));
                    // Prefer a selective prefix before reading postings for short words.
                    // Every term is still checked against each remaining record.
                    terms.sort_by_key(|pair| std::cmp::Reverse(pair[1].len()));
                    filters.push(Filter::Terms {
                        field: key.clone(),
                        terms,
                    });
                }
                "author" | "series" | "title" | "keywords" | "genre" | "lang" | "ext" | "date"
                | "file" | "libid" | "folder" => {
                    if text == "?" {
                        filters.push(Filter::Empty { field: key.clone() });
                    } else {
                        comparisons.push((key.clone(), NameQuery::parse(text)?));
                    }
                }
                _ => (),
            }
        }
        let restriction_key = restriction.cache_key();
        if restriction.is_active() {
            filters.push(Filter::ProfileGenre(restriction.clone()));
        }
        Ok(Self {
            filters,
            comparisons,
            ratings,
            isbn,
            source: query
                .get("sourceId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .into(),
            start: limit_number(query.get("offset")).unwrap_or(0),
            limit: limit_number(query.get("limit"))
                .filter(|&limit| limit > 0)
                .unwrap_or(100)
                .min(1000),
            hide_copies: query
                .get("hideCopies")
                .is_some_and(|value| value == true || value == "true" || value == "1"),
            restriction_key,
        })
    }

    fn matches(&self, book: &Record) -> bool {
        (self.source.is_empty() || field(book, "sourceId") == self.source)
            && self.filters.iter().all(|filter| filter.matches(book))
            && self
                .comparisons
                .iter()
                .all(|(key, name)| name.matches(&lower(field(book, key))))
    }

    fn constrained(&self) -> bool {
        !self.source.is_empty()
            || !self.filters.is_empty()
            || !self.comparisons.is_empty()
            || self.ratings.is_some()
            || self.isbn.is_some()
    }

    fn active_rows_only(&self) -> bool {
        matches!(&self.filters[..], [Filter::NumberValues { field, values }] if field == "del" && values == &[0.0])
    }

    fn only_active_filter(&self) -> bool {
        self.comparisons.is_empty() && self.active_rows_only()
    }
}

impl Catalogue {
    pub fn browser_author_name(&self, id: u32) -> Result<Option<String>> {
        self.check_lease()?;
        self.lookup
            .browser_label(&self.lookup_generation, Table::Author, id)
    }

    fn extra_candidates(&self, search: &Search) -> Result<Option<HashSet<u32>>> {
        let ratings = search
            .ratings
            .map(|range| self.rating_candidates(range))
            .transpose()?;
        let isbn = search
            .isbn
            .as_ref()
            .map(|value| self.isbn_candidates(value))
            .transpose()?;
        Ok(match (ratings, isbn) {
            (Some(ratings), Some(mut isbn)) => {
                isbn.retain(|id| ratings.contains(id));
                Some(isbn)
            }
            (ratings, isbn) => ratings.or(isbn),
        })
    }

    fn search_candidates(
        &self,
        search: &Search,
        mut ambiguous: Option<&mut HashSet<u32>>,
    ) -> Result<Option<Vec<u32>>> {
        let mut candidates = self.extra_candidates(search)?;
        if candidates
            .as_ref()
            .is_some_and(|ids| ids.len() <= SHORT_LIST)
        {
            let mut ids: Vec<_> = candidates
                .take()
                .expect("selected candidates")
                .into_iter()
                .collect();
            ids.sort_unstable();
            return Ok(Some(ids));
        }
        let mut narrow = |books: HashSet<u32>| {
            let selected = match &mut candidates {
                Some(selected) => {
                    selected.retain(|id| books.contains(id));
                    selected
                }
                slot @ None => slot.insert(books),
            };
            // Rechecking a short list is cheaper than reading more posting lists.
            selected.len() <= SHORT_LIST
        };
        'indexed: {
            for (field, query) in &search.comparisons {
                let Ok(table) = name_table(field) else {
                    continue;
                };
                if query.matches("") || query.matches("?") {
                    // Empty values share a marker, and the series index omits it.
                    continue;
                }
                let books = self.lookup.browser_candidates(
                    &self.lookup_generation,
                    table,
                    query.prefix().as_slice(),
                    |label| query.matches(label),
                )?;
                if narrow(books) {
                    break 'indexed;
                }
            }
            for filter in &search.filters {
                let Filter::Terms { field, terms } = filter else {
                    continue;
                };
                if terms.is_empty() {
                    return Ok(Some(Vec::new()));
                }
                let keywords = (field == "keywords")
                    .then(|| self.prepared_browse()?.keywords.as_ref())
                    .flatten();
                if keywords.is_none() && name_table(field).is_err() {
                    continue;
                }
                for [word, stem] in terms {
                    if let Some(keywords) = keywords {
                        if narrow(keywords.candidates(word, stem)) {
                            break 'indexed;
                        }
                        continue;
                    }
                    let prefix = format!("{field}:{stem}");
                    let shorter: Vec<_> = shorter_search_roots(word, stem)
                        .map(|root| format!("{field}:{root}"))
                        .collect();
                    let prefixes: Vec<_> = std::iter::once(prefix.as_str())
                        .chain(shorter.iter().map(String::as_str))
                        .collect();
                    let mut books = HashSet::new();
                    self.lookup.visit_name_candidates(
                        &self.lookup_generation,
                        Table::Word,
                        &prefixes,
                        |label| {
                            label.starts_with(&prefix) || shorter.iter().any(|root| root == label)
                        },
                        |_, label, _, _, ids| {
                            let rows = ids.iter().copied().map(u32::from_le_bytes);
                            if !label.starts_with(&prefix)
                                && let Some(check) = ambiguous.as_deref_mut()
                            {
                                // Keep the side list bounded. Overflow falls back to
                                // the ordinary full record checks below.
                                for id in rows.clone() {
                                    if check.len() > SHORT_LIST {
                                        break;
                                    }
                                    check.insert(id);
                                }
                            }
                            books.extend(rows);
                            Ok(())
                        },
                    )?;
                    if narrow(books) {
                        break 'indexed;
                    }
                }
            }
        }
        Ok(candidates.map(|books| {
            // Preserve the order used to break ranking ties across physical copies.
            let mut ids: Vec<_> = books.into_iter().collect();
            ids.sort_unstable();
            ids
        }))
    }

    pub fn browser_book(&self, uid: &str) -> Result<Option<Value>> {
        Ok(self.browser_books_by_uid([uid])?.pop())
    }

    pub fn browser_books_by_uid<'a>(
        &self,
        uids: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<Value>> {
        self.check_lease()?;
        let uids: Vec<_> = uids.into_iter().collect();
        let StoreResponse::Rows(rows) = self.store.query(serde_json::from_value(json!({
            "op":"uids","uids":uids,"generation":self.generation,
        }))?)?
        else {
            unreachable!("book UID query returns rows");
        };
        rows.iter()
            .map(|row| serde_json::from_str(row.get()))
            .collect::<std::result::Result<_, _>>()
            .map_err(Into::into)
    }

    pub(crate) fn browser_shelf_uids_restricted(
        &self,
        query: &Map<String, Value>,
        restriction: &GenreFilter,
    ) -> Result<Vec<String>> {
        let ids = self.filtered_shelf_ids_restricted(query, restriction)?;
        let mut books = Vec::with_capacity(ids.len());
        for batch in ids.chunks(500) {
            books.extend(
                self.store
                    .catalogue_rows(&self.generation, batch.to_vec())?
                    .into_iter()
                    .filter_map(|mut row| {
                        row.remove("_uid")
                            .and_then(|value| value.as_str().map(str::to_owned))
                    }),
            );
        }
        Ok(books)
    }

    pub(crate) fn filtered_shelf_ids_restricted(
        &self,
        query: &Map<String, Value>,
        restriction: &GenreFilter,
    ) -> Result<Vec<u32>> {
        let search = Search::with_restriction(query, "", restriction)?;
        Ok(self
            .book_order(query, &search)?
            .ids(&search.source)
            .to_vec())
    }

    fn book_order(&self, query: &Map<String, Value>, search: &Search) -> Result<BookOrder<'_>> {
        if let Some(order) = self.prepared_order(search) {
            return Ok(BookOrder::Prepared(order));
        }
        Ok(BookOrder::Search(self.ordered_books(query, search)?))
    }

    fn prepared_order(&self, search: &Search) -> Option<&ActiveOrders> {
        if search.hide_copies
            || search.ratings.is_some()
            || search.isbn.is_some()
            || !search.active_rows_only()
        {
            return None;
        }
        let prepared = self.prepared_browse()?;
        let [(field, query)] = search.comparisons.as_slice() else {
            return search.comparisons.is_empty().then_some(&prepared.active);
        };
        if field != "lang" {
            return None;
        }
        let prepared = prepared.languages.as_ref()?;
        let order = match query {
            NameQuery::Exact(lang) => prepared.exact.get(lang),
            NameQuery::Prefix(prefix) => {
                if let Some(order) = prepared.prefixes.get(prefix) {
                    return Some(order);
                }
                let mut matches = prepared
                    .exact
                    .iter()
                    .filter(|(lang, _)| lang.starts_with(prefix));
                let first = matches.next();
                if matches.next().is_some() {
                    // Other overlapping selections must still rank all their rows together.
                    return None;
                }
                first.map(|(_, order)| order)
            }
            _ => return None,
        };
        static EMPTY: std::sync::LazyLock<ActiveOrders> =
            std::sync::LazyLock::new(ActiveOrders::default);
        Some(order.unwrap_or(&EMPTY))
    }

    fn ordered_books(
        &self,
        query: &Map<String, Value>,
        search: &Search,
    ) -> Result<Arc<SearchOrder>> {
        let count_sources =
            search.source.is_empty() && query.get("includeSourceCounts").is_some_and(|v| v == true);
        let compute = || {
            let prepared = || {
                let browse = self.prepared_browse()?;
                Some((&browse.active, browse.facet_order.as_ref()?))
            };
            let indexed_order =
                |active: &ActiveOrders, order: &FacetOrder, selected: Option<SelectedBooks>| {
                    let by_source = count_sources
                        .then(|| {
                            order.source_counts(self, active, selected.as_ref(), search.hide_copies)
                        })
                        .transpose()?;
                    Ok(Arc::new(SearchOrder {
                        ids: order.select(selected, search.hide_copies),
                        by_source,
                    }))
                };
            let mut ambiguous = HashSet::new();
            let mut candidates = self.search_candidates(search, Some(&mut ambiguous))?;
            let mut plan = self.facet_search(
                search,
                candidates.as_ref().is_none_or(|ids| ids.len() > SHORT_LIST),
            )?;
            let check_record = !plan.filters.is_empty() || !plan.comparisons.is_empty();
            let size = plan.selected.as_ref().map_or(0, SelectedBooks::len);
            if (size >= PREPARED_ORDER_MIN || search.hide_copies && plan.selected.is_none())
                && candidates.is_none()
                && plan.active_only
                && !check_record
                && plan.source_exact
                && let Some((active, order)) = prepared()
            {
                return indexed_order(active, order, plan.selected.take());
            }
            if let Some(selection) = &plan.selected {
                if let Some(ids) = &mut candidates {
                    ids.retain(|id| selection.contains(*id));
                } else if size <= DIRECT_ROW_LIMIT {
                    let mut ids = Vec::with_capacity(size);
                    selection.extend_ids(&mut ids);
                    ids.sort_unstable();
                    candidates = Some(ids);
                }
            }
            if let Some(ids) = &mut candidates
                && ids.len() > SHORT_LIST
                && ambiguous.len() <= SHORT_LIST
                && plan.can_use_postings()
                && let Some((active, order)) = prepared()
            {
                if !ambiguous.is_empty() {
                    let check: Vec<_> = ids
                        .iter()
                        .copied()
                        .filter(|id| ambiguous.contains(id))
                        .collect();
                    self.store
                        .visit_search_rows(&self.generation, Some(&check), |id, bytes| {
                            let row = serde_json::from_slice(bytes)?;
                            if plan.filters.iter().all(|filter| filter.matches(&row)) {
                                ambiguous.remove(&id);
                            }
                            Ok(())
                        })?;
                    ids.retain(|id| !ambiguous.contains(id));
                }
                let selected = SelectedBooks::from_postings(vec![ids], None);
                // A query without del=0 may include deleted records. The prepared
                // order covers active rows only, so prove coverage or fall back.
                if plan.active_only
                    || order
                        .rows
                        .iter()
                        .filter(|&&id| selected.contains(id))
                        .count()
                        == ids.len()
                {
                    return indexed_order(active, order, Some(selected));
                }
            }
            let mut by_source = count_sources.then(HashMap::new);
            let ids = self.store.browser_search_order(
                &self.generation,
                candidates.as_deref(),
                plan.selected.as_ref().filter(|_| candidates.is_none()),
                |row, del, source| {
                    if (!search.source.is_empty() && search.source != source)
                        || (plan.active_only && del != Some(0))
                    {
                        return Ok(false);
                    }
                    if !check_record {
                        return Ok(true);
                    }
                    let row = serde_json::from_slice(row)?;
                    Ok(plan.filters.iter().all(|filter| filter.matches(&row))
                        && plan.comparisons.iter().all(|(field_name, comparison)| {
                            comparison.matches(&lower(field(&row, field_name)))
                        }))
                },
                search.hide_copies,
                by_source.as_mut(),
            )?;
            Ok(Arc::new(SearchOrder { ids, by_source }))
        };
        if search.isbn.is_some() || search.ratings.is_some() {
            return compute();
        }
        let mut key = serde_json::to_string(
            &query
                .iter()
                .filter(|(key, _)| match key.as_str() {
                    "offset" | "limit" | "page" => false,
                    "sourceId" => !search.source.is_empty(),
                    "includeSourceCounts" => count_sources,
                    _ => true,
                })
                .collect::<BTreeMap<_, _>>(),
        )?;
        if !search.restriction_key.is_empty() {
            key.push_str("|genre=");
            key.push_str(&search.restriction_key);
        }
        if key.len() > 4096 {
            return compute();
        }
        let cell = {
            let mut orders = self
                .search_orders
                .lock()
                .map_err(|_| "Search cache unavailable")?;
            let entry = orders
                .iter()
                .position(|(saved, _)| saved == &key)
                .and_then(|i| orders.remove(i))
                .unwrap_or_else(|| (key, Arc::default()));
            let cell = entry.1.clone();
            orders.push_front(entry);
            orders.truncate(6);
            cell
        };
        if let Some(order) = cell.get() {
            return Ok(order.clone());
        }
        let order = cell.get_or_try_init(compute)?.clone();
        // Do not hold the LRU lock while computing or waiting for another search.
        let mut orders = self
            .search_orders
            .lock()
            .map_err(|_| "Search cache unavailable")?;
        let mut remaining = self.store.budget.search;
        orders.retain(|(_, slot)| {
            let bytes = slot.get().map_or(0, |order| order.bytes());
            if bytes > remaining {
                return false;
            }
            remaining -= bytes;
            true
        });
        Ok(order)
    }

    fn facet_search<'a>(&self, search: &'a Search, indexed: bool) -> Result<FacetSearch<'a>> {
        let mut plan = FacetSearch {
            selected: None,
            filters: Vec::new(),
            comparisons: Vec::new(),
            active_only: false,
            source_exact: search.source.is_empty(),
        };
        for filter in &search.filters {
            if matches!(filter, Filter::NumberValues { field, values } if field == "del" && values == &[0.0])
            {
                plan.active_only = true;
                continue;
            }
            if let Filter::ProfileGenre(restriction) = filter {
                if indexed {
                    match restriction.mode {
                        GenreFilterMode::Allow => {
                            if let Some(selected) = self.store.try_select_facet(
                                Facet::Genre,
                                plan.selected.as_ref(),
                                |label| {
                                    matches!(
                                        label,
                                        Label::Text(genre) if restriction.contains_genre(genre)
                                    )
                                },
                            )? {
                                plan.selected = Some(selected);
                                continue;
                            }
                        }
                        GenreFilterMode::Exclude => {
                            let base = if let Some(selected) = plan.selected.as_ref() {
                                Some(Cow::Borrowed(selected))
                            } else if plan.active_only {
                                Some(self.store.opds_books(&[])?)
                            } else {
                                None
                            };
                            if let Some(base) = base
                                && let Some(excluded) = self.store.try_select_facet(
                                    Facet::Genre,
                                    Some(base.as_ref()),
                                    |label| {
                                        matches!(
                                            label,
                                            Label::Text(genre) if restriction.contains_genre(genre)
                                        )
                                    },
                                )?
                            {
                                plan.selected = Some(base.without(&excluded));
                                continue;
                            }
                        }
                        GenreFilterMode::None => continue,
                    }
                }
                plan.filters.push(filter);
                continue;
            }
            if indexed
                && let Some((facet, exact)) = filter.browser_facet()
                && let Some(selected) =
                    self.store
                        .try_select_facet(facet, plan.selected.as_ref(), |label| {
                            filter.matches_browser_facet(label)
                        })?
            {
                plan.selected = Some(selected);
                if exact {
                    continue;
                }
            }
            plan.filters.push(filter);
        }
        for comparison @ (field_name, query) in &search.comparisons {
            let facet = match field_name.as_str() {
                "lang" => Some(Facet::Lang),
                "ext" => Some(Facet::Ext),
                _ => None,
            };
            if indexed
                && let Some(facet) = facet
                && matches!(query, NameQuery::Exact(_) | NameQuery::Prefix(_))
                && query.matches("") == query.matches("?")
                && let Some(selected) = self.store.try_select_facet(
                    facet,
                    plan.selected.as_ref(),
                    |label| matches!(label, Label::Text(text) if query.matches(&lower(text))),
                )?
            {
                plan.selected = Some(selected);
                continue;
            }
            plan.comparisons.push(comparison);
        }
        if indexed && !search.source.is_empty() {
            let source = lower(&search.source);
            if let Some(selected) = self.store.try_select_facet(
                Facet::Source,
                plan.selected.as_ref(),
                |label| matches!(label, Label::Text(value) if lower(value) == source),
            )? {
                plan.selected = Some(selected);
                // Source IDs are case-sensitive. Older catalogues can share a
                // lowercased facet label or the empty label across sources.
                plan.source_exact = source != "?"
                    && self.prepared_browse().is_some_and(|browse| {
                        browse
                            .active
                            .by_source
                            .keys()
                            .all(|id| id == &search.source || lower(id) != source)
                    });
            }
        }
        Ok(plan)
    }

    pub fn editions(&self, uid: &str, restriction: &GenreFilter) -> Result<Value> {
        let current = self
            .browser_book(uid)?
            .filter(|b| restriction.allows_book_value(b))
            .ok_or("Книга недоступна")?;
        let title = current["title"].as_str().unwrap_or_default().trim();
        let author = current["author"].as_str().unwrap_or_default().trim();
        if title.is_empty() || author.is_empty() {
            return Ok(json!({"items":[]}));
        }
        let query = json!({"title":format!("={title}"), "del":0, "limit":1000});
        let (rows, total) = self.browser_book_page(query.as_object().unwrap(), restriction)?;
        let key = crate::catalog_query::merged_key(
            current.as_object().ok_or("Некорректная запись книги")?,
        );
        let items: Vec<_> = rows
            .into_iter()
            .filter(|row| crate::catalog_query::merged_key(row) == key)
            .map(|row| {
                json!({
                    "uid":row["_uid"], "ext":row["ext"], "lang":row["lang"], "size":row["size"],
                    "source":row.get("sourceName").or_else(||row.get("sourceId")),
                    "date":row["date"], "series":row["series"], "libid":row["libid"]
                })
            })
            .collect();
        Ok(json!({"items":items, "limited":total>1000}))
    }

    pub fn browser_books(&self, query: &Map<String, Value>) -> Result<Value> {
        self.browser_books_restricted(query, &GenreFilter::none())
    }

    pub fn browser_books_restricted(
        &self,
        query: &Map<String, Value>,
        restriction: &GenreFilter,
    ) -> Result<Value> {
        self.check_lease()?;
        let search = Search::with_restriction(query, "", restriction)?;
        let order = self.book_order(query, &search)?;
        let (found, total) = self.book_page(&search, &order)?;
        let mut response = json!({"found":found,"totalFound":total});
        if query.get("includeSourceCounts").is_some_and(|v| v == true) {
            // A source can have a different winning copy from the combined
            // result. Keep its page intact and reuse one unscoped count for
            // all source switches, with the same profile and other filters.
            response["sourceCounts"] =
                if !search.source.is_empty() && matches!(order, BookOrder::Search(_)) {
                    let mut all = query.clone();
                    all.remove("sourceId");
                    let search = Search::with_restriction(&all, "", restriction)?;
                    self.book_order(&all, &search)?.source_counts()
                } else {
                    order.source_counts()
                };
        }
        Ok(response)
    }

    pub(crate) fn browser_book_page(
        &self,
        query: &Map<String, Value>,
        restriction: &GenreFilter,
    ) -> Result<(Vec<Record>, usize)> {
        self.check_lease()?;
        let search = Search::with_restriction(query, "", restriction)?;
        self.book_page(&search, &self.book_order(query, &search)?)
    }

    fn book_page(&self, search: &Search, order: &BookOrder<'_>) -> Result<(Vec<Record>, usize)> {
        let ids = order.ids(&search.source);
        let total = ids.len();
        let page = ids
            .iter()
            .skip(search.start)
            .take(search.limit)
            .copied()
            .collect();
        let found = self.store.catalogue_rows(&self.generation, page)?;
        Ok((found, total))
    }

    pub fn browser_browse(&self, options: &Value) -> Result<Value> {
        self.browser_browse_restricted(options, &GenreFilter::none())
    }

    pub fn browser_browse_restricted(
        &self,
        options: &Value,
        restriction: &GenreFilter,
    ) -> Result<Value> {
        self.check_lease()?;
        let kind = options["kind"].as_str().unwrap_or_default();
        let table = match kind {
            "author" => Table::Author,
            "series" => Table::Series,
            _ => return Err("Укажите авторов или серии".into()),
        };
        let prefix = options
            .get("prefix")
            .map_or(Some(""), Value::as_str)
            .filter(|value| {
                value.chars().count() <= 500 && !value.chars().any(|ch| ch.is_ascii_control())
            })
            .ok_or("Некорректный префикс каталога")?;
        let prefix = lower(prefix);
        let selected = self.browse_selection(&options["filters"], restriction)?;
        if prefix.is_empty()
            && selected.is_none()
            && let Some(prepared) = self.prepared_browse()
        {
            return Ok(if table == Table::Author {
                &prepared.authors
            } else {
                &prepared.series
            }
            .clone());
        }
        let mut results = BrowseResults::default();
        if !selected.as_ref().is_some_and(SelectedBooks::is_empty) {
            self.lookup.visit_name_candidates(
                &self.lookup_generation,
                table,
                &[&prefix],
                |label| label != "?",
                |_, key, name, active, books| {
                    let count = selected.as_ref().map_or(u64::from(active), |selected| {
                        books
                            .iter()
                            .filter(|id| selected.contains(u32::from_le_bytes(**id)))
                            .count() as u64
                    });
                    results.add(&key[prefix.len()..], name, count);
                    Ok(())
                },
            )?;
        }
        let mut result = serde_json::to_value(results.finish(&prefix))?;
        result["kind"] = kind.into();
        result["prefix"] = prefix.into_owned().into();
        Ok(result)
    }

    fn entity_books(
        &self,
        table: Table,
        original: &str,
        scoped: Option<&SelectedBooks>,
    ) -> Result<(String, Vec<EntityBook>)> {
        let name = normalize_entity_text(original);
        if name.is_empty() || original.chars().count() > 500 {
            return Err("Укажите автора или серию".into());
        }
        let mut ids: Vec<_> = self
            .entity_candidates(table, original, &name)?
            .into_iter()
            .filter(|&id| scoped.is_none_or(|scope| scope.contains(id)))
            .collect();
        ids.sort_unstable();
        let mut rows = Vec::with_capacity(ids.len());
        self.store
            .visit_search_rows(&self.generation, Some(&ids), |_, bytes| {
                let row: EntityBook = serde_json::from_slice(bytes)?;
                if row.del.unwrap_or_default() == 0 {
                    rows.push(row);
                }
                Ok(())
            })?;
        Ok((name, rows))
    }

    pub fn batch_series_restricted(
        &self,
        name: &str,
        restriction: &GenreFilter,
    ) -> Result<Vec<String>> {
        self.check_lease()?;
        let scoped = restriction
            .is_active()
            .then(|| {
                let active = self.store.opds_books(&[])?;
                self.store
                    .apply_genre_restriction(active, restriction)
                    .map(Cow::into_owned)
            })
            .transpose()?;
        let (_, mut rows) = self.entity_books(Table::Series, name, scoped.as_ref())?;
        order_entity(&mut rows, false)?;
        Ok(rows.into_iter().map(|row| row.uid).collect())
    }

    pub fn browser_entity_restricted(
        &self,
        options: &Value,
        reading: &CatalogueReading,
        restriction: &GenreFilter,
    ) -> Result<Value> {
        self.check_lease()?;
        let kind = options["kind"].as_str().unwrap_or_default();
        let table = match kind {
            "author" => Table::Author,
            "series" => Table::Series,
            _ => return Err("Укажите автора или серию".into()),
        };
        let original = options["name"].as_str().ok_or("Укажите автора или серию")?;
        let page = query_number(&options["page"]).max(1.0) as u64;
        let limit = match query_number(&options["limit"]) {
            0.0 => 40,
            value => value.clamp(1.0, 100.0) as usize,
        };
        // Marking through a volume spans pages and catalogue filters, but respects profile access.
        let personal_series = table == Table::Series
            && reading.progress.is_some()
            && options["includeFirstUnreadVolume"] == true;
        let filters = &options["filters"];
        let scope = if personal_series {
            &Value::Null
        } else {
            filters
        };
        let scoped = self.browse_selection(scope, restriction)?;
        let (name, mut rows) = self.entity_books(table, original, scoped.as_ref())?;
        let progress = |uid: &str| {
            reading
                .progress
                .as_ref()
                .and_then(|entries| entries.get(uid))
        };
        let fraction = |row: &EntityBook| {
            progress(&row.uid).map_or(0.0, crate::reader_state::visible_progress)
        };
        let volume = |row: &EntityBook| {
            reading.overrides[row.uid.trim()]
                .get("serno")
                .map(query_number)
                .or(row.number)
                .filter(|n| n.is_finite() && *n > 0.0)
        };
        let mut first_unread = None;
        let mut has_unread = false;
        if personal_series {
            first_unread = rows
                .iter()
                .filter(|row| fraction(row) < 0.999)
                .inspect(|_| has_unread = true)
                .filter_map(volume)
                .reduce(f64::min);
            if let Some(selected) = self.browse_selection(filters, &GenreFilter::none())? {
                rows.retain(|row| selected.contains(row.id));
            }
        }
        let series = order_entity(&mut rows, table == Table::Author)?;
        let ordered: Vec<_> = rows.iter().map(|row| row.id).collect();
        let mut started = false;
        let mut page = EntitySelection::new(&ordered, page, limit, |index| {
            let percent = fraction(&rows[index]);
            started |= percent > 0.0;
            percent >= 0.999
        })?;
        let after = options["afterBookUid"]
            .as_str()
            .filter(|_| table == Table::Series);
        if started || after.is_some() {
            page.next_id = entity_next_id(&rows, reading, volume, table, after, page.next_id);
        }
        let mut books = HashMap::new();
        for mut book in self
            .store
            .catalogue_rows(&self.generation, page.wanted().collect())?
        {
            let uid = field(&book, "_uid").to_owned();
            if let Some(override_) = reading.overrides[uid.trim()].as_object() {
                for field in ["title", "author", "series", "serno"] {
                    if let Some(value) = override_.get(field) {
                        book.insert(field.into(), value.clone());
                    }
                }
                book.insert("metadataOverridden".into(), true.into());
                book.insert(
                    "metadataOverrideUpdatedAt".into(),
                    override_
                        .get("updatedAt")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .into(),
                );
            }
            if let Some(progress) = progress(&uid) {
                book.insert("_readerProgress".into(), progress.clone());
            }
            books.insert(number(&book, "id") as u32, book);
        }
        let next = page.next_id.and_then(|id| books.get(&id)).cloned();
        let books: Vec<_> = page.ids.iter().filter_map(|id| books.remove(id)).collect();
        let mut result = json!({"kind":kind,"name":name,"total":ordered.len(),"page":page.page,"pageCount":page.page_count,
            "limit":limit,"read":reading.progress.as_ref().map(|_| page.read),"next":next,"books":books,"series":series});
        if personal_series {
            result["firstUnreadVolume"] = first_unread.into();
            result["hasUnreadBooks"] = has_unread.into();
        }
        if reading.progress.is_some() {
            result["started"] = started.into();
        }
        Ok(result)
    }

    pub fn browser_random_book_restricted(
        &self,
        options: &Value,
        reading: &CatalogueReading,
        restriction: &GenreFilter,
    ) -> Result<Value> {
        self.check_lease()?;
        let filters = options
            .get("filters")
            .filter(|value| value.is_object())
            .unwrap_or(&Value::Null);
        let mut selected = match self.browse_selection(filters, restriction)? {
            Some(selection) => Cow::Owned(selection),
            None => self.store.opds_books(&[])?,
        };
        // Narrow the pool before sampling, including when a rare rating has no matches.
        let min_librate = filters
            .get("librate")
            .map(query_number)
            .filter(|&n| n >= 1.0)
            .unwrap_or(0.0);
        if min_librate >= 1.0 {
            selected = Cow::Owned(self.store.select_facet(
                Facet::Librate,
                Some(&selected),
                |label| matches!(label, Label::Number(rate) if *rate as f64 >= min_librate),
            )?);
        }
        let mut check_date = None;
        if let Some(date) = filters
            .get("date")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let (from, to) = date.split_once(',').unwrap_or((date, ""));
            let range = Filter::Date {
                from: from.into(),
                to: to.into(),
            };
            if date.len() > 21 || range.browser_facet().is_none() {
                return Err("Некорректный период поступления".into());
            }
            selected = Cow::Owned(self.store.select_facet(
                Facet::Date,
                Some(&selected),
                |label| {
                    !matches!(label, Label::Text(value) if value == "?")
                        && range.matches_browser_facet(label)
                },
            )?);
            if matches!(range.browser_facet(), Some((_, false))) {
                check_date = Some(range);
            }
        }
        let mut candidates = selected.to_vec();
        let total_candidates = candidates.len();
        if candidates.is_empty() {
            return Ok(json!({"book": Value::Null, "totalCandidates": 0}));
        }
        let unread_only = options["unreadOnly"] == true;
        let excluded: HashSet<&str> = options["excludeUids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|uid| !uid.is_empty())
            .take(100)
            .collect();
        let seed_bytes = crate::crypto_support::random::<8>()?;
        let mut rng = u64::from_le_bytes(seed_bytes);
        if rng == 0 {
            rng = 0x9e37_79b9_7f4a_7c15;
        }
        let mut next_u64 = || {
            rng ^= rng >> 12;
            rng ^= rng << 25;
            rng ^= rng >> 27;
            rng.wrapping_mul(0x2545_f491_4f6c_dd1d)
        };
        let progress_for = |uid: &str| {
            reading
                .progress
                .as_ref()
                .and_then(|entries| entries.get(uid))
        };
        let mut remaining = candidates.len();
        let mut sampled = 0usize;
        while remaining > 0 {
            let batch_limit = if sampled < 96 {
                16
            } else if sampled < 1024 {
                128
            } else {
                1024
            };
            let batch_size = batch_limit.min(remaining);
            let mut batch = Vec::with_capacity(batch_size);
            for _ in 0..batch_size {
                let pick = (next_u64() as usize) % remaining;
                remaining -= 1;
                candidates.swap(pick, remaining);
                batch.push(candidates[remaining]);
            }
            sampled += batch_size;
            for mut book in self.store.catalogue_rows(&self.generation, batch)? {
                if number(&book, "del") != 0
                    || check_date
                        .as_ref()
                        .is_some_and(|range| !range.matches(&book))
                {
                    continue;
                }
                let uid = field(&book, "_uid").to_owned();
                if uid.is_empty() || excluded.contains(uid.as_str()) {
                    continue;
                }
                let progress = progress_for(&uid);
                if unread_only
                    && progress.is_some_and(|entry| {
                        entry["hidden"] == true || query_number(&entry["percent"]) >= 0.999
                    })
                {
                    continue;
                }
                if let Some(override_) = reading.overrides[uid.trim()].as_object() {
                    for key in ["title", "author", "series", "serno"] {
                        if let Some(value) = override_.get(key) {
                            book.insert(key.into(), value.clone());
                        }
                    }
                    book.insert("metadataOverridden".into(), true.into());
                }
                if let Some(progress) = progress {
                    book.insert("_readerProgress".into(), progress.clone());
                }
                return Ok(json!({
                    "book": Value::Object(book),
                    "totalCandidates": total_candidates
                }));
            }
        }
        Ok(json!({"book": Value::Null, "totalCandidates": total_candidates}))
    }

    fn entity_candidates(&self, table: Table, original: &str, name: &str) -> Result<HashSet<u32>> {
        let select = |value: &str| {
            let key = lower(value);
            self.lookup
                .browser_candidates(&self.lookup_generation, table, &[&key], |label| {
                    label != "?" && label == key
                })
        };
        let ids = select(original)?;
        if ids.is_empty() && name != original {
            return select(name);
        }
        Ok(ids)
    }

    pub(crate) fn follow_uids_restricted(
        &self,
        kind: &str,
        name: &str,
        limit: usize,
        restriction: &GenreFilter,
    ) -> Result<Vec<String>> {
        #[derive(serde::Deserialize)]
        struct BookUid {
            #[serde(rename = "_uid")]
            uid: String,
        }

        let table = match kind {
            "author" => Table::Author,
            "series" => Table::Series,
            _ => return Err("Укажите автора или серию (до 200 символов)".into()),
        };
        let mut ids = self.entity_candidates(table, name, name)?;
        let active = self
            .store
            .apply_genre_restriction(self.store.opds_books(&[])?, restriction)?;
        ids.retain(|id| active.contains(*id));
        if ids.len() > limit {
            return Err("Слишком много книг для одной подписки (лимит 5000)".into());
        }
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_unstable();
        let mut uids = Vec::with_capacity(ids.len());
        self.store
            .visit_search_rows(&self.generation, Some(&ids), |_, bytes| {
                let book: BookUid = serde_json::from_slice(bytes)?;
                if !book.uid.is_empty() {
                    uids.push(book.uid);
                }
                Ok(())
            })?;
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    pub(crate) fn browser_series_through_restricted(
        &self,
        name: &str,
        normalized: &str,
        target: &str,
        overrides: &Value,
        restriction: &GenreFilter,
    ) -> Result<SeriesVolumes> {
        let mut ids: Vec<_> = self
            .entity_candidates(Table::Series, name, normalized)?
            .into_iter()
            .collect();
        if restriction.is_active() {
            let active = self
                .store
                .apply_genre_restriction(self.store.opds_books(&[])?, restriction)?;
            ids.retain(|id| active.contains(*id));
        }
        ids.sort_unstable();
        let mut volumes = Vec::with_capacity(ids.len());
        self.store
            .visit_search_rows(&self.generation, Some(&ids), |_, bytes| {
                let book: SeriesVolume = serde_json::from_slice(bytes)?;
                if book.del.unwrap_or_default() == 0 {
                    volumes.push(book);
                }
                Ok(())
            })?;
        Ok(series_through(volumes, target, |uid| {
            overrides[uid]
                .get("serno")
                .map(|number| Some(query_number(number)))
        }))
    }

    fn browse_selection(
        &self,
        filters: &Value,
        restriction: &GenreFilter,
    ) -> Result<Option<SelectedBooks>> {
        let mut selected = if restriction.is_active() {
            let active = self.store.opds_books(&[])?;
            Some(
                self.store
                    .apply_genre_restriction(active, restriction)?
                    .into_owned(),
            )
        } else {
            None
        };
        for (field, facet, separators) in [
            ("lang", Facet::Lang, &[','][..]),
            ("ext", Facet::Ext, &[',', '|'][..]),
            ("genre", Facet::Genre, &[','][..]),
            ("sourceId", Facet::Source, &[][..]),
        ] {
            let Some(value) = filters.get(field).filter(|v| !v.is_null()) else {
                continue;
            };
            let value = value
                .as_str()
                .filter(|value| {
                    value.encode_utf16().count() <= 500 && !value.starts_with(['~', '*', '#', '='])
                })
                .ok_or("Некорректный фильтр каталога")?;
            if value.is_empty() {
                continue;
            }
            let values = split_values(value, separators);
            let active = self.store.opds_books(&[])?;
            selected = Some(self.store.select_facet(
                facet,
                Some(selected.as_ref().unwrap_or(&active)),
                |label| {
                    let Label::Text(label) = label else {
                        return false;
                    };
                    match facet {
                        Facet::Genre => values
                            .iter()
                            .any(|value| value == label.trim_matches(js_whitespace)),
                        _ => values.contains(label),
                    }
                },
            )?);
        }
        Ok(selected)
    }

    pub fn browser_names(&self, field: &str, query: &Map<String, Value>) -> Result<Value> {
        self.browser_names_restricted(field, query, &GenreFilter::none())
    }

    pub fn browser_names_restricted(
        &self,
        field: &str,
        query: &Map<String, Value>,
        restriction: &GenreFilter,
    ) -> Result<Value> {
        self.check_lease()?;
        let table = name_table(field)?;
        let term = NameQuery::parse(query.get(field).and_then(Value::as_str).unwrap_or_default())?;
        let search = Search::with_restriction(query, field, restriction)?;
        let scope = self.name_scope(&search, table, &term)?;
        let mut found = Vec::new();
        let mut book_groups = Vec::new();
        let mut count = 0;
        self.lookup.visit_names(
            &self.lookup_generation,
            table,
            term.prefix(),
            |key| term.matches(key),
            |id, _, name, active, ids| {
                if name.is_empty() {
                    return Ok(());
                }
                let (book_count, deleted) = scope.counts(ids, active as usize);
                if book_count == 0 && deleted == 0 {
                    return Ok(());
                }
                if count >= search.start && found.len() < search.limit {
                    let mut row = json!({"id":id,"bookCount":book_count,"bookDelCount":deleted});
                    row[field] = Value::String(name.to_owned());
                    found.push(row);
                    if table == Table::Title {
                        let ids = ids
                            .iter()
                            .copied()
                            .map(u32::from_le_bytes)
                            .filter(|id| scope.contains(*id))
                            .collect();
                        book_groups.push(ids);
                    }
                }
                count += 1;
                Ok(())
            },
        )?;
        for (row, ids) in found.iter_mut().zip(book_groups) {
            row["books"] = serde_json::to_value(self.store.catalogue_rows(&self.generation, ids)?)?;
        }
        Ok(json!({"found":found,"totalFound":count}))
    }

    fn name_scope(&self, search: &Search, table: Table, term: &NameQuery) -> Result<NameScope<'_>> {
        if !search.constrained() {
            return Ok(NameScope::All);
        }
        if search.ratings.is_none() && search.isbn.is_none() {
            if search.source.is_empty() && search.only_active_filter() {
                return Ok(NameScope::Active(self.store.opds_books(&[])?));
            }
            // Only use posting counts when every condition is exact. In particular,
            // case-folded source IDs and ambiguous empty labels may need the record.
            if search.filters.iter().all(|f| match f {
                // The facet stores both an absent genre and a literal "?" as "?".
                Filter::ProfileGenre(profile) => !profile.contains_genre("?"),
                _ => f.browser_facet().is_some(),
            }) && search
                .comparisons
                .iter()
                .all(|(field, _)| matches!(field.as_str(), "lang" | "ext"))
            {
                let plan = self.facet_search(search, true)?;
                if plan.active_only
                    && plan.source_exact
                    && plan.filters.is_empty()
                    && plan.comparisons.is_empty()
                    && let Some(selected) = plan.selected
                    && let Some(filtered) =
                        self.store
                            .try_select_facet(Facet::Del, Some(&selected), |label| {
                                label == &Label::Number(0)
                            })?
                {
                    return Ok(NameScope::Filtered(filtered));
                }
            }
        }
        Ok(NameScope::Checked(self.matching(search, table, term)?))
    }

    fn matching(
        &self,
        search: &Search,
        table: Table,
        term: &NameQuery,
    ) -> Result<HashMap<u32, bool>> {
        let mut candidates = self.search_candidates(search, None)?;
        if candidates.is_none() && !term.matches("") {
            // Use the group's postings when metadata filters alone would scan the catalogue.
            let mut ids = Vec::new();
            self.lookup.visit_name_candidates(
                &self.lookup_generation,
                table,
                term.prefix().as_slice(),
                |key| term.matches(key),
                |_, _, _, _, books| {
                    ids.extend(books.iter().copied().map(u32::from_le_bytes));
                    Ok(())
                },
            )?;
            ids.sort_unstable();
            ids.dedup();
            candidates = Some(ids);
        }
        let mut selected = HashMap::new();
        self.store
            .visit_search_rows(&self.generation, candidates.as_deref(), |id, bytes| {
                let row: Record = serde_json::from_slice(bytes)?;
                if search.matches(&row) {
                    selected.insert(id, number(&row, "del") != 0);
                }
                Ok(())
            })?;
        Ok(selected)
    }

    pub fn browser_author(
        &self,
        id: u32,
        query: &Map<String, Value>,
        series: bool,
    ) -> Result<Value> {
        self.browser_author_restricted(id, query, series, &GenreFilter::none())
    }

    pub fn browser_author_restricted(
        &self,
        id: u32,
        query: &Map<String, Value>,
        series: bool,
        restriction: &GenreFilter,
    ) -> Result<Value> {
        self.check_lease()?;
        let search = Search::with_restriction(query, "", restriction)?;
        let mut groups =
            self.lookup
                .postings(self.lookup_generation.clone(), Table::Author, vec![id])?;
        let Some(row) = groups.pop() else {
            return Ok(if series {
                json!({"author":"","series":[]})
            } else {
                json!({"author":"","books":[]})
            });
        };
        let mut ids = row.book_ids;
        if let Some(selected) = self.extra_candidates(&search)? {
            ids.retain(|id| selected.contains(id));
        }
        let mut books = self.store.catalogue_rows(&self.generation, ids)?;
        books.retain(|book| search.matches(book));
        if !series {
            return Ok(json!({"author":row.name,"books":books}));
        }
        let mut label_counts: HashMap<String, (usize, usize)> = HashMap::new();
        for book in &books {
            let label = field(book, "series");
            if !label.is_empty() {
                let entry = label_counts.entry(label.to_lowercase()).or_default();
                if number(book, "del") == 0 {
                    entry.0 += 1;
                } else {
                    entry.1 += 1;
                }
            }
        }
        let mut volumes = Vec::new();
        self.lookup.visit_names(
            &self.lookup_generation,
            Table::Series,
            None,
            |key| label_counts.contains_key(key),
            |id, key, name, active, ids| {
                let (book_count, book_del_count) = if restriction.is_active() {
                    label_counts.get(key).copied().unwrap_or((0, 0))
                } else {
                    (active as usize, ids.len().saturating_sub(active as usize))
                };
                volumes.push(json!({"id":id,"series":name,"bookCount":book_count,
                    "bookDelCount":book_del_count}));
                Ok(())
            },
        )?;
        Ok(json!({"author":row.name,"series":volumes}))
    }

    pub fn browser_series(&self, name: &str, query: &Map<String, Value>) -> Result<Value> {
        self.browser_series_restricted(name, query, &GenreFilter::none())
    }

    pub fn browser_series_restricted(
        &self,
        name: &str,
        query: &Map<String, Value>,
        restriction: &GenreFilter,
    ) -> Result<Value> {
        self.check_lease()?;
        let search = Search::with_restriction(query, "", restriction)?;
        let name = name.to_lowercase();
        let mut ids = Vec::new();
        if !name.is_empty() {
            self.lookup.visit_name_candidates(
                &self.lookup_generation,
                Table::Series,
                &[&name],
                |key| key == name,
                |_, _, _, _, books| {
                    ids.extend(books.iter().copied().map(u32::from_le_bytes));
                    Ok(())
                },
            )?;
        }
        if let Some(selected) = self.extra_candidates(&search)? {
            ids.retain(|id| selected.contains(id));
        }
        let mut books = self.store.catalogue_rows(&self.generation, ids)?;
        books.retain(|book| search.matches(book));
        Ok(json!({"books":books}))
    }

    pub fn browser_facets(&self) -> Result<(Vec<String>, Vec<String>)> {
        self.check_lease()?;
        if let Some(prepared) = self.prepared_browse() {
            return Ok(prepared.facets.clone());
        }
        Ok((
            self.store.facet_text(Facet::Lang)?,
            self.store.facet_text(Facet::Ext)?,
        ))
    }
}

fn entity_next_id(
    rows: &[EntityBook],
    reading: &CatalogueReading,
    volume: impl Fn(&EntityBook) -> Option<f64>,
    table: Table,
    after: Option<&str>,
    first_unread: Option<u32>,
) -> Option<u32> {
    use crate::reader_state::visible_progress;
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};

    let progress = |row: &EntityBook| reading.progress.as_ref()?.get(&row.uid);
    let unread = |row: &EntityBook| progress(row).is_none_or(|p| visible_progress(p) < 0.999);
    let series_name = |row: &EntityBook| {
        let name = reading.overrides[row.uid.trim()]["series"]
            .as_str()
            .or(row.series.as_deref())
            .unwrap_or_default();
        normalize_entity_text(name).to_lowercase()
    };
    let in_series =
        |row: &EntityBook, series: Option<&str>| series.is_none_or(|name| series_name(row) == name);
    let following = |current: f64, unread_only: bool, series: Option<&str>| {
        rows.iter()
            .filter_map(|row| {
                let n = volume(row)?;
                (n > current && (!unread_only || unread(row)) && in_series(row, series))
                    .then_some((n, row.id))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id)| id)
    };
    // A book card always navigates by number, independent of reading history.
    if let Some(uid) = after {
        return following(
            volume(rows.iter().find(|row| row.uid == uid)?)?,
            false,
            None,
        );
    }

    struct Position {
        index: usize,
        time: Option<OffsetDateTime>,
        partial: bool,
        number: Option<f64>,
    }
    let mut last: Option<Position> = None;
    for (index, row) in rows.iter().enumerate() {
        let Some(entry) = progress(row) else { continue };
        let percent = visible_progress(entry);
        if percent <= 0.0 {
            continue;
        }
        let time = entry["updatedAt"]
            .as_str()
            .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok());
        let partial = percent < 0.999;
        let number = volume(row);
        // A bulk read mark shares one timestamp. Prefer an open book on a tie,
        // otherwise continue from the highest volume in the batch.
        if last.as_ref().is_none_or(|prev| {
            time > prev.time
                || time == prev.time && !prev.partial && (partial || number >= prev.number)
        }) {
            last = Some(Position {
                index,
                time,
                partial,
                number,
            });
        }
    }
    let Some(last) = last else {
        return first_unread;
    };
    // On an author page only continue the most recently active series, within
    // the already filtered books by this author. Standalone titles keep the default order.
    let series = (table == Table::Author).then(|| series_name(&rows[last.index]));
    let series = series.as_deref();
    if matches!(series, Some("" | "?")) {
        return first_unread;
    }
    if last.partial {
        return Some(rows[last.index].id);
    }
    let next = match last.number {
        Some(number) => following(number, true, series),
        None => rows[last.index + 1..]
            .iter()
            .find(|row| unread(row) && in_series(row, series))
            .map(|row| row.id),
    };
    // Undated legacy progress cannot place an unnumbered introduction in the sequence.
    if next.is_none() && last.time.is_none() && last.number.is_some() {
        return rows
            .iter()
            .find(|row| unread(row) && in_series(row, series))
            .filter(|row| volume(row).is_none())
            .map(|row| row.id);
    }
    next
}

fn count_matching(ids: &[[u8; 4]], matching: &HashMap<u32, bool>) -> (usize, usize) {
    let mut counts = (0, 0);
    for &bytes in ids {
        match matching.get(&u32::from_le_bytes(bytes)) {
            Some(false) => counts.0 += 1,
            Some(true) => counts.1 += 1,
            None => (),
        }
    }
    counts
}

fn limit_number(value: Option<&Value>) -> Option<usize> {
    let value = value?;
    value
        .as_str()
        .and_then(|text| text.parse().ok())
        .or_else(|| value.as_u64().and_then(|value| value.try_into().ok()))
}

fn split_values(input: &str, separators: &[char]) -> Vec<String> {
    input
        .split(separators)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn name_table(field: &str) -> Result<Table> {
    match field {
        "author" => Ok(Table::Author),
        "series" => Ok(Table::Series),
        "title" => Ok(Table::Title),
        _ => Err(format!("Unknown value for param 'from': {field}").into()),
    }
}

#[cfg(test)]
fn test_catalogue(root: &std::path::Path) -> Result<Catalogue> {
    use crate::library_sources::{Kind, Source};
    use crate::standalone_catalogue::CatalogueFiles;
    use std::{fs, io::Write};
    let inpx = root.join("books.inpx");
    let mut zip = zip::ZipWriter::new(fs::File::create(&inpx)?);
    zip.start_file("books.inp", zip::write::SimpleFileOptions::default())?;
    let lines = "Name:|sf:|Dated|||1|100|11|0|fb2|2026-01-03|ru|4|\nName:|det:|Undated|||2|100|12|0|fb2||ru|4|\n";
    zip.write_all(lines.replace('|', "\x04").as_bytes())?;
    zip.finish()?;
    let source = Source {
        kind: Some(Kind::Inpx),
        id: "main".into(),
        name: "Main".into(),
        inpx_file: inpx.clone(),
        inpx,
        lib_dir: root.to_owned(),
        index_dir: None,
        remote: false,
        enabled: true,
    };
    CatalogueFiles {
        data: root.join("data"),
        filter: root.join("absent.json"),
        low_memory: true,
    }
    .open_or_create(&[source], |_| Ok(()))
}

#[test]
fn disabled_source_counts_share_the_default_search_order() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let catalogue = test_catalogue(temp.path())?;
    let search = |q: &Value| catalogue.browser_books(q.as_object().unwrap());
    let mut query = json!({"genre":"sf","del":0});
    let default = search(&query)?;
    assert!(default.get("sourceCounts").is_none());
    query["includeSourceCounts"] = false.into();
    assert_eq!(search(&query)?, default);
    assert_eq!(catalogue.search_orders.lock().unwrap().len(), 1);
    query["includeSourceCounts"] = true.into();
    assert_eq!(
        search(&query)?["sourceCounts"],
        json!({"total":1,"bySource":{"main":1}})
    );
    assert_eq!(catalogue.search_orders.lock().unwrap().len(), 2);
    Ok(())
}

#[test]
fn random_dates_and_filtered_manual_shelves() -> Result<()> {
    use crate::reader_state::ReaderState;
    use std::fs;
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let catalogue = test_catalogue(root)?;
    let reading = CatalogueReading {
        progress: None,
        overrides: Value::Null,
    };
    let pick = |filters: Value| {
        catalogue.browser_random_book_restricted(
            &json!({"filters":filters}),
            &reading,
            &GenreFilter::none(),
        )
    };
    let row = pick(json!({"sourceId":"MAIN","lang":null,"date":"2026-01-01"}))?;
    assert_eq!(row["totalCandidates"], 1);
    assert_eq!(row["book"]["title"], "Dated");
    let allowed = &row["book"]["_uid"];
    let other = pick(json!({"genre":"det"}))?;
    let denied = &other["book"]["_uid"];
    assert!(denied.is_string());
    let file = root.join("reading-lists.json");
    fs::write(
        &file,
        json!({"users":[{"id":"alice","genreFilter":{"mode":"allow","genres":["sf"]}}],
        "lists":[{"name":"Shelf","id":"a","userId":"alice","books":[denied,allowed]}]})
        .to_string(),
    )?;
    let state = ReaderState::new(root);
    let stamp = crate::atomic_file::current_stamp(&file)?.unwrap();
    assert_eq!(
        state.batch_shelf("alice", &stamp, "a", &catalogue)?,
        json!([allowed])
    );
    let page = state.telegram_shelf_page("alice", &stamp, "a", 0, 1, &catalogue)?;
    assert_eq!(page["rows"][0]["_uid"], *allowed);
    assert_eq!(page["more"], false);
    Ok(())
}
