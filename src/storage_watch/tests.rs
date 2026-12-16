use super::*;
use crate::harness_runtime::DiskSpace;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

fn overview(is_low: bool, tasks: &[&str], bytes: u64) -> StorageOverview {
    StorageOverview {
        disk: Some(DiskSpace {
            free_bytes: 1,
            total_bytes: 2,
            is_low,
        }),
        evidence_bytes: 10,
        largest_tasks: Vec::new(),
        finding_count: 0,
        prune: Ok(PruneSummary {
            is_complete: true,
            file_count: tasks.len() as u64,
            bytes,
            eligible_tasks: tasks.iter().map(|t| (*t).to_owned()).collect(),
            waiting_count: 0,
            blocked_count: 0,
            next_due: None,
        }),
    }
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "condition not reached in time");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn low_disk_alerts_once_per_streak_and_again_after_recovery() {
    let now = SystemTime::now();
    let (first, alerts) = settle(&WatchRecord::default(), overview(true, &[], 0), now);
    assert_eq!(alerts, vec![LOW_DISK_MESSAGE.to_owned()]);
    let (second, alerts) = settle(&first, overview(true, &[], 0), now);
    assert!(alerts.is_empty());
    let (recovered, alerts) = settle(&second, overview(false, &[], 0), now);
    assert!(alerts.is_empty());
    let (_, alerts) = settle(&recovered, overview(true, &[], 0), now);
    assert_eq!(alerts.len(), 1);
}

#[test]
fn unknown_disk_space_keeps_the_previous_streak() {
    let now = SystemTime::now();
    let (low, _) = settle(&WatchRecord::default(), overview(true, &[], 0), now);
    let mut unknown = overview(false, &[], 0);
    unknown.disk = None;
    let (after, alerts) = settle(&low, unknown, now);
    assert!(alerts.is_empty());
    assert!(after.has_alerted_low_disk);
}

#[test]
fn candidates_alert_only_above_the_threshold_and_for_new_tasks() {
    let now = SystemTime::now();
    let small = CANDIDATE_ALERT_BYTES - 1;
    let (below, alerts) = settle(&WatchRecord::default(), overview(false, &["a"], small), now);
    assert!(alerts.is_empty());
    assert!(below.alerted_tasks.is_empty());
    let (above, alerts) = settle(&below, overview(false, &["a"], CANDIDATE_ALERT_BYTES), now);
    assert_eq!(alerts.len(), 1);
    assert!(alerts[0].contains("1 個任務"));
    let (same, alerts) = settle(&above, overview(false, &["a"], CANDIDATE_ALERT_BYTES), now);
    assert!(alerts.is_empty());
    let (_, alerts) = settle(
        &same,
        overview(false, &["a", "b"], CANDIDATE_ALERT_BYTES),
        now,
    );
    assert_eq!(alerts.len(), 1);
}

#[test]
fn a_failed_preview_keeps_the_alerted_tasks() {
    let now = SystemTime::now();
    let (alerted, _) = settle(
        &WatchRecord::default(),
        overview(false, &["a"], CANDIDATE_ALERT_BYTES),
        now,
    );
    let mut failed = overview(false, &[], 0);
    failed.prune = Err("preview failed".into());
    let (after, alerts) = settle(&alerted, failed, now);
    assert!(alerts.is_empty());
    assert_eq!(after.alerted_tasks, vec!["a".to_owned()]);
}

#[test]
fn a_partial_preview_keeps_alerted_tasks_it_could_not_judge() {
    let now = SystemTime::now();
    let (alerted, _) = settle(
        &WatchRecord::default(),
        overview(false, &["a"], CANDIDATE_ALERT_BYTES),
        now,
    );
    let mut partial = overview(false, &[], 0);
    if let Ok(prune) = &mut partial.prune {
        prune.is_complete = false;
    }
    let (kept, _) = settle(&alerted, partial, now);
    assert_eq!(kept.alerted_tasks, vec!["a".to_owned()]);
    let (cleared, _) = settle(&kept, overview(false, &[], 0), now);
    assert!(cleared.alerted_tasks.is_empty());
}

#[test]
fn paused_checks_neither_notify_nor_mark_conditions_as_alerted() {
    let now = SystemTime::now();
    let paused = WatchRecord {
        is_paused: true,
        ..WatchRecord::default()
    };
    let (quiet, alerts) = settle(&paused, overview(true, &["a"], CANDIDATE_ALERT_BYTES), now);
    assert!(alerts.is_empty());
    assert!(!quiet.has_alerted_low_disk);
    assert!(quiet.alerted_tasks.is_empty());
    let resumed = WatchRecord {
        is_paused: false,
        ..quiet
    };
    let (_, alerts) = settle(&resumed, overview(true, &["a"], CANDIDATE_ALERT_BYTES), now);
    assert_eq!(alerts.len(), 2);
}

#[test]
fn unreadable_cache_keeps_the_setting_and_corrupt_files_report_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("watch.json");
    fs::write(&path, r#"{"is_paused":true,"latest":{"disk":null}}"#).unwrap();
    let (record, error) = load_initial_record(Some(&path));
    assert!(record.is_paused && record.latest.is_none() && error.is_none());
    fs::write(&path, "not json").unwrap();
    let (record, error) = load_initial_record(Some(&path));
    assert_eq!(record, WatchRecord::default());
    assert!(error.unwrap().contains("無法讀取提醒設定"));
    let (_, error) = load_initial_record(Some(&dir.path().join("missing.json")));
    assert!(error.is_none());
}

