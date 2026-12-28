use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{OnceLock, RwLockReadGuard};
use std::time::Duration;

use flate2::{Compression, write::GzEncoder};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Request, Response, StatusCode, Uri, body::Incoming};
use inpx_catalog::Result;
use inpx_catalog::book_preview::{OpdsPreview, publication_year};
use inpx_catalog::genre_filter::GenreFilter;
use inpx_catalog::opds_access::{Grant, Scope};
use inpx_catalog::opds_catalogue::{EntityRequest, EntityView, Field, NameQuery};
use inpx_catalog::reader_state::PublishedReading;
use inpx_catalog::standalone_catalogue::Catalogue;
use serde_json::{Value, json};

use super::{
    Book, Context, Description, Entry, Link, Model, PAGE_SIZE, acquisition, atom, response, urls,
};
use crate::http::{Body, error};
use crate::standalone_access;

#[path = "standalone_shelves.rs"]
mod shelves;

const ATOM: &str = "application/atom+xml";
const NAV: &str = "application/atom+xml;profile=opds-catalog;kind=navigation";
const ACQ_FEED: &str = "application/atom+xml;profile=opds-catalog;kind=acquisition";
const ATOM_ENTRY: &str = "application/atom+xml;type=entry;profile=opds-catalog";
const SEARCH: &str = "application/opensearchdescription+xml";
const BIOGRAPHY_TYPE: &str = "application/fb2+xml";
const UNKNOWN_BOOK: &str = "Без названия";
const GZIP_MIN_BYTES: usize = 1024;
const PREVIEW_PAGE_SIZE: usize = 20;

pub(crate) struct Opds {
    root: String,
    json_root: String,
    static_root: String,
    book_path: String,
    tolino: bool,
    page_entries: bool,
    list_annotation_timeout: Option<Duration>,
    formats: Vec<String>,
    shared_shelves: shelves::SharedShelves,
}

#[derive(Clone, Copy)]
struct Entity {
    key: &'static str,
    title: &'static str,
    field: Field,
    other: &'static str,
}

const AUTHOR: Entity = Entity {
    key: "author",
    title: "Авторы",
    field: Field::Author,
    other: "[Остальные авторы]",
};
const SERIES: Entity = Entity {
    key: "series",
    title: "Серии",
    field: Field::Series,
    other: "[Остальные серии]",
};
const TITLE: Entity = Entity {
    key: "title",
    title: "Книги",
    field: Field::Title,
    other: "[Остальные названия]",
};
const ENTITIES: [Entity; 3] = [AUTHOR, SERIES, TITLE];

struct Feed {
    id: String,
    title: String,
    description: Option<String>,
    publication_page: Option<(usize, usize)>,
    links: Vec<Link>,
    navigation: Vec<Link>,
    entries: Vec<Entry>,
}

type Previews = HashMap<String, OpdsPreview>;
type FinishList = Box<dyn FnOnce(Previews, &dyn Fn(&str) -> bool) -> Result<Response<Body>> + Send>;

pub(crate) struct BookExtras<'a> {
    pub scan_cover_types:
        &'a dyn Fn(&[&inpx_catalog::book_delivery::Book]) -> HashMap<String, &'static str>,
    pub signed_covers: Option<std::sync::Arc<super::signed_covers::SignedCovers>>,
    pub biography: &'a dyn Fn(&str) -> Result<String>,
    pub detail: &'a dyn Fn(Value) -> Result<Previews>,
    pub missing_cover: &'a dyn Fn(&str) -> bool,
}

// Keep the catalogue and its read guard out of the optional archive work.
// The HTTP task owns the page so it can render even when a decoder is stuck.
pub(crate) enum Reply {
    Ready(Response<Body>),
    List {
        timeout: Duration,
        rows: Vec<Value>,
        finish: FinishList,
    },
}

impl Feed {
    fn annotate(&mut self, previews: Previews) {
        for item in &mut self.entries {
            let Some(preview) = previews.get(&item.uid) else {
                continue;
            };
            if let Some(book) = &mut item.book {
                book.published_year = preview.published_year.or(book.published_year);
            }
            if !preview.annotation.is_empty() {
                let mut body = preview.annotation.clone();
                if let Some(existing) = &item.description {
                    body.push_str("\n\n");
                    body.push_str(&existing.body);
                }
                item.description = Some(Description { body, html: false });
            }
        }
    }

    fn new(id: &str, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            publication_page: None,
            links: Vec::new(),
            navigation: Vec::new(),
            entries: Vec::new(),
        }
    }
}

struct Page<'a> {
    root: &'a str,
    route: &'a str,
    uri: &'a Uri,
    query: HashMap<String, String>,
    json: bool,
    page_entries: bool,
    headers: &'a HeaderMap,
    head: bool,
    private: bool,
    profile: Option<&'a Scope>,
    restriction: &'a GenreFilter,
}

