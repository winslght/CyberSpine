//! On-demand Ask loop. Explicit ask -> optional bounded context snapshot
//! -> disclosure gate -> provider -> payload-free audit. Reachable
//! in-process and, via `ResidentAskHandler`, over the Ui IPC role.
//! No actions, no top-brain, no network, no polling.
//!
//! The provider trait lives here because `cyberspine-localmodel::Provider`
//! is a Situation classifier (Request carries no free text); a real local
//! Q&A model adapter implements `AskProvider` later without changing the
//! gate/audit/single-flight rules below.

use cyberspine_agent::resident::{AskTicket, AuditSink, Clock, ResidentController, SessionContext};
use cyberspine_core::{Availability, ContextSnapshot, PrivacyLevel};
use cyberspine_disclosure::{DisclosureGate, Verdict};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub const MAX_CONTEXT_FIELDS: usize = 16;
pub const MAX_CONTEXT_BYTES: usize = 4096;
pub const MAX_ANSWER_BYTES: usize = 8192;
const MAX_AUDIT_ROWS: usize = 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum AskOutcome {
    Answered {
        text: String,
        context_used: bool,
        fields_dropped: usize,
    },
    Denied,
    Busy,
    Unavailable,
    TimedOut,
}

// Constructed by real provider adapters and tests; the fake never fails.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskProviderError {
    Timeout,
    Unavailable,
}

/// Sanitized by construction: errors carry no prompt/payload/provider text.
pub trait AskProvider: Send + Sync + 'static {
    fn ask(&self, prompt: &str, deadline: Instant) -> Result<String, AskProviderError>;
}

/// Deterministic fake: never echoes the prompt back.
pub struct FakeAskProvider;

impl AskProvider for FakeAskProvider {
    fn ask(&self, _prompt: &str, _deadline: Instant) -> Result<String, AskProviderError> {
        Ok("synthetic answer".to_owned())
    }
}

/// Payload-free audit row: outcome tag and counters only, never query,
/// context, response text, or provider error strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskAudit {
    pub outcome: &'static str,
    pub context_used: bool,
    pub fields_dropped: usize,
    pub elapsed_ms: u64,
}

pub struct AskService<P: AskProvider> {
    provider: Arc<P>,
    sensitive: Vec<String>,
    in_flight: Arc<AtomicBool>,
    audit: Mutex<Vec<AskAudit>>,
}

struct FlightGuard(Arc<AtomicBool>);

impl Drop for FlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn answer_is_safe(text: &str, sensitive: &[String]) -> bool {
    !text.trim().is_empty()
        && text.len() <= MAX_ANSWER_BYTES
        && !text.chars().any(|c| {
            (c.is_control() && c != '\n' && c != '\t')
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        })
        && !sensitive
            .iter()
            .any(|needle| text.contains(needle.as_str()))
}

impl<P: AskProvider> AskService<P> {
    pub fn new(provider: P, sensitive: Vec<String>) -> Self {
        Self {
            provider: Arc::new(provider),
            sensitive: sensitive.into_iter().filter(|n| !n.is_empty()).collect(),
            in_flight: Arc::new(AtomicBool::new(false)),
            audit: Mutex::new(Vec::new()),
        }
    }

