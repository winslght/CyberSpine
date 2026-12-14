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
    DisclosureBlocked { at: i64, gate: BlockReason },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockReason {
    AvailabilityMismatch,
    RouteMismatch,
    BriefTextDisclosure,
    RequestTextDisclosure,
    SessionLocked,
    SessionUnknown,
    ResidentStatusUnreadable,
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

fn admit(host: &Mutex<Host>, now: ResidentClock, session: Session) -> Result<(), BlockReason> {
    match session {
        Session::Locked => return Err(BlockReason::SessionLocked),
        Session::Unknown => return Err(BlockReason::SessionUnknown),
        Session::Unlocked => {}
    }
    let mut host = host
        .lock()
        .map_err(|_| BlockReason::ResidentStatusUnreadable)?;
    // The explicit one-shot launch approval is independent of the schedule
    // that suppresses proactive work. The audited status read is still required.
    host.audited_status(now, session)
        .map(|_| ())
        .map_err(|_| BlockReason::ResidentStatusUnreadable)
}

fn consult<T: Transport, C: Clock>(
    adapter: &mut Adapter<T, C>,
    approved: Availability,
    observed: Availability,
    mut admit: impl FnMut() -> Result<(), BlockReason>,
    mut record: impl FnMut(Audit),
) {
    let at = adapter.clock.now_ms();
    let mut dispatch_audit = None;
    let mut block = None;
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
                block = if approved != observed {
                    Some(BlockReason::AvailabilityMismatch)
                } else if review.provider != PROVIDER || *review.origin != deepseek::origin() {
                    Some(BlockReason::RouteMismatch)
                } else if !approve_brief_disclosure(review) {
                    Some(BlockReason::RequestTextDisclosure)
                } else {
                    admit().err()
                };
                block.is_none()
            },
            audit: &mut |event| dispatch_audit = Some(event),
            on_block: &mut |_| {},
        }
        .summarize_deepseek_brief(&brief)
    });

    if let Some(event) = dispatch_audit {
        let audit = match event {
            DispatchAudit::BriefFailed {
                at,
                kind: Error::DisclosureBlocked,
            } => {
                // The adapter checks the model and brief line before invoking review.
                Audit::DisclosureBlocked {
                    at,
                    gate: block.unwrap_or(BlockReason::BriefTextDisclosure),
                }
            }
            other => Audit::Dispatch(other),
        };
        record(audit);
    } else {
        // Credential and configuration checks can return before the audit hook.
        match &result {
            Ok(None) => record(Audit::NotConfigured(at)),
            Err(kind) => record(Audit::Dispatch(DispatchAudit::BriefFailed {
                at,
                kind: *kind,
            })),
            Ok(Some(_)) => {}
        }
    }
    if let Ok(Some(summary)) = result {
        journal_summary(&summary);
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
        Audit::DisclosureBlocked { at, gate } => {
            let _ = writeln!(
                status,
                "Desktop top brain status=Failed reason=DisclosureBlocked block={gate:?}"
            );
            let event = DispatchAudit::BriefFailed {
                at: *at,
                kind: Error::DisclosureBlocked,
            };
            let _ = writeln!(
                stderr().lock(),
                "Desktop top brain audit=Dispatch({event:?}) block={gate:?}"
            );
            return;
        }
    }
    let _ = writeln!(stderr().lock(), "Desktop top brain audit={audit:?}");
}

#[cfg(test)]
mod tests;
