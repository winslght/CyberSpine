use super::Host;
use crate::{loop_once::approve_brief_disclosure, mcp_stdio::session};
use cyberspine_agent::resident::{Clock as ResidentClock, Session};
use cyberspine_core::Availability;
use cyberspine_disclosure::TaintSet;
use cyberspine_topbrain::{
    Adapter, Cancellation, Clock, DispatchAudit, Error, EscalationBrief, GatedProvider, Judgment,
    ProviderId, TimeoutMs,
    deepseek::{self, BriefSummary, Transport},
};
use std::{
    io::{Write, stderr, stdout},
    sync::Mutex,
    time::Instant,
};

const PROVIDER: ProviderId = ProviderId(1);
const TIMEOUT: TimeoutMs = TimeoutMs(10_000);

struct BriefClock {
    initial: ResidentClock,
    started: Instant,
}

impl Clock for BriefClock {
    fn now_ms(&self) -> i64 {
        self.initial
            .unix_ms
            .saturating_add(self.elapsed_ms() as i64)
    }

    fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Audit {
    NotConfigured(i64),
    Dispatch(DispatchAudit),
}

pub(super) fn report_idle(now: i64) {
    if std::env::var_os(deepseek::API_KEY_ENV).is_none_or(|key| key.is_empty()) {
        report_audit(&Audit::NotConfigured(now));
    } else {
        let _ = writeln!(stdout().lock(), "Desktop top brain status=NotConnected");
    }
}

pub(super) fn consult_once(
    host: &Mutex<Host>,
    now: ResidentClock,
    approved: Availability,
    observed: Availability,
) {
    let mut adapter = deepseek::adapter(
        PROVIDER,
        BriefClock {
            initial: now,
            started: Instant::now(),
        },
        Cancellation::default(),
        TIMEOUT,
    );
    consult(
        &mut adapter,
        approved,
        observed,
        || admit(host, now, session()),
        |event| report_audit(&event),
    );
}

fn journal_summary(summary: &BriefSummary) {
    // The adapter validates the single-line text. This entry is advisory output only.
    let _ = writeln!(
        stdout().lock(),
        "Desktop top brain journal=untrusted-advisory expires_at_ms={} text={}",
        summary.expires_at_ms(),
        summary.text()
    );
}

fn admit(host: &Mutex<Host>, now: ResidentClock, session: Session) -> bool {
    session == Session::Unlocked
        && host.lock().is_ok_and(|mut host| {
            host.audited_status(now, session).is_ok() && !host.policy().quiet()
        })
}

fn consult<T: Transport, C: Clock>(
    adapter: &mut Adapter<T, C>,
    approved: Availability,
    observed: Availability,
    mut admit: impl FnMut() -> bool,
    mut record: impl FnMut(Audit),
) {
    let at = adapter.clock.now_ms();
    let mut adapter_audited = false;
    let result = EscalationBrief::for_current_context(
        observed,
        Judgment::AssessUncertainty,
        at,
        at.saturating_add(EscalationBrief::MAX_LIFETIME_MS),
    )
    .map_err(|_| Error::InvalidInput)
    .and_then(|brief| {
        GatedProvider {
            provider: adapter,
            sensitive: &TaintSet::default(),
            approve: &mut |review| {
                // The launch approval names this brief's availability explicitly.
                // The provider seals the reviewed bytes against the route and expiry.
                approved == observed
                    && review.provider == PROVIDER
                    && *review.origin == deepseek::origin()
                    && approve_brief_disclosure(review)
                    && admit()
            },
            audit: &mut |event| {
                adapter_audited = true;
                record(Audit::Dispatch(event));
            },
            on_block: &mut |_| {},
        }
        .summarize_deepseek_brief(&brief)
    });

    // Credential and configuration checks can return before the adapter's audit hook.
    match result {
        Ok(Some(summary)) => journal_summary(&summary),
        Ok(None) if !adapter_audited => record(Audit::NotConfigured(at)),
        Err(kind) if !adapter_audited => {
            record(Audit::Dispatch(DispatchAudit::BriefFailed { at, kind }));
        }
        _ => {}
    }
}

fn report_audit(audit: &Audit) {
    let mut status = stdout().lock();
    match audit {
        Audit::NotConfigured(_) => {
            let _ = writeln!(status, "Desktop top brain status=NotConfigured");
        }
        Audit::Dispatch(DispatchAudit::ResponseReceived(_)) => {
            let _ = writeln!(status, "Desktop top brain status=ResponseReceived");
        }
        Audit::Dispatch(DispatchAudit::BriefFailed { kind, .. }) => {
            let _ = writeln!(status, "Desktop top brain status=Failed reason={kind:?}");
        }
        Audit::Dispatch(DispatchAudit::Failed(_)) => {
            let _ = writeln!(status, "Desktop top brain status=Failed");
        }
    }
    let _ = writeln!(stderr().lock(), "Desktop top brain audit={audit:?}");
}

#[cfg(test)]
mod tests;
