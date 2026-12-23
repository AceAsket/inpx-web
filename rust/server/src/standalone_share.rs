use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use html_escape::encode_text;
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Request, Response, StatusCode};
use inpx_catalog::Result as CatalogueResult;
use inpx_catalog::genre_filter::GenreFilter;
use inpx_catalog::share_links::{ConsumeOutcome, ShareLink, ShareStore};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Value, json};

use super::State;
use crate::http::{Body, body};
use crate::standalone_download;

const SHARE_HTML_CSP: &str = concat!(
    "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; ",
    "base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
);
const RESTRICTED_BOOK_ERROR: &str = "Книга скрыта настройками фильтра жанров вашего профиля";
const SHARED_SHELF_PAGE_SIZE: usize = 100;
const RESUME_GRANT_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_RESUME_GRANTS: usize = 4096;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct ResumeKey {
    token: String,
    uid: String,
    format: String,
    client: IpAddr,
}

#[derive(Clone, Debug)]
struct ResumeGrant {
    expires: Instant,
    etag: Option<String>,
}

struct DownloadArgs {
    token: String,
    shelf_book_uid: Option<String>,
    query: String,
    conditions: HeaderMap,
    client: IpAddr,
    head: bool,
}

struct ShelfPage<'a> {
    name: &'a str,
    books: &'a [Value],
    total: usize,
    offset: usize,
    next: Option<usize>,
}

pub(super) struct Shares {
    route: String,
    store: ShareStore,
    resume_grants: Mutex<HashMap<ResumeKey, ResumeGrant>>,
}

