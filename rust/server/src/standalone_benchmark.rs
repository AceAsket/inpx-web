use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http_body_util::BodyExt;
use inpx_catalog::{
    Result,
    book_audit::{self, Outcome},
    book_delivery::{Book, LocalBooks},
    legacy_library_files::MissingDecoder,
    library_sources::Source,
    reader_document::Document,
    standalone_catalogue::Catalogue,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Job, SOURCE_CHANGED, State, percentile, process, timestamp};
use crate::standalone::resources::{Budget, Kind, Limits, Policy, Profile as Candidate};
use crate::standalone_access::BrowserProfileRequest;

const MIB: u64 = 1024 * 1024;
const MIN_READERS: usize = 4;
const ROUNDS: usize = 6;
const RESPONSE_MS: f64 = 100.0;
const TIMER_MS: f64 = 100.0;
const TIMEOUT_MS: f64 = 250.0;
const MEMORY_RATIO: f64 = 0.85;
const PERFORMANCE_RATIO: f64 = 0.75;
const MIN_GAIN_RATIO: f64 = 0.15;
const MIN_GAIN_MS: f64 = 20.0;
const REQUIRED_WINS: usize = ROUNDS - 1;
const MIN_PROBES: u64 = 5;
const TIMEOUT: &str = "Проверка остановлена по лимиту времени";
const MEMORY: &str = "Сервер остановил проверку, чтобы сохранить запас памяти. Настройки не изменились. Если памяти мало, используйте «Бережный» или повторите проверку, когда сервер свободен.";

pub(super) struct Benchmark {
    file: PathBuf,
    report: Mutex<Value>,
    job: Mutex<Option<Arc<Job>>>,
}

pub(in crate::standalone) fn hardware() -> (usize, Option<u64>) {
    let machine = Machine::sample();
    (machine.cpu, machine.limit)
}

struct Machine {
    cpu: usize,
    scope: &'static str,
    limit: Option<u64>,
    used: Option<u64>,
    available: Option<u64>,
    cpu_us: Option<u64>,
    process_cpu: Option<(f64, f64)>,
}

impl Machine {
    fn sample() -> Self {
        let cpu = std::thread::available_parallelism().map_or(1, |count| count.get());
        let machine = Self {
            cpu,
            scope: "process",
            limit: None,
            used: process::rss(),
            available: None,
            cpu_us: None,
            process_cpu: process::cpu(),
        };
        #[cfg(target_os = "linux")]
        let machine = machine.with_linux_metrics();
        machine
    }

    #[cfg(target_os = "linux")]
    fn with_linux_metrics(mut self) -> Self {
        use std::fs;
        let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let field = |key| {
            meminfo
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .and_then(|line| line.split_whitespace().next()?.parse::<u64>().ok())
                .and_then(|kb| kb.checked_mul(1024))
        };
        let host_limit = field("MemTotal:");
        let host_available = field("MemAvailable:");
        let read = |file: &str| fs::read_to_string(Path::new("/sys/fs/cgroup").join(file)).ok();
        let number = |file: &str| read(file).and_then(|value| value.trim().parse::<u64>().ok());
        if let Some(quota) = read("cpu.max").and_then(|value| {
            let (quota, period) = value.trim().split_once(' ')?;
            let period = period.trim().parse::<u64>().ok()?.max(1);
            Some(quota.parse::<u64>().ok()?.div_ceil(period))
        }) {
            self.cpu = self.cpu.min(quota.max(1) as usize);
        }
        if let (Some(limit), Some(used)) = (number("memory.max"), number("memory.current"))
            && limit > 0
            && host_limit.is_none_or(|host| limit <= host)
        {
            self.scope = "cgroup";
            self.limit = Some(limit);
            // Same working set as docker stats. A recently scanned library
            // can fill the entire cgroup with reclaimable file pages.
            let inactive = read("memory.stat")
                .and_then(|stats| {
                    stats.lines().find_map(|line| {
                        line.strip_prefix("inactive_file ")?
                            .trim()
                            .parse::<u64>()
                            .ok()
                    })
                })
                .filter(|bytes| *bytes < used)
                .unwrap_or(0);
            self.used = Some(used - inactive);
            self.available = Some(limit.saturating_sub(used - inactive));
            self.cpu_us = read("cpu.stat").and_then(|status| {
                status.lines().find_map(|line| {
                    line.strip_prefix("usage_usec ")
                        .and_then(|value| value.trim().parse().ok())
                })
            });
        } else {
            self.limit = host_limit;
            self.available = host_available;
        }
        self
    }

    fn view(&self) -> Value {
        json!({"cpu":self.cpu,"memoryScope":self.scope,"memoryLimit":self.limit,"memoryUsed":self.used,
            "memoryAvailable":self.available,"cpuUsageUs":self.cpu_us})
    }

    fn ratio(&self) -> Option<f64> {
        if self.scope != "cgroup" {
            return None;
        }
        Some(self.used? as f64 / self.limit?.max(1) as f64)
    }

    fn pressure(&self) -> bool {
        self.ratio().is_some_and(|ratio| ratio >= 0.90)
            || self.available.is_some_and(|bytes| bytes < 128 * MIB)
    }

    fn can_sample_seven_zip(&self) -> bool {
        // A 7z PPMd dictionary can take 256 MiB in a single allocation,
        // faster than our pressure sampler can stop the run.
        self.available.is_none_or(|free| free >= (256 + 64) * MIB)
    }

    fn cpu_millis_since(&self, before: &Self) -> Option<f64> {
        // Compare snapshots of the same counter, even if cpu.stat became unavailable.
        if let (Some(end), Some(start)) = (self.cpu_us, before.cpu_us) {
            return end.checked_sub(start).map(|us| us as f64 / 1000.0);
        }
        let (user, system) = self.process_cpu?;
        let (old_user, old_system) = before.process_cpu?;
        let elapsed = (user - old_user) + (system - old_system);
        (elapsed >= 0.0).then_some(elapsed * 1000.0)
    }
}

struct Settings {
    enabled: bool,
    timeout: u64,
    budget: Policy,
}

impl Settings {
    fn new(budget: &Arc<Budget>, config: &Value) -> Self {
        Self {
            enabled: std::env::var("INPX_RESOURCE_BENCH_ENABLED")
                .map_or(config["resourceBenchEnabled"] != false, |value| {
                    value != "false"
                }),
            timeout: environment_number(
                "INPX_RESOURCE_BENCH_TIMEOUT_MS",
                config["resourceBenchTimeoutMs"].as_u64().unwrap_or(60_000),
            )
            .clamp(10000, 180000),
            budget: budget.policy(),
        }
    }

    fn select(&self, mode: &str, options: &Value) -> Result<Vec<Candidate>> {
        match mode {
            "compare" => Ok(self
                .budget
                .profiles
                .iter()
                .filter(|profile| profile.id != "unlimited")
                .cloned()
                .collect()),
            "profile" => Ok(vec![
                self.budget
                    .profiles
                    .iter()
                    .find(|item| options["profileId"] == item.id)
                    .ok_or("Выберите стандартный профиль для проверки")?
                    .clone(),
            ]),
            "custom" => {
                let mut limits = options["limits"].clone();
                if let Some(fields) = limits.as_object_mut() {
                    // Older test clients sent only the four foreground limits.
                    fields.entry("background").or_insert(json!(1));
                }
                Ok(vec![Candidate {
                    id: "custom",
                    name: "Свои значения",
                    limits: Limits::custom(&limits, self.budget.hard_max)?,
                }])
            }
            _ => Err("Неизвестный режим проверки".into()),
        }
    }

