mod benchmark;
mod fixture;

use super::{
    Baseline, Harness, Metrics, Provider, Value, config, corpus, counts, json, replay,
    shared::{Label, Timeline},
};
use cyberspine_cognition::{Error, Outcome};
use cyberspine_localmodel::{Fake, MAX_RESIDUE_TOKENS, llama::Llama};
use fixture::Mode;
use std::time::{Duration, Instant};

const MAX_CASES: usize = 35;
const TOTAL: Duration = Duration::from_secs(60);
const BASELINES: &str = include_str!("../../../../docs/local-mind-baselines.json");

pub fn main(args: &[String]) {
    let (benchmark, args) = match args {
        [flag, rest @ ..] if flag == "--qwen-benchmark" => (true, rest),
        _ => (false, args),
    };
    let result = match args {
        [flag] if flag == "--llama" => run_selected(Llama, "llama_loopback", benchmark),
        [flag] if benchmark && flag == "--fake" => run_selected(Fake, "in_process_fake", true),
        [flag, mode] if flag == "--fixture" => {
            let mode = match mode.as_str() {
                "peak" => Mode::Peak,
                "slow" => Mode::Slow,
                "malformed" => Mode::Malformed,
                "empty" => Mode::Empty,
                "oversized" => Mode::Oversized,
                "absent" => Mode::Absent,
                "over-tokens" => Mode::OverTokens,
                _ => std::process::exit(2),
            };
            let delay = if matches!(mode, Mode::Slow) {
                Duration::from_secs(3)
            } else {
                Duration::ZERO
            };
            let (endpoint, server) = match fixture::start(mode, delay) {
                Ok(fixture) => fixture,
                Err(error) => {
                    eprintln!("fixture unavailable: {error}");
                    std::process::exit(1);
                }
            };
            let mut report = run_selected(endpoint, "loopback_fixture", benchmark);
            report["fixture"] = json!({"mode": args[1], "requests": server.finish()});
            report
        }
        _ => std::process::exit(2),
    };
    println!("{result}");
    if !result["abort_reason"].is_null() {
        std::process::exit(1);
    }
}

fn run_selected(provider: impl Provider, source: &str, benchmark: bool) -> Value {
    run(
        provider,
        source,
        MAX_CASES,
        config().timeout,
        TOTAL,
        benchmark,
    )
}

