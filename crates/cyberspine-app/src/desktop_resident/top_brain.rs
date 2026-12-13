use super::Host;
use crate::{loop_once::approve_brief_disclosure, mcp_stdio::session};
use cyberspine_agent::resident::{Clock as ResidentClock, Session};
use cyberspine_core::Availability;
use cyberspine_disclosure::TaintSet;
use cyberspine_topbrain::{
    Adapter, Cancellation, Clock, DispatchAudit, Error, EscalationBrief, GatedProvider, Judgment,
    ProviderId, TimeoutMs,
    deepseek::{self, Outcome, Transport},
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
        report_audit(Audit::NotConfigured(now));
    } else {
        let _ = writeln!(stdout().lock(), "Desktop top brain status=Idle");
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
    let outcome = consult(
        &mut adapter,
        approved,
        observed,
        || admit(host, now, session()),
        report_audit,
    );
    if let Ok(Outcome::Plan(plan)) = outcome {
        let _ = writeln!(
            stdout().lock(),
            "Desktop top brain advice={:?} expires_at_ms={}",
            plan.recommendations,
            plan.expires_at_ms
        );
    }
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
) -> Result<Outcome, Error> {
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
        .plan_deepseek_brief(&brief)
    });

    // Credential and configuration checks can return before the adapter's audit hook.
    if !adapter_audited {
        match result {
            Ok(Outcome::NotConfigured) => record(Audit::NotConfigured(at)),
            Err(kind) => record(Audit::Dispatch(DispatchAudit::BriefFailed { at, kind })),
            Ok(Outcome::Plan(_)) => {}
        }
    }
    result
}

fn report_audit(audit: Audit) {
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