    fn view(&self) -> Value {
        let policy = &self.budget;
        json!({"native":true,"requested":policy.requested,"storedProfile":policy.stored,"selected":policy.selected.id,"automatic":policy.automatic,
            "limits":policy.selected.limits,"hardMax":policy.hard_max,"profiles":policy.profiles,
            "customLimits":policy.custom_limits,"overrides":policy.overrides,"fileConversionLimit":policy.file_conversion_limit,
            "benchmarkEnabled":self.enabled,"benchmarkTimeoutMs":self.timeout,"launchEnv":policy.launch_env})
    }
}

impl Benchmark {
    pub(super) fn new(data: &Path) -> Self {
        let file = data.join("resource-benchmark.json");
        let report: Value = File::open(&file)
            .ok()
            .and_then(|file| serde_json::from_reader(BufReader::new(file.take(256 * 1024))).ok())
            .unwrap_or(Value::Null);
        let report = if report["schema"] == 2
            && report["rows"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty() && rows.len() <= 3)
        {
            report
        } else {
            Value::Null
        };
        Self {
            file,
            report: Mutex::new(report),
            job: Mutex::default(),
        }
    }

    pub(super) fn view(&self) -> Value {
        self.job
            .lock()
            .expect("benchmark slot")
            .as_ref()
            .map_or(Value::Null, |job| job.view())
    }

    pub(super) fn cancel(&self) -> Value {
        self.job
            .lock()
            .expect("benchmark slot")
            .as_ref()
            .map_or(Value::Null, |job| job.cancel())
    }

    pub(super) fn snapshot(&self, state: &State) -> Result<Value> {
        let machine = Machine::sample();
        let config = state.settings.snapshot();
        let settings = Settings::new(&state.resources, &config);
        let profile = settings.budget.selected.id;
        let memory = json!({
            "selected":config["lowMemoryMode"].as_bool(),
            "byProfile":profile == "economy",
            "active":state.index.files().low_memory,
            "next":crate::standalone::settings::low_memory(&config, profile),
            "locked":std::env::var("INPX_LOW_MEMORY_MODE").is_ok()
        });
        let sources = state.index.sources();
        let mut report = self.report.lock().expect("benchmark report").clone();
        let mut recommendation = provisional(
            settings.budget.automatic,
            "Предварительная оценка по доступным ресурсам. Для замера выберите источник.",
        );
        let mut cache = json!({"available":false,"error":"Каталог недоступен"});
        if let Some(catalogue) = state
            .index
            .catalogue
            .read()
            .expect("open catalogue")
            .as_ref()
        {
            cache = json!({"available":true,"readCacheBytes":catalogue.store.read_cache_bytes(),"engine":"redb"});
            if !report.is_null() {
                let source = sources
                    .iter()
                    .find(|source| report["source"]["id"] == source.id);
                let legacy = report["engine"] != "rust";
                let stale = legacy
                    || source.is_none_or(|source| {
                        report["fingerprint"]
                            != fingerprint(
                                source,
                                &catalogue.generation,
                                &machine,
                                &settings,
                                state.index.files().low_memory,
                            )
                    });
                report["legacy"] = legacy.into();
                report["stale"] = stale.into();
                recommendation = if stale {
                    provisional(
                        settings.budget.automatic,
                        "Условия замера изменились. Повторите проверку.",
                    )
                } else {
                    report["recommendation"].clone()
                };
            }
        }
        let process_cpu = machine
            .process_cpu
            .map(|(user, system)| json!({"user":user*1_000_000.0,"system":system*1_000_000.0}));
        Ok(
            json!({"settings":settings.view(),"indexMemory":memory,"benchmarkSampleSize":settings.budget.hard_max.max(MIN_READERS),"benchmarkScenarioVersion":2,"machine":machine.view(),"runtime":state.resources.runtime(),
            "sources":sources.iter().filter(|source| !source.lib_dir.as_os_str().is_empty())
                .map(|source| json!({"id":source.id,"name":source.name})).collect::<Vec<_>>(),
            "job":self.view(),"report":report,"recommendation":recommendation,"databaseCache":cache,
            "processMemory":{"rss":process::rss()},"processCpu":process_cpu}),
        )
    }

    pub(super) fn start(
        &self,
        state: &Arc<State>,
        owner: BrowserProfileRequest<'_>,
        options: &Value,
    ) -> Result<Value> {
        let settings = Settings::new(&state.resources, &state.settings.snapshot());
        if !settings.enabled {
            return Err("Проверка производительности отключена".into());
        }
        let mut slot = self.job.lock().expect("benchmark slot");
        if slot
            .as_ref()
            .is_some_and(|job| job.view()["running"] == true)
        {
            return Err("Проверка производительности уже выполняется".into());
        }
        if state.index.snapshot()["updating"] == true {
            return Err("Каталог ещё не готов к проверке".into());
        }
        let sources = state.index.sources();
        let requested = options["sourceId"].as_str().unwrap_or_default();
        let source = sources
            .iter()
            .position(|source| {
                (requested.is_empty() || source.id == requested) && source.lib_dir.is_dir()
            })
            .ok_or("Выберите доступный источник библиотеки")?;
        let mode = options["mode"].as_str().unwrap_or("compare").to_owned();
        let candidates = settings.select(&mode, options)?;
        let job = Job::new(
            owner,
            json!({"progress":0,"stage":"Подготовка образцов","startedAt":timestamp(),
            "sourceName":sources[source].name,"mode":mode,"candidates":candidates}),
        )?;
        job.owner.authorize(state)?;
        let initial = job.view();
        *slot = Some(job.clone());
        let generation = state.index.generation();
        state.diagnostics.log(
            state,
            "info",
            "benchmark",
            "Запущена проверка производительности",
        );
        let state = state.clone();
        tokio::task::spawn_blocking(move || {
            let bench = &state.diagnostics.benchmark;
            let runner = Run {
                state: &state,
                job: &job,
                generation,
                deadline: Instant::now() + Duration::from_millis(settings.timeout),
                contention: AtomicBool::new(false),
                pressure: AtomicBool::new(false),
            };
            let outcome = runner
                .execute(&sources[source], &candidates, &mode, &settings)
                .and_then(|report| {
                    runner.check()?;
                    inpx_catalog::save_json(&bench.file, &report)?;
                    *bench.report.lock().expect("benchmark report") = report;
                    Ok(())
                });
            let error = outcome
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            let label = match error.as_str() {
                TIMEOUT => "timed-out",
                MEMORY => "memory-pressure",
                other => job.state_for(other),
            };
            job.change(|view| {
                view["state"] = label.into();
                view["running"] = false.into();
                view["finishedAt"] = timestamp().into();
                if error.is_empty() {
                    view["progress"] = 1.into();
                    view["stage"] = "Проверка завершена".into();
                } else {
                    view["message"] = error.as_str().into();
                }
            });
            state.diagnostics.log(
                &state,
                if label == "failed" { "error" } else { "info" },
                "benchmark",
                if error.is_empty() {
                    "Проверка производительности завершена"
                } else {
                    &error
                },
            );
        });
        Ok(initial)
    }
}

