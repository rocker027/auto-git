use crate::harness_runtime::{PruneSummary, StorageOverview};
use anyhow::Result;
use serde::{Deserialize, Deserializer, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const IDLE_WAIT: Duration = Duration::from_secs(10 * 60);
pub const CANDIDATE_ALERT_BYTES: u64 = 1 << 30;
#[cfg(target_os = "macos")]
const NOTIFICATION_SCRIPT: &str =
    "on run argv\ndisplay notification (item 1 of argv) with title \"Harness Desktop\"\nend run";
const LOW_DISK_MESSAGE: &str =
    "Harness 證據所在磁碟的剩餘空間偏低。請到「Harness 設定 › 版本管理」查看證據空間。";

pub type Probe = Box<dyn Fn(&AtomicBool) -> Result<StorageOverview> + Send>;
pub type Notifier = Box<dyn Fn(&str) + Send>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchRecord {
    #[serde(default)]
    pub is_paused: bool,
    #[serde(default)]
    pub checked_at: Option<SystemTime>,
    #[serde(default, deserialize_with = "deserialize_cached_overview")]
    pub latest: Option<StorageOverview>,
    #[serde(default)]
    alerted_tasks: Vec<String>,
    #[serde(default)]
    has_alerted_low_disk: bool,
}

#[derive(Clone, Debug)]
pub struct WatchView {
    pub record: WatchRecord,
    pub is_checking: bool,
    pub error: Option<String>,
}

struct WatchState {
    record: WatchRecord,
    is_checking: bool,
    should_run_now: bool,
    error: Option<String>,
    attempted_at: Option<SystemTime>,
}

struct Shared {
    state: Mutex<WatchState>,
    wake: Condvar,
    stop: AtomicBool,
    cancel: AtomicBool,
    path: Option<PathBuf>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, WatchState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct StorageWatch {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl StorageWatch {
    pub fn start(path: Option<PathBuf>, probe: Probe, notify: Notifier) -> Self {
        let (record, error) = load_initial_record(path.as_deref());
        let shared = Arc::new(Shared {
            state: Mutex::new(WatchState {
                record,
                is_checking: false,
                should_run_now: false,
                error,
                attempted_at: None,
            }),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            path,
        });
        let owner = Arc::clone(&shared);
        let worker = thread::spawn(move || run_checks(&owner, &probe, &notify));
        Self {
            shared,
            worker: Some(worker),
        }
    }

    pub fn view(&self) -> WatchView {
        let state = self.shared.lock();
        WatchView {
            record: state.record.clone(),
            is_checking: state.is_checking,
            error: state.error.clone(),
        }
    }

    pub fn request_check(&self) {
        let mut state = self.shared.lock();
        if !state.is_checking {
            state.should_run_now = true;
            self.shared.wake.notify_all();
        }
    }

    pub fn set_paused(&self, is_paused: bool) {
        let mut state = self.shared.lock();
        state.record.is_paused = is_paused;
        if let Err(error) = save_record(self.shared.path.as_deref(), &state.record) {
            state.error = Some(format!("無法保存提醒設定。{error:#}"));
        }
        self.shared.wake.notify_all();
    }
}

impl Drop for StorageWatch {
    fn drop(&mut self) {
        {
            let _wakeup_guard = self.shared.lock();
            self.shared.stop.store(true, Ordering::Release);
            self.shared.cancel.store(true, Ordering::Release);
            self.shared.wake.notify_all();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run_checks(shared: &Shared, probe: &Probe, notify: &Notifier) {
    while wait_for_turn(shared) {
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| probe(&shared.cancel)))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("空間檢查意外中止")));
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        for message in finish_check(shared, outcome) {
            notify(&message);
        }
    }
}

fn wait_for_turn(shared: &Shared) -> bool {
    let mut state = shared.lock();
    loop {
        if shared.stop.load(Ordering::Acquire) {
            return false;
        }
        let now = SystemTime::now();
        let last = state.record.checked_at.max(state.attempted_at);
        if state.should_run_now || (!state.record.is_paused && is_due(last, now)) {
            state.should_run_now = false;
            state.is_checking = true;
            state.attempted_at = Some(now);
            return true;
        }
        state = shared
            .wake
            .wait_timeout(state, IDLE_WAIT)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

fn finish_check(shared: &Shared, outcome: Result<StorageOverview>) -> Vec<String> {
    let mut state = shared.lock();
    state.is_checking = false;
    let overview = match outcome {
        Ok(overview) => overview,
        Err(error) => {
            state.error = Some(format!("{error:#}"));
            return Vec::new();
        }
    };
    let (record, alerts) = settle(&state.record, overview, SystemTime::now());
    state.record = record;
    state.error = save_record(shared.path.as_deref(), &state.record)
        .err()
        .map(|error| format!("無法保存檢查結果。{error:#}"));
    alerts
}

fn is_due(last: Option<SystemTime>, now: SystemTime) -> bool {
    last.is_none_or(|at| {
        now.duration_since(at)
            .map_or(true, |elapsed| elapsed >= CHECK_INTERVAL)
    })
}

fn settle(
    previous: &WatchRecord,
    overview: StorageOverview,
    now: SystemTime,
) -> (WatchRecord, Vec<String>) {
    let mut alerts = Vec::new();
    let is_disk_low = overview.disk.as_ref().map(|disk| disk.is_low);
    if is_disk_low == Some(true) && !previous.has_alerted_low_disk {
        alerts.push(LOW_DISK_MESSAGE.to_owned());
    }
    let alerted_tasks = match &overview.prune {
        Ok(prune) => track_candidates(&previous.alerted_tasks, prune, &mut alerts),
        Err(_) => previous.alerted_tasks.clone(),
    };
    let mut record = WatchRecord {
        is_paused: previous.is_paused,
        checked_at: Some(now),
        latest: Some(overview),
        alerted_tasks,
        has_alerted_low_disk: is_disk_low.unwrap_or(previous.has_alerted_low_disk),
    };
    if previous.is_paused {
        alerts.clear();
        record.has_alerted_low_disk &= previous.has_alerted_low_disk;
        record
            .alerted_tasks
            .retain(|task| previous.alerted_tasks.contains(task));
    }
    (record, alerts)
}

fn track_candidates(
    alerted: &[String],
    prune: &PruneSummary,
    alerts: &mut Vec<String>,
) -> Vec<String> {
    let mut tracked: Vec<String> = alerted
        .iter()
        .filter(|task| !prune.is_complete || prune.eligible_tasks.contains(task))
        .cloned()
        .collect();
    if prune.bytes < CANDIDATE_ALERT_BYTES {
        return tracked;
    }
    let fresh: Vec<&String> = prune
        .eligible_tasks
        .iter()
        .filter(|task| !alerted.contains(task))
        .collect();
    if !fresh.is_empty() {
        alerts.push(candidate_message(prune));
        tracked.extend(fresh.into_iter().cloned());
    }
    tracked
}

fn candidate_message(prune: &PruneSummary) -> String {
    format!(
        "有 {} 個任務的原始媒體已到保存期限，約 {}。請到「Harness 設定 › 版本管理」查看，清理須另行確認。",
        prune.eligible_tasks.len(),
        size_label(prune.bytes)
    )
}

pub fn size_label(bytes: u64) -> String {
    const MIB: f64 = (1u64 << 20) as f64;
    const GIB: f64 = (1u64 << 30) as f64;
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.2} GiB", value / GIB)
    } else {
        format!("{:.1} MiB", value / MIB)
    }
}

fn deserialize_cached_overview<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<StorageOverview>, D::Error> {
    let cached = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(cached).ok())
}

fn load_initial_record(path: Option<&Path>) -> (WatchRecord, Option<String>) {
    match path.map(load_record).transpose() {
        Ok(record) => (record.flatten().unwrap_or_default(), None),
        Err(error) => (
            WatchRecord::default(),
            Some(format!("無法讀取提醒設定，已改用預設值。{error:#}")),
        ),
    }
}

fn load_record(path: &Path) -> Result<Option<WatchRecord>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(serde_json::from_slice(&bytes)?))
}

fn save_record(path: Option<&Path>, record: &WatchRecord) -> Result<()> {
    match path {
        Some(path) => crate::harness_prefs::save(path, record),
        None => Ok(()),
    }
}

pub fn system_notifier() -> Notifier {
    Box::new(|message: &str| {
        #[cfg(target_os = "macos")]
        {
            let text = message.to_owned();
            thread::spawn(move || {
                let _ = std::process::Command::new("/usr/bin/osascript")
                    .arg("-e")
                    .arg(NOTIFICATION_SCRIPT)
                    .arg(text)
                    .status();
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = message;
    })
}

#[cfg(test)]
mod tests;