enum ShareRoute<'a> {
    Landing(&'a str),
    BookDownload(&'a str),
    BookCover(&'a str),
    ShelfBookDownload(&'a str, String),
    ShelfBookCover(&'a str, String),
}

impl Shares {
    pub(super) fn new(data: &Path, prefix: &str) -> Self {
        let prefix = prefix.trim_end_matches('/');
        Self {
            route: format!("{prefix}/s/"),
            store: ShareStore::new(data),
            resume_grants: Mutex::new(HashMap::new()),
        }
    }

    fn has_any_resume_grant(&self, key: &ResumeKey) -> bool {
        let now = Instant::now();
        let Ok(mut grants) = self.resume_grants.lock() else {
            return false;
        };
        if let Some(grant) = grants.get(key) {
            if grant.expires > now {
                return true;
            }
            grants.remove(key);
        }
        false
    }

    fn authorize_resume_grant(&self, key: &ResumeKey, response_etag: Option<&str>) -> bool {
        let now = Instant::now();
        let Ok(mut grants) = self.resume_grants.lock() else {
            return false;
        };
        if let Some(grant) = grants.get_mut(key) {
            if grant.expires <= now {
                grants.remove(key);
                return false;
            }
            let version_matches = grant
                .etag
                .as_deref()
                .is_some_and(|saved| Some(saved) == response_etag);
            if version_matches {
                return true;
            }
        }
        false
    }

    fn record_resume_grant(&self, key: ResumeKey, etag: Option<String>) {
        let now = Instant::now();
        let Ok(mut grants) = self.resume_grants.lock() else {
            return;
        };
        if grants.len() >= MAX_RESUME_GRANTS {
            grants.retain(|_, grant| grant.expires > now);
            while grants.len() >= MAX_RESUME_GRANTS {
                let Some(oldest) = grants
                    .iter()
                    .min_by_key(|(_, grant)| grant.expires)
                    .map(|(entry, _)| entry.clone())
                else {
                    break;
                };
                grants.remove(&oldest);
            }
        }
        grants.insert(
            key,
            ResumeGrant {
                expires: now + RESUME_GRANT_TTL,
                etag,
            },
        );
    }

    pub(super) fn matches(&self, path: &str) -> bool {
        path.starts_with(&self.route)
    }

    pub(super) fn list(
        &self,
        owner: &str,
        is_admin: bool,
        include_all: bool,
        prefix: &str,
    ) -> CatalogueResult<Value> {
        let links = self.store.list(owner, is_admin, include_all)?;
        let rows: Vec<Value> = links
            .into_iter()
            .map(|link| serialize_link(&link, prefix))
            .collect();
        Ok(json!({ "links": rows }))
    }

    pub(super) fn create(
        &self,
        state: &State,
        store: &inpx_catalog::reader_state::ReaderState,
        owner: &str,
        stamp: &str,
        restriction: &GenreFilter,
        request: &Value,
    ) -> CatalogueResult<Value> {
        let kind = request["kind"].as_str().unwrap_or("book").trim();
        let target_id = request["targetId"].as_str().unwrap_or_default().trim();
        let ttl_hours = request.get("ttlHours").and_then(|value| {
            value
                .as_u64()
                .or_else(|| value.as_i64().filter(|&n| n >= 0).map(|n| n as u64))
        });
        let max_downloads = request["maxDownloads"]
            .as_u64()
            .unwrap_or_default()
            .min(u32::MAX as u64) as u32;

        let default_title = {
            let guard = state.index.catalogue.read().expect("open catalogue");
            let catalogue = guard
                .as_ref()
                .ok_or("Каталог недоступен. Перезапустите сервер.")?;
            match kind {
                "book" => {
                    let Some(row) = catalogue.browser_book(target_id)? else {
                        return Err("Книга не найдена в каталоге".into());
                    };
                    if !restriction.allows_book_value(&row) {
                        return Err(RESTRICTED_BOOK_ERROR.into());
                    }
                    row["title"].as_str().unwrap_or("Книга").trim().to_owned()
                }
                "shelf" => {
                    let name = store.shared_shelf_name(owner, stamp, target_id)?;
                    if name.is_empty() {
                        "Полка".to_owned()
                    } else {
                        name
                    }
                }
                _ => return Err("Укажите тип ссылки: book или shelf".into()),
            }
        };

        let custom_title = request["title"].as_str().unwrap_or_default().trim();
        let title = if custom_title.is_empty() {
            default_title.as_str()
        } else {
            custom_title
        };
        let link = self
            .store
            .create(owner, kind, target_id, title, ttl_hours, max_downloads)?;
        let prefix = self.route.strip_suffix("/s/").unwrap_or_default();
        Ok(json!({ "link": serialize_link(&link, prefix) }))
    }

    pub(super) fn revoke(
        &self,
        owner: &str,
        is_admin: bool,
        link_id: &str,
    ) -> CatalogueResult<Value> {
        let revoked = self.store.revoke(owner, is_admin, link_id)?;
        Ok(json!({ "revoked": revoked, "linkId": link_id.trim() }))
    }

    pub(super) async fn serve(
        &self,
        state: &Arc<State>,
        request: Request<Incoming>,
        client: IpAddr,
        head: bool,
    ) -> Response<Body> {
        let Some(route) = self.parse_route(request.uri().path()) else {
            return share_error(StatusCode::NOT_FOUND, "Ссылка не найдена", head);
        };
        let query = request.uri().query().unwrap_or_default().to_owned();
        let headers = request.headers().clone();
        match route {
            ShareRoute::Landing(token) => {
                let token = token.to_owned();
                let base_url = format!("{}{token}", self.route);
                let state = state.clone();
                let result = tokio::task::spawn_blocking(move || {
                    state
                        .share
                        .render_landing(&state, &token, &base_url, &query)
                })
                .await;
                match result {
                    Ok(Ok(html)) => share_html(StatusCode::OK, html, head),
                    Ok(Err((status, message))) => share_error(status, message, head),
                    Err(_) => share_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Не удалось открыть ссылку",
                        head,
                    ),
                }
            }
            ShareRoute::BookCover(token) => {
                self.serve_cover(state, token.to_owned(), None, headers, head)
                    .await
            }
            ShareRoute::ShelfBookCover(token, uid) => {
                self.serve_cover(state, token.to_owned(), Some(uid), headers, head)
                    .await
            }
            ShareRoute::BookDownload(token) => {
                self.serve_download(
                    state,
                    DownloadArgs {
                        token: token.to_owned(),
                        shelf_book_uid: None,
                        query,
                        conditions: headers,
                        client,
                        head,
                    },
                )
                .await
            }
            ShareRoute::ShelfBookDownload(token, uid) => {
                self.serve_download(
                    state,
                    DownloadArgs {
                        token: token.to_owned(),
                        shelf_book_uid: Some(uid),
                        query,
                        conditions: headers,
                        client,
                        head,
                    },
                )
                .await
            }
        }
    }

    fn parse_route<'a>(&self, path: &'a str) -> Option<ShareRoute<'a>> {
        let rest = path.strip_prefix(&self.route)?;
        let rest = rest.trim_end_matches('/');
        if rest.is_empty() {
            return None;
        }
        let segments: Vec<&str> = rest.split('/').collect();
        match segments.as_slice() {
            [token] => Some(ShareRoute::Landing(token)),
            [token, "download"] => Some(ShareRoute::BookDownload(token)),
            [token, "cover"] => Some(ShareRoute::BookCover(token)),
            [token, "book", encoded_uid, "download"] => {
                let uid = percent_decode_str(encoded_uid).decode_utf8().ok()?;
                Some(ShareRoute::ShelfBookDownload(token, uid.into_owned()))
            }
            [token, "book", encoded_uid, "cover"] => {
                let uid = percent_decode_str(encoded_uid).decode_utf8().ok()?;
                Some(ShareRoute::ShelfBookCover(token, uid.into_owned()))
            }
            _ => None,
        }
    }

    fn resolve_active(
        &self,
        state: &State,
        token: &str,
    ) -> Result<(ShareLink, GenreFilter), (StatusCode, &'static str)> {
        let link = self
            .store
            .resolve(token)
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Ошибка чтения ссылки"))?
            .ok_or((
                StatusCode::NOT_FOUND,
                "Ссылка не найдена или срок её действия истёк",
            ))?;
        let (restriction, _) = state
            .access
            .share_owner(&link.owner_id)
            .ok_or((StatusCode::NOT_FOUND, "Ссылка больше недействительна"))?;
        Ok((link, restriction))
    }

    fn render_landing(
        &self,
        state: &State,
        token: &str,
        base_url: &str,
        query: &str,
    ) -> Result<String, (StatusCode, &'static str)> {
        let (link, restriction) = self.resolve_active(state, token)?;
        let overrides = state.access.metadata_overrides().ok();
        let meta = overrides.as_deref();
        if link.kind == "book" {
            let mut row = {
                let guard = state.index.catalogue.read().expect("open catalogue");
                let catalogue = guard
                    .as_ref()
                    .ok_or((StatusCode::SERVICE_UNAVAILABLE, "Каталог загружается"))?;
                catalogue
                    .browser_book(&link.target_id)
                    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Ошибка каталога"))?
                    .ok_or((StatusCode::NOT_FOUND, "Книга больше недоступна в каталоге"))?
            };
            if !restriction.allows_book_value(&row) {
                return Err((StatusCode::NOT_FOUND, "Книга недоступна по этой ссылке"));
            }
            if let Some(overrides) = meta
                && let Some(map) = row.as_object_mut()
            {
                inpx_catalog::reader_state::apply_metadata_override(map, overrides);
            }
            let ext = row["ext"].as_str().unwrap_or_default();
            let formats = state.downloads.ebook_formats(ext);
            Ok(render_book_html(&link, &row, base_url, &formats))
        } else {
            let offset = url::form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == "offset")
                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let shelf = state
                .access
                .shared_shelf_page(
                    &link.owner_id,
                    &link.target_id,
                    offset,
                    SHARED_SHELF_PAGE_SIZE,
                    &state.index.catalogue,
                )
                .map_err(|_| (StatusCode::NOT_FOUND, "Полка не найдена"))?;
            let mut books: Vec<Value> = shelf["books"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|book| book["unavailable"] != true && restriction.allows_book_value(book))
                .collect();
            if let Some(overrides) = meta {
                for book in &mut books {
                    if let Some(map) = book.as_object_mut() {
                        inpx_catalog::reader_state::apply_metadata_override(map, overrides);
                    }
                }
            }
            let shelf_name = shelf["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(&link.title);
            let total = shelf["total"].as_u64().map_or(books.len(), |n| n as usize);
            let current_offset = shelf["offset"].as_u64().unwrap_or(0) as usize;
            let next = shelf["next"].as_u64().map(|n| n as usize);
            let page = ShelfPage {
                name: shelf_name,
                books: &books,
                total,
                offset: current_offset,
                next,
            };
            Ok(render_shelf_html(&link, &page, base_url))
        }
    }

    async fn serve_cover(
        &self,
        state: &Arc<State>,
        token: String,
        shelf_book_uid: Option<String>,
        conditions: HeaderMap,
        head: bool,
    ) -> Response<Body> {
        let Some(permit) = state.download_slots.take().await else {
            return share_error(StatusCode::SERVICE_UNAVAILABLE, "Сервер занят", head);
        };
        let state = state.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let (link, restriction) = state.share.resolve_active(&state, &token)?;
            let uid = resolve_target_uid(&state, &link, shelf_book_uid.as_deref())?;
            state
                .downloads
                .cover(
                    &uid,
                    inpx_catalog::legacy_library_files::CoverSize::Full,
                    &state.index.catalogue,
                    state.index.generation(),
                    &state.index.sources(),
                    &restriction,
                )
                .map_err(|status| (status, "Обложка недоступна"))
        })
        .await;
        match prepared {
            Ok(Ok(prepared)) => {
                let mut response =
                    standalone_download::respond(Ok(prepared), conditions, head).await;
                apply_share_headers(response.headers_mut());
                response
            }
            Ok(Err((status, message))) => share_error(status, message, head),
            Err(_) => share_error(StatusCode::INTERNAL_SERVER_ERROR, "Ошибка обложки", head),
        }
    }

    async fn serve_download(&self, state: &Arc<State>, args: DownloadArgs) -> Response<Body> {
        let DownloadArgs {
            token,
            shelf_book_uid,
            query,
            conditions,
            client,
            head,
        } = args;
        let Some(permit) = state.download_slots.try_take() else {
            return share_error(StatusCode::SERVICE_UNAVAILABLE, "Сервер занят", head);
        };
        let requested_format = url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "format")
            .map(|(_, value)| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty());
        let gzip = standalone_download::accepts_gzip(&conditions);
        let range_continuation = is_range_continuation(&conditions);
        let prepare_state = state.clone();
        let prepare_token = token.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let (link, restriction) = prepare_state
                .share
                .resolve_active(&prepare_state, &prepare_token)?;
            let uid = resolve_target_uid(&prepare_state, &link, shelf_book_uid.as_deref())?;
            let grant_key = ResumeKey {
                token: prepare_token.clone(),
                uid: uid.clone(),
                format: requested_format.clone().unwrap_or_default(),
                client,
            };
            let exhausted = link.max_downloads > 0 && link.download_count >= link.max_downloads;
            let may_resume =
                !head && range_continuation && prepare_state.share.has_any_resume_grant(&grant_key);
            if exhausted && !may_resume {
                return Err((StatusCode::GONE, "Лимит скачиваний по этой ссылке исчерпан"));
            }
            let request = prepare_state
                .downloads
                .direct_by_uid_request(uid, requested_format.as_deref(), gzip)
                .map_err(|status| (status, "Неподдерживаемый формат скачивания"))?;
            let prepared = prepare_state
                .downloads
                .prepare(
                    request,
                    &prepare_state.index.catalogue,
                    &prepare_state.index.sources(),
                    None,
                    &restriction,
                    None,
                )
                .map_err(|status| (status, "Книга недоступна для скачивания"))?;
            Ok((prepared, grant_key, exhausted))
        })
        .await;
        let _permit = permit;
        let (prepared, grant_key, exhausted) = match prepared {
            Ok(Ok(ready)) => ready,
            Ok(Err((status, message))) => return share_error(status, message, head),
            Err(_) => {
                return share_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Не удалось подготовить скачивание",
                    head,
                );
            }
        };
        let mut response = standalone_download::respond(Ok(prepared), conditions, head).await;
        if !head {
            let status = response.status();
            let response_etag = response
                .headers()
                .get(header::ETAG)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let authorized_resume = range_continuation
                && status == StatusCode::PARTIAL_CONTENT
                && response
                    .headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.strip_prefix("bytes "))
                    .and_then(|range| range.split_once('-'))
                    .and_then(|(start, _)| start.parse::<u64>().ok())
                    .is_some_and(|start| start > 0)
                && state
                    .share
                    .authorize_resume_grant(&grant_key, response_etag.as_deref());
            if !authorized_resume && matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT)
            {
                let consume_state = state.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    consume_state.share.store.consume_download(&token).ok()
                })
                .await;
                match outcome {
                    Ok(Some(ConsumeOutcome::Allowed(_))) => {
                        state.share.record_resume_grant(grant_key, response_etag);
                    }
                    Ok(Some(ConsumeOutcome::LimitReached)) => {
                        return share_error(
                            StatusCode::GONE,
                            "Лимит скачиваний по этой ссылке исчерпан",
                            head,
                        );
                    }
                    Ok(Some(ConsumeOutcome::Missing)) => {
                        return share_error(
                            StatusCode::NOT_FOUND,
                            "Ссылка больше недействительна",
                            head,
                        );
                    }
                    _ => {
                        return share_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Не удалось обновить счётчик скачиваний",
                            head,
                        );
                    }
                }
            } else if !authorized_resume && exhausted {
                return share_error(
                    StatusCode::GONE,
                    "Лимит скачиваний по этой ссылке исчерпан",
                    head,
                );
            }
        }
        apply_share_headers(response.headers_mut());
        response
    }
}