impl Page<'_> {
    fn finish(&self, data: Vec<u8>, media: &'static str) -> Result<Reply> {
        finish_document(
            data,
            media,
            self.json,
            self.private,
            self.headers,
            self.head,
        )
        .map(Reply::Ready)
    }

    fn page_size(&self, default: usize) -> usize {
        if !self.json {
            PREVIEW_PAGE_SIZE
        } else {
            default
        }
    }

    fn text(&self, key: &str) -> &str {
        self.query.get(key).map(String::as_str).unwrap_or_default()
    }

    fn number(&self, key: &str) -> usize {
        self.text(key).trim().parse::<usize>().unwrap_or(1).max(1)
    }

    fn scope(&self) -> &str {
        self.profile.map_or("", |profile| profile.id.as_str())
    }

    fn scope_url(&self, href: &str) -> String {
        if self.profile.is_none() {
            return href.into();
        }
        urls::scoped(href, "", Some(("user", self.scope())))
    }

    fn href(&self, route: &str, args: &[(&str, &str)]) -> String {
        let mut path = format!("{}{route}", self.root);
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.extend_pairs(args.iter().copied().filter(|(_, value)| !value.is_empty()));
        let query = query.finish();
        if !query.is_empty() {
            path.push('?');
            path.push_str(&query);
        }
        self.scope_url(&path)
    }

    fn nav(&self, title: impl Into<String>, route: &str, args: &[(&str, &str)]) -> Link {
        let mut link = Link::new(self.href(route, args), "subsection", NAV);
        link.title = Some(title.into());
        link
    }

    fn pages(&self, feed: &mut Feed, key: &str, current: usize, more: bool) {
        for (enabled, page, rel) in [
            (current > 1, current - 1, "previous"),
            (more, current.saturating_add(1), "next"),
        ] {
            if enabled {
                let href = urls::scoped(
                    &self.scope_url(&self.uri.to_string()),
                    "",
                    Some((key, &page.to_string())),
                );
                if self.page_entries {
                    let mut link = Link::new(href.clone(), "subsection", NAV);
                    link.title = Some(
                        if rel == "next" {
                            "[Следующая страница]"
                        } else {
                            "[Предыдущая страница]"
                        }
                        .into(),
                    );
                    feed.navigation.push(link);
                }
                feed.links.push(Link::new(href, rel, NAV));
            }
        }
    }
}

impl Opds {
    pub(crate) fn new(
        root: &str,
        static_root: &str,
        tolino: bool,
        page_entries: bool,
        list_annotation_timeout: Option<Duration>,
        formats: &[&str],
        shelves_file: Option<(PathBuf, Option<PathBuf>)>,
    ) -> Self {
        let root = root.trim_end_matches('/');
        Self {
            root: root.into(),
            json_root: format!("{root}/v2"),
            static_root: static_root.into(),
            book_path: format!("{static_root}/book"),
            tolino,
            page_entries,
            list_annotation_timeout,
            formats: formats.iter().map(|value| (*value).to_owned()).collect(),
            shared_shelves: shelves::SharedShelves::new(shelves_file),
        }
    }

