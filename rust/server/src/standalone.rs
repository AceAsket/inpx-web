use std::collections::HashMap;
use std::convert::Infallible;
use std::ffi::OsString;
use std::fs::File;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hyper::body::{Bytes, Incoming};
use hyper::header;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use inpx_catalog::book_preview::{OpdsPreview, PagePreviewLimits};
use inpx_catalog::opds_access::Resource;
use inpx_catalog::standalone_catalogue::CatalogueFiles;
use inpx_catalog::{Result, profile_bootstrap, web_app};
use inpx_catalog::{book_conversion::Conversion, configuration};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

use crate::assets::{self, Assets};
use crate::http::{Body, body, error};
use crate::request_access::{self, Admission, Decision, Protocol, ServiceRoute};
use crate::standalone_access::{self, Access, Rejection};
use crate::standalone_download::{self, Downloads};

#[path = "standalone_admin_cache.rs"]
mod admin_cache;
#[path = "standalone_app_connection.rs"]
mod app_connection;
#[path = "standalone_backup.rs"]
mod backup;
#[path = "standalone_batch.rs"]
mod batch;
#[path = "standalone_delivery.rs"]
mod delivery;
#[path = "standalone_diagnostics.rs"]
mod diagnostics;
#[path = "standalone_discovery.rs"]
mod discovery;
#[path = "standalone_ebook.rs"]
mod ebook;
#[path = "standalone_events.rs"]
mod events;
#[path = "standalone_exchange.rs"]
mod exchange;
#[path = "standalone_index.rs"]
mod index;
#[path = "standalone_isbn.rs"]
mod isbn;
#[path = "standalone_kosync.rs"]
mod kosync;
#[path = "standalone_legacy_http.rs"]
mod legacy_http;
#[path = "standalone_logging.rs"]
pub(crate) mod logging;
#[path = "standalone_metadata.rs"]
pub(crate) mod metadata;
#[path = "standalone_metrics.rs"]
pub(crate) mod metrics;
#[path = "standalone_net.rs"]
pub(crate) mod net;
#[path = "standalone_notifications.rs"]
mod notifications;
#[path = "standalone_portable.rs"]
mod portable;
#[path = "standalone_profile_http.rs"]
mod profile_http;
#[path = "standalone_reader_http.rs"]
mod reader_http;
#[path = "standalone_remote.rs"]
pub(crate) mod remote;
#[path = "standalone_resources.rs"]
pub(crate) mod resources;
#[path = "standalone_reviews.rs"]
mod reviews;
#[path = "standalone_runtime.rs"]
mod runtime;
#[path = "standalone_settings.rs"]
mod settings;
#[path = "standalone_share.rs"]
mod share;
#[path = "standalone_smtp.rs"]
mod smtp;
#[path = "standalone_socket.rs"]
mod socket;
#[path = "standalone_speech.rs"]
mod speech;
#[path = "standalone_startup.rs"]
mod startup;
#[path = "standalone_storage.rs"]
mod storage;
#[path = "standalone_tasks.rs"]
mod tasks;
#[path = "standalone_telegram.rs"]
mod telegram;
#[path = "standalone_upload.rs"]
mod upload;

const VERSION: &str = env!("INPX_RELEASE_VERSION");
const NAME: &str = "inpx-web";

struct State {
    started: Instant,
    resources: Arc<resources::Budget>,
    index: index::Index,
    settings: settings::Settings,
    admin_cache: admin_cache::Cache,
    diagnostics: diagnostics::Diagnostics,
    backups: backup::Backups,
    upload: upload::Uploads,
    share: share::Shares,
    assets: Assets,
    legacy: legacy_http::Routes,
    opds_slots: Arc<Semaphore>,
    opds_list_workers: Arc<Semaphore>,
    access: Access,
    socket: socket::Socket,
    events: events::Events,
    ebook: ebook::Ebook,
    speech: Arc<speech::Speech>,
    delivery: delivery::Delivery,
    batch: batch::Downloads,
    downloads: Downloads,
    download_slots: Arc<resources::AdmissionSlots>,
    kosync: kosync::Routes,
    request_access: Arc<request_access::Live>,
    metadata: metadata::Routes,
    exchange: exchange::Exchange,
    isbn_worker_capacity: usize,
    metrics: metrics::Monitor,
    latest_release: std::sync::RwLock<String>,
    launch: Value,
    lease_lost: tokio::sync::watch::Sender<Option<String>>,
}

#[derive(Default)]
pub(crate) struct Args {
    help: bool,
    version: bool,
    reset: bool,
    reset_admin_network: bool,
    recreate: bool,
    portable: bool,
    values: HashMap<String, String>,
}

