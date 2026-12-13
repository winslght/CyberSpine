//! MCP stdio boundary. The resident agent owns authorization, projection
//! and auditing. No sensor registry, policy engine or ledger lives here.
use cyberspine_core::{Availability, ContextSnapshot, PrivacyLevel};
use cyberspine_disclosure::{DisclosureGate, Verdict};
use rmcp::{
    RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ErrorData, Implementation,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
        ToolAnnotations,
    },
    service::RequestContext,
};
use serde_json::json;
use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

/// Only stable identifiers and state. Raw collector errors stay local.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SensorStatus {
    pub sensor_id: String,
    pub enabled: bool,
    pub availability: Availability,
}

/// A successful audited read conveys only availability.
#[derive(serde::Serialize)]
#[serde(tag = "availability", rename_all = "snake_case")]
pub enum ResidentStatus {
    Available,
}

/// A payload-free projection authorized by the resident.
#[derive(Clone, Copy, serde::Serialize)]
pub struct CoarseResidentStatus {
    pub state: ResidentState,
    pub pending_proposal_count_bucket: PendingProposalCountBucket,
    /// None means the resident confirmed there is no episode.
    pub last_episode_kind: Option<EpisodeKind>,
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResidentState {
    Running,
    Paused,
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingProposalCountBucket {
    Zero,
    One,
    TwoOrMore,
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EpisodeKind {
    Fact,
    Hypothesis,
    Proposal,
    Approval,
    ActionResult,
}

/// Projected admissions only. Raw memory never crosses this boundary.
#[derive(serde::Serialize)]
pub struct HistoryItem {
    pub kind: &'static str,
    pub text: String,
}

/// An authorized resident answer. The bridge also applies the disclosure
/// gate's whole-text checks, including its byte limit, before serialization.
#[derive(serde::Serialize)]
pub struct AskAnswer {
    pub answer: String,
    pub context_included: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_of_ms: Option<i64>,
}

/// Supply already authorized, redacted views. None means no view is available.
pub trait Provider: Send + Sync + 'static {
    /// Only a resident with trusted session observations may opt in.
    fn has_resident_status(&self) -> bool {
        false
    }

    fn resident_status(&self) -> Option<ResidentStatus> {
        None
    }

    /// Supply a fresh, authorized and audited projection. Return None for
    /// missing wiring, denied access, or any unknown field or failed audit.
    fn coarse_resident_status(&self) -> Option<CoarseResidentStatus> {
        None
    }

    /// Only opt in when the resident can audit and gate each history read.
    fn has_history(&self) -> bool {
        false
    }

    fn history(&self) -> Option<Vec<HistoryItem>> {
        None
    }

    /// Use the resident's gated and audited Ask path. Honor the context opt-in.
    /// This question channel grants no action approval or collection changes.
    fn ask(&self, _question: &str, _include_context: bool) -> Option<AskAnswer> {
        None
    }

    fn snapshot(&self) -> Option<ContextSnapshot>;
    fn sensors(&self) -> Option<Vec<SensorStatus>>;
}

pub struct Disconnected;

impl Provider for Disconnected {
    fn snapshot(&self) -> Option<ContextSnapshot> {
        None
    }
    fn sensors(&self) -> Option<Vec<SensorStatus>> {
        None
    }
}

const SNAPSHOT: &str = "context_snapshot";
const STATUS: &str = "sensor_status";
const RESIDENT_STATUS: &str = "resident_status";
const COARSE_RESIDENT_STATUS: &str = "coarse_resident_status";
const HISTORY: &str = "context_history";
const ASK: &str = "ask_resident";
const MAX_QUESTION_CHARS: usize = 512;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AskArguments {
    question: String,
    #[serde(default)]
    include_context: bool,
}

fn ask_tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": {
            "question": {"type": "string", "minLength": 1, "maxLength": MAX_QUESTION_CHARS},
            "include_context": {"type": "boolean", "default": false}
        },
        "required": ["question"],
        "additionalProperties": false
    });
    Tool::new(
        ASK,
        "Ask the resident a bounded question and receive a disclosure-filtered answer. \
         This may cause resident work and the answer may be unavailable. \
         This question channel cannot approve actions, widen collection, or change resident state.",
        schema.as_object().unwrap().clone(),
    )
    .with_annotations(
        ToolAnnotations::new()
            .read_only(false)
            .destructive(false)
            .open_world(false),
    )
}