    pub(crate) fn matches(&self, path: &str) -> bool {
        path.strip_prefix(&self.root)
            .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('/'))
    }

    pub(crate) fn serve(
        &self,
        request: &Request<Incoming>,
        catalogue: RwLockReadGuard<'_, Option<Catalogue>>,
        grant: &Grant,
        reading: Option<&PublishedReading>,
        default_restriction: &GenreFilter,
        extras: BookExtras<'_>,
    ) -> Result<Reply> {
        let uri = request.uri();
        let (root, route, json) = self.route(uri.path());
        match *request.method() {
            Method::GET | Method::HEAD => (),
            Method::POST if !json && self.tolino => (),
            Method::POST => return Ok(Reply::Ready(error(StatusCode::METHOD_NOT_ALLOWED))),
            _ => return Ok(Reply::Ready(error(StatusCode::NOT_FOUND))),
        }
        let mut query = HashMap::new();
        for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        {
            query
                .entry(key.into_owned())
                .or_insert_with(|| value.into_owned());
        }
        let restriction = grant
            .scope
            .as_ref()
            .map_or(default_restriction, |scope| &scope.genre_filter);
        let page = Page {
            root,
            route,
            uri,
            query,
            json,
            page_entries: !json && self.page_entries,
            headers: request.headers(),
            head: *request.method() == Method::HEAD,
            private: grant.private() || extras.signed_covers.is_some(),
            profile: grant.scope.as_ref(),
            restriction,
        };
        let rendered = match self.render(catalogue, &page, reading, extras) {
            Err(failure) if failure.is::<shelves::Unavailable>() => {
                return Ok(Reply::Ready(error(StatusCode::SERVICE_UNAVAILABLE)));
            }
            Err(failure)
                if failure
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::TimedOut) =>
            {
                return Ok(Reply::Ready(error(StatusCode::SERVICE_UNAVAILABLE)));
            }
            result => result?,
        };
        Ok(rendered.unwrap_or_else(|| Reply::Ready(error(StatusCode::NOT_FOUND))))
    }

    pub(crate) fn published_reading(&self, path: &str) -> Option<bool> {
        match self.route(path).1 {
            "" | "/root" => Some(false),
            "/reading-profiles"
            | "/reading-lists"
            | "/reading-lists/list"
            | "/reading-progress" => Some(true),
            _ => None,
        }
    }

    fn route<'a>(&'a self, path: &'a str) -> (&'a str, &'a str, bool) {
        if let Some(route) = path
            .strip_prefix(&self.json_root)
            .filter(|route| route.is_empty() || route.starts_with('/'))
        {
            (
                &self.json_root,
                route.strip_suffix('/').unwrap_or(route),
                true,
            )
        } else {
            (
                &self.root,
                path.strip_prefix(&self.root)
                    .unwrap_or_default()
                    .trim_end_matches('/'),
                false,
            )
        }
    }

    fn render(
        &self,
        guard: RwLockReadGuard<'_, Option<Catalogue>>,
        page: &Page<'_>,
        reading: Option<&PublishedReading>,
        extras: BookExtras<'_>,
    ) -> Result<Option<Reply>> {
        let catalogue = guard.as_ref().ok_or(shelves::Unavailable)?;
        if page.route == "/opensearch" && !page.json {
            let model = serde_json::to_vec(&json!({"root":page.root,"scope":page.scope()}))?;
            return atom::opensearch(&model)
                .map(|body| page.finish(body, SEARCH))
                .transpose();
        }
        let updated = catalogue.index_update["updatedAt"]
            .as_str()
            .map(str::to_owned);
        let single_entry = !page.json && page.route == "/book/entry";
        let route = if single_entry { "/book" } else { page.route };
        let mut detail = None;
        let mut feed = match route {
            "" | "/root" => {
                let mut feed = root(catalogue, page);
                self.shared_shelves.append_root(&mut feed, page);
                if let Some(reading) = reading {
                    shelves::append_reading_root(&mut feed, page, reading);
                }
                feed
            }
            "/book" => {
                let uid = page.text("uid");
                if uid.is_empty() {
                    return Ok(None);
                }
                let Some(book) = catalogue.browser_book(uid)? else {
                    return Ok(None);
                };
                if !page.restriction.allows_book_value(&book) {
                    return Ok(None);
                }
                let publication = entry(&book, false);
                detail = Some(book);
                let mut feed = Feed::new("book", &publication.title);
                feed.entries.push(publication);
                feed
            }
            "/search" => search(catalogue, page)?,
            "/genre" => genres(catalogue, page)?,
            "/author" => entity(catalogue, page, AUTHOR)?,
            "/series" => entity(catalogue, page, SERIES)?,
            "/title" => entity(catalogue, page, TITLE)?,
            "/catalog-shelves" => {
                let Some(feed) = self.shared_shelves.render(catalogue, page)? else {
                    return Ok(None);
                };
                feed
            }
            "/reading-profiles"
            | "/reading-lists"
            | "/reading-lists/list"
            | "/reading-progress" => {
                let reading = reading.ok_or(shelves::Unavailable)?;
                let Some(feed) = shelves::personal(catalogue, page, reading)? else {
                    return Ok(None);
                };
                feed
            }
            _ => return Ok(None),
        };
        let is_book = route == "/book";
        if !page.json && route == "/reading-progress" && !feed.entries.is_empty() {
            let current = page.number("page");
            let start = (current - 1).saturating_mul(PREVIEW_PAGE_SIZE);
            let more = start.saturating_add(PREVIEW_PAGE_SIZE) < feed.entries.len();
            feed.entries = feed
                .entries
                .into_iter()
                .skip(start)
                .take(PREVIEW_PAGE_SIZE)
                .collect();
            page.pages(&mut feed, "page", current, more);
        }
        let rows = if !page.json
            && self.list_annotation_timeout.is_some()
            && detail.is_none()
            && !feed.entries.is_empty()
        {
            let ids = feed
                .entries
                .iter()
                .filter(|item| {
                    item.book
                        .as_ref()
                        .is_some_and(|book| matches!(book.extension.as_str(), "fb2" | "epub"))
                })
                .map(|item| item.uid.as_str());
            catalogue
                .browser_books_by_uid(ids)?
                .into_iter()
                .filter(|row| page.restriction.allows_book_value(row))
                .collect()
        } else {
            Vec::new()
        };
        drop(guard);
        // Archive reads must happen after releasing the catalogue lock.
        let biography_file =
            route == "/author" && page.text("view") == "about" && page.text("format") == "fb2";
        if feed.id == "author-about" && !feed.navigation.is_empty() {
            let name = page.text("author").strip_prefix('=').unwrap_or_default();
            let text = (extras.biography)(name)?;
            feed.description = Some(if text.trim().is_empty() {
                if biography_file {
                    return Ok(None);
                }
                "Сведения об авторе отсутствуют".into()
            } else {
                let text: String = text.chars().take(128_000).collect();
                if biography_file {
                    return page
                        .finish(biography_fb2(&feed.title, &text), BIOGRAPHY_TYPE)
                        .map(Some);
                }
                // Some readers only show the title of a navigation folder. Give
                // them a readable document, separate from the return link.
                let mut link = Link::new(
                    page.href(
                        "/author",
                        &[
                            ("author", page.text("author")),
                            ("genre", page.text("genre")),
                            ("view", "about"),
                            ("format", "fb2"),
                        ],
                    ),
                    super::ACQUISITION,
                    BIOGRAPHY_TYPE,
                );
                link.title = Some(format!("Биография · {name}"));
                feed.navigation.insert(0, link);
                text
            });
        } else if biography_file {
            return Ok(None);
        }
        if let Some(book) = detail {
            feed.annotate((extras.detail)(book)?);
        }
        let content_type = if is_book || feed.id == "author-about" {
            ACQ_FEED
        } else {
            NAV
        };
        feed.links.extend([
            Link::new(page.scope_url(&page.uri.to_string()), "self", content_type),
            Link::new(page.scope_url(page.root), "start", NAV),
            Link::new(page.href("/opensearch", &[]), "search", SEARCH),
            Link::new(
                if page.profile.is_some() {
                    format!(
                        "{}/search?term={{searchTerms}}&user={}",
                        page.root,
                        urls::component(page.scope())
                    )
                } else {
                    format!("{}/search?term={{searchTerms}}", page.root)
                },
                "search",
                ATOM,
            ),
        ]);
        let (total, current, skip) = match feed.publication_page {
            Some((total, current)) => (total, current, 0),
            None => {
                let total = feed.entries.len();
                let current = page.number("v2page").min(total.div_ceil(PAGE_SIZE).max(1));
                (total, current, (current - 1) * PAGE_SIZE)
            }
        };
        if page.json {
            feed.entries = feed
                .entries
                .into_iter()
                .skip(skip)
                .take(PAGE_SIZE)
                .collect();
        }
        let scans: Vec<_> = feed
            .entries
            .iter()
            .filter_map(|entry| entry.book.as_ref()?.scan.as_deref())
            .collect();
        let context = Context {
            root: page.root.into(),
            static_root: self.static_root.clone(),
            book_path: self.book_path.clone(),
            href: page.scope_url(&page.uri.to_string()),
            scope: page.scope().into(),
            template_scoped: page.profile.is_some(),
            conversion: !self.formats.is_empty(),
            formats: Some(self.formats.clone()),
            mobi: self.formats.iter().any(|format| format == "mobi"),
            preference: page
                .profile
                .map(|profile| profile.preferred_format.clone())
                .unwrap_or_default(),
            fallback_cover: None,
            scan_cover_types: Some((extras.scan_cover_types)(&scans)),
            signed_covers: extras.signed_covers,
        };
        if !page.json {
            for entry in &mut feed.entries {
                if let Some(book) = &mut entry.book {
                    book.missing_cover = (extras.missing_cover)(&entry.uid);
                }
            }
            let media = if single_entry { ATOM_ENTRY } else { ATOM };
            let tolino = self.tolino;
            if let Some(timeout) = self.list_annotation_timeout.filter(|_| !rows.is_empty()) {
                let (private, head, headers) = (page.private, page.head, page.headers.clone());
                return Ok(Some(Reply::List {
                    timeout,
                    rows,
                    finish: Box::new(move |previews, missing| {
                        feed.annotate(previews);
                        for item in &mut feed.entries {
                            if let Some(book) = &mut item.book {
                                book.missing_cover = missing(&item.uid);
                            }
                        }
                        let Some(bytes) =
                            render_atom(feed, context, updated, tolino, single_entry)?
                        else {
                            return Ok(error(StatusCode::NOT_FOUND));
                        };
                        finish_document(bytes, media, false, private, &headers, head)
                    }),
                }));
            }
            return render_atom(feed, context, updated, tolino, single_entry)?
                .map(|bytes| page.finish(bytes, media))
                .transpose();
        }
        let model = Model {
            context,
            is_book,
            title: feed.title,
            description: feed.description,
            modified: updated,
            links: feed.links,
            navigation: feed.navigation,
            publications: feed
                .entries
                .into_iter()
                .map(|mut entry| {
                    if let Some(book) = &mut entry.book {
                        book.missing_cover = (extras.missing_cover)(&entry.uid);
                    }
                    entry
                })
                .collect(),
            total,
            page: current,
        };
        let media = if is_book {
            super::PUBLICATION
        } else {
            super::FEED
        };
        super::render(model)
            .map(|bytes| page.finish(bytes, media))
            .transpose()
    }
}

