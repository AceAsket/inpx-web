use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use inpx_catalog::Result;
use serde::{Serialize, Serializer};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Archives,
    Images,
    Conversions,
    Background,
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Limits {
    #[serde(serialize_with = "limit_value")]
    pub total: usize,
    #[serde(serialize_with = "limit_value")]
    pub images: usize,
    #[serde(serialize_with = "limit_value")]
    pub reviews: usize,
    #[serde(serialize_with = "limit_value")]
    pub conversions: usize,
    #[serde(serialize_with = "limit_value")]
    pub background: usize,
}

const UNLIMITED: usize = tokio::sync::Semaphore::MAX_PERMITS;

fn limit_value<S: Serializer>(
    limit: &usize,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    (*limit != UNLIMITED).then_some(limit).serialize(serializer)
}

impl Limits {
    pub(crate) fn custom(value: &Value, max: usize) -> Result<Self> {
        let field = |key: &str, ceiling: usize| -> Result<usize> {
            value[key]
                .as_u64()
                .filter(|n| (1..=ceiling as u64).contains(n))
                .map(|n| n as usize)
                .ok_or_else(|| format!("Укажите целый лимит {key} от 1 до {ceiling}").into())
        };
        let total = field("total", max)?;
        Ok(Self {
            total,
            images: field("images", total)?,
            reviews: field("reviews", total)?,
            conversions: field("conversions", total)?,
            background: field("background", total)?,
        })
    }

