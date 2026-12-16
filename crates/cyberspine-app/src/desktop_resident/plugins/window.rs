use super::super::{LifecycleState, Session, control::Control, session};
use cyberspine_ipc::today::PluginState;
use cyberspine_ipc::{ControlRevision, ScreenStatusProvider};
use cyberspine_sensing::screen::{ScreenReason, ScreenStatus};
use cyberspine_sensing_win::screen::ScreenSensor;
use cyberspine_store::{Retention, SensitiveStorage, Store};
use std::{
    os::windows::fs::MetadataExt,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

const LEDGER: &str = "screen-uia.db";
const RETENTION_INTERVAL: Duration = Duration::from_secs(60);
const SUMMARY_LIFETIME_MS: i64 = 60 * 60 * 1_000;
const SUMMARY_REFRESH_MS: i64 = SUMMARY_LIFETIME_MS - 2 * 60 * 1_000;

pub(in super::super) struct ScreenRuntime {
    enabled: bool,
    sensor: ScreenSensor,
    ledger: Option<Store>,
    cache: Arc<Mutex<ScreenStatus>>,
    last_retention: Option<Instant>,
    revision: Option<ControlRevision>,
}

impl ScreenRuntime {
    pub(in super::super) fn start(enabled: bool) -> Self {
        let ledger = enabled.then(open_ledger).flatten();
        let status = match (enabled, ledger.is_some()) {
            (false, _) => ScreenStatus::Disabled,
            (true, true) => ScreenStatus::Waiting,
            (true, false) => {
                eprintln!("screen_uia unavailable reason=ledger_unavailable");
                ScreenStatus::Unavailable {
                    reason: ScreenReason::LedgerUnavailable,
                }
            }
        };
        Self {
            enabled,
            sensor: ScreenSensor::default(),
            ledger,
            cache: Arc::new(Mutex::new(status)),
            last_retention: None,
            revision: None,
        }
    }

    pub(in super::super) fn provider(
        &self,
        control: Arc<Control>,
    ) -> Arc<dyn ScreenStatusProvider> {
        Arc::new(ScreenProjection {
            control,
            cache: self.cache.clone(),
        })
    }

    pub(in super::super) fn set_enabled(&mut self, enabled: bool) -> bool {
        let quiescent = enabled || self.sensor.quiesce();
        if self.enabled == enabled {
            return quiescent;
        }
        self.suspend();
        self.enabled = enabled;
        self.ledger = enabled.then(open_ledger).flatten();
        self.last_retention = None;
        if let Ok(mut cache) = self.cache.lock() {
            *cache = match (enabled, self.ledger.is_some()) {
                (false, _) => ScreenStatus::Disabled,
                (true, true) => ScreenStatus::Waiting,
                (true, false) => ScreenStatus::Unavailable {
                    reason: ScreenReason::LedgerUnavailable,
                },
            };
        }
        quiescent
    }

    pub(in super::super) fn switch_ready(&self) -> bool {
        !self.enabled || self.ledger.is_some()
    }

    pub(in super::super) fn availability(&self) -> Option<bool> {
        match *self.cache.lock().ok()? {
            ScreenStatus::Observed { .. } => Some(true),
            ScreenStatus::Unavailable { .. } => Some(false),
            ScreenStatus::Disabled | ScreenStatus::Waiting => None,
        }
    }

    pub(in super::super) fn suspend(&mut self) {
        self.sensor.suspend();
        if let Ok(mut cache) = self.cache.lock()
            && matches!(*cache, ScreenStatus::Observed { .. })
        {
            *cache = ScreenStatus::Waiting;
        }
    }

    pub(in super::super) fn tick(
        &mut self,
        now_ms: i64,
        session: Session,
        revision: ControlRevision,
    ) {
        if self.revision.replace(revision) != Some(revision) {
            self.suspend();
        }
        let Some(ledger) = self.ledger.as_mut() else {
            return;
        };
        if session != Session::Unlocked {
            self.suspend();
            return;
        }
        let now = Instant::now();
        if self
            .last_retention
            .is_none_or(|last| now.saturating_duration_since(last) >= RETENTION_INTERVAL)
        {
            if ledger.retain(now_ms, Retention::default()).is_err() {
                self.ledger_failed();
                return;
            }
            self.last_retention = Some(now);
            if let Ok(cache) = self.cache.lock()
                && match *cache {
                    ScreenStatus::Observed { at_ms, .. } => refresh_due(at_ms, now_ms),
                    ScreenStatus::Waiting | ScreenStatus::Unavailable { .. } => true,
                    ScreenStatus::Disabled => false,
                }
            {
                self.sensor.request_refresh();
            }
        }
        let status = match self.sensor.poll(now) {
            Ok(Some(summary)) => ScreenStatus::Observed {
                summary,
                at_ms: now_ms,
            },
            Ok(None) => return,
            Err(reason) => ScreenStatus::Unavailable { reason },
        };
        // A rapid session change can happen while the previous worker result
        // was in flight. Check again before ever writing provider text to disk.
        if matches!(status, ScreenStatus::Observed { .. })
            && super::super::session() != Session::Unlocked
        {
            self.suspend();
            return;
        }
        if self.cache.lock().is_ok_and(|previous| {
            status.same_reading(&previous)
                && !matches!(&*previous, ScreenStatus::Observed { at_ms, .. }
                    if refresh_due(*at_ms, now_ms))
        }) {
            return;
        }
        match status.fact(now_ms).map(|fact| {
            ledger.append_fact_with_storage(&fact, Some(now_ms), SensitiveStorage::AllowPlaintext)
        }) {
            Some(Ok(true)) => {
                log_status(&status);
                if let Ok(mut cache) = self.cache.lock() {
                    *cache = status;
                }
            }
            Some(Ok(false)) => {}
            _ => self.ledger_failed(),
        }
    }

    fn ledger_failed(&mut self) {
        self.suspend();
        self.ledger = None;
        if let Ok(mut cache) = self.cache.lock() {
            *cache = ScreenStatus::Unavailable {
                reason: ScreenReason::LedgerUnavailable,
            };
        }
        eprintln!("screen_uia unavailable reason=ledger_unavailable");
    }
}

struct ScreenProjection {
    control: Arc<Control>,
    cache: Arc<Mutex<ScreenStatus>>,
}

impl ScreenStatusProvider for ScreenProjection {
    fn screen_status(&self) -> Option<ScreenStatus> {
        let (host, gate) = self.control.lock().ok()?;
        if !PluginState::enabled(Some(gate.plugins.window?)) {
            return Some(ScreenStatus::Disabled);
        }
        let reason = match host.policy().state() {
            LifecycleState::Running if gate.running() => match session() {
                Session::Unlocked => None,
                Session::Locked => Some(ScreenReason::SessionLocked),
                Session::Unknown => Some(ScreenReason::SessionUnknown),
            },
            LifecycleState::Paused(_) => Some(ScreenReason::ResidentPaused),
            _ => Some(ScreenReason::ResidentUnavailable),
        };
        if let Some(reason) = reason {
            return Some(ScreenStatus::Unavailable { reason });
        }
        let now_ms = super::super::clock()?.unix_ms;
        let status = self.cache.try_lock().ok()?;
        Some(match &*status {
            ScreenStatus::Observed { at_ms, .. } if expired(*at_ms, now_ms) => {
                ScreenStatus::Waiting
            }
            status => status.clone(),
        })
    }
}

fn refresh_due(at_ms: i64, now_ms: i64) -> bool {
    at_ms > now_ms || now_ms.saturating_sub(at_ms) >= SUMMARY_REFRESH_MS
}

fn expired(at_ms: i64, now_ms: i64) -> bool {
    at_ms > now_ms || now_ms.saturating_sub(at_ms) >= SUMMARY_LIFETIME_MS
}

fn open_ledger() -> Option<Store> {
    let root = crate::launcher::prepare_default_dirs(false).ok()?;
    // The launcher verifies the profile directory. Decline existing reparse
    // points for SQLite's files as well, so the selected ledger stays local.
    for name in [LEDGER, "screen-uia.db-wal", "screen-uia.db-shm"] {
        if !ordinary_or_missing(&root.join(name)) {
            return None;
        }
    }
    Store::open(root.join(LEDGER)).ok()
}

fn ordinary_or_missing(path: &Path) -> bool {
    match path.symlink_metadata() {
        Ok(meta) => meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

fn log_status(status: &ScreenStatus) {
    match status {
        ScreenStatus::Observed { summary, at_ms } => println!(
            "screen_uia observed at_ms={at_ms} app_known={} title_present={} controls={} types={:?} fragments={} partial={}",
            summary.application.is_some(),
            summary.title.is_some(),
            summary.control_count(),
            summary.controls,
            summary.fragments.len(),
            summary.partial,
        ),
        ScreenStatus::Unavailable { reason } => eprintln!(
            "screen_uia {:?} reason={}",
            reason.availability(),
            reason.code(),
        ),
        ScreenStatus::Disabled | ScreenStatus::Waiting => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_resident::tests::capture_resident_log;
    use cyberspine_sensing::screen::ScreenSummary;

    #[test]
    fn screen_log_reports_status_without_provider_text() {
        const APP: &str = "task282-screen-app.exe";
        const TITLE: &str = "task282-private-window-title";
        const FRAGMENT: &str = "task282-private-screen-fragment";
        let test = concat!(
            module_path!(),
            "::screen_log_reports_status_without_provider_text"
        );
        if let Some((stdout, stderr)) = capture_resident_log(test) {
            for private in [APP, TITLE, FRAGMENT] {
                assert!(
                    !stdout.contains(private) && !stderr.contains(private),
                    "屏幕明细进入了日志"
                );
            }
            assert!(
                stdout.contains("screen_uia observed at_ms=1 app_known=true title_present=true")
            );
            assert!(stdout.contains("fragments=1"));
            assert!(stderr.contains("reason=ledger_unavailable"));
            return;
        }
        let mut summary = ScreenSummary::start(Some(APP), TITLE.chars());
        summary.fragments.push(FRAGMENT.into());
        log_status(&ScreenStatus::Observed { summary, at_ms: 1 });
        log_status(&ScreenStatus::Unavailable {
            reason: ScreenReason::LedgerUnavailable,
        });
    }
}