fn resolve_target_uid(
    state: &State,
    link: &ShareLink,
    shelf_book_uid: Option<&str>,
) -> Result<String, (StatusCode, &'static str)> {
    match (link.kind.as_str(), shelf_book_uid) {
        ("book", None) => Ok(link.target_id.clone()),
        ("shelf", Some(uid)) => {
            let allowed = state
                .access
                .shared_shelf_contains(&link.owner_id, &link.target_id, uid, &state.index.catalogue)
                .map_err(|_| (StatusCode::NOT_FOUND, "Полка не найдена"))?;
            if allowed {
                Ok(uid.to_owned())
            } else {
                Err((StatusCode::NOT_FOUND, "Книга не найдена на этой полке"))
            }
        }
        _ => Err((StatusCode::NOT_FOUND, "Ресурс не найден")),
    }
}

fn is_range_continuation(headers: &HeaderMap) -> bool {
    headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .and_then(|range| {
            let (unit, spec) = range.split_once('=')?;
            unit.eq_ignore_ascii_case("bytes").then_some(spec.trim())
        })
        .filter(|spec| !spec.contains(',') && headers.get_all(header::RANGE).iter().count() == 1)
        .and_then(|first| first.trim().split_once('-'))
        .and_then(|(start, _)| start.trim().parse::<u64>().ok())
        .is_some_and(|start| start > 0)
}

