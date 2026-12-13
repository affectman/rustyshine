//! Short-lived answers for session checks that the hot path repeats on every frame,
//! audio packet and input event. Each check costs registry, SCM or WTS calls, and at
//! 120 fps with a 1 kHz mouse that added up to more than a thousand SCM calls a
//! second. A desktop switch is still seen within `RECHECK`, and DXGI reports
//! `ACCESS_LOST` on its own in between.
use anyhow::Result;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

pub(super) const RECHECK: Duration = Duration::from_millis(100);

/// The last value of a cheap-to-copy answer, reused for `RECHECK`.
pub(super) struct Recent<T> {
    value: Mutex<Option<(Instant, T)>>,
}
impl<T: Copy> Recent<T> {
    pub(super) const fn new() -> Self {
        Self {
            value: Mutex::new(None),
        }
    }
    pub(super) fn get(&self, read: impl FnOnce() -> T) -> T {
        let mut slot = self.value.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, value)) = *slot
            && at.elapsed() < RECHECK
        {
            return value;
        }
        let value = read();
        *slot = Some((Instant::now(), value));
        value
    }
    /// Read now, whatever is kept, and keep the new answer for the next `get`.
    pub(super) fn refresh(&self, read: impl FnOnce() -> T) -> T {
        let value = read();
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), value));
        value
    }
}

/// A check whose success is reused for `RECHECK`. A failure is never reused,
/// so the next call sees a recovery at once.
pub(super) struct RecentOk {
    passed: Mutex<Option<Instant>>,
}
impl RecentOk {
    pub(super) const fn new() -> Self {
        Self {
            passed: Mutex::new(None),
        }
    }
    pub(super) fn check(&self, run: impl FnOnce() -> Result<()>) -> Result<()> {
        let mut passed = self.passed.lock().unwrap_or_else(|e| e.into_inner());
        if passed.is_some_and(|at| at.elapsed() < RECHECK) {
            return Ok(());
        }
        *passed = None;
        run()?;
        *passed = Some(Instant::now());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_success_is_reused_and_a_failure_is_checked_again() {
        let calls = Cell::new(0);
        let recent = RecentOk::new();
        let failing = || {
            calls.set(calls.get() + 1);
            anyhow::bail!("locked")
        };
        assert!(recent.check(failing).is_err());
        assert!(recent.check(failing).is_err());
        assert_eq!(calls.get(), 2);
        let passing = || {
            calls.set(calls.get() + 1);
            Ok(())
        };
        recent.check(passing).unwrap();
        recent.check(passing).unwrap();
        assert_eq!(calls.get(), 3);

        let values = Recent::new();
        assert_eq!(values.get(|| 7), 7);
        assert_eq!(values.get(|| 8), 7);
        // A fresh read replaces what the next `get` reuses.
        assert_eq!(values.refresh(|| 9), 9);
        assert_eq!(values.get(|| 10), 9);
    }
}