fn root(catalogue: &Catalogue, page: &Page<'_>) -> Feed {
    let title = catalogue.info["collection"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default()
        .trim();
    let mut feed = Feed::new(
        "root",
        if title.is_empty() {
            "Неизвестная коллекция"
        } else {
            title
        },
    );
    for kind in ENTITIES {
        feed.navigation
            .push(page.nav(kind.title, &format!("/{}", kind.key), &[]));
    }
    feed.navigation.push(page.nav("Жанры", "/genre", &[]));
    feed
}

fn search(catalogue: &Catalogue, page: &Page<'_>) -> Result<Feed> {
    let mut feed = Feed::new("search", "Поиск");
    let (kind, term) = if page.json && page.query.contains_key("query") {
        let kind = page.text("type");
        (
            if kind.is_empty() { "title" } else { kind },
            page.text("query"),
        )
    } else {
        (page.text("type"), page.text("term"))
    };
    let current = page.number("page");
    let size = page.page_size(PAGE_SIZE);
    let start = (current - 1).saturating_mul(size);
    let end = start.saturating_add(size);
    let genre = page.text("genre");
    match kind {
        "title" => {
            let (rows, total) =
                catalogue.opds_search_restricted(term, genre, start, size, page.restriction)?;
            page.pages(&mut feed, "page", current, total > end);
            feed.entries = rows
                .into_iter()
                .map(|row| entry(&Value::Object(row), true))
                .collect();
        }
        "" => {
            for (key, title) in [
                ("author", "Поиск авторов"),
                ("series", "Поиск серий"),
                ("title", "Поиск книг"),
            ] {
                feed.navigation
                    .push(page.nav(title, "/search", &[("type", key), ("term", term)]));
            }
            feed.navigation.push(page.nav(
                "Поиск книг в жанре",
                "/genre",
                &[("from", "search"), ("term", term)],
            ));
        }
        name => {
            if let Some(kind) = [AUTHOR, SERIES].into_iter().find(|kind| kind.key == name) {
                let Ok(query) = NameQuery::parse(term) else {
                    return Ok(feed);
                };
                let rows = catalogue.opds_names_restricted(
                    kind.field,
                    &query,
                    genre,
                    false,
                    page.restriction,
                )?;
                page.pages(&mut feed, "page", current, rows.len() > end);
                for name in rows.into_iter().skip(start).take(size) {
                    feed.navigation.push(page.nav(
                        entity_label(kind, name.label, false),
                        &format!("/{}", kind.key),
                        &[(kind.key, &name.query), ("genre", genre)],
                    ));
                }
            }
        }
    }
    Ok(feed)
}

fn author(catalogue: &Catalogue, page: &Page<'_>, name: &str) -> Result<Feed> {
    let raw = page.text("author");
    let genre = page.text("genre");
    let key = if page.json { "v2page" } else { "page" };
    let size = page.page_size(PAGE_SIZE);
    let (view, title) = match page.text("view") {
        "series" => (EntityView::Series, "Книги по сериям"),
        "books" => (EntityView::Books, "Книги по алфавиту"),
        "standalone" => (EntityView::Standalone, "Книги вне серий"),
        "recent" => (EntityView::Recent, "По дате поступления"),
        "about" => (EntityView::Menu, "Об авторе"),
        // Old bookmarks with an explicit page referred to ungrouped books.
        "" if page.query.contains_key(key) => (EntityView::Standalone, "Книги вне серий"),
        _ => (EntityView::Menu, ""),
    };
    let mut feed = Feed::new(
        "author",
        if title.is_empty() {
            name.into()
        } else {
            format!("{name} — {title}")
        },
    );
    let load = |number: usize| {
        let start = (number - 1).saturating_mul(size);
        catalogue.opds_entity_page(
            EntityRequest {
                field: Field::Author,
                name,
                genre,
                author: None,
                restriction: page.restriction,
            },
            view,
            start..start.saturating_add(size),
        )
    };
    let mut current = page.number(key);
    let mut listing = load(current)?;
    if listing.total == 0 {
        return Ok(feed);
    }
    if view == EntityView::Menu {
        let link = |title: &str, view: &str| {
            page.nav(
                title,
                "/author",
                &[("author", raw), ("genre", genre), ("view", view)],
            )
        };
        if page.text("view") == "about" {
            feed.id = "author-about".into();
            feed.navigation.push(link("К книгам автора", ""));
            return Ok(feed);
        }
        for (title, view, count) in [
            ("Книги по сериям", "series", listing.series_count),
            ("Книги по алфавиту", "books", listing.total),
            ("Книги вне серий", "standalone", listing.standalone_count),
            ("По дате поступления", "recent", listing.total),
        ] {
            if count > 0 {
                feed.navigation
                    .push(link(&format!("{title} ({count})"), view));
            }
        }
        let mut about = link("Об авторе", "about");
        about.mime = Some(ACQ_FEED.into());
        feed.navigation.push(about);
        return Ok(feed);
    }
    if page.json && current > listing.total.div_ceil(size) {
        current = listing.total.div_ceil(size);
        listing = load(current)?;
    }
    if view == EntityView::Series {
        for collection in listing.series {
            feed.navigation.push(page.nav(
                format!("Серия: {collection}"),
                "/author",
                &[("author", raw), ("series", &collection), ("genre", genre)],
            ));
        }
    } else {
        feed.entries = listing
            .books
            .into_iter()
            .map(|row| entry(&Value::Object(row), false))
            .collect();
    }
    if page.json && view != EntityView::Series {
        feed.publication_page = Some((listing.total, current));
    } else {
        page.pages(
            &mut feed,
            key,
            current,
            current.saturating_mul(size) < listing.total,
        );
    }
    Ok(feed)
}

fn entity(catalogue: &Catalogue, page: &Page<'_>, kind: Entity) -> Result<Feed> {
    let mut feed = Feed::new(kind.key, kind.title);
    let raw = page.text(kind.key);
    let genre = page.text("genre");
    let route = &format!("/{}", kind.key);
    let series = if kind.key == "author" {
        page.text("series")
    } else {
        ""
    };
    let all = !page.text("all").is_empty();
    if kind.key == "author"
        && series.is_empty()
        && let Some(name) = raw.strip_prefix('=')
    {
        return author(catalogue, page, name);
    }
    if !series.is_empty() || raw.starts_with('=') {
        let current = page.number("page");
        let range = if !page.json {
            let start = (current - 1).saturating_mul(PREVIEW_PAGE_SIZE);
            start..start.saturating_add(PREVIEW_PAGE_SIZE)
        } else {
            0..usize::MAX
        };
        let request = EntityRequest {
            field: if series.is_empty() {
                kind.field
            } else {
                Field::Series
            },
            name: if series.is_empty() { &raw[1..] } else { series },
            genre: if all { "" } else { genre },
            author: (!series.is_empty() && !all && !raw.is_empty())
                .then(|| raw.trim_start_matches('=')),
            restriction: page.restriction,
        };
        let listing = catalogue.opds_entity_page(request, EntityView::Books, range.clone())?;
        if listing.filtered_series {
            let mut args = vec![(kind.key, raw), ("all", "1")];
            if !series.is_empty() {
                args.push(("series", series));
            }
            feed.navigation
                .push(page.nav("[Все книги серии]", route, &args));
        }
        for book in listing.books {
            feed.entries.push(entry(&Value::Object(book), true));
        }
        if !page.json && listing.total > 0 {
            page.pages(&mut feed, "page", current, range.end < listing.total);
        }
        return Ok(feed);
    }
    if raw.is_empty() && genre.is_empty() {
        feed.navigation
            .push(page.nav("[Выбрать жанр]", "/genre", &[("from", kind.key)]));
    }
    let Ok(query) = NameQuery::parse(raw) else {
        return Ok(feed);
    };
    for name in
        catalogue.opds_names_restricted(kind.field, &query, genre, true, page.restriction)?
    {
        let label = if name.query == "___others" {
            kind.other.into()
        } else {
            entity_label(kind, name.label, name.grouped)
        };
        feed.navigation
            .push(page.nav(label, route, &[(kind.key, &name.query), ("genre", genre)]));
    }
    Ok(feed)
}

fn entity_label(kind: Entity, label: String, grouped: bool) -> String {
    if kind.key == "series" && !grouped {
        format!("Серия: {label}")
    } else {
        label
    }
}

fn authors(row: &Value) -> Vec<String> {
    field_text(row, "author")
        .split([':', ','])
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

fn field_text<'a>(row: &'a Value, field: &str) -> &'a str {
    row[field].as_str().unwrap_or_default()
}