    fn category(self, kind: Kind) -> usize {
        match kind {
            Kind::Archives => self.reviews,
            Kind::Images => self.images,
            Kind::Conversions => self.conversions,
            Kind::Background => self.background,
        }
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct Profile {
    pub id: &'static str,
    pub name: &'static str,
    pub limits: Limits,
}

struct Queue {
    policy: Policy,
    sequence: u64,
    waiting: VecDeque<(u64, Kind)>,
    active: [usize; 4],
}

#[derive(Clone)]
pub(crate) struct Policy {
    pub requested: String,
    pub stored: Option<String>,
    pub automatic: &'static str,
    pub selected: Profile,
    pub profiles: [Profile; 4],
    pub custom_limits: Option<Limits>,
    pub overrides: Value,
    pub hard_max: usize,
    pub launch_env: Value,
    pub file_conversion_limit: Option<usize>,
    pub(crate) timeout: Duration,
}

pub(crate) struct Budget {
    queue: Mutex<Queue>,
    changed: Condvar,
}

pub(crate) struct Permit<'a>(&'a Budget, Kind);

/// On small Linux systems a few live objects can keep entire transparent
/// huge pages resident after dropping the catalogue. Change only this process,
/// and only undo a restriction we applied ourselves.
pub(crate) fn configure_memory_pages(low_memory: bool) {
    #[cfg(target_os = "linux")]
    {
        static DISABLED_HERE: Mutex<bool> = Mutex::new(false);
        let mut disabled = DISABLED_HERE.lock().unwrap_or_else(|e| e.into_inner());
        if *disabled == low_memory
            || std::env::var_os("MIMALLOC_ALLOW_THP").is_some()
            || std::env::var_os("mimalloc_allow_thp").is_some()
        {
            return;
        }
        // SAFETY: both prctl operations take only integer arguments. Preserve
        // inherited restrictions and skip unsupported kernels or seccomp filters.
        unsafe {
            let zero: libc::c_ulong = 0;
            if low_memory && libc::prctl(libc::PR_GET_THP_DISABLE, zero, zero, zero, zero) != 0 {
                return;
            }
            if libc::prctl(
                libc::PR_SET_THP_DISABLE,
                libc::c_ulong::from(low_memory),
                zero,
                zero,
                zero,
            ) == 0
            {
                *disabled = low_memory;
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = low_memory;
}

fn number(name: &str, min: usize, max: usize) -> Result<Option<usize>> {
    let Some(value) = std::env::var(name).ok().filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    value
        .trim()
        .parse()
        .ok()
        .filter(|n| (min..=max).contains(n))
        .map(Some)
        .ok_or_else(|| format!("{name}: ожидается целое число от {min} до {max}").into())
}

impl Policy {
    pub(crate) fn login_limit(&self, config: &Value) -> usize {
        let profile = self.selected.id;
        if super::settings::low_memory(config, profile) || profile == "economy" {
            2
        } else if profile == "balanced" {
            4
        } else if profile == "custom" {
            self.selected.limits.total.min(8)
        } else {
            8
        }
    }

    fn launch_profile(config: &Value, env: Option<String>) -> String {
        // The pre-runtime probe uses null for a missing config. Existing
        // installations without a marker keep the former launch default.
        let default = if config.is_null() || config["resourceProfileDefault"] == "auto" {
            "auto"
        } else {
            "unlimited"
        };
        config["resourceProfile"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| env.filter(|s| !s.is_empty()))
            .unwrap_or_else(|| default.to_owned())
    }

    pub(crate) fn new(cpu: usize, memory: Option<u64>, config: &Value) -> Result<Self> {
        #[cfg(windows)]
        let memory = memory.or_else(super::metrics::process::physical_memory);
        let mib = 1024 * 1024;
        let automatic = if cpu < 2 || memory.is_some_and(|size| size < 2048 * mib) {
            "economy"
        } else {
            "balanced"
        };
        let requested = Self::launch_profile(config, std::env::var("INPX_RESOURCE_PROFILE").ok());
        // Allow more concurrent I/O for the throughput profile while keeping
        // the same per-task memory budget and the existing auto limits.
        let memory_slots = memory.map_or(8, |size| ((size / mib * 7 / 10) / 256).min(12) as usize);
        let estimated = cpu.saturating_mul(2).min(memory_slots).clamp(1, 8);
        let throughput = cpu.saturating_mul(6).min(memory_slots).clamp(1, 12);
        let explicit_max = number("INPX_RESOURCE_MAX_PROCESSES", 1, 16)?;
        let hard_max = explicit_max.unwrap_or(throughput);
        let mut launch_env = json!({});
        let mut read = |key, min, max| -> Result<Option<usize>> {
            let value = number(key, min, max)?;
            if let Some(n) = value {
                launch_env[key] = n.to_string().into();
            }
            Ok(value)
        };
        let local = |key: &str| {
            config[key]
                .as_u64()
                .map(|limit| limit.clamp(1, 16) as usize)
        };
        let total = read("INPX_RESOURCE_TOTAL", 1, 16)?.or_else(|| local("resourceTotal"));
        let images = read("INPX_RESOURCE_IMAGES", 1, 16)?.or_else(|| local("resourceImages"));
        let reviews = read("INPX_RESOURCE_REVIEWS", 1, 16)?.or_else(|| local("resourceReviews"));
        let conversion_env = match read("INPX_RESOURCE_CONVERSIONS", 1, 16)? {
            Some(limit) => Some(limit),
            None => read("INPX_CONVERSION_CONCURRENCY", 1, 16)?,
        };
        // Older Node installations wrote 2 even when the operator never chose a limit.
        let file_conversion_limit = config["conversionConcurrency"]
            .as_u64()
            .filter(|&n| {
                n != 2
                    && conversion_env.is_none()
                    && matches!(requested.as_str(), "auto" | "unlimited")
            })
            .map(|n| n.clamp(1, 16) as usize);
        let conversions = conversion_env
            .or_else(|| local("resourceConversions"))
            .or(file_conversion_limit);
        let background =
            read("INPX_RESOURCE_BACKGROUND", 1, 16)?.or_else(|| local("resourceBackground"));
        let timeout = read("INPX_RESOURCE_TASK_TIMEOUT_MS", 1000, 3_600_000)?
            .or_else(|| {
                config["resourceTaskTimeoutMs"]
                    .as_u64()
                    .map(|ms| ms.clamp(1000, 3_600_000) as usize)
            })
            .unwrap_or(120_000);
        if std::env::var("INPX_RESOURCE_MAX_PROCESSES").is_ok_and(|s| !s.is_empty()) {
            launch_env["INPX_RESOURCE_MAX_PROCESSES"] = hard_max.to_string().into();
        }
        let profiles = [
            ("economy", "Бережный", 2, 2, 2),
            ("balanced", "Сбалансированный", 4, 4, 4),
            ("performance", "Производительный", 12, 6, 6),
            (
                "unlimited",
                "Без ограничений",
                UNLIMITED,
                UNLIMITED,
                UNLIMITED,
            ),
        ]
        .map(|(id, name, count, parallel, bg)| {
            let total = if id == "unlimited" {
                total
                    .unwrap_or(UNLIMITED)
                    .min(explicit_max.unwrap_or(UNLIMITED))
            } else {
                let capacity = if id == "performance" {
                    throughput
                } else {
                    estimated
                };
                total.unwrap_or(count.min(capacity)).min(hard_max)
            };
            Profile {
                id,
                name,
                limits: Limits {
                    total,
                    images: images.unwrap_or(parallel).min(total),
                    reviews: reviews.unwrap_or(count).min(total),
                    conversions: conversions.unwrap_or(parallel).min(total),
                    background: background.unwrap_or(bg).min(total),
                },
            }
        });
        // Keep the saved draft independent of the four built-in profiles. A
        // smaller container can load it again without losing the original values.
        let custom_limits = config
            .get("resourceCustomLimits")
            .filter(|value| !value.is_null())
            .map(|value| Limits::custom(value, 16))
            .transpose()?;
        let overrides = json!({"total":total,"images":images,"reviews":reviews,
            "conversions":conversion_env.or_else(|| local("resourceConversions")),"background":background});
        let selected = if requested == "custom" {
            let saved = custom_limits.ok_or("Задайте лимиты своего режима")?;
            let total = total.unwrap_or(saved.total).min(hard_max);
            Profile {
                id: "custom",
                name: "Свой режим",
                limits: Limits {
                    total,
                    images: images.unwrap_or(saved.images).min(total),
                    reviews: reviews.unwrap_or(saved.reviews).min(total),
                    conversions: conversions.unwrap_or(saved.conversions).min(total),
                    background: background.unwrap_or(saved.background).min(total),
                },
            }
        } else {
            let id = if requested == "auto" {
                automatic
            } else {
                requested.as_str()
            };
            profiles.iter().find(|p| p.id == id)
                .ok_or("INPX_RESOURCE_PROFILE: auto, economy, balanced, performance, unlimited или custom")?
                .clone()
        };
        Ok(Self {
            stored: config["resourceProfile"].as_str().map(str::to_owned),
            requested,
            automatic,
            selected,
            profiles,
            custom_limits,
            overrides,
            hard_max,
            launch_env,
            file_conversion_limit,
            timeout: Duration::from_millis(timeout as u64),
        })
    }
}

impl Budget {
    pub(crate) fn new(policy: Policy) -> Self {
        Self {
            queue: Mutex::new(Queue {
                policy,
                sequence: 0,
                waiting: VecDeque::new(),
                active: [0; 4],
            }),
            changed: Condvar::new(),
        }
    }

    pub(crate) fn policy(&self) -> Policy {
        self.queue.lock().expect("resource queue").policy.clone()
    }

    pub(crate) fn selected_profile(&self) -> &'static str {
        self.queue
            .lock()
            .expect("resource queue")
            .policy
            .selected
            .id
    }

    pub(crate) fn configure(&self, policy: Policy) {
        self.queue.lock().expect("resource queue").policy = policy;
        self.changed.notify_all();
    }

    /// Optional workers only take idle slots and never queue ahead of user requests.
    pub(crate) fn spare_background(&self, count: usize) -> Vec<Permit<'_>> {
        let mut q = self.queue.lock().expect("resource queue");
        if !q.waiting.is_empty() {
            return Vec::new();
        }
        let limits = q.policy.selected.limits;
        let kind = Kind::Background;
        let count = count
            .min(limits.total.saturating_sub(q.active.iter().sum()))
            .min(limits.background.saturating_sub(q.active[kind as usize]));
        q.active[kind as usize] += count;
        (0..count).map(|_| Permit(self, kind)).collect()
    }

    /// Optional OPDS list annotations must never queue behind an active reader.
    pub(crate) fn try_archive(&self) -> Option<Permit<'_>> {
        self.try_archive_slot(false)
    }

    pub(crate) fn try_prefetch(&self) -> Option<Permit<'_>> {
        self.try_archive_slot(true)
    }

