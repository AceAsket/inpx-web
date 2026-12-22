//! Public catalogue queries over the same book, name and facet indexes as the API.
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use inpx_reader::Record;
use once_cell::sync::OnceCell;
use regex::{Regex, RegexBuilder};
use serde::Deserialize;

use crate::Result;
use crate::catalog_text;
use crate::genre_filter::GenreFilter;
use crate::lookup_discovery::SelectedBooks;
use crate::standalone_catalogue::Catalogue;

pub use crate::lookup::Table as Field;

pub struct EntityRequest<'a> {
    pub field: Field,
    pub name: &'a str,
    pub genre: &'a str,
    pub author: Option<&'a str>,
    pub restriction: &'a GenreFilter,
}

pub struct EntityPage {
    pub books: Vec<Record>,
    pub series: Vec<String>,
    pub total: usize,
    pub series_count: usize,
    pub standalone_count: usize,
    pub filtered_series: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EntityView {
    Menu,
    Series,
    Books,
    Standalone,
    Recent,
}

// Keep only the last listing per catalogue. Adjacent pages share its ranking.
pub(crate) struct CachedEntity {
    key: String,
    order: Arc<OnceCell<EntityOrder>>,
}

struct EntityOrder {
    ids: Vec<u32>,
    standalone: Vec<u32>,
    series: Vec<String>,
    filtered_series: bool,
}

struct EntityRank {
    primary: f64,
    title: Box<str>,
    ext: Box<str>,
    position: usize,
    id: u32,
    collection: Option<Box<str>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct EntityRow<'a> {
    #[serde(borrow)]
    title: Cow<'a, str>,
    #[serde(borrow)]
    ext: Cow<'a, str>,
    #[serde(borrow)]
    author: Cow<'a, str>,
    #[serde(borrow)]
    series: Cow<'a, str>,
    #[serde(borrow)]
    date: Option<Cow<'a, str>>,
    serno: Option<f64>,
}

const INITIALS: &str = "абвгдеёжзийклмнопрстуфхцчшщъыьэюяabcdefghijklmnopqrstuvwxyz";
const GROUP_THRESHOLD: usize = 50;

pub enum NameQuery {
    Prefix(String),
    Exact(String),
    Contains(String),
    Others(String),
    Pattern(Regex),
}

impl NameQuery {
    pub(crate) fn prefix(&self) -> Option<&str> {
        match self {
            Self::Prefix(s) | Self::Exact(s) if !s.is_empty() => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn parse(query: &str) -> Result<Self> {
        let (prefix, value) = query.split_at_checked(1).unwrap_or(("", query));
        Ok(match prefix {
            "=" => Self::Exact(value.to_lowercase()),
            "*" => Self::Contains(value.to_lowercase()),
            "#" => Self::Others(value.to_lowercase()),
            "~" => Self::Pattern(
                RegexBuilder::new(value)
                    .case_insensitive(true)
                    .size_limit(128 * 1024)
                    .build()?,
            ),
            _ if query == "___others" => Self::Others(String::new()),
            _ => Self::Prefix(query.to_lowercase()),
        })
    }

    pub(crate) fn matches(&self, name: &str) -> bool {
        match self {
            Self::Prefix(prefix) => name.starts_with(prefix),
            Self::Exact(value) => name == value,
            Self::Contains(value) => name != "?" && name.contains(value),
            Self::Others(value) => {
                name != "?"
                    && name.chars().next().is_some_and(|ch| !INITIALS.contains(ch))
                    && name.contains(value)
            }
            Self::Pattern(pattern) => pattern.is_match(name),
        }
    }
}

pub struct Name {
    pub label: String,
    pub query: String,
    pub grouped: bool,
}

impl Catalogue {
    pub fn opds_genres(&self) -> Result<Vec<String>> {
        self.opds_genres_restricted(&GenreFilter::none())
    }

    pub fn opds_genres_restricted(&self, restriction: &GenreFilter) -> Result<Vec<String>> {
        self.check_lease()?;
        let mut genres = if let Some(prepared) = self.prepared_browse() {
            prepared.genres.clone()
        } else {
            self.store.opds_genres()?
        };
        if restriction.is_active() {
            genres.retain(|code| restriction.allows_genre_code(code));
        }
        Ok(genres)
    }

    fn opds_selection(
        &self,
        genre: &str,
        restriction: &GenreFilter,
    ) -> Result<Cow<'_, SelectedBooks>> {
        let genre = catalog_text::lower(genre);
        let genres: Vec<_> = genre
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .collect();
        let base = self.store.opds_books(&genres)?;
        self.store.apply_genre_restriction(base, restriction)
    }

    pub fn opds_names(
        &self,
        field: Field,
        query: &NameQuery,
        genre: &str,
        group: bool,
    ) -> Result<Vec<Name>> {
        self.opds_names_restricted(field, query, genre, group, &GenreFilter::none())
    }

    pub fn opds_names_restricted(
        &self,
        field: Field,
        query: &NameQuery,
        genre: &str,
        group: bool,
        restriction: &GenreFilter,
    ) -> Result<Vec<Name>> {
        self.check_lease()?;
        let scope = (!genre.is_empty() || restriction.is_active())
            .then(|| self.opds_selection(genre, restriction))
            .transpose()?;
        let depth = match query {
            NameQuery::Prefix(prefix) | NameQuery::Others(prefix) => prefix.chars().count() + 1,
            _ => 1,
        };
        let initial = depth == 1 && !matches!(query, NameQuery::Others(_));
        let mut names = Vec::new();
        let mut groups = BTreeMap::<String, (String, usize)>::new();
        let mut total = 0;
        let mut other = false;
        self.lookup.visit_names(
            &self.lookup_generation,
            field,
            query.prefix(),
            |label| query.matches(label),
            |_, key, label, count, books| {
                let count = match &scope {
                    Some(scope) => active_ids(books, scope).count(),
                    None => count as usize,
                };
                if count > 0 && key != "?" {
                    total += 1;
                    if !group || total <= GROUP_THRESHOLD {
                        names.push((key.to_owned(), label.to_owned()));
                    }
                    if group {
                        if initial && !key.starts_with(|ch| INITIALS.contains(ch)) {
                            other = true;
                        } else {
                            groups
                                .entry(key.chars().take(depth).collect())
                                .and_modify(|(_, count)| *count += 1)
                                .or_insert_with(|| (label.into(), 1));
                        }
                    }
                }
                Ok(())
            },
        )?;
        if !group || total <= GROUP_THRESHOLD {
            names.sort_by(|(left, _), (right, _)| left.encode_utf16().cmp(right.encode_utf16()));
            return Ok(names.into_iter().map(|(_, label)| exact(label)).collect());
        }
        let mut ordered: Vec<_> = groups.into_iter().collect();
        if initial {
            ordered.sort_by_key(|(key, _)| {
                !key.starts_with(|ch: char| ('а'..='я').contains(&ch) || ch == 'ё')
            });
        }
        let mut rows: Vec<_> = ordered
            .into_iter()
            .map(|(key, (name, count))| {
                if count == 1 {
                    exact(name)
                } else {
                    Name {
                        label: format!("{}~", key.to_uppercase().replace(' ', "·")),
                        query: key,
                        grouped: true,
                    }
                }
            })
            .collect();
        if other {
            rows.push(Name {
                label: String::new(),
                query: "___others".into(),
                grouped: true,
            });
        }
        Ok(rows)
    }

    pub fn opds_entity(&self, field: Field, query: &NameQuery, genre: &str) -> Result<Vec<Record>> {
        self.opds_entity_restricted(field, query, genre, &GenreFilter::none())
    }

    pub fn opds_entity_restricted(
        &self,
        field: Field,
        query: &NameQuery,
        genre: &str,
        restriction: &GenreFilter,
    ) -> Result<Vec<Record>> {
        self.check_lease()?;
        let selected = self.opds_selection(genre, restriction)?;
        let ids = self.opds_matching_books(field, query, &selected)?;
        self.store.catalogue_rows(&self.generation, ids)
    }

    pub fn opds_entity_page(
        &self,
        request: EntityRequest<'_>,
        view: EntityView,
        range: Range<usize>,
    ) -> Result<EntityPage> {
        self.check_lease()?;
        // The menu, series and both alphabetical lists share the same scan.
        let recent = view == EntityView::Recent;
        let key = serde_json::to_string(&(
            request.field.name(),
            recent,
            request.name,
            request.genre,
            request.author,
            request.restriction.cache_key(),
        ))?;
        let cell = {
            let mut last = self
                .opds_order
                .lock()
                .map_err(|_| "OPDS order unavailable")?;
            if last.as_ref().is_none_or(|old| old.key != key) {
                *last = Some(CachedEntity {
                    key,
                    order: Arc::default(),
                });
            }
            last.as_ref().unwrap().order.clone()
        };
        let order = cell.get_or_try_init(|| self.rank_entity(&request, recent))?;
        let standalone = if order.series.is_empty() {
            &order.ids
        } else {
            &order.standalone
        };
        let ids = if view == EntityView::Standalone {
            standalone
        } else {
            &order.ids
        };
        let total = if view == EntityView::Series {
            order.series.len()
        } else {
            ids.len()
        };
        let slice = range.start..range.end.min(total);
        let page = EntityPage {
            books: if matches!(view, EntityView::Menu | EntityView::Series) || slice.is_empty() {
                Vec::new()
            } else {
                self.store
                    .catalogue_rows(&self.generation, ids[slice.clone()].to_vec())?
            },
            total,
            series: if view == EntityView::Series {
                order.series.get(slice).unwrap_or_default().to_vec()
            } else {
                Vec::new()
            },
            series_count: order.series.len(),
            standalone_count: standalone.len(),
            filtered_series: order.filtered_series,
        };
        let bytes = (order.ids.capacity() + order.standalone.capacity()) * size_of::<u32>()
            + order.series.capacity() * size_of::<String>()
            + order.series.iter().map(String::capacity).sum::<usize>();
        if bytes > self.store.budget.opds {
            let mut last = self
                .opds_order
                .lock()
                .map_err(|_| "OPDS order unavailable")?;
            if last
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(&old.order, &cell))
            {
                *last = None;
            }
        }
        Ok(page)
    }