#[test]
fn only_single_positive_ranges_can_resume() {
    let mut headers = HeaderMap::new();
    for (range, expected) in [
        ("bytes=12-", true),
        ("bytes=0-", false),
        ("bytes=-12", false),
        ("bytes=12-20,30-40", false),
    ] {
        headers.insert(header::RANGE, range.parse().unwrap());
        assert_eq!(is_range_continuation(&headers), expected);
    }
    headers.append(header::RANGE, "bytes=42-".parse().unwrap());
    assert!(!is_range_continuation(&headers));
}

fn serialize_link(link: &ShareLink, prefix: &str) -> Value {
    let prefix = prefix.trim_end_matches('/');
    let mut value = serde_json::to_value(link).expect("share link serializes");
    value["url"] = format!("{prefix}/s/{}", link.token).into();
    value
}

fn apply_share_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex, nofollow"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
}

fn share_html(status: StatusCode, html: String, head: bool) -> Response<Body> {
    let bytes = html.into_bytes();
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::CONTENT_SECURITY_POLICY, SHARE_HTML_CSP)
        .body(body(if head {
            Bytes::new()
        } else {
            Bytes::from(bytes)
        }))
        .expect("share html response");
    apply_share_headers(response.headers_mut());
    response
}

fn share_error(status: StatusCode, message: &str, head: bool) -> Response<Body> {
    let safe_msg = encode_text(message);
    let html = format!(
        "<!doctype html><html lang=\"ru\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"robots\" content=\"noindex,nofollow\"><title>{safe_msg}</title>\
<style>{SHARE_CSS}</style></head><body><main class=\"card center\">\
<h1>{}</h1><p class=\"muted\">{safe_msg}</p></main></body></html>",
        status.as_u16()
    );
    share_html(status, html, head)
}