fn run(
    provider: impl Provider,
    source: &str,
    limit: usize,
    timeout: Duration,
    total: Duration,
    benchmark: bool,
) -> Value {
    let limit = limit.min(MAX_CASES);
    let total = total.min(TOTAL);
    let mut cfg = config();
    cfg.timeout = timeout.min(cfg.timeout);
    cfg.max_generated_tokens = MAX_RESIDUE_TOKENS;
    let mut validation = Value::Null;
    let mut natural = Metrics::default();
    let mut events = Vec::new();
    let mut abort = None;
    let mut start = 12 * 3_600_000;
    let began = Instant::now();
    let deadline = began + total;
    let mut harness = Harness::new(provider, cfg);
    let cases = if benchmark {
        benchmark::CASES
    } else {
        corpus::CASES
    };
    'cases: for &(name, ticks) in cases {
        if name == "validation" {
            let mut metrics = Metrics::default();
            replay(&mut Baseline, ticks, &mut metrics);
            validation = counts(metrics);
            continue;
        }
        let mut timeline = Timeline::new();
        for &(offset, token, label) in ticks {
            if events.len() >= limit {
                abort = Some("case_limit");
                break 'cases;
            }
            let before = harness.usage();
            let previous = (
                before.prompt_tokens,
                before.generated_tokens,
                before.attempts,
                before.missing_usage,
            );
            let schema_valid_before = harness.schema_valid();
            let mismatches = natural.mismatches;
            let now = Instant::now();
            if now >= deadline {
                abort = Some("total_timeout");
                break 'cases;
            }
            harness.set_deadline(deadline.min(now + cfg.timeout));
            let result = timeline.step(&mut harness, (start + offset, token, label), &mut natural);
            let elapsed = now.elapsed();
            let usage = harness.usage();
            let actual = match &result {
                Ok(Outcome::Escalated(_)) => "escalated".into(),
                Ok(Outcome::Quiet) => "quiet".into(),
                Ok(Outcome::Suppressed) => "suppressed".into(),
                Err(error) => format!("{error:?}"),
            };
            let budget_error = if Instant::now() >= deadline {
                Some("total_timeout")
            } else if elapsed >= cfg.timeout || usage.latency_exceeded > 0 {
                Some("case_timeout")
            } else if usage.tokens_exceeded > 0 {
                Some("token_limit")
            } else if usage.budget_exceeded || usage.admission_denied > 0 {
                Some("replay_limit")
            } else {
                None
            };
            let attempted = usage.attempts > previous.2;
            let reported = attempted && usage.missing_usage == previous.3;
            let mut event = json!({
                "timeline": name, "offset_ms": offset,
                "expected": format!("{label:?}"), "actual": actual,
                "matched": natural.mismatches == mismatches,
                "latency_ms": elapsed.as_nanos().div_ceil(1_000_000),
                "prompt_tokens": reported.then_some(usage.prompt_tokens - previous.0),
                "generated_tokens": reported.then_some(usage.generated_tokens - previous.1),
                "budget_pass": budget_error.is_none()
            });
            if benchmark {
                let due = matches!(label, Label::Due);
                let escalated = matches!(result, Ok(Outcome::Escalated(_)));
                event["attempted"] = json!(attempted);
                event["schema_valid"] =
                    json!(attempted.then(|| harness.schema_valid() > schema_valid_before));
                event["label_correct"] =
                    json!(budget_error.is_none() && result.is_ok() && escalated == due);
                event["false_escalate"] = json!(!due && escalated);
                event["missed_escalate"] = json!(due && !escalated);
            }
            events.push(event);
            abort = budget_error.or(match result {
                Ok(_) => None,
                Err(Error::InvalidOutput | Error::Backoff) if benchmark => None,
                Err(_) => Some("inference_failed"),
            });
            if abort.is_some() {
                break 'cases;
            }
        }
        if let Some(last) = ticks.last() {
            start += last.0 + i64::from(cfg.window_ms);
        }
    }
    let elapsed = began.elapsed();
    if elapsed >= total && abort.is_none() {
        abort = Some("total_timeout");
    }
    let comparison = if benchmark {
        Value::Null
    } else {
        compare(&natural, abort)
    };
    let benchmark_summary = benchmark.then(|| benchmark::summary(&events));
    let mut report = json!({
        "schema_version": 3, "source": source,
        "operator_observed": {"fan_noise": null, "power_watts": null},
        "limits": {"max_cases": limit, "max_concurrent_requests": 1,
            "case_timeout_ms": cfg.timeout.as_millis(), "total_timeout_ms": total.as_millis(),
            "max_prompt_tokens": cfg.max_prompt_tokens, "max_generated_tokens": cfg.max_generated_tokens},
        "elapsed_ms": elapsed.as_nanos().div_ceil(1_000_000),
        "abort_reason": abort, "budget_pass": matches!(abort, None | Some("inference_failed")),
        "cases": counts(natural), "fault_injection": validation,
        "usage": harness.usage(), "events": events, "comparison": comparison
    });
    if let Some(summary) = benchmark_summary {
        report["benchmark"] = summary;
    }
    report
}

fn compare(metrics: &Metrics, abort: Option<&str>) -> Value {
    let baseline: Value = serde_json::from_str(BASELINES).expect("checked baseline JSON");
    let diff = |key: &str| {
        let reference = baseline[key]["cases"]["mismatches"]
            .as_u64()
            .expect("checked mismatch count");
        let delta = abort
            .is_none()
            .then_some(metrics.mismatches as i64 - reference as i64);
        json!({"mismatch_delta": delta, "accuracy_drop": delta.map(|d| d > 0)})
    };
    json!({
        "schema_version": 1, "rule": diff("rule"), "fake": diff("fake"),
        "latency_budget_breach": matches!(abort, Some("case_timeout" | "total_timeout"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balanced_corpus_is_decided_by_rule_without_inference() {
        let mut oracle = Metrics::default();
        for &(_, ticks) in benchmark::CASES {
            replay(&mut Baseline, ticks, &mut oracle);
        }
        assert_eq!(oracle.due, 13);
        assert_eq!(oracle.mismatches, 0);

        let report = run_selected(Fake, "in_process_fake", true);
        assert_eq!(report["abort_reason"], Value::Null);
        assert_eq!(report["benchmark"]["scheduled"], 26);
        assert_eq!(report["benchmark"]["scored"], 26);
        assert_eq!(report["benchmark"]["label_correct"], 26);
        assert_eq!(report["cases"]["mismatches"], 0);
        assert_eq!(report["usage"]["decided_by_rule"], 26);
        for field in ["attempts", "residue", "invalid", "generated_tokens"] {
            assert_eq!(report["usage"][field], 0);
        }
    }

    #[test]
    fn case_limit_stops_rule_decisions() {
        let report = run(Fake, "in_process_fake", 2, config().timeout, TOTAL, false);
        assert_eq!(report["usage"]["decided_by_rule"], 2);
        assert_eq!(report["usage"]["attempts"], 0);
        assert_eq!(report["abort_reason"], "case_limit");
        assert_eq!(report["budget_pass"], false);
        assert_eq!(report["comparison"]["rule"]["accuracy_drop"], Value::Null);
    }
}