fn entry(row: &Value, listing: bool) -> Entry {
    let title = field_text(row, "title");
    let title = if title.is_empty() {
        UNKNOWN_BOOK
    } else {
        title
    };
    let extension = field_text(row, "ext").to_ascii_lowercase();
    let series = field_text(row, "series");
    let position = row["serno"].as_f64().filter(|value| *value > 0.0);
    let title = if listing && !extension.is_empty() {
        let prefix = position.map_or_else(String::new, |value| format!("{value}. "));
        format!("{prefix}{title} ({extension})")
    } else {
        title.into()
    };
    let edition = (!extension.is_empty()
        && extension.bytes().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, b'-' | b'_')
        }))
    .then(|| Book {
        missing_cover: false,
        scan: if matches!(extension.as_str(), "pdf" | "djvu" | "djv" | "zip" | "rar") {
            serde::Deserialize::deserialize(row).ok()
        } else {
            None
        },
        extension,
        series: series.into(),
        position,
        published_year: publication_year(row),
    });
    let subjects = field_text(row, "genre")
        .split([':', ','])
        .filter(|code| !code.is_empty())
        .map(|code| genre_label(code).into())
        .collect();
    Entry {
        uid: field_text(row, "_uid").into(),
        title,
        authors: authors(row),
        language: field_text(row, "lang").into(),
        modified: row["date"].as_str().map(str::to_owned),
        description: None,
        subjects,
        links: Vec::new(),
        book: edition,
        progress: None,
    }
}

