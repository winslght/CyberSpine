//! Persistent `codex app-server` (openai/codex Apache-2.0) JSON-RPC stdio client.

use super::{ChatError, MAX_CHAT_REPLY_BYTES, validate_reply_text};
use crate::{Cancellation, deepseek, wire::valid_brief_model};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const BIN_ENV: &str = "CYBERSPINE_CODEX_BIN";
pub const MODEL_ENV: &str = "CYBERSPINE_CODEX_MODEL";
const POLL: Duration = Duration::from_millis(25);
const MAX_LINE_BYTES: usize = 256 * 1024;

pub fn is_configured() -> bool {
    find_binary().is_some()
}

pub fn find_binary() -> Option<PathBuf> {
    find_binary_with(|name| env::var_os(name))
}

fn find_binary_with(lookup: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(explicit) = lookup(BIN_ENV).filter(|v| !v.is_empty()) {
        let path = PathBuf::from(&explicit);
        if path.components().count() > 1 {
            return path.is_file().then_some(path);
        }
        return find_on_path(&path.to_string_lossy(), lookup("PATH").as_deref());
    }
    find_on_path("codex", lookup("PATH").as_deref())
}

fn find_on_path(name: &str, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path_var = path_var?;
    #[cfg(windows)]
    let candidates: Vec<String> = {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat") {
            vec![name.to_owned()]
        } else {
            vec![
                format!("{name}.exe"),
                format!("{name}.cmd"),
                format!("{name}.bat"),
                name.to_owned(),
            ]
        }
    };
    #[cfg(not(windows))]
    let candidates = [name.to_owned()];

    for dir in env::split_paths(path_var) {
        for candidate in &candidates {
            let full = dir.join(candidate);
            if is_executable_file(&full) {
                return Some(full);
            }
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

fn build_command(bin: &Path, cwd: &Path) -> Command {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let is_batch = bin
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
        let mut command = if is_batch {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(bin);
            c
        } else {
            Command::new(bin)
        };
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };
    #[cfg(not(windows))]
    let mut cmd = Command::new(bin);

    cmd.args(["app-server", "--listen", "stdio://"])
        .current_dir(cwd)
        .env_remove(deepseek::API_KEY_ENV)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

/// Persistent `codex app-server` conversation session over stdio JSON-RPC.
pub struct CodexSession {
    child: Child,
    stdin: Option<BufWriter<ChildStdin>>,
    stdout_rx: Receiver<io::Result<String>>,
    stdout_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
    thread_id: String,
    next_rpc_id: u64,
    healthy: bool,
}

impl CodexSession {
    pub fn start(
        system_prompt: &str,
        timeout: Duration,
        cancel: &Cancellation,
    ) -> Result<Self, ChatError> {
        let bin = find_binary().ok_or(ChatError::NotConfigured)?;
        let model = match env::var_os(MODEL_ENV).filter(|m| !m.is_empty()) {
            Some(value) => {
                let model = value
                    .into_string()
                    .map_err(|_| ChatError::InvalidConfiguration)?;
                if !valid_brief_model(&model) {
                    return Err(ChatError::InvalidConfiguration);
                }
                Some(model)
            }
            None => None,
        };
        let cwd = env::temp_dir();
        let command = build_command(&bin, &cwd);
        Self::start_with_command(command, system_prompt, model.as_deref(), timeout, cancel)
    }

    pub fn is_healthy(&self) -> bool {
        self.healthy
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    fn start_with_command(
        mut command: Command,
        system_prompt: &str,
        model: Option<&str>,
        timeout: Duration,
        cancel: &Cancellation,
    ) -> Result<Self, ChatError> {
        if cancel.is_cancelled() {
            return Err(ChatError::Cancelled);
        }
        if system_prompt.trim().is_empty() || timeout.is_zero() {
            return Err(ChatError::InvalidInput);
        }
        let deadline = Instant::now() + timeout;
        let mut child = command.spawn().map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => ChatError::NotConfigured,
            _ => ChatError::Unavailable,
        })?;
        let stdin = child.stdin.take().ok_or(ChatError::Unavailable)?;
        let stdout = child.stdout.take().ok_or(ChatError::Unavailable)?;
        let stderr = child.stderr.take().ok_or(ChatError::Unavailable)?;

        let (tx, stdout_rx) = mpsc::sync_channel(64);
        let stdout_thread = thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if line.len() > MAX_LINE_BYTES {
                            let _ = tx.send(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "oversized rpc line",
                            )));
                            break;
                        }
                        if tx.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err));
                        break;
                    }
                }
            }
        });
        let stderr_thread = thread::spawn(move || {
            let mut sink = io::sink();
            let _ = io::copy(&mut stderr.take(1024 * 1024), &mut sink);
        });

        let mut session = Self {
            child,
            stdin: Some(BufWriter::new(stdin)),
            stdout_rx,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
            thread_id: String::new(),
            next_rpc_id: 1,
            healthy: false,
        };

        let init_id = session.alloc_id();
        session.send_json(&json!({
            "jsonrpc": "2.0",
            "id": init_id,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "cyberspine",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        }))?;
        let _init_result = session.wait_response(init_id, deadline, cancel)?;

        session.send_json(&json!({
            "jsonrpc": "2.0",
            "method": "initialized",
        }))?;

        let thread_id_rpc = session.alloc_id();
        let mut thread_params = json!({
            "approvalPolicy": "untrusted",
            "sandbox": "read-only",
            "ephemeral": true,
            "baseInstructions": system_prompt,
        });
        if let Some(model) = model {
            thread_params["model"] = json!(model);
        }
        session.send_json(&json!({
            "jsonrpc": "2.0",
            "id": thread_id_rpc,
            "method": "thread/start",
            "params": thread_params,
        }))?;
        let thread_result = session.wait_response(thread_id_rpc, deadline, cancel)?;
        let thread_id = thread_result["thread"]["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(ChatError::InvalidReply)?
            .to_owned();
        session.thread_id = thread_id;
        session.healthy = true;
        Ok(session)
    }

    pub fn ask_turn(
        &mut self,
        user_message: &str,
        timeout: Duration,
        cancel: &Cancellation,
        on_attempt: impl FnOnce(),
    ) -> Result<String, ChatError> {
        if !self.healthy {
            return Err(ChatError::Unavailable);
        }
        if cancel.is_cancelled() {
            return Err(ChatError::Cancelled);
        }
        if user_message.trim().is_empty() || timeout.is_zero() {
            return Err(ChatError::InvalidInput);
        }
        let deadline = Instant::now() + timeout;
        let turn_rpc_id = self.alloc_id();
        on_attempt();
        if let Err(err) = self.send_json(&json!({
            "jsonrpc": "2.0",
            "id": turn_rpc_id,
            "method": "turn/start",
            "params": {
                "threadId": self.thread_id,
                "input": [{ "type": "text", "text": user_message }],
                "approvalPolicy": "untrusted",
                "sandboxPolicy": {
                    "type": "readOnly",
                    "networkAccess": false,
                }
            }
        })) {
            self.healthy = false;
            return Err(err);
        }

        let mut turn_id: Option<String> = None;
        let mut delta_buf = String::new();
        let mut completed_item_text: Option<String> = None;

        // First wait for turn/start response (while buffering/declining any early notifications/requests).
        loop {
            let msg = match self.read_message(deadline, cancel) {
                Ok(msg) => msg,
                Err(err) => {
                    self.abort_turn(turn_id.as_deref());
                    return Err(err);
                }
            };
            if msg.get("id").and_then(Value::as_u64) == Some(turn_rpc_id)
                && msg.get("method").is_none()
            {
                if msg.get("error").is_some() {
                    self.healthy = false;
                    return Err(map_rpc_error(&msg["error"]));
                }
                let id = msg["result"]["turn"]["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        self.healthy = false;
                        ChatError::InvalidReply
                    })?;
                turn_id = Some(id.to_owned());
                break;
            }
            if let Some(done) = self.handle_incoming(
                &msg,
                turn_id.as_deref(),
                &mut delta_buf,
                &mut completed_item_text,
            ) {
                return done.and_then(|text| validate_reply_text(&text));
            }
        }

        // Now wait until turn/completed for this turn_id.
        loop {
            let msg = match self.read_message(deadline, cancel) {
                Ok(msg) => msg,
                Err(err) => {
                    self.abort_turn(turn_id.as_deref());
                    return Err(err);
                }
            };
            if let Some(done) = self.handle_incoming(
                &msg,
                turn_id.as_deref(),
                &mut delta_buf,
                &mut completed_item_text,
            ) {
                return done.and_then(|text| validate_reply_text(&text));
            }
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_rpc_id;
        self.next_rpc_id = self.next_rpc_id.saturating_add(1);
        id
    }

    fn send_json(&mut self, value: &Value) -> Result<(), ChatError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(ChatError::Unavailable);
        };
        let line = value.to_string();
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
            .map_err(|_| {
                self.healthy = false;
                ChatError::Unavailable
            })
    }

    fn read_message(
        &mut self,
        deadline: Instant,
        cancel: &Cancellation,
    ) -> Result<Value, ChatError> {
        loop {
            if cancel.is_cancelled() {
                return Err(ChatError::Cancelled);
            }
            let now = Instant::now();
            let Some(remaining) = deadline.checked_duration_since(now) else {
                return Err(ChatError::Timeout);
            };
            if remaining.is_zero() {
                return Err(ChatError::Timeout);
            }
            match self.stdout_rx.recv_timeout(remaining.min(POLL)) {
                Ok(Ok(line)) => {
                    return serde_json::from_str(&line).map_err(|_| {
                        self.healthy = false;
                        ChatError::InvalidReply
                    });
                }
                Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => {
                    self.healthy = false;
                    return Err(ChatError::Unavailable);
                }
                Err(RecvTimeoutError::Timeout) => continue,
            }
        }
    }

    fn wait_response(
        &mut self,
        expected_id: u64,
        deadline: Instant,
        cancel: &Cancellation,
    ) -> Result<Value, ChatError> {
        loop {
            let msg = self.read_message(deadline, cancel)?;
            if msg.get("id").and_then(Value::as_u64) == Some(expected_id)
                && msg.get("method").is_none()
            {
                if msg.get("error").is_some() {
                    self.healthy = false;
                    return Err(map_rpc_error(&msg["error"]));
                }
                return Ok(msg["result"].clone());
            }
            if msg.get("id").is_some() && msg.get("method").is_some() {
                let _ = self.decline_server_request(&msg);
            }
        }
    }

    fn handle_incoming(
        &mut self,
        msg: &Value,
        turn_id: Option<&str>,
        delta_buf: &mut String,
        completed_item_text: &mut Option<String>,
    ) -> Option<Result<String, ChatError>> {
        if msg.get("id").is_some() && msg.get("method").is_some() {
            let _ = self.decline_server_request(msg);
            return None;
        }
        let method = msg.get("method").and_then(Value::as_str)?;
        let params = &msg["params"];
        match method {
            "item/agentMessage/delta" => {
                if params["threadId"].as_str() == Some(self.thread_id.as_str())
                    && turn_id.is_none_or(|id| params["turnId"].as_str() == Some(id))
                    && let Some(delta) = params["delta"].as_str()
                    && delta_buf.len().saturating_add(delta.len()) <= MAX_CHAT_REPLY_BYTES * 2
                {
                    delta_buf.push_str(delta);
                }
                None
            }
            "item/completed" => {
                if params["threadId"].as_str() == Some(self.thread_id.as_str())
                    && turn_id.is_none_or(|id| params["turnId"].as_str() == Some(id))
                    && params["item"]["type"].as_str() == Some("agentMessage")
                    && let Some(text) = params["item"]["text"].as_str()
                {
                    *completed_item_text = Some(text.to_owned());
                }
                None
            }
            "turn/completed" => {
                if params["threadId"].as_str() != Some(self.thread_id.as_str()) {
                    return None;
                }
                if let Some(id) = turn_id
                    && params["turn"]["id"].as_str() != Some(id)
                {
                    return None;
                }
                let status = params["turn"]["status"].as_str().unwrap_or("failed");
                Some(match status {
                    "completed" => {
                        let text = completed_item_text
                            .take()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| std::mem::take(delta_buf));
                        Ok(text)
                    }
                    "interrupted" => Err(ChatError::Cancelled),
                    _ => Err(map_turn_error(&params["turn"]["error"])),
                })
            }
            _ => None,
        }
    }

    fn decline_server_request(&mut self, msg: &Value) -> Result<(), ChatError> {
        let Some(id) = msg.get("id") else {
            return Ok(());
        };
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let response = match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({ "jsonrpc": "2.0", "id": id, "result": { "decision": "decline" } })
            }
            "execCommandApproval" | "applyPatchApproval" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "decision": {
                        "denied": {
                            "rejection": "CyberSpine dialogue does not execute actions without approval"
                        }
                    }
                }
            }),
            "item/permissions/requestApproval" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "permissions": {}, "scope": "turn" }
            }),
            "item/tool/call" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "success": false,
                    "errorMessage": "Tools are disabled in CyberSpine dialogue."
                }
            }),
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "Server requests are disabled in dialogue mode" }
            }),
        };
        self.send_json(&response)
    }

    fn abort_turn(&mut self, turn_id: Option<&str>) {
        if let Some(turn_id) = turn_id {
            let id = self.alloc_id();
            let _ = self.send_json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "turn/interrupt",
                "params": {
                    "threadId": self.thread_id,
                    "turnId": turn_id,
                }
            }));
        }
        // Mark unhealthy so the next turn starts a clean thread rather than consuming stale events.
        self.healthy = false;
    }
}