impl Args {
    fn parse(args: &[OsString]) -> Result<Self> {
        let mut parsed = Self::default();
        let mut args = args.iter();
        while let Some(argument) = args.next() {
            let argument = argument.to_str().ok_or("Invalid command-line argument")?;
            let (flag, value) = argument
                .split_once('=')
                .map_or((argument, None), |(flag, value)| (flag, Some(value)));
            match flag {
                "--help" | "-h" if value.is_none() => parsed.help = true,
                "--version" | "-v" if value.is_none() => parsed.version = true,
                "--reset-admin-password" if value.is_none() => parsed.reset = true,
                "--reset-admin-network" if value.is_none() => parsed.reset_admin_network = true,
                "--recreate" if value.is_none() => parsed.recreate = true,
                "--portable" if value.is_none() => parsed.portable = true,
                // Accepted for CLI compatibility; Rust evaluates JS record predicates in a sandboxed QuickJS runtime without host access.
                "--unsafe-filter" if value.is_none() => {}
                "--host" | "--port" | "--config" | "--data-dir" | "--app-dir" | "--temp-dir"
                | "--lib-dir" | "--inpx" | "--library-sources" | "--admin-login"
                | "--admin-password" | "--web-bundle" | "--log-level" => {
                    let value = value
                        .or_else(|| {
                            args.next()
                                .and_then(|value| value.to_str())
                                .filter(|value| !value.starts_with("--"))
                        })
                        .ok_or_else(|| format!("Missing value for {flag}"))?;
                    if flag == "--temp-dir" && value.trim().is_empty() {
                        return Err("Missing value for --temp-dir".into());
                    }
                    parsed.values.insert(flag.into(), value.into());
                }
                _ => return Err(format!("Unsupported standalone option {flag}").into()),
            }
        }
        Ok(parsed)
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    fn nonempty(&self, key: &str) -> Option<&str> {
        self.get(key).filter(|value| !value.is_empty())
    }
}

// Establish the base for all relative paths before starting any Tokio threads.
pub(crate) fn prepare(args: &[OsString]) -> Result<Args> {
    let mut args = Args::parse(args)?;
    if !args.help && !args.version {
        let exe = std::env::current_exe()?;
        let dir = exe.parent().ok_or("Missing executable directory")?;
        if !args.portable && portable::installed(dir, &args) {
            // These options selected the default installation relative to the
            // caller. Do not reinterpret them after changing the working directory.
            for flag in ["--config", "--data-dir", "--app-dir"] {
                args.values.remove(flag);
            }
            args.portable = true;
        }
        if args.portable {
            std::env::set_current_dir(dir)?;
        }
    }
    Ok(args)
}

/// Best-effort pre-runtime check of whether standalone startup will run in low-memory mode.
/// Used only to size the Tokio thread pool before the runtime starts; normal mode keeps defaults.
pub(crate) fn startup_low_memory(parsed: &Args) -> bool {
    if let Some(explicit) = env_bool("INPX_LOW_MEMORY_MODE") {
        return explicit;
    }
    if parsed.help || parsed.version {
        return false;
    }
    let Ok(executable) = std::env::current_exe() else {
        return false;
    };
    let Some(exec_dir) = executable.parent() else {
        return false;
    };
    let default_data = parsed
        .nonempty("--data-dir")
        .or_else(|| parsed.nonempty("--app-dir"))
        .map_or_else(|| exec_dir.join(".inpx-web"), PathBuf::from);
    let file = parsed
        .nonempty("--config")
        .map_or_else(|| default_data.join("config.json"), PathBuf::from);
    let config: Value = std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    if let Some(explicit) = config["lowMemoryMode"].as_bool() {
        return explicit;
    }
    let (cpu, memory) = diagnostics::hardware();
    resources::Policy::new(cpu, memory, &config)
        .is_ok_and(|policy| settings::low_memory(&config, policy.selected.id))
}

pub(crate) async fn run(args: Args) -> Result<()> {
    if args.version {
        println!("{NAME} v{VERSION}");
        return Ok(());
    }
    if args.help {
        println!(
            "{NAME} v{VERSION}\nUsage: inpx-web [--host=<ip>] [--port=<port>] [--data-dir=<dir>] [--temp-dir=<dir>]\n\
            [--config=<file>] [--lib-dir=<dir>] [--inpx=<file>] [--library-sources=<sources>] [--web-bundle=<file>]\n\
            [--admin-login=<login>] [--admin-password=<password>] [--reset-admin-password] [--reset-admin-network] [--recreate]\n\
            [--log-level=<error|warn|info|debug>] [--portable]\n\
            --temp-dir  Override tempDir for this run only.\n\
            --portable  Resolve paths from the executable directory and reuse a moved library index."
        );
        return Ok(());
    }

    let executable = std::env::current_exe()?;
    let exec_dir = executable.parent().ok_or("Missing executable directory")?;
    // prepare() has already set the working directory using the launch path.
    // Use the long name for new portable configuration and source labels.
    #[cfg(windows)]
    let portable_dir = args.portable.then(|| portable::comparison_path(exec_dir));
    #[cfg(windows)]
    let exec_dir = portable_dir.as_deref().unwrap_or(exec_dir);
    let default_data = args
        .nonempty("--data-dir")
        .or_else(|| args.nonempty("--app-dir"))
        .map_or_else(|| exec_dir.join(".inpx-web"), PathBuf::from);
    let default_data = if args.portable {
        std::path::absolute(default_data)?
    } else {
        default_data
    };
    let file = args
        .nonempty("--config")
        .map_or_else(|| default_data.join("config.json"), PathBuf::from);
    let load = if args.portable {
        configuration::load_portable
    } else {
        configuration::load
    };
    let configuration::Loaded::Ready {
        config: saved,
        mut needs_save,
    } = load(
        configuration::Load {
            file: file.clone(),
            default_data_dir: default_data.clone(),
            exec_dir: exec_dir.into(),
            name: NAME.into(),
            version: (!args.reset_admin_network).then(|| VERSION.into()),
        },
        "rust",
    )?
    else {
        return Err("Existing configuration requires the compatibility runtime".into());
    };
    let mut config = json!({
        "dataDir":default_data,"server":{"host":"0.0.0.0","port":"12380","root":""},
        "opds":{"enabled":true,"root":"/opds","user":"","password":""},"inpxCheckInterval":60,
    });
    let fresh = saved.is_none();
    if fresh {
        // Persist the installation default separately so a launch variable still wins.
        config["resourceProfileDefault"] = "auto".into();
    }
    if let Some(saved) = saved {
        config
            .as_object_mut()
            .expect("application defaults")
            .extend(saved);
    }
    if args.portable {
        needs_save |= portable::configure(&mut config, exec_dir, &default_data, &args)?;
    }
    let data = if args.portable {
        default_data
    } else {
        text(&config["dataDir"]).map_or(default_data, PathBuf::from)
    };
    if args.reset_admin_network {
        let fields = config.as_object_mut().expect("application defaults");
        let allowed = fields.remove("adminAllowedCidrs");
        let direct = fields.remove("adminDirectOnly");
        if allowed.is_some() || direct.is_some() {
            configuration::save(&file, &data, &config)?;
        }
        println!("Ограничения входа администратора по сети в файле настроек сброшены.");
        return Ok(());
    }
    if let Some(value) = args
        .nonempty("--temp-dir")
        .or_else(|| text(&config["tempDir"]))
    {
        let path = match value {
            concat!("$", "{OS}") => std::env::temp_dir().join(NAME),
            _ => PathBuf::from(value),
        };
        inpx_catalog::scratch::configure(&path)
            .map_err(|error| format!("tempDir: {}: {error}", path.display()))?;
    }
    let host = args
        .nonempty("--host")
        .or_else(|| text(&config["server"]["host"]))
        .unwrap_or("0.0.0.0");
    if host.contains('/') {
        return Err("Для --host или server.host укажите адрес слушателя без CIDR. Для всех IPv6-интерфейсов используйте ::".into());
    }
    let port = match args
        .nonempty("--port")
        .or_else(|| config["server"]["port"].as_str())
    {
        Some(port) => port.parse::<u16>()?,
        None => u16::try_from(config["server"]["port"].as_u64().unwrap_or(12380))?,
    };
    let prefix = text(&config["server"]["root"]).unwrap_or_default();
    logging::init(args.get("--log-level"), &config, &data)?;
    let storage_warning = storage::Warning::detect(&data);
    if let Some(warning) = &storage_warning {
        warning.log();
    }
    let remote = remote::Remote::new(&config, &data)?.map(Arc::new);
    let kosync_enabled = runtime::kosync_enabled(&config);
    let fb2_download = fb2_download_enabled(&config);
    let (cpu, memory) = diagnostics::hardware();
    let policy = resources::Policy::new(cpu, memory, &config)?;
    let resources = Arc::new(resources::Budget::new(policy.clone()));
    let conversion = Conversion::new(&config, exec_dir, policy.selected.limits.conversions)?;
    let conversion_formats: Vec<_> = fb2_download
        .then_some("fb2")
        .into_iter()
        .chain(conversion.iter().flat_map(Conversion::formats))
        .collect();
    let settings = settings::Settings::new(
        file.clone(),
        data.clone(),
        prefix,
        config.clone(),
        json!({
            "argument":args.get("--library-sources").unwrap_or_default(),
            "environment":env("INPX_LIBRARY_SOURCES").or_else(|| env("LIBRARY_SOURCES")).unwrap_or_default(),
            "environmentName":if env("INPX_LIBRARY_SOURCES").is_some() { "INPX_LIBRARY_SOURCES" } else { "LIBRARY_SOURCES" },
            "libDir":args.nonempty("--lib-dir").map(str::to_owned).or_else(||env("LIBDIR")),
            "libDirSource":if args.nonempty("--lib-dir").is_some() { "--lib-dir" } else { "LIBDIR" },
            "inpx":args.nonempty("--inpx").map(str::to_owned).or_else(||env("INPX")),
            "inpxSource":if args.nonempty("--inpx").is_some() { "--inpx" } else { "INPX" },
            "execDir":exec_dir,
            "portable":args.portable,
        }),
    );
    let metadata = metadata::Routes::new(prefix);
    let metrics = metrics::Monitor::new(&config, &data)?;
    let request_access = Arc::new(request_access::Live::new(request_access::Standalone::new(
        &config,
        prefix,
        request_access::Services::new(&config, prefix),
    )?));
    let (lease_lost_tx, mut lease_lost_rx) = tokio::sync::watch::channel(None::<String>);
    let lease_lost_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let on_lease_lost: inpx_catalog::catalogue_lock::OnLost = {
        let tx = lease_lost_tx.clone();
        let flag = lease_lost_flag.clone();
        Arc::new(move |reason| {
            flag.store(true, std::sync::atomic::Ordering::Release);
            let _ = tx.send_if_modified(|current| {
                if current.is_some() {
                    false
                } else {
                    *current = Some(reason);
                    true
                }
            });
        })
    };
    let access = Access::new(
        &data,
        &config,
        kosync_enabled,
        settings.build_opds(&config, &conversion_formats)?,
        request_access.clone(),
        policy.login_limit(&config),
        Some(on_lease_lost.clone()),
    )?;
    if !args.portable && (fresh || needs_save) {
        configuration::save(&file, &data, &config)?;
    }
    if let Some(remote) = remote.clone() {
        std::fs::create_dir_all(&data)?;
        tokio::task::spawn_blocking(move || -> std::result::Result<(), String> {
            if let Err(error) = remote.sync_inpx() {
                if !remote.has_inpx() {
                    return Err(error.to_string());
                }
                log::warn!(target: "inpx::index", "Удалённая библиотека недоступна. Используется сохранённый INPX");
            }
            Ok(())
        })
        .await??;
    }

    let sources = settings.sources(&config)?;
    if args.portable && (fresh || needs_save) {
        configuration::save(&file, &data, &config)?;
    }
    let index_files = settings.index_files(&config, policy.selected.id);
    let compact = index_files.low_memory;
    resources::configure_memory_pages(compact || policy.selected.id == "balanced");
    inpx_catalog::book_archive::set_low_memory_temp_dir(compact.then(|| temp_directory(&data)));
    let read_cache =
        index::read_cache_bytes(&config, index_files.low_memory, memory, policy.selected.id);
    let index = index::Index::new(
        index_files,
        sources,
        read_cache,
        isbn_limit(&config),
        lease_lost_flag,
        on_lease_lost,
    );
    let login = override_string(&args, "--admin-login", "INPX_ADMIN_LOGIN", &Value::Null)
        .unwrap_or_else(|| "admin".into());
    let password = args
        .get("--admin-password")
        .map(str::to_owned)
        .or_else(|| env("INPX_ADMIN_PASSWORD"))
        .unwrap_or_default();
    if let Some(generated) = profile_bootstrap::initialize(
        &data,
        &login,
        password,
        args.reset || env_bool("INPX_RESET_ADMIN_PASSWORD").unwrap_or(false),
    )? {
        eprintln!(
            "Admin profile \"{login}\" password: {generated} (generated; set INPX_ADMIN_PASSWORD or --admin-password to choose one)"
        );
    }

    inpx_catalog::backup_snapshot::migrate_delivery_history(&data, &file)?;
    let app_directory: &str = serde_json::from_str(include_str!("../app-directory.json"))?;
    let public_dir = data.join("public");
    if let Some(bundle) = args.get("--web-bundle") {
        install_bundle(&data, prefix, app_directory, Path::new(bundle))?;
    } else {
        let bundle = exec_dir.join("bin").join("public.json");
        if bundle.try_exists()? {
            install_bundle(&data, prefix, app_directory, &bundle)?;
        }
    }
    let assets = Assets::load(Some(assets::Config {
        directory: public_dir,
        prefix: prefix.into(),
        app_directory: app_directory.into(),
        metrics_path: metrics::Endpoint::path(&config),
        opds_path: Some(text(&config["opds"]["root"]).unwrap_or("/opds").into()),
    }));
    let downloads = Downloads::new(
        &data,
        prefix,
        resources.clone(),
        fb2_download,
        conversion,
        remote,
        inpx_catalog::legacy_library_files::Covers::new(
            exec_dir,
            &config,
            policy.selected.limits.images,
            policy.timeout,
        ),
    )?;
    downloads
        .local_books
        .configure_reader_cache(downloads.cache(), config["readerCacheMiB"].as_u64());
    downloads
        .local_books
        .previews
        .set_epub_directory((admin_cache::book_size(&config) > 0.0).then(|| downloads.cache()));
    let listener = TcpListener::bind((host, port)).await.map_err(|error| {
        format!("Не удалось открыть TCP-слушатель на {host} (порт {port}). {error}")
    })?;
    downloads.configure_names_and_covers(&config, compact);
    let speech = speech::Speech::new(&data, prefix, &config)?;
    let batch = batch::Downloads::new(&data, downloads.root());
    let delivery = delivery::Delivery::new(&data, &config);
    let socket = socket::Socket::new(
        prefix,
        &config,
        &data,
        &conversion_formats,
        !access.library.protected(),
        speech.enabled(),
        policy.selected.limits.reviews,
    );
    let exchange = exchange::Exchange::new(&config);
    let ebook = ebook::Ebook::new(prefix, &config);
    let state = Arc::new(State {
        started: Instant::now(),
        index,
        settings,
        admin_cache: admin_cache::Cache::new(),
        diagnostics: diagnostics::Diagnostics::new(&data),
        backups: backup::Backups::new(&data, &file, prefix, socket::TransportLimits::new(&config)),
        upload: upload::Uploads::new(prefix),
        share: share::Shares::new(&data, prefix),
        assets,
        legacy: legacy_http::Routes::new(prefix),
        opds_slots: Arc::new(Semaphore::new(8)),
        opds_list_workers: Arc::new(Semaphore::new(2)),
        access,
        socket,
        events: events::Events::new(),
        ebook,
        speech,
        batch,
        delivery,
        downloads,
        download_slots: resources::AdmissionSlots::new(policy.selected.limits.total),
        resources,
        kosync: kosync::Routes::new(prefix),
        request_access,
        metadata,
        exchange,
        isbn_worker_capacity: isbn::capacity(cpu, memory),
        metrics,
        latest_release: Default::default(),
        launch: json!({
            "host":host, "address":listener.local_addr()?.to_string(), "prefix":prefix,
            "dataDir":data, "configFile":file, "dataStorageWarning":storage_warning, "portable":args.portable
        }),
        lease_lost: lease_lost_tx,
    });
    state.configure_admission(&config, &policy);
    let connections = Arc::new(Semaphore::new(512));
    println!("{NAME} v{VERSION} listening on {}", listener.local_addr()?);
    if let Some(reason) = lease_lost_rx.borrow_and_update().clone() {
        drop(listener);
        return Err(handle_lease_loss(&state, &reason).await);
    }
    let initializing = state.clone();
    let mut opening = tokio::task::spawn_blocking(move || {
        initializing
            .index
            .initialize(args.recreate)
            .map_err(|err| err.to_string())
    });
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    let created = loop {
        tokio::select! {
            _ = &mut shutdown => {
                drop(listener);
                flush_on_shutdown(&state).await;
                return Ok(());
            }
            _ = lease_lost_rx.changed() => {
                if let Some(reason) = lease_lost_rx.borrow_and_update().clone() {
                    drop(listener);
                    return Err(handle_lease_loss(&state, &reason).await);
                }
            }
            result = &mut opening => {
                if let Some(reason) = lease_lost_rx.borrow_and_update().clone() {
                    drop(listener);
                    return Err(handle_lease_loss(&state, &reason).await);
                }
                break result??;
            }
            connection = listener.accept() => match connection {
                Ok(connection) => serve_connection(&state, &connections, connection),
                Err(error) => {
                    log::warn!(target: "inpx::http", "HTTP accept failed: {error}");
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            },
        }
    };
    if let Some(reason) = lease_lost_rx.borrow_and_update().clone() {
        drop(listener);
        return Err(handle_lease_loss(&state, &reason).await);
    }
    state.speech.attach_notifications(&state);
    notifications::check_releases(&state, &config);
    delivery::Delivery::start(&state);
    tokio::spawn(admin_cache::Cache::schedule(state.clone()));
    tokio::spawn(diagnostics::Diagnostics::collect_lag(state.clone()));
    tokio::spawn(backup::Backups::schedule(state.clone()));
    {
        let state = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let state = state.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    state.downloads.expire_covers();
                    state.downloads.expire_scans();
                    if state
                        .index
                        .release_if_idle(state.resources.selected_profile())
                    {
                        state.downloads.local_books.release_idle();
                        state.downloads.clear_cover_lookup();
                        inpx_catalog::standalone_catalogue::collect_unused_memory();
                    }
                    state.batch.cleanup()
                })
                .await;
            }
        });
    }
    if created || args.recreate {
        let state = state.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = state.refresh_collections(None) {
                log::warn!(target:"inpx::index","Не удалось обновить подборки: {e}");
            }
        });
    }
    state.schedule_index_checks(!created && !args.recreate && state.downloads.remote().is_none());
    if state.access.library.protected() {
        let state = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                if state.access.library.is_lease_lost() || state.index.is_lease_lost() {
                    break;
                }
                let state = state.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(error) = state.access.library.flush() {
                        log::error!(target: "inpx::auth", "WebAccess flush: {error}");
                    }
                })
                .await;
            }
        });
    }
    loop {
        tokio::select! {
            _ = &mut shutdown => {
                drop(listener);
                flush_on_shutdown(&state).await;
                return Ok(());
            }
            _ = lease_lost_rx.changed() => {
                if let Some(reason) = lease_lost_rx.borrow_and_update().clone() {
                    drop(listener);
                    return Err(handle_lease_loss(&state, &reason).await);
                }
            }
            connection = listener.accept() => match connection {
                Ok(connection) => serve_connection(&state, &connections, connection),
                Err(error) => {
                    log::warn!(target: "inpx::http", "HTTP accept failed: {error}");
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            },
        }
    }
}

