use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use ctutils::CtEq;
use hmac::{Hmac, KeyInit, Mac};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Request, StatusCode};
use inpx_catalog::Result;
use inpx_catalog::access_runtime::now_ms;
use inpx_catalog::reader_document::{Document, SpeechMode, SpeechPart};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

use super::State;
use crate::standalone_download::Prepared;

#[path = "standalone_speech_plan.rs"]
mod plan;

const LIFETIME: Duration = Duration::from_secs(24 * 3600);
const META_TIMEOUT: Duration = Duration::from_secs(5);
const CONSUMER_LIFETIME: Duration = Duration::from_secs(600);
const PARTS_LIFETIME: Duration = Duration::from_secs(900);
const MIB: u64 = 1024 * 1024;
const OPENAI_CHUNK_CHARS: usize = 2500;
const OPENAI_DEFAULT_SPEED: f64 = 60.0;
const OPENAI_DEFAULT_VOICES: &[&str] = &["alloy", "echo", "fable", "onyx", "nova", "shimmer"];
const SILERO_VOICES: &[(&str, &str)] = &[
    ("xenia", "Ксения (Xenia)"),
    ("kseniya", "Ксения (Kseniya)"),
    ("baya", "Бая"),
    ("aidar", "Айдар"),
    ("eugene", "Евгений"),
];
const DISABLED: &str = "Серверная озвучка не настроена.";
const SAMPLE: &str = "Откройте книгу и устройтесь поудобнее. За окном тихо шумел дождь, а в комнате было тепло и спокойно. Каждая новая история — это путешествие. Послушайте мой голос и выберите удобную скорость чтения.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProviderKind {
    Silero,
    OpenAi,
}

impl ProviderKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Silero => "silero",
            Self::OpenAi => "openai",
        }
    }
}

struct SpeedEstimate {
    characters_per_second: f64,
    measured: bool,
}

impl Default for SpeedEstimate {
    fn default() -> Self {
        Self {
            characters_per_second: OPENAI_DEFAULT_SPEED,
            measured: false,
        }
    }
}

pub(super) struct Speech {
    notices: std::sync::OnceLock<std::sync::Weak<State>>,
    root: String,
    directory: PathBuf,
    provider: RwLock<Arc<Provider>>,
    signer: Hmac<Sha256>,
    scheduler: Mutex<Scheduler>,
    parts: Mutex<VecDeque<CachedParts>>,
    openai_speed: Mutex<SpeedEstimate>,
}

pub(super) struct Provider {
    kind: ProviderKind,
    url: Option<String>,
    api_key: String,
    model: String,
    voices: Vec<String>,
    limit: u64,
    timeout: Duration,
    client: reqwest::Client,
}

struct CachedParts {
    version: String,
    mode: SpeechMode,
    parts: Arc<[SpeechPart]>,
    bytes: usize,
    used: Instant,
}

type ConsumerKey = (String, Option<String>);

#[derive(Default)]
struct Scheduler {
    jobs: HashMap<String, Job>,
    consumers: HashMap<ConsumerKey, (Instant, bool)>,
    queue: VecDeque<String>,
    running: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Queued,
    Generating,
    Ready,
    Cancelled,
    Error,
}

impl Phase {
    fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Generating)
    }
}

struct Job {
    provider: Option<Arc<Provider>>,
    provider_name: &'static str,
    attempt: String,
    speaker: String,
    engine: String,
    state: Phase,
    phase: String,
    progress: f64,
    remaining: Option<f64>,
    characters: usize,
    owners: HashSet<String>,
    notification_book: Option<String>,
    consumers: HashSet<ConsumerKey>,
    cancel: watch::Sender<bool>,
    task: Option<SynthesisTask>,
    created: Instant,
    error: String,
}

enum SynthesisTask {
    Silero {
        payload: Vec<u8>,
        options: bool,
    },
    OpenAi {
        speaker: String,
        chunks: Vec<String>,
    },
}

struct Work {
    provider: Arc<Provider>,
    id: String,
    attempt: String,
    engine: String,
    task: SynthesisTask,
    cancel: watch::Receiver<bool>,
}

struct OpenAiWork {
    provider: Arc<Provider>,
    id: String,
    attempt: String,
    speaker: String,
    chunks: Vec<String>,
    cancel: watch::Receiver<bool>,
}

#[derive(Serialize)]
struct OpenAiSpeechRequest<'a> {
    model: &'a str,
    input: &'a str,
    voice: &'a str,
    response_format: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Synthesis<'a> {
    text: &'a str,
    speaker: &'a str,
    model: &'a str,
    request_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<&'a plan::Options>,
    #[serde(skip_serializing_if = "Option::is_none")]
    segments: Option<&'a [SpeechPart]>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CachedSegment<'a> {
    index: usize,
    title: &'a str,
    #[serde(flatten)]
    part: &'a SpeechPart,
}

struct SpeechSelection<'a> {
    book: &'a str,
    index: usize,
    preview: bool,
}

impl Provider {
    pub(super) fn new(config: &Value) -> Result<Arc<Self>> {
        Self::from_lookup(config, |name| std::env::var(name).ok())
    }

    fn from_lookup(config: &Value, env: impl Fn(&str) -> Option<String>) -> Result<Arc<Self>> {
        let setting = |name: &str, key: &str| {
            env(name)
                .unwrap_or_else(|| config[key].as_str().unwrap_or_default().into())
                .trim()
                .to_owned()
        };
        let bounded_setting = |name: &str, key: &str, default| {
            env(name)
                .and_then(|value| value.trim().parse::<u64>().ok())
                .or_else(|| config[key].as_u64())
                .filter(|value| *value > 0)
                .unwrap_or(default)
        };
        let kind_raw = setting("INPX_TTS_PROVIDER", "ttsProvider").to_ascii_lowercase();
        let kind = match kind_raw.as_str() {
            "" | "silero" => ProviderKind::Silero,
            "openai" => ProviderKind::OpenAi,
            _ => return Err("Неизвестный провайдер озвучки. Допустимы: silero, openai.".into()),
        };
        let enabled =
            env("INPX_TTS_ENABLED").map_or(config["ttsEnabled"] == true, |value| value == "true");
        let url = setting("INPX_TTS_URL", "ttsUrl");
        let validated_url = if enabled && !url.is_empty() {
            let parsed = url::Url::parse(&url).map_err(|_| "Некорректный адрес сервиса озвучки")?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(
                    "Адрес сервиса озвучки должен начинаться с http:// или https://".into(),
                );
            }
            super::net::validate_integration_url(&parsed, "сервиса озвучки")?;
            Some(url.trim_end_matches('/').to_owned())
        } else {
            None
        };
        let model = setting("INPX_TTS_MODEL", "ttsModel");
        let model = if model.is_empty() {
            match kind {
                ProviderKind::Silero => "v5_6_ru".into(),
                ProviderKind::OpenAi => "tts-1".into(),
            }
        } else {
            model
        };
        let voices = match kind {
            ProviderKind::Silero => SILERO_VOICES
                .iter()
                .map(|(id, _)| (*id).to_owned())
                .collect(),
            ProviderKind::OpenAi => parse_openai_voices(config, env("INPX_TTS_VOICES").as_deref()),
        };
        Ok(Arc::new(Self {
            kind,
            url: validated_url,
            api_key: setting("INPX_TTS_API_KEY", "ttsApiKey"),
            model,
            voices,
            limit: bounded_setting("INPX_TTS_CACHE_SIZE_MB", "ttsCacheSizeMb", 4096)
                .max(64)
                .saturating_mul(MIB),
            timeout: Duration::from_millis(bounded_setting(
                "INPX_TTS_TIMEOUT_MS",
                "ttsTimeoutMs",
                3_600_000,
            )),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .dns_resolver(Arc::new(super::net::NoMetadataDnsResolver))
                .build()?,
        }))
    }

    fn http(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut request = self.client.request(
            method,
            format!("{}{path}", self.url.as_deref().expect("speech enabled")),
        );
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }
        request
    }

    fn voices_json(&self) -> Value {
        match self.kind {
            ProviderKind::Silero => Value::Array(
                SILERO_VOICES
                    .iter()
                    .map(|(id, name)| json!({"id": id, "name": name}))
                    .collect(),
            ),
            ProviderKind::OpenAi => Value::Array(
                self.voices
                    .iter()
                    .map(|id| json!({"id": id, "name": openai_voice_label(id)}))
                    .collect(),
            ),
        }
    }
}

