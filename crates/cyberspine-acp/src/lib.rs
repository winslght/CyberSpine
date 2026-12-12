//! Single-use ACP v1 adapter. External process launches go through Workspace.
mod process;
mod stdio;
pub use stdio::Workspace;

use serde_json::{Value, json};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Initialize,
    NewSession,
    Prompt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    InvalidInput,
    Protocol,
    OutputLimit,
    Version,
    Remote,
    Transport,
    Timeout,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cleanup {
    Reaped,
    Failed,
    NoProcess,
}

/// Only local enums and counts. The caller supplies its own trusted correlation ID.
#[derive(Debug)]
pub struct Report {
    pub phase: Phase,
    pub outcome: Result<Stop, Failure>,
    pub updates: u64,
    pub allowed: u64,
    pub denied: u64,
    pub cancel_sent: bool,
    pub cancel_confirmed: bool,
    pub cleanup: Cleanup,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

/// A fresh peer per run. Bound both directions by the supplied absolute deadline.
/// Return Ok(None) on an idle read, and an error on EOF. Cleanup must close
/// pipes, terminate and reap the child, with a Drop fallback on unwind.
pub trait Transport {
    fn send(&mut self, frame: Value, until: Instant) -> Result<(), Failure>;
    fn receive(&mut self, until: Instant) -> Result<Option<Value>, Failure>;
    fn cleanup(&mut self) -> Cleanup;
}

/// Untrusted, transient data. Implementations must return promptly. Approval
/// applies only to this complete request and requires independent authorization.
pub trait Handler {
    fn update(&mut self, _update: &Value) {}
    fn approve_once(&mut self, _params: &Value) -> bool {
        false
    }
}
pub struct Deny;
impl Handler for Deny {}

const CANCEL_GRACE: Duration = Duration::from_millis(250);

pub struct Turn<'a> {
    pub cwd: &'a Path,
    pub prompt: &'a str,
    pub timeout: Duration,
    pub cancel: &'a AtomicBool,
}

/// Protocol-only driver for injected transports. Use Workspace::run for processes.
pub fn run(mut peer: impl Transport, turn: Turn<'_>, handler: &mut impl Handler) -> Report {
    run_inner(&mut peer, turn, handler)
}

fn run_inner(peer: &mut impl Transport, turn: Turn<'_>, handler: &mut impl Handler) -> Report {
    let mut report = Report {
        phase: Phase::Initialize,
        outcome: Err(Failure::InvalidInput),
        updates: 0,
        allowed: 0,
        denied: 0,
        cancel_sent: false,
        cancel_confirmed: false,
        cleanup: Cleanup::Failed,
        stdout_truncated: false,
        stderr_truncated: false,
    };
    report.outcome = exchange(peer, turn, handler, &mut report);
    report.cleanup = peer.cleanup();
    report
}