struct Run<'a> {
    state: &'a State,
    job: &'a Job,
    generation: u64,
    deadline: Instant,
    contention: AtomicBool,
    pressure: AtomicBool,
}

// Group only equivalent limits after capping them at the number of readers.
fn test_groups(candidates: &[Candidate], deep: bool) -> (Vec<usize>, Vec<usize>) {
    let mut representatives: Vec<usize> = Vec::new();
    let groups = candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            let limits = candidate.limits;
            representatives
                .iter()
                .position(|&i| {
                    let other = candidates[i].limits;
                    limits.reviews == other.reviews
                        && (!deep
                            || (limits.total == other.total
                                && limits.images == other.images
                                && limits.conversions == other.conversions))
                })
                .unwrap_or_else(|| {
                    representatives.push(index);
                    representatives.len() - 1
                })
        })
        .collect();
    (representatives, groups)
}

#[derive(Default)]
struct ReaderTimes {
    book_ms: f64,
    card_ms: f64,
    cover_ms: Option<f64>,
}

struct Scenario<'a> {
    source: &'a Source,
    books: &'a [Value],
    parallel_readers: usize,
    queries: [Value; 2],
    deep: bool,
}

struct Session<'a> {
    scenario: &'a Scenario<'a>,
    catalogue: &'a Catalogue,
    local_books: LocalBooks,
    directory: tempfile::TempDir,
}

struct Transfer {
    elapsed_ms: f64,
    bytes: u64,
}

struct Observation {
    before: Machine,
    after: Machine,
    duration_ms: f64,
    probes: Vec<f64>,
    readers: Vec<ReaderTimes>,
    opds: Option<Transfer>,
    overview_ms: f64,
    lag_ms: f64,
    other_work: bool,
}

fn report_row(
    candidate: &Candidate,
    passes: &[Observation],
    before: &Machine,
    sampled_peak: Option<u64>,
    memory_after: Option<u64>,
    parallel_readers: usize,
) -> Value {
    let (cold, observations) = passes.split_first().expect("warmup pass");
    let mut times: Vec<_> = observations.iter().map(|o| o.duration_ms).collect();
    let mut probe: Vec<_> = observations
        .iter()
        .flat_map(|o| o.probes.iter().copied())
        .collect();
    let mut lag: Vec<_> = observations.iter().map(|o| o.lag_ms).collect();
    let first = times[0];
    let repeat = times[1];
    let elapsed = times.iter().sum::<f64>();
    times.sort_unstable_by(f64::total_cmp);
    let median = (times[(times.len() - 1) / 2] + times[times.len() / 2]) / 2.0;
    let spent: Option<f64> = observations
        .iter()
        .map(|o| o.after.cpu_millis_since(&o.before))
        .sum();
    let timeouts = probe
        .iter()
        .filter(|duration| **duration >= TIMEOUT_MS)
        .count();
    let peak = passes
        .iter()
        .flat_map(|o| [o.before.used, o.after.used])
        .flatten()
        .max()
        .max(memory_after)
        .max(sampled_peak)
        .max(before.used);
    let ratio = if before.scope == "cgroup" {
        peak.zip(before.limit)
            .map(|(p, l)| p as f64 / l.max(1) as f64)
    } else {
        None
    };
    let median_time = |mut values: Vec<f64>| {
        values.sort_unstable_by(f64::total_cmp);
        (!values.is_empty())
            .then(|| (values[(values.len() - 1) / 2] + values[values.len() / 2]) / 2.0)
    };
    let readers = || observations.iter().flat_map(|o| o.readers.iter());
    let book_ms = median_time(readers().map(|r| r.book_ms).collect());
    let cover_ms = median_time(readers().filter_map(|r| r.cover_ms).collect());
    let card_ms = median_time(readers().map(|r| r.card_ms).collect());
    let transfers = || observations.iter().filter_map(|o| o.opds.as_ref());
    let opds_ms = median_time(transfers().map(|t| t.elapsed_ms).collect());
    let opds_bytes = transfers().map(|t| t.bytes).sum::<u64>();
    let covers = readers().filter(|r| r.cover_ms.is_some()).count();
    let query_ms = |i| median_time(observations.iter().map(|o| o.probes[i]).collect());
    let mut row = json!({"profile":candidate.id,"measuredAs":candidate.id,"limits":candidate.limits,"completed":true,
        "firstPassMs":first,"repeatPassMs":repeat,"elapsedMs":median,"rounds":observations.len(),
        "totalDurationMs":elapsed,"tasksPerPass":parallel_readers+3+usize::from(opds_ms.is_some()),"tasksPerStage":parallel_readers,
        "readers":parallel_readers,"overviewMs":median_time(observations.iter().map(|o|o.overview_ms).collect()),
        "searchMs":query_ms(0),"wideSearchMs":query_ms(1),"bookMs":book_ms,
        "cardMs":card_ms,"opdsMs":opds_ms,"opdsDownloads":transfers().count(),"opdsBytes":opds_bytes,
        "roundTimesMs":observations.iter().map(|o|o.duration_ms).collect::<Vec<_>>(),
        "coverMs":cover_ms,"coversFound":covers,"coverChecks":readers().count(),
        "probeP95Ms":percentile(&mut probe,0.95),"probeSamples":probe.len(),"probeTimeouts":timeouts,"probeFailures":0,
        "probeSuccessfulSamples":probe.len()-timeouts,"timerLagP95Ms":percentile(&mut lag,0.95),
        "memoryScope":before.scope,"memoryBefore":before.used,"peakMemory":peak,"memoryUsed":memory_after,"memoryAfter":memory_after,
        "otherWork":passes.iter().any(|o| o.other_work)});
    let metrics = json!({
        "memoryDelta":peak.zip(before.used).map(|(peak,initial)| peak.saturating_sub(initial)),
        "cpuTimeMs":spent,"cpuPercent":spent.map(|spent| spent/elapsed.max(0.001)*100.0),"memoryRatio":ratio,
        "cold":{"overviewMs":cold.overview_ms,"searchMs":cold.probes[0],
            "wideSearchMs":cold.probes[1],"elapsedMs":cold.duration_ms,
            "opdsMs":cold.opds.as_ref().map(|t|t.elapsed_ms),
            "cardMs":cold.readers.iter().map(|r|r.card_ms).reduce(f64::max),
            "bookMs":cold.readers.iter().map(|r|r.book_ms).reduce(f64::max),
            "coverMs":cold.readers.iter().filter_map(|r|r.cover_ms).reduce(f64::max)},
    });
    if let Value::Object(metrics) = metrics {
        row.as_object_mut().expect("benchmark row").extend(metrics);
    }
    row
}

