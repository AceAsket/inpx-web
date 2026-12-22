use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http_body_util::BodyExt;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Request, Response, StatusCode, body::Incoming};
use inpx_catalog::Result;
use inpx_catalog::book_batch::{self, Batch, BatchLimits};
use inpx_catalog::genre_filter::{GenreFilter, RESTRICTED_BOOK_ERROR};
use serde_json::{Value, json};

use super::{State, delivery::Queue};
use crate::http::{Body, error};
use crate::request_access::Admission;
use crate::standalone_access::BrowserProfileRequest;
use crate::standalone_download::{self, Prepared, load_row};
use std::io::{BufWriter, Write};

const LIFE: Duration = Duration::from_secs(15 * 60);
const FULL: &str = "Кэш пакетных ZIP заполнен. Повторите через 15 минут.";

pub(super) struct Downloads {
    root: String,
    directory: PathBuf,
    tickets: Mutex<HashMap<String, Arc<Ticket>>>,
    queue: Queue,
}

struct Ticket {
    entries: Vec<(String, String)>,
    inpx: bool,
    workspace: Option<tempfile::TempDir>,
    owner: String,
    path: PathBuf,
    bytes: u64,
    expires: Instant,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let path = std::mem::take(&mut self.path);
        let workspace = self.workspace.take();
        if path.as_os_str().is_empty() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || {
                let _ = std::fs::remove_file(path);
                drop(workspace);
            });
        } else {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Downloads {
    pub(super) fn new(data: &Path, book_root: &str) -> Self {
        let directory = data.join("batch-downloads");
        if inpx_catalog::scratch::custom().is_none()
            && let Ok(entries) = std::fs::read_dir(&directory)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("batch-") && name.ends_with(".zip"))
                {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        Self {
            root: format!("{book_root}/batch/"),
            directory,
            tickets: Mutex::new(HashMap::new()),
            queue: Queue::new(1, 4, "batch-download", "Подготовка пакетного ZIP"),
        }
    }

    pub(super) fn matches(&self, path: &str) -> bool {
        path.starts_with(&self.root)
    }

    pub(super) fn tasks(&self, owner: &str, admin: bool) -> Vec<Value> {
        self.queue.tasks(owner, admin)
    }

    pub(super) fn prepare(
        &self,
        state: &State,
        profile: BrowserProfileRequest<'_>,
        selection: &Value,
        notify: &dyn Fn(usize, usize),
    ) -> Result<Value> {
        let owner = state
            .access
            .with_profile(profile, |_, owner, _| Ok(owner.into()))?;
        let owner = owner.as_str().ok_or("need_profile_login")?;
        let task = self.queue.enter(owner)?;
        let limits = if state.resources.policy().selected.id == "unlimited" {
            BatchLimits::UNLIMITED
        } else {
            BatchLimits::STANDARD
        };
        let restriction = state.access.profile_genre_filter(owner);
        let uids = select(state, profile, selection, limits, &restriction)?;
        let output_budget = {
            let mut tickets = self.tickets.lock().expect("batch tickets");
            prune(&mut tickets);
            let retained: u64 = tickets.values().map(|ticket| ticket.bytes).sum();
            if tickets.len() >= 256 || retained >= limits.output_bytes {
                return Err(FULL.into());
            }
            limits.output_bytes - retained
        };
        // The configured parent can be shared. Remove only our own ticket directory.
        let workspace = inpx_catalog::scratch::custom()
            .map(|dir| inpx_catalog::scratch::workspace(".batch-", dir))
            .transpose()?;
        let directory = workspace
            .as_ref()
            .map_or(self.directory.as_path(), |t| t.path());
        std::fs::create_dir_all(directory)?;
        let token = super::delivery::random_id()?;
        let path = directory.join(format!("batch-{token}.zip"));
        let inpx = selection["inpx"] == true;
        let staging = inpx.then(|| tempfile::tempdir_in(directory)).transpose()?;
        let mut lines = staging
            .as_ref()
            .map(|dir| std::fs::File::create_new(dir.path().join("books.inp")).map(BufWriter::new))
            .transpose()?;
        let inner = staging
            .as_ref()
            .map_or_else(|| path.clone(), |dir| dir.path().join("books.zip"));
        let mut archive = Batch::open(inner, limits, output_budget)?;
        let mut index_bytes = 0u64;
        let mut names = HashSet::new();
        let mut entries = Vec::new();
        task.progress("Подготовка ZIP", 0, uids.len());
        notify(0, uids.len());
        for (index, uid) in uids.iter().enumerate() {
            let mut add = || -> Result<()> {
                let row =
                    load_row(&state.index.catalogue, uid)?.ok_or("Книга не найдена в каталоге")?;
                let book: inpx_catalog::book_delivery::Book = serde_json::from_value(row.clone())?;
                if !restriction.allows_book_genres(&book.genre) {
                    return Err(RESTRICTED_BOOK_ERROR.into());
                }
                entries.push((uid.clone(), format!("{}.zip", book.ext)));
                let file = state
                    .downloads
                    .raw_book(&book, &state.index.sources())
                    .map_err(super::delivery::book_error)?;
                if let Some(lines) = &mut lines {
                    let stem = (index + 1).to_string();
                    let name = format!(
                        "{stem}.{}",
                        book.extension().ok_or("Неверный формат книги")?
                    );
                    let line = book_batch::shelf_line(&row, &stem, file.metadata()?.len())?;
                    index_bytes += line.len() as u64;
                    if index_bytes > 512 << 20 {
                        return Err("Индекс полки превышает 512 МиБ".into());
                    }
                    archive.add_file(&file, name)?;
                    lines.write_all(line.as_bytes())?;
                    return Ok(());
                }
                let name =
                    book_batch::entry_name(&book, &state.downloads.template(), index, &mut names)?;
                archive.add_file(&file, name)
            };
            if let Err(error) = add() {
                return Ok(
                    json!({"error":format!("Книга {} из {}: {error}",index+1,uids.len()),
                    "bookUid":uid,"bookIndex":index,"count":uids.len()}),
                );
            }
            task.progress("Подготовка ZIP", index + 1, uids.len());
            notify(index + 1, uids.len());
        }
        let bytes = if let (Some(dir), Some(mut lines)) = (&staging, lines) {
            lines.flush()?;
            drop(lines);
            archive.finish_shelf(path.clone(), &dir.path().join("books.inp"), output_budget)?
        } else {
            archive.finish()?
        };
        let ticket = Arc::new(Ticket {
            entries,
            inpx,
            workspace,
            owner: owner.into(),
            path,
            bytes,
            expires: Instant::now() + LIFE,
        });
        self.tickets
            .lock()
            .expect("batch tickets")
            .insert(token.clone(), ticket);
        let url = format!("{}{token}", self.root);
        if let Some(series) = selection["series"].as_str().filter(|s| !s.is_empty())
            && let Ok(id) = super::delivery::random_id()
        {
            state.record_notice(owner,json!({"id":format!("archive:{id}"),"kind":"archive",
                "title":"Архив серии готов","body":series,"series":series,"url":url,"expires":inpx_catalog::access_runtime::now_ms() + 900000}));
        }
        Ok(json!({"url":url,"count":uids.len()}))
    }

    pub(super) async fn serve(
        &self,
        state: &Arc<State>,
        request: Request<Incoming>,
        admission: Admission,
    ) -> Response<Body> {
        let head = request.method() == hyper::Method::HEAD;
        let token = request
            .uri()
            .path()
            .strip_prefix(&self.root)
            .unwrap_or_default();
        let ticket = self
            .tickets
            .lock()
            .expect("batch tickets")
            .get(token)
            .filter(|ticket| ticket.expires > Instant::now())
            .cloned();
        let Some(ticket) = ticket else {
            return error(StatusCode::NOT_FOUND);
        };
        let conditions = request.headers().clone();
        let server = state.clone();
        let expected_owner = ticket.owner.clone();
        let grant = tokio::task::spawn_blocking(move || {
            let grant = server.access.check(
                &request,
                &admission,
                inpx_catalog::opds_access::Resource::Download,
            )?;
            if server.access.library.protected()
                && !grant.authenticated
                && !server
                    .access
                    .http_library_allowed(request.headers(), admission.cookie_port)
            {
                return Err(crate::standalone_access::Rejection::Unauthorized);
            }
            Ok::<_, crate::standalone_access::Rejection>(server.access.download_profile(
                request.headers(),
                admission.cookie_port,
                &grant,
            ))
        })
        .await;
        match grant {
            Ok(Ok(Some(owner))) if owner == expected_owner => {}
            Ok(Ok(None)) if expected_owner == "default" => {}
            Ok(Ok(_)) => return error(StatusCode::FORBIDDEN),
            Ok(Err(rejected)) => return rejected.response(),
            Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR),
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/zip"),
        );
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static(if ticket.inpx {
                "attachment; filename=\"shelf.inpx.zip\""
            } else {
                "attachment; filename=\"books.zip\""
            }),
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        let prepared = Prepared::File {
            path: ticket.path.clone(),
            headers,
            receipt: None,
        };
        let mut response = standalone_download::respond(Ok(prepared), conditions, head).await;
        if !head {
            response = super::metrics::track_downloads(
                response,
                state,
                Some(expected_owner),
                "archive",
                ticket.entries.clone(),
            );
        }
        response.map(|body| {
            body.map_frame(move |frame| {
                let _lease = &ticket;
                frame
            })
            .boxed_unsync()
        })
    }

    pub(super) fn cleanup(&self) {
        prune(&mut self.tickets.lock().expect("batch tickets"));
    }
}