fn tools(provider: &impl Provider) -> Vec<Tool> {
    [
        (SNAPSHOT, "Read the agent's gated context snapshot."),
        (
            STATUS,
            "Read sensor enablement and availability from the agent.",
        ),
        (
            COARSE_RESIDENT_STATUS,
            "Read the resident's running or paused state, pending proposal count bucket, \
             and last episode kind when an authorized view is available.",
        ),
    ]
    .into_iter()
    .chain(provider.has_history().then_some((
        HISTORY,
        "Read audited historical admissions, separate from live facts.",
    )))
    .map(|(name, description)| {
        let schema = json!({"type":"object","properties":{},"additionalProperties":false});
        Tool::new(name, description, schema.as_object().unwrap().clone())
            .with_annotations(ToolAnnotations::new().read_only(true).open_world(false))
    })
    .chain(std::iter::once(ask_tool()))
    .collect()
}

// Refuse the entire view before rmcp generates either representation. Partial
// removal could leave derived statements or references to hidden evidence.
pub fn shareable(view: &ContextSnapshot, now: i64) -> bool {
    let mut ids = BTreeSet::new();
    view.generated_at_ms <= now
        && now < view.valid_until_ms
        && view.facts.iter().all(|fact| {
            fact.privacy.may_enter_context(PrivacyLevel::Internal)
                && fact.validate().is_ok()
                && fact.observed_at_ms <= view.generated_at_ms
                && !fact.is_expired_at(now)
                && ids.insert(&fact.id)
        })
        && view.hypotheses.iter().all(|h| {
            h.validate().is_ok()
                && h.created_at_ms <= view.generated_at_ms
                && h.valid_until_ms.is_none_or(|end| now < end)
                && h.evidence_fact_ids.iter().all(|id| ids.contains(id))
        })
}

/// Remove whole facts. A derived statement may repeat hidden evidence even
/// without a correct citation, so discard all hypotheses on a drop.
pub fn filter_kinds(view: &mut ContextSnapshot, gate: &DisclosureGate<'_>) -> usize {
    let before = view.facts.len();
    view.facts
        .retain(|fact| gate.check_kind(&fact.kind) == Verdict::Allow);
    let dropped = before - view.facts.len();
    if dropped != 0 {
        view.hypotheses.clear();
        view.suppressed_fact_count = view.suppressed_fact_count.saturating_add(dropped);
    }
    dropped
}

fn tool_result(value: Option<serde_json::Value>) -> CallToolResult {
    match value {
        Some(value) => CallToolResult::structured(value),
        None => CallToolResult::structured_error(json!({"availability":"unavailable"})),
    }
}

/// Encode the same refusal for every missing projection, including audit failure.
pub fn resident_status_result(status: Option<ResidentStatus>) -> CallToolResult {
    tool_result(status.map(|status| json!(status)))
}

/// Encode only the coarse resident projection or the generic refusal.
pub fn coarse_resident_status_result(status: Option<CoarseResidentStatus>) -> CallToolResult {
    tool_result(status.map(|status| json!(status)))
}

struct Bridge<P>(P);