impl Run<'_> {
    fn check(&self) -> Result<()> {
        if self.pressure.load(Ordering::Relaxed) {
            return Err(MEMORY.into());
        }
        self.job.ensure(self.state, self.generation)?;
        if Instant::now() >= self.deadline {
            return Err(TIMEOUT.into());
        }
        Ok(())
    }

    fn execute(
        &self,
        source: &Source,
        candidates: &[Candidate],
        mode: &str,
        settings: &Settings,
    ) -> Result<Value> {
        let machine = Machine::sample();
        if machine.pressure() {
            return Err(MEMORY.into());
        }
        // One private cache at a time, never three copies of a large index.
        // Filesystem caches stay shared. Cold observations are displayed only.
        let cache_bytes = self.state.index.cache_bytes().min(32 * MIB as usize);
        let low = self.state.index.files().low_memory;
        // Compare equal workloads. On small systems the extra readers queue.
        // Even a standalone unlimited run must fit the hardware test budget.
        let parallel_readers = candidates
            .iter()
            .map(|candidate| candidate.limits.total)
            .max()
            .unwrap_or_default()
            .min(settings.budget.hard_max)
            .max(MIN_READERS);
        let (files, contents) = {
            let guard = self.state.index.catalogue.read().expect("open catalogue");
            guard.as_ref().ok_or(SOURCE_CHANGED)?.with_benchmark_view(
                cache_bytes,
                low,
                |catalogue| self.samples(source, catalogue, parallel_readers),
            )?
        };
        inpx_catalog::standalone_catalogue::collect_unused_memory();
        let deep = !contents.is_empty();
        let books = if deep { &contents } else { &files };
        let scenario = Scenario {
            source,
            books,
            parallel_readers,
            deep,
            queries: search_queries(books),
        };
        let mut candidates = candidates.to_vec();
        for candidate in &mut candidates {
            let limits = &mut candidate.limits;
            limits.total = limits.total.min(settings.budget.hard_max);
            limits.reviews = limits.reviews.min(limits.total);
            limits.images = limits.images.min(limits.total);
            limits.conversions = limits.conversions.min(limits.total);
            limits.background = limits.background.min(limits.total);
        }
        let (unique, groups) = test_groups(&candidates, deep);
        let mut results = Vec::new();
        for (group, &index) in unique.iter().enumerate() {
            self.check()?;
            let candidate = &candidates[index];
            self.job.change(|view| {
                view["stage"] = format!("{} · открытие каталога", candidate.name).into();
            });
            let baseline = Machine::sample();
            if baseline.pressure() {
                return Err(MEMORY.into());
            }
            let (passes, peak) = std::thread::scope(|scope| -> Result<_> {
                let (stop, waiter) = std::sync::mpsc::channel::<()>();
                let sampler = scope.spawn(move || {
                    let mut peak = None;
                    while waiter.recv_timeout(Duration::from_millis(25))
                        == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    {
                        let sample = Machine::sample();
                        peak = peak.max(sample.used);
                        if sample.pressure() {
                            self.pressure.store(true, Ordering::Relaxed);
                        }
                    }
                    peak
                });
                let guard = self.state.index.catalogue.read().expect("open catalogue");
                let passes = guard.as_ref().ok_or(SOURCE_CHANGED)?.with_benchmark_view(
                    cache_bytes,
                    low,
                    |catalogue| {
                        let session = Session {
                            scenario: &scenario,
                            catalogue,
                            local_books: LocalBooks::default(),
                            directory: inpx_catalog::scratch::workspace(
                                ".benchmark-",
                                self.state.downloads.cache(),
                            )?,
                        };
                        let mut observations = Vec::with_capacity(ROUNDS + 1);
                        for round in 0..=ROUNDS {
                            self.check()?;
                            self.job.change(|view| {
                                view["stage"] = if round == 0 {
                                    format!("{} · первый поиск и открытие книг", candidate.name)
                                } else {
                                    format!("{} · проход {round} из {ROUNDS}", candidate.name)
                                }
                                .into();
                            });
                            observations.push(self.measure(candidate, &session, round)?);
                            self.job.change(|view| {
                                view["progress"] = ((group * (ROUNDS + 1) + round + 1) as f64
                                    / (unique.len() * (ROUNDS + 1)) as f64)
                                    .into();
                            });
                        }
                        Ok(observations)
                    },
                )?;
                drop(guard);
                drop(stop);
                Ok((passes, sampler.join().map_err(|_| "Ошибка замера памяти")?))
            })?;
            // Sample again after dropping the private catalogue, reader and files.
            inpx_catalog::standalone_catalogue::collect_unused_memory();
            let after = Machine::sample();
            results.push(report_row(
                candidate,
                &passes,
                &baseline,
                peak,
                after.used,
                parallel_readers,
            ));
        }
        let rows: Vec<_> = candidates
            .iter()
            .zip(groups)
            .map(|(candidate, group)| {
                let mut row = results[group].clone();
                row["profile"] = candidate.id.into();
                row["limits"] = json!(candidate.limits);
                row
            })
            .collect();
        self.check()?;
        let mut coverage = vec![
            "Обзор библиотеки",
            "Поиск по названию",
            "Широкий поиск",
            "Параллельное чтение",
        ];
        if deep {
            coverage.extend([
                "Карточка и обложка",
                "Чтение FB2/EPUB",
                "Загрузка оригинала OPDS",
            ]);
        }
        let mut warnings = Vec::new();
        if !deep {
            warnings.push("Нет подходящего FB2 или EPUB. Проверена только доступность файлов.");
        } else if rows.iter().all(|r| r["coversFound"] == 0) {
            warnings.push("В образцах не удалось получить обложки. Время их загрузки не оценено.");
        }
        let guard = self.state.index.catalogue.read().expect("open catalogue");
        let generation = &guard.as_ref().ok_or(SOURCE_CHANGED)?.generation;
        let full = !contents.is_empty()
            && rows
                .iter()
                .all(|row| row["memoryRatio"].is_number() && row["otherWork"] == false);
        let recommendation =
            recommend(mode, &rows, settings.budget.automatic, !contents.is_empty());
        Ok(
            json!({"schema":2,"engine":"rust","mode":mode,"criteria":{"probeP95Ms":RESPONSE_MS,"probeTimeoutMs":TIMEOUT_MS,
            "timerLagP95Ms":TIMER_MS,"memoryRatio":MEMORY_RATIO,"minProbeSamples":MIN_PROBES,
            "performanceRatio":PERFORMANCE_RATIO,"minGainRatio":MIN_GAIN_RATIO,"minGainMs":MIN_GAIN_MS,
            "requiredWins":REQUIRED_WINS},
            "samples":{"files":files.len(),"contents":contents.len()},"warmupRounds":1,"testedGroups":unique.len(),
            "scenarioVersion":2,"privateReadCacheBytes":cache_bytes, "parallelReaders":parallel_readers,
            "measuredAt":timestamp(),"source":{"id":source.id,"name":source.name},
            "fingerprint":fingerprint(source,generation,&machine,settings,self.state.index.files().low_memory),"machine":machine.view(),"rows":rows,
            "coverage":coverage,"warnings":warnings,"confidence":if full {"measured"} else {"partial"},
            "recommendation":recommendation}),
        )
    }

    fn samples(
        &self,
        source: &Source,
        catalogue: &Catalogue,
        parallel_readers: usize,
    ) -> Result<(Vec<Value>, Vec<Value>)> {
        let mut files = Vec::new();
        let mut contents = Vec::new();
        let mut reader = book_audit::Reader::default();
        let sources = std::slice::from_ref(source);
        // Partial collections often have no archives for the first records.
        // Probe evenly spaced small windows instead of walking millions of rows.
        let stats = &catalogue.stats;
        let count =
            stats["bookCount"].as_u64().unwrap_or(0) + stats["bookDelCount"].as_u64().unwrap_or(0);
        let stride = count.div_ceil(384).max(96);
        let mut folders = std::collections::HashMap::new();
        let mut skipped_for_memory = false;
        let allow_seven_zip = Machine::sample().can_sample_seven_zip();
        let mut seen = std::collections::HashSet::new();
        let mut fingerprints = std::collections::HashSet::new();
        let mut attempts = 0;
        for window in 0..384 {
            self.check()?;
            let offset = window * stride;
            if window > 0 && offset >= count {
                break;
            }
            let (rows, _) = catalogue.source_book_sample(
                (window > 0).then_some(offset as u32),
                if window == 0 { 96 } else { 8 },
            )?;
            for row in rows {
                if row["del"].as_i64().is_some_and(|value| value != 0) || row["del"] == true {
                    continue;
                }
                let book: Book = serde_json::from_value(row.clone())?;
                if book.source(sources).is_none() || !seen.insert(book.uid.clone()) {
                    continue;
                }
                if self.job.cancelled() || Instant::now() >= self.deadline {
                    self.check()?;
                }
                // One filesystem probe per folder in this source. A missing
                // archive can otherwise cost thousands of NAS round trips.
                let Some(seven_zip) = *folders.entry(book.folder.clone()).or_insert_with(|| {
                    book_audit::is_seven_zip_folder(&source.lib_dir, &book.folder).ok()
                }) else {
                    continue;
                };
                if seven_zip && !allow_seven_zip {
                    skipped_for_memory = true;
                    continue;
                }
                let cancelled = || self.job.cancelled() || Instant::now() >= self.deadline;
                if !matches!(
                    reader.check(&row, sources, false, 4 * MIB, cancelled)?,
                    Outcome::Valid
                ) {
                    continue;
                }
                if files.len() < parallel_readers.max(6) {
                    files.push(row.clone());
                }
                if book.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("fb2") || ext.eq_ignore_ascii_case("epub")
                }) && attempts < 12
                {
                    attempts += 1;
                    // XML validation alone can accept EPUBs the reader cannot open.
                    // Preflight each candidate in a disposable, unscored cache.
                    let directory = inpx_catalog::scratch::workspace(
                        ".benchmark-sample-",
                        self.state.downloads.cache(),
                    )?;
                    let books = LocalBooks::default();
                    let _permit = self.permit(
                        Kind::Archives,
                        self.state.resources.policy().selected.limits,
                    )?;
                    let opened = books
                        .prepare(
                            directory.path(),
                            &book,
                            source,
                            &self.state.downloads.covers,
                            Some(4 * MIB),
                        )
                        .and_then(|cached| {
                            let path = cached.online_reader_file(directory.path(), &book.ext)?;
                            Document::read(&path)?;
                            Ok(cached.hash)
                        });
                    self.check()?;
                    // Identical FB2s (including gzip copies) share one cache key.
                    // Do not race their different descriptors or bias the sample.
                    if !opened.is_ok_and(|hash| fingerprints.insert(hash)) {
                        continue;
                    }
                    contents.push(row);
                    if contents.len() == parallel_readers {
                        break;
                    }
                }
            }
            if !contents.is_empty() || attempts >= 12 || (files.len() >= 6 && window >= 3) {
                break;
            }
        }
        self.check()?;
        if files.is_empty() && skipped_for_memory {
            return Err("Для проверки 7z нужно не менее 320 МиБ свободной памяти. Можно выбрать библиотеку с ZIP или пользоваться «Бережным» режимом без проверки.".into());
        }
        if files.is_empty() {
            return Err("В источнике не найдено доступных файлов для замера".into());
        }
        Ok((files, contents))
    }

    fn measure(
        &self,
        candidate: &Candidate,
        session: &Session<'_>,
        round: usize,
    ) -> Result<Observation> {
        let before = Machine::sample();
        if before.pressure() {
            return Err(MEMORY.into());
        }
        self.contention.store(false, Ordering::Relaxed);
        let mut other_work = self.state.resources.runtime()["active"] != 0;
        let begin = Instant::now();
        session
            .catalogue
            .local_overview(10, 10, &Default::default())?;
        let overview_ms = millis(begin);
        self.check()?;
        let (probes, readers) = {
            let start = std::sync::Barrier::new(session.scenario.parallel_readers + 1);
            // Start the foreground probes at the same time as the readers.
            std::thread::scope(|workers| -> Result<_> {
                let jobs = (0..session.scenario.parallel_readers)
                    .map(|i| {
                        let barrier = &start;
                        workers.spawn(move || {
                            barrier.wait();
                            let result = self.read_one(
                                session,
                                candidate.limits,
                                (i + round) % session.scenario.books.len(),
                            );
                            result.map_err(|error| error.to_string())
                        })
                    })
                    .collect::<Vec<_>>();
                start.wait();
                let mut probes = Vec::with_capacity(2);
                for query in &session.scenario.queries {
                    self.check()?;
                    let started = Instant::now();
                    session
                        .catalogue
                        .browser_books(query.as_object().expect("search fields"))?;
                    probes.push(millis(started));
                }
                let mut readers = Vec::new();
                for job in jobs {
                    let result = job.join().map_err(|_| "Ошибка тестового чтения")??;
                    if session.scenario.deep {
                        readers.push(result)
                    }
                }
                Ok((probes, readers))
            })?
        };
        let opds = if session.scenario.deep {
            Some(self.opds(
                session,
                candidate.limits,
                round % session.scenario.books.len(),
            )?)
        } else {
            None
        };
        let duration_ms = millis(begin);
        self.check()?;
        let after = Machine::sample();
        if after.pressure() {
            return Err(MEMORY.into());
        }
        let spent = after.cpu_millis_since(&before);
        self.job.change(|view| {
            view["sample"]=json!({"memoryUsed":after.used,"peakMemory":before.used.max(after.used),
                "cpuPercent":spent.map(|spent|spent/duration_ms.max(0.001)*100.0)})
        });
        other_work |= self.contention.load(Ordering::Relaxed)
            || self.state.resources.runtime()["active"] != 0
            || self
                .state
                .diagnostics
                .runtime
                .in_flight
                .load(Ordering::Relaxed)
                > 0
            || super::super::tasks::resources(self.state, "", true)["foreground"]
                .as_u64()
                .unwrap_or(0)
                > 0;
        let pause = Instant::now() + Duration::from_millis(65);
        std::thread::sleep(Duration::from_millis(65));
        Ok(Observation {
            before,
            after,
            duration_ms,
            probes,
            readers,
            opds,
            overview_ms,
            lag_ms: millis(pause),
            other_work,
        })
    }

    fn permit(
        &self,
        kind: Kind,
        limits: Limits,
    ) -> Result<crate::standalone::resources::Permit<'_>> {
        loop {
            self.check()?;
            if let Some(permit) = self.state.resources.try_benchmark(kind, limits) {
                return Ok(permit);
            }
            // Waiting for our own readers is expected. Only external requests
            // queued ahead of the benchmark invalidate the comparison.
            if self.state.resources.has_waiters() {
                self.contention.store(true, Ordering::Relaxed);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn opds(&self, session: &Session<'_>, limits: Limits, index: usize) -> Result<Transfer> {
        let started = Instant::now();
        let uid = session.scenario.books[index]["_uid"]
            .as_str()
            .ok_or(SOURCE_CHANGED)?;
        let _permit = self.permit(Kind::Archives, limits)?;
        let file = self.state.downloads.sample_acquisition(
            uid,
            session.catalogue,
            session.scenario.source,
            &session.local_books,
            session.directory.path(),
            4 * MIB,
        )?;
        // Drain the same streaming response an OPDS client receives, in process.
        // No socket, credentials, history updates or second copy of the book.
        let bytes = tokio::runtime::Handle::current().block_on(async {
            let response =
                crate::standalone_download::respond(Ok(file), Default::default(), false).await;
            if !response.status().is_success() {
                return Err("Не удалось получить книгу по OPDS".into());
            }
            let expected = response
                .headers()
                .get(hyper::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            let mut body = response.into_body();
            let mut bytes = 0u64;
            while let Some(frame) = body.frame().await {
                self.check()?;
                if let Some(data) = frame.map_err(|e| e.to_string())?.data_ref() {
                    bytes += data.len() as u64;
                }
            }
            if bytes == 0 || expected.is_some_and(|size| size != bytes) {
                return Err("Книга по OPDS получена не полностью".into());
            }
            Ok::<_, Box<dyn std::error::Error>>(bytes)
        })?;
        Ok(Transfer {
            elapsed_ms: millis(started),
            bytes,
        })
    }

    fn read_one(&self, session: &Session<'_>, limits: Limits, index: usize) -> Result<ReaderTimes> {
        let row = &session.scenario.books[index];
        let source = session.scenario.source;
        let uid = row["_uid"].as_str().ok_or(SOURCE_CHANGED)?;
        let started = Instant::now();
        let row = session.catalogue.browser_book(uid)?.ok_or(SOURCE_CHANGED)?;
        let covers = &self.state.downloads.covers;
        let cache = session.directory.path();
        let book: Book = serde_json::from_value(row.clone())?;
        let cached = {
            let _permit = self.permit(Kind::Archives, limits)?;
            if !session.scenario.deep {
                let outcome = book_audit::Reader::default().check(
                    &row,
                    std::slice::from_ref(source),
                    false,
                    4 * MIB,
                    || self.job.cancelled(),
                )?;
                if let Outcome::Issue(_, message) = outcome {
                    return Err(message.into());
                }
                return Ok(ReaderTimes::default());
            }
            session
                .local_books
                .prepare(cache, &book, source, covers, Some(4 * MIB))?
        };
        let document = {
            let _permit = self.permit(Kind::Conversions, limits)?;
            let path = cached.online_reader_file(cache, &book.ext)?;
            let document = Document::read(&path)?;
            document.book_info(row.clone(), cached.size(), &cached.hash, "", true)?;
            document
        };
        let cover_start = Instant::now();
        let image_permit = self.permit(Kind::Images, limits)?;
        let covered = if document.cover().is_some() {
            true
        } else {
            match covers.sidecar(&book, source, cache) {
                Ok(Some(_)) => true,
                Ok(None) => covers.embedded(&document, cache)?.is_some(),
                Err(error) if error.is::<MissingDecoder>() => false,
                Err(error) => return Err(error),
            }
        };
        let cover_ms = covered.then(|| millis(cover_start));
        drop(image_permit);
        let card_ms = millis(started);
        // Produce the complete reader payload, not just the metadata returned
        // by the card. Stream it into a sink rather than buffering four books.
        let _permit = self.permit(Kind::Conversions, limits)?;
        let response = document.into_book_info(
            row,
            cached.size(),
            cached.hash.clone(),
            String::new(),
            false,
        );
        serde_json::to_writer(std::io::sink(), &response)?;
        Ok(ReaderTimes {
            book_ms: millis(started),
            card_ms,
            cover_ms,
        })
    }
}

fn millis(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn search_queries(books: &[Value]) -> [Value; 2] {
    // Use real title text without persisting user data in the report.
    let titles = || books.iter().filter_map(|row| row["title"].as_str());
    let word = titles()
        .flat_map(|title| title.split(|c: char| !c.is_alphanumeric()))
        .filter(|s| !s.is_empty())
        .max_by_key(|s| s.chars().count())
        .unwrap_or("книга");
    let letter = titles()
        .flat_map(str::chars)
        .flat_map(char::to_lowercase)
        .find(|&c| "аоиеaeio".contains(c))
        .or_else(|| word.chars().next())
        .unwrap_or('а');
    [
        word.chars().take(32).collect::<String>(),
        letter.to_string(),
    ]
    .map(|title| json!({"title":title,"del":"0","offset":0,"limit":20}))
}

// Round i rotates the same books in every group. Require a material lead
// over every alternative in the same round, not just a fast median.
fn sustained_lead(candidate: &Value, alternatives: &[&Value]) -> bool {
    let beats = |a: &Value, b: &Value| {
        a.as_f64().zip(b.as_f64()).is_some_and(|(fast, other)| {
            fast > 0.0 && other - fast >= MIN_GAIN_MS.max(other * MIN_GAIN_RATIO)
        })
    };
    if alternatives.is_empty()
        || !alternatives
            .iter()
            .all(|other| beats(&candidate["elapsedMs"], &other["elapsedMs"]))
        || std::iter::once(candidate)
            .chain(alternatives.iter().copied())
            .any(|row| {
                row["roundTimesMs"].as_array().is_none_or(|times| {
                    times.len() != ROUNDS
                        || times.iter().any(|t| !t.as_f64().is_some_and(|ms| ms > 0.0))
                })
            })
    {
        return false;
    }
    (0..ROUNDS)
        .filter(|&i| {
            alternatives
                .iter()
                .all(|other| beats(&candidate["roundTimesMs"][i], &other["roundTimesMs"][i]))
        })
        .count()
        >= REQUIRED_WINS
}

fn recommend(mode: &str, rows: &[Value], automatic: &str, has_contents: bool) -> Value {
    let skip = |reason| provisional(automatic, reason);
    if mode != "compare" || rows.len() != 3 {
        return skip("Проверен один набор лимитов. Для выбора профиля сравните три режима.");
    }
    if rows.iter().any(|r| r["otherWork"] == true) {
        return skip(
            "Во время проверки сервер выполнял другие задачи. Повторите сравнение в простое.",
        );
    }
    if !has_contents {
        return skip(
            "Проверено только чтение архивов. Для сравнения выберите библиотеку с доступными FB2 или EPUB.",
        );
    }
    if rows.iter().all(|r| {
        r["measuredAs"].is_string() && r["measuredAs"] == rows[0]["measuredAs"]
            || r["limits"]["total"] == rows[0]["limits"]["total"]
                && r["limits"]["images"] == rows[0]["limits"]["images"]
                && r["limits"]["reviews"] == rows[0]["limits"]["reviews"]
                && r["limits"]["conversions"] == rows[0]["limits"]["conversions"]
    }) {
        let mut result = skip(
            if rows[0]["limits"]["reviews"] == 1 && rows[0]["limits"]["conversions"] == 1 {
                "Во всех трёх режимах сервер выполнял по одной задаче. По разнице во времени нельзя судить о преимуществе режима."
            } else {
                "В этом тесте у всех трёх режимов одинаковые ограничения на число одновременных задач."
            },
        );
        result["sameLimits"] = true.into();
        return result;
    }
    let measured = rows.iter().all(|r| r["memoryRatio"].is_number());
    // RSS alone cannot establish headroom. Give a qualified suggestion for
    // ordinary Docker installs without a memory limit, never the highest preset.
    let eligible = rows
        .iter()
        .filter(|r| {
            r["completed"] == true
                && r["elapsedMs"].as_f64().is_some_and(|v| v > 0.0)
                && r["probeSuccessfulSamples"]
                    .as_u64()
                    .is_some_and(|n| n >= MIN_PROBES)
                && r["probeTimeouts"] == 0
                && r["probeFailures"] == 0
                && r["probeP95Ms"]
                    .as_f64()
                    .is_some_and(|v| (0.0..RESPONSE_MS).contains(&v))
                && r["timerLagP95Ms"]
                    .as_f64()
                    .is_some_and(|v| (0.0..TIMER_MS).contains(&v))
                && (measured || r["profile"] != "performance")
                && match r["memoryRatio"].as_f64() {
                    Some(ratio) => (0.0..MEMORY_RATIO).contains(&ratio),
                    None => r["memoryScope"] == "process",
                }
        })
        .collect::<Vec<_>>();
    let best = eligible
        .iter()
        .filter_map(|r| r["elapsedMs"].as_f64())
        .reduce(f64::min);
    let Some(best) = best else {
        return skip(
            "Нет подходящего режима с достаточными данными. Проверьте отклик и запас памяти в подробностях.",
        );
    };
    let available = |id: &str| eligible.iter().copied().find(|r| r["profile"] == id);
    let economy = available("economy");
    let balanced = available("balanced");
    let performance = available("performance");
    let alternatives: Vec<_> = rows
        .iter()
        .filter(|row| row["profile"] != "performance")
        .collect();
    let fast_enough = performance.is_some_and(|p| sustained_lead(p, &alternatives));
    let reserve = measured
        && performance.is_some_and(|p| {
            p["memoryScope"] == "cgroup"
                && p["memoryRatio"]
                    .as_f64()
                    .is_some_and(|ratio| ratio <= PERFORMANCE_RATIO)
        });
    let (selected, reason) = if let Some(p) = performance.filter(|_| fast_enough && reserve) {
        (
            p,
            "Устойчивое ускорение относительно обоих других режимов. На пике свободно не менее четверти лимита памяти.",
        )
    } else if let Some(b) = balanced {
        if let Some(e) = economy.filter(|e| sustained_lead(e, &[b])) {
            (
                e,
                "Бережный режим стабильно быстрее сбалансированного и запускает меньше задач одновременно.",
            )
        } else if fast_enough && !reserve {
            (
                b,
                "Производительный режим быстрее, но на пике остаётся меньше четверти лимита памяти.",
            )
        } else if economy.is_none() && performance.is_none() {
            (
                b,
                "Только сбалансированный режим прошёл доступные проверки.",
            )
        } else {
            (
                b,
                "Другие режимы не показали устойчивого преимущества по времени при достаточном запасе памяти.",
            )
        }
    } else if let Some(e) = economy {
        (
            e,
            "Сбалансированный режим не прошёл проверку отклика или памяти.",
        )
    } else {
        return skip(
            "Для производительного режима нужен устойчивый выигрыш и запас памяти не менее 25%. Повторите проверку, когда сервер свободен.",
        );
    };
    json!({"profile":selected["profile"],"measured":measured,"suggested":true,
        "reason":reason,"bestMs":best,"elapsedMs":selected["elapsedMs"]})
}

fn provisional(profile: &str, reason: &str) -> Value {
    json!({"profile":profile,"measured":false,"reason":reason})
}

fn fingerprint(
    source: &Source,
    generation: &str,
    machine: &Machine,
    settings: &Settings,
    low_memory: bool,
) -> String {
    let data = json!([
        "rust-reader-scenarios-v6",
        source.id,
        source.lib_dir,
        generation,
        machine.cpu,
        machine.limit,
        low_memory,
        settings.budget.profiles,
        settings.budget.hard_max,
        settings.timeout
    ]);
    Sha256::digest(data.to_string())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn environment_number(name: &str, fallback: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::{Candidate, Limits, Machine, Observation, recommend, report_row, test_groups};
    use serde_json::json;

    #[test]
    fn comparisons_share_only_identical_reader_limits() {
        let candidate = |id, reviews, conversions| Candidate {
            id,
            name: id,
            limits: Limits {
                total: 6,
                images: 1,
                reviews,
                conversions,
                background: 1,
            },
        };
        let profiles = [
            candidate("economy", 1, 1),
            candidate("balanced", 2, 1),
            candidate("performance", 2, 2),
        ];
        assert_eq!(test_groups(&profiles, true), (vec![0, 1, 2], vec![0, 1, 2]));
        assert_eq!(test_groups(&profiles, false), (vec![0, 1], vec![0, 1, 1]));
        let identical = profiles.map(|p| candidate(p.id, 1, 1));
        assert_eq!(test_groups(&identical, true), (vec![0], vec![0, 0, 0]));
        let mut images = identical;
        images[1].limits.images = 2;
        assert_eq!(test_groups(&images, true).1, [0, 1, 0]);
    }

    #[test]
    fn large_decoder_requires_room_for_the_model_and_reader() {
        let mut machine = Machine::sample();
        machine.available = Some(256 * super::MIB);
        assert!(!machine.can_sample_seven_zip());
        machine.available = Some(320 * super::MIB);
        assert!(machine.can_sample_seven_zip());
    }

    #[test]
    fn search_probes_use_a_word_and_a_broad_letter_from_the_same_books() {
        let probes = super::search_queries(&[
            json!({"title":"Урфин Джюс"}),
            json!({"title":"Его солдаты"}),
        ]);
        assert_eq!(probes[0]["title"], "солдаты");
        assert_eq!(probes[1]["title"], "и");
        assert_eq!(probes[0]["limit"], probes[1]["limit"]);
    }

    #[test]
    fn score_uses_only_active_time_and_cpu_of_this_pool() {
        let profile = Candidate {
            id: "balanced",
            name: "balanced",
            limits: Limits {
                total: 2,
                images: 1,
                reviews: 2,
                conversions: 1,
                background: 1,
            },
        };
        let measurements: Vec<_> = [1000., 100., 12., 13., 11., 10., 14.]
            .into_iter()
            .enumerate()
            .map(|(i, duration_ms)| {
                let mut before = Machine::sample();
                let mut after = Machine::sample();
                before.used = Some(10);
                after.used = Some(if i == 0 { 90 } else { 20 });
                before.cpu_us = Some(i as u64 * 100_000);
                after.cpu_us = Some(i as u64 * 100_000 + 5_000);
                Observation {
                    before,
                    after,
                    duration_ms,
                    probes: vec![0.03, 0.07],
                    readers: vec![],
                    opds: None,
                    overview_ms: 0.3,
                    lag_ms: 0.1,
                    other_work: false,
                }
            })
            .collect();
        let baseline = &measurements[0].before;
        let row = report_row(&profile, &measurements, baseline, Some(50), Some(15), 12);
        assert_eq!(row["memoryBefore"], 10);
        assert_eq!(row["memoryAfter"], 15);
        assert_eq!(row["cold"]["elapsedMs"], 1000.);
        assert_eq!(row["peakMemory"], 90);
        assert_eq!(row["memoryDelta"], 80);
        let sampled = report_row(&profile, &measurements, baseline, Some(100), Some(12), 12);
        assert_eq!(sampled["peakMemory"], 100);
        assert_eq!(row["elapsedMs"], 12.5);
        assert_eq!(row["totalDurationMs"], 160.0);
        assert_eq!(row["cpuTimeMs"], 30.0);
        assert_eq!(row["readers"], 12);
        assert_eq!(row["tasksPerStage"], 12);
        assert_eq!(row["probeSamples"], 12);
    }

    #[test]
    fn recommendation_prefers_balance_and_requires_a_reliable_lead_and_headroom() {
        let row = |profile: &str, width, time| {
            json!({"profile":profile,
            "limits":{"reviews":width},"elapsedMs":time,"completed":true,
            "roundTimesMs":vec![time;super::ROUNDS],"memoryScope":"cgroup",
            "probeP95Ms":0.04,"probeSuccessfulSamples":12,"probeTimeouts":0,
            "probeFailures":0,"timerLagP95Ms":1,"memoryRatio":0.4})
        };
        let mut rows = [
            row("economy", 2, 110),
            row("balanced", 4, 105),
            row("performance", 6, 100),
        ];
        let pick = |rows: &[_]| recommend("compare", rows, "balanced", true);
        assert_eq!(pick(&rows)["profile"], "balanced");
        assert_eq!(pick(&rows)["measured"], true);
        rows[2] = row("performance", 6, 70);
        assert_eq!(pick(&rows)["profile"], "performance");
        rows[2]["roundTimesMs"] = json!([70, 70, 120, 70, 120, 70]);
        assert_eq!(pick(&rows)["profile"], "balanced");
        rows[2]["roundTimesMs"] = json!([70, 70, 120, 70, 70, 70]);
        assert_eq!(pick(&rows)["profile"], "performance");
        rows[2]["memoryRatio"] = json!(0.76);
        assert_eq!(pick(&rows)["profile"], "balanced");
        rows[2]["memoryRatio"] = json!(0.75);
        assert_eq!(pick(&rows)["profile"], "performance");
        rows[2]["roundTimesMs"] = json!([70, 70, 70, 70, 70]);
        assert_eq!(pick(&rows)["profile"], "balanced");
        rows[2] = row("performance", 6, 100);
        rows[0] = row("economy", 2, 55);
        assert_eq!(pick(&rows)["profile"], "economy");
        rows[0] = row("economy", 2, 110);
        rows[0]["probeP95Ms"] = json!(100);
        assert_eq!(pick(&rows)["profile"], "balanced");
        rows[1]["probeTimeouts"] = json!(1);
        assert!(pick(&rows)["suggested"].is_null());
        rows[2] = row("performance", 6, 50);
        assert_eq!(pick(&rows)["profile"], "performance");
        rows[2]["memoryRatio"] = json!(0.85);
        assert_eq!(pick(&rows)["measured"], false);
        assert!(pick(&rows)["suggested"].is_null());
        assert_eq!(
            recommend("profile", &rows[..1], "balanced", true)["measured"],
            false
        );
        assert_eq!(
            recommend("compare", &rows, "balanced", false)["measured"],
            false
        );
        let equal = [
            row("economy", 1, 150),
            row("balanced", 1, 120),
            row("performance", 1, 100),
        ];
        assert!(pick(&equal)["suggested"].is_null());
        assert_eq!(pick(&equal)["sameLimits"], true);
    }

    #[test]
    fn noisy_or_small_differences_do_not_switch_profiles() {
        let row = |ms| json!({"elapsedMs":ms, "roundTimesMs":vec![ms;super::ROUNDS]});
        assert!(!super::sustained_lead(&row(85.), &[&row(100.)]));
        assert!(!super::sustained_lead(&row(970.), &[&row(1000.)]));
        assert!(super::sustained_lead(&row(850.), &[&row(1000.)]));
        let missing = json!({"elapsedMs":40});
        assert!(!super::sustained_lead(&missing, &[&row(100.)]));
        assert!(!super::sustained_lead(&row(40.), &[&row(100.), &row(46.)]));
    }

    #[test]
    fn no_highest_preset_without_measured_memory_and_no_advice_when_busy() {
        let mut rows = ["economy", "balanced", "performance"].map(|profile| {
            json!({
                "profile":profile,"completed":true,"memoryScope":"process",
                "probeSuccessfulSamples":12,"probeTimeouts":0,"probeFailures":0,
                "probeP95Ms":0.1,"timerLagP95Ms":1,"elapsedMs":100,"limits":{"reviews":2}
            })
        });
        rows[2]["limits"]["reviews"] = json!(6);
        rows[2]["elapsedMs"] = json!(10);
        let advice = recommend("compare", &rows, "balanced", true);
        assert_eq!(advice["profile"], "balanced");
        assert_eq!(advice["suggested"], true);
        assert_eq!(advice["measured"], false);
        rows[1]["otherWork"] = json!(true);
        assert!(recommend("compare", &rows, "balanced", true)["suggested"].is_null());
    }

    #[test]
    fn benchmark_cpu_uses_two_snapshots_of_the_same_counter() {
        let mut start = Machine::sample();
        let mut end = Machine::sample();
        start.cpu_us = None;
        end.cpu_us = None;
        start.process_cpu = Some((1.0, 0.25));
        end.process_cpu = Some((1.25, 0.375));
        assert_eq!(end.cpu_millis_since(&start), Some(375.0));
        start.cpu_us = Some(2_000_000);
        assert_eq!(end.cpu_millis_since(&start), Some(375.0));
        end.cpu_us = Some(2_500_000);
        assert_eq!(end.cpu_millis_since(&start), Some(500.0));
        end.cpu_us = Some(1);
        assert_eq!(end.cpu_millis_since(&start), None);
        end.cpu_us = None;
        end.process_cpu = None;
        assert_eq!(end.cpu_millis_since(&start), None);
    }
}