fn prune(tickets: &mut HashMap<String, Arc<Ticket>>) {
    let now = Instant::now();
    tickets.retain(|_, ticket| ticket.expires > now || Arc::strong_count(ticket) > 1);
}

fn select(
    state: &State,
    profile: BrowserProfileRequest<'_>,
    selection: &Value,
    limits: BatchLimits,
    restriction: &GenreFilter,
) -> Result<Vec<String>> {
    let list = selection["listId"].as_str().unwrap_or_default().trim();
    let series = selection["series"].as_str().unwrap_or_default();
    let values = state.access.with_profile(profile, |store, owner, stamp| {
        if list.is_empty() {
            return Ok(selection["bookUids"].clone());
        }
        let catalogue = state.index.catalogue.read().expect("open catalogue");
        let catalogue = catalogue
            .as_ref()
            .ok_or("Каталог недоступен. Перезапустите сервер.")?;
        store.batch_shelf(owner, stamp, list, catalogue)
    })?;
    let values = if list.is_empty() && !series.is_empty() {
        let catalogue = state.index.catalogue.read().expect("open catalogue");
        let catalogue = catalogue
            .as_ref()
            .ok_or("Каталог недоступен. Перезапустите сервер.")?;
        json!(catalogue.batch_series_restricted(series, restriction)?)
    } else {
        values
    };
    let values = values
        .as_array()
        .filter(|uids| !uids.is_empty())
        .ok_or("Выберите хотя бы одну книгу")?;
    if values.len() > limits.books {
        return Err(format!("В одном ZIP может быть не больше {} книг", limits.books).into());
    }
    let mut unique = HashSet::new();
    let mut uids = Vec::with_capacity(values.len());
    for value in values {
        let uid = value
            .as_str()
            .map(str::trim)
            .filter(|uid| !uid.is_empty() && uid.encode_utf16().count() <= 512)
            .ok_or("Некорректный идентификатор книги")?;
        if unique.insert(uid) {
            uids.push(uid.to_owned());
        }
    }
    Ok(uids)
}
