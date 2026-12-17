//! One authenticated request per local connection. MCP context reads use an
//! AgentProvider. Ui status, focus and review reads use resident-owned projections.
use cyberspine_agent::AgentProvider;
use cyberspine_core::ContextSnapshot;
use cyberspine_mcp::{Provider, SensorStatus, shareable};
use cyberspine_sensing::screen::ScreenStatus;
use cyberspine_store::Store;
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::{
    io::{self, Read, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod admission;
pub use admission::PeerIdentity;
mod approval;
pub mod plugins;
pub use approval::{
    ActionReceipt, ApprovalCheck, ApprovalClient, ApprovalFailure, ApprovalHandler,
    ExecutionFailure, JUDGEMENT_HISTORY_LIMIT, JudgementBlock, JudgementObservations,
    JudgementOutcome, JudgementRound, JudgementSummary, LocalVerdict, MAX_ACTION_RECEIPTS,
    MAX_JUDGEMENT_ROUNDS,
};
use approval::{
    ApprovalFrame, ApprovalMethod, JUDGEMENT_HISTORY_METHOD, JUDGEMENTS_METHOD, MAX_APPROVAL_REPLY,
    MAX_JUDGEMENT_HISTORY_REPLY, MAX_JUDGEMENT_REPLY, RECEIPTS_METHOD,
};
mod workspace_resume;
pub use workspace_resume::{WorkspaceResumeHandler, WorkspaceResumeReply};
mod coarse_status;
pub use coarse_status::{
    CoarseResidentStatus, DailyCount, DailyCountsBucket, DailyCountsProvider, DraftAbsenceReason,
    DraftAbsenceReasonProvider, EpisodeKind, PendingProposalCountBucket, PerceptionFreshness,
    PerceptionHeartbeatProvider, RecordedWeek, ResidentState, SituationProvider, SituationStatus,
    SituationView, UiResidentStatus, WeeklyCountsBucket, WeeklyCountsProvider, WeeklyDayCounts,
};
mod control;
use control::ControlFrame;
mod suggestions;
pub use control::{
    ControlHandler, ControlRejectReason, ControlReply, ControlRequest, ControlRevision,
    ControlState, ControlStatus, ControlTarget,
};
pub use suggestions::{SuggestionCommand, SuggestionStatus};
mod daily_focus;
pub mod dialogue;
pub use dialogue::{
    DialogueBackendKind, DialogueBackendPreference, DialogueHandler, DialogueMessage, DialogueRole,
    DialogueSendReply, DialogueState,
};
use dialogue::{DialogueCommand, DialogueFrame, MAX_DIALOGUE_QUERY_BYTES, MAX_DIALOGUE_REPLY};
pub mod today;
use daily_focus::{DAILY_FOCUS_METHOD, MAX_DAILY_FOCUS_RESPONSE};
pub use daily_focus::{
    DailyFocusProvider, DailyFocusSummary, DurationBucket, InterruptionBucket, daily_focus_input,
};
use today::{OverviewActivity, TodayActivity, TodayActivityProvider, TodayStatus, history};
mod dismissal;
pub use dismissal::{
    DismissalActionKind, DismissalFailure, DismissalHandler, DismissalRejectReason, DismissalReply,
    DismissalRequest,
};
use dismissal::{DismissalFrame, DismissalMethod};
mod escalation_draft;
pub use escalation_draft::{
    EscalationDraftCategory, EscalationDraftProvider, EscalationDraftReason,
    EscalationDraftSummary, EscalationDurationBucket,
};
mod review_feed;
pub use review_feed::{
    MAX_PENDING_REVIEW_ITEMS, MAX_REVIEW_LABEL_BYTES, PendingReviewItem, ReviewDetails,
    ReviewExpiryBucket, ReviewFeedProvider, ReviewReason, SuggestionPresentation, TrialReply,
    TrialTarget, valid_trial_path,
};
use review_feed::{MAX_REVIEW_FEED_RESPONSE, REVIEW_FEED_METHOD};
#[cfg(any(unix, windows))]
mod shutdown;
#[cfg(any(unix, windows))]
pub use shutdown::ConsoleShutdown;
#[cfg(unix)]
mod unix;
#[cfg(all(unix, feature = "test-support"))]
pub use unix::test_support;
#[cfg(unix)]
pub use unix::{Client, Server};
#[cfg(any(windows, test))]
mod pipe;
#[cfg(any(unix, windows, test))]
mod provisioning;
#[cfg(windows)]
pub mod windows;

const VERSION: u8 = 1;
// Bounded pre-auth frame: an Ask query may be 1024 bytes, plus JSON and
// token overhead. The query itself is re-capped in `authorize`.
const MAX_REQUEST: usize = 2048;
const MAX_SEEN_ASK_IDS: usize = 1024;
const MAX_CONCURRENT: usize = 4;
const MAX_CONCURRENT_PER_ROLE: usize = MAX_CONCURRENT / 2;
pub const MAX_ASK_QUERY_BYTES: usize = 1024;
pub const MAX_ASK_DEADLINE_MS: u64 = 30_000;
const DEFAULT_ASK_DEADLINE_MS: u64 = 10_000;
const MAX_RESPONSE: usize = 1024 * 1024;
const PROBE_VERSION_METHOD: &str = "probe_version";
const MAX_PROBE_VERSION_REPLY: usize = 512;
const SCREEN_STATUS_METHOD: &str = "screen_status";
const MAX_SCREEN_STATUS_REPLY: usize = 4096;
type Token = [u8; 32];

/// Local status-window projection. Providers must return cached data only.
pub trait ScreenStatusProvider: Send + Sync {
    fn screen_status(&self) -> Option<ScreenStatus>;
}

fn bounded_screen_status(status: &ScreenStatus) -> bool {
    match status {
        ScreenStatus::Observed { summary, .. } => summary.is_bounded(),
        _ => true,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u8,
    token: Token,
    method: String,
    // Ask parameters. Absent on every read method; `authorize` refuses
    // them anywhere except Ui `ask` so params cannot smuggle past a role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    query: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    include_context: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deadline_ms: Option<u64>,
    // Replay guard for Ask: required, nonzero, single-use per server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_id: Option<u64>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("version", &self.version)
            .field("token", &"<redacted>")
            .field("method", &self.method)
            .field("query", &self.query.as_ref().map(|_| "<redacted>"))
            .field("include_context", &self.include_context)
            .field("deadline_ms", &self.deadline_ms)
            .field("request_id", &self.request_id)
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum IncomingRequest {
    Approval(ApprovalFrame),
    Dismissal(DismissalFrame),
    Control(ControlFrame),
    WorkspaceSuggestions(suggestions::SuggestionFrame),
    History(history::HistoryFrame),
    Plugins(plugins::Frame),
    Dialogue(DialogueFrame),
    Existing(Request),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    version: u8,
    result: View,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum View {
    ContextSnapshot(ContextSnapshot),
    SensorStatus(Vec<SensorStatus>),
    CoarseResidentStatus(UiResidentStatus),
    ControlStatus(ControlStatus),
    ControlReply(ControlReply),
    WorkspaceSuggestions(SuggestionStatus),
    Plugins(plugins::Reply),
    PendingReviews(Vec<PendingReviewItem>),
    TrialReply(TrialReply),
    #[serde(deserialize_with = "daily_focus::Summary::deserialize")]
    DailyFocus(DailyFocusSummary),
    TodayActivity(TodayActivity),
    DailyActivitySummary(today::summary::DailySummary),
    OverviewActivity(OverviewActivity),
    ActivityHistory(history::HistoryReply),
    TodayStatus(TodayStatus),
    ScreenStatus(ScreenStatus),
    Ready,
    ResidentBuild(ResidentBuild),
    Unavailable,
    AskAnswered {
        text: String,
        context_used: bool,
        fields_dropped: usize,
    },
    AskDenied,
    AskBusy,
    AskTimedOut,
    DismissalAck,
    DismissalRejected(DismissalFailure),
    ApprovalReply(Result<ActionReceipt, ApprovalFailure>),
    WorkspaceResume(WorkspaceResumeReply),
    ActionReceipts(Vec<ActionReceipt>),
    JudgementRounds(Vec<JudgementRound>),
    DialogueState(DialogueState),
    DialogueDetails(dialogue::DialogueDetails),
    DialogueUsageShare(dialogue::UsageShareReply),
    DialogueSendReply(DialogueSendReply),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResidentBuild {
    pub resident_version: Option<String>,
}

/// One explicit user Ask over the Ui role. The handler owns gating,
/// single-flight, provider deadline and audit; IPC owns transport auth,
/// size/deadline caps and payload-free transport audit only. The query
/// is never written to any audit row by this crate.
#[derive(Clone, PartialEq, Eq)]
pub struct AskRequest {
    pub query: String,
    pub include_context: bool,
    pub deadline_ms: u64,
    pub request_id: u64,
}

impl std::fmt::Debug for AskRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AskRequest")
            .field("query", &"<redacted>")
            .field("include_context", &self.include_context)
            .field("deadline_ms", &self.deadline_ms)
            .field("request_id", &self.request_id)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum AskReply {
    Answered {
        text: String,
        context_used: bool,
        fields_dropped: usize,
    },
    Denied,
    Busy,
    Unavailable,
    TimedOut,
}

impl std::fmt::Debug for AskReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Answered {
                context_used,
                fields_dropped,
                ..
            } => f
                .debug_struct("Answered")
                .field("text", &"<redacted>")
                .field("context_used", context_used)
                .field("fields_dropped", fields_dropped)
                .finish(),
            Self::Denied => f.write_str("Denied"),
            Self::Busy => f.write_str("Busy"),
            Self::Unavailable => f.write_str("Unavailable"),
            Self::TimedOut => f.write_str("TimedOut"),
        }
    }
}

pub trait AskHandler: Send + Sync {
    fn ask(&self, request: AskRequest) -> AskReply;
}

const FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const PRE_AUTH_TIMEOUT: Duration = Duration::from_millis(500);

pub trait FrameStream: Read + Write {
    fn set_remaining(&self, remaining: Duration) -> io::Result<()>;
}

fn read_frame(
    stream: &mut impl FrameStream,
    limit: usize,
    timeout: Duration,
    now: impl Fn() -> Instant,
) -> io::Result<Vec<u8>> {
    let start = now();
    let remaining = || {
        timeout
            .checked_sub(now().duration_since(start))
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut)
    };
    let mut fill = |mut buf: &mut [u8]| -> io::Result<()> {
        while !buf.is_empty() {
            stream.set_remaining(remaining()?)?;
            let read = stream.read(buf);
            // Kernel timeouts can round up. Never accept even a final late byte.
            remaining()?;
            match read {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => buf = &mut buf[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    };
    let mut size = [0; 4];
    fill(&mut size)?;
    let len = u32::from_be_bytes(size) as usize;
    if !(1..=limit).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    fill(&mut bytes)?;
    // Serde can also decode structs from positional arrays.
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

fn write_frame(stream: &mut impl Write, value: &impl Serialize, limit: usize) -> io::Result<()> {
    let mut bytes = vec![0; limit];
    let mut remaining = bytes.as_mut_slice();
    serde_json::to_writer(&mut remaining, value).map_err(|_| io::ErrorKind::InvalidData)?;
    let len = limit - remaining.len();
    stream.write_all(&(len as u32).to_be_bytes())?;
    stream.write_all(&bytes[..len])?;
    stream.flush()
}

fn authenticated(expected: &Token, supplied: &Token) -> bool {
    // Fixed length, no prefix-dependent branches. Keep every XOR observable
    // so an optimizer cannot substitute a short-circuiting slice comparison.
    let mut diff = 0u8;
    for i in 0..expected.len() {
        diff |= std::hint::black_box(expected[i] ^ supplied[i]);
    }
    diff == 0
}

fn safe_view(view: &ContextSnapshot) -> bool {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .is_ok_and(|now| {
            shareable(view, now.as_millis() as i64)
                && view.facts.iter().all(|f| f.dedupe_key.is_none())
        })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Mcp,
    Ui,
}

impl Role {
    fn other(self) -> Self {
        match self {
            Self::Mcp => Self::Ui,
            Self::Ui => Self::Mcp,
        }
    }

    fn actor(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Ui => "ui",
        }
    }
}

struct Permits {
    available: Mutex<usize>,
    freed: std::sync::Condvar,
}

struct Permit<'a>(&'a Permits);

impl Permits {
    fn new(n: usize) -> Self {
        Self {
            available: Mutex::new(n),
            freed: std::sync::Condvar::new(),
        }
    }

    fn acquire(&self) -> Permit<'_> {
        let available = self.available.lock().unwrap_or_else(|e| e.into_inner());
        let mut available = self
            .freed
            .wait_while(available, |available| *available == 0)
            .unwrap_or_else(|e| e.into_inner());
        *available -= 1;
        Permit(self)
    }

    fn try_acquire(&self) -> Option<Permit<'_>> {
        let mut available = self.available.lock().unwrap_or_else(|e| e.into_inner());
        *available = available.checked_sub(1)?;
        Some(Permit(self))
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut available = self.0.available.lock().unwrap_or_else(|e| e.into_inner());
        *available += 1;
        self.0.freed.notify_one();
    }
}

/// A stream is disposed after one exchange, including on framing errors.
pub trait Listener {
    type Stream: FrameStream;
    fn accept(&self) -> io::Result<(Role, Self::Stream)>;

    /// Concurrent serving prefers the specified endpoint when both are ready.
    fn accept_for_serve(&self, _preferred: Role) -> io::Result<(Role, Self::Stream)> {
        self.accept()
    }

    fn identity(&self, _stream: &Self::Stream) -> PeerIdentity {
        PeerIdentity::default()
    }

    fn approval_check<'a>(
        &self,
        _stream: &'a Self::Stream,
        _peer: &'a PeerIdentity,
        client: ApprovalClient,
    ) -> Result<Option<ApprovalCheck<'a>>, ApprovalFailure> {
        match client {
            ApprovalClient::Legacy => Ok(None),
            ApprovalClient::WinUi { .. } => Err(ApprovalFailure::ContextUnverified),
        }
    }
}

