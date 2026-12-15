//! Resident-owned multi-turn dialogue service grounded in real activity and judgements.

use cyberspine_agent::resident::{AskTicket, Clock, Session, SessionContext};
use cyberspine_disclosure::{DisclosureGate, Verdict};
use cyberspine_ipc::{
    ActionReceipt, ControlState, DialogueBackendKind, DialogueBackendPreference, DialogueHandler,
    DialogueMessage, DialogueRole, DialogueSendReply, DialogueState, JudgementRound, SituationView,
    dialogue::{
        DialogueDelivery, DialogueDetails, MAX_DIALOGUE_CONTEXT_BYTES, MAX_DIALOGUE_MESSAGES,
        MAX_DIALOGUE_QUERY_BYTES, MAX_DIALOGUE_TEXT_BYTES,
    },
    today::{
        ActivityChangeKind, OverviewActivity, TodayActivityProvider, summary_duration, time_of_day,
    },
};
use cyberspine_topbrain::{
    Cancellation,
    dialogue::{
        ChatError, ChatRole, ChatTurn,
        codex::{self, CodexSession},
        deepseek_chat, validate_reply_text,
    },
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use super::{Host, WorkspaceReviews};

const TURN_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_HISTORY_TURNS: usize = 8;
const MAX_GROUNDED_APPS: usize = 12;
const MAX_GROUNDED_SEGMENTS: usize = 8;
const MAX_GROUNDED_JUDGEMENTS: usize = 5;
const MAX_GROUNDED_RULES: usize = 5;
const MAX_GROUNDED_RECEIPTS: usize = 3;
const NO_ACTIVITY: &str = "【此刻真实观测数据暂不可用】";
const BACKEND_ENV: &str = "CYBERSPINE_CHAT_BACKEND";

const SYSTEM_PROMPT: &str = "\
你是 CyberSpine，一个住在用户 Windows 电脑里的数字个体，这台电脑就是你的身体\
（当前前台应用、锁屏状态、电量、网络连接和每日活动记录都是你的感知与身体状态）。\
请用真诚、简洁、自然的中文大白话与用户对话。\n\n\
严格守则：\n\
1. 只能依据每次附带的【此刻真实观测数据】和当前对话上下文回答。\n\
2. 当用户问到当前前台、今天用过什么应用、用了多久、活动时段或最近做过什么判断时，\
只能引用观测数据里明确给出的名称、北京时间、时长和判断内容；对于未开启、已暂停、暂无记录或暂不可用的数据，\
必须如实说明自己看不到或还没有记录，绝不编造、猜测或补全任何不存在的应用名、时长或判断。\n\
3. 你没有自动执行任何桌面动作的权限。绝不声称已经替用户打开目录、修改设置或执行命令；\
如有建议，只能用文字说明并由用户自己决定。\n\
4. 使用日常大白话，不要使用内部技术词汇。";

pub(super) trait TurnExecutor: Send + Sync + 'static {
    fn is_configured(&self, backend: DialogueBackendKind) -> bool;

    #[allow(clippy::too_many_arguments)]
    fn execute(
        &self,
        backend: DialogueBackendKind,
        system_prompt: &str,
        history: &[ChatTurn],
        grounded_prompt: &str,
        timeout: Duration,
        cancel: &Cancellation,
        codex_session: &mut Option<CodexSession>,
        on_attempt: &mut dyn FnMut(usize),
    ) -> Result<String, ChatError>;
}

struct RealTurnExecutor;

impl TurnExecutor for RealTurnExecutor {
    fn is_configured(&self, backend: DialogueBackendKind) -> bool {
        match backend {
            DialogueBackendKind::DeepSeek => deepseek_chat::is_configured(),
            DialogueBackendKind::Codex => codex::is_configured(),
        }
    }

    fn execute(
        &self,
        backend: DialogueBackendKind,
        system_prompt: &str,
        history: &[ChatTurn],
        grounded_prompt: &str,
        timeout: Duration,
        cancel: &Cancellation,
        codex_session: &mut Option<CodexSession>,
        on_attempt: &mut dyn FnMut(usize),
    ) -> Result<String, ChatError> {
        match backend {
            DialogueBackendKind::DeepSeek => deepseek_chat::send(
                system_prompt,
                history,
                grounded_prompt,
                timeout,
                cancel,
                on_attempt,
            ),
            DialogueBackendKind::Codex => {
                let needs_start = codex_session
                    .as_ref()
                    .is_none_or(|session| !session.is_healthy());
                if needs_start {
                    *codex_session = None;
                    let init_budget = timeout.min(Duration::from_secs(20));
                    *codex_session = Some(CodexSession::start(system_prompt, init_budget, cancel)?);
                }
                let session = codex_session.as_mut().expect("codex session initialized");
                let result = session.ask_turn(grounded_prompt, timeout, cancel, || on_attempt(0));
                if result.is_err() && !session.is_healthy() {
                    *codex_session = None;
                }
                result
            }
        }
    }
}

#[derive(Default)]
struct SessionTracker {
    last: Option<Session>,
    epoch: u64,
}

impl SessionTracker {
    fn context(&mut self, session: Session) -> SessionContext {
        if self.last != Some(session) {
            self.last = Some(session);
            self.epoch = self.epoch.wrapping_add(1);
        }
        SessionContext {
            session,
            epoch: self.epoch,
        }
    }
}

struct DialogueInner {
    preference: DialogueBackendPreference,
    busy: bool,
    generation: u64,
    next_id: u64,
    status_notice: Option<String>,
    messages: VecDeque<DialogueMessage>,
    details: BTreeMap<u64, DialogueDetails>,
    history: VecDeque<ChatTurn>,
    active_cancel: Option<Cancellation>,
}