    fn rank_entity(&self, request: &EntityRequest<'_>, recent: bool) -> Result<EntityOrder> {
        let EntityRequest {
            field,
            name,
            genre,
            author,
            restriction,
        } = *request;
        let query = NameQuery::Exact(name.to_lowercase());
        let selected = self.opds_selection(genre, restriction)?;
        let mut ids = self.opds_matching_books(field, &query, &selected)?;
        let mut ranked = Vec::with_capacity(ids.len());
        let mut filtered_series = false;
        let author = author.map(str::to_lowercase);
        // Read only sort and grouping fields. Preserve posting order for exact ties.
        self.store
            .visit_search_rows(&self.generation, Some(&ids), |id, bytes| {
                let row: EntityRow = serde_json::from_slice(bytes)?;
                if let Some(author) = &author
                    && !row
                        .author
                        .split([':', ','])
                        .map(str::trim)
                        .any(|s| !s.is_empty() && s.to_lowercase() == *author)
                {
                    filtered_series = true;
                    return Ok(());
                }
                let primary = if field == Field::Series {
                    row.serno.filter(|n| *n > 0.0).unwrap_or(f64::MAX)
                } else if recent {
                    // Reuse the numeric sort key. Undated books follow dated ones.
                    row.date
                        .as_deref()
                        .and_then(crate::catalog_personal_overview::date_ms)
                        .map_or(f64::MAX, |ms| -(ms as f64))
                } else {
                    0.0
                };
                let collection = (field == Field::Author && !row.series.trim().is_empty())
                    .then(|| row.series.into_owned().into_boxed_str());
                ranked.push(EntityRank {
                    primary,
                    title: row.title.to_lowercase().into_boxed_str(),
                    ext: row.ext.into_owned().into_boxed_str(),
                    position: ranked.len(),
                    id,
                    collection,
                });
                Ok(())
            })?;
        if field == Field::Series && !filtered_series && !genre.is_empty() {
            filtered_series =
                self.opds_entity_count_restricted(field, &query, restriction)? > ranked.len();
        }
        ranked.sort_unstable_by(|a, b| {
            a.primary
                .total_cmp(&b.primary)
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.ext.cmp(&b.ext))
                .then_with(|| a.position.cmp(&b.position))
        });
        ids.clear();
        let mut series = BTreeMap::new();
        let mut standalone = Vec::new();
        let has_series = ranked.iter().any(|book| book.collection.is_some());
        for book in ranked {
            ids.push(book.id);
            if let Some(name) = book.collection {
                series
                    .entry(name.to_lowercase())
                    .or_insert_with(|| name.into_string());
            } else if has_series {
                standalone.push(book.id);
            }
        }
        ids.shrink_to_fit();
        Ok(EntityOrder {
            ids,
            series: series.into_values().collect(),
            standalone,
            filtered_series,
        })
    }

