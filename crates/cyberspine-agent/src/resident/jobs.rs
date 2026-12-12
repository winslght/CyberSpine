use super::{
    AuditSink, Clock, Command, DropAudit, Job, JobId, JobKind, ResidentController, Session,
};
use cyberspine_resident::JobAdmission;
use cyberspine_scheduler::Decision;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobOutcome {
    Completed,
    Cancelled,
    Failed,
}

impl<A: AuditSink> ResidentController<A> {
    /// Deadlines and intervals are whole Unix seconds and seconds respectively.
    pub fn register_job(&mut self, job: Job) -> Result<(), JobId> {
        self.scheduler.register(job)
    }

    /// The host supplies a fresh session observation. Admission confers no
    /// action authority. Returns the number of handler invocations.
    pub fn poll_jobs(
        &mut self,
        clock: Clock,
        session: Session,
        mut handle: impl FnMut(JobId, JobKind) -> JobOutcome,
    ) -> usize {
        self.apply(clock, Command::Tick);
        let Ok(now) = u64::try_from(clock.unix_ms) else {
            return 0;
        };

        let hold = match self.policy.job_admission(session) {
            JobAdmission::Inactive => return 0,
            JobAdmission::Paused => Some("paused"),
            JobAdmission::SessionBlocked => Some("session_blocked"),
            JobAdmission::Quiet => Some("quiet"),
            JobAdmission::Open => None,
        };
        // Maintenance shares the fresh session gate and single-owner poll.
        // It consumes no job slots and cannot change handler outcomes.
        if hold.is_none()
            && let Ok(mut state) = self.agent.state()
        {
            state.memory.maintain(now);
        }
        let now = now / 1000;
        let events = if hold.is_some() {
            self.scheduler.hold_due(now)
        } else {
            self.scheduler.poll(now)
        };

        let mut count = 0;
        let mut reports = Vec::with_capacity(events.len());
        for event in events {
            let outcome = event.run().map(|run| {
                count += 1;
                // Only the handler crosses the unwind boundary. Neither the
                // scheduler nor the audit sink is accessible to it.
                let result = catch_unwind(AssertUnwindSafe(|| handle(event.id, event.kind)));
                assert!(self.scheduler.finish(run));
                match result {
                    Ok(JobOutcome::Completed) => "completed",
                    Ok(JobOutcome::Cancelled) => "cancelled",
                    Ok(JobOutcome::Failed) | Err(_) => "failed",
                }
            });
            reports.push((event, outcome));
        }
        for (event, outcome) in reports {
            let decision = match event.decision {
                Decision::Fired => "fired",
                Decision::Coalesced => "coalesced",
                Decision::SuppressedResident => {
                    hold.expect("only hold_due suppresses resident work")
                }
                Decision::SuppressedQuiet => "quiet",
                Decision::RefusedOverlap => "overlap",
                Decision::SkippedMissed => "skipped",
            };
            self.audit.record(DropAudit {
                created_at_ms: clock.unix_ms,
                actor: "agent",
                action: "job_decision",
                subject: "scheduler",
                detail: serde_json::json!({
                    "id": event.id.0,
                    "kind": event.kind.0,
                    "decision": decision,
                    "outcome": outcome,
                }),
            });
        }
        count
    }
}

#[cfg(test)]
mod tests;