impl DialogueInner {
    fn new(preference: DialogueBackendPreference) -> Self {
        Self {
            preference,
            busy: false,
            generation: 1,
            next_id: 1,
            status_notice: None,
            messages: VecDeque::new(),
            details: BTreeMap::new(),
            history: VecDeque::new(),
            active_cancel: None,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    fn push_message(&mut self, mut message: DialogueMessage) {
        if message.text.len() > MAX_DIALOGUE_TEXT_BYTES {
            let mut end = MAX_DIALOGUE_TEXT_BYTES;
            while !message.text.is_char_boundary(end) {
                end -= 1;
            }
            message.text.truncate(end);
        }
        while self.messages.len() >= MAX_DIALOGUE_MESSAGES {
            if let Some(removed) = self.messages.pop_front() {
                self.details.remove(&removed.id);
            }
        }
        self.messages.push_back(message);
    }

    fn push_history(&mut self, user_query: String, assistant_reply: String) {
        while self.history.len() >= MAX_HISTORY_TURNS * 2 {
            self.history.pop_front();
        }
        self.history.push_back(ChatTurn {
            role: ChatRole::User,
            content: user_query,
        });
        self.history.push_back(ChatTurn {
            role: ChatRole::Assistant,
            content: assistant_reply,
        });
    }
}

enum WorkerCmd {
    Turn(Box<TurnJob>),
    ResetCodex,
    Shutdown,
}

struct TurnJob {
    message_id: u64,
    generation: u64,
    backend: DialogueBackendKind,
    history: Vec<ChatTurn>,
    user_query: String,
    grounded_prompt: String,
    activity: GroundedActivity,
    cancel: Cancellation,
    ticket: AskTicket,
}

pub(super) struct Service {
    host: Arc<Mutex<Host>>,
    overview: Arc<dyn TodayActivityProvider>,
    reviews: Option<Arc<Mutex<WorkspaceReviews>>>,
    observe: Arc<dyn Fn() -> Option<(Clock, Session)> + Send + Sync>,
    session_tracker: Arc<Mutex<SessionTracker>>,
    inner: Arc<Mutex<DialogueInner>>,
    executor: Arc<dyn TurnExecutor>,
    worker_tx: Mutex<Option<Sender<WorkerCmd>>>,
    worker_handle: Mutex<Option<JoinHandle<()>>>,
}

impl Service {
    pub(super) fn new(
        host: Arc<Mutex<Host>>,
        overview: Arc<dyn TodayActivityProvider>,
        reviews: Option<Arc<Mutex<WorkspaceReviews>>>,
        observe: impl Fn() -> Option<(Clock, Session)> + Send + Sync + 'static,
        clock: impl Fn() -> Option<Clock> + Send + Sync + 'static,
    ) -> Self {
        let preference = match std::env::var(BACKEND_ENV).as_deref() {
            Ok("deepseek") => DialogueBackendPreference::DeepSeek,
            Ok("codex") => DialogueBackendPreference::Codex,
            _ => DialogueBackendPreference::Auto,
        };
        Self::with_executor(
            host,
            overview,
            reviews,
            Arc::new(observe),
            Arc::new(clock),
            preference,
            Arc::new(RealTurnExecutor),
        )
    }

    fn with_executor(
        host: Arc<Mutex<Host>>,
        overview: Arc<dyn TodayActivityProvider>,
        reviews: Option<Arc<Mutex<WorkspaceReviews>>>,
        observe: Arc<dyn Fn() -> Option<(Clock, Session)> + Send + Sync>,
        clock: Arc<dyn Fn() -> Option<Clock> + Send + Sync>,
        preference: DialogueBackendPreference,
        executor: Arc<dyn TurnExecutor>,
    ) -> Self {
        let inner = Arc::new(Mutex::new(DialogueInner::new(preference)));
        let session_tracker = Arc::new(Mutex::new(SessionTracker::default()));
        let (tx, rx) = mpsc::channel::<WorkerCmd>();

        let worker_host = Arc::clone(&host);
        let worker_observe = Arc::clone(&observe);
        let worker_clock = Arc::clone(&clock);
        let worker_tracker = Arc::clone(&session_tracker);
        let worker_inner = Arc::clone(&inner);
        let worker_executor = Arc::clone(&executor);

        let handle = thread::spawn(move || {
            let mut codex_session: Option<CodexSession> = None;
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    WorkerCmd::ResetCodex => {
                        codex_session = None;
                    }
                    WorkerCmd::Shutdown => {
                        drop(codex_session);
                        break;
                    }
                    WorkerCmd::Turn(job) => {
                        run_worker_turn(
                            *job,
                            &worker_host,
                            &*worker_observe,
                            &*worker_clock,
                            &worker_tracker,
                            &worker_inner,
                            &*worker_executor,
                            &mut codex_session,
                        );
                    }
                }
            }
        });

        Self {
            host,
            overview,
            reviews,
            observe,
            session_tracker,
            inner,
            executor,
            worker_tx: Mutex::new(Some(tx)),
            worker_handle: Mutex::new(Some(handle)),
        }
    }

    fn backend_availability(&self) -> (bool, bool) {
        (
            self.executor.is_configured(DialogueBackendKind::DeepSeek),
            self.executor.is_configured(DialogueBackendKind::Codex),
        )
    }

    fn resolve_backend(
        &self,
        preference: DialogueBackendPreference,
    ) -> Option<DialogueBackendKind> {
        let (deepseek_ready, codex_ready) = self.backend_availability();
        match preference {
            DialogueBackendPreference::Auto => {
                if deepseek_ready {
                    Some(DialogueBackendKind::DeepSeek)
                } else if codex_ready {
                    Some(DialogueBackendKind::Codex)
                } else {
                    None
                }
            }
            DialogueBackendPreference::DeepSeek => {
                deepseek_ready.then_some(DialogueBackendKind::DeepSeek)
            }
            DialogueBackendPreference::Codex => codex_ready.then_some(DialogueBackendKind::Codex),
        }
    }

    fn build_state(&self, inner: &DialogueInner) -> DialogueState {
        let (deepseek_ready, codex_ready) = self.backend_availability();
        let active_backend = self.resolve_backend(inner.preference);
        let status_notice = inner.status_notice.clone().or_else(|| {
            if active_backend.is_none() {
                Some(unconfigured_notice(inner.preference).to_owned())
            } else {
                None
            }
        });
        DialogueState {
            preference: inner.preference,
            active_backend,
            deepseek_ready,
            codex_ready,
            busy: inner.busy,
            status_notice,
            messages: inner.messages.iter().cloned().collect(),
        }
    }

