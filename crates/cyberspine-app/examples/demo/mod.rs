//! Trusted, in-memory demo controller. No input, transport or launch capability.
#[path = "../../src/synthetic.rs"]
mod synthetic;

use cyberspine_actions::{
    ApprovalBook, Challenge, Error as ActionError, Event, IdentityDigests, OpenWorkspace,
    ProposalId, Registry, Source,
};
use cyberspine_cognition::{
    Advice, Error, Escalation, Intent, LocalMind, LocalMindInput, LocalMindOutput, Outcome,
    TopBrain, TopBrainRequest, TopBrainResponse,
};
use cyberspine_core::{Availability, Hypothesis};
use cyberspine_executor::{AuditRecord, Executor, OpenError, Opener};
use cyberspine_policy::Policy;
use cyberspine_topbrain::{Api, Projection, parse_response, shape_request};
use cyberspine_ui::confirmation::review::{ReviewModel, ReviewState, ReviewView};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    num::NonZeroU128,
    path::Path,
    time::{Duration, Instant},
};
use synthetic::{CANARY, CLOCK};

struct Mind;

impl cyberspine_agent::resident::Metered for Mind {
    fn set_bounds(&mut self, _: u32, _: Instant) -> Result<(), Error> {
        Ok(())
    }
    fn generated_tokens(&self) -> Option<u32> {
        Some(0)
    }
}
impl LocalMind for Mind {
    fn perceive(&mut self, input: LocalMindInput<'_>) -> Result<LocalMindOutput, Error> {
        let [power] = input.snapshot.facts.as_slice() else {
            return Err(Error::Privacy);
        };
        if power.kind != "power"
            || power.availability != Availability::Observed
            || power.payload["value"] != "online"
        {
            return Err(Error::InvalidEvidence);
        }
        let hypothesis = Hypothesis {
            id: "ready".into(),
            statement: "The workspace may be ready to resume.".into(),
            evidence_fact_ids: vec![power.id.clone()],
            confidence_milli: 600,
            uncertainty: "User intent is unknown.".into(),
            created_at_ms: power.observed_at_ms,
            valid_until_ms: power.valid_until_ms,
        };
        Ok(LocalMindOutput {
            summary: "Power online".into(),
            escalation: Some(Escalation {
                question: "Ask before opening the registered workspace?".into(),
                evidence_fact_ids: hypothesis.evidence_fact_ids.clone(),
                confidence_milli: hypothesis.confidence_milli,
            }),
            hypotheses: vec![hypothesis],
            intent: Intent::NoActionAuthority,
        })
    }
}

#[derive(Default)]
struct Brain {
    request: Value,
}

impl TopBrain for Brain {
    fn plan(&mut self, request: TopBrainRequest<'_>) -> Result<TopBrainResponse, Error> {
        let now = request.requested_at_ms;
        let input = Projection::new(request, now).map_err(|_| Error::Privacy)?;
        let api = Api::ChatCompletions;
        self.request = shape_request(api, "fake", &input, now).map_err(|_| Error::Privacy)?;
        let answer = json!({
            "authority":"no_execution_authority", "expires_at_ms":now + 30_000,
            "claims":[{"availability":"observed","evidence":[0]}],
            "proposals":[{"action":"ask_user","evidence":[0]}]
        });
        let reply = json!({"choices":[{"finish_reason":"stop","message":{
            "role":"assistant","content":answer.to_string()
        }}]});
        parse_response(api, reply.to_string().as_bytes(), &input, now)
            .map_err(|_| Error::InvalidOutput)
    }
}

struct FakeOpener<'a>(&'a Cell<usize>);

impl Opener for FakeOpener<'_> {
    fn open(&mut self, _: &Path) -> Result<(), OpenError> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }
}

pub enum Decision {
    Approve,
    Reject,
    Dismiss,
}

pub struct Report {
    pub timeline: Vec<&'static str>,
    pub request: Value,
    pub views: Vec<ReviewView>,
    pub resident_entries: usize,
    pub events: Vec<Event>,
    pub results: Vec<AuditRecord>,
    pub opens: usize,
}

impl Report {
    pub fn write_timeline(&self, mut out: impl std::io::Write) -> std::io::Result<()> {
        for line in &self.timeline {
            writeln!(out, "{line}")?;
        }
        Ok(())
    }
}

// Fixed identifiers are confined to a fresh in-memory ledger per run.
const ID: ProposalId = ProposalId(1);
const NONCE: NonZeroU128 = NonZeroU128::new(7).unwrap();

