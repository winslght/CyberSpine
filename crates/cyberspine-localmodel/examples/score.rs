#[path = "../../cyberspine-cognition/tests/replay/mod.rs"]
mod shared;

use cyberspine_cognition::LocalMind;
use cyberspine_localmodel::{Config, Fake, Harness, Provider};
use serde_json::{Value, json};
use shared::{Baseline, Metrics, corpus, replay};

fn experiment(provider: impl Provider) -> Harness {
    Harness::new(
        provider,
        Config {
            quiet_hours: None,
            max_inferences: 10,
            noise_budget: 10,
            ..Config::default()
        },
    )
}

fn counts(m: Metrics) -> Value {
    json!({
        "due": m.due, "escalated": m.escalated, "missed_escalations": m.missed,
        "false_escalations": m.false_escalations, "repeated": m.repeated,
        "suppressed": m.suppressed, "schema_rejected": m.schema_rejected,
        "evidence_rejected": m.evidence_rejected, "privacy_rejected": m.privacy_rejected,
        "offline": m.offline, "mismatches": m.mismatches
    })
}

fn score(make: impl Fn() -> Box<dyn LocalMind>) -> Value {
    let mut natural = Metrics::default();
    let mut validation = Metrics::default();
    for &(name, ticks) in corpus::CASES {
        if name == "validation" {
            replay(&mut Baseline, ticks, &mut validation);
        } else {
            replay(make().as_mut(), ticks, &mut natural);
        }
    }
    json!({"cases": counts(natural), "fault_injection": counts(validation)})
}

fn baselines() -> Value {
    json!({"rule": score(|| Box::new(Baseline)), "fake": score(|| Box::new(experiment(Fake)))})
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => println!("{}", baselines()),
        #[cfg(feature = "llama-http")]
        [flag] if flag == "--llama" => {
            let mut report = baselines();
            report["llama"] = score(|| Box::new(experiment(cyberspine_localmodel::llama::Llama)));
            println!("{report}");
        }
        _ => std::process::exit(2),
    }
}

#[test]
fn reproducible_scores() {
    let report = baselines();
    assert_eq!(report, baselines());
    let fixture: Value =
        serde_json::from_str(include_str!("../../../docs/local-mind-baselines.json")).unwrap();
    assert_eq!(report, fixture);
    assert_eq!(report["rule"]["cases"]["missed_escalations"], 0);
    assert_eq!(report["fake"]["cases"]["missed_escalations"], 2);
    for provider in ["rule", "fake"] {
        assert_eq!(report[provider]["cases"]["due"], 7);
        assert_eq!(report[provider]["cases"]["false_escalations"], 0);
        assert_eq!(report[provider]["fault_injection"]["mismatches"], 0);
    }
}