impl Speech {
    pub(super) fn new(data: &Path, root: &str, config: &Value) -> Result<Arc<Self>> {
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).map_err(std::io::Error::other)?;
        Ok(Arc::new(Self {
            notices: Default::default(),
            root: format!("{}/reader-audio/", root.trim_end_matches('/')),
            directory: data.join("speech"),
            provider: RwLock::new(Provider::new(config)?),
            signer: Hmac::new_from_slice(&secret).expect("HMAC key"),
            scheduler: Mutex::new(Scheduler::default()),
            parts: Mutex::new(VecDeque::new()),
            openai_speed: Mutex::new(SpeedEstimate::default()),
        }))
    }

    pub(super) fn attach_notifications(&self, state: &Arc<State>) {
        let _ = self.notices.set(Arc::downgrade(state));
    }

    fn notify_ready(&self, owners: Vec<String>, uid: String, id: String) {
        let Some(state) = self.notices.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        let event = json!({"id":format!("audio:{id}"),"kind":"audio","title":"Озвучка книги готова","bookUid":uid,"jobId":id});
        tokio::task::spawn_blocking(move || {
            for owner in owners {
                state.record_notice(&owner, event.clone());
            }
        });
    }

    pub(super) fn configure(&self, provider: Arc<Provider>) {
        *self.provider.write().expect("speech provider") = provider;
        *self.openai_speed.lock().expect("speech speed") = SpeedEstimate::default();
    }

    fn provider(&self) -> Arc<Provider> {
        self.provider.read().expect("speech provider").clone()
    }

    pub(super) fn enabled(&self) -> bool {
        self.provider().url.is_some()
    }

    pub(super) fn provider_name(&self) -> &'static str {
        self.provider().kind.as_str()
    }

    pub(super) fn voices_json(&self) -> Value {
        self.provider().voices_json()
    }

    pub(super) fn supports_options(&self) -> bool {
        self.provider().kind == ProviderKind::Silero
    }

    pub(super) fn request(
        self: &Arc<Self>,
        state: &State,
        owner: &str,
        request: &Value,
    ) -> Result<Value> {
        let action = request["action"].as_str().unwrap_or_default();
        match action {
            "get-reader-audio-status" => {
                let scheduler = self.scheduler.lock().expect("speech scheduler");
                let id = request["jobId"].as_str().unwrap_or_default();
                let job = scheduler
                    .jobs
                    .get(id)
                    .filter(|job| job.owners.contains(owner))
                    .ok_or("Задание озвучки не найдено.")?;
                return Ok(self.describe(&scheduler, id, job));
            }
            "cancel-reader-audio" => return self.cancel(owner, request.get("consumerId")),
            _ => {}
        }
        let preparing = action != "get-reader-audio-plan";
        let consumer = if preparing {
            self.scheduler
                .lock()
                .expect("speech scheduler")
                .consumer(owner, request.get("consumerId"))?
        } else {
            (owner.into(), None)
        };
        if self.cancelled(&consumer) {
            return Ok(json!({"state":"cancelled"}));
        }
        let provider = self.provider();
        if provider.url.is_none() {
            return Err(DISABLED.into());
        }
        if action == "preview-reader-voice" {
            let text = match provider.kind {
                ProviderKind::Silero => request
                    .get("sampleText")
                    .map_or(Some(SAMPLE), Value::as_str)
                    .filter(|text| {
                        text.encode_utf16().count() <= 500 && text.chars().any(plan::russian)
                    })
                    .ok_or("Для пробы введите русский текст, до 500 символов.")?
                    .trim(),
                ProviderKind::OpenAi => request
                    .get("sampleText")
                    .map_or(Some(SAMPLE), Value::as_str)
                    .filter(|text| {
                        text.encode_utf16().count() <= 500
                            && text.chars().any(char::is_alphanumeric)
                    })
                    .ok_or("Для пробы введите текст, до 500 символов.")?
                    .trim(),
            };
            let parts = [SpeechPart {
                title: String::new(),
                text: text.into(),
                chapter_end: true,
                paragraph_end: None,
            }];
            return self.enqueue(
                provider,
                consumer,
                SpeechSelection {
                    book: "voice-preview-v1",
                    index: 0,
                    preview: true,
                },
                &parts,
                Some(&parts),
                request,
            );
        }
        let uid = request["bookUid"]
            .as_str()
            .filter(|uid| !uid.trim().is_empty())
            .ok_or("bookUid is empty")?;
        let mode = match request["mode"].as_str().filter(|mode| !mode.is_empty()) {
            Some(mode) => mode,
            None if preparing => "book",
            None => "online",
        };
        let (path, version) =
            state
                .downloads
                .speech_document(uid, &state.index.catalogue, &state.index.sources())?;
        let parsed = SpeechMode::parse(mode)?;
        let parts = self.parts(&path, &version, parsed)?;
        if !preparing {
            let (chapters, start, characters) = plan::chapters(&parts, &request["anchor"])?;
            let (engine, estimate) = match provider.kind {
                ProviderKind::Silero => Self::metadata(&provider, "/estimate")
                    .ok()
                    .zip(chapters.first())
                    .and_then(|(data, first)| {
                        Some((
                            engine_id(&data)?.to_owned(),
                            self.estimate(&data, first, characters),
                        ))
                    })
                    .unwrap_or_default(),
                ProviderKind::OpenAi => {
                    let engine = openai_engine_id(&provider.model);
                    let estimate = chapters
                        .first()
                        .map(|first| self.local_openai_estimate(first, characters))
                        .unwrap_or(Value::Null);
                    (engine, estimate)
                }
            };
            return Ok(json!({
                "chapters": chapters,
                "characters": characters,
                "startChapter": start,
                "engineId": engine,
                "estimate": estimate,
                "provider": provider.kind.as_str(),
                "voices": provider.voices_json(),
                "supportsOptions": provider.kind == ProviderKind::Silero,
            }));
        }
        if parts.is_empty() {
            return Err("В книге нет текста для озвучки.".into());
        }
        let index = if request["mode"].as_str().is_none_or(str::is_empty) {
            0
        } else {
            request["chapterIndex"]
                .as_f64()
                .filter(|index| {
                    index.fract() == 0.0 && *index >= 0.0 && *index < parts.len() as f64
                })
                .ok_or("Глава озвучки не найдена.")? as usize
        };
        let key = if parsed == SpeechMode::Book {
            uid.to_owned()
        } else {
            format!("{uid}:{mode}:{index}")
        };
        let segments = if provider.kind == ProviderKind::Silero
            && parsed == SpeechMode::Book
            && plan::Options::parse(request.get("options"))?.is_some()
        {
            Some(self.parts(&path, &version, SpeechMode::Chapters)?)
        } else {
            None
        };
        self.enqueue(
            provider,
            consumer,
            SpeechSelection {
                book: &key,
                index,
                preview: false,
            },
            &parts,
            segments.as_deref(),
            request,
        )
    }

    fn parts(&self, path: &Path, version: &str, mode: SpeechMode) -> Result<Arc<[SpeechPart]>> {
        let now = Instant::now();
        {
            let mut cache = self.parts.lock().expect("speech document cache");
            cache.retain(|entry| now.duration_since(entry.used) < PARTS_LIFETIME);
            if let Some(index) = cache
                .iter()
                .position(|entry| entry.version == version && entry.mode == mode)
            {
                let mut entry = cache.remove(index).expect("cached document");
                entry.used = now;
                let result = entry.parts.clone();
                cache.push_back(entry);
                return Ok(result);
            }
        }
        let parts: Arc<[SpeechPart]> = Document::read(path)?.speech_parts(mode)?.into();
        let bytes = parts
            .iter()
            .map(|part| part.text.len() + part.title.len() + size_of::<SpeechPart>())
            .sum();
        let limit = 12 * MIB as usize;
        if bytes <= limit {
            let mut cache = self.parts.lock().expect("speech document cache");
            cache.retain(|entry| entry.version != version || entry.mode != mode);
            let mut used = cache.iter().map(|entry| entry.bytes).sum::<usize>();
            while cache.len() >= 16 || used + bytes > limit {
                used -= cache.pop_front().expect("cached documents").bytes;
            }
            cache.push_back(CachedParts {
                version: version.into(),
                mode,
                parts: parts.clone(),
                bytes,
                used: Instant::now(),
            });
        }
        Ok(parts)
    }

    fn metadata(provider: &Provider, path: &str) -> Result<Value> {
        if provider.url.is_none() {
            return Err(DISABLED.into());
        }
        tokio::runtime::Handle::current().block_on(async {
            let response = provider
                .http(reqwest::Method::GET, path)
                .timeout(META_TIMEOUT)
                .send()
                .await?;
            if path == "/health" && response.status() == StatusCode::NOT_FOUND {
                return Ok(Value::Null);
            }
            response_json(response).await
        })
    }

    fn estimate(&self, data: &Value, first: &Value, characters: usize) -> Value {
        let Some(speed) = plan::number(&data["charactersPerSecond"]).filter(|value| *value > 0.0)
        else {
            return Value::Null;
        };
        let warmup = plan::number(&data["warmupSeconds"])
            .unwrap_or_default()
            .max(0.0);
        self.build_estimate(speed, warmup, data["measured"] == true, first, characters)
    }

    fn local_openai_estimate(&self, first: &Value, characters: usize) -> Value {
        let (speed, measured) = {
            let state = self.openai_speed.lock().expect("speech speed");
            (state.characters_per_second.max(1.0), state.measured)
        };
        self.build_estimate(speed, 0.0, measured, first, characters)
    }

    fn build_estimate(
        &self,
        speed: f64,
        warmup: f64,
        measured: bool,
        first: &Value,
        characters: usize,
    ) -> Value {
        let scheduler = self.scheduler.lock().expect("speech scheduler");
        let pending: f64 = scheduler
            .jobs
            .values()
            .filter(|job| job.state.active())
            .map(|job| job.characters as f64 * (1.0 - job.progress))
            .sum();
        json!({"charactersPerSecond":speed,"warmupSeconds":warmup,
            "firstSeconds":(first["characters"].as_f64().unwrap_or_default()/speed+warmup).ceil(),
            "totalSeconds":(characters as f64/speed+warmup).ceil(),"queueSeconds":(pending/speed).ceil(),
            "measured":measured})
    }

    fn openai_speed(&self) -> f64 {
        self.openai_speed
            .lock()
            .expect("speech speed")
            .characters_per_second
            .max(1.0)
    }

    fn record_openai_speed(&self, observed: f64) {
        if !observed.is_finite() || observed <= 0.0 {
            return;
        }
        let observed = observed.clamp(1.0, 100_000.0);
        let mut state = self.openai_speed.lock().expect("speech speed");
        state.characters_per_second = if state.measured {
            state.characters_per_second * 0.7 + observed * 0.3
        } else {
            observed
        };
        state.measured = true;
    }

    fn cancelled(&self, key: &ConsumerKey) -> bool {
        self.scheduler
            .lock()
            .expect("speech scheduler")
            .is_cancelled(key)
    }

    fn cancel(&self, owner: &str, value: Option<&Value>) -> Result<Value> {
        let mut scheduler = self.scheduler.lock().expect("speech scheduler");
        let key = scheduler.consumer(owner, value)?;
        scheduler
            .consumers
            .get_mut(&key)
            .ok_or("Не указан идентификатор озвучки.")?
            .1 = true;
        let mut cancelled = HashSet::new();
        for (id, job) in &mut scheduler.jobs {
            if job.consumers.remove(&key) && job.consumers.is_empty() && job.state.active() {
                job.state = Phase::Cancelled;
                job.task = None;
                job.cancel.send_replace(true);
                cancelled.insert(id.clone());
            }
        }
        scheduler.queue.retain(|id| !cancelled.contains(id));
        Ok(json!({"state":"cancelled"}))
    }

    fn enqueue(
        self: &Arc<Self>,
        provider: Arc<Provider>,
        key: ConsumerKey,
        selection: SpeechSelection<'_>,
        parts: &[SpeechPart],
        segments: Option<&[SpeechPart]>,
        request: &Value,
    ) -> Result<Value> {
        if self.cancelled(&key) {
            return Ok(json!({"state":"cancelled"}));
        }
        let speaker = request["speaker"]
            .as_str()
            .filter(|speaker| !speaker.is_empty())
            .unwrap_or_else(|| provider.voices.first().map_or("xenia", String::as_str))
            .to_owned();
        if !provider.voices.iter().any(|voice| voice == &speaker) {
            return Err(match provider.kind {
                ProviderKind::Silero => "Неизвестный голос Silero.",
                ProviderKind::OpenAi => "Неизвестный голос озвучки.",
            }
            .into());
        }
        let index = selection.index;
        let part = parts.get(index).ok_or("Глава озвучки не найдена.")?;
        let text = &part.text;
        let (engine, id, attempt, task) = match provider.kind {
            ProviderKind::Silero => {
                let options = plan::Options::parse(request.get("options"))?;
                let segments = options
                    .as_ref()
                    .map(|_| segments.unwrap_or(&parts[index..index + 1]));
                let engine = Self::metadata(&provider, "/health")
                    .ok()
                    .and_then(|data| engine_id(&data).map(str::to_owned))
                    .ok_or("Не удалось проверить сервис Silero. Проверьте контейнер озвучки.")?;
                let id = cache_id(
                    &provider,
                    &speaker,
                    &selection,
                    text,
                    &engine,
                    options.as_ref(),
                    segments,
                )?;
                let attempt = random_id()?;
                let payload = serde_json::to_vec(&Synthesis {
                    text,
                    speaker: &speaker,
                    model: &provider.model,
                    request_id: &attempt,
                    options: options.as_ref(),
                    segments,
                })?;
                if payload.len() as u64 > 16 * MIB {
                    return Err("Текст книги слишком большой для озвучки.".into());
                }
                (
                    engine,
                    id,
                    attempt,
                    SynthesisTask::Silero {
                        payload,
                        options: options.is_some(),
                    },
                )
            }
            ProviderKind::OpenAi => {
                if text.len() as u64 > 16 * MIB {
                    return Err("Текст книги слишком большой для озвучки.".into());
                }
                let chunks = plan::split_openai_chunks(text, OPENAI_CHUNK_CHARS);
                if chunks.is_empty() {
                    return Err("В книге нет текста для озвучки.".into());
                }
                let engine = openai_engine_id(&provider.model);
                let id = cache_id(&provider, &speaker, &selection, text, &engine, None, None)?;
                let attempt = random_id()?;
                (
                    engine,
                    id,
                    attempt,
                    SynthesisTask::OpenAi {
                        speaker: speaker.clone(),
                        chunks,
                    },
                )
            }
        };
        let provider_name = provider.kind.as_str();
        let characters = text.encode_utf16().count();
        let mut scheduler = self.scheduler.lock().expect("speech scheduler");
        if scheduler.is_cancelled(&key) {
            return Ok(json!({"state":"cancelled"}));
        }
        let notification_book = (!selection.preview
            && request["mode"]
                .as_str()
                .is_none_or(|m| m.is_empty() || m == "book"))
        .then(|| selection.book.to_owned());
        let file = self.file(&id);
        if let Some(job) = scheduler.jobs.get_mut(&id)
            && (job.state.active() || job.state == Phase::Ready && file.is_file())
        {
            if job.state == Phase::Ready
                && !job.owners.contains(&key.0)
                && let Some(uid) = &notification_book
            {
                self.notify_ready(vec![key.0.clone()], uid.clone(), id.clone());
            }
            job.owners.insert(key.0.clone());
            job.consumers.insert(key);
            return Ok(self.describe(&scheduler, &id, &scheduler.jobs[&id]));
        }
        let cached = file.is_file();
        if !cached && scheduler.queue.len() + usize::from(scheduler.running) >= 8 {
            return Err("Очередь озвучки заполнена. Повторите позже.".into());
        }
        if scheduler.jobs.len() >= 128 && !scheduler.jobs.contains_key(&id) {
            let oldest = scheduler
                .jobs
                .iter()
                .filter(|(_, job)| !job.state.active())
                .min_by_key(|(_, job)| job.created)
                .map(|(id, _)| id.clone());
            if let Some(oldest) = oldest {
                scheduler.jobs.remove(&oldest);
            }
        }
        if cached {
            touch(&file);
        }
        if cached && let Some(uid) = &notification_book {
            self.notify_ready(vec![key.0.clone()], uid.clone(), id.clone());
        }
        scheduler.jobs.insert(
            id.clone(),
            Job {
                provider: (!cached).then_some(provider),
                provider_name,
                attempt,
                speaker,
                engine,
                state: if cached { Phase::Ready } else { Phase::Queued },
                phase: String::new(),
                progress: if cached { 1.0 } else { 0.0 },
                remaining: None,
                characters,
                owners: HashSet::from([key.0.clone()]),
                notification_book,
                consumers: HashSet::from([key]),
                cancel: watch::channel(false).0,
                task: (!cached).then_some(task),
                created: Instant::now(),
                error: String::new(),
            },
        );
        if !cached {
            if selection.preview {
                scheduler.queue.push_front(id.clone());
            } else {
                scheduler.queue.push_back(id.clone());
            }
            if !scheduler.running {
                scheduler.running = true;
                let service = self.clone();
                tokio::spawn(async move { service.drain().await });
            }
        }
        Ok(self.describe(&scheduler, &id, &scheduler.jobs[&id]))
    }

    fn describe(&self, scheduler: &Scheduler, id: &str, job: &Job) -> Value {
        let mut state = scheduler.describe(id, job);
        state["speaker"] = job.speaker.as_str().into();
        state["engineId"] = job.engine.as_str().into();
        state["provider"] = job.provider_name.into();
        if job.state == Phase::Ready {
            let expires = now_ms() as u64 + LIFETIME.as_millis() as u64;
            let signature = self.signature(id, &expires.to_string());
            state["url"] = format!("{}{id}.mp3?access={expires}.{signature}", self.root).into();
        }
        state
    }

    pub(super) fn tasks(&self, owner: &str, admin: bool) -> Vec<Value> {
        let scheduler = self.scheduler.lock().expect("speech scheduler");
        let mut jobs = scheduler
            .jobs
            .iter()
            .filter(|(_, job)| admin || job.owners.contains(owner))
            .collect::<Vec<_>>();
        jobs.sort_by_key(|(_, job)| job.created);
        jobs.into_iter()
            .map(|(id, job)| {
                let mut state = scheduler.describe(id, job);
                state["kind"] = "speech".into();
                state["title"] = "Озвучка книги".into();
                state
            })
            .collect()
    }

    pub(super) fn matches(&self, path: &str) -> bool {
        path.starts_with(&self.root)
    }

    pub(super) fn playback(
        &self,
        request: &Request<Incoming>,
    ) -> std::result::Result<Prepared, StatusCode> {
        let missing = StatusCode::NOT_FOUND;
        let id = request
            .uri()
            .path()
            .strip_prefix(&self.root)
            .and_then(|name| name.strip_suffix(".mp3"))
            .filter(|id| valid_id(id))
            .ok_or(missing)?;
        let mut query =
            url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
                .filter(|(key, _)| key == "access");
        let (_, token) = query.next().ok_or(missing)?;
        let (expires, signature) = token.split_once('.').ok_or(missing)?;
        let now = now_ms() as u64;
        if query.next().is_some()
            || expires.len() != 13
            || !expires.bytes().all(|byte| byte.is_ascii_digit())
            || !expires
                .parse::<u64>()
                .is_ok_and(|time| (now..=now + LIFETIME.as_millis() as u64).contains(&time))
            || !valid_id(signature)
            || !signature
                .as_bytes()
                .ct_eq(self.signature(id, expires).as_bytes())
                .to_bool()
        {
            return Err(missing);
        }
        let path = self.file(id);
        let touched = path.clone();
        tokio::task::spawn_blocking(move || touch(&touched));
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/mpeg"));
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        Ok(Prepared::File {
            path,
            headers,
            receipt: None,
        })
    }

    fn signature(&self, id: &str, expires: &str) -> String {
        let mut mac = self.signer.clone();
        mac.update(id.as_bytes());
        mac.update(b":");
        mac.update(expires.as_bytes());
        hex(&mac.finalize().into_bytes())
    }

    fn file(&self, id: &str) -> PathBuf {
        self.directory.join(format!("{id}.mp3"))
    }

    async fn drain(self: Arc<Self>) {
        loop {
            let work = {
                let mut scheduler = self.scheduler.lock().expect("speech scheduler");
                let Some(id) = scheduler.queue.pop_front() else {
                    scheduler.running = false;
                    return;
                };
                let job = scheduler.jobs.get_mut(&id).expect("queued job");
                job.state = Phase::Generating;
                Work {
                    provider: job.provider.take().expect("queued speech provider"),
                    id,
                    attempt: job.attempt.clone(),
                    engine: job.engine.clone(),
                    task: job.task.take().expect("queued synthesis task"),
                    cancel: job.cancel.subscribe(),
                }
            };
            let target = self.file(&work.id);
            let temporary = self
                .directory
                .join(format!("{}.{}.partial", work.id, work.attempt));
            let id = work.id.clone();
            let attempt = work.attempt.clone();
            let provider_name = work.provider.kind.as_str();
            let result = self.generate(work, &temporary).await;
            let should_publish = result.is_ok() && {
                let scheduler = self.scheduler.lock().unwrap_or_else(|e| e.into_inner());
                scheduler
                    .jobs
                    .get(&id)
                    .is_some_and(|job| job.attempt == attempt && job.state != Phase::Cancelled)
            };
            let mut published = false;
            let outcome = match result {
                Ok(()) if should_publish => match tokio::fs::rename(&temporary, &target).await {
                    Ok(()) => {
                        published = true;
                        Ok(())
                    }
                    Err(_) => Err("Не удалось сохранить аудиофайл.".to_owned()),
                },
                other => other,
            };
            let mut keep_target = false;
            {
                let mut scheduler = self.scheduler.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(job) = scheduler.jobs.get_mut(&id)
                    && job.attempt == attempt
                    && job.state != Phase::Cancelled
                {
                    match outcome {
                        Ok(()) => {
                            job.state = Phase::Ready;
                            keep_target = true;
                            if let Some(uid) = &job.notification_book {
                                self.notify_ready(
                                    job.owners.iter().cloned().collect(),
                                    uid.clone(),
                                    id.clone(),
                                );
                            }
                        }
                        Err(error) => {
                            job.state = Phase::Error;
                            job.error = error;
                            super::logging::warn_limited(
                                "inpx::speech",
                                "synthesis-failed",
                                format_args!("provider={provider_name}"),
                            );
                        }
                    }
                    job.remaining = None;
                }
            }
            if published && !keep_target {
                let _ = tokio::fs::remove_file(&target).await;
            }
            let _ = tokio::fs::remove_file(&temporary).await;
        }
    }

    async fn generate(&self, work: Work, temporary: &Path) -> std::result::Result<(), String> {
        let limit = work.provider.limit;
        let used = self.clean_cache(limit - limit / 5).await?;
        if used >= limit {
            return Err(
                "Кэш озвучки заполнен. Увеличьте INPX_TTS_CACHE_SIZE_MB или повторите позже."
                    .into(),
            );
        }
        let available = limit - used;
        let Work {
            provider,
            id,
            attempt,
            engine,
            task,
            mut cancel,
        } = work;
        if *cancel.borrow() {
            return Ok(());
        }
        match task {
            SynthesisTask::Silero { payload, options } => {
                let progress_path = format!("/jobs/{attempt}");
                let mut worker = Box::pin(Self::synthesize(
                    &provider,
                    payload,
                    &engine,
                    options,
                    temporary,
                    available,
                    cancel.clone(),
                ));
                let tracking = self.track(&provider, &id, &attempt, &progress_path);
                tokio::pin!(tracking);
                tokio::select! {
                    biased;
                    result = &mut worker => result,
                    _ = cancel.changed() => {
                        // Let Silero release its single worker even with older containers
                        // that only implement synthesis.
                        let cancellation = provider.http(reqwest::Method::POST, &format!("{progress_path}/cancel"))
                            .timeout(META_TIMEOUT).send();
                        tokio::pin!(cancellation);
                        tokio::select! {
                            result = &mut worker => result,
                            _ = &mut cancellation => worker.await,
                        }
                    }
                    _ = &mut tracking => unreachable!("progress polling ends with the job"),
                }
            }
            SynthesisTask::OpenAi { speaker, chunks } => {
                self.synthesize_openai(
                    OpenAiWork {
                        provider,
                        id,
                        attempt,
                        speaker,
                        chunks,
                        cancel,
                    },
                    temporary,
                    available,
                )
                .await
            }
        }
    }

    async fn synthesize_openai(
        &self,
        mut work: OpenAiWork,
        temporary: &Path,
        available: u64,
    ) -> std::result::Result<(), String> {
        let started = Instant::now();
        let deadline = started + work.provider.timeout;
        let total_chars: usize = work
            .chunks
            .iter()
            .map(|chunk| chunk.encode_utf16().count())
            .sum::<usize>()
            .max(1);
        let initial_speed = self.openai_speed();
        {
            let mut scheduler = self.scheduler.lock().expect("speech scheduler");
            if let Some(job) = scheduler.jobs.get_mut(&work.id)
                && job.attempt == work.attempt
                && job.state == Phase::Generating
            {
                job.phase = "generating".into();
                job.remaining = Some((total_chars as f64 / initial_speed).max(0.0));
            }
        }
        let storage = |_| "Не удалось сохранить аудиофайл.".to_owned();
        let mut file = tokio::fs::File::create(temporary).await.map_err(storage)?;
        let path = openai_speech_path(work.provider.url.as_deref().expect("speech enabled"));
        let mut written = 0u64;
        let mut done_chars = 0usize;
        let mut scratch = Vec::new();
        for (chunk_idx, chunk_text) in work.chunks.iter().enumerate() {
            if *work.cancel.borrow() {
                return Ok(());
            }
            let Some(remaining_timeout) = deadline.checked_duration_since(Instant::now()) else {
                return Err("Истекло время подготовки аудио.".into());
            };
            let body = serde_json::to_vec(&OpenAiSpeechRequest {
                model: &work.provider.model,
                input: chunk_text,
                voice: &work.speaker,
                response_format: "mp3",
            })
            .map_err(|_| "Не удалось сформировать запрос к сервису озвучки.".to_owned())?;
            let send_fut = work
                .provider
                .http(reqwest::Method::POST, path)
                .header(header::CONTENT_TYPE, "application/json")
                .timeout(remaining_timeout)
                .body(body)
                .send();
            let mut response = tokio::select! {
                biased;
                _ = work.cancel.changed() => return Ok(()),
                res = send_fut => res.map_err(|error| transport_error(error, ProviderKind::OpenAi))?,
            };
            if *work.cancel.borrow() {
                return Ok(());
            }
            if !response.status().is_success() {
                return Err(format!(
                    "Ошибка сервиса озвучки (HTTP {}). Проверьте его журнал.",
                    response.status().as_u16()
                ));
            }
            if !valid_openai_audio_content_type(response.headers()) {
                return Err("Сервис озвучки вернул некорректный аудиофайл.".into());
            }
            let mut stripper = (chunk_idx > 0).then(plan::Id3v2Stripper::new);
            let mut chunk_written = 0u64;
            loop {
                if *work.cancel.borrow() {
                    return Ok(());
                }
                let next_chunk = tokio::select! {
                    biased;
                    _ = work.cancel.changed() => return Ok(()),
                    res = response.chunk() => res.map_err(|error| transport_error(error, ProviderKind::OpenAi))?,
                };
                let Some(net_chunk) = next_chunk else {
                    break;
                };
                if *work.cancel.borrow() {
                    return Ok(());
                }
                if let Some(stripper) = stripper.as_mut() {
                    if stripper.is_passthrough() {
                        write_limited(
                            &mut file,
                            &net_chunk,
                            &mut written,
                            &mut chunk_written,
                            available,
                        )
                        .await?;
                    } else {
                        scratch.clear();
                        stripper.feed(&net_chunk, |slice| {
                            scratch.extend_from_slice(slice);
                            Ok(())
                        })?;
                        if !scratch.is_empty() {
                            write_limited(
                                &mut file,
                                &scratch,
                                &mut written,
                                &mut chunk_written,
                                available,
                            )
                            .await?;
                        }
                    }
                } else {
                    write_limited(
                        &mut file,
                        &net_chunk,
                        &mut written,
                        &mut chunk_written,
                        available,
                    )
                    .await?;
                }
            }
            if let Some(stripper) = stripper.as_mut() {
                scratch.clear();
                stripper.finish(|slice| {
                    scratch.extend_from_slice(slice);
                    Ok(())
                })?;
                if !scratch.is_empty() {
                    write_limited(
                        &mut file,
                        &scratch,
                        &mut written,
                        &mut chunk_written,
                        available,
                    )
                    .await?;
                }
            }
            if chunk_written == 0 {
                return Err("Сервис озвучки вернул пустой аудиофайл.".into());
            }
            done_chars += chunk_text.encode_utf16().count();
            let elapsed = started.elapsed().as_secs_f64().max(0.01);
            let progress = (done_chars as f64 / total_chars as f64).clamp(0.0, 1.0);
            let remaining = if done_chars < total_chars {
                Some(
                    ((total_chars - done_chars) as f64 * elapsed / done_chars.max(1) as f64)
                        .max(0.0),
                )
            } else {
                Some(0.0)
            };
            let mut scheduler = self.scheduler.lock().expect("speech scheduler");
            if let Some(job) = scheduler.jobs.get_mut(&work.id)
                && job.attempt == work.attempt
                && job.state == Phase::Generating
            {
                job.phase = "generating".into();
                job.progress = job.progress.max(progress);
                job.remaining = remaining;
            }
        }
        if *work.cancel.borrow() {
            return Ok(());
        }
        if written == 0 {
            return Err("Сервис озвучки вернул пустой аудиофайл.".into());
        }
        file.flush().await.map_err(storage)?;
        let elapsed = started.elapsed().as_secs_f64().max(0.01);
        self.record_openai_speed(total_chars as f64 / elapsed);
        Ok(())
    }

    async fn track(&self, provider: &Provider, id: &str, attempt: &str, path: &str) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        loop {
            if let Ok(response) = provider
                .http(reqwest::Method::GET, path)
                .timeout(Duration::from_secs(3))
                .send()
                .await
                && let Ok(data) = response_json(response).await
            {
                let mut scheduler = self.scheduler.lock().expect("speech scheduler");
                if let Some(job) = scheduler.jobs.get_mut(id)
                    && job.attempt == attempt
                    && job.state == Phase::Generating
                {
                    job.phase = data["state"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(80)
                        .collect();
                    if let Some(progress) = plan::number(&data["progress"]) {
                        job.progress = job.progress.max(progress.clamp(0.0, 1.0));
                    }
                    job.remaining = data["remainingSeconds"]
                        .as_f64()
                        .map(|seconds| seconds.max(0.0));
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    async fn synthesize(
        provider: &Provider,
        payload: Vec<u8>,
        engine: &str,
        options: bool,
        temporary: &Path,
        available: u64,
        cancel: watch::Receiver<bool>,
    ) -> std::result::Result<(), String> {
        let mut response = provider
            .http(reqwest::Method::POST, "/synthesize")
            .header(header::CONTENT_TYPE, "application/json")
            .timeout(provider.timeout)
            .body(payload)
            .send()
            .await
            .map_err(|error| transport_error(error, ProviderKind::Silero))?;
        if *cancel.borrow() {
            return Ok(());
        }
        if !response.status().is_success() {
            return Err(format!(
                "Ошибка сервиса Silero (HTTP {}). Проверьте его журнал.",
                response.status().as_u16()
            ));
        }
        let headers = response.headers();
        let actual = headers
            .get("x-inpx-speech-engine")
            .and_then(|value| value.to_str().ok());
        let expected = if engine.is_empty() { "builtin" } else { engine };
        if (!engine.is_empty() || actual.is_some()) && actual != Some(expected) {
            return Err(
                "Способ расстановки ударений изменился. Повторите подготовку аудио.".into(),
            );
        }
        if options
            && headers
                .get("x-inpx-speech-options")
                .is_none_or(|value| value != "1")
        {
            return Err("Обновите контейнер Silero: он не поддерживает настройки озвучки.".into());
        }
        if !headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|mime| mime.starts_with("audio/mpeg"))
        {
            return Err("Silero вернул некорректный аудиофайл.".into());
        }
        let storage = |_| "Не удалось сохранить аудиофайл.".to_owned();
        let mut file = tokio::fs::File::create(temporary).await.map_err(storage)?;
        let mut bytes = 0;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| transport_error(error, ProviderKind::Silero))?
        {
            if *cancel.borrow() {
                return Ok(());
            }
            bytes += chunk.len() as u64;
            if bytes > available {
                return Err("Недостаточно места в кэше озвучки.".into());
            }
            file.write_all(&chunk).await.map_err(storage)?;
        }
        if bytes == 0 {
            return Err("Silero вернул пустой аудиофайл.".into());
        }
        file.flush().await.map_err(storage)
    }

    async fn clean_cache(&self, target: u64) -> std::result::Result<u64, String> {
        let directory = self.directory.clone();
        tokio::task::spawn_blocking(move || {
            fs::create_dir_all(&directory)?;
            let mut size = 0u64;
            let mut files = Vec::new();
            for entry in fs::read_dir(directory)?.flatten() {
                let path = entry.path();
                if path.extension() != Some(OsStr::new("mp3"))
                    || !path
                        .file_stem()
                        .and_then(OsStr::to_str)
                        .is_some_and(valid_id)
                {
                    continue;
                }
                if let Ok(metadata) = entry.metadata()
                    && metadata.is_file()
                {
                    size = size.saturating_add(metadata.len());
                    if let Ok(when) = metadata.modified()
                        && when.elapsed().is_ok_and(|age| age >= LIFETIME)
                    {
                        files.push((when, metadata.len(), path));
                    }
                }
            }
            files.sort_unstable_by_key(|(when, _, _)| *when);
            for (_, bytes, path) in files {
                if size <= target {
                    break;
                }
                if fs::remove_file(&path).is_ok() {
                    size = size.saturating_sub(bytes);
                }
            }
            Ok::<_, std::io::Error>(size)
        })
        .await
        .map_err(|_| "Кэш озвучки недоступен.".to_owned())?
        .map_err(|_| "Кэш озвучки недоступен.".to_owned())
    }
}

impl Scheduler {
    fn consumer(&mut self, owner: &str, value: Option<&Value>) -> Result<ConsumerKey> {
        let Some(value) = value else {
            return Ok((owner.into(), None));
        };
        let id = value
            .as_str()
            .filter(|id| {
                (16..=128).contains(&id.len())
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
            .ok_or("Некорректный идентификатор озвучки.")?;
        let key = (owner.into(), Some(id.into()));
        let now = Instant::now();
        self.consumers.retain(|key, (used, _)| {
            now.duration_since(*used) < CONSUMER_LIFETIME
                || self
                    .jobs
                    .values()
                    .any(|job| job.state.active() && job.consumers.contains(key))
        });
        if self.consumers.len() >= 4096 && !self.consumers.contains_key(&key) {
            return Err("Слишком много запросов озвучки. Повторите позже.".into());
        }
        self.consumers.entry(key.clone()).or_insert((now, false)).0 = now;
        Ok(key)
    }

    fn is_cancelled(&self, key: &ConsumerKey) -> bool {
        self.consumers
            .get(key)
            .is_some_and(|(_, cancelled)| *cancelled)
    }

    fn describe(&self, id: &str, job: &Job) -> Value {
        let queue_position = self
            .queue
            .iter()
            .position(|queued| queued == id)
            .map_or(0, |position| position + 1);
        json!({"id":id,"state":job.state,"error":job.error,"phase":job.phase,
            "progress":if job.state == Phase::Ready { 1.0 } else { job.progress.min(0.99) },
            "remainingSeconds":job.remaining,"queuePosition":queue_position})
    }
}

fn cache_id(
    provider: &Provider,
    speaker: &str,
    selection: &SpeechSelection<'_>,
    text: &str,
    engine: &str,
    options: Option<&plan::Options>,
    segments: Option<&[SpeechPart]>,
) -> Result<String> {
    let SpeechSelection {
        book,
        index,
        preview,
    } = *selection;
    let prefix = match provider.kind {
        ProviderKind::Silero => "silero-mp3-v1",
        ProviderKind::OpenAi => "openai-mp3-v1",
    };
    let mut key = vec![
        json!(prefix),
        json!(&provider.model),
        json!(speaker),
        json!(book),
        json!(text),
    ];
    let mut bytes = serde_json::to_vec(&key)?;
    if let Some(options) = options {
        bytes.pop();
        bytes.extend_from_slice(b",\"speech-options-v1\",");
        serde_json::to_writer(&mut bytes, options)?;
        bytes.push(b',');
        let segments = segments.expect("custom options have segments");
        if preview {
            serde_json::to_writer(&mut bytes, segments)?;
        } else {
            let start = if book.ends_with(&format!(":{index}")) {
                index
            } else {
                0
            };
            let parts = segments
                .iter()
                .enumerate()
                .map(|(index, part)| CachedSegment {
                    index: start + index,
                    title: &part.title,
                    part,
                })
                .collect::<Vec<_>>();
            serde_json::to_writer(&mut bytes, &parts)?;
        }
        bytes.push(b']');
    }
    if !engine.is_empty() {
        key.clear();
        key.extend([json!("speech-engine-v1"), json!(engine)]);
        bytes.pop();
        bytes.push(b',');
        bytes.extend_from_slice(&serde_json::to_vec(&key)?[1..]);
    }
    Ok(hex(&Sha256::digest(bytes)))
}

fn parse_openai_voices(config: &Value, env_value: Option<&str>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut voices = Vec::new();
    let mut push_voice = |raw: &str| {
        let voice = raw.trim();
        if !voice.is_empty()
            && voice.len() <= 128
            && !voice.chars().any(char::is_control)
            && seen.insert(voice.to_owned())
        {
            voices.push(voice.to_owned());
        }
    };
    if let Some(raw) = env_value {
        for item in raw.split(',') {
            push_voice(item);
        }
    } else if let Some(raw) = config["ttsVoices"].as_str() {
        for item in raw.split(',') {
            push_voice(item);
        }
    } else if let Some(items) = config["ttsVoices"].as_array() {
        for item in items.iter().filter_map(Value::as_str) {
            push_voice(item);
        }
    }
    if voices.is_empty() {
        OPENAI_DEFAULT_VOICES
            .iter()
            .map(|voice| (*voice).to_owned())
            .collect()
    } else {
        voices
    }
}

fn openai_voice_label(id: &str) -> &str {
    match id {
        "alloy" => "Alloy",
        "echo" => "Echo",
        "fable" => "Fable",
        "onyx" => "Onyx",
        "nova" => "Nova",
        "shimmer" => "Shimmer",
        other => other,
    }
}

fn openai_speech_path(base_url: &str) -> &'static str {
    if base_url.ends_with("/v1/audio/speech") {
        ""
    } else if base_url.ends_with("/v1") {
        "/audio/speech"
    } else {
        "/v1/audio/speech"
    }
}

fn openai_engine_id(model: &str) -> String {
    if !model.is_empty()
        && model.len() <= 100
        && model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":._-".contains(&byte))
    {
        format!("openai:{model}")
    } else {
        let digest = hex(&Sha256::digest(model.as_bytes()));
        format!("openai:{}", &digest[..16])
    }
}

fn valid_openai_audio_content_type(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|mime| mime.split(';').next())
        .map(str::trim)
        .is_some_and(|mime| {
            mime.eq_ignore_ascii_case("audio/mpeg")
                || mime.eq_ignore_ascii_case("audio/mp3")
                || mime.eq_ignore_ascii_case("audio/x-mpeg")
                || mime.eq_ignore_ascii_case("application/octet-stream")
        })
}