fn request(id: u8, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn response(frame: &Value, id: u8) -> Result<&Value, Failure> {
    if frame["id"] != id || frame.get("method").is_some() {
        return Err(Failure::Protocol);
    }
    match (frame.get("result"), frame.get("error")) {
        (Some(result), None) if result.is_object() => Ok(result),
        (None, Some(_)) => Err(Failure::Remote),
        _ => Err(Failure::Protocol),
    }
}

fn exchange(
    peer: &mut impl Transport,
    turn: Turn<'_>,
    handler: &mut impl Handler,
    report: &mut Report,
) -> Result<Stop, Failure> {
    let cwd = turn
        .cwd
        .to_str()
        .filter(|_| turn.cwd.is_absolute())
        .ok_or(Failure::InvalidInput)?;
    let deadline = Instant::now()
        .checked_add(turn.timeout)
        .ok_or(Failure::InvalidInput)?;
    let mut until = deadline;
    let interrupt = || {
        if turn.cancel.load(Ordering::Acquire) {
            Some(Failure::Cancelled)
        } else if Instant::now() >= deadline {
            Some(Failure::Timeout)
        } else {
            None
        }
    };
    if let Some(reason) = interrupt() {
        return Err(reason);
    }
    peer.send(
        request(
            1,
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}}),
        ),
        until,
    )?;
    let mut session = Value::Null;
    let mut stopped = None;
    loop {
        if let Some(reason) = stopped {
            if Instant::now() >= until {
                return Err(reason);
            }
        } else if let Some(reason) = interrupt() {
            if report.phase != Phase::Prompt {
                return Err(reason);
            }
            stopped = Some(reason);
            until = Instant::now() + CANCEL_GRACE;
            peer.send(
                json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}),
                until,
            )
            .map_err(|_| reason)?;
            report.cancel_sent = true;
        }
        let poll = until.min(Instant::now() + Duration::from_millis(20));
        let Some(frame) = peer.receive(poll).map_err(|e| stopped.unwrap_or(e))? else {
            continue;
        };
        if frame["jsonrpc"] != "2.0" {
            return Err(Failure::Protocol);
        }
        if let Some(method) = frame.get("method") {
            let params = &frame["params"];
            if report.phase != Phase::Prompt
                || params["sessionId"] != session
                || frame.get("result").is_some()
                || frame.get("error").is_some()
            {
                return Err(Failure::Protocol);
            }
            match (method.as_str(), frame.get("id")) {
                (Some("session/update"), None) if params["update"]["sessionUpdate"].is_string() => {
                    report.updates += 1;
                    if stopped.is_none() && interrupt().is_none() {
                        handler.update(&params["update"]);
                    }
                }
                (Some("session/request_permission"), Some(id)) if id.is_string() || id.is_i64() => {
                    let outcome = permission(
                        params,
                        handler,
                        || stopped.is_some() || interrupt().is_some(),
                        report,
                    );
                    let deadline = if outcome["outcome"] == "cancelled"
                        && interrupt().is_some()
                        && stopped.is_none()
                    {
                        Instant::now() + CANCEL_GRACE
                    } else {
                        until
                    };
                    peer.send(
                        json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}}),
                        deadline,
                    )?;
                }
                _ => return Err(Failure::Protocol),
            }
            continue;
        }
        if let Some(reason) = stopped {
            report.cancel_confirmed =
                response(&frame, 3).is_ok_and(|v| v["stopReason"] == "cancelled");
            return Err(reason);
        }
        if let Some(reason) = interrupt() {
            return Err(reason);
        }
        match report.phase {
            Phase::Initialize => {
                if response(&frame, 1)?["protocolVersion"] != 1 {
                    return Err(Failure::Version);
                }
                report.phase = Phase::NewSession;
                peer.send(
                    request(2, "session/new", json!({"cwd":cwd,"mcpServers":[]})),
                    until,
                )?;
            }
            Phase::NewSession => {
                session = response(&frame, 2)?["sessionId"].clone();
                if session.as_str().is_none_or(str::is_empty) {
                    return Err(Failure::Protocol);
                }
                report.phase = Phase::Prompt;
                peer.send(
                    request(
                        3,
                        "session/prompt",
                        json!({"sessionId":session,"prompt":[{"type":"text","text":turn.prompt}]}),
                    ),
                    until,
                )?;
            }
            Phase::Prompt => {
                return match response(&frame, 3)?["stopReason"].as_str() {
                    Some("end_turn") => Ok(Stop::EndTurn),
                    Some("max_tokens") => Ok(Stop::MaxTokens),
                    Some("max_turn_requests") => Ok(Stop::MaxTurnRequests),
                    Some("refusal") => Ok(Stop::Refusal),
                    Some("cancelled") => Ok(Stop::Cancelled),
                    _ => Err(Failure::Protocol),
                };
            }
        }
    }
}

fn permission(
    params: &Value,
    handler: &mut impl Handler,
    interrupted: impl Fn() -> bool,
    report: &mut Report,
) -> Value {
    let options = params["options"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut ids = std::collections::HashSet::new();
    let valid = params["toolCall"]["toolCallId"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
        && options.iter().all(|o| {
            o["optionId"]
                .as_str()
                .is_some_and(|s| !s.is_empty() && ids.insert(s))
                && o["name"].is_string()
                && o["kind"].is_string()
        });
    let find = |kind: &str| {
        let mut matches = options.iter().filter(|o| o["kind"] == kind);
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    };
    let allow = valid
        && !interrupted()
        && find("allow_once").is_some()
        && handler.approve_once(params)
        && !interrupted();
    if allow {
        report.allowed += 1;
    } else {
        report.denied += 1;
    }
    if valid
        && (allow || !interrupted())
        && let Some(option) = find(if allow { "allow_once" } else { "reject_once" })
    {
        return json!({"outcome":"selected","optionId":option["optionId"]});
    }
    json!({"outcome":"cancelled"})
}