pub trait StoppableListener: Listener {
    /// Return None when stopping, even if no client has connected.
    fn accept_until(
        &self,
        preferred: Role,
        stopping: &dyn Fn() -> bool,
    ) -> io::Result<Option<(Role, Self::Stream)>>;
}

pub struct ReadServer<L> {
    listener: L,
    token: Token,
    ui_token: Option<Token>,
    resident_version: Option<&'static str>,
    timeout: Duration,
    audit: Mutex<Store>,
    ask: Option<Arc<dyn AskHandler>>,
    dialogue: Option<Arc<dyn DialogueHandler>>,
    dismissal: Option<Arc<dyn DismissalHandler>>,
    approval: Option<Arc<dyn ApprovalHandler>>,
    workspace_resume: Option<Arc<dyn WorkspaceResumeHandler>>,
    control: Option<Arc<dyn ControlHandler>>,
    plugins: Option<Arc<dyn plugins::Handler>>,
    review_feed: Option<Arc<dyn ReviewFeedProvider>>,
    daily_focus: Option<Arc<dyn DailyFocusProvider>>,
    today_activity: Option<Arc<dyn TodayActivityProvider>>,
    screen_status: Option<Arc<dyn ScreenStatusProvider>>,
    situation: Option<Arc<dyn SituationProvider>>,
    escalation_draft: Option<Arc<dyn EscalationDraftProvider>>,
    perception_heartbeat: Option<Arc<dyn PerceptionHeartbeatProvider>>,
    draft_absence_reason: Option<Arc<dyn DraftAbsenceReasonProvider>>,
    daily_counts: Option<Arc<dyn DailyCountsProvider>>,
    weekly_counts: Option<Arc<dyn WeeklyCountsProvider>>,
    seen_asks: Mutex<std::collections::VecDeque<u64>>,
    shed: [AtomicU64; 2],
}

