#[path = "../../cyberspine-cognition/tests/replay/mod.rs"]
mod shared;

#[cfg(feature = "llama-http")]
mod runner;

use cyberspine_cognition::LocalMind;
use cyberspine_localmodel::{Config, Fake, Harness, Provider, Usage};
use serde_json::{Value, json};
use shared::{Baseline, Metrics, corpus, replay};

fn counts(m: Metrics) -> Value {
    json!({
        "due": m.due, "escalated": m.escalated, "missed_escalations": m.missed,
        "false_escalations": m.false_escalations, "repeated": m.repeated,
        "suppressed": m.suppressed, "schema_rejected": m.schema_rejected,
        "evidence_rejected": m.evidence_rejected, "privacy_rejected": m.privacy_rejected,
        "offline": m.offline, "mismatches": m.mismatches
    })
}

fn score(mind: &mut dyn LocalMind) -> Value {
    let mut natural = Metrics::default();
    let mut validation = Metrics::default();
    // Independent cognition loops, with enough simulated time between cases
    // to drain both rolling windows without disabling quiet hours.
    let mut start = 12 * 3_600_000;
    for &(name, ticks) in corpus::CASES {
        if name == "validation" {
            replay(&mut Baseline, ticks, &mut validation);
        } else {
            let events: Vec<_> = ticks
                .iter()
                .map(|&(at, token, label)| (start + at, token, label))
                .collect();
            replay(mind, &events, &mut natural);
            start = events.last().unwrap().0 + i64::from(config().window_ms);
        }
    }
    json!({"cases": counts(natural), "fault_injection": counts(validation)})
}

fn config() -> Config {
    Config {
        max_inferences: 10,
        noise_budget: 10,
        ..Config::default()
    }
}

fn experiment(provider: impl Provider) -> Value {
    let source = if provider.fixture_latency_ms().is_some() {
        "fixture"
    } else {
        "measured"
    };
    let mut harness = Harness::new_legacy(provider, config());
    let mut result = score(&mut harness);
    result["usage"] = json!(harness.usage());
    result["usage"]["source"] = json!(source);
    result
}

fn baselines() -> Value {
    let cfg = config();
    let mut rule = score(&mut Baseline);
    rule["usage"] = json!(Usage {
        decided_by_rule: corpus::CASES
            .iter()
            .filter(|(name, _)| *name != "validation")
            .map(|(_, ticks)| ticks.len() as u64)
            .sum(),
        ..Usage::default()
    });
    json!({
        "schema_version": 1,
        "budget": {
            "event_driven": true,
            "max_calls_per_event": 1,
            "idle_generation": false,
            "quiet_hours_utc": cfg.quiet_hours,
            "window_ms": cfg.window_ms,
            "max_inferences": cfg.max_inferences,
            "noise_budget": cfg.noise_budget,
            "max_latency_ms_per_call": cfg.timeout.as_millis(),
            "max_prompt_tokens_per_call": cfg.max_prompt_tokens,
            "max_generated_tokens_per_call": cfg.max_generated_tokens
        },
        "rule": rule,
        "fake": experiment(Fake)
    })
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => println!("{}", baselines()),
        #[cfg(feature = "llama-http")]
        args => runner::main(args),
        #[cfg(not(feature = "llama-http"))]
        _ => std::process::exit(2),
    }
}

#[test]
fn reproducible_scores() {
    let report = baselines();
    assert_eq!(report, baselines());
    let fixture: Value =
        serde_json::from_str(include_str!("../../../docs/local-mind-baselines.json")).unwrap();
    for group in ["cases", "fault_injection"] {
        for provider in ["rule", "fake"] {
            assert_eq!(report[provider][group], fixture[provider][group]);
        }
    }
    let usage = &report["fake"]["usage"];
    assert_eq!(usage["attempts"], 35);
    assert_eq!(usage["latency_ms"], 350);
    assert_eq!(usage["prompt_tokens"], 3360);
    assert_eq!(usage["generated_tokens"], 420);
    assert_eq!(usage["budget_exceeded"], false);
    assert_eq!(report["budget"]["quiet_hours_utc"], json!([22, 7]));
    assert_eq!(report["rule"]["cases"]["missed_escalations"], 0);
    assert_eq!(report["fake"]["cases"]["missed_escalations"], 2);
    for provider in ["rule", "fake"] {
        assert_eq!(report[provider]["cases"]["due"], 7);
        assert_eq!(report[provider]["cases"]["false_escalations"], 0);
        assert_eq!(report[provider]["fault_injection"]["mismatches"], 0);
    }
}

#[test]
fn malformed_completions_cannot_escalate_or_disappear_from_usage() {
    use cyberspine_localmodel::{Inference, Request, Response};
    struct Broken;
    impl Provider for Broken {
        fn infer(
            &self,
            _: Request,
            _: std::time::Instant,
        ) -> Result<Inference, cyberspine_cognition::Error> {
            Ok(Inference {
                response: Response::decode(
                    br#"{"assessment":"peak","decision":"escalate","tool":"private"}"#,
                ),
                prompt_tokens: 80,
                generated_tokens: 20,
            })
        }
    }
    let result = experiment(Broken);
    let cases = &result["cases"];
    assert_eq!(cases["escalated"], 0);
    assert_eq!(cases["missed_escalations"], 7);
    assert_eq!(cases["schema_rejected"], result["usage"]["attempts"]);
    let rejected = cases["schema_rejected"].as_u64().unwrap();
    assert!(rejected > 0);
    assert_eq!(result["usage"]["generated_tokens"], rejected * 20);
    assert_eq!(result["usage"]["missing_usage"], 0);
    assert!(!result.to_string().contains("private"));
}