#[test]
fn checks_are_due_daily_and_after_the_clock_moves_back() {
    let now = SystemTime::now();
    assert!(is_due(None, now));
    assert!(!is_due(Some(now - Duration::from_secs(60)), now));
    assert!(is_due(Some(now - CHECK_INTERVAL), now));
    assert!(is_due(Some(now + Duration::from_secs(60)), now));
}

#[test]
fn checks_persist_their_result_and_notify_once_per_new_task() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("watch.json");
    let calls = Arc::new(AtomicUsize::new(0));
    let sent = Arc::new(Mutex::new(Vec::<String>::new()));
    let (probe_calls, outbox) = (Arc::clone(&calls), Arc::clone(&sent));
    let watch = StorageWatch::start(
        Some(path.clone()),
        Box::new(move |_| {
            let n = probe_calls.fetch_add(1, Ordering::SeqCst);
            let tasks = if n < 2 { vec!["t0"] } else { vec!["t0", "t1"] };
            Ok(overview(false, &tasks, CANDIDATE_ALERT_BYTES))
        }),
        Box::new(move |message| outbox.lock().unwrap().push(message.to_owned())),
    );
    wait_until(|| sent.lock().unwrap().len() == 1 && !watch.view().is_checking);
    assert_eq!(load_record(&path).unwrap(), Some(watch.view().record));
    watch.request_check();
    wait_until(|| calls.load(Ordering::SeqCst) == 2 && !watch.view().is_checking);
    assert_eq!(
        sent.lock().unwrap().len(),
        1,
        "the same task is not repeated"
    );
    watch.request_check();
    wait_until(|| sent.lock().unwrap().len() == 2 && !watch.view().is_checking);
    let saved = load_record(&path).unwrap().unwrap();
    assert_eq!(saved.alerted_tasks, vec!["t0".to_owned(), "t1".to_owned()]);
}

#[test]
fn paused_watch_runs_only_on_request_and_remembers_the_setting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("watch.json");
    let paused = WatchRecord {
        is_paused: true,
        ..WatchRecord::default()
    };
    crate::harness_prefs::save(&path, &paused).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let sent = Arc::new(AtomicUsize::new(0));
    let (probe_calls, outbox) = (Arc::clone(&calls), Arc::clone(&sent));
    let watch = StorageWatch::start(
        Some(path.clone()),
        Box::new(move |_| {
            probe_calls.fetch_add(1, Ordering::SeqCst);
            Ok(overview(true, &[], 0))
        }),
        Box::new(move |_| {
            outbox.fetch_add(1, Ordering::SeqCst);
        }),
    );
    thread::sleep(Duration::from_millis(100));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    watch.request_check();
    wait_until(|| calls.load(Ordering::SeqCst) == 1 && !watch.view().is_checking);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(
        sent.load(Ordering::SeqCst),
        0,
        "paused checks do not notify"
    );
    watch.set_paused(false);
    assert!(!load_record(&path).unwrap().unwrap().is_paused);
    watch.request_check();
    wait_until(|| sent.load(Ordering::SeqCst) == 1);
}

#[test]
fn dropping_the_watch_cancels_a_running_check() {
    let started = Arc::new(AtomicBool::new(false));
    let probe_started = Arc::clone(&started);
    let watch = StorageWatch::start(
        None,
        Box::new(move |cancel| {
            probe_started.store(true, Ordering::SeqCst);
            while !cancel.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
            anyhow::bail!("cancelled")
        }),
        Box::new(|_| ()),
    );
    wait_until(|| started.load(Ordering::SeqCst));
    let begin = Instant::now();
    drop(watch);
    assert!(begin.elapsed() < Duration::from_secs(2));
}

#[test]
fn failed_checks_report_the_error_without_retrying_immediately() {
    let calls = Arc::new(AtomicUsize::new(0));
    let probe_calls = Arc::clone(&calls);
    let watch = StorageWatch::start(
        None,
        Box::new(move |_| {
            probe_calls.fetch_add(1, Ordering::SeqCst);
            anyhow::bail!("storage commands missing")
        }),
        Box::new(|_| ()),
    );
    wait_until(|| watch.view().error.is_some());
    thread::sleep(Duration::from_millis(100));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(watch.view().record.checked_at.is_none());
    watch.set_paused(true);
    assert!(
        watch.view().error.is_some(),
        "saving a setting keeps the check error"
    );
}

#[test]
fn a_panicking_check_reports_an_error_and_accepts_new_requests() {
    let calls = Arc::new(AtomicUsize::new(0));
    let probe_calls = Arc::clone(&calls);
    let watch = StorageWatch::start(
        None,
        Box::new(move |_| {
            probe_calls.fetch_add(1, Ordering::SeqCst);
            panic!("probe failed")
        }),
        Box::new(|_| ()),
    );
    wait_until(|| watch.view().error.is_some() && !watch.view().is_checking);
    assert!(watch.view().error.unwrap().contains("意外中止"));
    watch.request_check();
    wait_until(|| calls.load(Ordering::SeqCst) == 2);
}