// Keep contention and cover hints short even if the configured list timeout is long.
const OPDS_LIST_AUX_BUDGET: Duration = Duration::from_millis(250);

// A synchronous filesystem read or decompression cannot always be interrupted.
// Only the bounded preview worker waits for it. Publish each hit independently.
async fn list_previews(
    workers: &Arc<Semaphore>,
    budget: Duration,
    cancelled: Arc<AtomicBool>,
    read: impl FnOnce(&PagePreviewLimits<'_>, &mut dyn FnMut(&str, OpdsPreview)) + Send + 'static,
) -> HashMap<String, OpdsPreview> {
    // Slow network filesystems can outlive the response. Bound those workers
    // separately so an optional annotation cannot block catalogue navigation.
    let deadline = Instant::now() + budget;
    if cancelled.load(Ordering::Relaxed) {
        return HashMap::new();
    }
    // Let a finishing page hand its worker to the next page. Queue time
    // counts against the same deadline as extraction.
    let Ok(Ok(permit)) =
        tokio::time::timeout_at(deadline.into(), workers.clone().acquire_owned()).await
    else {
        return HashMap::new();
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let stop = cancelled.clone();
    let mut worker = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
            return;
        }
        let scan_mib = if inpx_catalog::book_archive::is_low_memory_mode() {
            32
        } else {
            64
        };
        let limits = PagePreviewLimits {
            deadline: Some(deadline),
            solid_scan_limit: Some(scan_mib * 1024 * 1024),
            cancelled: Some(&stop),
            best_effort: true,
        };
        read(&limits, &mut |uid, value| {
            let _ = tx.send((uid.to_owned(), value));
        });
    });
    if tokio::time::timeout_at(deadline.into(), &mut worker)
        .await
        .is_err()
    {
        cancelled.store(true, Ordering::Relaxed);
        worker.abort();
    }
    rx.try_iter().collect()
}