    fn try_archive_slot(&self, speculative: bool) -> Option<Permit<'_>> {
        let mut q = self.queue.try_lock().ok()?;
        let limits = q.policy.selected.limits;
        // Even an unlimited profile may be running in a small container.
        let total = if speculative {
            limits.total.min(q.policy.hard_max)
        } else {
            limits.total
        };
        if !q.waiting.is_empty()
            || q.active.iter().sum::<usize>() >= total
            || q.active[Kind::Archives as usize] >= limits.reviews
        {
            return None;
        }
        q.active[Kind::Archives as usize] += 1;
        Some(Permit(self, Kind::Archives))
    }

    /// A benchmark tests the candidate's limits, not the current preset. Count
    /// real work in the same budget and never jump ahead of a waiting request.
    pub(crate) fn try_benchmark(&self, kind: Kind, limits: Limits) -> Option<Permit<'_>> {
        let mut q = self.queue.lock().expect("resource queue");
        if !q.waiting.is_empty()
            || q.active.iter().sum::<usize>() >= limits.total.min(q.policy.hard_max)
            || q.active[kind as usize] >= limits.category(kind)
        {
            return None;
        }
        q.active[kind as usize] += 1;
        Some(Permit(self, kind))
    }

    pub(crate) fn acquire(&self, kind: Kind) -> Result<Permit<'_>> {
        let mut queue = self.queue.lock().expect("resource queue");
        let timeout = queue.policy.timeout;
        let id = queue.sequence;
        queue.sequence = queue.sequence.wrapping_add(1);
        queue.waiting.push_back((id, kind));
        // Serve the oldest eligible waiter. A saturated category cannot block other work.
        let (mut queue, timed) = self
            .changed
            .wait_timeout_while(queue, timeout, |q| {
                let limits = q.policy.selected.limits;
                q.active.iter().sum::<usize>() >= limits.total
                    || q.waiting
                        .iter()
                        .find(|(_, k)| q.active[*k as usize] < limits.category(*k))
                        .is_none_or(|(first, _)| *first != id)
            })
            .expect("resource wait");
        queue.waiting.retain(|(waiting, _)| *waiting != id);
        if timed.timed_out() {
            self.changed.notify_all();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "Истекло время ожидания ресурсов сервера",
            )
            .into());
        }
        queue.active[kind as usize] += 1;
        self.changed.notify_all();
        Ok(Permit(self, kind))
    }

    pub(crate) fn has_waiters(&self) -> bool {
        !self
            .queue
            .lock()
            .expect("resource queue")
            .waiting
            .is_empty()
    }

    pub(crate) fn runtime(&self) -> Value {
        let q = self.queue.lock().expect("resource queue");
        let active: usize = q.active.iter().sum();
        let background = q.active[Kind::Background as usize];
        json!({"active":active,"queued":q.waiting.len(),"foreground":active-background,"background":background})
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut queue = self.0.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.active[self.1 as usize] = queue.active[self.1 as usize].saturating_sub(1);
        self.0.changed.notify_all();
    }
}

