//! On-demand Ask loop, in-process only. Explicit ask -> optional bounded
//! context snapshot -> disclosure gate -> provider -> payload-free audit.
//! No IPC/UI surface, no actions, no top-brain, no network, no polling.
//!
//! The provider trait lives here because `cyberspine-localmodel::Provider`
//! is a Situation classifier (Request carries no free text); a real local
//! Q&A model adapter implements `AskProvider` later without changing the
//! gate/audit/single-flight rules below.

use cyberspine_core::{ContextSnapshot, PrivacyLevel};
use cyberspine_disclosure::{DisclosureGate, Verdict};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub const MAX_CONTEXT_FIELDS: usize = 16;
pub const MAX_CONTEXT_BYTES: usize = 4096;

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
pub trait AskProvider: Send + Sync {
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
    provider: P,
    sensitive: Vec<String>,
    in_flight: AtomicBool,
    audit: Mutex<Vec<AskAudit>>,
}

struct FlightGuard<'a>(&'a AtomicBool);

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl<P: AskProvider> AskService<P> {
    pub fn new(provider: P, sensitive: Vec<String>) -> Self {
        Self {
            provider,
            sensitive,
            in_flight: AtomicBool::new(false),
            audit: Mutex::new(Vec::new()),
        }
    }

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
        self.audit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(entry);
    }

    /// `snapshot` is called only after the query passes the gate and only
    /// when `include_context` is true; wire it to `audited_snapshot`.
    pub fn ask(
        &self,
        query: &str,
        include_context: bool,
        deadline: Instant,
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
        let _guard = FlightGuard(&self.in_flight);

        let needles: Vec<&str> = self.sensitive.iter().map(String::as_str).collect();
        let gate = DisclosureGate::new(&needles);
        // Query first: a denied query never touches snapshot or provider.
        // check_text also rejects empty/whitespace and >1024-byte queries.
        if gate.check_text(query) != Verdict::Allow {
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
            let view = match snapshot() {
                Ok(view) => view,
                Err(()) => {
                    self.record("unavailable", false, 0, start);
                    return AskOutcome::Unavailable;
                }
            };
            for fact in &view.facts {
                let rendered = format!("{}: {}", fact.kind, fact.payload);
                let allowed = fact.privacy.may_enter_context(PrivacyLevel::Internal)
                    && gate.check_kind(&fact.kind) == Verdict::Allow
                    && gate.check_text(&rendered) == Verdict::Allow;
                if !allowed
                    || fields.len() >= MAX_CONTEXT_FIELDS
                    || context_bytes + rendered.len() > MAX_CONTEXT_BYTES
                {
                    dropped += 1;
                    continue;
                }
                context_bytes += rendered.len();
                fields.push(rendered);
            }
        }
        let context_used = !fields.is_empty();
        let prompt = if context_used {
            format!("{}\n\nContext:\n{}", query, fields.join("\n"))
        } else {
            query.to_owned()
        };
        if Instant::now() >= deadline {
            self.record("timed_out", context_used, dropped, start);
            return AskOutcome::TimedOut;
        }
        match self.provider.ask(&prompt, deadline) {
            Ok(text) => {
                self.record("answered", context_used, dropped, start);
                AskOutcome::Answered {
                    text,
                    context_used,
                    fields_dropped: dropped,
                }
            }
            Err(AskProviderError::Timeout) => {
                self.record("timed_out", context_used, dropped, start);
                AskOutcome::TimedOut
            }
            Err(AskProviderError::Unavailable) => {
                self.record("unavailable", context_used, dropped, start);
                AskOutcome::Unavailable
            }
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
        assert!(context.len() <= MAX_CONTEXT_BYTES + MAX_CONTEXT_FIELDS);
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
}