#[tokio::test]
async fn list_deadline_returns_partial_results_while_decoder_is_busy() {
    let workers = Arc::new(Semaphore::new(1));
    let stop = Arc::new(AtomicBool::new(false));
    let (release, wait) = std::sync::mpsc::channel();
    let hit = OpdsPreview {
        annotation: "ready".into(),
        published_year: None,
    };
    let expected = hit.clone();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        list_previews(
            &workers,
            Duration::from_millis(100),
            stop.clone(),
            move |_, emit| {
                emit("warm", hit.clone());
                let _ = wait.recv_timeout(Duration::from_secs(3));
                emit("late", hit);
            },
        ),
    )
    .await;
    assert_eq!(workers.available_permits(), 0);
    let skipped = list_previews(
        &workers,
        Duration::from_millis(30),
        Arc::new(AtomicBool::new(false)),
        |_, emit| {
            emit(
                "unexpected",
                OpdsPreview {
                    annotation: "busy".into(),
                    published_year: None,
                },
            )
        },
    )
    .await;
    assert!(skipped.is_empty());
    let _ = release.send(());
    assert_eq!(result.unwrap(), HashMap::from([("warm".into(), expected)]));
    assert!(stop.load(Ordering::Relaxed));
}

#[tokio::test]
async fn list_reuses_worker_released_within_page_budget() {
    let workers = Arc::new(Semaphore::new(1));
    let permit = workers.clone().acquire_owned().await.unwrap();
    let (page, ()) = tokio::join!(
        list_previews(
            &workers,
            Duration::from_secs(2),
            Arc::new(AtomicBool::new(false)),
            |_, emit| emit(
                "book",
                OpdsPreview {
                    annotation: "ready".into(),
                    published_year: None
                }
            ),
        ),
        async {
            tokio::task::yield_now().await;
            drop(permit);
        },
    );
    assert_eq!(page["book"].annotation, "ready");
}

async fn handle_lease_loss(state: &Arc<State>, reason: &str) -> Box<dyn std::error::Error> {
    log::error!(
        target: "inpx::index",
        "Fatal: catalogue lease lost ({reason}); stopping server and closing stores"
    );
    eprintln!("inpx-web: catalogue lease lost ({reason}); shutting down");
    let closing = state.clone();
    let close_task = tokio::task::spawn_blocking(move || {
        closing.index.close();
        closing.access.library.close();
    });
    if tokio::time::timeout(Duration::from_secs(5), close_task)
        .await
        .is_err()
    {
        log::error!(
            target: "inpx::index",
            "Timed out closing stores after catalogue lease loss; terminating process"
        );
        std::process::exit(1);
    }
    format!("Catalogue lease lost: {reason}").into()
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        let term = async {
            if let Ok(mut signal) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                signal.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = ctrl_c => {}
            _ = term => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn flush_on_shutdown(state: &Arc<State>) {
    if state.access.library.protected() && !state.access.library.is_lease_lost() {
        let state = state.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(error) = state.access.library.flush() {
                log::error!(target: "inpx::auth", "WebAccess shutdown flush: {error}");
            }
        })
        .await;
    }
}