const MAX_ADMISSION_WAITERS: usize = 256;
const LOW_MEMORY_WAITERS: usize = 32;
const ADMISSION_WAIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Request admission is independent from the shared processing budget. Keep
/// counting existing requests when an administrator changes its capacity.
pub(crate) struct AdmissionSlots {
    state: Mutex<SlotState>,
}

#[derive(Default)]
struct SlotState {
    active: usize,
    limit: usize,
    max_waiters: usize,
    interactive: VecDeque<Arc<tokio::sync::Notify>>,
    ordinary: VecDeque<Arc<tokio::sync::Notify>>,
}

impl SlotState {
    fn next(&self) -> Option<&Arc<tokio::sync::Notify>> {
        self.interactive.front().or_else(|| self.ordinary.front())
    }

    fn wake_next(&self) {
        if self.active < self.limit
            && let Some(next) = self.next()
        {
            next.notify_one();
        }
    }
}

pub(crate) struct AdmissionPermit(Arc<AdmissionSlots>);

// Cancellation and timeout must also hand the vacant slot to the next waiter.
struct Waiter<'a> {
    slots: &'a AdmissionSlots,
    notify: Arc<tokio::sync::Notify>,
    interactive: bool,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        let mut state = self.slots.state.lock().unwrap_or_else(|e| e.into_inner());
        let queue = if self.interactive {
            &mut state.interactive
        } else {
            &mut state.ordinary
        };
        queue.retain(|entry| !Arc::ptr_eq(entry, &self.notify));
        state.wake_next();
    }
}