    #[cfg(test)]
    pub fn audit(&self) -> Vec<AskAudit> {
        self.audit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn record(&self, outcome: &'static str, context_used: bool, dropped: usize, start: Instant) {
        let entry = AskAudit {
            outcome,
            context_used,
            fields_dropped: dropped,
            elapsed_ms: start.elapsed().as_millis() as u64,
        };
        let mut audit = self
            .audit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if audit.len() >= MAX_AUDIT_ROWS {
            audit.remove(0);
        }
        audit.push(entry);
    }

    /// `snapshot` is called only after the query passes the gate and only
    /// when `include_context` is true; wire it to `audited_snapshot`.
    // Unanchored entry kept for unit tests; production paths use ask_resident.
    #[allow(dead_code)]
    pub fn ask(
        &self,
        query: &str,
        include_context: bool,
        deadline: Instant,
        snapshot: impl FnOnce() -> Result<ContextSnapshot, ()>,
    ) -> AskOutcome {
        self.ask_inner(query, include_context, deadline, None, snapshot)
    }

    fn ask_inner(
        &self,
        query: &str,
        include_context: bool,
        deadline: Instant,
        ticket: Option<&AskTicket>,
        snapshot: impl FnOnce() -> Result<ContextSnapshot, ()>,
    ) -> AskOutcome {
        let start = Instant::now();
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.record("busy", false, 0, start);
            return AskOutcome::Busy;
        }
        let guard = FlightGuard(Arc::clone(&self.in_flight));

        let needles: Vec<&str> = self.sensitive.iter().map(String::as_str).collect();
        let gate = DisclosureGate::new(&needles);
        // Query first: a denied query never touches snapshot or provider.
        // check_text also rejects empty/whitespace and >1024-byte queries.
        if gate.check_text(query) != Verdict::Allow
            || ticket.is_some_and(|ticket| !ticket.allows_text(query))
        {
            self.record("denied", false, 0, start);
            return AskOutcome::Denied;
        }
        if Instant::now() >= deadline {
            self.record("timed_out", false, 0, start);
            return AskOutcome::TimedOut;
        }

        let mut fields: Vec<String> = Vec::new();
        let mut dropped = 0usize;
        let mut context_bytes = 0usize;
        if include_context {
            let view = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(snapshot)) {
                Ok(Ok(view)) => view,
                Ok(Err(())) | Err(_) => {
                    self.record("unavailable", false, 0, start);
                    return AskOutcome::Unavailable;
                }
            };
            if Instant::now() >= deadline {
                self.record("timed_out", false, 0, start);
                return AskOutcome::TimedOut;
            }
            for fact in &view.facts {
                let availability = match fact.availability {
                    Availability::Observed => "observed",
                    Availability::TemporarilyUnavailable => "temporarily_unavailable",
                    Availability::Unavailable => "unavailable",
                };
                let rendered = format!(
                    "{} [{} observed_at_ms={}]: {}",
                    fact.kind, availability, fact.observed_at_ms, fact.payload
                );
                let separator = usize::from(!fields.is_empty());
                let allowed = fact.validate().is_ok()
                    && !fact.is_expired_at(view.generated_at_ms)
                    && fact.privacy.may_enter_context(PrivacyLevel::Internal)
                    && gate.check_kind(&fact.kind) == Verdict::Allow
                    && gate.check_text(&rendered) == Verdict::Allow
                    && ticket.is_none_or(|ticket| {
                        ticket.allows_kind(&fact.kind) && ticket.allows_text(&rendered)
                    });
                if !allowed
                    || fields.len() >= MAX_CONTEXT_FIELDS
                    || context_bytes + separator + rendered.len() > MAX_CONTEXT_BYTES
                {
                    dropped += 1;
                    continue;
                }
                context_bytes += separator + rendered.len();
                fields.push(rendered);
            }
        }
        let context_used = !fields.is_empty();
        let prompt = if context_used {
            format!("{}\n\nContext:\n{}", query, fields.join("\n"))
        } else {
            query.to_owned()
        };
        // Gate the exact rendered prompt too: per-field checks cannot see
        // a needle reconstructed across field boundaries.
        if ticket.is_some_and(|ticket| ticket.answer_tainted(&prompt))
            || self
                .sensitive
                .iter()
                .any(|needle| !needle.is_empty() && prompt.contains(needle.as_str()))
        {
            self.record("denied", context_used, dropped, start);
            return AskOutcome::Denied;
        }
        if Instant::now() >= deadline {
            self.record("timed_out", context_used, dropped, start);
            return AskOutcome::TimedOut;
        }
        // Provider runs on a detached worker: a hung/panicking adapter
        // cannot freeze the caller. On timeout the flight slot stays held
        // (Busy) until the worker actually returns, so hung adapters
        // cannot accumulate; the worker releases it.
        let (tx, rx) = mpsc::sync_channel(1);
        let provider = Arc::clone(&self.provider);
        let flight = Arc::clone(&self.in_flight);
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                provider.ask(&prompt, deadline)
            }));
            let _ = tx.send(match outcome {
                Ok(result) => result,
                Err(_) => Err(AskProviderError::Unavailable),
            });
            // Release even if the caller already timed out and forgot its
            // guard, so a stalled adapter wedges Busy only until it returns.
            flight.store(false, Ordering::Release);
        });
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(Ok(text)) => {
                if Instant::now() >= deadline {
                    self.record("timed_out", context_used, dropped, start);
                    return AskOutcome::TimedOut;
                }
                if !answer_is_safe(&text, &self.sensitive)
                    || ticket.is_some_and(|ticket| ticket.answer_tainted(&text))
                {
                    self.record("unavailable", context_used, dropped, start);
                    return AskOutcome::Unavailable;
                }
                self.record("answered", context_used, dropped, start);
                AskOutcome::Answered {
                    text,
                    context_used,
                    fields_dropped: dropped,
                }
            }
            Ok(Err(AskProviderError::Timeout)) => {
                self.record("timed_out", context_used, dropped, start);
                AskOutcome::TimedOut
            }
            Ok(Err(AskProviderError::Unavailable)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.record("unavailable", context_used, dropped, start);
                AskOutcome::Unavailable
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Worker still running: keep slot held (Busy) until it
                // returns and releases the flag itself.
                std::mem::forget(guard);
                self.record("timed_out", context_used, dropped, start);
                AskOutcome::TimedOut
            }
        }
    }
}