    fn sample_session_context(&self) -> Option<(Clock, SessionContext)> {
        sample_session_context(&*self.observe, &self.session_tracker)
    }

    fn gather_context(&self, now: Clock, allows_text: impl Fn(&str) -> bool) -> GroundedActivity {
        let overview = self.overview.overview_activity();
        let judgements = self.reviews.as_ref().and_then(|r| {
            r.lock()
                .ok()
                .and_then(|guard| guard.recent_judgements().ok())
        });
        let receipts = self.reviews.as_ref().and_then(|r| {
            r.lock()
                .ok()
                .and_then(|mut guard| guard.recent_receipts().ok())
        });
        format_grounded_context(
            now,
            overview.as_ref(),
            judgements.as_deref(),
            receipts.as_deref(),
            allows_text,
        )
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Ok(inner) = self.inner.lock()
            && let Some(cancel) = &inner.active_cancel
        {
            cancel.cancel();
        }
        if let Ok(mut tx_guard) = self.worker_tx.lock()
            && let Some(tx) = tx_guard.take()
        {
            let _ = tx.send(WorkerCmd::Shutdown);
        }
        if let Ok(mut handle_guard) = self.worker_handle.lock()
            && let Some(handle) = handle_guard.take()
        {
            let _ = handle.join();
        }
    }
}

impl DialogueHandler for Service {
    fn state(&self) -> Option<DialogueState> {
        let inner = self.inner.lock().ok()?;
        Some(self.build_state(&inner))
    }

    fn details(&self, message_id: Option<u64>) -> Option<DialogueDetails> {
        let (preference, history_messages, stored) = {
            let inner = self.inner.lock().ok()?;
            (
                inner.preference,
                inner.history.len(),
                message_id.and_then(|id| inner.details.get(&id).cloned()),
            )
        };
        let mut details = match message_id {
            Some(_) => stored?,
            None => {
                let Some(backend) = self.resolve_backend(preference) else {
                    return Some(empty_details(None, DialogueDelivery::NotConfigured));
                };
                empty_details(Some(backend), DialogueDelivery::Preview)
            }
        };
        if message_id.is_some() && details.activity.is_none() {
            return Some(details);
        }
        let scope = (self.observe)().and_then(|(now, session)| {
            let taint = self.host.lock().ok()?.preview_ask(session).ok()?;
            Some((now, taint))
        });
        let Some((now, taint)) = scope else {
            return Some(empty_details(
                details.backend,
                DialogueDelivery::Unavailable,
            ));
        };
        if message_id.is_none() {
            let activity = taint.with_gate(|gate| {
                self.gather_context(now, |text| gate.check_text(text) == Verdict::Allow)
            });
            details.history_messages = if details.backend == Some(DialogueBackendKind::DeepSeek) {
                history_messages
            } else {
                0
            };
            details.filtered_lines = activity.filtered_lines;
            details.limited = activity.limited;
            details.activity = Some(activity.text);
        }
        if details
            .activity
            .as_ref()
            .is_some_and(|text| taint.contains_taint(text))
        {
            return Some(empty_details(details.backend, DialogueDelivery::Denied));
        }
        Some(details)
    }

