//! Read-only stdio boundary. The resident agent owns authorization, projection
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

/// Projected admissions only. Raw memory never crosses this boundary.
#[derive(serde::Serialize)]
pub struct HistoryItem {
    pub kind: &'static str,
    pub text: String,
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

    /// Only opt in when the resident can audit and gate each history read.
    fn has_history(&self) -> bool {
        false
    }

    fn history(&self) -> Option<Vec<HistoryItem>> {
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
const HISTORY: &str = "context_history";

fn tools(provider: &impl Provider) -> Vec<Tool> {
    [
        (SNAPSHOT, "Read the agent's gated context snapshot."),
        (
            STATUS,
            "Read sensor enablement and availability from the agent.",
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

struct Bridge<P>(P);

impl<P: Provider> Bridge<P> {
    fn read(&self, request: CallToolRequestParams) -> Result<CallToolResult, ErrorData> {
        if request.arguments.is_some_and(|args| !args.is_empty()) {
            return Err(ErrorData::invalid_params("No arguments accepted", None));
        }
        let result = match request.name.as_ref() {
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
        self.read(request).map(Into::into)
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
            .read(CallToolRequestParams::new(STATUS))
            .unwrap();
        let unavailable = serde_json::to_vec(&generic).unwrap();
        for opted_in in [false, true] {
            let bridge = Bridge(StatusFixture {
                opted_in,
                available: !opted_in,
            });
            assert_eq!(
                serde_json::to_vec(&bridge.read(request()).unwrap()).unwrap(),
                unavailable
            );
            let mut forged = request();
            forged.arguments = Some(
                json!({"session":"unlocked","role":"ui"})
                    .as_object()
                    .unwrap()
                    .clone(),
            );
            assert!(bridge.read(forged).is_err());
        }
        let bridge = Bridge(StatusFixture {
            opted_in: true,
            available: true,
        });
        for (result, allowed, availability) in [
            (bridge.read(request()).unwrap(), true, "available"),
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
            let result = bridge.read(CallToolRequestParams::new(name)).unwrap();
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
                .read(CallToolRequestParams::new(SNAPSHOT))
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
                .read(CallToolRequestParams::new(SNAPSHOT))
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
}