/// Anchored Ask: admission, live taint, pause/generation re-check and the
/// hash-chained Store audit all come from the resident. The host borrow is
/// held across provider work in-process; the ticket re-check is what makes
/// the same flow safe once IPC lets pause/settings interleave. An answer
/// is delivered only if `finish_ask` re-validates and audits successfully.
#[cfg(test)]
pub fn ask_resident<P: AskProvider, A: AuditSink>(
    service: &AskService<P>,
    host: &mut ResidentController<A>,
    clock: Clock,
    context: SessionContext,
    query: &str,
    include_context: bool,
    deadline: Instant,
) -> AskOutcome {
    let Ok(ticket) = host.begin_ask(clock, context) else {
        return AskOutcome::Unavailable;
    };
    let outcome = service.ask_inner(query, include_context, deadline, Some(&ticket), || {
        host.audited_snapshot(clock).map_err(|_| ())
    });
    let tag = match outcome {
        AskOutcome::Answered { .. } => "answered",
        AskOutcome::Denied => "denied",
        AskOutcome::Busy => "busy",
        AskOutcome::TimedOut => "timed_out",
        AskOutcome::Unavailable => "unavailable",
    };
    if host.finish_ask(clock, context, ticket, tag).is_err() {
        return AskOutcome::Unavailable;
    }
    outcome
}

/// Split-borrow anchored Ask for IPC serving: the resident lock is held
/// only for begin/snapshot/finish, never across provider work, so pause,
/// lock and taint rotation genuinely interleave mid-flight and are
/// caught by `finish_ask`. Clock and session are re-sampled at each
/// phase; a poisoned resident lock fails closed as Unavailable.
pub fn ask_resident_shared<P: AskProvider, A: AuditSink>(
    service: &AskService<P>,
    host: &Mutex<ResidentController<A>>,
    clock: impl Fn() -> Clock,
    context: impl Fn() -> SessionContext,
    query: &str,
    include_context: bool,
    deadline: Instant,
) -> AskOutcome {
    let ticket = {
        let Ok(mut host) = host.lock() else {
            return AskOutcome::Unavailable;
        };
        match host.begin_ask(clock(), context()) {
            Ok(ticket) => ticket,
            Err(_) => return AskOutcome::Unavailable,
        }
    };
    let outcome = service.ask_inner(query, include_context, deadline, Some(&ticket), || {
        let mut host = host.lock().map_err(|_| ())?;
        host.audited_snapshot(clock()).map_err(|_| ())
    });
    let tag = match outcome {
        AskOutcome::Answered { .. } => "answered",
        AskOutcome::Denied => "denied",
        AskOutcome::Busy => "busy",
        AskOutcome::TimedOut => "timed_out",
        AskOutcome::Unavailable => "unavailable",
    };
    let finished = host.lock().map_err(|_| ()).and_then(|mut host| {
        host.finish_ask(clock(), context(), ticket, tag)
            .map_err(|_| ())
    });
    if finished.is_err() {
        return AskOutcome::Unavailable;
    }
    outcome
}