fn serve_connection(
    state: &Arc<State>,
    connections: &Arc<Semaphore>,
    (stream, peer): (tokio::net::TcpStream, std::net::SocketAddr),
) {
    let Ok(permit) = connections.clone().try_acquire_owned() else {
        drop(stream);
        return;
    };
    let state = state.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let _ = stream.set_nodelay(true);
        let service = service_fn(|request| state.serve(request, peer.ip()));
        let _ = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(Duration::from_secs(60))
            .max_buf_size(64 * 1024)
            .max_headers(100)
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades()
            .await;
    });
}

fn isbn_limit(config: &Value) -> u64 {
    let parse = |key| {
        std::env::var(key)
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
    };
    const MIB: u64 = 1024 * 1024;
    parse("INPX_ISBN_MAX_BOOK_BYTES")
        .or_else(|| parse("INPX_ISBN_MAX_BOOK_MB").map(|size| size.saturating_mul(MIB)))
        .or_else(|| config["isbnMaxBookBytes"].as_u64())
        .unwrap_or(64 * MIB)
        .max(MIB)
}

fn temp_directory(data: &Path) -> PathBuf {
    inpx_catalog::scratch::custom().map_or_else(|| data.join("tmp"), Path::to_owned)
}

fn install_bundle(data: &Path, prefix: &str, application: &str, bundle: &Path) -> Result<()> {
    #[derive(serde::Deserialize)]
    struct WebBundle {
        data: String,
    }
    let bundle: WebBundle = serde_json::from_reader(std::io::BufReader::new(File::open(bundle)?))?;
    web_app::install(web_app::Install {
        public_dir: data.join("public"),
        temp_dir: temp_directory(data),
        version: VERSION.into(),
        prefix: prefix.into(),
        app_directory: application.into(),
        bundle: bundle.data,
    })
}