    pub fn opds_entity_count(&self, field: Field, query: &NameQuery) -> Result<usize> {
        self.opds_entity_count_restricted(field, query, &GenreFilter::none())
    }

    pub fn opds_entity_count_restricted(
        &self,
        field: Field,
        query: &NameQuery,
        restriction: &GenreFilter,
    ) -> Result<usize> {
        self.check_lease()?;
        let selected = self.opds_selection("", restriction)?;
        Ok(self.opds_matching_books(field, query, &selected)?.len())
    }

    pub fn opds_search_restricted(
        &self,
        term: &str,
        genre: &str,
        offset: usize,
        limit: usize,
        restriction: &GenreFilter,
    ) -> Result<(Vec<Record>, usize)> {
        let term = term.trim();
        if term.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let query = serde_json::Map::from_iter([
            ("title".into(), format!("*{term}").into()),
            ("genre".into(), genre.into()),
            ("del".into(), "0".into()),
            ("offset".into(), offset.into()),
            ("limit".into(), limit.into()),
        ]);
        self.browser_book_page(&query, restriction)
    }

    fn opds_matching_books(
        &self,
        field: Field,
        query: &NameQuery,
        scope: &SelectedBooks,
    ) -> Result<Vec<u32>> {
        if scope.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        self.lookup.visit_names(
            &self.lookup_generation,
            field,
            query.prefix(),
            |label| query.matches(label),
            |_, _, _, _, books| {
                ids.extend(active_ids(books, scope).filter(|id| seen.insert(*id)));
                Ok(())
            },
        )?;
        Ok(ids)
    }
}

fn active_ids<'a>(
    books: &'a [[u8; 4]],
    selection: &'a SelectedBooks,
) -> impl Iterator<Item = u32> + 'a {
    books
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .filter(|id| selection.contains(*id))
}

fn exact(label: String) -> Name {
    Name {
        query: format!("={label}"),
        label,
        grouped: false,
    }
}