impl<P: Provider> Bridge<P> {
    fn ask(&self, request: CallToolRequestParams) -> Result<CallToolResult, ErrorData> {
        let invalid = || ErrorData::invalid_params("Invalid ask_resident arguments", None);
        if request.input_responses.is_some() || request.request_state.is_some() {
            return Err(invalid());
        }
        let args = request.arguments.ok_or_else(invalid)?;
        let AskArguments {
            question,
            include_context,
        } = serde_json::from_value(serde_json::Value::Object(args)).map_err(|_| invalid())?;
        if question.chars().take(MAX_QUESTION_CHARS + 1).count() > MAX_QUESTION_CHARS
            || question.chars().any(char::is_control)
            || question.trim().is_empty()
        {
            return Err(invalid());
        }

        let question = question.trim();
        let result = self.0.ask(question, include_context).and_then(|answer| {
            (DisclosureGate::new(&[]).check_text(&answer.answer) == Verdict::Allow
                && !answer.answer.contains(question)
                && (include_context || !answer.context_included))
                .then(|| json!(answer))
        });
        Ok(tool_result(result))
    }

    fn invoke(&self, request: CallToolRequestParams) -> Result<CallToolResult, ErrorData> {
        if request.name == ASK {
            return self.ask(request);
        }
        if request.arguments.is_some_and(|args| !args.is_empty())
            || request.input_responses.is_some()
            || request.request_state.is_some()
        {
            return Err(ErrorData::invalid_params("No arguments accepted", None));
        }
        let result = match request.name.as_ref() {
            COARSE_RESIDENT_STATUS => {
                return Ok(coarse_resident_status_result(
                    self.0.coarse_resident_status(),
                ));
            }
            SNAPSHOT => self.0.snapshot().and_then(|mut snapshot| {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()?
                    .as_millis()
                    .try_into()
                    .ok()?;
                if !shareable(&snapshot, now) {
                    return None;
                }
                // Agent providers already applied session taint and audited drops.
                // Recheck the actual client view, including injected providers.
                filter_kinds(&mut snapshot, &DisclosureGate::new(&[]));
                Some(json!({"snapshot":snapshot}))
            }),
            HISTORY if self.0.has_history() => self.0.history().and_then(|history| {
                let gate = DisclosureGate::new(&[]);
                history
                    .iter()
                    .all(|item| {
                        gate.check_kind(item.kind) == Verdict::Allow
                            && gate.check_text(&item.text) == Verdict::Allow
                    })
                    .then(|| json!({"history":history}))
            }),
            // Direct calls only. Neither discovery nor refusal reveals opt-in.
            RESIDENT_STATUS => {
                let status = if self.0.has_resident_status() {
                    self.0.resident_status()
                } else {
                    None
                };
                return Ok(resident_status_result(status));
            }
            STATUS => self.0.sensors().map(|sensors| {
                let sensors: Vec<_> = sensors.into_iter().map(|s| json!({
                    "sensor_id":s.sensor_id, "enabled":s.enabled, "availability":s.availability
                })).collect();
                json!({"sensors": sensors})
            }),
            _ => return Err(ErrorData::invalid_params("Unknown tool", None)),
        };
        Ok(tool_result(result))
    }
}

impl<P: Provider> ServerHandler for Bridge<P> {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("cyberspine", env!("CARGO_PKG_VERSION")))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools(&self.0).into_iter().find(|tool| tool.name == name)
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools(&self.0)))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.invoke(request).map(Into::into)
    }
}