struct GenreGroup {
    name: &'static str,
    items: Vec<(&'static str, &'static str)>,
}

pub(crate) fn genre_label(code: &str) -> &str {
    genre_data()
        .iter()
        .flat_map(|group| &group.items)
        .find_map(|&(value, label)| (value == code).then_some(label))
        .unwrap_or(code)
}

fn genre_data() -> &'static [GenreGroup] {
    static DATA: OnceLock<Vec<GenreGroup>> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut sections: Vec<GenreGroup> = Vec::new();
        let mut by_id = HashMap::new();
        let mut other = GenreGroup {
            name: "Прочее",
            items: Vec::new(),
        };
        let mut codes = HashSet::new();
        let mut extra = false;
        for row in include_str!("../../../../server/core/genres/genresText.js")
            .lines()
            .map(str::trim)
        {
            if row.starts_with("#nonfb2") {
                extra = true;
            }
            let Some((id, text)) = row.split_once(' ') else {
                continue;
            };
            let Some((head, tail)) = id.split_once('.') else {
                continue;
            };
            if head != "0" || tail == "0" {
                continue;
            }
            let Some((key, label)) = text.split_once(';') else {
                if !extra && !tail.contains('.') && tail != "20" {
                    by_id.insert(tail, sections.len());
                    sections.push(GenreGroup {
                        name: text,
                        items: Vec::new(),
                    });
                }
                continue;
            };
            let code = key.trim();
            if !codes.insert(code) {
                continue;
            }
            let label = label.trim();
            let number = tail.split('.').next().unwrap_or_default();
            if extra || number == "20" {
                other.items.push((code, label));
            } else if let Some(&index) = by_id.get(number) {
                sections[index].items.push((code, label));
            }
        }
        sections.push(other);
        sections
    })
}

type GenreSection<'a> = (&'static str, Vec<(&'a str, &'a str)>);

fn catalogue_genres(codes: &[String]) -> Vec<GenreSection<'_>> {
    let mut remaining: HashSet<_> = codes.iter().map(String::as_str).collect();
    let mut groups = Vec::new();
    for group in genre_data() {
        let items: Vec<_> = group
            .items
            .iter()
            .copied()
            .filter(|(code, _)| remaining.remove(code))
            .collect();
        groups.push((group.name, items));
    }
    if let Some((_, items)) = groups.last_mut() {
        let mut unknown: Vec<_> = remaining.into_iter().map(|code| (code, code)).collect();
        unknown.sort_unstable();
        items.extend(unknown);
    }
    groups.retain(|(_, items)| !items.is_empty());
    groups
}

pub(crate) fn genre_tree_restricted(
    catalogue: &Catalogue,
    restriction: &GenreFilter,
) -> Result<Value> {
    let codes = catalogue.opds_genres_restricted(restriction)?;
    let (langs, exts) = catalogue.browser_facets()?;
    let tree: Vec<_> = catalogue_genres(&codes)
        .into_iter()
        .map(|(name, items)| {
            let values: Vec<_> = items
                .into_iter()
                .map(|(code, name)| json!({"value":code,"name":name}))
                .collect();
            json!({"name":name,"value":values})
        })
        .collect();
    Ok(json!({"genreTree":tree,"langList":langs,"extList":exts,"inpxHash":catalogue.inpx_hash}))
}

fn genres(catalogue: &Catalogue, page: &Page<'_>) -> Result<Feed> {
    let mut feed = Feed::new("genre", "Жанры");
    let codes = catalogue.opds_genres_restricted(page.restriction)?;
    let term = page.text("term");
    let from = match page.text("from") {
        key @ ("author" | "series" | "title") => key,
        _ => "search",
    };
    let section = page.text("section");
    for (title, items) in catalogue_genres(&codes) {
        if section.is_empty() {
            feed.navigation.push(page.nav(
                title,
                "/genre",
                &[("from", from), ("section", title), ("term", term)],
            ));
        } else if section == title {
            let all = items
                .iter()
                .map(|(code, _)| *code)
                .collect::<Vec<_>>()
                .join(",");
            let route = &format!("/{from}");
            let kind = if from == "search" { "title" } else { "" };
            for (code, name) in std::iter::once((all.as_str(), "[Весь раздел]")).chain(items)
            {
                feed.navigation.push(page.nav(
                    name,
                    route,
                    &[("genre", code), ("type", kind), ("term", term)],
                ));
            }
        }
    }
    Ok(feed)
}

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
}