/// IPC Ui-role adapter: transport auth/caps live in cyberspine-ipc;
/// admission, gating, single-flight and audit live here and in the
/// resident. Not yet wired into the `--agent --ipc` serve mode, which
/// still opens a read-only Agent without a ResidentController.
pub struct ResidentAskHandler<P: AskProvider, A: AuditSink> {
    service: AskService<P>,
    host: Arc<Mutex<ResidentController<A>>>,
    clock: Arc<dyn Fn() -> Clock + Send + Sync>,
    context: Arc<dyn Fn() -> SessionContext + Send + Sync>,
}

impl<P: AskProvider, A: AuditSink> ResidentAskHandler<P, A> {
    pub fn new(
        service: AskService<P>,
        host: Arc<Mutex<ResidentController<A>>>,
        clock: Arc<dyn Fn() -> Clock + Send + Sync>,
        context: Arc<dyn Fn() -> SessionContext + Send + Sync>,
    ) -> Self {
        Self {
            service,
            host,
            clock,
            context,
        }
    }
}

impl<P: AskProvider, A: AuditSink + Send> cyberspine_ipc::AskHandler for ResidentAskHandler<P, A> {
    fn ask(&self, request: cyberspine_ipc::AskRequest) -> cyberspine_ipc::AskReply {
        let deadline = Instant::now() + Duration::from_millis(request.deadline_ms);
        match ask_resident_shared(
            &self.service,
            &self.host,
            || (self.clock)(),
            || (self.context)(),
            &request.query,
            request.include_context,
            deadline,
        ) {
            AskOutcome::Answered {
                text,
                context_used,
                fields_dropped,
            } => cyberspine_ipc::AskReply::Answered {
                text,
                context_used,
                fields_dropped,
            },
            AskOutcome::Denied => cyberspine_ipc::AskReply::Denied,
            AskOutcome::Busy => cyberspine_ipc::AskReply::Busy,
            AskOutcome::TimedOut => cyberspine_ipc::AskReply::TimedOut,
            AskOutcome::Unavailable => cyberspine_ipc::AskReply::Unavailable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_core::{Availability, Fact};
    use serde_json::json;
    use std::cell::Cell;
    use std::sync::mpsc;
    use std::time::Duration;

    #[derive(Default)]
    struct Capturing {
        prompts: Mutex<Vec<String>>,
        fail: Option<AskProviderError>,
    }

    impl AskProvider for Capturing {
        fn ask(&self, prompt: &str, _deadline: Instant) -> Result<String, AskProviderError> {
            self.prompts.lock().unwrap().push(prompt.to_owned());
            match self.fail {
                Some(error) => Err(error),
                None => Ok("canned response text".to_owned()),
            }
        }
    }

    fn fact(kind: &str, privacy: PrivacyLevel, payload: serde_json::Value) -> Fact {
        Fact {
            id: format!("id-{kind}"),
            source: "synthetic".into(),
            kind: kind.into(),
            observed_at_ms: 1,
            valid_until_ms: Some(60_000),
            privacy,
            availability: Availability::Observed,
            dedupe_key: None,
            payload,
        }
    }

    fn snapshot(facts: Vec<Fact>) -> ContextSnapshot {
        ContextSnapshot {
            generated_at_ms: 1,
            valid_until_ms: 60_000,
            facts,
            hypotheses: vec![],
            suppressed_fact_count: 0,
        }
    }

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    #[test]
    fn mixed_snapshot_drops_canary_and_denied_fields() {
        let service = AskService::new(Capturing::default(), vec!["private-canary".to_owned()]);
        let view = snapshot(vec![
            fact("power", PrivacyLevel::Internal, json!({"level": 80})),
            fact("note", PrivacyLevel::Internal, json!("private-canary")),
            fact("secret_kind", PrivacyLevel::Sensitive, json!({"x": 1})),
        ]);
        let outcome = service.ask("how is power", true, deadline(), || Ok(view));
        assert_eq!(
            outcome,
            AskOutcome::Answered {
                text: "canned response text".into(),
                context_used: true,
                fields_dropped: 2,
            }
        );
        let prompts = service.provider.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("power"));
        assert!(!prompts[0].contains("private-canary"));
        assert!(!prompts[0].contains("secret_kind"));
    }

    #[test]
    fn no_context_never_calls_snapshot() {
        let service = AskService::new(Capturing::default(), vec![]);
        let called = Cell::new(false);
        let outcome = service.ask("hello there", false, deadline(), || {
            called.set(true);
            Err(())
        });
        assert!(matches!(
            outcome,
            AskOutcome::Answered {
                context_used: false,
                fields_dropped: 0,
                ..
            }
        ));
        assert!(!called.get());
    }

    #[test]
    fn denied_query_never_reaches_snapshot_or_provider() {
        let service = AskService::new(Capturing::default(), vec!["private-canary".to_owned()]);
        let called = Cell::new(false);
        let outcome = service.ask("tell me private-canary", true, deadline(), || {
            called.set(true);
            Err(())
        });
        assert_eq!(outcome, AskOutcome::Denied);
        assert!(!called.get());
        assert!(service.provider.prompts.lock().unwrap().is_empty());
        assert_eq!(
            service.ask("   ", false, deadline(), || Err(())),
            AskOutcome::Denied
        );
    }

    #[test]
    fn deny_all_context_proceeds_query_only() {
        let service = AskService::new(Capturing::default(), vec!["private-canary".to_owned()]);
        let view = snapshot(vec![fact(
            "note",
            PrivacyLevel::Internal,
            json!("private-canary"),
        )]);
        let outcome = service.ask("status please", true, deadline(), || Ok(view));
        assert!(matches!(
            outcome,
            AskOutcome::Answered {
                context_used: false,
                fields_dropped: 1,
                ..
            }
        ));
    }

    #[test]
    fn caps_bound_fields_and_bytes() {
        let service = AskService::new(Capturing::default(), vec![]);
        let facts: Vec<Fact> = (0..40)
            .map(|i| {
                fact(
                    &format!("metric{i}"),
                    PrivacyLevel::Internal,
                    json!({"v": "x".repeat(200)}),
                )
            })
            .collect();
        let outcome = service.ask("summarize", true, deadline(), || Ok(snapshot(facts)));
        let AskOutcome::Answered { fields_dropped, .. } = outcome else {
            panic!("expected answered");
        };
        assert!(fields_dropped >= 40 - MAX_CONTEXT_FIELDS);
        let prompts = service.provider.prompts.lock().unwrap();
        let context = prompts[0].split("Context:\n").nth(1).unwrap();
        assert!(context.len() <= MAX_CONTEXT_BYTES);
        assert!(context.lines().count() <= MAX_CONTEXT_FIELDS);
    }

    #[test]
    fn provider_errors_map_sanitized() {
        for (error, expected) in [
            (AskProviderError::Unavailable, AskOutcome::Unavailable),
            (AskProviderError::Timeout, AskOutcome::TimedOut),
        ] {
            let service = AskService::new(
                Capturing {
                    fail: Some(error),
                    ..Default::default()
                },
                vec![],
            );
            assert_eq!(
                service.ask("hello there", false, deadline(), || Err(())),
                expected
            );
            // Guard released after error: next call is not Busy.
            assert_ne!(
                service.ask("hello again", false, deadline(), || Err(())),
                AskOutcome::Busy
            );
        }
    }

    #[test]
    fn pre_expired_deadline_skips_provider() {
        let service = AskService::new(Capturing::default(), vec![]);
        let outcome = service.ask("hello there", false, Instant::now(), || Err(()));
        assert_eq!(outcome, AskOutcome::TimedOut);
        assert!(service.provider.prompts.lock().unwrap().is_empty());
    }

    #[test]
    fn snapshot_failure_is_unavailable() {
        let service = AskService::new(Capturing::default(), vec![]);
        assert_eq!(
            service.ask("hello there", true, deadline(), || Err(())),
            AskOutcome::Unavailable
        );
    }

    struct Blocking {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl AskProvider for Blocking {
        fn ask(&self, _prompt: &str, _deadline: Instant) -> Result<String, AskProviderError> {
            let _ = self.entered.send(());
            let _ = self.release.lock().unwrap().recv();
            Ok("done".into())
        }
    }

    #[test]
    fn single_flight_busy_then_recovers() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let service = std::sync::Arc::new(AskService::new(
            Blocking {
                entered: entered_tx,
                release: Mutex::new(release_rx),
            },
            vec![],
        ));
        let worker = {
            let service = service.clone();
            std::thread::spawn(move || service.ask("first question", false, deadline(), || Err(())))
        };
        entered_rx.recv().unwrap();
        assert_eq!(
            service.ask("second question", false, deadline(), || Err(())),
            AskOutcome::Busy
        );
        release_tx.send(()).unwrap();
        assert!(matches!(
            worker.join().unwrap(),
            AskOutcome::Answered { .. }
        ));
    }

    struct Slow;
    impl AskProvider for Slow {
        fn ask(&self, _p: &str, _d: Instant) -> Result<String, AskProviderError> {
            std::thread::sleep(Duration::from_millis(300));
            Ok("late answer".into())
        }
    }

    #[test]
    fn hung_provider_times_out_and_busy_until_it_returns() {
        let service = AskService::new(Slow, vec![]);
        let outcome = service.ask(
            "hello there",
            false,
            Instant::now() + Duration::from_millis(50),
            || Err(()),
        );
        assert_eq!(outcome, AskOutcome::TimedOut);
        // Slot still held by the stalled worker.
        assert_eq!(
            service.ask("again please", false, deadline(), || Err(())),
            AskOutcome::Busy
        );
        std::thread::sleep(Duration::from_millis(400));
        assert!(matches!(
            service.ask("again please", false, deadline(), || Err(())),
            AskOutcome::Answered { .. }
        ));
    }

    struct BadAnswer(&'static str);
    impl AskProvider for BadAnswer {
        fn ask(&self, _p: &str, _d: Instant) -> Result<String, AskProviderError> {
            Ok(self.0.to_owned())
        }
    }

    #[test]
    fn unsafe_answers_are_refused() {
        for bad in ["echo private-canary here", "spoof \u{202e} text", ""] {
            let service = AskService::new(BadAnswer(bad), vec!["private-canary".to_owned()]);
            assert_eq!(
                service.ask("hello there", false, deadline(), || Err(())),
                AskOutcome::Unavailable
            );
        }
    }

    #[test]
    fn panicking_snapshot_and_provider_are_unavailable_with_audit() {
        let service = AskService::new(Capturing::default(), vec![]);
        assert_eq!(
            service.ask("hello there", true, deadline(), || panic!("boom")),
            AskOutcome::Unavailable
        );
        assert_eq!(service.audit().len(), 1);
    }

    #[test]
    fn audit_is_payload_free_for_every_outcome() {
        let service = AskService::new(Capturing::default(), vec!["private-canary".to_owned()]);
        let view = snapshot(vec![fact(
            "note",
            PrivacyLevel::Internal,
            json!("private-canary"),
        )]);
        let _ = service.ask("unique query words", true, deadline(), || Ok(view));
        let _ = service.ask("private-canary", false, deadline(), || Err(()));
        let _ = service.ask("hello there", false, Instant::now(), || Err(()));
        let audit = service.audit();
        assert_eq!(audit.len(), 3);
        let bytes = format!("{audit:?}");
        assert!(!bytes.contains("private-canary"));
        assert!(!bytes.contains("unique query words"));
        assert!(!bytes.contains("canned response text"));
    }

    #[test]
    fn anchored_ask_uses_live_taint_pause_and_store_audit() {
        use crate::synthetic::{CANARY, CLOCK, start};
        use cyberspine_agent::resident::Pause;
        let mut host = start().unwrap();
        host.poll(CLOCK).unwrap();
        host.set_sensitive(vec![CANARY.to_owned()]).unwrap();
        // Service itself knows no needles: only the resident taint can deny.
        let service = AskService::new(Capturing::default(), vec![]);
        let before = host.verify_audit().unwrap();
        assert_eq!(
            ask_resident(
                &service,
                &mut host,
                CLOCK,
                SessionContext::unlocked(0),
                "tell me private-canary",
                true,
                deadline(),
            ),
            AskOutcome::Denied
        );
        assert!(service.provider.prompts.lock().unwrap().is_empty());
        let outcome = ask_resident(
            &service,
            &mut host,
            CLOCK,
            SessionContext::unlocked(0),
            "how is power",
            true,
            deadline(),
        );
        assert!(matches!(
            outcome,
            AskOutcome::Answered {
                context_used: true,
                ..
            }
        ));
        let prompts = service.provider.prompts.lock().unwrap();
        assert!(!prompts[0].contains(CANARY));
        drop(prompts);
        // Denied + answered both landed in the hash-chained Store audit,
        // plus the audited snapshot read.
        assert_eq!(host.verify_audit().unwrap(), before + 3);
        host.verify_empty_audit_details().unwrap();
        host.pause(CLOCK, Pause::Full);
        assert_eq!(
            ask_resident(
                &service,
                &mut host,
                CLOCK,
                SessionContext::unlocked(0),
                "how is power",
                false,
                deadline(),
            ),
            AskOutcome::Unavailable
        );
    }

    #[test]
    fn anchored_ask_withholds_tainted_answer_and_stale_ticket() {
        use crate::synthetic::{CANARY, CLOCK, start};
        use cyberspine_agent::resident::Pause;
        let mut host = start().unwrap();
        host.set_sensitive(vec![CANARY.to_owned()]).unwrap();
        let service = AskService::new(BadAnswer("echo private-canary"), vec![]);
        assert_eq!(
            ask_resident(
                &service,
                &mut host,
                CLOCK,
                SessionContext::unlocked(0),
                "how is power",
                false,
                deadline(),
            ),
            AskOutcome::Unavailable
        );
        // Pause between begin and finish: ticket is stale, answer withheld.
        let ticket = host.begin_ask(CLOCK, SessionContext::unlocked(0)).unwrap();
        host.pause(CLOCK, Pause::Full);
        assert!(
            host.finish_ask(CLOCK, SessionContext::unlocked(0), ticket, "answered")
                .is_err()
        );
        host.verify_empty_audit_details().unwrap();
    }

    #[test]
    fn ask_ticket_invalidated_by_taint_lock_and_replay() {
        use crate::synthetic::{CANARY, CLOCK, start};
        let mut host = start().unwrap();
        // Taint tightened mid-flight: finish must withhold.
        let ticket = host.begin_ask(CLOCK, SessionContext::unlocked(7)).unwrap();
        // Single-flight slot: a second ticket is refused while one is live.
        assert!(host.begin_ask(CLOCK, SessionContext::unlocked(7)).is_err());
        host.set_sensitive(vec![CANARY.to_owned()]).unwrap();
        assert!(
            host.finish_ask(CLOCK, SessionContext::unlocked(7), ticket, "answered")
                .is_err()
        );
        // Lock/unlock cycle mid-flight (epoch bump) invalidates.
        let ticket = host.begin_ask(CLOCK, SessionContext::unlocked(7)).unwrap();
        assert!(
            host.finish_ask(CLOCK, SessionContext::unlocked(8), ticket, "answered")
                .is_err()
        );
        // Locked at finish invalidates even with the same epoch value.
        let ticket = host.begin_ask(CLOCK, SessionContext::unlocked(8)).unwrap();
        assert!(
            host.finish_ask(CLOCK, SessionContext::locked(8), ticket, "answered")
                .is_err()
        );
        // A clean ticket still finishes admitted exactly once.
        let ticket = host.begin_ask(CLOCK, SessionContext::unlocked(8)).unwrap();
        host.finish_ask(CLOCK, SessionContext::unlocked(8), ticket, "answered")
            .unwrap();
        host.verify_empty_audit_details().unwrap();
    }

    #[test]
    fn ask_lockdown_and_denial_audit_are_bounded() {
        use crate::synthetic::{CLOCK, start};
        let mut host = start().unwrap();
        host.set_sensitive(vec![String::new()]).unwrap();
        let before = host.verify_audit().unwrap();
        for _ in 0..3 {
            assert!(host.begin_ask(CLOCK, SessionContext::unlocked(0)).is_err());
        }
        // Three lockdown denials coalesce into one audit row.
        assert_eq!(host.verify_audit().unwrap(), before + 1);
        host.verify_empty_audit_details().unwrap();
    }

    #[test]
    fn normalized_answer_taint_is_refused() {
        use crate::synthetic::{CANARY, CLOCK, start};
        let mut host = start().unwrap();
        host.set_sensitive(vec![CANARY.to_owned()]).unwrap();
        // Case change + zero-width split must not evade the answer gate.
        let service = AskService::new(BadAnswer("echo Private\u{200b}-CANARY"), vec![]);
        assert_eq!(
            ask_resident(
                &service,
                &mut host,
                CLOCK,
                SessionContext::unlocked(0),
                "how is power",
                false,
                deadline(),
            ),
            AskOutcome::Unavailable
        );
    }
    struct BarrierProvider {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl AskProvider for BarrierProvider {
        fn ask(&self, _p: &str, _d: Instant) -> Result<String, AskProviderError> {
            let _ = self.entered.send(());
            let _ = self.release.lock().unwrap().recv();
            Ok("late answer".to_owned())
        }
    }

    #[test]
    fn shared_ask_withholds_answer_when_paused_or_taint_rotates_mid_flight() {
        use crate::synthetic::{CANARY, CLOCK, start};
        use cyberspine_agent::resident::Pause;
        for pause in [true, false] {
            let mut host = start().unwrap();
            host.poll(CLOCK).unwrap();
            let host = Arc::new(Mutex::new(host));
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let service = Arc::new(AskService::new(
                BarrierProvider {
                    entered: entered_tx,
                    release: Mutex::new(release_rx),
                },
                vec![],
            ));
            let worker = {
                let service = Arc::clone(&service);
                let host = Arc::clone(&host);
                std::thread::spawn(move || {
                    ask_resident_shared(
                        &service,
                        &host,
                        || CLOCK,
                        || SessionContext::unlocked(0),
                        "how is power",
                        false,
                        deadline(),
                    )
                })
            };
            // Provider is genuinely in flight and the resident lock is
            // free: this interleaving was impossible with &mut host.
            entered_rx.recv().unwrap();
            {
                let mut host = host.lock().unwrap();
                if pause {
                    host.pause(CLOCK, Pause::Full);
                } else {
                    host.set_sensitive(vec![CANARY.to_owned()]).unwrap();
                }
            }
            release_tx.send(()).unwrap();
            assert_eq!(worker.join().unwrap(), AskOutcome::Unavailable);
            host.lock().unwrap().verify_empty_audit_details().unwrap();
        }
        // Happy path through the shared entry still answers.
        let mut host = start().unwrap();
        host.poll(CLOCK).unwrap();
        let host = Mutex::new(host);
        let service = AskService::new(FakeAskProvider, vec![]);
        assert!(matches!(
            ask_resident_shared(
                &service,
                &host,
                || CLOCK,
                || SessionContext::unlocked(0),
                "how is power",
                true,
                deadline(),
            ),
            AskOutcome::Answered {
                context_used: true,
                ..
            }
        ));
    }
    #[test]
    fn superseded_ticket_cannot_steal_the_new_slot() {
        use crate::synthetic::{CLOCK, start};
        let mut host = start().unwrap();
        let stale = host.begin_ask(CLOCK, SessionContext::unlocked(0)).unwrap();
        let later = cyberspine_agent::resident::Clock {
            unix_ms: CLOCK.unix_ms + 301_000,
            ..CLOCK
        };
        // TTL supersede mints a distinct ticket id under unchanged
        // settings/taint/session; the stale ticket must not finish
        // against the new slot, and the new ticket still finishes.
        let fresh = host.begin_ask(later, SessionContext::unlocked(0)).unwrap();
        assert!(
            host.finish_ask(later, SessionContext::unlocked(0), stale, "answered")
                .is_err()
        );
        host.finish_ask(later, SessionContext::unlocked(0), fresh, "answered")
            .unwrap();
        host.verify_empty_audit_details().unwrap();
    }
}