impl AdmissionSlots {
    pub(crate) fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SlotState {
                limit,
                max_waiters: MAX_ADMISSION_WAITERS,
                ..SlotState::default()
            }),
        })
    }

    pub(crate) fn resize(&self, limit: usize, low_memory: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.limit = limit;
        state.max_waiters = if low_memory {
            LOW_MEMORY_WAITERS
        } else {
            MAX_ADMISSION_WAITERS
        };
        state.wake_next();
    }

    pub(crate) fn try_take(self: &Arc<Self>) -> Option<AdmissionPermit> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active >= state.limit || state.next().is_some() {
            return None;
        }
        state.active += 1;
        Some(AdmissionPermit(self.clone()))
    }

    pub(crate) async fn take(self: &Arc<Self>) -> Option<AdmissionPermit> {
        self.wait(false).await
    }

    pub(crate) async fn wait_interactive(self: &Arc<Self>) -> Option<AdmissionPermit> {
        self.wait(true).await
    }

    // Only called inside spawn_blocking, before taking catalogue or profile locks.
    pub(crate) fn take_interactive(self: &Arc<Self>) -> Option<AdmissionPermit> {
        self.try_take().or_else(|| {
            tokio::runtime::Handle::try_current()
                .ok()?
                .block_on(self.wait_interactive())
        })
    }

    // The WebSocket dispatch has already checked access in spawn_blocking.
    // A disconnected client must not keep a waiting worker or take a slot.
    pub(crate) fn take_for_socket<T>(
        self: &Arc<Self>,
        replies: &tokio::sync::mpsc::Sender<T>,
    ) -> Option<AdmissionPermit> {
        if replies.is_closed() {
            return None;
        }
        self.try_take().or_else(|| {
            tokio::runtime::Handle::try_current().ok()?.block_on(async {
                tokio::select! {
                    biased;
                    _ = replies.closed() => None,
                    permit = self.wait_interactive() => permit,
                }
            })
        })
    }

    async fn wait(self: &Arc<Self>, interactive: bool) -> Option<AdmissionPermit> {
        let waiter = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.active < state.limit && state.next().is_none() {
                state.active += 1;
                return Some(AdmissionPermit(self.clone()));
            }
            if state.ordinary.len() + state.interactive.len() >= state.max_waiters {
                return None;
            }
            let notify = Arc::new(tokio::sync::Notify::new());
            let queue = if interactive {
                &mut state.interactive
            } else {
                &mut state.ordinary
            };
            queue.push_back(notify.clone());
            state.wake_next();
            Waiter {
                slots: self,
                notify,
                interactive,
            }
        };
        let deadline = tokio::time::Instant::now() + ADMISSION_WAIT_TIMEOUT;
        loop {
            tokio::time::timeout_at(deadline, waiter.notify.notified())
                .await
                .ok()?;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.active < state.limit
                && state.next().is_some_and(|n| Arc::ptr_eq(n, &waiter.notify))
            {
                state.active += 1;
                return Some(AdmissionPermit(self.clone()));
            }
        }
    }
}

impl Drop for AdmissionPermit {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        state.wake_next();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn interactive_requests_go_first_and_cancelled_waiters_release_the_queue() {
        let slots = AdmissionSlots::new(1);
        let held = slots.try_take().unwrap();
        let mut cover = Box::pin(slots.take());
        let mut cancelled = Box::pin(slots.wait(true));
        let mut reader = Box::pin(slots.wait(true));
        tokio::select! {
            biased;
            _ = &mut cover => panic!("a slot is still held"),
            _ = tokio::task::yield_now() => {}
        }
        for request in [&mut cancelled, &mut reader] {
            tokio::select! {
                biased;
                _ = request => panic!("a slot is still held"),
                _ = tokio::task::yield_now() => {}
            }
        }
        drop(held);
        drop(cancelled);
        assert!(slots.try_take().is_none());
        let permit = reader.await.unwrap();
        assert!(slots.try_take().is_none());
        drop(permit);
        assert!(cover.await.is_some());
        assert!(slots.try_take().is_some());
    }