enum Method {
    Snapshot,
    Sensors,
    Probe,
    ProbeVersion,
    CoarseResidentStatus { with_control: bool },
    ControlStatus,
    SetControl(ControlRequest),
    WorkspaceSuggestions(SuggestionCommand),
    PendingReviews { named: bool, detailed: bool },
    StartConfirmationTrial,
    DailyFocus,
    TodayActivity,
    DailyActivitySummary,
    OverviewActivity,
    OverviewLive,
    Plugins(Option<plugins::Command>),
    ActivityHistory(history::HistoryQuery),
    TodayStatus,
    ScreenStatus,
    Ask(AskRequest),
    Dialogue(DialogueCommand),
    Decline(DismissalMethod, DismissalRequest),
    Approve(u128, ApprovalClient),
    WorkspaceResume,
    RecentActionReceipts,
    RecentJudgements,
    JudgementHistory,
}

#[derive(Clone, Copy)]
enum Reads<'a> {
    Agent(&'a AgentProvider),
    CoarseStatus(&'a dyn Provider),
}

impl<L: Listener> ReadServer<L> {
    /// Attach the version of the executable hosting this IPC server.
    pub fn with_resident_version(mut self, version: &'static str) -> Self {
        self.resident_version = Some(version);
        self
    }

    pub fn with_frame_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Cumulative unread closes at worker admission, scoped to this server.
    pub fn shed_connections(&self, role: Role) -> u64 {
        self.shed[role as usize].load(Ordering::Relaxed)
    }

    pub fn with_plugin_handler(mut self, handler: Arc<dyn plugins::Handler>) -> Self {
        self.plugins = Some(handler);
        self
    }

    pub fn with_screen_status_provider(mut self, provider: Arc<dyn ScreenStatusProvider>) -> Self {
        self.screen_status = Some(provider);
        self
    }

    /// Attach the Ui Ask handler. Without one, Ui `ask` is Unavailable.
    /// `serve` handles connections concurrently (bounded), so a slow
    /// Ask cannot starve MCP reads; `serve_one` stays sequential.
    pub fn with_ask_handler(mut self, handler: Arc<dyn AskHandler>) -> Self {
        self.ask = Some(handler);
        self
    }

    /// Attach the resident's multi-turn dialogue handler for authenticated Ui clients.
    pub fn with_dialogue_handler(mut self, handler: Arc<dyn DialogueHandler>) -> Self {
        self.dialogue = Some(handler);
        self
    }

    /// Attach the resident's handler for authenticated UI dismissals.
    pub fn with_dismissal_handler(mut self, handler: Arc<dyn DismissalHandler>) -> Self {
        self.dismissal = Some(handler);
        self
    }

    /// Attach the resident-owned approval and receipt path for authenticated Ui clients.
    pub fn with_approval_handler(mut self, handler: Arc<dyn ApprovalHandler>) -> Self {
        self.approval = Some(handler);
        self
    }

    pub fn with_workspace_resume_handler(
        mut self,
        handler: Arc<dyn WorkspaceResumeHandler>,
    ) -> Self {
        self.workspace_resume = Some(handler);
        self
    }

    pub fn with_control_handler(mut self, handler: Arc<dyn ControlHandler>) -> Self {
        self.control = Some(handler);
        self
    }

    /// Attach the resident's provider for the authenticated Ui review feed.
    pub fn with_review_feed_provider(mut self, provider: Arc<dyn ReviewFeedProvider>) -> Self {
        self.review_feed = Some(provider);
        self
    }

    /// Attach the resident's provider for the authenticated Ui focus read.
    pub fn with_daily_focus_provider(mut self, provider: Arc<dyn DailyFocusProvider>) -> Self {
        self.daily_focus = Some(provider);
        self
    }

    fn today_activity(&self) -> Option<TodayActivity> {
        self.today_activity
            .as_ref()?
            .today_activity()
            .filter(TodayActivity::bounded)
    }

    /// Attach the resident's history provider for authenticated Ui reads.
    pub fn with_today_activity_provider(
        mut self,
        provider: Arc<dyn TodayActivityProvider>,
    ) -> Self {
        self.today_activity = Some(provider);
        self
    }

    /// Attach the resident's judgment provider for the authenticated Ui status read.
    pub fn with_situation_provider(mut self, provider: Arc<dyn SituationProvider>) -> Self {
        self.situation = Some(provider);
        self
    }

    /// Attach the resident's draft provider for the authenticated Ui status read.
    pub fn with_escalation_draft_provider(
        mut self,
        provider: Arc<dyn EscalationDraftProvider>,
    ) -> Self {
        self.escalation_draft = Some(provider);
        self
    }

    /// Attach the resident's perception heartbeat provider for the authenticated Ui status read.
    pub fn with_perception_heartbeat_provider(
        mut self,
        provider: Arc<dyn PerceptionHeartbeatProvider>,
    ) -> Self {
        self.perception_heartbeat = Some(provider);
        self
    }

    /// Attach the resident's draft absence reason provider for the authenticated Ui status read.
    pub fn with_draft_absence_reason_provider(
        mut self,
        provider: Arc<dyn DraftAbsenceReasonProvider>,
    ) -> Self {
        self.draft_absence_reason = Some(provider);
        self
    }

    /// Attach the resident's daily counts provider for the authenticated Ui status read.
    pub fn with_daily_counts_provider(mut self, provider: Arc<dyn DailyCountsProvider>) -> Self {
        self.daily_counts = Some(provider);
        self
    }

    /// Attach the resident's weekly counts provider for the authenticated Ui status read.
    pub fn with_weekly_counts_provider(mut self, provider: Arc<dyn WeeklyCountsProvider>) -> Self {
        self.weekly_counts = Some(provider);
        self
    }

    fn record_request_id(&self, request_id: u64) -> io::Result<()> {
        if request_id == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut seen = self
            .seen_asks
            .lock()
            .map_err(|_| io::Error::other("Ask replay guard unavailable"))?;
        if seen.contains(&request_id) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        seen.push_back(request_id);
        while seen.len() > MAX_SEEN_ASK_IDS {
            seen.pop_front();
        }
        Ok(())
    }

    fn authorize(
        &self,
        stream: &mut L::Stream,
        role: Role,
        peer: &PeerIdentity,
        timeout: Duration,
        now: impl Fn() -> Instant,
    ) -> io::Result<Method> {
        let bytes = read_frame(stream, MAX_REQUEST, timeout, now)?;
        let incoming: IncomingRequest =
            serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
        let (version, token) = match &incoming {
            IncomingRequest::Approval(frame) => (frame.version, &frame.token),
            IncomingRequest::Dismissal(frame) => (frame.version, &frame.token),
            IncomingRequest::Control(frame) => (frame.version, &frame.token),
            IncomingRequest::WorkspaceSuggestions(frame) => (frame.version, &frame.token),
            IncomingRequest::History(frame) => (frame.version, &frame.token),
            IncomingRequest::Plugins(frame) => (frame.version, &frame.token),
            IncomingRequest::Dialogue(frame) => (frame.version, &frame.token),
            IncomingRequest::Existing(request) => (request.version, &request.token),
        };
        let expected = match role {
            Role::Mcp => &self.token,
            Role::Ui => self
                .ui_token
                .as_ref()
                .ok_or(io::ErrorKind::PermissionDenied)?,
        };
        let verified = authenticated(expected, token).then_some(role);
        if !peer.admits(role, verified) || version != VERSION {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let request = match incoming {
            IncomingRequest::Approval(frame) if role == Role::Ui => {
                let client = match (frame.method, frame.window) {
                    (ApprovalMethod::Approve, None) => ApprovalClient::Legacy,
                    (ApprovalMethod::ApproveWinui, Some(window)) => {
                        ApprovalClient::WinUi { window }
                    }
                    _ => return Err(io::ErrorKind::InvalidData.into()),
                };
                return Ok(Method::Approve(frame.proposal_id, client));
            }
            IncomingRequest::Approval(_) => return Err(io::ErrorKind::PermissionDenied.into()),
            IncomingRequest::Dismissal(frame) if role == Role::Ui => {
                let method = frame.method;
                return frame
                    .into_request()
                    .map(|request| Method::Decline(method, request))
                    .ok_or_else(|| io::ErrorKind::InvalidData.into());
            }
            IncomingRequest::Dismissal(_) => return Err(io::ErrorKind::PermissionDenied.into()),
            IncomingRequest::Control(frame) if role == Role::Ui => {
                return Ok(Method::SetControl(frame.into_request()));
            }
            IncomingRequest::Control(_) => return Err(io::ErrorKind::PermissionDenied.into()),
            IncomingRequest::WorkspaceSuggestions(frame) if role == Role::Ui => {
                return Ok(Method::WorkspaceSuggestions(frame.workspace_suggestions));
            }
            IncomingRequest::WorkspaceSuggestions(_) => {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            IncomingRequest::Plugins(frame) if role == Role::Ui => {
                return Ok(Method::Plugins(Some(frame.plugin_change)));
            }
            IncomingRequest::Plugins(_) => return Err(io::ErrorKind::PermissionDenied.into()),
            IncomingRequest::History(frame) if role == Role::Ui => {
                return frame
                    .history
                    .valid()
                    .then_some(Method::ActivityHistory(frame.history))
                    .ok_or_else(|| io::ErrorKind::InvalidData.into());
            }
            IncomingRequest::History(_) => return Err(io::ErrorKind::PermissionDenied.into()),
            IncomingRequest::Dialogue(frame) if role == Role::Ui => {
                let command = frame
                    .into_command()
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
                if let DialogueCommand::Send {
                    query, request_id, ..
                } = &command
                {
                    if query.trim().is_empty() || query.len() > MAX_DIALOGUE_QUERY_BYTES {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    self.record_request_id(*request_id)?;
                }
                return Ok(Method::Dialogue(command));
            }
            IncomingRequest::Dialogue(_) => return Err(io::ErrorKind::PermissionDenied.into()),
            IncomingRequest::Existing(request) => request,
        };
        let plain = request.query.is_none()
            && !request.include_context
            && request.deadline_ms.is_none()
            && request.request_id.is_none();
        match (role, request.method.as_str()) {
            (Role::Mcp, "context_snapshot") if plain => Ok(Method::Snapshot),
            (Role::Mcp, "sensor_status") if plain => Ok(Method::Sensors),
            (Role::Ui, "probe") if plain => Ok(Method::Probe),
            (Role::Ui, PROBE_VERSION_METHOD) if plain => Ok(Method::ProbeVersion),
            (Role::Ui, control::STATUS_METHOD) if plain => Ok(Method::ControlStatus),
            (Role::Ui, coarse_status::METHOD) if plain => Ok(Method::CoarseResidentStatus {
                with_control: false,
            }),
            (Role::Ui, control::UI_STATUS_METHOD) if plain => {
                Ok(Method::CoarseResidentStatus { with_control: true })
            }
            (Role::Ui, REVIEW_FEED_METHOD) if plain => Ok(Method::PendingReviews {
                named: false,
                detailed: false,
            }),
            (Role::Ui, review_feed::START_TRIAL_METHOD) if plain => {
                Ok(Method::StartConfirmationTrial)
            }
            (Role::Ui, review_feed::DETAILED_REVIEW_FEED_METHOD) if plain => {
                Ok(Method::PendingReviews {
                    named: true,
                    detailed: true,
                })
            }
            (Role::Ui, review_feed::NAMED_REVIEW_FEED_METHOD) if plain => {
                Ok(Method::PendingReviews {
                    named: true,
                    detailed: false,
                })
            }
            (Role::Ui, workspace_resume::METHOD) if plain => Ok(Method::WorkspaceResume),
            (Role::Ui, JUDGEMENTS_METHOD) if plain => Ok(Method::RecentJudgements),
            (Role::Ui, JUDGEMENT_HISTORY_METHOD) if plain => Ok(Method::JudgementHistory),
            (Role::Ui, RECEIPTS_METHOD) if plain => Ok(Method::RecentActionReceipts),
            (Role::Ui, today::ACTIVITY_METHOD) if plain => Ok(Method::TodayActivity),
            (Role::Ui, today::summary::METHOD) if plain => Ok(Method::DailyActivitySummary),
            (Role::Ui, today::OVERVIEW_METHOD) if plain => Ok(Method::OverviewActivity),
            (Role::Ui, today::LIVE_METHOD) if plain => Ok(Method::OverviewLive),
            (Role::Ui, plugins::LIST) if plain => Ok(Method::Plugins(None)),
            (Role::Ui, today::STATUS_METHOD) if plain => Ok(Method::TodayStatus),
            (Role::Ui, DAILY_FOCUS_METHOD) if plain => Ok(Method::DailyFocus),
            (Role::Ui, SCREEN_STATUS_METHOD) if plain => Ok(Method::ScreenStatus),
            (Role::Ui, "ask") => {
                let query = request.query.ok_or(io::ErrorKind::InvalidData)?;
                if query.is_empty() || query.len() > MAX_ASK_QUERY_BYTES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                // Honest contract: out-of-range deadlines are refused,
                // never silently clamped to a different budget.
                let deadline_ms = match request.deadline_ms {
                    None => DEFAULT_ASK_DEADLINE_MS,
                    Some(ms) if (1..=MAX_ASK_DEADLINE_MS).contains(&ms) => ms,
                    Some(_) => return Err(io::ErrorKind::InvalidData.into()),
                };
                let request_id = request.request_id.ok_or(io::ErrorKind::InvalidData)?;
                // Replay guard: an identical captured frame re-sent on a
                // new connection must not re-execute against fresh
                // context. Bounded FIFO; eviction only after 1024 asks.
                self.record_request_id(request_id)?;
                Ok(Method::Ask(AskRequest {
                    query,
                    include_context: request.include_context,
                    deadline_ms,
                    request_id,
                }))
            }
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn record(
        &self,
        role: Role,
        peer: &PeerIdentity,
        action: &'static str,
        subject: &'static str,
    ) -> io::Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        self.audit
            .lock()
            .map_err(|_| io::Error::other("IPC audit unavailable"))?
            .append_audit(
                now.as_millis() as i64,
                role.actor(),
                action,
                subject,
                serde_json::to_value(&peer.facts)
                    .map_err(|_| io::Error::other("Invalid IPC identity"))?,
            )
            .map_err(|_| io::Error::other("IPC audit failed"))?;
        Ok(())
    }

    pub fn serve_one(&self, agent: &AgentProvider) -> io::Result<()> {
        self.serve_one_with_clock(agent, Instant::now)
    }

    fn serve_one_with_clock(
        &self,
        agent: &AgentProvider,
        now: impl Fn() -> Instant,
    ) -> io::Result<()> {
        let (role, stream) = self.listener.accept()?;
        let peer = self.listener.identity(&stream);
        self.handle(role, stream, peer, Reads::Agent(agent), self.timeout, now)
    }

    fn handle(
        &self,
        role: Role,
        mut stream: L::Stream,
        peer: PeerIdentity,
        reads: Reads<'_>,
        timeout: Duration,
        now: impl Fn() -> Instant,
    ) -> io::Result<()> {
        let method = match self.authorize(&mut stream, role, &peer, timeout, &now) {
            Ok(method) => method,
            Err(err) => {
                drop(stream);
                let reason = match err.kind() {
                    io::ErrorKind::TimedOut => "deadline",
                    io::ErrorKind::PermissionDenied => "authentication",
                    _ => "invalid_request",
                };
                return self.record(role, &peer, "ipc_rejected", reason);
            }
        };
        self.record(role, &peer, "ipc_accepted", "request")?;
        let response_limit = match method {
            Method::ProbeVersion => MAX_PROBE_VERSION_REPLY,
            Method::CoarseResidentStatus { with_control: true } => control::MAX_UI_STATUS_REPLY,
            Method::CoarseResidentStatus {
                with_control: false,
            } => coarse_status::MAX_RESPONSE,
            Method::ControlStatus | Method::SetControl(_) => control::MAX_REPLY,
            Method::WorkspaceSuggestions(_) => suggestions::MAX_REPLY,
            Method::PendingReviews { named: true, .. } => {
                review_feed::MAX_NAMED_REVIEW_FEED_RESPONSE
            }
            Method::PendingReviews { named: false, .. } => MAX_REVIEW_FEED_RESPONSE,
            Method::Approve(..) | Method::RecentActionReceipts => MAX_APPROVAL_REPLY,
            Method::WorkspaceResume => workspace_resume::MAX_REPLY,
            Method::RecentJudgements => MAX_JUDGEMENT_REPLY,
            Method::JudgementHistory => MAX_JUDGEMENT_HISTORY_REPLY,
            Method::DailyFocus => MAX_DAILY_FOCUS_RESPONSE,
            Method::TodayActivity => today::MAX_ACTIVITY_REPLY,
            Method::DailyActivitySummary => today::summary::MAX_REPLY,
            Method::OverviewActivity => today::MAX_OVERVIEW_REPLY,
            Method::OverviewLive => today::MAX_LIVE_REPLY,
            Method::Plugins(_) => plugins::MAX_REPLY,
            Method::ActivityHistory(ref query) => query.reply_limit(),
            Method::TodayStatus => today::MAX_STATUS_REPLY,
            Method::ScreenStatus => MAX_SCREEN_STATUS_REPLY,
            Method::Dialogue(_) => MAX_DIALOGUE_REPLY,
            _ => MAX_RESPONSE,
        };
        let result = match (method, reads) {
            (Method::Snapshot, Reads::Agent(agent)) => agent
                .snapshot()
                .filter(safe_view)
                .map(View::ContextSnapshot),
            (Method::Sensors, Reads::Agent(agent)) => agent.sensors().map(View::SensorStatus),
            (Method::CoarseResidentStatus { with_control }, Reads::CoarseStatus(provider)) => {
                (|| {
                    let control = self.control.as_deref();
                    let before = match control {
                        Some(handler) => {
                            let status = handler.status()?;
                            (status.state == ControlState::Running).then_some(Some(status))?
                        }
                        None => None,
                    };
                    let status = provider.coarse_resident_status()?;
                    let mut view = UiResidentStatus {
                        control: None,
                        state: status.state,
                        pending_proposal_count_bucket: status.pending_proposal_count_bucket,
                        last_episode_kind: status.last_episode_kind,
                        situation: self
                            .situation
                            .as_ref()
                            .and_then(|provider| provider.situation()),
                        escalation_draft: self
                            .escalation_draft
                            .as_ref()
                            .and_then(|provider| provider.escalation_draft()),
                        perception_freshness: self
                            .perception_heartbeat
                            .as_deref()
                            .map(|provider| {
                                coarse_status::read_perception_freshness(provider, timeout, &now)
                            })
                            .unwrap_or_default(),
                        draft_absence_reason: self
                            .draft_absence_reason
                            .as_deref()
                            .map(|provider| {
                                coarse_status::read_draft_absence_reason(provider, timeout, &now)
                            })
                            .unwrap_or_default(),
                        daily_counts: self
                            .daily_counts
                            .as_deref()
                            .map(|provider| {
                                coarse_status::read_daily_counts(provider, timeout, &now)
                            })
                            .unwrap_or_default(),
                        weekly_counts: self
                            .weekly_counts
                            .as_deref()
                            .map(|provider| {
                                coarse_status::read_weekly_counts(provider, timeout, &now)
                            })
                            .unwrap_or_default(),
                    };
                    if let (Some(before), Some(handler)) = (before, control) {
                        let after = handler.status()?;
                        if before.revision != after.revision || after.state != ControlState::Running
                        {
                            return None;
                        }
                        view.perception_freshness = after.heartbeat;
                        view.control = with_control.then_some(after);
                    }
                    Some(View::CoarseResidentStatus(view))
                })()
            }
            (Method::ControlStatus, _) => self
                .control
                .as_ref()
                .and_then(|handler| handler.status())
                .map(View::ControlStatus),
            (Method::WorkspaceSuggestions(command), _) => self
                .control
                .as_ref()
                .and_then(|handler| handler.workspace_suggestions(command))
                .map(View::WorkspaceSuggestions),
            (Method::SetControl(request), _) => {
                let reply = self.control.as_ref().map_or(
                    ControlReply::Rejected(ControlRejectReason::Unavailable),
                    |handler| handler.set_target(request),
                );
                let outcome = match reply {
                    ControlReply::Completed => "ipc_control_completed",
                    ControlReply::Waiting => "ipc_control_waiting",
                    ControlReply::Rejected(_) => "ipc_control_rejected",
                };
                self.record(role, &peer, outcome, request.target.method())?;
                Some(View::ControlReply(reply))
            }
            (Method::StartConfirmationTrial, _) => Some(View::TrialReply(
                self.review_feed
                    .as_ref()
                    .map_or(TrialReply::Unavailable, |provider| {
                        provider.start_confirmation_trial()
                    }),
            )),
            (Method::PendingReviews { named, detailed }, _) => self
                .review_feed
                .as_ref()
                .and_then(|provider| provider.pending_reviews())
                .filter(|items| items.len() <= MAX_PENDING_REVIEW_ITEMS)
                .and_then(|mut items| {
                    if !detailed {
                        items.retain(|item| {
                            item.details
                                .as_ref()
                                .is_none_or(|details| details.proactivity.is_none())
                        });
                    }
                    if named {
                        if !review_feed::named_feed_bounded(&items) {
                            return None;
                        }
                    } else {
                        for item in &mut items {
                            item.target_label = None;
                            item.trial = None;
                        }
                    }
                    if !detailed {
                        for item in &mut items {
                            item.details = None;
                        }
                    }
                    Some(View::PendingReviews(items))
                }),
            (Method::DailyFocus, _) => self
                .daily_focus
                .as_ref()
                .and_then(|provider| provider.daily_focus())
                .map(View::DailyFocus),
            (Method::TodayActivity, _) => self.today_activity().map(View::TodayActivity),
            (Method::DailyActivitySummary, _) => self
                .today_activity
                .as_ref()
                .and_then(|provider| provider.daily_activity_summary())
                .filter(today::summary::DailySummary::bounded)
                .map(View::DailyActivitySummary),
            (Method::OverviewActivity, _) => self
                .today_activity
                .as_ref()
                .and_then(|provider| provider.overview_activity())
                .filter(OverviewActivity::bounded)
                .map(View::OverviewActivity),
            (Method::Plugins(command), _) => self
                .plugins
                .as_ref()
                .map(|handler| View::Plugins(handler.plugins(command))),
            (Method::OverviewLive, _) => self
                .today_activity
                .as_ref()
                .and_then(|provider| provider.overview_live())
                .filter(OverviewActivity::bounded)
                .map(View::OverviewActivity),
            (Method::ActivityHistory(query), _) => self
                .today_activity
                .as_ref()
                .and_then(|provider| provider.activity_history(&query))
                .filter(|reply| query.accepts(reply))
                .map(View::ActivityHistory),
            (Method::TodayStatus, _) => Some(View::TodayStatus(TodayStatus {
                focus: self.today_activity().and_then(|activity| activity.focus),
                latest_judgement: self
                    .approval
                    .as_ref()
                    .and_then(|handler| handler.latest_judgement()),
            })),
            (Method::ScreenStatus, _) => self
                .screen_status
                .as_ref()
                .and_then(|provider| provider.screen_status())
                .filter(bounded_screen_status)
                .map(View::ScreenStatus),
            (Method::Probe, _) => Some(View::Ready),
            (Method::ProbeVersion, _) => Some(View::ResidentBuild(ResidentBuild {
                resident_version: self.resident_version.map(str::to_owned),
            })),
            (Method::Approve(id, client), _) => {
                let reply = (|| {
                    let handler = self.approval.as_ref().ok_or(ApprovalFailure::Unavailable)?;
                    let check = self.listener.approval_check(&stream, &peer, client)?;
                    match (client, check) {
                        (ApprovalClient::Legacy, None) => handler.approve(id),
                        (ApprovalClient::WinUi { .. }, Some(mut check)) => {
                            handler.approve_winui(id, &mut check)
                        }
                        _ => Err(ApprovalFailure::ContextUnverified),
                    }
                })();
                if let Err(reason) = reply
                    && let Some(tag) = reason.context_tag()
                {
                    self.record(role, &peer, "ipc_approval_refused", tag)?;
                }
                Some(View::ApprovalReply(reply))
            }
            (Method::WorkspaceResume, _) => Some(View::WorkspaceResume(
                self.workspace_resume
                    .as_ref()
                    .map_or(WorkspaceResumeReply::NotEnabled, |handler| {
                        handler.request_workspace_resume()
                    }),
            )),
            (Method::RecentJudgements, _) => self
                .approval
                .as_ref()
                .and_then(|handler| handler.recent_judgements())
                .filter(|rounds| rounds.len() <= MAX_JUDGEMENT_ROUNDS)
                .map(View::JudgementRounds),
            (Method::JudgementHistory, _) => self
                .approval
                .as_ref()
                .and_then(|handler| handler.judgement_history())
                .filter(|rounds| rounds.len() <= JUDGEMENT_HISTORY_LIMIT)
                .map(View::JudgementRounds),
            (Method::RecentActionReceipts, _) => self
                .approval
                .as_ref()
                .and_then(|handler| handler.recent_receipts())
                .filter(|receipts| receipts.len() <= MAX_ACTION_RECEIPTS)
                .map(View::ActionReceipts),
            (Method::Decline(method, request), _) => Some(match &self.dismissal {
                Some(handler) => match match method {
                    DismissalMethod::Dismiss => handler.dismiss(request),
                    DismissalMethod::Reject => handler.reject(request),
                } {
                    Ok(()) => View::DismissalAck,
                    Err(reason) => View::DismissalRejected(reason),
                },
                None => View::DismissalRejected(DismissalFailure::Unavailable),
            }),
            (Method::Ask(request), _) => Some(match &self.ask {
                None => View::Unavailable,
                Some(handler) => {
                    // Withhold the answer when the handler unwinds.
                    let handler = Arc::clone(handler);
                    match catch_unwind(AssertUnwindSafe(|| handler.ask(request))) {
                        Ok(AskReply::Answered {
                            text,
                            context_used,
                            fields_dropped,
                        }) => View::AskAnswered {
                            text,
                            context_used,
                            fields_dropped,
                        },
                        Ok(AskReply::Denied) => View::AskDenied,
                        Ok(AskReply::Busy) => View::AskBusy,
                        Ok(AskReply::TimedOut) => View::AskTimedOut,
                        Ok(AskReply::Unavailable) | Err(_) => View::Unavailable,
                    }
                }
            }),
            (Method::Dialogue(command), _) => Some(match &self.dialogue {
                None => View::Unavailable,
                Some(handler) => match command {
                    DialogueCommand::State => handler
                        .state()
                        .filter(DialogueState::bounded)
                        .map_or(View::Unavailable, View::DialogueState),
                    DialogueCommand::Details { message_id } => handler
                        .details(message_id)
                        .filter(dialogue::DialogueDetails::bounded)
                        .map_or(View::Unavailable, View::DialogueDetails),
                    DialogueCommand::Send {
                        query, expected, ..
                    } => View::DialogueSendReply(handler.send_for(query, expected)),
                    DialogueCommand::ShareUsage(request) => handler
                        .share_usage(request)
                        .map_or(View::Unavailable, View::DialogueUsageShare),
                    DialogueCommand::Reset => handler
                        .reset()
                        .filter(DialogueState::bounded)
                        .map_or(View::Unavailable, View::DialogueState),
                    DialogueCommand::SetBackend { backend } => handler
                        .set_backend(backend)
                        .filter(DialogueState::bounded)
                        .map_or(View::Unavailable, View::DialogueState),
                },
            }),
            _ => None,
        };
        let reply = Response {
            version: VERSION,
            result: result.unwrap_or(View::Unavailable),
        };
        if write_frame(&mut stream, &reply, response_limit).is_err() {
            self.record(role, &peer, "ipc_interrupted", "response")?;
        }
        Ok(())
    }

    /// Handle at most four connections at once, with two slots per role on
    /// dual endpoints. Accept alternates preference and closes a connection
    /// unread when its role has no worker available.
    pub fn serve(&self, agent: &AgentProvider) -> io::Result<()>
    where
        L: Sync,
        L::Stream: Send,
    {
        self.serve_inner(Reads::Agent(agent), None, |role| {
            self.listener.accept_for_serve(role).map(Some)
        })
    }

    /// Like `serve`, but returns after accepting `count` connections, including
    /// any shed at admission, and waiting for their workers to finish.
    pub fn serve_n(&self, agent: &AgentProvider, count: usize) -> io::Result<()>
    where
        L: Sync,
        L::Stream: Send,
    {
        self.serve_inner(Reads::Agent(agent), Some(count), |role| {
            self.listener.accept_for_serve(role).map(Some)
        })
    }

    /// Serve the resident's coarse status and drain bounded workers on shutdown.
    pub fn serve_coarse_until(
        &self,
        provider: &impl Provider,
        stopping: impl Fn() -> bool,
    ) -> io::Result<()>
    where
        L: StoppableListener + Sync,
        L::Stream: Send,
    {
        self.serve_inner(Reads::CoarseStatus(provider), None, |role| {
            self.listener.accept_until(role, &stopping)
        })
    }

    fn serve_inner(
        &self,
        reads: Reads<'_>,
        count: Option<usize>,
        accept: impl Fn(Role) -> io::Result<Option<(Role, L::Stream)>>,
    ) -> io::Result<()>
    where
        L: Sync,
        L::Stream: Send,
    {
        let dual_role = self.ui_token.is_some();
        let mcp_limit = if dual_role {
            MAX_CONCURRENT_PER_ROLE
        } else {
            MAX_CONCURRENT
        };
        let permits = [
            Permits::new(mcp_limit),
            Permits::new(MAX_CONCURRENT_PER_ROLE),
        ];
        let timeout = self.timeout.min(PRE_AUTH_TIMEOUT);
        std::thread::scope(|scope| {
            let mut accepted = 0usize;
            let mut preferred = Role::Mcp;
            loop {
                if count.is_some_and(|c| accepted >= c) {
                    break;
                }
                // The single-endpoint legacy server still queues at capacity.
                let legacy_permit = (!dual_role).then(|| permits[Role::Mcp as usize].acquire());
                let Some((role, stream)) = accept(preferred)? else {
                    break;
                };
                accepted += 1;
                preferred = role.other();
                let Some(permit) = legacy_permit.or_else(|| permits[role as usize].try_acquire())
                else {
                    drop(stream);
                    self.shed[role as usize].fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                scope.spawn(move || {
                    let _permit = permit;
                    let result = catch_unwind(AssertUnwindSafe(move || {
                        let peer = self.listener.identity(&stream);
                        self.handle(role, stream, peer, reads, timeout, Instant::now)
                    }));
                    if !matches!(result, Ok(Ok(()))) {
                        let _ = writeln!(
                            io::stderr(),
                            "actor=ipc action=ipc_serve_failed subject=connection"
                        );
                        // A custom panic payload may itself panic when dropped.
                        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(result))) {
                            std::mem::forget(payload);
                        }
                    }
                });
            }
            Ok(())
        })
    }
}

pub trait Connector: Send + Sync + 'static {
    type Stream: FrameStream;
    fn connect(&self) -> io::Result<Self::Stream>;
}

/// Construct only after checking the token file and endpoint ownership.
pub struct ReadClient<C> {
    endpoint: C,
    role: Role,
    timeout: Duration,
    token: Token,
}

enum ClientFailure {
    CannotConnect,
    Unavailable,
    TimedOut,
    Malformed,
}

impl ClientFailure {
    fn transport(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Self::TimedOut,
            _ => Self::Unavailable,
        }
    }
}

fn next_request_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = nanos
        ^ (u64::from(std::process::id()) << 32)
        ^ COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
    // SplitMix64 finalizer; ids need uniqueness, not secrecy.
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (x ^ (x >> 31)).max(1)
}

impl<C: Connector> ReadClient<C> {
    pub fn with_frame_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn probe(&self) -> bool {
        matches!(self.request("probe"), Some(View::Ready))
    }

    /// Ui-role read of the running resident build. A reply without a version
    /// still confirms connectivity, including to older residents.
    pub fn probe_version(&self) -> Option<ResidentBuild> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(PROBE_VERSION_METHOD, MAX_PROBE_VERSION_REPLY) {
            Some(View::ResidentBuild(build)) => Some(build),
            _ => self.probe().then_some(ResidentBuild {
                resident_version: None,
            }),
        }
    }

    /// Ui-role read. None means the resident supplied no valid coarse status.
    pub fn coarse_resident_status(&self) -> Option<CoarseResidentStatus> {
        self.ui_resident_status().map(Into::into)
    }

    /// Ui-role read of the resident's status, including today's activity counts.
    pub fn ui_resident_status(&self) -> Option<UiResidentStatus> {
        self.read_ui_resident_status(coarse_status::METHOD, coarse_status::MAX_RESPONSE)
    }

    /// Request the control revision and heartbeat alongside the coarse UI projection.
    pub fn ui_resident_status_with_control(&self) -> Option<UiResidentStatus> {
        self.read_ui_resident_status(control::UI_STATUS_METHOD, control::MAX_UI_STATUS_REPLY)
    }

    fn read_ui_resident_status(&self, method: &str, limit: usize) -> Option<UiResidentStatus> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(method, limit)? {
            View::CoarseResidentStatus(status) => Some(status),
            _ => None,
        }
    }

    /// UI settings only need the configuration, so discard any observation.
    pub fn screen_enabled(&self) -> Option<bool> {
        self.screen_status()
            .map(|status| !matches!(status, ScreenStatus::Disabled))
    }

    /// Ui-role read of the locally collected screen summary.
    pub fn screen_status(&self) -> Option<ScreenStatus> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(SCREEN_STATUS_METHOD, MAX_SCREEN_STATUS_REPLY)? {
            View::ScreenStatus(status) if bounded_screen_status(&status) => Some(status),
            _ => None,
        }
    }

    /// Ui-role Ask. The frame deadline for the reply is the Ask deadline
    /// plus grace, not the 3s read-frame budget: provider work happens
    /// between request and reply. None means the client has no valid Ask
    /// reply. Handler Denied/Busy/TimedOut/Unavailable replies are typed.
    pub fn ask(&self, query: &str, include_context: bool, deadline: Duration) -> Option<AskReply> {
        self.ask_result(query, include_context, deadline).ok()
    }

    fn ask_result(
        &self,
        query: &str,
        include_context: bool,
        deadline: Duration,
    ) -> Result<AskReply, ClientFailure> {
        if query.is_empty() || query.len() > MAX_ASK_QUERY_BYTES {
            return Err(ClientFailure::Unavailable);
        }
        if deadline < Duration::from_millis(1)
            || deadline > Duration::from_millis(MAX_ASK_DEADLINE_MS)
        {
            return Err(ClientFailure::Unavailable);
        }
        let deadline_ms = deadline.as_millis() as u64;
        let req = Request {
            version: VERSION,
            token: self.token,
            method: "ask".into(),
            query: Some(query.into()),
            include_context,
            deadline_ms: Some(deadline_ms),
            request_id: Some(next_request_id()),
        };
        let timeout = Duration::from_millis(deadline_ms) + Duration::from_secs(5);
        match self.request_with(req, timeout)? {
            View::AskAnswered {
                text,
                context_used,
                fields_dropped,
            } => Ok(AskReply::Answered {
                text,
                context_used,
                fields_dropped,
            }),
            View::AskDenied => Ok(AskReply::Denied),
            View::AskBusy => Ok(AskReply::Busy),
            View::AskTimedOut => Ok(AskReply::TimedOut),
            View::Unavailable => Ok(AskReply::Unavailable),
            _ => Err(ClientFailure::Malformed),
        }
    }

    fn request(&self, method: &str) -> Option<View> {
        self.request_bounded(method, MAX_RESPONSE)
    }

    fn request_bounded(&self, method: &str, response_limit: usize) -> Option<View> {
        let req = Request {
            version: VERSION,
            token: self.token,
            method: method.into(),
            query: None,
            include_context: false,
            deadline_ms: None,
            request_id: None,
        };
        self.exchange(req, self.timeout, response_limit).ok()
    }

    fn request_with(&self, req: impl Serialize, timeout: Duration) -> Result<View, ClientFailure> {
        self.exchange(req, timeout, MAX_RESPONSE)
    }

    fn exchange(
        &self,
        req: impl Serialize,
        timeout: Duration,
        response_limit: usize,
    ) -> Result<View, ClientFailure> {
        let mut stream = self
            .endpoint
            .connect()
            .map_err(|_| ClientFailure::CannotConnect)?;
        write_frame(&mut stream, &req, MAX_REQUEST).map_err(ClientFailure::transport)?;
        let bytes = match read_frame(&mut stream, response_limit, timeout, Instant::now) {
            Ok(bytes) => bytes,
            Err(err) => {
                drop(stream);
                let reason = if err.kind() == io::ErrorKind::TimedOut {
                    "deadline"
                } else {
                    "invalid_frame"
                };
                eprintln!(
                    "actor={} action=ipc_response_rejected subject={reason}",
                    self.role.actor()
                );
                return Err(if err.kind() == io::ErrorKind::InvalidData {
                    ClientFailure::Malformed
                } else {
                    ClientFailure::transport(err)
                });
            }
        };
        let reply: Response =
            serde_json::from_slice(&bytes).map_err(|_| ClientFailure::Malformed)?;
        // Nested domain types allow extensions in storage. Refuse fields
        // that would be silently discarded or defaulted on the wire.
        if reply.version != VERSION
            || serde_json::to_value(&reply).map_err(|_| ClientFailure::Malformed)?
                != serde_json::from_slice::<serde_json::Value>(&bytes)
                    .map_err(|_| ClientFailure::Malformed)?
        {
            return Err(ClientFailure::Malformed);
        }
        Ok(reply.result)
    }
}

impl<C: Connector> Provider for ReadClient<C> {
    fn snapshot(&self) -> Option<ContextSnapshot> {
        match self.request("context_snapshot")? {
            View::ContextSnapshot(view) if safe_view(&view) => Some(view),
            _ => None,
        }
    }
    fn sensors(&self) -> Option<Vec<SensorStatus>> {
        match self.request("sensor_status")? {
            View::SensorStatus(status) => Some(status),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