impl Drop for CodexSession {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
    }
}

fn map_rpc_error(error: &Value) -> ChatError {
    let message = error["message"].as_str().unwrap_or("");
    if message.contains("auth") || message.contains("Unauthorized") || message.contains("401") {
        ChatError::InvalidCredential
    } else {
        ChatError::Unavailable
    }
}

fn map_turn_error(error: &Value) -> ChatError {
    let info = &error["codexErrorInfo"];
    if info.is_string() {
        match info.as_str().unwrap_or("") {
            "Unauthorized" => return ChatError::InvalidCredential,
            "HttpConnectionFailed" => return ChatError::Offline,
            _ => {}
        }
    }
    if info.is_object() && info.get("httpConnectionFailed").is_some() {
        return ChatError::Offline;
    }
    ChatError::Unavailable
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn persistent_codex_session_reuses_thread_and_declines_approvals() {
        let script = r#"
import sys, json
thread_id = "thread-fixture-1"
turn_n = 0
for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({"id": msg["id"], "result": {"userAgent": "mock", "codexHome": "/tmp", "platformFamily": "unix", "platformOs": "linux"}}), flush=True)
    elif m == "thread/start":
        assert msg["params"]["approvalPolicy"] == "untrusted"
        assert msg["params"]["sandbox"] == "read-only"
        print(json.dumps({"method": "configWarning", "params": {"summary": "ok"}}), flush=True)
        print(json.dumps({"id": msg["id"], "result": {"thread": {"id": thread_id}, "approvalPolicy": "untrusted", "approvalsReviewer": "user", "cwd": "/tmp", "model": "gpt", "modelProvider": "openai", "sandbox": "read-only"}}), flush=True)
    elif m == "turn/start":
        assert msg["params"]["threadId"] == thread_id
        turn_n += 1
        tid = f"turn-{turn_n}"
        print(json.dumps({"id": msg["id"], "result": {"turn": {"id": tid, "items": [], "status": "inProgress"}}}), flush=True)
        if turn_n == 1:
            # Simulate an unapproved command request and require the client to decline it.
            print(json.dumps({"id": 99, "method": "item/commandExecution/requestApproval", "params": {"threadId": thread_id, "turnId": tid, "itemId": "cmd1"}}), flush=True)
            resp = json.loads(sys.stdin.readline())
            assert resp["id"] == 99 and resp["result"]["decision"] == "decline", resp
        text = msg["params"]["input"][0]["text"]
        reply = f"第{turn_n}轮回应：{text}"
        print(json.dumps({"method": "item/agentMessage/delta", "params": {"threadId": thread_id, "turnId": tid, "itemId": "m1", "delta": reply}}), flush=True)
        print(json.dumps({"method": "item/completed", "params": {"threadId": thread_id, "turnId": tid, "completedAtMs": 1, "item": {"id": "m1", "type": "agentMessage", "text": reply}}}), flush=True)
        print(json.dumps({"method": "turn/completed", "params": {"threadId": thread_id, "turn": {"id": tid, "items": [], "status": "completed"}}}), flush=True)
"#;
        let mut cmd = Command::new("python3");
        cmd.arg("-c")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let cancel = Cancellation::default();
        let mut session = CodexSession::start_with_command(
            cmd,
            "你是 CyberSpine。",
            None,
            Duration::from_secs(5),
            &cancel,
        )
        .unwrap();
        assert!(session.is_healthy());
        assert_eq!(session.thread_id(), "thread-fixture-1");

        let r1 = session
            .ask_turn("第一句", Duration::from_secs(5), &cancel, || {})
            .unwrap();
        assert_eq!(r1, "第1轮回应：第一句");
        let r2 = session
            .ask_turn("第二句", Duration::from_secs(5), &cancel, || {})
            .unwrap();
        assert_eq!(r2, "第2轮回应：第二句");
        assert!(session.is_healthy());
    }
}