    #[tokio::test]
    async fn closing_socket_removes_waiter_while_slot_is_busy() {
        let slots = AdmissionSlots::new(1);
        let held = slots.try_take().unwrap();
        let (sender, receiver) = tokio::sync::mpsc::channel::<()>(1);
        let queue = slots.clone();
        let task = tokio::task::spawn_blocking(move || queue.take_for_socket(&sender));
        tokio::time::timeout(Duration::from_secs(5), async {
            while slots.state.lock().unwrap().interactive.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(receiver);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap()
                .is_none()
        );
        assert!(slots.state.lock().unwrap().interactive.is_empty());
        drop(held);
        assert!(slots.try_take().is_some());
    }

    #[tokio::test]
    async fn compact_admission_limits_waiters_and_keeps_existing_requests_on_resize() {
        let slots = AdmissionSlots::new(1);
        slots.resize(1, true);
        let held = slots.try_take().unwrap();
        let mut waiting = Vec::new();
        for _ in 0..LOW_MEMORY_WAITERS {
            let mut request = Box::pin(slots.wait_interactive());
            tokio::select! {
                biased;
                _ = &mut request => panic!("a slot is still held"),
                _ = tokio::task::yield_now() => {}
            }
            waiting.push(request);
        }
        assert!(slots.take().await.is_none());
        slots.resize(1, false);
        let mut next = Box::pin(slots.take());
        tokio::select! {
            biased;
            _ = &mut next => panic!("normal mode should admit more waiters"),
            _ = tokio::task::yield_now() => {}
        }
        drop(waiting);
        drop(held);
        assert!(next.await.is_some());
    }

    #[tokio::test]
    async fn admission_limits_pending_requests_and_recovers_after_cancellation() {
        let slots = AdmissionSlots::new(1);
        let held = slots.try_take().unwrap();
        let mut waiting = Vec::new();
        for _ in 0..MAX_ADMISSION_WAITERS {
            let mut request = Box::pin(slots.take());
            tokio::select! {
                biased;
                _ = &mut request => panic!("a slot is still held"),
                _ = tokio::task::yield_now() => {}
            }
            waiting.push(request);
        }
        assert!(slots.wait(true).await.is_none());
        drop(waiting);
        drop(held);
        assert!(slots.try_take().is_some());
    }

    #[tokio::test]
    async fn resizing_does_not_forget_active_logins() {
        let slots = AdmissionSlots::new(2);
        let first = slots.try_take().unwrap();
        let second = slots.try_take().unwrap();
        slots.resize(1, true);
        drop(first);
        assert!(slots.try_take().is_none());
        drop(second);
        let held = slots.try_take().unwrap();
        let queue = slots.clone();
        let pending = tokio::task::spawn_blocking(move || queue.take_interactive());
        slots.resize(2, false);
        assert!(pending.await.unwrap().is_some());
        drop(held);
    }

    #[test]
    fn throughput_scales_with_memory_and_never_changes_the_balanced_budget() {
        let limits = |mib, id| {
            let policy = Policy::new(2, Some(mib * 1024 * 1024), &Value::Null).unwrap();
            policy
                .profiles
                .into_iter()
                .find(|p| p.id == id)
                .unwrap()
                .limits
        };
        let values = |l: Limits| [l.total, l.reviews, l.images, l.conversions, l.background];
        assert_eq!(values(limits(8192_u64, "economy")), [2; 5]);
        assert_eq!(values(limits(8192, "balanced")), [4; 5]);
        assert_eq!(values(limits(8192, "performance")), [12, 12, 6, 6, 6]);
        assert_eq!(limits(3072, "balanced").total, 4);
        assert_eq!(limits(3072, "performance").total, 8);
        for size in [256, 512] {
            for id in ["economy", "balanced", "performance"] {
                assert_eq!(values(limits(size, id)), [1; 5]);
            }
            assert_eq!(limits(size, "unlimited").total, UNLIMITED);
        }
    }

    #[test]
    fn custom_limits_require_all_categories_and_survive_a_smaller_memory_budget() {
        let saved = json!({"total":5,"images":3,"reviews":4,"conversions":2,"background":1});
        let mut config = json!({"resourceProfile":"custom","resourceCustomLimits":saved});
        let policy = Policy::new(4, Some(8192 << 20), &config).unwrap();
        assert_eq!(policy.selected.id, "custom");
        assert_eq!(json!(policy.selected.limits), saved);
        assert!(Limits::custom(&saved, 4).is_err());
        for invalid in [json!(0), json!(6), json!(1.5), json!("2"), Value::Null] {
            let mut limits = saved.clone();
            limits["background"] = invalid;
            assert!(Limits::custom(&limits, 12).is_err());
        }
        let small = Policy::new(2, Some(256 << 20), &config).unwrap();
        assert_eq!(small.selected.limits.total, 1);
        assert_eq!(small.selected.limits.images, 1);
        assert_eq!(json!(small.custom_limits), saved);
        config["resourceProfile"] = json!("balanced");
        let balanced = Policy::new(4, Some(8192 << 20), &config).unwrap();
        assert_eq!(balanced.selected.limits.images, 4);
        assert_eq!(json!(balanced.custom_limits), saved);
    }

    #[test]
    fn fresh_installations_use_auto_without_overriding_saved_or_launch_profiles() {
        let new = serde_json::json!({"resourceProfileDefault":"auto","resourceProfile":null});
        assert_eq!(Policy::launch_profile(&Value::Null, None), "auto");
        assert_eq!(Policy::launch_profile(&new, Some(String::new())), "auto");
        assert_eq!(
            Policy::launch_profile(&new, Some("balanced".to_owned())),
            "balanced"
        );
        let old = serde_json::json!({"resourceProfile":null});
        assert_eq!(Policy::launch_profile(&old, None), "unlimited");
        assert_eq!(
            Policy::launch_profile(&old, Some("auto".to_owned())),
            "auto"
        );
        let saved =
            serde_json::json!({"resourceProfileDefault":"auto","resourceProfile":"unlimited"});
        assert_eq!(
            Policy::launch_profile(&saved, Some("economy".to_owned())),
            "unlimited"
        );
    }

    #[test]
    fn benchmark_shares_capacity_but_uses_its_own_limits_and_yields_to_waiters() {
        let mut policy = Policy::new(8, None, &Value::Null).unwrap();
        policy.hard_max = 3;
        policy.selected.limits.total = 1;
        policy.selected.limits.reviews = 1;
        let mut limits = policy.selected.limits;
        limits.total = 6;
        limits.reviews = 2;
        let budget = Budget::new(policy);
        let first = budget.try_benchmark(Kind::Archives, limits).unwrap();
        let second = budget.try_benchmark(Kind::Archives, limits).unwrap();
        assert!(budget.try_benchmark(Kind::Archives, limits).is_none());
        let real = budget.try_benchmark(Kind::Conversions, limits).unwrap();
        assert!(budget.try_benchmark(Kind::Images, limits).is_none());
        assert_eq!(budget.policy().selected.limits.total, 1);
        drop((first, second, real));
        let image = budget.acquire(Kind::Images).unwrap();
        limits.total = 1;
        assert!(budget.try_benchmark(Kind::Archives, limits).is_none());
        drop(image);
        budget
            .queue
            .lock()
            .unwrap()
            .waiting
            .push_back((1, Kind::Images));
        assert!(budget.try_benchmark(Kind::Archives, limits).is_none());
    }

    #[test]
    fn preview_read_ahead_uses_only_spare_memory_and_archive_slots() {
        let mut policy = Policy::new(8, None, &Value::Null).unwrap();
        policy.selected.limits.total = 8;
        policy.selected.limits.reviews = 8;
        policy.hard_max = 1;
        let budget = Budget::new(policy.clone());
        let _primary = budget.try_archive().unwrap();
        assert!(budget.try_prefetch().is_none());
        assert!(budget.try_archive().is_some());
        policy.hard_max = 2;
        budget.configure(policy.clone());
        let extra = budget.try_prefetch().unwrap();
        assert!(budget.try_prefetch().is_none());
        drop(extra);
        policy.selected.limits.reviews = 1;
        budget.configure(policy);
        assert!(budget.try_prefetch().is_none());
    }

    #[test]
    fn background_and_foreground_share_the_total_and_release_timed_out_waiters() {
        let mut policy = Policy::new(8, None, &Value::Null).unwrap();
        policy.selected.limits = Limits {
            total: 2,
            images: 1,
            reviews: 2,
            conversions: 2,
            background: 1,
        };
        policy.timeout = Duration::from_millis(10);
        let budget = Budget::new(policy);
        let background = budget.acquire(Kind::Background).unwrap();
        assert!(budget.spare_background(3).is_empty());
        let image = budget.acquire(Kind::Images).unwrap();
        assert!(budget.try_archive().is_none());
        assert!(budget.acquire(Kind::Conversions).is_err());
        drop(image);
        assert!(budget.try_archive().is_some());
        assert!(budget.acquire(Kind::Background).is_err());
        let archive = budget.acquire(Kind::Archives).unwrap();
        assert_eq!(
            budget.runtime(),
            json!({"active":2,"queued":0,"foreground":1,"background":1})
        );
        drop((background, archive));
        let spare = budget.spare_background(3);
        assert_eq!(spare.len(), 1);
        assert!(budget.spare_background(1).is_empty());
        drop(spare);
        assert!(budget.acquire(Kind::Conversions).is_ok());
    }
}
