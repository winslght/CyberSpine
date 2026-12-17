//! UI-facing subset of the installed App Server's v2 JSON schema.

use super::{ChatError, map_turn_error};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadStatus {
    Unknown,
    Idle,
    Active,
    WaitingOnApproval,
    WaitingOnUserInput,
    Unavailable,
    Disconnected,
}

impl ThreadStatus {
    pub(super) fn from_wire(status: &Value) -> Self {
        match status["type"].as_str() {
            Some("idle") => Self::Idle,
            Some("notLoaded" | "systemError") => Self::Unavailable,
            Some("active") => {
                let flags = status["activeFlags"].as_array();
                if flags.is_some_and(|flags| flags.iter().any(|flag| flag == "waitingOnApproval")) {
                    Self::WaitingOnApproval
                } else if flags
                    .is_some_and(|flags| flags.iter().any(|flag| flag == "waitingOnUserInput"))
                {
                    Self::WaitingOnUserInput
                } else {
                    Self::Active
                }
            }
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitWindow {
    pub used_percent: u8,
    pub window_duration_mins: Option<i64>,
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RateLimits {
    pub primary: Option<RateLimitWindow>,
    pub secondary: Option<RateLimitWindow>,
}

impl RateLimits {
    pub(super) fn from_wire(snapshot: &Value) -> Option<Self> {
        if !snapshot.is_object() || snapshot["limitId"].as_str().is_some_and(|id| id != "codex") {
            return None;
        }
        let window = |key: &str| {
            serde_json::from_value::<RateLimitWindow>(snapshot[key].clone())
                .ok()
                .filter(|window| window.used_percent <= 100)
        };
        Some(Self {
            primary: window("primary"),
            secondary: window("secondary"),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Status(ThreadStatus),
    RateLimits(RateLimits),
    Process(String),
    ModelProcess(String),
    Error { error: ChatError, will_retry: bool },
}

const MAX_PLAN_BYTES: usize = 8192;
const MAX_PROCESS_LINE_BYTES: usize = 512;
const MAX_PLAN_STEPS: usize = 32;

#[derive(Default)]
pub(super) struct TurnProgress {
    steps: BTreeMap<String, &'static str>,
    plans: BTreeMap<String, PlanText>,
    pub(super) terminal_error: Option<ChatError>,
}

#[derive(Default)]
struct PlanText {
    text: String,
    emitted_bytes: usize,
    finished: bool,
    overflowed: bool,
}

impl PlanText {
    fn project(&mut self, text: &str, finished: bool, emit: &mut dyn FnMut(Event)) {
        if self.finished || self.overflowed {
            return;
        }
        if self.text.len().saturating_add(text.len()) > MAX_PLAN_BYTES {
            self.overflowed = true;
            return;
        }
        self.text.push_str(text);
        let pending = &self.text[self.emitted_bytes..];
        let end = if finished {
            pending.len()
        } else {
            pending.rfind('\n').map_or(0, |pos| pos + 1)
        };
        for line in pending[..end].lines() {
            emit_line("计划：", line, emit);
        }
        self.emitted_bytes += end;
        self.finished = finished;
    }

    fn complete(&mut self, text: &str, emit: &mut dyn FnMut(Event)) {
        if self.finished {
            return;
        }
        let published = &self.text[..self.emitted_bytes];
        // The final item is authoritative. Append only the unpublished suffix
        // when the server's streamed prefix matches.
        let rest = text.strip_prefix(published).unwrap_or(text);
        self.text.clear();
        self.emitted_bytes = 0;
        self.overflowed = false;
        self.project(rest, true, emit);
    }
}

fn emit_line(prefix: &str, text: &str, emit: &mut dyn FnMut(Event)) {
    let text = text.trim();
    if !text.is_empty() && text.len() <= MAX_PROCESS_LINE_BYTES {
        emit(Event::ModelProcess(format!("{prefix}{text}")));
    }
}

pub(super) fn error_event(params: &Value) -> Event {
    Event::Error {
        error: map_turn_error(&params["error"]),
        will_retry: params["willRetry"] == true,
    }
}

impl TurnProgress {
    pub(super) fn observe(&mut self, method: &str, params: &Value, emit: &mut dyn FnMut(Event)) {
        match method {
            "error" => {
                let event = error_event(params);
                if let Event::Error {
                    error,
                    will_retry: false,
                } = event
                {
                    self.terminal_error = Some(error);
                }
                emit(event);
            }
            "turn/plan/updated" => {
                if let Some(steps) = params["plan"].as_array() {
                    let previous = std::mem::take(&mut self.steps);
                    for step in steps.iter().take(MAX_PLAN_STEPS) {
                        let Some(text) = step["step"]
                            .as_str()
                            .filter(|text| text.len() <= MAX_PROCESS_LINE_BYTES)
                        else {
                            continue;
                        };
                        let prefix = match step["status"].as_str() {
                            Some("pending") => "计划：",
                            Some("inProgress") => "正在做：",
                            Some("completed") => "已做完：",
                            _ => continue,
                        };
                        if self.steps.insert(text.to_owned(), prefix).is_none()
                            && previous.get(text) != Some(&prefix)
                        {
                            for line in text.lines() {
                                emit_line(prefix, line, emit);
                            }
                        }
                    }
                }
            }
            "item/plan/delta" => {
                if let Some(delta) = params["delta"].as_str()
                    && let Some(plan) = self.plan(&params["itemId"])
                {
                    plan.project(delta, false, emit);
                }
            }
            "item/started" | "item/completed" => {
                let item = &params["item"];
                if method == "item/completed"
                    && item["type"] == "plan"
                    && let Some(text) = item["text"].as_str()
                    && let Some(plan) = self.plan(&item["id"])
                {
                    plan.complete(text, emit);
                }
                if method == "item/completed"
                    && item["type"] == "agentMessage"
                    && item["phase"] == "commentary"
                    && let Some(text) = item["text"].as_str()
                {
                    for line in text.lines().take(MAX_PLAN_STEPS) {
                        emit_line("", line, emit);
                    }
                }
                if let Some(line) = item_process_line(method, item) {
                    emit(Event::Process(line.to_owned()));
                }
            }
            "turn/completed" if params["turn"]["status"] == "completed" => {
                for plan in self.plans.values_mut() {
                    plan.project("", true, emit);
                }
            }
            _ => {}
        }
    }

    fn plan(&mut self, id: &Value) -> Option<&mut PlanText> {
        let id = id.as_str().filter(|id| !id.is_empty() && id.len() <= 256)?;
        if self.plans.len() >= MAX_PLAN_STEPS && !self.plans.contains_key(id) {
            return None;
        }
        Some(self.plans.entry(id.to_owned()).or_default())
    }
}

fn item_process_line(method: &str, item: &Value) -> Option<&'static str> {
    match (method, item["type"].as_str()?, item["status"].as_str()) {
        ("item/started", "dynamicToolCall", _) if item["tool"] == super::QUERY_APP_USAGE_TOOL => {
            Some("Codex 请求查询应用用时。")
        }
        ("item/started", "commandExecution", _) => Some("Codex 正在处理命令请求。"),
        ("item/completed", "commandExecution", Some("declined")) => Some("已拒绝运行命令。"),
        ("item/completed", "commandExecution", Some("failed")) => Some("命令执行失败。"),
        ("item/completed", "commandExecution", Some("completed")) => Some("命令执行结束。"),
        ("item/started", "fileChange", _) => Some("Codex 正在处理文件更改请求。"),
        ("item/completed", "fileChange", Some("declined")) => Some("已拒绝更改文件。"),
        ("item/completed", "fileChange", Some("failed")) => Some("文件更改失败。"),
        ("item/completed", "fileChange", Some("completed")) => Some("文件更改已结束。"),
        ("item/started", "reasoning", _) => Some("Codex 正在分析问题。"),
        ("item/started", "webSearch", _) => Some("Codex 正在查网页。"),
        ("item/started", "contextCompaction", _) => Some("Codex 正在整理前面的对话。"),
        _ => None,
    }
}