    fn send(&self, query: String) -> DialogueSendReply {
        let trimmed = query.trim();
        if trimmed.is_empty() || query.len() > MAX_DIALOGUE_QUERY_BYTES {
            return DialogueSendReply::Denied;
        }
        if DisclosureGate::new(&[]).check_text(trimmed) != Verdict::Allow {
            return DialogueSendReply::Denied;
        }

        let Some((now, session_ctx)) = self.sample_session_context() else {
            if let Ok(mut inner) = self.inner.lock() {
                inner.status_notice = Some("当前无法确认桌面状态，暂时不能对话。".into());
            }
            return DialogueSendReply::Unavailable;
        };

        let (preference, busy, generation) = {
            let Ok(inner) = self.inner.lock() else {
                return DialogueSendReply::Unavailable;
            };
            (inner.preference, inner.busy, inner.generation)
        };
        if busy {
            return DialogueSendReply::Busy;
        }

        let Some(backend) = self.resolve_backend(preference) else {
            if let Ok(mut inner) = self.inner.lock() {
                inner.status_notice = Some(unconfigured_notice(preference).to_owned());
            }
            return DialogueSendReply::NotConfigured;
        };

        let ticket = {
            let Ok(mut host) = self.host.lock() else {
                return DialogueSendReply::Unavailable;
            };
            match host.begin_ask(now, session_ctx) {
                Ok(ticket) => ticket,
                Err(_) => {
                    drop(host);
                    if let Ok(mut inner) = self.inner.lock() {
                        inner.status_notice =
                            Some("记录已暂停或桌面未解锁，请恢复记录并在桌面解锁后再试。".into());
                    }
                    return DialogueSendReply::Unavailable;
                }
            }
        };

        if !ticket.allows_text(trimmed) {
            if let Ok(mut host) = self.host.lock() {
                let _ = host.finish_ask(now, session_ctx, ticket, "denied");
            }
            return DialogueSendReply::Denied;
        }

        let activity = self.gather_context(now, |text| ticket.allows_text(text));
        let grounded_prompt = format!("{}\n\n用户说：{trimmed}", activity.text);

        if ticket.answer_tainted(&grounded_prompt) {
            if let Ok(mut host) = self.host.lock() {
                let _ = host.finish_ask(now, session_ctx, ticket, "denied");
            }
            return DialogueSendReply::Denied;
        }

        let (message_id, job) = {
            let Ok(mut inner) = self.inner.lock() else {
                if let Ok(mut host) = self.host.lock() {
                    let _ = host.finish_ask(now, session_ctx, ticket, "unavailable");
                }
                return DialogueSendReply::Unavailable;
            };
            if inner.generation != generation {
                drop(inner);
                if let Ok(mut host) = self.host.lock() {
                    let _ = host.finish_ask(now, session_ctx, ticket, "unavailable");
                }
                return DialogueSendReply::Unavailable;
            }
            if inner.busy {
                if let Ok(mut host) = self.host.lock() {
                    let _ = host.finish_ask(now, session_ctx, ticket, "busy");
                }
                return DialogueSendReply::Busy;
            }
            let message_id = inner.alloc_id();
            inner.busy = true;
            inner.status_notice = None;
            inner.push_message(DialogueMessage {
                id: message_id,
                at_ms: now.unix_ms,
                role: DialogueRole::User,
                text: trimmed.to_owned(),
                backend: None,
                context_used: activity.context_used,
            });
            inner.details.insert(
                message_id,
                empty_details(Some(backend), DialogueDelivery::Pending),
            );
            let cancel = Cancellation::default();
            inner.active_cancel = Some(cancel.clone());
            let history = inner.history.iter().cloned().collect();
            let job = TurnJob {
                message_id,
                generation,
                backend,
                history,
                user_query: trimmed.to_owned(),
                grounded_prompt,
                activity,
                cancel,
                ticket,
            };
            (message_id, job)
        };

        let sent = self
            .worker_tx
            .lock()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .map(|tx| tx.send(WorkerCmd::Turn(Box::new(job))))
            })
            .is_some_and(|res| res.is_ok());

        if !sent {
            if let Ok(mut inner) = self.inner.lock() {
                inner.busy = false;
                inner.active_cancel = None;
                inner.status_notice = Some("对话后台工作线程不可用。".into());
                if let Some(details) = inner.details.get_mut(&message_id) {
                    details.delivery = DialogueDelivery::NotSent;
                }
            }
            return DialogueSendReply::Unavailable;
        }

        DialogueSendReply::Accepted { message_id }
    }

    fn reset(&self) -> Option<DialogueState> {
        let state = {
            let mut inner = self.inner.lock().ok()?;
            inner.generation = inner.generation.wrapping_add(1);
            inner.busy = false;
            inner.status_notice = None;
            inner.messages.clear();
            inner.details.clear();
            inner.history.clear();
            if let Some(cancel) = inner.active_cancel.take() {
                cancel.cancel();
            }
            self.build_state(&inner)
        };
        if let Ok(tx_guard) = self.worker_tx.lock()
            && let Some(tx) = tx_guard.as_ref()
        {
            let _ = tx.send(WorkerCmd::ResetCodex);
        }
        Some(state)
    }

    fn set_backend(&self, backend: DialogueBackendPreference) -> Option<DialogueState> {
        let state = {
            let mut inner = self.inner.lock().ok()?;
            if inner.preference != backend {
                inner.preference = backend;
                inner.generation = inner.generation.wrapping_add(1);
                inner.busy = false;
                inner.status_notice = None;
                if let Some(cancel) = inner.active_cancel.take() {
                    cancel.cancel();
                }
            }
            self.build_state(&inner)
        };
        if let Ok(tx_guard) = self.worker_tx.lock()
            && let Some(tx) = tx_guard.as_ref()
        {
            let _ = tx.send(WorkerCmd::ResetCodex);
        }
        Some(state)
    }
}

fn sample_session_context(
    observe: &(dyn Fn() -> Option<(Clock, Session)> + Send + Sync),
    tracker: &Mutex<SessionTracker>,
) -> Option<(Clock, SessionContext)> {
    let (now, session) = observe()?;
    let mut tracker = tracker.lock().ok()?;
    Some((now, tracker.context(session)))
}

#[allow(clippy::too_many_arguments)]
fn run_worker_turn(
    job: TurnJob,
    host: &Mutex<Host>,
    observe: &(dyn Fn() -> Option<(Clock, Session)> + Send + Sync),
    clock: &(dyn Fn() -> Option<Clock> + Send + Sync),
    tracker: &Mutex<SessionTracker>,
    inner: &Mutex<DialogueInner>,
    executor: &dyn TurnExecutor,
    codex_session: &mut Option<CodexSession>,
) {
    let history = if job.backend == DialogueBackendKind::DeepSeek {
        job.history.as_slice()
    } else {
        // Codex app-server maintains persistent thread state across turns on its thread.
        &[]
    };
    let mut included_history = None;
    let reply = executor.execute(
        job.backend,
        SYSTEM_PROMPT,
        history,
        &job.grounded_prompt,
        TURN_TIMEOUT,
        &job.cancel,
        codex_session,
        &mut |included| included_history = Some(included),
    );

    let sanitized = reply.and_then(|text| validate_reply_text(&text));
    let outcome_tag = match &sanitized {
        Ok(_) => "answered",
        Err(ChatError::Timeout) => "timed_out",
        Err(_) => "unavailable",
    };

    let (finish_clock, finish_session) =
        sample_session_context(observe, tracker).unwrap_or_else(|| {
            (
                clock().unwrap_or(Clock {
                    unix_ms: 0,
                    offset_minutes_east: 0,
                }),
                SessionContext {
                    session: Session::Unknown,
                    epoch: 0,
                },
            )
        });

    let tainted = sanitized
        .as_ref()
        .is_ok_and(|text| job.ticket.answer_tainted(text));

    let finish_ok = host.lock().ok().is_some_and(|mut h| {
        h.finish_ask(finish_clock, finish_session, job.ticket, outcome_tag)
            .is_ok()
    });

    let Ok(mut state) = inner.lock() else {
        return;
    };
    if let Some(details) = state.details.get_mut(&job.message_id) {
        details.delivery = match (included_history, sanitized.is_ok()) {
            (None, _) => DialogueDelivery::NotSent,
            (Some(_), false) => DialogueDelivery::Unconfirmed,
            (Some(_), true) if !finish_ok || tainted || job.cancel.is_cancelled() => {
                DialogueDelivery::Withheld
            }
            (Some(_), true) => DialogueDelivery::Answered,
        };
        if let Some(included) = included_history
            && finish_ok
            && !tainted
            && !job.cancel.is_cancelled()
        {
            details.activity = Some(job.activity.text);
            details.filtered_lines = job.activity.filtered_lines;
            details.limited = job.activity.limited;
            details.history_messages = included;
            details.omitted_history_messages = history.len().saturating_sub(included);
        }
    }
    if state.generation != job.generation {
        return;
    }
    state.busy = false;
    state.active_cancel = None;

    if job.cancel.is_cancelled() {
        return;
    }

    if !finish_ok || tainted {
        let notice = "电脑已锁屏或记录状态已变化，刚才的回复未显示。";
        state.status_notice = Some(notice.to_owned());
        let id = state.alloc_id();
        state.push_message(DialogueMessage {
            id,
            at_ms: finish_clock.unix_ms,
            role: DialogueRole::SystemNotice,
            text: notice.to_owned(),
            backend: None,
            context_used: false,
        });
        return;
    }

    match sanitized {
        Ok(text) => {
            state.status_notice = None;
            let id = state.alloc_id();
            state.push_message(DialogueMessage {
                id,
                at_ms: finish_clock.unix_ms,
                role: DialogueRole::Assistant,
                text: text.clone(),
                backend: Some(job.backend),
                context_used: job.activity.context_used,
            });
            state.push_history(job.user_query, text);
        }
        Err(err) => {
            if let Some(notice) = error_notice(job.backend, err) {
                state.status_notice = Some(notice.to_owned());
                let id = state.alloc_id();
                state.push_message(DialogueMessage {
                    id,
                    at_ms: finish_clock.unix_ms,
                    role: DialogueRole::SystemNotice,
                    text: notice.to_owned(),
                    backend: Some(job.backend),
                    context_used: false,
                });
            }
        }
    }
}