fn biography_fb2(title: &str, text: &str) -> Vec<u8> {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><genre>nonf_biography</genre><author><nickname>INPX Web</nickname></author><book-title>"#,
    );
    super::xml::escape(&mut xml, &xml_text(title), false);
    xml.push_str("</book-title><lang>ru</lang></title-info></description><body><section>");
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        xml.push_str("<p>");
        super::xml::escape(&mut xml, &xml_text(line), false);
        xml.push_str("</p>");
    }
    xml.push_str("</section></body></FictionBook>");
    xml.into_bytes()
}

fn xml_link(link: Link) -> Value {
    let mut attributes = json!({"href":xml_text(&link.href)});
    for (key, value) in [
        ("rel", link.rel),
        ("type", link.mime),
        ("title", link.title),
    ] {
        if let Some(value) = value {
            attributes[key] = Value::String(xml_text(&value));
        }
    }
    json!({"*ATTRS":attributes})
}

fn render_atom(
    feed: Feed,
    context: Context,
    updated: Option<String>,
    tolino: bool,
    single_entry: bool,
) -> Result<Option<Vec<u8>>> {
    let updated = updated.as_deref().unwrap_or("1970-01-01T00:00:00Z");
    let mut entries: Vec<_> = feed.navigation.into_iter().map(|link| {
        json!({"id":xml_text(&link.href),"title":xml_text(link.title.as_deref().unwrap_or_default()),
            "updated":updated,"link":xml_link(link)})
    }).collect();
    if let Some(text) = &feed.description
        && let Some(item) = entries.first_mut()
    {
        let description = json!({"*ATTRS":{"type":"text"}, "*TEXT":xml_text(text)});
        item["summary"] = description.clone();
        item["content"] = description;
    }
    for book in feed.entries {
        let mut content: Vec<_> = book
            .description
            .into_iter()
            .map(|description| description.body)
            .collect();
        let authors: Vec<_> = book.authors.iter().map(|name| {
            json!({"name":xml_text(name),"uri":xml_text(&context.catalog("/author", Some(("author", &format!("={name}")))))})
        }).collect();
        let mut links = vec![Link::new(
            context.catalog("/book", Some(("uid", &book.uid))),
            "subsection",
            ACQ_FEED,
        )];
        links.push(Link::new(
            context.catalog("/book/entry", Some(("uid", &book.uid))),
            if single_entry { "self" } else { "alternate" },
            ATOM_ENTRY,
        ));
        let published_year = book
            .book
            .as_ref()
            .and_then(|edition| edition.published_year);
        if let Some(edition) = book.book {
            let uid = urls::component(&book.uid);
            links.extend(acquisition(&context, &uid, &edition.extension));
            if !edition.missing_cover {
                let cover = context.cover_link(&book.uid, &edition.extension);
                if context.signed_covers.is_some() {
                    links.push(Link::new(
                        cover.href.clone(),
                        "http://opds-spec.org/image/thumbnail",
                        cover.mime.as_deref().unwrap_or_default(),
                    ));
                }
                links.push(cover);
            }
            if !edition.series.is_empty() {
                let mut line = format!("Серия: {}", edition.series);
                if let Some(position) = edition.position {
                    line.push_str(&format!(" · Том {position}"));
                }
                if published_year.is_some() {
                    content.insert(0, line);
                } else {
                    content.push(line);
                }
                links.push(Link::new(
                    context.catalog("/series", Some(("series", &format!("={}", edition.series)))),
                    "collection",
                    NAV,
                ));
            }
        }
        let subjects: Vec<_> = book
            .subjects
            .iter()
            .map(|name| json!({"*ATTRS":{"label":xml_text(name),"term":xml_text(name)}}))
            .collect();
        let mut item = json!({"id":xml_text(&book.uid),"title":xml_text(&book.title),"author":authors,
            "updated":updated,"category":subjects,"link":links.into_iter().map(xml_link).collect::<Vec<_>>()});
        if !book.language.is_empty() {
            item["dc:language"] = json!(xml_text(&book.language));
        }
        if let Some(year) = published_year {
            item["dc:issued"] = json!(xml_text(&year.to_string()));
            content.insert(0, format!("Год: {year}"));
        }
        if !content.is_empty() {
            item["content"] =
                json!({"*ATTRS":{"type":"text"},"*TEXT":xml_text(&content.join("\n\n"))});
        }
        entries.push(item);
    }
    let namespaces = json!({"xmlns":"http://www.w3.org/2005/Atom","xmlns:dc":"http://purl.org/dc/terms/","xmlns:opds":"http://opds-spec.org/2010/catalog"});
    let document = if single_entry {
        let Some(mut entry) = entries.pop() else {
            return Ok(None);
        };
        entry["*ATTRS"] = namespaces;
        json!({"entry":entry})
    } else {
        json!({"feed":{"*ATTRS":namespaces,"id":feed.id,"title":xml_text(&feed.title),
            "updated":updated,"entry":entries,"link":feed.links.into_iter().map(xml_link).collect::<Vec<_>>()}})
    };
    let model = serde_json::to_vec(
        &json!({"root":context.root,"scope":context.scope,"tolino":tolino,"document":document}),
    )?;
    Ok(atom::render(&model))
}

