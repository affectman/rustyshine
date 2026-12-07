//! The last encoder test result, kept in `hardware-test.json` next to the settings.
//! It belongs to one GPU and driver: a new driver makes it stale, not wrong.
use crate::platform::encoder_test::{
    AdapterIdentity, BENCH_VERSION, TestOutcome, TestSnapshot, TestState,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stored {
    pub version: u32,
    pub fingerprint: String,
    pub completed_at_ms: u64,
    pub outcome: TestOutcome,
}

#[derive(Clone, Debug)]
pub enum Validity {
    None,
    Valid(Stored),
    Stale(Stored, String),
}

pub struct TestStore {
    path: PathBuf,
    /// The run already written, so polling stores each result once.
    absorbed: Mutex<u64>,
    /// Only a started test is polled; in service mode each poll crosses the
    /// console pipe, which also serves Moonlight's codec queries.
    polling: AtomicBool,
    last: Mutex<TestSnapshot>,
    /// When the stored result was written, read once from the file.
    stamp: Mutex<Option<Option<u64>>>,
}

impl TestStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            absorbed: Mutex::new(0),
            polling: AtomicBool::new(false),
            last: Mutex::new(TestSnapshot::default()),
            stamp: Mutex::new(None),
        }
    }

    /// Changes whenever a new result is stored, so the panel knows to refetch it.
    pub fn stamp(&self) -> u64 {
        let mut stamp = self.stamp.lock().unwrap_or_else(|e| e.into_inner());
        stamp
            .get_or_insert_with(|| self.load().map(|s| s.completed_at_ms))
            .unwrap_or(0)
    }

    /// Run a test command and remember what it returned.
    pub fn command(&self, run: impl FnOnce() -> TestSnapshot, start: bool) -> TestSnapshot {
        if start {
            self.polling.store(true, Ordering::Release);
        }
        let snapshot = run();
        self.remember(&snapshot);
        snapshot
    }

    /// The current state, asking the test only while one runs.
    pub fn status(&self, read: impl FnOnce() -> TestSnapshot) -> TestSnapshot {
        if self.polling.load(Ordering::Acquire) {
            let snapshot = read();
            self.remember(&snapshot);
            snapshot
        } else {
            self.last.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }
    }

    fn remember(&self, snapshot: &TestSnapshot) {
        if snapshot.state != TestState::Running {
            self.polling.store(false, Ordering::Release);
        }
        if let Err(e) = self.absorb(snapshot) {
            tracing::warn!("Результат проверки кодирования не сохранён: {e:#}");
        }
        let mut kept = snapshot.clone();
        // The outcome lives in the file once stored; /state does not need it.
        kept.outcome = None;
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = kept;
    }

    pub fn load(&self) -> Option<Stored> {
        let bytes = std::fs::read(&self.path).ok()?;
        serde_json::from_slice(&bytes)
            .inspect_err(|e| tracing::warn!("{} не прочитан: {e}", self.path.display()))
            .ok()
    }

    /// Keep a finished run. Cancelled and failed runs are not stored.
    pub fn absorb(&self, snapshot: &TestSnapshot) -> Result<()> {
        let (TestState::Done, Some(outcome)) = (snapshot.state, snapshot.outcome.as_ref()) else {
            return Ok(());
        };
        let mut absorbed = self.absorbed.lock().unwrap_or_else(|e| e.into_inner());
        if *absorbed == snapshot.run {
            return Ok(());
        }
        let stored = Stored {
            version: BENCH_VERSION,
            fingerprint: outcome.adapter.fingerprint(),
            completed_at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            outcome: outcome.clone(),
        };
        crate::settings::save_json(&self.path, &stored)?;
        *self.stamp.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some(stored.completed_at_ms));
        *absorbed = snapshot.run;
        Ok(())
    }

    pub fn validity(&self, current: Option<&AdapterIdentity>) -> Validity {
        validity(self.load(), current)
    }
}

pub fn validity(stored: Option<Stored>, current: Option<&AdapterIdentity>) -> Validity {
    let Some(stored) = stored else {
        return Validity::None;
    };
    let Some(current) = current else {
        // Without a passport yet, trust the stored result for this GPU.
        return Validity::Valid(stored);
    };
    if stored.version != BENCH_VERSION {
        return Validity::Stale(stored, "Проверка Rustyshine обновилась".into());
    }
    if stored.fingerprint == current.fingerprint() {
        return Validity::Valid(stored);
    }
    let before = &stored.outcome.adapter;
    let reason = if before.name == current.name && before.device_id == current.device_id {
        format!("Драйвер обновлён: {} → {}", before.driver, current.driver)
    } else {
        format!("Видеокарта сменилась: {}", current.name)
    };
    Validity::Stale(stored, reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(driver: &str) -> AdapterIdentity {
        AdapterIdentity {
            name: "NVIDIA GeForce RTX 3080 Ti".into(),
            vendor_id: 0x10de,
            device_id: 0x2208,
            driver: driver.into(),
        }
    }

    fn done(run: u64) -> TestSnapshot {
        TestSnapshot {
            run,
            state: TestState::Done,
            outcome: Some(TestOutcome {
                version: BENCH_VERSION,
                adapter: adapter("566.36"),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn a_finished_run_is_stored_once_and_goes_stale_with_a_new_driver() {
        let dir = tempfile::tempdir().unwrap();
        let store = TestStore::new(dir.path().join("hardware-test.json"));
        assert!(matches!(
            store.validity(Some(&adapter("566.36"))),
            Validity::None
        ));
        store.absorb(&done(1)).unwrap();
        std::fs::write(dir.path().join("marker"), b"").unwrap();
        let first = std::fs::metadata(dir.path().join("hardware-test.json"))
            .unwrap()
            .modified()
            .unwrap();
        store.absorb(&done(1)).unwrap();
        assert_eq!(
            std::fs::metadata(dir.path().join("hardware-test.json"))
                .unwrap()
                .modified()
                .unwrap(),
            first
        );
        assert!(matches!(
            store.validity(Some(&adapter("566.36"))),
            Validity::Valid(_)
        ));
        match store.validity(Some(&adapter("572.16"))) {
            Validity::Stale(_, reason) => assert_eq!(reason, "Драйвер обновлён: 566.36 → 572.16"),
            other => panic!("{other:?}"),
        }
        let other_gpu = AdapterIdentity {
            name: "NVIDIA GeForce RTX 4090".into(),
            device_id: 0x2684,
            ..adapter("566.36")
        };
        assert!(matches!(
            store.validity(Some(&other_gpu)),
            Validity::Stale(..)
        ));
    }

    #[test]
    fn cancelled_runs_and_broken_files_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let store = TestStore::new(dir.path().join("hardware-test.json"));
        let mut cancelled = done(2);
        cancelled.state = TestState::Cancelled;
        store.absorb(&cancelled).unwrap();
        assert!(store.load().is_none());
        std::fs::write(dir.path().join("hardware-test.json"), b"{broken").unwrap();
        assert!(store.load().is_none());
    }
}