pub fn run(decision: Decision) -> Result<Report, &'static str> {
    let mut host = synthetic::start().map_err(|_| "startup")?;
    host.set_sensitive(vec![CANARY.into()])
        .map_err(|_| "gate")?;
    if host.poll(CLOCK).map_err(|_| "poll")? != 2 || !host.audit().is_empty() {
        return Err("admission");
    }
    let mut timeline = vec!["synthetic facts admitted: 2"];
    let mut brain = Brain::default();
    let step = host
        .tick(CLOCK, &mut Mind, &mut brain)
        .map_err(|_| "cognition")?
        .ok_or("paused")?;
    let Outcome::Escalated(plan) = step.outcome else {
        return Err("no plan");
    };
    let [advice] = plan.recommendations.as_slice() else {
        return Err("unexpected advice");
    };
    if advice.action != Advice::AskUser || advice.evidence_fact_ids != ["synthetic-power"] {
        return Err("unsupported recommendation");
    }
    timeline.extend([
        "local hypothesis formed",
        "disclosure allowed: fake top brain advised asking",
    ]);

    // Advice can only prompt a review of this locally configured pair.
    let action = OpenWorkspace::new("demo", "fake").map_err(|_| "pair")?;
    let mut registry = Registry::new(1);
    registry
        .register(
            action.clone(),
            IdentityDigests {
                target: [1; 32],
                opener: [2; 32],
            },
        )
        .map_err(|_| "registry")?;
    let policy = Policy {
        approved_workspaces: ["demo".into()].into(),
        ..Policy::default()
    };
    let mut book = ApprovalBook::new(registry, 60_000).map_err(|_| "ledger")?;
    let opens = Cell::new(0);
    let root = std::env::current_dir().map_err(|_| "directory")?;
    let mut executor = Executor::register(
        action.clone(),
        &root,
        std::slice::from_ref(&root),
        FakeOpener(&opens),
    )
    .map_err(|_| "executor")?;
    let now = CLOCK.unix_ms;
    book.port(&policy, Source::TopBrain, ID, now, plan.expires_at_ms)
        .propose(action)
        .map_err(|_| "proposal")?;
    timeline.push("workspace proposed");
    let challenge = book
        .request_confirmation(ID, NONCE, now)
        .map_err(|_| "confirmation")?;
    let candidate = book.pending(&challenge).map_err(|_| "snapshot")?.clone();
    let mut review = Review::new();
    if review.project(&book, &challenge, 0)? || !review.project(&book, &challenge, 1000)? {
        return Err("focus guard");
    }
    timeline.push("confirmation ready");
    let at = now + 1000;
    match decision {
        Decision::Reject => {
            book.reject(&challenge, at).map_err(|_| "reject")?;
            timeline.push("rejected");
        }
        Decision::Dismiss => {
            book.dismiss(&challenge, at).map_err(|_| "dismiss")?;
            timeline.push("dismissed");
        }
        Decision::Approve => {
            let approval = book.approve(&challenge, at).map_err(|_| "approve")?;
            timeline.push("simulated approval bound");
            // Simulate two holders of the same grant, then try a changed snapshot.
            let duplicate = book
                .recover_approval(&candidate, NONCE, at)
                .map_err(|_| "recover")?;
            let mut altered = candidate.clone();
            altered.expires_at_ms -= 1;
            if book.consume(&approval, &altered, &policy, at) != Err(ActionError::BindingMismatch) {
                return Err("binding check");
            }
            executor
                .execute(&mut book, approval, &candidate, &policy, at)
                .map_err(|_| "execution")?;
            timeline.push("fake opener called");
            if book.consume(&duplicate, &candidate, &policy, at)
                != Err(ActionError::InvalidTransition)
            {
                return Err("replay check");
            }
            timeline.push("replay refused");
        }
    }
    review.project(&book, &challenge, 1000)?;
    if !matches!(
        review.views.last().map(|v| &v.state),
        Some(ReviewState::Closed(_))
    ) {
        return Err("review still open");
    }
    let resident_entries = host
        .verify_empty_audit_details()
        .map_err(|_| "resident audit")?;
    let events = book.drain_events();
    let results = executor.drain_audit();
    if resident_entries != 4 || results.len() != opens.get() {
        return Err("audit mismatch");
    }
    timeline.push("audit checked");
    Ok(Report {
        timeline,
        request: brain.request,
        views: review.views,
        resident_entries,
        events,
        results,
        opens: opens.get(),
    })
}

// Only relative time reaches the UI. No sleeps or wall-clock-dependent decisions.
struct Review {
    model: ReviewModel,
    start: Instant,
    views: Vec<ReviewView>,
}

impl Review {
    fn new() -> Self {
        Self {
            model: ReviewModel::default(),
            start: Instant::now(),
            views: Vec::new(),
        }
    }

    fn project(
        &mut self,
        book: &ApprovalBook,
        challenge: &Challenge,
        elapsed_ms: u32,
    ) -> Result<bool, &'static str> {
        let review = book
            .workspace_review(challenge, CLOCK.unix_ms + i64::from(elapsed_ms))
            .map_err(|_| "binding")?;
        let instant = self.start + Duration::from_millis(elapsed_ms.into());
        let view = self
            .model
            .project(review, instant, true)
            .ok_or("projection")?;
        let enabled = matches!(&view.state, ReviewState::Pending(card) if card.approve_enabled);
        self.views.push(view);
        Ok(enabled)
    }
}