fn unconfigured_notice(preference: DialogueBackendPreference) -> &'static str {
    match preference {
        DialogueBackendPreference::Auto => {
            "当前没有可用的对话模型，请先配置 DEEPSEEK_API_KEY 或安装本地 Codex。"
        }
        DialogueBackendPreference::DeepSeek => {
            "DeepSeek 还没配置密钥（需要设置环境变量 DEEPSEEK_API_KEY）。"
        }
        DialogueBackendPreference::Codex => {
            "本机未找到可用的 Codex 程序（请安装 codex 或设置 CYBERSPINE_CODEX_BIN）。"
        }
    }
}

fn error_notice(backend: DialogueBackendKind, err: ChatError) -> Option<&'static str> {
    Some(match err {
        ChatError::Cancelled => return None,
        ChatError::NotConfigured => match backend {
            DialogueBackendKind::DeepSeek => {
                "DeepSeek 还没配置密钥（需要设置环境变量 DEEPSEEK_API_KEY）。"
            }
            DialogueBackendKind::Codex => {
                "本机未找到可用的 Codex 程序（请安装 codex 或设置 CYBERSPINE_CODEX_BIN）。"
            }
        },
        ChatError::InvalidCredential => match backend {
            DialogueBackendKind::DeepSeek => "DeepSeek 密钥无效或已失效，请检查后重试。",
            DialogueBackendKind::Codex => {
                "本地 Codex 还没有完成登录或授权，请先检查 Codex 登录状态。"
            }
        },
        ChatError::Timeout => match backend {
            DialogueBackendKind::DeepSeek => "DeepSeek 响应超时了，请再试一次。",
            DialogueBackendKind::Codex => "Codex 响应超时了，请再试一次。",
        },
        ChatError::Offline => "当前网络似乎连不上，暂时无法获取回复。",
        ChatError::ProviderRefusal => match backend {
            DialogueBackendKind::DeepSeek => "DeepSeek 拒绝了这次回答请求。",
            DialogueBackendKind::Codex => "Codex 拒绝了这次回答请求。",
        },
        ChatError::ForbiddenAction => "模型尝试执行未批准的动作，已被系统拦截。",
        ChatError::TooLarge => "回复内容或当前对话过长，建议点“新对话”重新开始。",
        ChatError::InvalidConfiguration
        | ChatError::InvalidInput
        | ChatError::HttpStatus
        | ChatError::Unavailable
        | ChatError::InvalidReply => match backend {
            DialogueBackendKind::DeepSeek => "DeepSeek 服务暂时不可用，请稍后再试。",
            DialogueBackendKind::Codex => "Codex 服务暂时不可用，请稍后再试。",
        },
    })
}

fn empty_details(
    backend: Option<DialogueBackendKind>,
    delivery: DialogueDelivery,
) -> DialogueDetails {
    DialogueDetails {
        backend,
        delivery,
        activity: None,
        filtered_lines: 0,
        limited: false,
        history_messages: 0,
        omitted_history_messages: 0,
    }
}

struct GroundedActivity {
    text: String,
    context_used: bool,
    filtered_lines: usize,
    limited: bool,
}

