//! Project only the resident's audited, bounded recall prefix.
use super::{AuditSink, Clock, Error, ResidentController, Session};
use crate::memory::Evidence;
use cyberspine_cognition::{HistoricalEvidence, HistoricalMind, LocalMindOutput};
use cyberspine_core::PrivacyLevel;
use cyberspine_disclosure::Verdict;
use cyberspine_memory::{Authority, Kind};

pub const MAX_HISTORY_ITEMS: usize = 8;
/// Combined UTF-8 length of all kinds and complete texts.
pub const MAX_HISTORY_BYTES: usize = 600;

impl<A: AuditSink> ResidentController<A> {
    /// A denied session has the same empty projection as an empty history.
    pub fn audited_history(
        &mut self,
        clock: Clock,
        session: Session,
        clearance: PrivacyLevel,
    ) -> Result<Vec<HistoricalEvidence>, Error> {
        let ceiling = clearance.min(PrivacyLevel::Internal);
        let view = match self.audited_recall(clock, session, ceiling, usize::MAX) {
            Ok(view) => view,
            Err(Error::Rejected) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let now = u64::try_from(clock.unix_ms).map_err(|_| Error::Unavailable)?;
        let mut state = self.agent.state()?;
        let sensitive = state.sensitive.clone();
        sensitive.with_gate(|gate| {
            let mut history = Vec::new();
            let mut remaining = MAX_HISTORY_BYTES;
            // Preserve recall's newest-first order, then descending label
            // and reverse append order. No hidden stream participates.
            for record in view.records {
                if history.len() == MAX_HISTORY_ITEMS {
                    break;
                }
                if record.at_ms > now || now >= record.expires_ms {
                    continue;
                }
                let (kind, event) = match record.evidence {
                    Evidence::Episode {
                        kind: Kind::Fact,
                        source: Authority::Sensor,
                        ..
                    } => ("history.admission", "Sensor admission".to_owned()),
                    Evidence::Summary { counts }
                        if counts.len() == 1 && counts.contains_key(&Kind::Fact) =>
                    {
                        (
                            "history.summary",
                            format!("Folded {} admissions", counts[&Kind::Fact]),
                        )
                    }
                    _ => continue,
                };
                let text = format!(
                    "{event} at {} ms, expires {} ms ({:?})",
                    record.at_ms, record.expires_ms, record.privacy
                );
                let blocked = if gate.check_kind(kind) != Verdict::Allow {
                    Some("history_kind")
                } else if gate.check_text(&text) != Verdict::Allow {
                    Some("history_text")
                } else {
                    None
                };
                if let Some(subject) = blocked {
                    // One fixed, null-detail row per denial. Fail closed on audit error.
                    state.store.append_audit(
                        clock.unix_ms,
                        "agent",
                        "disclosure_blocked",
                        subject,
                        serde_json::Value::Null,
                    )?;
                    continue;
                }
                let Some(left) = remaining.checked_sub(kind.len() + text.len()) else {
                    break;
                };
                remaining = left;
                history.push(HistoricalEvidence { kind, text });
            }
            Ok(history)
        })
    }

    /// Trusted resident caller supplies a fresh session and local clearance.
    pub fn reflect(
        &mut self,
        clock: Clock,
        session: Session,
        clearance: PrivacyLevel,
        mind: &mut (impl HistoricalMind + super::Metered),
    ) -> Result<Option<LocalMindOutput>, Error> {
        self.apply(clock, super::Command::Tick);
        if self.policy.job_admission(session) != cyberspine_resident::JobAdmission::Open {
            return Ok(None);
        }
        let Some(caps) = self.policy.reserve_inference(clock) else {
            return Ok(None);
        };
        let history = self.audited_history(clock, session, clearance)?;
        let snapshot = self.agent.state()?.snapshot_for(clock.unix_ms, clearance)?;
        let stamp = self.generations.capture();
        let result = cyberspine_cognition::reflect(
            clock.unix_ms,
            &snapshot,
            &history,
            &mut super::mind::Limited(mind, caps, &|| self.generations.current(&stamp)),
        )
        .map(Some)
        .map_err(Error::Cognition);
        self.generations.check(&stamp)?;
        result
    }
}