fn override_string(args: &Args, flag: &str, variable: &str, value: &Value) -> Option<String> {
    args.nonempty(flag)
        .map(str::to_owned)
        .or_else(|| env(variable))
        .or_else(|| text(value).map(str::to_owned))
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn env_bool(name: &str) -> Option<bool> {
    std::env::var(name).ok().map(|value| value == "true")
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn fb2_download_enabled(config: &Value) -> bool {
    std::env::var("INPX_ENABLE_CONVERSION").map_or(config["conversionEnabled"] != false, |value| {
        value != "false"
    }) && std::env::var("INPX_CONVERSION_FORMATS").map_or_else(
        |_| {
            config["conversionFormats"]
                .as_array()
                .is_none_or(|formats| {
                    formats.iter().any(|value| {
                        text(value).is_some_and(|format| format.eq_ignore_ascii_case("fb2"))
                    })
                })
        },
        |value| {
            value
                .split(',')
                .any(|name| name.trim().eq_ignore_ascii_case("fb2"))
        },
    )
}

impl State {
    fn configure_admission(&self, config: &Value, policy: &resources::Policy) {
        let limits = policy.selected.limits;
        let compact = settings::low_memory(config, policy.selected.id);
        self.access
            .login_slots
            .resize(policy.login_limit(config), compact);
        self.socket.previews.resize(limits.reviews, compact);
        // A reader retains its JSON body until the HTTP response is consumed.
        // Keep space for a second request even if one client is slow.
        let downloads = if compact { 2 } else { limits.total.max(4) };
        self.download_slots.resize(downloads, compact);
    }

    fn validate_metrics_path(&self, path: &str, opds_root: &str) -> Result<()> {
        let prefix = self.launch["prefix"]
            .as_str()
            .unwrap_or_default()
            .trim_end_matches('/');
        let in_route = |root: &str| {
            path.strip_prefix(root)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
        };
        let opds_path = format!("{prefix}{}", opds_root.trim_end_matches('/'));
        if self.socket.matches(path)
            || self.socket.document(path)
            || self.assets.has_path(path)
            || self.kosync.matches(path)
            || self.metadata.matches(path)
            || self.ebook.matches(path)
            || self.backups.matches(path)
            || self.upload.matches(path)
            || self.share.matches(path)
            || self.batch.matches(path)
            || self.speech.matches(path)
            || matches!(path, "/" | "/health" | "/ready" | "/api/index-status")
            || in_route(&opds_path)
            || [
                "book",
                "cover",
                "api",
                "reader-background",
                "s",
                "admin-upload",
            ]
            .iter()
            .any(|route| in_route(&format!("{prefix}/{route}")))
        {
            return Err("Путь метрик занят другим маршрутом библиотеки".into());
        }
        Ok(())
    }

    fn service_route(
        &self,
        request: &Request<Incoming>,
        websocket: bool,
        policy: &request_access::Standalone,
    ) -> ServiceRoute {
        if websocket || !matches!(*request.method(), Method::GET | Method::HEAD) {
            return ServiceRoute::Other;
        }
        let path = request.uri().path();
        let opds = self.access.opds();
        if opds.route.as_ref().is_some_and(|opds| opds.matches(path)) {
            ServiceRoute::Other
        } else if self.metadata.matches(path) {
            ServiceRoute::Metadata
        } else if self.share.matches(path) {
            ServiceRoute::Share
        } else if self.kosync.matches(path) {
            ServiceRoute::Other
        } else if matches!(
            path.trim_end_matches('/'),
            "/health" | "/ready" | "/api/index-status"
        ) {
            ServiceRoute::Health
        } else if policy.services.metrics.matches(path) {
            ServiceRoute::Metrics
        } else if opds.signed_covers.is_some() && self.downloads.signed_cover_request(request) {
            ServiceRoute::OpdsCover
        } else {
            ServiceRoute::Other
        }
    }

    fn start_index_check(self: &Arc<Self>, force: bool) -> Option<tokio::task::JoinHandle<()>> {
        self.index.start(force).then(|| {
            let state = self.clone();
            tokio::task::spawn_blocking(move || {
                let mut files = state.index.files();
                let config = state.settings.snapshot();
                files.low_memory =
                    settings::low_memory(&config, state.resources.policy().selected.id);
                state.update_read_cache(&config, files.low_memory);
                state.refresh_index(state.index.sources(), force, files);
            })
        })
    }

    fn update_read_cache(&self, config: &Value, low_memory: bool) {
        let (_, memory) = diagnostics::hardware();
        self.index.set_cache_bytes(index::read_cache_bytes(
            config,
            low_memory,
            memory,
            self.resources.selected_profile(),
        ));
    }

    fn reindex(self: &Arc<Self>) -> Result<Value> {
        let config = self.settings.snapshot();
        let sources = self.settings.sources(&config)?;
        let files = self
            .settings
            .index_files(&config, self.resources.policy().selected.id);
        if !self.index.start(true) {
            return Ok(json!({"started":false}));
        }
        self.update_read_cache(&config, files.low_memory);
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.refresh_index(sources, true, files));
        Ok(json!({"started":true}))
    }

    fn refresh_index(
        &self,
        sources: Arc<Vec<inpx_catalog::library_sources::Source>>,
        force: bool,
        files: CatalogueFiles,
    ) {
        let _permit = match self.resources.acquire(resources::Kind::Background) {
            Ok(permit) => permit,
            Err(_) => {
                self.index.failed("Индексация не получила ресурсы", None);
                return;
            }
        };
        if let Some(remote) = self.downloads.remote()
            && remote.sync_inpx().is_err()
        {
            self.index
                .failed("Не удалось обновить INPX удалённой библиотеки", None);
            return;
        }
        let event = match self.index.refresh(sources, force, files) {
            Some(true) => ("info", "Переиндексация завершена"),
            None => ("error", "Переиндексация завершилась ошибкой"),
            Some(false) => return,
        };
        self.diagnostics.log(self, event.0, "index", event.1);
        if event.0 == "info"
            && let Err(e) = self.refresh_collections(None)
        {
            log::warn!(target:"inpx::index","Не удалось обновить подборки: {e}");
        }
    }

    fn refresh_collections(&self, only: Option<&str>) -> inpx_catalog::Result<()> {
        let jobs = self
            .access
            .with_reader_stamp(|store, stamp| store.pending_collections(stamp, only))?;
        for mut job in jobs {
            {
                let catalogue = self.index.catalogue.read().expect("open catalogue");
                inpx_catalog::reader_state::ReaderState::resolve_collections(
                    catalogue.as_ref().ok_or("Каталог недоступен")?,
                    &mut job,
                )?;
            }
            if let Err(e) = self
                .access
                .with_reader_stamp(|store, stamp| store.apply_collections(stamp, &job))
            {
                if only.is_some() {
                    return Err(e);
                }
                log::warn!(target:"inpx::index","Не удалось сохранить подборки: {e}");
            }
        }
        Ok(())
    }

    fn schedule_index_checks(self: &Arc<Self>, on_start: bool) {
        let state = self.clone();
        let mut interval = self.settings.index_interval.subscribe();
        tokio::spawn(async move {
            if on_start && let Some(check) = state.start_index_check(false) {
                let _ = check.await;
            }
            loop {
                let next = *interval.borrow_and_update();
                if let Some(delay) = next {
                    tokio::select! {
                        result = interval.changed() => { if result.is_err() { break; } }
                        () = tokio::time::sleep(delay) => {
                            if let Some(check) = state.start_index_check(false) {
                                let _ = check.await;
                            }
                        }
                    }
                } else if interval.changed().await.is_err() {
                    break;
                }
            }
        });
    }

    async fn serve(
        self: &Arc<Self>,
        request: Request<Incoming>,
        peer: IpAddr,
    ) -> std::result::Result<Response<Body>, Infallible> {
        if self.index.is_lease_lost() || self.access.library.is_lease_lost() {
            return Ok(error(StatusCode::SERVICE_UNAVAILABLE));
        }
        if request.method() == Method::CONNECT || request.uri().authority().is_some() {
            return Ok(error(StatusCode::BAD_REQUEST));
        }
        let websocket = crate::http::is_websocket(request.headers())
            && self.socket.matches(request.uri().path());
        let protocol = if websocket {
            Protocol::WebSocket
        } else {
            Protocol::Http
        };
        let head = request.method() == Method::HEAD;
        let policy = self.request_access.current();
        let route = self.service_route(&request, websocket, &policy);
        let admission = match policy.admit(&request, peer, protocol, route) {
            Ok(admission) => admission,
            Err(failure) if websocket => {
                let event = match failure {
                    Decision::Deny { reason, .. } => reason.diagnostic(),
                    _ => "invalid-websocket-request",
                };
                logging::warn_limited("inpx::proxy", event, format_args!("peer={peer}"));
                return Ok(request_access::Denial::websocket());
            }
            Err(Decision::Deny { reason, secure }) => {
                let mut response = reason.http(head, secure);
                standalone_access::private(response.headers_mut());
                return Ok(response);
            }
            Err(_) => return Ok(error(StatusCode::BAD_REQUEST)),
        };
        let (secure, protected) = (admission.secure, admission.protected);
        let mut response = if self
            .index
            .starting
            .load(std::sync::atomic::Ordering::Acquire)
        {
            startup::response(self, &request)
        } else if self.socket.document(request.uri().path()) && startup::is_poll(&request) {
            send_bytes(
                br#"{"ready":true}"#.to_vec(),
                "application/json; charset=utf-8",
                head,
            )
        } else if websocket {
            self.socket.upgrade(
                request,
                self.clone(),
                admission,
                peer,
                policy.proxy_revision,
            )
        } else {
            match route {
                ServiceRoute::OpdsCover => self.serve_signed_cover(request, admission).await,
                ServiceRoute::Metrics => {
                    self.metrics
                        .serve(
                            self,
                            &policy.services.metrics,
                            admission.service,
                            request.headers(),
                            &admission,
                            head,
                        )
                        .await
                }
                ServiceRoute::Metadata => {
                    self.metadata
                        .serve(self, &policy.services.metadata, &request, &admission)
                        .await
                }
                ServiceRoute::Share => {
                    self.share
                        .serve(self, request, admission.client, head)
                        .await
                }
                _ => self.serve_http(request, admission).await?,
            }
        };
        if (protected || route == ServiceRoute::OpdsCover)
            && !websocket
            && !matches!(
                route,
                ServiceRoute::Metadata | ServiceRoute::Metrics | ServiceRoute::Share
            )
        {
            standalone_access::private(response.headers_mut());
        }
        let mut headers = request_access::standalone_security_headers(secure);
        if response
            .headers()
            .contains_key(header::CONTENT_SECURITY_POLICY)
        {
            headers.remove(header::CONTENT_SECURITY_POLICY);
        }
        if response.headers().contains_key(header::REFERRER_POLICY) {
            headers.remove(header::REFERRER_POLICY);
        }
        response.headers_mut().extend(headers);
        Ok(response)
    }

    async fn serve_signed_cover(
        self: &Arc<Self>,
        request: Request<Incoming>,
        admission: Admission,
    ) -> Response<Body> {
        let opds = self.access.opds();
        let Some(cover) = opds
            .signed_covers
            .as_ref()
            .and_then(|signer| signer.verify(request.uri().query()?))
        else {
            return error(StatusCode::FORBIDDEN);
        };
        let Some(permit) = self.download_slots.take().await else {
            return error(StatusCode::SERVICE_UNAVAILABLE);
        };
        let state = self.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let restriction = state
                .access
                .signed_cover_filter(&cover.profile, &admission)?;
            Ok(state.downloads.cover(
                &cover.uid,
                inpx_catalog::legacy_library_files::CoverSize::Full,
                &state.index.catalogue,
                state.index.generation(),
                &state.index.sources(),
                &restriction,
            ))
        })
        .await
        .unwrap_or(Err(Rejection::Unavailable));
        match prepared {
            Ok(prepared) => {
                standalone_download::respond(prepared, request.into_parts().0.headers, false).await
            }
            Err(rejected) => rejected.content_response(request.headers()),
        }
    }

    async fn serve_http(
        self: &Arc<Self>,
        request: Request<Incoming>,
        admission: Admission,
    ) -> std::result::Result<Response<Body>, Infallible> {
        if admission.profile_transport == request_access::ProfileTransport::AdminOnly
            && admission.service == request_access::ServiceAccess::None
        {
            let state = self.clone();
            let headers = request.headers().clone();
            let check_admission = admission.clone();
            let allowed = tokio::task::spawn_blocking(move || {
                state
                    .access
                    .require_http_admin(&headers, &check_admission)
                    .is_ok()
            })
            .await
            .unwrap_or(false);
            if !allowed {
                return Ok(self
                    .static_asset(&request, &admission)
                    .unwrap_or_else(|| error(StatusCode::FORBIDDEN)));
            }
        }
        if self.ebook.matches(request.uri().path()) {
            return Ok(self.ebook.serve(self, request, admission).await);
        }
        if request.method() == Method::POST && self.upload.matches(request.uri().path()) {
            return Ok(self.upload.serve(self, request, admission).await);
        }
        if request.method() == Method::POST
            && let Some(preview) = self.backups.upload_route(request.uri().path())
        {
            return Ok(self.backups.upload(self, request, admission, preview).await);
        }
        if self.backups.matches(request.uri().path())
            && matches!(*request.method(), Method::GET | Method::HEAD)
        {
            return Ok(self.backups.serve(self, request, admission).await);
        }
        if self.batch.matches(request.uri().path())
            && matches!(*request.method(), Method::GET | Method::HEAD)
        {
            return Ok(self.batch.serve(self, request, admission).await);
        }
        if self.speech.matches(request.uri().path())
            && matches!(*request.method(), Method::GET | Method::HEAD)
        {
            let prepared = self.speech.playback(&request);
            return Ok(standalone_download::respond(
                prepared,
                request.headers().clone(),
                request.method() == Method::HEAD,
            )
            .await);
        }
        let opds_policy = self.access.opds();
        if opds_policy
            .route
            .as_ref()
            .is_some_and(|opds| opds.matches(request.uri().path()))
        {
            let Ok(permit) = self.opds_slots.clone().try_acquire_owned() else {
                return Ok(error(StatusCode::SERVICE_UNAVAILABLE));
            };
            use crate::opds::standalone::{BookExtras, Reply};
            use std::ops::ControlFlow::{Break, Continue};
            struct CancelOnDrop(Arc<AtomicBool>);
            impl Drop for CancelOnDrop {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Relaxed);
                }
            }
            let cancelled = Arc::new(AtomicBool::new(false));
            let _cancel_guard = CancelOnDrop(cancelled.clone());
            let state = self.clone();
            let permit = Arc::new(permit);
            let request_permit = permit.clone();
            let detail_cancelled = cancelled.clone();
            let prepared = tokio::task::spawn_blocking(move || {
                let _permit = request_permit;
                let grant = match state.access.check_with_opds(
                    &request,
                    &admission,
                    Resource::Catalogue,
                    &opds_policy,
                ) {
                    Ok(grant) => grant,
                    Err(rejected) => return Break(rejected.response()),
                };
                if state.access.library.protected()
                    && !grant.authenticated
                    && !state
                        .access
                        .http_library_allowed(request.headers(), admission.cookie_port)
                {
                    return Break(Rejection::Unauthorized.response());
                }
                let opds = opds_policy.route.as_ref().expect("OPDS enabled");
                let reading = if let Some(required) = opds.published_reading(request.uri().path()) {
                    match state.access.published_reading(&grant) {
                        Ok(reading) => Some(reading),
                        Err(rejected) if required => return Break(rejected.response()),
                        Err(_) => None,
                    }
                } else {
                    None
                };
                let default_restriction = if grant.scope.is_none() {
                    state.access.profile_genre_filter("default")
                } else {
                    inpx_catalog::genre_filter::GenreFilter::none()
                };
                let catalogue = state.index.catalogue.read().expect("open catalogue");
                let sources = state.index.sources();
                let generation = state.index.generation();
                match opds.serve(
                    &request,
                    catalogue,
                    &grant,
                    reading.as_ref(),
                    &default_restriction,
                    BookExtras {
                        scan_cover_types: &|books| {
                            state
                                .downloads
                                .scan_cover_types(generation, books, &sources)
                        },
                        signed_covers: if grant.authenticated
                            || admission.protected
                            || state.access.library.protected()
                        {
                            opds_policy.signed_covers.clone()
                        } else {
                            None
                        },
                        biography: &|name| {
                            let _permit = state.resources.acquire(resources::Kind::Archives)?;
                            if let Some(remote) = state.downloads.remote() {
                                let info = remote.author(name)?;
                                return Ok(info["text"].as_str().unwrap_or_default().into());
                            }
                            inpx_catalog::library_media::author_biography(name, &sources)
                        },
                        missing_cover: &|uid| state.downloads.missing_cover(generation, uid),
                        detail: &|row| {
                            let Ok(book) = serde_json::from_value(row) else {
                                return Ok(HashMap::new());
                            };
                            let limits = PagePreviewLimits {
                                cancelled: Some(&detail_cancelled),
                                ..Default::default()
                            };
                            let result = state.downloads.local_books.previews.read_page_limited(
                                std::slice::from_ref(&book),
                                &sources,
                                &limits,
                                || {
                                    let slot = tokio::runtime::Handle::current()
                                        .block_on(state.socket.previews.take())
                                        .ok_or(std::io::Error::from(
                                            std::io::ErrorKind::TimedOut,
                                        ))?;
                                    let permit =
                                        state.resources.acquire(resources::Kind::Archives)?;
                                    Ok((slot, permit))
                                },
                            )?;
                            state
                                .downloads
                                .check_preview_cover(generation, &book, &sources);
                            Ok(result)
                        },
                    },
                ) {
                    Ok(Reply::Ready(response)) => Break(response),
                    Ok(Reply::List {
                        timeout,
                        rows,
                        finish,
                    }) => Continue((timeout, rows, finish, sources, generation)),
                    Err(_) => {
                        log::error!(target: "inpx::opds", "Не удалось сформировать выдачу OPDS");
                        Break(error(StatusCode::INTERNAL_SERVER_ERROR))
                    }
                }
            })
            .await;
            let (timeout, rows, finish, sources, generation) = match prepared {
                Ok(Break(response)) => return Ok(response),
                Ok(Continue(page)) => page,
                Err(_) => return Ok(error(StatusCode::INTERNAL_SERVER_ERROR)),
            };
            let state = self.clone();
            let previews = list_previews(
                &self.opds_list_workers,
                timeout,
                cancelled,
                move |limits, emit| {
                    let books: Vec<_> = rows
                        .into_iter()
                        .filter_map(|row| serde_json::from_value(row).ok())
                        .collect();
                    let _ = state
                        .downloads
                        .local_books
                        .previews
                        .visit_page_with_prefetch(
                            &books,
                            &sources,
                            limits,
                            || {
                                let remaining = limits
                                    .deadline
                                    .unwrap()
                                    .saturating_duration_since(Instant::now());
                                let slot = tokio::runtime::Handle::current()
                                    .block_on(tokio::time::timeout(
                                        remaining.min(OPDS_LIST_AUX_BUDGET),
                                        state.socket.previews.take(),
                                    ))
                                    .ok()
                                    .flatten()
                                    .ok_or(std::io::Error::from(std::io::ErrorKind::TimedOut))?;
                                let archive = state
                                    .resources
                                    .try_archive()
                                    .ok_or(std::io::Error::from(std::io::ErrorKind::WouldBlock))?;
                                Ok((slot, archive))
                            },
                            || {
                                let slot = state.socket.previews.try_take()?;
                                Some((slot, state.resources.try_prefetch()?))
                            },
                            emit,
                        );
                    // Give cover checks up to 250 ms after preview extraction,
                    // using only the time and slots still available for this page.
                    let hint_deadline =
                        (Instant::now() + OPDS_LIST_AUX_BUDGET).min(limits.deadline.unwrap());
                    if !limits.stopped()
                        && Instant::now() < hint_deadline
                        && let Some(_slot) = state.socket.previews.try_take()
                        && let Some(_permit) = state.resources.try_archive()
                    {
                        for book in &books {
                            if limits.stopped() || Instant::now() >= hint_deadline {
                                break;
                            }
                            state
                                .downloads
                                .check_preview_cover(generation, book, &sources);
                        }
                    }
                },
            )
            .await;
            return Ok(finish(previews, &|uid| {
                self.downloads.cached_missing_cover(generation, uid)
            })
            .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR)));
        }
        if self.kosync.matches(request.uri().path()) {
            return Ok(self.kosync.serve(self, request, admission.client).await);
        }
        if request.method() == Method::POST && self.socket.profile_login_route(request.uri().path())
        {
            return Ok(profile_http::login(self, request, &admission).await);
        }
        if request.method() == Method::GET && self.socket.reader_book_route(request.uri().path()) {
            return Ok(reader_http::serve(self, request, admission).await);
        }
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return Ok(error(StatusCode::NOT_FOUND));
        }
        let head = request.method() == Method::HEAD;
        if let Some((owner, name)) = self.socket.background_route(request.uri().path()) {
            let Ok(owner) = percent_encoding::percent_decode_str(owner).decode_utf8() else {
                return Ok(error(StatusCode::NOT_FOUND));
            };
            let owner = owner.into_owned();
            let name = name.to_owned();
            let state = self.clone();
            let mut response = tokio::task::spawn_blocking(move || {
                match state
                    .access
                    .reader_background(request.headers(), &admission, &owner, &name)
                {
                    Ok((mime, bytes)) => Response::builder()
                        .header(header::CONTENT_TYPE, mime)
                        .header(header::CONTENT_LENGTH, bytes.len())
                        .body(crate::http::body(if head {
                            Bytes::new()
                        } else {
                            bytes.into()
                        }))
                        .expect("valid reader background headers"),
                    Err(Rejection::Unauthorized) => error(StatusCode::UNAUTHORIZED),
                    Err(rejected) => rejected.response(),
                }
            })
            .await
            .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR));
            standalone_access::private(response.headers_mut());
            return Ok(response);
        }
        if let Some(route) = self.legacy.route(&request) {
            return Ok(legacy_http::Routes::serve(self, route, request, admission).await);
        }
        let cover = self.downloads.cover_request(&request);
        let requested = cover
            .is_none()
            .then(|| self.downloads.request(&request))
            .flatten();
        if cover.is_some() || requested.is_some() {
            let requested = match requested.transpose() {
                Ok(requested) => requested,
                Err(status) => return Ok(error(status)),
            };
            let download = requested.is_some() && !head;
            // OPDS acquisitions may arrive while readers occupy every slot.
            // Queue originals and covers behind readers, keeping conversion
            // admission fail-fast when the server is saturated.
            let permit = if requested.as_ref().is_some_and(|r| r.requires_conversion()) {
                self.download_slots.try_take()
            } else {
                self.download_slots.take().await
            };
            let Some(permit) = permit else {
                return Ok(error(StatusCode::SERVICE_UNAVAILABLE));
            };
            let state = self.clone();
            let conditions = request.headers().clone();
            let prepared = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let grant = state
                    .access
                    .check(&request, &admission, Resource::Download)?;
                if state.access.library.protected()
                    && !grant.authenticated
                    && !state
                        .access
                        .http_library_allowed(request.headers(), admission.cookie_port)
                {
                    return Err(Rejection::Unauthorized);
                }
                let restriction = state.access.download_genre_filter(&grant)?;
                let prepared = if let Some((uid, size)) = cover {
                    state.downloads.cover(
                        &uid,
                        size,
                        &state.index.catalogue,
                        state.index.generation(),
                        &state.index.sources(),
                        &restriction,
                    )
                } else {
                    state.downloads.prepare(
                        requested.expect("download request"),
                        &state.index.catalogue,
                        &state.index.sources(),
                        state.access.kosync_enabled().then_some(&state.access),
                        &restriction,
                        grant.scope.as_ref().map(|scope| scope.id.as_str()),
                    )
                };
                let owner = download
                    .then(|| {
                        state.access.download_profile(
                            request.headers(),
                            admission.cookie_port,
                            &grant,
                        )
                    })
                    .flatten();
                // A browser session can have a scoped grant too. OPDS acquisition links
                // carry the selected profile, or the client supplies HTTP credentials.
                let opds = request.headers().contains_key("authorization")
                    || url::form_urlencoded::parse(
                        request.uri().query().unwrap_or_default().as_bytes(),
                    )
                    .any(|(key, value)| key == "user" && !value.is_empty());
                Ok((prepared, grant.private(), owner, opds))
            })
            .await
            .unwrap_or(Err(Rejection::Unavailable));
            return Ok(match prepared {
                Ok((mut prepared, private, owner, opds)) => {
                    let receipt = match &mut prepared {
                        Ok(standalone_download::Prepared::File { receipt, .. }) if download => {
                            receipt.take()
                        }
                        _ => None,
                    };
                    let mut response =
                        standalone_download::respond(prepared, conditions, head).await;
                    if private {
                        standalone_access::private(response.headers_mut());
                    }
                    if let Some(row) = receipt {
                        response = metrics::track_downloads(
                            response,
                            self,
                            owner,
                            if opds { "opds" } else { "web" },
                            vec![row],
                        );
                    }
                    response
                }
                Err(rejected) => rejected.content_response(&conditions),
            });
        }
        let path = request.uri().path().trim_end_matches('/');
        let reply = match path {
            "/health" => {
                json!({"status":"ok","ready":self.index.snapshot()["ready"],"version":VERSION,"uptime":self.started.elapsed().as_secs_f64()})
            }
            "/ready" => {
                let index = self.index.snapshot();
                let ready = index["ready"] == true;
                json!({"status":if ready {"ready"} else {"waiting"},"ready":ready,"serverReady":true,"indexReady":ready,"updating":index["updating"],
                    "state":index["state"],"serverMessage":index["serverMessage"],"jobMessage":index["jobMessage"],"progress":index["progress"],
                    "recsLoaded":index["recsLoaded"],"version":VERSION})
            }
            "/api/index-status" => self.index.snapshot(),
            _ => {
                return Ok(self
                    .static_asset(&request, &admission)
                    .unwrap_or_else(|| error(StatusCode::NOT_FOUND)));
            }
        };
        let bytes = serde_json::to_vec(&reply).expect("application status serializes");
        let mut response = send_bytes(bytes, "application/json; charset=utf-8", head);
        if path == "/ready" && reply["ready"] != true {
            *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
        }
        Ok(response)
    }

    fn static_asset(
        &self,
        request: &Request<Incoming>,
        admission: &Admission,
    ) -> Option<Response<Body>> {
        let mut response = self.assets.select(request, false)?.response(None);
        if self.socket.document(request.uri().path()) {
            let Ok(session) = self.access.sessions.open(request.headers(), admission) else {
                return Some(error(StatusCode::SERVICE_UNAVAILABLE));
            };
            if let Some(cookie) = session.cookie {
                standalone_access::private(response.headers_mut());
                response.headers_mut().append(header::SET_COOKIE, cookie);
            }
        }
        Some(response)
    }
}

fn send_bytes(bytes: impl Into<Bytes>, media_type: &'static str, head: bool) -> Response<Body> {
    let bytes = bytes.into();
    Response::builder()
        .header(header::CONTENT_TYPE, media_type)
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::CACHE_CONTROL, "no-store")
        .header("x-robots-tag", "noindex, nofollow")
        .body(body(if head { Bytes::new() } else { bytes }))
        .expect("HTTP response")
}