/// Blocking CLI entry point. Stdout belongs exclusively to the SDK.
pub fn serve_stdio(provider: impl Provider) -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let server = Bridge(provider).serve(rmcp::transport::stdio()).await?;
            server.waiting().await?;
            Ok(())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_core::{Fact, Hypothesis};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(ContextSnapshot);

    impl Provider for Fixture {
        fn snapshot(&self) -> Option<ContextSnapshot> {
            Some(self.0.clone())
        }
        fn sensors(&self) -> Option<Vec<SensorStatus>> {
            Some(vec![SensorStatus {
                sensor_id: "test".into(),
                enabled: true,
                availability: Availability::TemporarilyUnavailable,
            }])
        }
    }

    fn view() -> ContextSnapshot {
        ContextSnapshot {
            generated_at_ms: 10,
            valid_until_ms: i64::MAX,
            facts: vec![Fact {
                id: "visible".into(),
                source: "test".into(),
                kind: "load".into(),
                observed_at_ms: 10,
                valid_until_ms: None,
                privacy: PrivacyLevel::Internal,
                availability: Availability::Observed,
                dedupe_key: None,
                payload: json!({"level":"low"}),
            }],
            hypotheses: vec![Hypothesis {
                id: "h".into(),
                statement: "Possibly idle".into(),
                evidence_fact_ids: vec!["visible".into()],
                confidence_milli: 100,
                uncertainty: "Load alone".into(),
                created_at_ms: 10,
                valid_until_ms: None,
            }],
            suppressed_fact_count: 0,
        }
    }

    struct StatusFixture {
        opted_in: bool,
        available: bool,
    }

    impl Provider for StatusFixture {
        fn has_resident_status(&self) -> bool {
            self.opted_in
        }

        fn resident_status(&self) -> Option<ResidentStatus> {
            assert!(self.opted_in, "disabled provider must never be queried");
            self.available.then_some(ResidentStatus::Available)
        }

        fn snapshot(&self) -> Option<ContextSnapshot> {
            panic!("status must not read context")
        }

        fn sensors(&self) -> Option<Vec<SensorStatus>> {
            panic!("status must not read sensors")
        }
    }

    #[test]
    fn resident_status_discovery_is_independent_of_opt_in() {
        let list = |opted_in| {
            let provider = StatusFixture {
                opted_in,
                available: true,
            };
            let result = ListToolsResult::with_all_items(tools(&provider));
            assert!(Bridge(provider).get_tool(RESIDENT_STATUS).is_none());
            serde_json::to_vec(&result).unwrap()
        };
        assert_eq!(list(true), list(false));
    }

    #[test]
    fn resident_status_has_one_refusal_and_one_success() {
        let request = || CallToolRequestParams::new(RESIDENT_STATUS);
        let generic = Bridge(Disconnected)
            .invoke(CallToolRequestParams::new(STATUS))
            .unwrap();
        let unavailable = serde_json::to_vec(&generic).unwrap();
        for opted_in in [false, true] {
            let bridge = Bridge(StatusFixture {
                opted_in,
                available: !opted_in,
            });
            assert_eq!(
                serde_json::to_vec(&bridge.invoke(request()).unwrap()).unwrap(),
                unavailable
            );
            let mut forged = request();
            forged.arguments = Some(
                json!({"session":"unlocked","role":"ui"})
                    .as_object()
                    .unwrap()
                    .clone(),
            );
            assert!(bridge.invoke(forged).is_err());
        }
        let bridge = Bridge(StatusFixture {
            opted_in: true,
            available: true,
        });
        for (result, allowed, availability) in [
            (bridge.invoke(request()).unwrap(), true, "available"),
            (generic, false, "unavailable"),
        ] {
            let data = json!({"availability":availability});
            assert_eq!(
                json!(result),
                json!({
                    "resultType": "complete",
                    "isError": !allowed,
                    "structuredContent": data,
                    "content":[{"type":"text","text":data.to_string()}]
                })
            );
        }
    }

    struct CoarseStatusFixture {
        status: Option<CoarseResidentStatus>,
        calls: AtomicUsize,
    }

    impl Provider for CoarseStatusFixture {
        fn coarse_resident_status(&self) -> Option<CoarseResidentStatus> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.status
        }

        fn resident_status(&self) -> Option<ResidentStatus> {
            panic!("coarse status must not read legacy health")
        }

        fn snapshot(&self) -> Option<ContextSnapshot> {
            panic!("coarse status must not read context")
        }

        fn sensors(&self) -> Option<Vec<SensorStatus>> {
            panic!("coarse status must not read sensors")
        }

        fn history(&self) -> Option<Vec<HistoryItem>> {
            panic!("coarse status must not read history")
        }

        fn ask(&self, _question: &str, _include_context: bool) -> Option<AskAnswer> {
            panic!("coarse status must not invoke ask")
        }
    }

    #[test]
    fn coarse_status_covers_all_variants_and_leaks_no_content() {
        let cases = [
            (
                ResidentState::Running,
                PendingProposalCountBucket::Zero,
                None,
                "running",
                "zero",
                json!(null),
            ),
            (
                ResidentState::Running,
                PendingProposalCountBucket::One,
                Some(EpisodeKind::Fact),
                "running",
                "one",
                json!("fact"),
            ),
            (
                ResidentState::Paused,
                PendingProposalCountBucket::One,
                Some(EpisodeKind::Hypothesis),
                "paused",
                "one",
                json!("hypothesis"),
            ),
            (
                ResidentState::Running,
                PendingProposalCountBucket::TwoOrMore,
                Some(EpisodeKind::Proposal),
                "running",
                "two_or_more",
                json!("proposal"),
            ),
            (
                ResidentState::Paused,
                PendingProposalCountBucket::TwoOrMore,
                Some(EpisodeKind::Approval),
                "paused",
                "two_or_more",
                json!("approval"),
            ),
            (
                ResidentState::Running,
                PendingProposalCountBucket::TwoOrMore,
                Some(EpisodeKind::ActionResult),
                "running",
                "two_or_more",
                json!("action_result"),
            ),
        ];

        struct RichButIsolatedProvider(Option<CoarseResidentStatus>);
        impl Provider for RichButIsolatedProvider {
            fn coarse_resident_status(&self) -> Option<CoarseResidentStatus> {
                self.0
            }
            fn snapshot(&self) -> Option<ContextSnapshot> {
                let mut snap = view();
                snap.facts[0].payload = json!({
                    "title": "Secret Window Title",
                    "path": "C:\\Users\\alice\\secret.txt",
                    "content": "ghp_secret_marker alice@example.invalid"
                });
                Some(snap)
            }
            fn sensors(&self) -> Option<Vec<SensorStatus>> {
                Some(vec![SensorStatus {
                    sensor_id: "Secret Window Title".into(),
                    enabled: true,
                    availability: Availability::Observed,
                }])
            }
            fn history(&self) -> Option<Vec<HistoryItem>> {
                Some(vec![HistoryItem {
                    kind: "episode",
                    text: "/home/alice/.ssh/id_rsa".into(),
                }])
            }
            fn ask(&self, _: &str, _: bool) -> Option<AskAnswer> {
                Some(AskAnswer {
                    answer: "Secret Window Title".into(),
                    context_included: false,
                    as_of_ms: None,
                })
            }
        }

        let listed_disconnected =
            serde_json::to_vec(&ListToolsResult::with_all_items(tools(&Disconnected))).unwrap();
        for (state, bucket, kind, expected_state, expected_bucket, expected_kind) in cases {
            let status = CoarseResidentStatus {
                state,
                pending_proposal_count_bucket: bucket,
                last_episode_kind: kind,
            };
            let bridge = Bridge(RichButIsolatedProvider(Some(status)));
            assert_eq!(
                serde_json::to_vec(&ListToolsResult::with_all_items(tools(&bridge.0))).unwrap(),
                listed_disconnected
            );
            let result = bridge
                .invoke(CallToolRequestParams::new(COARSE_RESIDENT_STATUS))
                .unwrap();
            assert_eq!(result.is_error, Some(false));
            let expected = json!({
                "state": expected_state,
                "pending_proposal_count_bucket": expected_bucket,
                "last_episode_kind": expected_kind,
            });
            assert_eq!(result.structured_content.as_ref(), Some(&expected));
            assert_eq!(
                result
                    .structured_content
                    .as_ref()
                    .unwrap()
                    .as_object()
                    .unwrap()
                    .len(),
                3
            );
            let wire = json!(result).to_string();
            for forbidden in [
                "Secret Window Title",
                "C:\\Users\\alice\\secret.txt",
                "/home/alice/.ssh/id_rsa",
                "ghp_secret_marker",
                "alice@example.invalid",
            ] {
                assert!(!wire.contains(forbidden));
            }
        }
    }

    #[test]
    fn coarse_status_is_listed_and_returns_only_the_typed_projection() {
        for (state, bucket, kind, expected) in [
            (
                ResidentState::Running,
                PendingProposalCountBucket::TwoOrMore,
                Some(EpisodeKind::ActionResult),
                json!({
                    "state": "running",
                    "pending_proposal_count_bucket": "two_or_more",
                    "last_episode_kind": "action_result"
                }),
            ),
            (
                ResidentState::Paused,
                PendingProposalCountBucket::Zero,
                None,
                json!({
                    "state": "paused",
                    "pending_proposal_count_bucket": "zero",
                    "last_episode_kind": null
                }),
            ),
        ] {
            let bridge = Bridge(CoarseStatusFixture {
                status: Some(CoarseResidentStatus {
                    state,
                    pending_proposal_count_bucket: bucket,
                    last_episode_kind: kind,
                }),
                calls: AtomicUsize::new(0),
            });
            let tool = json!(bridge.get_tool(COARSE_RESIDENT_STATUS).unwrap());
            assert_eq!(
                tool,
                json!(
                    Bridge(Disconnected)
                        .get_tool(COARSE_RESIDENT_STATUS)
                        .unwrap()
                )
            );
            assert_eq!(tool["annotations"]["readOnlyHint"], true);
            assert_eq!(tool["annotations"]["openWorldHint"], false);
            assert_eq!(
                tool["inputSchema"],
                json!({"type":"object","properties":{},"additionalProperties":false})
            );
            assert_eq!(bridge.0.calls.load(Ordering::Relaxed), 0);
            let request = CallToolRequestParams::new(COARSE_RESIDENT_STATUS)
                .with_arguments(Default::default());
            let result = bridge.invoke(request).unwrap();
            assert_eq!(result.is_error, Some(false));
            assert_eq!(result.structured_content.as_ref(), Some(&expected));
            let content = json!(result)["content"].clone();
            assert_eq!(
                content,
                json!([{"type":"text","text":expected.to_string()}])
            );
            assert_eq!(bridge.0.calls.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn coarse_status_rejects_payloads_and_collapses_missing_views() {
        let request = || CallToolRequestParams::new(COARSE_RESIDENT_STATUS);
        let bridge = Bridge(CoarseStatusFixture {
            status: None,
            calls: AtomicUsize::new(0),
        });
        for forged in [
            request().with_arguments(
                json!({"session":"unlocked","title":"private title","path":"private path"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
            request().with_request_state("private continuation"),
            request().with_input_responses(Default::default()),
        ] {
            assert_eq!(
                json!(bridge.invoke(forged).unwrap_err()),
                json!({"code":-32602,"message":"No arguments accepted"})
            );
        }
        assert_eq!(bridge.0.calls.load(Ordering::Relaxed), 0);

        // Denial and unknown state are both absent projections at this boundary.
        let unavailable = json!({"availability":"unavailable"});
        let refused = json!(bridge.invoke(request()).unwrap());
        assert_eq!(
            refused,
            json!({
                "resultType":"complete",
                "isError":true,
                "structuredContent":unavailable,
                "content":[{"type":"text","text":unavailable.to_string()}]
            })
        );
        assert_eq!(
            json!(Bridge(Disconnected).invoke(request()).unwrap()),
            refused
        );
        assert_eq!(bridge.0.calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn reads_injected_views() {
        let bridge = Bridge(Fixture(view()));
        for (name, expected) in [
            (SNAPSHOT, json!({"snapshot":view()})),
            (
                STATUS,
                json!({"sensors":[{"sensor_id":"test","enabled":true,"availability":"temporarily_unavailable"}]}),
            ),
        ] {
            let result = bridge.invoke(CallToolRequestParams::new(name)).unwrap();
            assert_eq!(result.is_error, Some(false));
            assert_eq!(result.structured_content, Some(expected));
        }
    }

    #[test]
    fn invalid_kinds_drop_entire_facts_before_both_representations() {
        for kind in ["Load", "cpu load", "power.", "-power", "ghp_fixture"] {
            let mut snapshot = view();
            let mut hidden = snapshot.facts[0].clone();
            hidden.kind = kind.into();
            hidden.id = "hidden-id".into();
            hidden.payload = json!({"level":"hidden-payload"});
            snapshot.facts.push(hidden);
            snapshot.hypotheses[0]
                .evidence_fact_ids
                .push("hidden-id".into());
            let result = Bridge(Fixture(snapshot))
                .invoke(CallToolRequestParams::new(SNAPSHOT))
                .unwrap();
            assert_eq!(result.is_error, Some(false));
            let wire = json!(result);
            let snapshot = &wire["structuredContent"]["snapshot"];
            assert_eq!(snapshot["facts"], json!(view().facts));
            assert_eq!(snapshot["hypotheses"], json!([]));
            assert_eq!(snapshot["suppressed_fact_count"], 1);
            for marker in [kind, "hidden-id", "hidden-payload", "Possibly idle"] {
                assert!(!wire.to_string().contains(marker));
            }
        }
    }

    #[test]
    fn unsafe_views_fail_closed_in_text_and_structured_content() {
        let mut missing = view();
        missing.hypotheses[0]
            .evidence_fact_ids
            .push("private-marker".into());
        let mut expired = view();
        expired.facts[0].valid_until_ms = Some(11);
        let mut mixed = view();
        let mut hidden = mixed.facts[0].clone();
        hidden.id = "private-marker".into();
        hidden.privacy = PrivacyLevel::Restricted;
        hidden.payload = json!({"secret":"private-marker"});
        mixed.facts.push(hidden);
        for snapshot in [mixed, missing, expired] {
            let result = Bridge(Fixture(snapshot))
                .invoke(CallToolRequestParams::new(SNAPSHOT))
                .unwrap();
            assert_eq!(result.is_error, Some(true));
            let wire = json!(result);
            assert_eq!(
                wire["structuredContent"],
                json!({"availability":"unavailable"})
            );
            assert!(!wire.to_string().contains("private-marker"));
            assert!(!wire.to_string().contains("visible"));
        }
    }

    #[derive(Default)]
    struct AskFixture {
        calls: AtomicUsize,
        expected_question: String,
        expected_context: bool,
        answer: Option<AskAnswer>,
    }

    impl Provider for AskFixture {
        fn ask(&self, question: &str, include_context: bool) -> Option<AskAnswer> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            assert_eq!(question, self.expected_question);
            assert_eq!(include_context, self.expected_context);
            self.answer.as_ref().map(|answer| AskAnswer {
                answer: answer.answer.clone(),
                context_included: answer.context_included,
                as_of_ms: answer.as_of_ms,
            })
        }

        fn snapshot(&self) -> Option<ContextSnapshot> {
            panic!("Ask must go through Provider::ask")
        }

        fn sensors(&self) -> Option<Vec<SensorStatus>> {
            panic!("Ask must go through Provider::ask")
        }
    }

    fn ask_request(args: serde_json::Value) -> CallToolRequestParams {
        CallToolRequestParams::new(ASK).with_arguments(args.as_object().unwrap().clone())
    }

    #[test]
    fn ask_rejects_invalid_arguments_without_calling_provider() {
        let bridge = Bridge(AskFixture::default());
        for request in [
            CallToolRequestParams::new(ASK),
            ask_request(json!({})),
            ask_request(json!({"question": ""})),
            ask_request(json!({"question": " \u{3000} "})),
            ask_request(json!({"question": "private question\n"})),
            ask_request(json!({"question": "private\u{0085}question"})),
            ask_request(json!({"question": "界".repeat(513)})),
            ask_request(json!({"question": format!(" {}", "界".repeat(512))})),
            ask_request(json!({"question": 42})),
            ask_request(json!({"question": "private question", "include_context": null})),
            ask_request(json!({"question": "private question", "include_context": "false"})),
            ask_request(json!({"question": "private question", "approve": true})),
            ask_request(json!({"question": "private question"})).with_request_state("opaque"),
        ] {
            let error = bridge.invoke(request).unwrap_err();
            assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
            assert_eq!(
                json!(error),
                json!({"code": -32602, "message": "Invalid ask_resident arguments"})
            );
        }
        assert_eq!(bridge.0.calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn ask_defaults_to_unavailable_and_refuses_unsafe_answers() {
        let request = || ask_request(json!({"question": "private question"}));
        let bridge = Bridge(Disconnected);
        let unavailable = json!(bridge.invoke(CallToolRequestParams::new(STATUS)).unwrap());
        assert_eq!(json!(bridge.invoke(request()).unwrap()), unavailable);

        for (answer, context_included) in [
            ("x".repeat(cyberspine_disclosure::MAX_TEXT_BYTES + 1), false),
            ("Contact private@example.invalid".into(), false),
            ("You asked a private question earlier".into(), false),
            ("A safe answer with unsolicited context".into(), true),
        ] {
            let bridge = Bridge(AskFixture {
                expected_question: "private question".into(),
                answer: Some(AskAnswer {
                    answer,
                    context_included,
                    as_of_ms: Some(20),
                }),
                ..AskFixture::default()
            });
            assert_eq!(json!(bridge.invoke(request()).unwrap()), unavailable);
            assert_eq!(bridge.0.calls.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn ask_returns_a_bounded_answer_with_optional_context() {
        for include_context in [false, true] {
            let question = "界".repeat(MAX_QUESTION_CHARS - 2);
            let answer = "x".repeat(cyberspine_disclosure::MAX_TEXT_BYTES);
            let bridge = Bridge(AskFixture {
                expected_question: question.clone(),
                expected_context: include_context,
                answer: Some(AskAnswer {
                    answer: answer.clone(),
                    context_included: include_context,
                    as_of_ms: include_context.then_some(20),
                }),
                ..AskFixture::default()
            });
            let mut args = json!({"question": format!(" {question} ")});
            let mut expected = json!({"answer": answer, "context_included": include_context});
            if include_context {
                args["include_context"] = json!(true);
                expected["as_of_ms"] = json!(20);
            }
            let result = bridge.invoke(ask_request(args)).unwrap();
            assert_eq!(result.is_error, Some(false));
            assert_eq!(result.structured_content.as_ref(), Some(&expected));
            assert!(!json!(result).to_string().contains(&question));
            assert_eq!(bridge.0.calls.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn ask_is_listed_with_bounded_inputs_and_honest_annotations() {
        let list = ListToolsResult::with_all_items(tools(&Disconnected));
        let tool = list.tools.iter().find(|tool| tool.name == ASK).unwrap();
        assert_eq!(
            json!(Bridge(Disconnected).get_tool(ASK).unwrap()),
            json!(tool)
        );
        let wire = json!(tool);
        assert_eq!(
            wire["annotations"],
            json!({"readOnlyHint": false, "openWorldHint": false, "destructiveHint": false})
        );
        assert_eq!(
            wire["inputSchema"],
            json!({
                "type": "object",
                "properties": {
                    "question": {"type": "string", "minLength": 1, "maxLength": 512},
                    "include_context": {"type": "boolean", "default": false}
                },
                "required": ["question"],
                "additionalProperties": false
            })
        );
    }
}