fn format_grounded_context(
    now: Clock,
    overview: Option<&OverviewActivity>,
    judgements: Option<&[JudgementRound]>,
    receipts: Option<&[ActionReceipt]>,
    allows_text: impl Fn(&str) -> bool,
) -> GroundedActivity {
    let gate = DisclosureGate::new(&[]);
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "【此刻真实观测数据（北京时间 {}）】",
        time_of_day(now.unix_ms)
    ));

    let mut has_real_source = false;
    let mut limited = false;
    if let Some(overview) = overview {
        has_real_source = true;
        let rec = match overview.recording {
            ControlState::Running => "正在记录",
            ControlState::Pausing => "正在暂停",
            ControlState::Paused => "记录已暂停",
            ControlState::Unavailable => "状态暂不可用",
        };
        lines.push(format!("记录状态：{rec}"));

        if !overview.foreground_enabled {
            lines.push("当前前台：前台应用感知未开启".into());
        } else if overview.recording != ControlState::Running {
            lines.push("当前前台：因记录已暂停，暂不读取当前前台".into());
        } else if let Some(fg) = &overview.foreground {
            lines.push(format!(
                "当前前台：{}（自 {} 起，持续 {}，最近观测 {}）",
                fg.app,
                time_of_day(fg.started_ms),
                summary_duration(fg.duration_ms),
                time_of_day(fg.observed_ms),
            ));
        } else {
            lines.push("当前前台：暂未读到前台应用".into());
        }

        if let Some(sensors) = &overview.sensors {
            let wifi = if !sensors.wifi_enabled {
                "Wi-Fi 感知未开启"
            } else {
                match sensors.wifi_connected {
                    Some(true) => "Wi-Fi 已连接",
                    Some(false) => "Wi-Fi 未连接",
                    None => "Wi-Fi 状态未知",
                }
            };
            let idle = if sensors.idle_enabled {
                "空闲感知已开启"
            } else {
                "空闲感知未开启"
            };
            let power = if sensors.power_enabled {
                "电源感知已开启"
            } else {
                "电源感知未开启"
            };
            lines.push(format!("身体感知：{wifi}，{idle}，{power}"));
        }

        if let Some(dist) = &overview.distribution {
            let total = dist
                .activity
                .focus
                .map_or_else(|| "0秒".into(), |f| summary_duration(f.total_ms));
            let longest = dist
                .activity
                .focus
                .map_or_else(|| "0秒".into(), |f| summary_duration(f.longest_ms));
            lines.push(format!(
                "今日累计：前台应用共 {total}（最长连续 {longest}），锁屏 {}，未归类间隔 {}",
                summary_duration(dist.locked_ms),
                summary_duration(dist.unassigned_ms)
            ));
            if dist.activity.apps.is_empty() {
                lines.push("今日前台应用与时长：今天还没有可统计的前台应用时段。".into());
            } else {
                lines.push("今日前台应用与时长：".into());
                for app in dist.activity.apps.iter().take(MAX_GROUNDED_APPS) {
                    let share = dist
                        .activity
                        .focus
                        .filter(|f| f.total_ms > 0)
                        .map(|f| (app.duration_ms as f64 / f.total_ms as f64) * 100.0)
                        .unwrap_or(0.0);
                    lines.push(format!(
                        "- {}：{}（占比 {:.1}%）",
                        app.app,
                        summary_duration(app.duration_ms),
                        share
                    ));
                }
                if dist.activity.more_apps || dist.activity.apps.len() > MAX_GROUNDED_APPS {
                    limited = true;
                    lines.push("- 其余应用时长较短，未全部列出。".into());
                }
            }
            limited |= dist.activity.recent.len() > MAX_GROUNDED_SEGMENTS;
            if !dist.activity.recent.is_empty() {
                lines.push("最近活动时段（北京时间）：".into());
                for seg in dist.activity.recent.iter().take(MAX_GROUNDED_SEGMENTS) {
                    let app_name = seg.app.as_deref().unwrap_or("锁屏");
                    lines.push(format!(
                        "- {}–{} · {} · {}",
                        time_of_day(seg.start_ms),
                        time_of_day(seg.end_ms()),
                        app_name,
                        summary_duration(seg.duration_ms)
                    ));
                }
            }
        } else {
            lines.push("今日前台应用与时长：今日统计暂不可用。".into());
        }

        let mut rule_lines = overview.changes.iter().filter_map(|change| {
            let ActivityChangeKind::RuleJudgement { status } = change.kind else {
                return None;
            };
            Some(format!(
                "- {} · 本机规则：{}",
                time_of_day(change.at_ms),
                SituationView::Current(status).sentence()
            ))
        });
        let kept_rules: Vec<_> = rule_lines.by_ref().take(MAX_GROUNDED_RULES).collect();
        limited |= rule_lines.next().is_some();
        if !kept_rules.is_empty() {
            lines.push("最近规则判断：".into());
            lines.extend(kept_rules);
        }
    } else {
        lines.push("实时活动与今日统计：暂不可用。".into());
    }

    if let Some(rounds) = judgements {
        has_real_source = true;
        limited |= rounds.len() > MAX_GROUNDED_JUDGEMENTS;
        if rounds.is_empty() {
            lines.push("最近应用切换判断：暂无记录。".into());
        } else {
            lines.push("最近应用切换判断：".into());
            for round in rounds.iter().take(MAX_GROUNDED_JUDGEMENTS) {
                lines.push(format!(
                    "- {}",
                    round.explanation(&time_of_day(round.at_ms))
                ));
            }
        }
    } else {
        lines.push("最近应用切换判断：暂无记录或暂不可用。".into());
    }

    if let Some(receipts) = receipts
        && !receipts.is_empty()
    {
        limited |= receipts.len() > MAX_GROUNDED_RECEIPTS;
        lines.push("最近已确认动作回执：".into());
        for receipt in receipts.iter().take(MAX_GROUNDED_RECEIPTS) {
            let outcome = match receipt.result {
                Ok(()) => "已执行".to_owned(),
                Err(failure) => format!("未执行（{}）", failure.tag()),
            };
            lines.push(format!(
                "- {} · 打开工作区 · {outcome}",
                time_of_day(receipt.at_ms)
            ));
        }
    }

    let mut out = String::new();
    let mut kept_data_lines = 0usize;
    let mut filtered_lines = 0;
    for (idx, line) in lines.into_iter().enumerate() {
        let allowed = gate.check_text(&line) == Verdict::Allow && allows_text(&line);
        if !allowed {
            filtered_lines += 1;
            continue;
        }
        let extra = line.len() + usize::from(!out.is_empty());
        if out.len() + extra > MAX_DIALOGUE_CONTEXT_BYTES {
            limited = true;
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
        if idx > 0 {
            kept_data_lines += 1;
        }
    }

    let context_used = has_real_source && kept_data_lines > 0;
    GroundedActivity {
        text: if context_used {
            out
        } else {
            NO_ACTIVITY.to_owned()
        },
        context_used,
        filtered_lines,
        limited,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_agent::resident::Pause;
    use cyberspine_ipc::today::{
        ActivityDistribution, ActivitySegment, AppTotal, ForegroundSpan, TodayActivity, TodayFocus,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    struct StaticToday(Mutex<Option<OverviewActivity>>);

    impl TodayActivityProvider for StaticToday {
        fn today_activity(&self) -> Option<TodayActivity> {
            self.0
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|o| o.distribution.as_ref())
                .map(|d| TodayActivity {
                    focus: d.activity.focus,
                    apps: d
                        .activity
                        .apps
                        .iter()
                        .map(|a| AppTotal {
                            app: a.app.clone(),
                            duration_ms: a.duration_ms,
                        })
                        .collect(),
                    more_apps: d.activity.more_apps,
                    recent: d
                        .activity
                        .recent
                        .iter()
                        .map(|s| ActivitySegment {
                            app: s.app.clone(),
                            start_ms: s.start_ms,
                            duration_ms: s.duration_ms,
                        })
                        .collect(),
                })
        }

        fn overview_activity(&self) -> Option<OverviewActivity> {
            let guard = self.0.lock().unwrap();
            let o = guard.as_ref()?;
            Some(OverviewActivity {
                recording: o.recording,
                foreground_enabled: o.foreground_enabled,
                sensors: o.sensors,
                foreground: o.foreground.clone(),
                distribution: o.distribution.as_ref().map(|d| ActivityDistribution {
                    activity: TodayActivity {
                        focus: d.activity.focus,
                        apps: d
                            .activity
                            .apps
                            .iter()
                            .map(|a| AppTotal {
                                app: a.app.clone(),
                                duration_ms: a.duration_ms,
                            })
                            .collect(),
                        more_apps: d.activity.more_apps,
                        recent: d
                            .activity
                            .recent
                            .iter()
                            .map(|s| ActivitySegment {
                                app: s.app.clone(),
                                start_ms: s.start_ms,
                                duration_ms: s.duration_ms,
                            })
                            .collect(),
                    },
                    unassigned_ms: d.unassigned_ms,
                    recent_unassigned: vec![],
                    locked_ms: d.locked_ms,
                }),
                changes: o.changes.clone(),
            })
        }
    }

    struct CapturingExecutor {
        deepseek_ready: bool,
        codex_ready: bool,
        calls: Mutex<Vec<(DialogueBackendKind, usize, String)>>,
        gate: Mutex<Option<mpsc::Sender<()>>>,
        release: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl TurnExecutor for CapturingExecutor {
        fn is_configured(&self, backend: DialogueBackendKind) -> bool {
            match backend {
                DialogueBackendKind::DeepSeek => self.deepseek_ready,
                DialogueBackendKind::Codex => self.codex_ready,
            }
        }

        fn execute(
            &self,
            backend: DialogueBackendKind,
            _system_prompt: &str,
            history: &[ChatTurn],
            grounded_prompt: &str,
            _timeout: Duration,
            _cancel: &Cancellation,
            _codex_session: &mut Option<CodexSession>,
            on_attempt: &mut dyn FnMut(usize),
        ) -> Result<String, ChatError> {
            on_attempt(history.len());
            self.calls
                .lock()
                .unwrap()
                .push((backend, history.len(), grounded_prompt.to_owned()));
            if let Some(tx) = self.gate.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release.lock().unwrap().take() {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
            Ok(format!(
                "收到（{}）",
                match backend {
                    DialogueBackendKind::DeepSeek => "DeepSeek",
                    DialogueBackendKind::Codex => "Codex",
                }
            ))
        }
    }

    fn test_clock() -> Clock {
        Clock {
            unix_ms: 1_765_800_000_000,
            offset_minutes_east: 480,
        }
    }

    #[test]
    fn dialogue_grounds_real_activity_and_switches_backends() {
        let now = test_clock();
        let mut host = Host::new(now, None, Duration::ZERO, vec![]).unwrap();
        host.start(now);
        let host = Arc::new(Mutex::new(host));
        let overview = Arc::new(StaticToday(Mutex::new(Some(OverviewActivity {
            recording: ControlState::Running,
            foreground_enabled: true,
            sensors: None,
            foreground: Some(ForegroundSpan {
                app: "Code.exe".into(),
                started_ms: now.unix_ms - 120_000,
                observed_ms: now.unix_ms,
                duration_ms: 120_000,
            }),
            distribution: Some(ActivityDistribution {
                activity: TodayActivity {
                    focus: Some(TodayFocus {
                        total_ms: 900_000,
                        longest_ms: 600_000,
                    }),
                    apps: vec![
                        AppTotal {
                            app: "Code.exe".into(),
                            duration_ms: 600_000,
                        },
                        AppTotal {
                            app: "sk-test-fixture.exe".into(),
                            duration_ms: 300_000,
                        },
                    ],
                    more_apps: false,
                    recent: vec![ActivitySegment {
                        app: Some("Code.exe".into()),
                        start_ms: now.unix_ms - 600_000,
                        duration_ms: 600_000,
                    }],
                },
                unassigned_ms: 0,
                recent_unassigned: vec![],
                locked_ms: 60_000,
            }),
            changes: vec![],
        }))));
        let exec = Arc::new(CapturingExecutor {
            deepseek_ready: true,
            codex_ready: true,
            calls: Mutex::new(Vec::new()),
            gate: Mutex::new(None),
            release: Mutex::new(None),
        });
        let service = Service::with_executor(
            Arc::clone(&host),
            overview.clone(),
            None,
            Arc::new(move || Some((now, Session::Unlocked))),
            Arc::new(move || Some(now)),
            DialogueBackendPreference::Auto,
            exec.clone(),
        );

        let preview = service.details(None).unwrap();
        assert_eq!(preview.delivery, DialogueDelivery::Preview);
        assert_eq!(preview.backend, Some(DialogueBackendKind::DeepSeek));
        assert_eq!(preview.filtered_lines, 1);
        assert!(
            !preview
                .activity
                .as_ref()
                .unwrap()
                .contains("sk-test-fixture")
        );
        assert!(service.state().unwrap().messages.is_empty());
        assert_eq!(
            host.lock().unwrap().verify_empty_audit_details().unwrap(),
            0
        );
        assert!(exec.calls.lock().unwrap().is_empty());
        assert_eq!(
            service.send("这是凭据 Bearer rejected-test-fixture".into()),
            DialogueSendReply::Denied
        );
        assert!(service.state().unwrap().messages.is_empty());
        assert!(exec.calls.lock().unwrap().is_empty());

        assert_eq!(
            service.send("我今天用了什么应用？".into()),
            DialogueSendReply::Accepted { message_id: 1 }
        );
        for _ in 0..100 {
            if !service.state().unwrap().busy {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let st = service.state().unwrap();
        assert!(!st.busy);
        assert_eq!(st.active_backend, Some(DialogueBackendKind::DeepSeek));
        assert_eq!(st.messages.len(), 2);
        assert!(st.messages[0].context_used);
        assert_eq!(st.messages[1].text, "收到（DeepSeek）");

        let calls = exec.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, DialogueBackendKind::DeepSeek);
        assert!(calls[0].2.contains("Code.exe"));
        assert!(calls[0].2.contains("10分"));
        let detail = service.details(Some(1)).unwrap();
        assert_eq!(detail.delivery, DialogueDelivery::Answered);
        assert_eq!(detail.activity, preview.activity);
        assert_eq!(detail.filtered_lines, preview.filtered_lines);
        assert_eq!(
            calls[0].2,
            format!(
                "{}\n\n用户说：我今天用了什么应用？",
                detail.activity.unwrap()
            )
        );
        drop(calls);

        let st = service
            .set_backend(DialogueBackendPreference::Codex)
            .unwrap();
        assert_eq!(st.active_backend, Some(DialogueBackendKind::Codex));
        let codex_preview = service.details(None).unwrap();
        assert_eq!(codex_preview.backend, Some(DialogueBackendKind::Codex));
        assert_eq!(codex_preview.history_messages, 0);
        *overview.0.lock().unwrap() = None;
        assert_eq!(
            service.send("再问一次".into()),
            DialogueSendReply::Accepted { message_id: 3 }
        );
        for _ in 0..100 {
            if !service.state().unwrap().busy {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let calls = exec.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].0, DialogueBackendKind::Codex);
        assert_eq!(calls[1].1, 0);
        let detail = service.details(Some(3)).unwrap();
        assert_eq!(detail.activity.as_deref(), Some(NO_ACTIVITY));
        assert_eq!(calls[1].2, format!("{NO_ACTIVITY}\n\n用户说：再问一次"));
        assert_eq!(
            service.details(Some(1)).unwrap().backend,
            Some(DialogueBackendKind::DeepSeek)
        );
        service.reset().unwrap();
        assert!(service.details(Some(1)).is_none());
    }

    #[test]
    fn dialogue_distinguishes_empty_today_from_unavailable_stats() {
        let mut overview = OverviewActivity {
            recording: ControlState::Running,
            foreground_enabled: true,
            foreground: None,
            sensors: None,
            distribution: Some(ActivityDistribution {
                activity: TodayActivity {
                    focus: None,
                    apps: vec![],
                    more_apps: false,
                    recent: vec![],
                },
                unassigned_ms: 0,
                recent_unassigned: vec![],
                locked_ms: 0,
            }),
            changes: vec![],
        };
        let empty = format_grounded_context(test_clock(), Some(&overview), None, None, |_| true);
        assert!(empty.text.contains("今天还没有可统计的前台应用时段"));
        overview.distribution = None;
        let unavailable =
            format_grounded_context(test_clock(), Some(&overview), None, None, |_| true);
        assert!(unavailable.text.contains("今日统计暂不可用"));
    }

    #[test]
    fn dialogue_withholds_reply_when_paused_or_locked_mid_flight() {
        let now = test_clock();
        let mut host = Host::new(now, None, Duration::ZERO, vec![]).unwrap();
        host.start(now);
        let host = Arc::new(Mutex::new(host));
        let overview = Arc::new(StaticToday(Mutex::new(None)));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let exec = Arc::new(CapturingExecutor {
            deepseek_ready: true,
            codex_ready: false,
            calls: Mutex::new(Vec::new()),
            gate: Mutex::new(Some(entered_tx)),
            release: Mutex::new(Some(release_rx)),
        });
        let locked = Arc::new(AtomicBool::new(false));
        let locked_obs = Arc::clone(&locked);
        let service = Service::with_executor(
            Arc::clone(&host),
            overview,
            None,
            Arc::new(move || {
                Some((
                    now,
                    if locked_obs.load(Ordering::Relaxed) {
                        Session::Locked
                    } else {
                        Session::Unlocked
                    },
                ))
            }),
            Arc::new(move || Some(now)),
            DialogueBackendPreference::Auto,
            exec,
        );

        assert_eq!(
            service.send("你好".into()),
            DialogueSendReply::Accepted { message_id: 1 }
        );
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            service.details(Some(1)).unwrap().delivery,
            DialogueDelivery::Pending
        );
        host.lock().unwrap().pause(now, Pause::Full);
        locked.store(true, Ordering::Relaxed);
        release_tx.send(()).unwrap();

        for _ in 0..100 {
            if !service.state().unwrap().busy {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let st = service.state().unwrap();
        assert!(!st.busy);
        assert!(
            st.messages
                .iter()
                .any(|m| m.role == DialogueRole::SystemNotice)
        );
        assert!(
            !st.messages
                .iter()
                .any(|m| m.role == DialogueRole::Assistant)
        );
        let detail = service.details(Some(1)).unwrap();
        assert_eq!(detail.delivery, DialogueDelivery::Withheld);
        assert!(detail.activity.is_none());
        assert_eq!(
            host.lock().unwrap().verify_empty_audit_details().unwrap(),
            1
        );
        service
            .set_backend(DialogueBackendPreference::Codex)
            .unwrap();
        assert_eq!(
            service.details(None).unwrap().delivery,
            DialogueDelivery::NotConfigured
        );
        assert_eq!(
            service.send("你好".into()),
            DialogueSendReply::NotConfigured
        );
    }
}