fn format_size(size: u64) -> String {
    if size == 0 {
        return String::new();
    }
    if size < 1024 {
        return format!("{size} Б");
    }
    if size < 1024 * 1024 {
        return format!("{:.1} КБ", size as f64 / 1024.0);
    }
    format!("{:.2} МБ", size as f64 / (1024.0 * 1024.0))
}

fn format_authors(raw: &str) -> String {
    raw.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn render_limits_badge(link: &ShareLink) -> String {
    let mut parts = Vec::new();
    if let Some(expires) = &link.expires_at {
        let short = expires.get(..16).unwrap_or(expires).replace('T', " ");
        parts.push(format!("Действует до {} UTC", encode_text(&short)));
    }
    if link.max_downloads > 0 {
        let remaining = link.max_downloads.saturating_sub(link.download_count);
        parts.push(format!(
            "Осталось скачиваний: {remaining} из {}",
            link.max_downloads
        ));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("<div class=\"limits\">{}</div>", parts.join(" · "))
    }
}

fn render_book_html(link: &ShareLink, row: &Value, base_url: &str, formats: &[&str]) -> String {
    let title = row["title"].as_str().unwrap_or(&link.title);
    let author = format_authors(row["author"].as_str().unwrap_or_default());
    let series = row["series"].as_str().unwrap_or_default().trim();
    let serno = row["serno"]
        .as_u64()
        .filter(|&n| n > 0)
        .map(|n| n.to_string())
        .or_else(|| {
            row["serno"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "0")
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let ext = row["ext"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let size = format_size(row["size"].as_u64().unwrap_or_default());
    let lang = row["lang"].as_str().unwrap_or_default().trim();
    let exhausted = link.max_downloads > 0 && link.download_count >= link.max_downloads;

    let mut meta_items = Vec::new();
    if !series.is_empty() {
        let label = if serno.is_empty() {
            encode_text(series).into_owned()
        } else {
            format!("{} №{}", encode_text(series), encode_text(&serno))
        };
        meta_items.push(format!("<span class=\"chip\">{label}</span>"));
    }
    if !ext.is_empty() {
        meta_items.push(format!("<span class=\"chip\">{}</span>", encode_text(&ext)));
    }
    if !size.is_empty() {
        meta_items.push(format!(
            "<span class=\"chip\">{}</span>",
            encode_text(&size)
        ));
    }
    if !lang.is_empty() {
        meta_items.push(format!("<span class=\"chip\">{}</span>", encode_text(lang)));
    }

    let safe_base = encode_text(base_url);
    let actions = if exhausted {
        "<p class=\"warn\">Лимит скачиваний по этой ссылке исчерпан.</p>".to_owned()
    } else {
        let mut buttons = format!(
            "<a class=\"btn primary\" href=\"{safe_base}/download\">Скачать{}</a>",
            if ext.is_empty() {
                String::new()
            } else {
                format!(" ({})", encode_text(&ext))
            }
        );
        for fmt in formats {
            let safe_fmt = encode_text(fmt);
            buttons.push_str(&format!(
                "<a class=\"btn\" href=\"{safe_base}/download?format={safe_fmt}\">{}</a>",
                encode_text(&fmt.to_ascii_uppercase())
            ));
        }
        format!("<div class=\"actions\">{buttons}</div>")
    };

    let safe_title = encode_text(title);
    let safe_author = encode_text(&author);
    let limits = render_limits_badge(link);

    format!(
        "<!doctype html><html lang=\"ru\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"robots\" content=\"noindex,nofollow\">\
<title>{safe_title} — Общая ссылка</title><style>{SHARE_CSS}</style></head>\
<body><main class=\"card\"><div class=\"book-hero\">\
<img class=\"cover\" src=\"{safe_base}/cover\" alt=\"\">\
<div class=\"book-body\">\
<div class=\"eyebrow\">Общая ссылка на книгу</div>\
<h1>{safe_title}</h1>\
{}\
<div class=\"chips\">{}</div>\
{actions}{limits}\
</div></div></main></body></html>",
        if safe_author.is_empty() {
            String::new()
        } else {
            format!("<div class=\"author\">{safe_author}</div>")
        },
        meta_items.join("")
    )
}

fn render_shelf_html(link: &ShareLink, page: &ShelfPage<'_>, base_url: &str) -> String {
    let safe_shelf = encode_text(page.name);
    let safe_base = encode_text(base_url);
    let exhausted = link.max_downloads > 0 && link.download_count >= link.max_downloads;
    let limits = render_limits_badge(link);

    let mut rows = String::new();
    for book in page.books {
        let uid = book["_uid"].as_str().unwrap_or_default();
        if uid.is_empty() {
            continue;
        }
        let encoded_uid = utf8_percent_encode(uid, NON_ALPHANUMERIC).to_string();
        let title = encode_text(book["title"].as_str().unwrap_or("Без названия"));
        let raw_author = format_authors(book["author"].as_str().unwrap_or_default());
        let author = encode_text(&raw_author);
        let raw_ext = book["ext"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_ascii_uppercase();
        let ext = encode_text(&raw_ext);
        let raw_size = format_size(book["size"].as_u64().unwrap_or_default());
        let size = encode_text(&raw_size);
        let action = if exhausted {
            "<span class=\"muted\">Лимит исчерпан</span>".to_owned()
        } else {
            format!(
                "<a class=\"btn primary small\" href=\"{safe_base}/book/{encoded_uid}/download\">\
Скачать</a>"
            )
        };
        rows.push_str(&format!(
            "<li class=\"shelf-item\">\
<img class=\"thumb\" src=\"{safe_base}/book/{encoded_uid}/cover\" alt=\"\" loading=\"lazy\">\
<div class=\"shelf-meta\">\
<div class=\"item-title\">{title}</div>\
<div class=\"item-sub\">{author}{}{}</div>\
</div>\
<div class=\"shelf-action\">{action}</div>\
</li>",
            if ext.is_empty() {
                String::new()
            } else {
                format!(" · {ext}")
            },
            if size.is_empty() {
                String::new()
            } else {
                format!(" · {size}")
            }
        ));
    }
    if rows.is_empty() {
        rows.push_str("<li class=\"muted\">На полке пока нет доступных книг.</li>");
    }

    let pager = if page.offset > 0 || page.next.is_some() {
        let prev_btn = if page.offset > 0 {
            let prev = page.offset.saturating_sub(SHARED_SHELF_PAGE_SIZE);
            let href = if prev == 0 {
                safe_base.as_ref().to_owned()
            } else {
                format!("{safe_base}?offset={prev}")
            };
            format!("<a class=\"btn small\" href=\"{href}\">← Назад</a>")
        } else {
            "<span></span>".to_owned()
        };
        let range_label = if page.books.is_empty() {
            String::new()
        } else {
            format!(
                "<span class=\"muted\">{}–{} из {}</span>",
                page.offset + 1,
                page.offset + page.books.len(),
                page.total
            )
        };
        let next_btn = if let Some(next) = page.next {
            format!("<a class=\"btn small\" href=\"{safe_base}?offset={next}\">Далее →</a>")
        } else {
            "<span></span>".to_owned()
        };
        format!("<nav class=\"pager\">{prev_btn}{range_label}{next_btn}</nav>")
    } else {
        String::new()
    };

    format!(
        "<!doctype html><html lang=\"ru\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"robots\" content=\"noindex,nofollow\">\
<title>{safe_shelf} — Общая полка</title><style>{SHARE_CSS}</style></head>\
<body><main class=\"card\">\
<div class=\"eyebrow\">Общая полка · книг: {}</div>\
<h1>{safe_shelf}</h1>\
{limits}\
<ul class=\"shelf-list\">{rows}</ul>\
{pager}\
</main></body></html>",
        page.total
    )
}

const SHARE_CSS: &str = concat!(
    ":root{--bg:#f4f5f7;--card:#ffffff;--text:#1b1f24;--muted:#5b6472;",
    "--border:rgba(27,31,36,.12);--accent:#1976d2;--chip:rgba(27,31,36,.06)}",
    "@media(prefers-color-scheme:dark){:root{--bg:#121417;--card:#1c2026;",
    "--text:#e8edf2;--muted:#9aa5b1;--border:rgba(255,255,255,.12);",
    "--accent:#4da3ff;--chip:rgba(255,255,255,.08)}}",
    "*{box-sizing:border-box}body{margin:0;padding:24px 16px;background:var(--bg);",
    "color:var(--text);font:15px/1.5 -apple-system,BlinkMacSystemFont,",
    "'Segoe UI',Roboto,sans-serif}",
    ".card{max-width:780px;margin:0 auto;padding:24px;background:var(--card);",
    "border:1px solid var(--border);border-radius:16px}",
    ".center{text-align:center}.eyebrow{font-size:12px;text-transform:uppercase;",
    "letter-spacing:.06em;color:var(--muted);margin-bottom:6px}",
    "h1{margin:0 0 8px;font-size:24px;line-height:1.25}.author{font-size:16px;",
    "color:var(--muted);margin-bottom:12px}.muted{color:var(--muted)}",
    ".book-hero{display:flex;gap:24px;align-items:flex-start;flex-wrap:wrap}",
    ".cover{width:170px;min-height:220px;max-height:260px;object-fit:cover;",
    "border-radius:10px;background:var(--chip);border:1px solid var(--border)}",
    ".book-body{flex:1;min-width:220px}.chips{display:flex;flex-wrap:wrap;gap:8px;margin:12px 0}",
    ".chip{font-size:12px;padding:3px 9px;border-radius:999px;background:var(--chip)}",
    ".actions{display:flex;flex-wrap:wrap;gap:10px;margin-top:16px}",
    ".btn{display:inline-flex;align-items:center;justify-content:center;padding:10px 16px;",
    "border-radius:10px;text-decoration:none;font-weight:600;color:var(--text);",
    "border:1px solid var(--border);background:var(--chip)}",
    ".btn.primary{background:var(--accent);color:#fff;border-color:transparent}",
    ".btn.small{padding:7px 12px;font-size:13px}.limits{margin-top:14px;font-size:12px;",
    "color:var(--muted)}.warn{color:#d32f2f;font-weight:600;margin-top:14px}",
    ".shelf-list{list-style:none;margin:18px 0 0;padding:0;display:flex;",
    "flex-direction:column;gap:10px}",
    ".shelf-item{display:flex;align-items:center;gap:12px;padding:10px;",
    "border:1px solid var(--border);border-radius:12px}",
    ".thumb{width:44px;height:62px;object-fit:cover;border-radius:6px;",
    "background:var(--chip);flex-shrink:0}",
    ".shelf-meta{flex:1;min-width:0}.item-title{font-weight:600;overflow:hidden;",
    "text-overflow:ellipsis;white-space:nowrap}.item-sub{font-size:13px;color:var(--muted);",
    "overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.shelf-action{flex-shrink:0}",
    ".pager{display:flex;align-items:center;justify-content:space-between;gap:12px;",
    "margin-top:16px;flex-wrap:wrap}"
);