async fn write_limited(
    file: &mut tokio::fs::File,
    data: &[u8],
    total_written: &mut u64,
    chunk_written: &mut u64,
    available: u64,
) -> std::result::Result<(), String> {
    let next = total_written.saturating_add(data.len() as u64);
    if next > available {
        return Err("Недостаточно места в кэше озвучки.".into());
    }
    file.write_all(data)
        .await
        .map_err(|_| "Не удалось сохранить аудиофайл.".to_owned())?;
    *total_written = next;
    *chunk_written = chunk_written.saturating_add(data.len() as u64);
    Ok(())
}

fn engine_id(data: &Value) -> Option<&str> {
    let value = data["cacheIdentity"]
        .as_str()
        .or_else(|| data["cacheIdentity"].is_null().then_some(""))?;
    (value.len() <= 120
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":._-".contains(&byte)))
    .then_some(value)
}

fn valid_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn random_id() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(output, "{byte:02x}").expect("hex");
    }
    output
}

fn touch(path: &Path) {
    if let Ok(file) = File::options().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

async fn response_json(mut response: reqwest::Response) -> Result<Value> {
    response = response.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > 64 * 1024 {
            return Err("Ответ Silero слишком большой.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn transport_error(error: reqwest::Error, kind: ProviderKind) -> String {
    if error.is_timeout() {
        "Истекло время подготовки аудио.".into()
    } else {
        match kind {
            ProviderKind::Silero => "Сервис Silero недоступен. Проверьте контейнер озвучки.".into(),
            ProviderKind::OpenAi => "Сервис озвучки недоступен. Проверьте INPX_TTS_URL.".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_defaults_and_openai_config() {
        let silero = Provider::from_lookup(
            &json!({"ttsEnabled": true, "ttsUrl": "http://127.0.0.1:8000/"}),
            |_| None,
        )
        .unwrap();
        assert_eq!(silero.kind.as_str(), "silero");
        assert_eq!(silero.model, "v5_6_ru");
        assert_eq!(silero.url.as_deref(), Some("http://127.0.0.1:8000"));
        assert_eq!(
            silero.voices,
            ["xenia", "kseniya", "baya", "aidar", "eugene"]
        );

        let openai = Provider::from_lookup(
            &json!({
                "ttsEnabled": true,
                "ttsProvider": "openai",
                "ttsUrl": "http://127.0.0.1:8880/"
            }),
            |_| None,
        )
        .unwrap();
        assert_eq!(openai.kind.as_str(), "openai");
        assert_eq!(openai.model, "tts-1");
        assert_eq!(openai.voices, OPENAI_DEFAULT_VOICES);

        let custom = Provider::from_lookup(&json!({}), |name| match name {
            "INPX_TTS_ENABLED" => Some("true".into()),
            "INPX_TTS_PROVIDER" => Some("OpenAI".into()),
            "INPX_TTS_URL" => Some("http://127.0.0.1:8880/v1/".into()),
            "INPX_TTS_MODEL" => Some("kokoro".into()),
            "INPX_TTS_VOICES" => Some(" af_heart, alloy , af_heart , ".into()),
            "INPX_TTS_API_KEY" => Some("secret-token".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(custom.kind.as_str(), "openai");
        assert_eq!(custom.model, "kokoro");
        assert_eq!(custom.api_key, "secret-token");
        assert_eq!(custom.voices, ["af_heart", "alloy"]);
        assert_eq!(
            custom.voices_json(),
            json!([{"id":"af_heart","name":"af_heart"},{"id":"alloy","name":"Alloy"}])
        );
    }

    #[test]
    fn provider_rejects_unknown_kind_and_metadata_ssrf() {
        assert!(Provider::from_lookup(&json!({"ttsProvider": "unknown"}), |_| None).is_err());
        assert!(
            Provider::from_lookup(
                &json!({
                    "ttsEnabled": true,
                    "ttsProvider": "openai",
                    "ttsUrl": "http://169.254.169.254"
                }),
                |_| None,
            )
            .is_err()
        );
        assert!(
            Provider::from_lookup(
                &json!({
                    "ttsEnabled": true,
                    "ttsProvider": "openai",
                    "ttsUrl": "http://metadata.google.internal"
                }),
                |_| None,
            )
            .is_err()
        );
    }

    #[test]
    fn openai_path_engine_and_cache_isolation() {
        assert_eq!(openai_speech_path("http://host:8880"), "/v1/audio/speech");
        assert_eq!(openai_speech_path("http://host:8880/v1"), "/audio/speech");
        assert_eq!(openai_speech_path("http://host:8880/v1/audio/speech"), "");
        assert_eq!(openai_engine_id("tts-1"), "openai:tts-1");
        assert!(openai_engine_id("model with spaces").starts_with("openai:"));

        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("audio/mpeg; charset=binary"),
        );
        assert!(valid_openai_audio_content_type(&headers));
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        assert!(valid_openai_audio_content_type(&headers));
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        assert!(!valid_openai_audio_content_type(&headers));

        let silero = Provider::from_lookup(
            &json!({"ttsEnabled": true, "ttsUrl": "http://127.0.0.1:8000", "ttsModel": "same"}),
            |_| None,
        )
        .unwrap();
        let openai = Provider::from_lookup(
            &json!({
                "ttsEnabled": true,
                "ttsProvider": "openai",
                "ttsUrl": "http://127.0.0.1:8880",
                "ttsModel": "same"
            }),
            |_| None,
        )
        .unwrap();
        let selection = SpeechSelection {
            book: "book-1",
            index: 0,
            preview: false,
        };
        let s_id = cache_id(&silero, "alloy", &selection, "Hello", "", None, None).unwrap();
        let o_id = cache_id(&openai, "alloy", &selection, "Hello", "", None, None).unwrap();
        assert_ne!(s_id, o_id);
    }
}