fn gzip_xml(raw: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(raw).ok()?;
    let compressed = encoder.finish().ok()?;
    (compressed.len() < raw.len()).then_some(compressed)
}

fn finish_document(
    data: Vec<u8>,
    media: &'static str,
    json: bool,
    private: bool,
    request_headers: &HeaderMap,
    head: bool,
) -> Result<Response<Body>> {
    let (mut parts, _) = Response::builder()
        .header(header::CONTENT_TYPE, media)
        .header(header::CACHE_CONTROL, "no-store")
        .header("x-robots-tag", "noindex, nofollow")
        .body(())?
        .into_parts();
    if private {
        standalone_access::private(&mut parts.headers);
    }
    if !json {
        parts
            .headers
            .append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    let (payload, gzipped) =
        if !json && data.len() > GZIP_MIN_BYTES && crate::assets::accepts_gzip(request_headers) {
            match gzip_xml(&data) {
                Some(compressed) => (compressed, true),
                None => (data, false),
            }
        } else {
            (data, false)
        };
    let mut response = response::document(parts, payload, request_headers, head)
        .ok_or("Invalid catalogue response")?;
    if gzipped && response.status() == StatusCode::OK {
        response
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use flate2::read::GzDecoder;
    use http_body_util::BodyExt;
    use hyper::StatusCode;
    use hyper::header::{self, HeaderMap, HeaderValue};

    use super::{ATOM, finish_document};

    fn headers_with(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                header::HeaderName::from_bytes(name.as_bytes()).expect("header name"),
                HeaderValue::from_str(value).expect("header value"),
            );
        }
        map
    }

    #[tokio::test]
    async fn opds_xml_gzip_negotiation_and_threshold() {
        let large_xml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><feed>{}</feed>",
            "<entry><title>Sample Book</title></entry>".repeat(60)
        )
        .into_bytes();
        assert!(large_xml.len() > 1024);

        // Large XML with Accept-Encoding: gzip is compressed.
        let gz_headers = headers_with(&[("accept-encoding", "gzip, deflate")]);
        let gz_resp =
            finish_document(large_xml.clone(), ATOM, false, true, &gz_headers, false).unwrap();
        assert_eq!(gz_resp.status(), StatusCode::OK);
        assert_eq!(gz_resp.headers()[header::CONTENT_ENCODING], "gzip");
        let vary: Vec<_> = gz_resp
            .headers()
            .get_all(header::VARY)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        assert!(vary.iter().any(|v| v.contains("Accept-Encoding")));
        assert!(vary.iter().any(|v| v.contains("Authorization")));
        let gz_etag = gz_resp.headers()[header::ETAG].to_str().unwrap().to_owned();
        let gz_len = gz_resp.headers()[header::CONTENT_LENGTH]
            .to_str()
            .unwrap()
            .to_owned();
        let gz_body = gz_resp.into_body().collect().await.unwrap().to_bytes();
        assert!(gz_body.len() < large_xml.len());
        let mut decoded = Vec::new();
        GzDecoder::new(gz_body.as_ref())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, large_xml);

        // HEAD matches GET headers with empty body.
        let head_resp =
            finish_document(large_xml.clone(), ATOM, false, true, &gz_headers, true).unwrap();
        assert_eq!(head_resp.status(), StatusCode::OK);
        assert_eq!(head_resp.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(head_resp.headers()[header::ETAG], gz_etag.as_str());
        assert_eq!(head_resp.headers()[header::CONTENT_LENGTH], gz_len.as_str());
        assert!(
            head_resp
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .is_empty()
        );

        // Conditional If-None-Match returns 304 without Content-Encoding.
        let inm_headers = headers_with(&[("accept-encoding", "gzip"), ("if-none-match", &gz_etag)]);
        let not_mod =
            finish_document(large_xml.clone(), ATOM, false, false, &inm_headers, false).unwrap();
        assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);
        assert!(not_mod.headers().get(header::CONTENT_ENCODING).is_none());

        // gzip;q=0 returns raw XML with different ETag and Vary: Accept-Encoding.
        let q0_headers = headers_with(&[("accept-encoding", "gzip;q=0")]);
        let raw_resp =
            finish_document(large_xml.clone(), ATOM, false, false, &q0_headers, false).unwrap();
        assert_eq!(raw_resp.status(), StatusCode::OK);
        assert!(raw_resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert_ne!(raw_resp.headers()[header::ETAG].to_str().unwrap(), gz_etag);
        assert_eq!(raw_resp.headers()[header::VARY], "Accept-Encoding");
        assert_eq!(
            raw_resp
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .as_ref(),
            large_xml.as_slice()
        );

        // Small XML (<= 1024 bytes) stays uncompressed even with Accept-Encoding: gzip.
        let small_xml = b"<?xml version=\"1.0\"?><feed><title>Tiny</title></feed>".to_vec();
        let small_resp =
            finish_document(small_xml.clone(), ATOM, false, false, &gz_headers, false).unwrap();
        assert_eq!(small_resp.status(), StatusCode::OK);
        assert!(small_resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(
            small_resp
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .as_ref(),
            small_xml.as_slice()
        );

        // OPDS v2 JSON is not gzip-compressed by the XML path.
        let large_json = format!("{{\"items\":[{}]}}", "\"x\",".repeat(500)).into_bytes();
        let json_resp = finish_document(
            large_json,
            "application/opds+json; charset=utf-8",
            true,
            false,
            &gz_headers,
            false,
        )
        .unwrap();
        assert_eq!(json_resp.status(), StatusCode::OK);
        assert!(json_resp.headers().get(header::CONTENT_ENCODING).is_none());
    }
}
