pub(crate) mod activity_goal;
mod control;
mod dialogue;
mod judgement;
mod overview;
mod plugin_host;
mod plugins;
pub(crate) mod resume;
#[cfg(windows)]
mod session_watch;
mod suggestions;
mod today;
#[cfg(windows)]
pub(crate) use today::foreground_review::run as foreground_judgements;
#[cfg(windows)]
pub(crate) use today::wrap_up::run as focus_wrap_up;
mod top_brain;
mod weekly_counts;

use crate::coarse_sensing::{CoarseSignals, POWER, TransitionDetector, WIFI, permission_status};
use crate::mcp_stdio::{clock, session};
use control::{Control, Flight, Gate};
use cyberspine_agent::{
    Error, ResidentController,
    resident::{
        Clock, DailyActivitySnapshot, DropAudit, LifecycleState, PendingReviews, Session, SourceId,
        desktop::{
            EscalationDraftAvailability, POLL_INTERVAL, PerceptionTickAge, PollSelection,
            SituationSignals, WakeReason,
        },
    },
};
use cyberspine_app::workspace_review::{WorkspaceBinding, WorkspaceRegistration, WorkspaceReviews};
use cyberspine_cognition::wake_gate::situation::{
    SituationAssessment, SituationDecision, SituationReason, SituationTelemetry, SustainedDuration,
};
use cyberspine_cognition::wake_gate::{Activity, CoarseContext, Connectivity, Power, SessionLock};
use cyberspine_core::Availability;
use cyberspine_core::review::Status;
use cyberspine_ipc::today::{PluginState, SensorSwitches, history::GapReason};
use cyberspine_ipc::{
    ActionReceipt, ApprovalFailure, ApprovalHandler, ConsoleShutdown, ControlRevision, DailyCount,
    DailyCountsBucket, DailyCountsProvider, DailyFocusProvider, DailyFocusSummary,
    DismissalActionKind, DismissalFailure, DismissalHandler, DismissalRequest, DraftAbsenceReason,
    DraftAbsenceReasonProvider, EscalationDraftCategory, EscalationDraftProvider,
    EscalationDraftReason, EscalationDraftSummary, EscalationDurationBucket, JudgementRound,
    Listener, PendingReviewItem, PerceptionFreshness, PerceptionHeartbeatProvider, ReadServer,
    ReviewExpiryBucket, ReviewFeedProvider, SituationProvider, SituationStatus, StoppableListener,
    TrialReply,
};
use cyberspine_policy::{
    ACTION_OPEN_WORKSPACE,
    sensor_permissions::{SensorOptIn, SensorPermissionRegistry},
};
use cyberspine_topbrain::deepseek::{self, ApiKeyStatus};
use std::{
    io::{Write, stderr, stdout},
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use suggestions::{Mode as SuggestionMode, Suggestions};
use weekly_counts::WeeklyCountsCache;

#[cfg(unix)]
const USAGE: &str = "Usage: cyberspine --agent --serve --ipc DIR [--approvals DB] [--daily-counts-dir PRIVATE_DIR] [--workspace LABEL ABS_DIR]";
#[cfg(windows)]
const USAGE: &str = "Usage: cyberspine --agent --serve --ipc-user-sid SID [--approvals DB] [--daily-counts-dir PRIVATE_DIR] [--sense-foreground|--no-sense-foreground] [--sense-idle|--no-sense-idle] [--sense-wifi|--no-sense-wifi] [--sense-power|--no-sense-power] [--sense-screen|--no-sense-screen] [--record-foreground-judgement] [--workspace LABEL ABS_DIR] [--resume-workspace-after-lock APP.exe | --resume-workspace-for APP.exe LABEL ABS_DIR ...] [--suggest-workspace-on-unlock] [--suggest-workspace-on-return APP.exe] [--approve-deepseek-brief AVAILABILITY | --approve-deepseek-judgement AVAILABILITY]";

pub(super) const WINDOWS_ENDPOINT_FLAG: &str = "--ipc-user-sid";

pub(super) struct Options {
    pub(super) foreground: Option<bool>,
    pub(super) idle: Option<bool>,
    pub(super) sense_wifi: Option<bool>,
    pub(super) sense_power: Option<bool>,
    pub(super) sense_screen: bool,
    record_foreground_judgement: bool,
    workspace_on_return: Option<String>,
    endpoint: String,
    pub(super) approvals: Option<PathBuf>,
    pub(super) daily_counts_dir: Option<PathBuf>,
    workspaces: Vec<WorkspaceRegistration>,
    suggest_workspace_on_unlock: bool,
    resume_workspace_app: Option<String>,
    resume_workspaces: Vec<WorkspaceBinding>,
    deepseek_approval: Option<Availability>,
    judgement_approval: Option<judgement::LaunchApproval>,
}

enum BindError {
    AlreadyRunning,
    PrivateEndpoint,
    #[cfg(windows)]
    Provisioning,
    #[cfg(windows)]
    UiPublication(std::io::Error),
}

impl BindError {
    fn report(self) -> ExitCode {
        match self {
            Self::AlreadyRunning => {
                eprintln!("Local agent already running");
                #[cfg(windows)]
                return ExitCode::from(crate::launcher::ALREADY_RUNNING);
            }
            Self::PrivateEndpoint => eprintln!("Cannot bind private IPC endpoint"),
            #[cfg(windows)]
            Self::Provisioning => {
                eprintln!("Cannot read IPC provisioning from the trusted launcher");
            }
            #[cfg(windows)]
            Self::UiPublication(error) => {
                eprintln!(
                    "Cannot publish desktop resident Ui token ({})",
                    error.kind()
                );
            }
        }
        ExitCode::FAILURE
    }
}

impl Options {
    pub(super) fn parse(args: &[String], endpoint_flag: &str) -> Option<Self> {
        let options = Self::parse_arguments(args, endpoint_flag)?;
        options.valid_combination().then_some(options)
    }

    #[cfg(any(windows, test))]
    pub(super) fn has_cli_workspace(&self) -> bool {
        !self.workspaces.is_empty()
            || self.resume_workspace_app.is_some()
            || !self.resume_workspaces.is_empty()
    }

    pub(super) fn parse_arguments(args: &[String], endpoint_flag: &str) -> Option<Self> {
        use cyberspine_agent::resident::workspace_registrations::valid_app;

        let windows = endpoint_flag == WINDOWS_ENDPOINT_FLAG;
        let mut endpoint = None;
        let mut options = Self {
            foreground: None,
            idle: None,
            sense_wifi: None,
            sense_power: None,
            sense_screen: false,
            record_foreground_judgement: false,
            workspace_on_return: None,
            endpoint: String::new(),
            approvals: None,
            daily_counts_dir: None,
            workspaces: Vec::new(),
            suggest_workspace_on_unlock: false,
            resume_workspace_app: None,
            resume_workspaces: Vec::new(),
            deepseek_approval: None,
            judgement_approval: None,
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                flag if flag == endpoint_flag && endpoint.is_none() => {
                    endpoint = Some(args.next()?.clone());
                }
                "--approvals" if options.approvals.is_none() => {
                    options.approvals = Some(PathBuf::from(args.next()?));
                }
                "--daily-counts-dir" if options.daily_counts_dir.is_none() => {
                    let directory = args.next()?;
                    if directory.is_empty() {
                        return None;
                    }
                    options.daily_counts_dir = Some(PathBuf::from(directory));
                }
                "--workspace" => options.workspaces.push(WorkspaceRegistration {
                    display_name: args.next()?.clone(),
                    path: PathBuf::from(args.next()?),
                }),
                "--suggest-workspace-on-unlock"
                    if windows && !options.suggest_workspace_on_unlock =>
                {
                    options.suggest_workspace_on_unlock = true;
                }
                "--resume-workspace-after-lock"
                    if windows && options.resume_workspace_app.is_none() =>
                {
                    let app = args.next()?;
                    if !valid_app(app) {
                        return None;
                    }
                    options.resume_workspace_app = Some(app.clone());
                }
                "--resume-workspace-for" if windows => {
                    let app = args.next()?;
                    let display_name = args.next()?;
                    let path = PathBuf::from(args.next()?);
                    if !valid_app(app)
                        || options.resume_workspaces.iter().any(|binding| {
                            binding.app.eq_ignore_ascii_case(app)
                                || binding
                                    .registration
                                    .display_name
                                    .trim()
                                    .eq_ignore_ascii_case(display_name.trim())
                        })
                    {
                        return None;
                    }
                    options.resume_workspaces.push(WorkspaceBinding {
                        app: app.clone(),
                        registration: WorkspaceRegistration {
                            display_name: display_name.clone(),
                            path,
                        },
                    });
                }
                "--approve-deepseek-brief"
                | "--approve-deepseek-judgement"
                | "--approve-deepseek-judgement-for"
                    if windows
                        && options.deepseek_approval.is_none()
                        && options.judgement_approval.is_none() =>
                {
                    let app = if arg == "--approve-deepseek-judgement-for" {
                        let app = args.next()?;
                        if !valid_app(app) {
                            return None;
                        }
                        Some(app.clone())
                    } else {
                        None
                    };
                    let availability = match args.next()?.as_str() {
                        "observed" => Availability::Observed,
                        "temporarily_unavailable" => Availability::TemporarilyUnavailable,
                        "unavailable" => Availability::Unavailable,
                        _ => return None,
                    };
                    if arg == "--approve-deepseek-brief" {
                        options.deepseek_approval = Some(availability);
                    } else {
                        options.judgement_approval =
                            Some(judgement::LaunchApproval { availability, app });
                    }
                }
                "--sense-foreground" if windows => options.foreground = Some(true),
                "--no-sense-foreground" if windows => options.foreground = Some(false),
                "--sense-idle" if windows => options.idle = Some(true),
                "--no-sense-idle" if windows => options.idle = Some(false),
                "--sense-screen" if windows => options.sense_screen = true,
                "--no-sense-screen" if windows => options.sense_screen = false,
                "--sense-wifi" if windows && options.sense_wifi.is_none() => {
                    options.sense_wifi = Some(true);
                }
                "--no-sense-wifi" if windows && options.sense_wifi.is_none() => {
                    options.sense_wifi = Some(false);
                }
                "--sense-power" if windows && options.sense_power.is_none() => {
                    options.sense_power = Some(true);
                }
                "--no-sense-power" if windows && options.sense_power.is_none() => {
                    options.sense_power = Some(false);
                }
                "--record-foreground-judgement" if windows => {
                    options.record_foreground_judgement = true;
                }
                "--suggest-workspace-on-return"
                    if windows && options.workspace_on_return.is_none() =>
                {
                    let app = args.next()?;
                    if !valid_app(app) {
                        return None;
                    }
                    options.workspace_on_return = Some(app.clone());
                }
                _ => return None,
            }
        }
        options.endpoint = endpoint?;
        Some(options)
    }

    fn valid_combination(&self) -> bool {
        let scoped_judgement = self
            .judgement_approval
            .as_ref()
            .is_some_and(|approval| approval.app.is_some());
        if scoped_judgement
            && (self.workspaces.len() != 1
                || self.foreground == Some(false)
                || self.idle == Some(false))
        {
            return false;
        }
        let legacy_resume = self.resume_workspace_app.is_some();
        let mapped_resume = !self.resume_workspaces.is_empty();
        if (self.record_foreground_judgement
            && (self.foreground == Some(false) || self.idle == Some(false)))
            || (self.suggest_workspace_on_unlock && !(legacy_resume || mapped_resume))
            || (legacy_resume && (mapped_resume || self.workspaces.len() != 1))
            || (mapped_resume && !self.workspaces.is_empty())
            || ((legacy_resume || mapped_resume)
                && (self.foreground == Some(false)
                    || self.idle == Some(false)
                    || self.deepseek_approval.is_some()
                    || self.judgement_approval.is_some()))
        {
            return false;
        }
        if let Some(app) = &self.workspace_on_return {
            let registered = if mapped_resume {
                self.resume_workspaces.iter().any(|binding| {
                    binding.app.eq_ignore_ascii_case(app) && binding.registration.path.is_absolute()
                })
            } else {
                matches!(&self.workspaces[..], [workspace] if workspace.path.is_absolute())
                    && self
                        .resume_workspace_app
                        .as_ref()
                        .is_none_or(|name| name.eq_ignore_ascii_case(app))
            };
            if !registered
                || self.foreground == Some(false)
                || self.idle == Some(false)
                || self.judgement_approval.is_some()
                || self.deepseek_approval.is_some()
            {
                return false;
            }
        }
        true
    }
}

pub fn serve(args: &[String]) -> ExitCode {
    #[cfg(unix)]
    let endpoint_flag = "--ipc";
    #[cfg(windows)]
    let endpoint_flag = WINDOWS_ENDPOINT_FLAG;
    let Some(options) = Options::parse(args, endpoint_flag) else {
        eprintln!("{USAGE}");
        #[cfg(windows)]
        eprintln!(
            "The trusted launcher supplies 32 MCP token bytes followed by 32 Ui token bytes on stdin."
        );
        return ExitCode::from(2);
    };
    let Ok(shutdown) = ConsoleShutdown::install() else {
        eprintln!("Cannot install desktop resident shutdown handler");
        return ExitCode::FAILURE;
    };
    #[cfg(windows)]
    let bound = launcher_tokens().and_then(|tokens| bind(&options.endpoint, tokens));
    #[cfg(unix)]
    let bound = bind(&options.endpoint);
    let server = match bound {
        Ok(server) => server,
        Err(error) => return error.report(),
    };
    #[cfg(windows)]
    let (server, _published_ui_token) = server;
    match run(server, || shutdown.requested(), options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("Desktop resident stopped after a local error");
            ExitCode::FAILURE
        }
    }
}

#[cfg(unix)]
fn bind(dir: &str) -> Result<cyberspine_ipc::Server, BindError> {
    cyberspine_ipc::Server::bind(dir.as_ref()).map_err(|error| match error.kind() {
        std::io::ErrorKind::AddrInUse => BindError::AlreadyRunning,
        _ => BindError::PrivateEndpoint,
    })
}

#[cfg(windows)]
pub(super) fn serve_managed(
    options: Options,
    tokens: [[u8; 32]; 2],
    stopping: impl Fn() -> bool + Sync,
) -> ExitCode {
    if stopping() {
        return ExitCode::SUCCESS;
    }
    let (server, _published_ui_token) = match bind(&options.endpoint, tokens) {
        Ok(bound) => bound,
        Err(error) => {
            let code = match &error {
                BindError::AlreadyRunning => crate::launcher::ALREADY_RUNNING,
                BindError::UiPublication(_) => 13,
                _ => 12,
            };
            let _ = error.report();
            return ExitCode::from(code);
        }
    };
    match run(server, stopping, options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("Desktop resident stopped after a local error");
            ExitCode::from(14)
        }
    }
}

#[cfg(windows)]
fn launcher_tokens() -> Result<[[u8; 32]; 2], BindError> {
    use std::io::{IsTerminal, stdin};

    let input = stdin().lock();
    if input.is_terminal() {
        return Err(BindError::Provisioning);
    }
    crate::launcher::read_provisioning(input).map_err(|_| BindError::Provisioning)
}

#[cfg(windows)]
fn bind(
    sid: &str,
    [mcp, ui]: [[u8; 32]; 2],
) -> Result<
    (
        cyberspine_ipc::windows::Server,
        cyberspine_ipc::windows::PublishedUiToken,
    ),
    BindError,
> {
    use cyberspine_ipc::windows::{BindPipeError, Server, publish_ui_token};
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

    let server = Server::bind_desktop_pipe(sid, mcp, ui).map_err(|error| match error {
        BindPipeError::AlreadyRunning(_) if resident_is_running() => BindError::AlreadyRunning,
        _ => BindError::PrivateEndpoint,
    })?;
    // Fresh tokens give each launch different pipe names. The per-user discovery
    // lock is the single-owner gate for a discoverable desktop resident.
    let published_ui_token = publish_ui_token(&ui).map_err(|error| {
        if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) && resident_is_running() {
            BindError::AlreadyRunning
        } else {
            BindError::UiPublication(error)
        }
    })?;
    Ok((server, published_ui_token))
}

#[cfg(windows)]
fn resident_is_running() -> bool {
    use cyberspine_ipc::{
        Role,
        windows::{Client, read_ui_token, resident_image_verifier},
    };

    let Ok(token) = read_ui_token() else {
        return false;
    };
    let Ok(verify) = std::env::current_exe().and_then(resident_image_verifier) else {
        return false;
    };
    Client::open_pipe(Role::Ui, token, verify).probe()
}

type Host = ResidentController<Vec<DropAudit>>;

enum LiveReviewFailure {
    Blocked,
    Locked,
    SessionUnknown,
    Unavailable,
}

struct DesktopProviders<F> {
    host: Arc<Mutex<Host>>,
    reviews: Option<Arc<Mutex<WorkspaceReviews>>>,
    observe: F,
}

impl<F> DesktopProviders<F>
where
    F: Fn() -> Option<(Clock, Session)> + Send + Sync,
{
    fn with_live_reviews<T>(
        &self,
        use_reviews: impl FnOnce(&mut WorkspaceReviews, i64) -> Result<T, DismissalFailure>,
    ) -> Result<T, DismissalFailure> {
        self.with_review_context(use_reviews)
            .map_err(|failure| match failure {
                LiveReviewFailure::Blocked | LiveReviewFailure::Locked => DismissalFailure::Denied,
                LiveReviewFailure::Unavailable | LiveReviewFailure::SessionUnknown => {
                    DismissalFailure::Unavailable
                }
            })?
    }

    fn with_review_context<T>(
        &self,
        use_reviews: impl FnOnce(&mut WorkspaceReviews, i64) -> T,
    ) -> Result<T, LiveReviewFailure> {
        use LiveReviewFailure::{Blocked, Locked, SessionUnknown, Unavailable};

        let reviews = self.reviews.as_ref().ok_or(Unavailable)?;
        // Polling takes the same locks in this order.
        let host = self.host.lock().map_err(|_| Unavailable)?;
        let mut reviews = reviews.lock().map_err(|_| Unavailable)?;
        if host.policy().state() != LifecycleState::Running {
            return Err(Blocked);
        }
        let (now, session) = (self.observe)().ok_or(Unavailable)?;
        match session {
            Session::Unknown => return Err(SessionUnknown),
            Session::Locked => return Err(Locked),
            Session::Unlocked => {}
        }
        if host.policy().recovery().is_some() || !host.policy().may_collect(SourceId::ForegroundApp)
        {
            return Err(Blocked);
        }
        if host
            .policy()
            .high_water_ms()
            .is_some_and(|ms| now.unix_ms < ms)
        {
            return Err(Unavailable);
        }
        Ok(use_reviews(&mut reviews, now.unix_ms))
    }

    fn live_idle_host(&self) -> Option<(MutexGuard<'_, Host>, Clock)> {
        let host = self.host.lock().ok()?;
        let now = self.observe_live_idle(&host)?;
        Some((host, now))
    }

    fn observe_live_idle(&self, host: &Host) -> Option<Clock> {
        if !host.policy().may_collect(SourceId::IdleTime) {
            return None;
        }
        Self::live_idle_clock(host, (self.observe)()?)
    }

    fn live_idle_clock(host: &Host, (now, session): (Clock, Session)) -> Option<Clock> {
        let policy = host.policy();
        if session != Session::Unlocked
            || policy.recovery().is_some()
            || !policy.may_collect(SourceId::IdleTime)
            || !now.valid_offset()
            || policy.high_water_ms().is_some_and(|ms| now.unix_ms < ms)
        {
            return None;
        }
        Some(now)
    }
}

impl<F, M> DismissalHandler for DesktopStatusProviders<F, M>
where
    F: Fn() -> Option<(Clock, Session)> + Send + Sync,
    M: Fn() -> i64 + Send + Sync,
{
    fn dismiss(&self, request: DismissalRequest) -> Result<(), DismissalFailure> {
        if request.action_kind.as_str() != ACTION_OPEN_WORKSPACE {
            return Err(DismissalFailure::Denied);
        }
        self.desktop.with_live_reviews(|reviews, now| {
            if reviews.dismiss(request.proposal_id, now, (self.monotonic_ms)())? {
                let _ = writeln!(
                    stderr().lock(),
                    "Desktop review dismissal recorded kind={ACTION_OPEN_WORKSPACE}"
                );
            }
            Ok(())
        })
    }

    fn reject(&self, request: DismissalRequest) -> Result<(), DismissalFailure> {
        if request.action_kind.as_str() != ACTION_OPEN_WORKSPACE {
            return Err(DismissalFailure::Denied);
        }
        self.desktop.with_live_reviews(|reviews, now| {
            if reviews.reject(request.proposal_id, now, (self.monotonic_ms)())? {
                let _ = writeln!(
                    stderr().lock(),
                    "Desktop review rejection recorded kind={ACTION_OPEN_WORKSPACE}"
                );
            }
            Ok(())
        })
    }
}

impl<F> ApprovalHandler for DesktopProviders<F>
where
    F: Fn() -> Option<(Clock, Session)> + Send + Sync,
{
    fn approve(&self, proposal_id: u128) -> Result<ActionReceipt, ApprovalFailure> {
        self.with_live_reviews(|reviews, now| Ok(reviews.approve_legacy(proposal_id, now)))
            .map_err(|failure| match failure {
                DismissalFailure::Denied => ApprovalFailure::Blocked,
                _ => ApprovalFailure::Unavailable,
            })?
    }

    fn approve_winui(
        &self,
        proposal_id: u128,
        check: &mut dyn FnMut() -> Result<(), ApprovalFailure>,
    ) -> Result<ActionReceipt, ApprovalFailure> {
        self.with_review_context(|reviews, now| reviews.approve_checked(proposal_id, now, check))
            .map_err(|failure| match failure {
                LiveReviewFailure::Blocked => ApprovalFailure::Blocked,
                LiveReviewFailure::Locked => ApprovalFailure::ScreenLocked,
                LiveReviewFailure::SessionUnknown => ApprovalFailure::ContextUnverified,
                LiveReviewFailure::Unavailable => ApprovalFailure::Unavailable,
            })?
    }

    fn recent_judgements(&self) -> Option<Vec<JudgementRound>> {
        self.reviews.as_ref()?.lock().ok()?.recent_judgements().ok()
    }

    fn judgement_history(&self) -> Option<Vec<JudgementRound>> {
        self.reviews.as_ref()?.lock().ok()?.judgement_history().ok()
    }

    fn recent_receipts(&self) -> Option<Vec<ActionReceipt>> {
        self.with_live_reviews(|reviews, _| Ok(reviews.recent_receipts()))
            .ok()?
            .ok()
    }
}

impl<F> ReviewFeedProvider for DesktopProviders<F>
where
    F: Fn() -> Option<(Clock, Session)> + Send + Sync,
{
    fn start_confirmation_trial(&self) -> TrialReply {
        self.with_live_reviews(|reviews, now| Ok(reviews.start_trial(now)))
            .unwrap_or(TrialReply::Unavailable)
    }

    fn pending_reviews(&self) -> Option<Vec<PendingReviewItem>> {
        self.with_live_reviews(|reviews, now| {
            reviews.refresh_proactivity(now);
            let cards = reviews
                .confirmations(now)
                .map_err(|_| DismissalFailure::Unavailable)?;
            let mut items = cards
                .into_iter()
                .filter_map(|card| {
                    let review = card.confirmation.review;
                    let Status::Pending { remaining } = review.status else {
                        return None;
                    };
                    Some(PendingReviewItem {
                        proposal_id: review.identity.proposal_id,
                        trial: card.trial.cloned(),
                        details: Some(card.details),
                        target_label: card
                            .confirmation
                            .display_name
                            .filter(|label| label.len() <= cyberspine_ipc::MAX_REVIEW_LABEL_BYTES)
                            .map(str::to_owned),
                        approve_enabled: card.blocked.is_none()
                            && card.confirmation.display_name.is_some(),
                        action_kind: DismissalActionKind::OpenWorkspace,
                        expiry_bucket: if remaining <= Duration::from_secs(60) {
                            ReviewExpiryBucket::OneMinuteOrLess
                        } else {
                            ReviewExpiryBucket::OverOneMinute
                        },
                    })
                })
                .collect::<Vec<_>>();
            items.extend(
                reviews
                    .suggestion_hints(now)
                    .into_iter()
                    .take(cyberspine_ipc::MAX_PENDING_REVIEW_ITEMS.saturating_sub(items.len())),
            );
            Ok(items)
        })
        .ok()
    }
}

impl<F> DailyFocusProvider for DesktopProviders<F>
where
    F: Fn() -> Option<(Clock, Session)> + Send + Sync,
{
    fn daily_focus(&self) -> Option<DailyFocusSummary> {
        let (host, now) = self.live_idle_host()?;
        // IPC re-exports the sensing summary, so every coarse field passes through.
        Some(host.daily_focus(now))
    }
}

impl<F> SituationProvider for DesktopProviders<F>
where
    F: Fn() -> Option<(Clock, Session)> + Send + Sync,
{
    fn situation(&self) -> Option<SituationStatus> {
        let (host, _) = self.live_idle_host()?;
        situation_status(host.desktop_status().situation?)
    }
}

fn situation_status(assessment: SituationAssessment) -> Option<SituationStatus> {
    use SituationDecision::*;
    use SituationReason::*;
    use SituationStatus::*;

    Some(match (assessment.decision, assessment.reason) {
        (Quiet, ContextClear) => QuietContextClear,
        (Quiet, Locked) => QuietLocked,
        (Quiet, LongIdle) => QuietLongIdle,
        (Quiet, ClockNotAdvanced) => QuietClockNotAdvanced,
        (Watch, OfflineObserved) => WatchOfflineObserved,
        (Watch, DismissalCooldown) => WatchDismissalCooldown,
        (Watch, AlreadyEscalated) => WatchAlreadyEscalated,
        (Watch, Recovering) => WatchRecovering,
        (Escalate, OfflineSustained) => EscalateOfflineSustained,
        (Unjudged, UnknownContext) => UnjudgedUnknownContext,
        (Unjudged, EmptyTelemetry) => UnjudgedEmptyTelemetry,
        (Unjudged, UnavailableTelemetry) => UnjudgedUnavailableTelemetry,
        (Unjudged, StaleTelemetry) => UnjudgedStaleTelemetry,
        _ => return None,
    })
}

impl<F> EscalationDraftProvider for DesktopProviders<F>
where
    F: Fn() -> Option<(Clock, Session)> + Send + Sync,
{
    fn escalation_draft(&self) -> Option<EscalationDraftSummary> {
        let (host, now) = self.live_idle_host()?;
        let draft = host.desktop_status().latest_escalation_draft(now)?;
        let (category, reason) = match (draft.advice.situation, draft.advice.reason) {
            (SituationDecision::Escalate, SituationReason::OfflineSustained) => (
                EscalationDraftCategory::Escalate,
                EscalationDraftReason::OfflineSustained,
            ),
            _ => return None,
        };
        // The window describes the outage duration captured when the draft was generated.
        let duration = match draft.advice.duration {
            SustainedDuration::UnderOneMinute => EscalationDurationBucket::UnderOneMinute,
            SustainedDuration::OneMinuteOrMore => EscalationDurationBucket::OneMinuteOrMore,
        };
        Some(EscalationDraftSummary {
            category,
            reason,
            duration,
        })
    }
}

struct DesktopStatusProviders<F, M> {
    desktop: Arc<DesktopProviders<F>>,
    monotonic_ms: M,
}

impl<F, M> PerceptionHeartbeatProvider for DesktopStatusProviders<F, M>
where
    F: Send + Sync,
    M: Fn() -> i64 + Send + Sync,
{
    fn perception_freshness(&self) -> Option<PerceptionFreshness> {
        let host = self.desktop.host.try_lock().ok()?;
        perception_freshness(&host, (self.monotonic_ms)())
    }
}

fn perception_freshness(host: &Host, tick: i64) -> Option<PerceptionFreshness> {
    let policy = host.policy();
    if policy.recovery().is_some()
        || !(policy.may_collect(SourceId::ForegroundApp) || policy.may_collect(SourceId::IdleTime))
    {
        return None;
    }
    Some(match host.perception_tick_age(tick)? {
        PerceptionTickAge::UnderOneSecond | PerceptionTickAge::OneToUnderFiveSeconds => {
            PerceptionFreshness::Recent
        }
        PerceptionTickAge::FiveSecondsOrMore => PerceptionFreshness::Stale,
    })
}

impl<F, M> DraftAbsenceReasonProvider for DesktopStatusProviders<F, M>
where
    F: Fn() -> Option<(Clock, Session)> + Send + Sync,
    M: Fn() -> i64 + Send + Sync,
{
    fn draft_absence_reason(&self) -> Option<DraftAbsenceReason> {
        use EscalationDraftAvailability as Availability;

        let monotonic_ms = (self.monotonic_ms)();
        let availability = match self.desktop.host.try_lock() {
            Ok(host) => {
                let now = self.desktop.observe_live_idle(&host)?;
                let age = host.perception_tick_age(monotonic_ms)?;
                match host.desktop_status().escalation_draft_availability(now) {
                    // A retained draft has its own deadline. Only a recent poll
                    // can establish that an empty holder is current.
                    Availability::None if age.is_stale() => Availability::Unknown,
                    availability => availability,
                }
            }
            Err(_) => Availability::Unreadable,
        };
        Some(match availability {
            Availability::Present => DraftAbsenceReason::Present,
            Availability::None => DraftAbsenceReason::NoDraft,
            Availability::Expired => DraftAbsenceReason::Expired,
            Availability::Unreadable => DraftAbsenceReason::Unreadable,
            Availability::Unknown => DraftAbsenceReason::Unknown,
        })
    }
}

impl<F, M> DailyCountsProvider for DesktopStatusProviders<F, M>
where
    F: Fn() -> Option<(Clock, Session)> + Send + Sync,
    M: Send + Sync,
{
    fn daily_counts(&self) -> Option<DailyCountsBucket> {
        let mut host = self.desktop.host.try_lock().ok()?;
        let now = self.desktop.observe_live_idle(&host)?;
        Some(match host.daily_activity_snapshot(now) {
            DailyActivitySnapshot::NoData => DailyCountsBucket::NoData {},
            DailyActivitySnapshot::Observed(counts) => DailyCountsBucket::Counts {
                rounds: DailyCount::from_capped_count(counts.rounds)?,
                quiet: DailyCount::from_capped_count(counts.quiet)?,
                escalated: DailyCount::from_capped_count(counts.escalated)?,
            },
        })
    }
}

fn attach_desktop_providers<L: Listener>(
    server: ReadServer<L>,
    host: Arc<Mutex<Host>>,
    reviews: Option<Arc<Mutex<WorkspaceReviews>>>,
    observe: impl Fn() -> Option<(Clock, Session)> + Send + Sync + 'static,
    monotonic_ms: impl Fn() -> i64 + Send + Sync + 'static,
    weekly_counts: Arc<WeeklyCountsCache>,
) -> ReadServer<L> {
    let desktop = Arc::new(DesktopProviders {
        host,
        reviews,
        observe,
    });
    let status = Arc::new(DesktopStatusProviders {
        desktop: desktop.clone(),
        monotonic_ms,
    });
    server
        .with_dismissal_handler(status.clone())
        .with_approval_handler(desktop.clone())
        .with_review_feed_provider(desktop.clone())
        .with_daily_focus_provider(desktop.clone())
        .with_situation_provider(desktop.clone())
        .with_perception_heartbeat_provider(status.clone())
        .with_draft_absence_reason_provider(status.clone())
        .with_daily_counts_provider(status)
        .with_weekly_counts_provider(weekly_counts)
        .with_escalation_draft_provider(desktop)
}

fn elapsed_ms(start: Instant) -> i64 {
    start.elapsed().as_millis() as i64
}

// Share only the bucket from the resident's existing selected idle read.
#[cfg(any(windows, test))]
struct DispatchPollSource<S> {
    source: S,
    activity: Arc<Mutex<Activity>>,
}

#[cfg(any(windows, test))]
impl<S: cyberspine_agent::resident::desktop::PollSource>
    cyberspine_agent::resident::desktop::PollSource for DispatchPollSource<S>
{
    fn foreground_app(
        &mut self,
    ) -> Result<String, cyberspine_agent::resident::desktop::PollUnavailable> {
        self.source.foreground_app()
    }

    fn idle_seconds(
        &mut self,
    ) -> Result<u32, cyberspine_agent::resident::desktop::PollUnavailable> {
        let reading = self.source.idle_seconds();
        if let Ok(mut activity) = self.activity.lock() {
            *activity = match reading {
                // Match the resident adapter's 30-second Active boundary.
                Ok(0..=29) => Activity::Active,
                Ok(seconds) => Activity::idle_for(Duration::from_secs(seconds.into())),
                Err(_) => Activity::Unknown,
            };
        }
        reading
    }
}

fn start_host(
    clock: Clock,
    selected: PollSelection,
    activity: Arc<Mutex<Activity>>,
    foreground_input: Arc<Mutex<plugins::ForegroundInput>>,
) -> Result<Host, Error> {
    #[cfg(windows)]
    {
        ResidentController::start_with_desktop(
            clock,
            Vec::new(),
            DispatchPollSource {
                source: plugins::ForegroundSource {
                    native: cyberspine_sensing::desktop::WindowsPollSource,
                    input: foreground_input,
                },
                activity,
            },
            selected,
        )
    }
    #[cfg(unix)]
    {
        let _ = (selected, activity, foreground_input);
        let mut host = ResidentController::new(clock, None, std::time::Duration::ZERO, Vec::new())?;
        host.start(clock);
        Ok(host)
    }
}

struct StopListener<'a>(&'a AtomicBool);

impl Drop for StopListener<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn run<L>(
    server: ReadServer<L>,
    stopping: impl Fn() -> bool + Sync,
    options: Options,
) -> Result<(), Error>
where
    L: StoppableListener + Sync,
    L::Stream: Send,
{
    let initial_clock = clock().ok_or(Error::Unavailable)?;
    let Options {
        foreground,
        idle,
        sense_wifi,
        sense_power,
        sense_screen,
        record_foreground_judgement,
        workspace_on_return,
        approvals,
        daily_counts_dir,
        mut workspaces,
        suggest_workspace_on_unlock,
        resume_workspace_app,
        mut resume_workspaces,
        deepseek_approval,
        judgement_approval,
        ..
    } = options;
    let settings_root = approvals
        .as_deref()
        .and_then(std::path::Path::parent)
        .map(|path| {
            if path.as_os_str().is_empty() {
                std::path::Path::new(".")
            } else {
                path
            }
        });
    #[cfg(windows)]
    let data_root = crate::launcher::prepare_default_dirs(true)
        .inspect_err(|error| eprintln!("Cannot read desktop plugin controls: {error}"))
        .ok();
    #[cfg(not(windows))]
    let data_root: Option<PathBuf> = None;
    let legacy_plugins = plugins::Selection::for_platform(
        data_root.is_some(),
        sense_screen,
        foreground.unwrap_or_default(),
    );
    let plugin_adapter = plugins::Adapter::new(data_root.as_deref(), legacy_plugins);
    #[cfg(windows)]
    let plugin_root = data_root.as_deref();
    #[cfg(unix)]
    let plugin_root = Some(std::path::Path::new(&options.endpoint));
    let mut plugin_host = plugin_root.and_then(|root| {
        let adapters = plugin_adapter.controls().registered();
        plugin_host::PluginHost::open(root, &adapters)
            .inspect_err(|error| eprintln!("plugin_host unavailable: {error:?}"))
            .ok()
    });
    let initial_plugins = plugin_host
        .as_ref()
        .map(|host| plugins::Selection::for_collection(host, initial_clock.unix_ms))
        .unwrap_or_default();
    let (plugin_service, plugin_requests) = plugin_host::PluginService::channel();
    let selected = initial_plugins.desktop_poll(idle.unwrap_or_default());
    let mut permissions = SensorPermissionRegistry::default();
    for (requested, id) in [(sense_wifi, WIFI), (sense_power, POWER)] {
        if requested == Some(true) {
            permissions.enable(
                SensorOptIn::record_explicit(id, initial_clock.unix_ms)
                    .map_err(|_| Error::Unavailable)?,
            );
        }
    }
    let activity = Arc::new(Mutex::new(Activity::Unknown));
    let foreground_input = Arc::new(Mutex::new(plugins::ForegroundInput::default()));
    let host = Arc::new(Mutex::new(
        start_host(
            initial_clock,
            selected,
            activity.clone(),
            foreground_input.clone(),
        )?
        .with_daily_activity_sink(
            daily_counts_dir
                .clone()
                .map(cyberspine_journal::episode::resident_daily_count_sink),
        ),
    ));
    let legacy_resume = resume_workspace_app.is_some();
    if let Some(app) = resume_workspace_app {
        let registration = workspaces.pop().ok_or(Error::Unavailable)?;
        resume_workspaces.push(WorkspaceBinding { app, registration });
    }
    let resume_mapped = !resume_workspaces.is_empty();
    #[cfg(windows)]
    let proactivity_root = data_root.as_deref().or(settings_root);
    #[cfg(not(windows))]
    let proactivity_root = settings_root;
    let approvals = approvals.as_deref();
    // Prepare the review ledger before a later UI opt-in. Reviews still
    // require admitted foreground samples at the point of use.
    let reviews = approvals
        .filter(|_| selected.idle && (foreground != Some(false) || selected.foreground))
        .and_then(|path| {
            if resume_mapped {
                WorkspaceReviews::open_for_resume(path, &resume_workspaces, legacy_resume)
            } else {
                WorkspaceReviews::open(path, &workspaces)
            }
            .inspect_err(|_| eprintln!("Cannot open workspace review ledger"))
            .ok()
        })
        .map(|reviews| {
            let reviews = if let Some(root) = proactivity_root {
                reviews.with_proactivity_root(root.to_path_buf())
            } else {
                reviews
            };
            Arc::new(Mutex::new(reviews))
        });
    let approvals = approvals.and_then(|path| {
        PendingReviews::open(path)
            .inspect_err(|_| eprintln!("Cannot open pending review ledger"))
            .ok()
    });
    // A custom coarse-count directory may be redirected. Keep app names in
    // the launcher's per-user local directory even in that configuration.
    #[cfg(windows)]
    let activity_root = data_root
        .as_ref()
        .map(|root| root.join(crate::launcher::DAILY_COUNTS));
    #[cfg(not(windows))]
    let activity_root = daily_counts_dir.clone();
    // Legacy diagnostic workflows persist explicit lock and gap evidence.
    // The normal usage recorder keeps gap explanations in memory only.
    let app_usage_only = !(record_foreground_judgement
        || resume_mapped
        || workspace_on_return.is_some()
        || suggest_workspace_on_unlock);
    let timeline = activity_root
        .as_deref()
        .filter(|root| cfg!(windows) || today::Timeline::exists(root))
        .and_then(|root| today::Timeline::open_with_scope(root, initial_clock, app_usage_only).ok())
        .map(Arc::new);
    if selected.foreground && timeline.is_none() {
        eprintln!("Cannot open desktop activity history");
    }
    let mut foreground_review = if record_foreground_judgement {
        match timeline.as_deref() {
            Some(timeline) if selected.idle && timeline.enable_foreground_review().is_ok() => {
                Some(today::foreground_review::Review::default())
            }
            _ => {
                eprintln!("无法开启前台变化的判断试记。");
                None
            }
        }
    } else {
        None
    };
    let watch_for_return = workspace_on_return.is_some();
    let mut workspace_return = workspace_on_return.and_then(|app| {
        timeline.as_ref()?;
        let reviews = reviews.as_ref()?.lock().ok()?;
        let target = if resume_mapped {
            reviews.resume_target(&app)?
        } else {
            0
        };
        Some(today::workspace_return::Watch::new(app, target))
    });
    if watch_for_return && workspace_return.is_none() {
        eprintln!("无法读取活动记录或审批记录，未启用切回应用后打开目录的建议。");
    }
    let mut registered_return = today::workspace_return::Watch::registered_apps();
    let start = Instant::now();
    let suggestions = {
        let mut host = host.lock().map_err(|_| Error::Unavailable)?;
        Suggestions::open(
            settings_root.map(std::path::Path::to_path_buf),
            reviews.clone(),
            timeline.is_some()
                && reviews.is_some()
                && (resume_mapped || workspace_return.is_some()),
            suggest_workspace_on_unlock || watch_for_return,
            &mut host,
            initial_clock,
        )?
    };
    let control = Arc::new(Control::new(host.clone(), start)?.with_suggestions(suggestions)?);
    {
        let (_host, mut gate) = control.lock()?;
        gate.plugins = initial_plugins;
        gate.plugin_inventory = plugin_host.as_ref().map(|host| {
            host.inventory(|id| initial_plugins.state(id), false)
                .plugins
        });
        gate.sensor_switches = Some(SensorSwitches {
            idle: None,
            wifi: cfg!(windows).then(|| permissions.is_enabled(WIFI)),
            power: cfg!(windows).then(|| permissions.is_enabled(POWER)),
        });
    }
    let observe = || Some((clock()?, session()));
    // The tray's coarse count reads the same approval ledger as WorkspaceReviews.
    let provider =
        ResidentController::read_running_provider_with_approvals(&host, approvals, observe)?;
    let judgement_mode = judgement_approval.is_some();
    let mut runtime = DesktopLoop {
        worker_pending: false,
        detector: TransitionDetector::default(),
        dispatcher: top_brain::Dispatcher::new(deepseek_approval),
        judgement_approval: judgement_approval.map(Some),
        activity,
        reviews: reviews.clone(),
        revision: control.lock()?.1.revision,
    };
    let automatic_reviews = if resume_mapped || watch_for_return {
        None
    } else {
        reviews.as_deref()
    };
    if suggest_workspace_on_unlock && (reviews.is_none() || timeline.is_none()) {
        eprintln!("无法开启解锁后建议，请检查活动记录和工作目录登记是否可用。");
    }
    let server = if resume_mapped {
        server.with_workspace_resume_handler(Arc::new(resume::Request {
            desktop: DesktopProviders {
                host: host.clone(),
                reviews: reviews.clone(),
                observe,
            },
            timeline: timeline.clone(),
            start,
        }))
    } else {
        server
    };
    let weekly_counts = Arc::new(WeeklyCountsCache::default());
    let overview_reads = Arc::new(overview::Reads {
        control: control.clone(),
        timeline: timeline.clone(),
        start,
    });
    #[cfg(windows)]
    let session_watch = session_watch::SessionWatch::start();
    #[cfg(windows)]
    let observe_codex = session_watch
        .as_ref()
        .map(session_watch::SessionWatch::observer);
    let observe_codex = move || {
        #[cfg(windows)]
        return observe_codex.as_ref()?();
        #[cfg(not(windows))]
        None
    };
    let dialogue = Arc::new(dialogue::Service::new(
        Arc::clone(&host),
        overview_reads.clone(),
        reviews.clone(),
        observe,
        clock,
        observe_codex,
        start,
        data_root.as_deref(),
    ));
    let server = attach_desktop_providers(
        server,
        Arc::clone(&host),
        reviews.clone(),
        observe,
        move || elapsed_ms(start),
        weekly_counts.clone(),
    )
    .with_resident_version(env!("CARGO_PKG_VERSION"))
    .with_plugin_handler(Arc::new(plugin_service))
    .with_control_handler(control.clone())
    .with_dialogue_handler(dialogue.clone())
    .with_today_activity_provider(overview_reads);
    #[cfg(windows)]
    let mut screen =
        plugins::window::ScreenRuntime::start(PluginState::enabled(initial_plugins.window));
    #[cfg(windows)]
    let server = server.with_screen_status_provider(screen.provider(control.clone()));
    let stop_listener = AtomicBool::new(false);
    let (poll_result, listener_result) = thread::scope(|scope| {
        let listener = scope.spawn(|| {
            server.serve_coarse_until(&provider, || {
                stopping() || stop_listener.load(Ordering::Relaxed)
            })
        });
        let poll_result: Result<(), Error> = {
            let _stop = StopListener(&stop_listener);
            println!(
                "Desktop resident running. Foreground enabled: {}. Idle enabled: {}. Screen enabled: {}. {}",
                selected.foreground,
                selected.idle,
                PluginState::enabled(initial_plugins.window),
                permission_status(&permissions)
            );
            let key_status = match deepseek::api_key_status() {
                ApiKeyStatus::Missing => "未配置（未设置或为空）",
                ApiKeyStatus::InvalidFormat => "格式无效，不能用于请求",
                ApiKeyStatus::FormatAccepted => "已配置，格式通过（启动时只查格式）",
            };
            let _ = writeln!(
                stdout().lock(),
                "DeepSeek 密钥（环境变量 {}）：{key_status}。后台读取和发送密钥时不会把值写进日志或文件。\
                 发请求时通过输入管道交给 curl，由它通过 HTTPS 发给 DeepSeek 验证身份。\
                 curl 和 Codex 都不继承这个变量。打开工作目录时，Windows 是否会把变量传给其他进程尚未验证。",
                deepseek::API_KEY_ENV
            );
            let mut provider_work: Option<thread::ScopedJoinHandle<'_, ProviderResult>> = None;
            let work_result = (|| {
                while !stopping() && !listener.is_finished() {
                    if provider_work
                        .as_ref()
                        .is_some_and(|worker| worker.is_finished())
                    {
                        let worker = provider_work.take().expect("finished provider worker");
                        runtime.complete_provider(worker, &control, start)?;
                    }
                    use cyberspine_ipc::plugins::{
                        Failure, Operation, Reply, USAGE_RECORDING, USAGE_WINDOW_TITLES,
                    };
                    let request = plugin_requests
                        .try_recv()
                        .ok()
                        .filter(|request| Instant::now() < request.deadline);
                    let (command, reply_to) = request.map_or((None, None), |request| {
                        (request.command, Some(request.reply))
                    });
                    let now = clock().ok_or(Error::Unavailable)?;
                    let usage_request = command.as_ref().is_some_and(|command| {
                        matches!(command.id.as_str(), USAGE_RECORDING | USAGE_WINDOW_TITLES)
                    });
                    let changing_plugin = command
                        .as_ref()
                        .is_some_and(|command| command.operation != Operation::InspectRecording);
                    let request_error = command.and_then(|command| match plugin_host.as_mut() {
                        Some(host) => host.change(command).err(),
                        None => Some(Failure::Unavailable),
                    });
                    let change_saved = request_error.is_none();
                    #[cfg(windows)]
                    let mut request_error = request_error;
                    let plugin_state = plugin_host
                        .as_ref()
                        .map(|host| plugins::Selection::for_collection(host, now.unix_ms))
                        .unwrap_or_default();
                    let (applied, recording_running) = {
                        let (mut host, mut gate) = control.lock()?;
                        let mut applied = plugin_state;
                        #[cfg(windows)]
                        {
                            let window_enabled =
                                timeline.is_some() && PluginState::enabled(plugin_state.window);
                            let quiescent = screen.set_enabled(window_enabled);
                            if !quiescent || !screen.switch_ready() {
                                applied.window = None;
                                if changing_plugin {
                                    request_error.get_or_insert(if quiescent {
                                        Failure::Unavailable
                                    } else {
                                        Failure::Busy
                                    });
                                }
                            }
                            if timeline.is_none() {
                                applied = applied.without_collection();
                            }
                        }
                        if cfg!(windows) && applied.foreground != gate.plugins.foreground {
                            host.refresh_policy(now);
                            applied.foreground = plugins::apply_foreground(
                                &mut host,
                                &gate,
                                now,
                                applied.foreground,
                            )?;
                        }
                        #[cfg(windows)]
                        if applied.foreground.is_none() {
                            applied = applied.without_collection();
                        }
                        if applied != gate.plugins {
                            for (id, before, after) in [
                                (
                                    plugins::FOREGROUND,
                                    gate.plugins.foreground,
                                    applied.foreground,
                                ),
                                (plugins::WINDOW, gate.plugins.window, applied.window),
                            ] {
                                if before != after {
                                    println!("perception_plugin id={id} state={after:?}");
                                }
                            }
                        }
                        if applied != gate.plugins || reply_to.is_some() {
                            gate.plugin_inventory = plugin_host
                                .as_ref()
                                .map(|host| host.inventory(|id| applied.state(id), false).plugins);
                        }
                        if PluginState::enabled(gate.plugins.foreground)
                            && !PluginState::enabled(applied.foreground)
                            && let Some(timeline) = &timeline
                        {
                            timeline.interrupt(now);
                        }
                        gate.update_plugins(applied);
                        let recording_running =
                            gate.running() && host.policy().may_collect(SourceId::ForegroundApp);
                        (applied, recording_running)
                    };
                    if let Some(reply_to) = reply_to {
                        let mut reply = plugin_host.as_ref().map_or_else(
                            || Reply::failed(Failure::Unavailable),
                            |host| {
                                if usage_request {
                                    return Reply {
                                        usage_recording: Some(
                                            host.usage_recording(applied, recording_running),
                                        ),
                                        ..Reply::default()
                                    };
                                }
                                host.store_inventory(|id| {
                                    #[cfg(windows)]
                                    if id == plugins::WINDOW && !screen.switch_ready() {
                                        return None;
                                    }
                                    applied.state(id)
                                })
                            },
                        );
                        reply.operation_applied = changing_plugin && change_saved;
                        reply.error = request_error.or(reply.error);
                        let _ = reply_to.send(reply);
                    }
                    #[cfg(windows)]
                    if let Some(watch) = &session_watch {
                        watch.pump();
                    }
                    #[cfg(windows)]
                    let session_generation =
                        session_watch.as_ref().map_or(0, |watch| watch.generation());
                    #[cfg(not(windows))]
                    let session_generation = 0;
                    #[cfg(windows)]
                    let mut screen_ticked = false;
                    let mut activity_ticked = false;
                    let mut process_ticked = false;
                    let mut unlock_reply = None;
                    runtime.worker_pending = provider_work.is_some();
                    let tick = runtime.prepare_tick(
                        &control,
                        || elapsed_ms(start),
                        clock,
                        |host, detector, activity, now, tick, gate, approved_judgement| {
                            let revision = gate.sensing_revision;
                            let foreground_enabled = PluginState::enabled(gate.plugins.foreground);
                            let window_enabled = PluginState::enabled(gate.plugins.window);
                            let session = if foreground_enabled || selected.idle || window_enabled {
                                session()
                            } else {
                                Session::Unknown
                            };
                            process_ticked = true;
                            let input = if let Some(plugins) = &mut plugin_host {
                                // Validate and stop even if the process package has disappeared.
                                let uses_process = plugins.uses_process();
                                let app = plugins.tick_process(
                                    now.unix_ms,
                                    session == Session::Unlocked
                                        && foreground_enabled
                                        && host.policy().may_collect(SourceId::ForegroundApp),
                                    Some((gate.sensing_revision, session_generation)),
                                );
                                if uses_process {
                                    plugins::ForegroundInput::process(app)
                                } else {
                                    plugins::ForegroundInput::Native
                                }
                            } else {
                                plugins::ForegroundInput::Native
                            };
                            if session != Session::Unlocked
                                && let Some(settings) = gate.suggestions.as_mut()
                            {
                                settings.cancel_review();
                            }
                            #[cfg(windows)]
                            {
                                screen_ticked = true;
                                if window_enabled
                                    && foreground_enabled
                                    && host.policy().may_collect(SourceId::ForegroundApp)
                                    && plugin_host
                                        .as_ref()
                                        .is_some_and(|host| host.foreground_ready())
                                {
                                    gate.plugins.poll_window(|| {
                                        screen.tick(now.unix_ms, session, gate.sensing_revision);
                                    });
                                } else {
                                    screen.suspend();
                                }
                            }
                            *foreground_input.lock().map_err(|_| Error::Unavailable)? = input;
                            let signals = CoarseSignals::poll(&permissions);
                            let situation_signals = signals.situation_signals();
                            gate.recent.observe_sensors(
                                tick,
                                cyberspine_ipc::today::LiveSensors {
                                    idle_enabled: host.policy().enabled(SourceId::IdleTime),
                                    wifi_enabled: signals.wifi.is_some(),
                                    wifi_connected: match situation_signals.connectivity {
                                        Connectivity::Online => Some(true),
                                        Connectivity::Offline => Some(false),
                                        Connectivity::Unknown => None,
                                    },
                                    power_enabled: signals.power.is_some(),
                                    power_on_battery: match situation_signals.power {
                                        Power::Battery => Some(true),
                                        Power::Ac => Some(false),
                                        Power::Unknown => None,
                                    },
                                    screen_enabled: gate.plugins.window.map(|_| window_enabled),
                                    observed_ms: Some(now.unix_ms),
                                },
                            );
                            let poll = if judgement_mode {
                                poll_for_judgement(
                                    host,
                                    now,
                                    tick,
                                    session,
                                    situation_signals,
                                    activity,
                                    approved_judgement,
                                )
                            } else {
                                poll(
                                    host,
                                    now,
                                    tick,
                                    session,
                                    situation_signals,
                                    automatic_reviews,
                                    activity,
                                )
                            };
                            let poll = poll.inspect_err(|_| {
                                if let Some(timeline) = &timeline {
                                    let reason = if foreground_enabled
                                        && host.policy().may_collect(SourceId::ForegroundApp)
                                    {
                                        GapReason::PollFailed
                                    } else {
                                        GapReason::ForegroundDisabled
                                    };
                                    timeline.observe(
                                        now,
                                        tick,
                                        revision,
                                        Some(today::Reading::Unavailable(reason)),
                                    );
                                }
                            })?;
                            let foreground = (session == Session::Unlocked)
                                .then(|| host.foreground_at(tick))
                                .flatten();
                            if let Some(plugin_host) = &mut plugin_host {
                                if session == Session::Unlocked {
                                    #[cfg(windows)]
                                    if window_enabled && let Some(available) = screen.availability()
                                    {
                                        plugin_host.observe(
                                            plugins::WINDOW,
                                            now.unix_ms,
                                            available,
                                        );
                                    }
                                    if foreground_enabled && !plugin_host.uses_process() {
                                        plugin_host.observe(
                                            plugins::FOREGROUND,
                                            now.unix_ms,
                                            foreground.is_some(),
                                        );
                                    }
                                } else {
                                    plugin_host.clear_live();
                                }
                            }
                            gate.recent.observe(now, tick, foreground);
                            let situation = (session == Session::Unlocked
                                && host.policy().may_collect(SourceId::IdleTime))
                            .then(|| poll.assessment.and_then(situation_status))
                            .flatten();
                            gate.recent.observe_situation(now, situation);
                            let skipped_poll = session == Session::Unlocked
                                && !host.desktop_polled_at(tick)
                                && host.perception_tick_age(tick)
                                    == Some(PerceptionTickAge::UnderOneSecond);
                            activity_ticked = foreground_enabled && timeline.is_some();
                            if foreground_enabled
                                && !skipped_poll
                                && let Some(timeline) = &timeline
                            {
                                let reading = if !host.policy().may_collect(SourceId::ForegroundApp)
                                {
                                    Some(today::Reading::Unavailable(GapReason::ForegroundDisabled))
                                } else {
                                    match session {
                                        Session::Locked => Some(today::Reading::Locked),
                                        Session::Unlocked => {
                                            today::unlocked_reading(poll.telemetry, foreground)
                                        }
                                        Session::Unknown => Some(today::Reading::Unavailable(
                                            GapReason::SessionUnavailable,
                                        )),
                                    }
                                };
                                let idle_observed =
                                    matches!(poll.telemetry, SituationTelemetry::Sample { .. });
                                let active_app = matches!(reading, Some(today::Reading::App(_)));
                                let suggestion_mode = gate
                                    .suggestions
                                    .as_ref()
                                    .map_or(SuggestionMode::Off, |settings| settings.mode(host));
                                let (unlock_enabled, return_enabled) = suggestion_mode
                                    .triggers(suggest_workspace_on_unlock, watch_for_return);
                                let may_suggest = poll.blocked.is_none()
                                    && host.policy().may_collect(SourceId::ForegroundApp)
                                    && host.policy().may_collect(SourceId::IdleTime);
                                let resume_reviews = reviews.as_deref().filter(|_| {
                                    may_suggest
                                        && resume_mapped
                                        && unlock_enabled
                                        && (!active_app || idle_observed)
                                });
                                if let Some(reviews) = resume_reviews {
                                    let lock = timeline
                                        .observe_and_match_unlock(now, tick, revision, reading);
                                    if let Some(lock) = lock {
                                        unlock_reply =
                                            Some(resume::on_unlock(reviews, now, tick, lock));
                                    }
                                } else {
                                    timeline.observe(now, tick, revision, reading);
                                }
                                if return_enabled && let Some(reviews) = reviews.as_deref() {
                                    let watch = if suggestion_mode == SuggestionMode::Enabled
                                        && resume_mapped
                                    {
                                        Some(&mut registered_return)
                                    } else {
                                        workspace_return.as_mut()
                                    };
                                    if let Some(watch) = watch {
                                        watch.consider(timeline, host, reviews, &poll, session)?;
                                    }
                                }
                                if let Some(review) = &mut foreground_review {
                                    if host.policy().enabled(SourceId::ForegroundApp)
                                        && host.policy().enabled(SourceId::IdleTime)
                                    {
                                        let wake = (active_app && idle_observed)
                                            .then(|| host.desktop_status().wake_decision)
                                            .flatten();
                                        timeline
                                            .review_foreground(review, now, tick, revision, wake);
                                    } else {
                                        review.cancel();
                                    }
                                }
                            }
                            if let Some(root) = &daily_counts_dir {
                                weekly_counts.refresh(root, now);
                            }
                            let availability = signals.availability();
                            signals.emit_transitions(detector, tick, now.unix_ms, |line| {
                                println!("{line}")
                            });
                            Ok((poll, availability))
                        },
                        || {
                            std::env::var_os(cyberspine_topbrain::deepseek::API_KEY_ENV)
                                .is_some_and(|key| !key.is_empty())
                        },
                    )?;
                    if let Some(reply) = unlock_reply {
                        resume::explain_unlock(reply);
                    }
                    #[cfg(windows)]
                    if !screen_ticked {
                        screen.suspend();
                    }
                    if !process_ticked && let Some(plugins) = &mut plugin_host {
                        plugins.tick_process(now.unix_ms, false, None);
                        *foreground_input.lock().map_err(|_| Error::Unavailable)? =
                            plugins::ForegroundInput::process(None);
                    }
                    if !activity_ticked && let Some(plugin_host) = &mut plugin_host {
                        // prepare_tick skips its closure while the resident is paused.
                        // Do not retain live signals after a global stop.
                        if !control.lock()?.1.running() {
                            plugin_host.clear_live();
                        }
                    }
                    if !activity_ticked && let (Some(timeline), Some(now)) = (&timeline, clock()) {
                        let (_host, gate) = control.lock()?;
                        let reason = match gate.state() {
                            cyberspine_ipc::ControlState::Running => GapReason::ForegroundDisabled,
                            cyberspine_ipc::ControlState::Paused
                            | cyberspine_ipc::ControlState::Pausing => GapReason::Paused,
                            cyberspine_ipc::ControlState::Unavailable => GapReason::MissingEvidence,
                        };
                        timeline.observe(
                            now,
                            elapsed_ms(start),
                            gate.sensing_revision,
                            Some(today::Reading::Unavailable(reason)),
                        );
                    }
                    if !activity_ticked && let Some(review) = &mut foreground_review {
                        review.cancel();
                    }
                    if let Some((work, flight)) = tick {
                        debug_assert!(provider_work.is_none());
                        let control = control.clone();
                        let reviews = reviews.clone();
                        let revision = flight.revision;
                        let dispatcher = std::mem::replace(
                            &mut runtime.dispatcher,
                            top_brain::Dispatcher::new(None),
                        );
                        provider_work = Some(scope.spawn(move || {
                            let mut dispatcher = dispatcher;
                            match work {
                                DesktopWork::Diagnostic(work) => {
                                    work.run(&control, start, flight, &mut dispatcher)?;
                                }
                                DesktopWork::Judgement(round) => {
                                    let reviews = reviews.as_deref().ok_or(Error::Unavailable)?;
                                    round.run(&control, start, flight, reviews)?;
                                }
                            }
                            Ok((revision, dispatcher))
                        }));
                    }
                    #[cfg(windows)]
                    if let Some(watch) = &session_watch {
                        watch.wait(POLL_INTERVAL);
                        continue;
                    }
                    thread::sleep(POLL_INTERVAL);
                }
                Ok(())
            })();
            if let Some(plugins) = &mut plugin_host {
                plugins.stop_process(clock().map_or(0, |now| now.unix_ms));
            }
            let drained = if let Some(worker) = provider_work.take() {
                if let Ok((_host, mut gate)) = control.lock() {
                    gate.invalidate();
                }
                runtime.complete_provider(worker, &control, start)
            } else {
                Ok(())
            };
            work_result.and(drained)
        };
        (poll_result, listener.join())
    });
    if let Some(now) = clock() {
        if let Some(timeline) = &timeline {
            timeline.stop(now);
        }
        host.lock().map_err(|_| Error::Unavailable)?.stop(now);
    }
    poll_result?;
    listener_result
        .map_err(|_| Error::Unavailable)?
        .map_err(|_| Error::Unavailable)
}

enum DesktopWork {
    Diagnostic(top_brain::Dispatch),
    Judgement(judgement::Round),
}

type ProviderResult = Result<(ControlRevision, top_brain::Dispatcher), Error>;

struct DesktopLoop {
    worker_pending: bool,
    detector: TransitionDetector,
    dispatcher: top_brain::Dispatcher,
    judgement_approval: Option<Option<judgement::LaunchApproval>>,
    activity: Arc<Mutex<Activity>>,
    reviews: Option<Arc<Mutex<WorkspaceReviews>>>,
    revision: ControlRevision,
}

impl DesktopLoop {
    fn complete_provider(
        &mut self,
        worker: thread::ScopedJoinHandle<'_, ProviderResult>,
        control: &Control,
        start: Instant,
    ) -> Result<(), Error> {
        let (revision, mut dispatcher) = worker.join().map_err(|_| Error::Unavailable)??;
        if revision != control.lock()?.1.revision {
            dispatcher.interrupt(elapsed_ms(start));
        }
        self.dispatcher = dispatcher;
        Ok(())
    }

    fn prepare_tick(
        &mut self,
        control: &Control,
        monotonic_ms: impl FnOnce() -> i64,
        clock: impl FnOnce() -> Option<Clock>,
        collect: impl FnOnce(
            &mut Host,
            &mut TransitionDetector,
            &Mutex<Activity>,
            Clock,
            i64,
            &mut Gate,
            bool,
        ) -> Result<(top_brain::Poll, Availability), Error>,
        configured: impl FnOnce() -> bool,
    ) -> Result<Option<(DesktopWork, Flight)>, Error> {
        let (mut host, mut gate) = control.lock()?;
        let now = clock().ok_or(Error::Unavailable)?;
        host.refresh_policy(now);
        gate.sync(&host);
        let tick = monotonic_ms();
        gate.recent.retain(now);
        if self.revision != gate.revision {
            self.revision = gate.revision;
            self.detector = TransitionDetector::default();
            *self.activity.lock().map_err(|_| Error::Unavailable)? = Activity::Unknown;
            self.dispatcher.interrupt(tick.saturating_sub(1));
            if let Some(approval) = &mut self.judgement_approval {
                *approval = None;
            }
        }
        if !gate.running() {
            return Ok(None);
        }
        let (poll, observed) = collect(
            &mut host,
            &mut self.detector,
            &self.activity,
            now,
            tick,
            &mut gate,
            judgement::approval_pending(
                self.judgement_approval.as_ref().and_then(Option::as_ref),
                tick,
            ),
        )?;
        if self.worker_pending || gate.has_flight() {
            return Ok(None);
        }
        if let Some(approval) = &mut self.judgement_approval {
            let Some(reviews) = &self.reviews else {
                return Ok(None);
            };
            let mut reviews = reviews.lock().map_err(|_| Error::Unavailable)?;
            return Ok(judgement::Round::prepare(
                approval,
                poll,
                host.foreground_at(tick),
                observed,
                &mut reviews,
                &mut gate,
            )
            .map(|(work, flight)| (DesktopWork::Judgement(work), flight)));
        }
        let Some(work) = self.dispatcher.prepare_logged(poll, observed, configured) else {
            return Ok(None);
        };
        let mut reviews = self
            .reviews
            .as_ref()
            .map(|reviews| reviews.lock().map_err(|_| Error::Unavailable))
            .transpose()?;
        let flight = gate.begin();
        if let Some(reviews) = reviews.as_deref_mut() {
            reviews.track_dispatch(flight.cancel.clone());
        }
        Ok(Some((DesktopWork::Diagnostic(work), flight)))
    }
}

fn poll(
    host: &mut Host,
    now: Clock,
    tick: i64,
    session: Session,
    signals: SituationSignals,
    reviews: Option<&Mutex<WorkspaceReviews>>,
    activity: &Mutex<Activity>,
) -> Result<top_brain::Poll, Error> {
    let previous = host.desktop_status().wake_decision;
    let mut reviews = reviews
        .map(|reviews| reviews.lock().map_err(|_| Error::Unavailable))
        .transpose()?;
    let admitted = poll_at(host, now, tick, session, signals, reviews.as_deref_mut())?;
    let mut dispatch_poll = dispatch_poll(host, now, tick, session, signals, activity);
    dispatch_poll.dismissal_cooldown = reviews
        .as_ref()
        .is_some_and(|reviews| reviews.dismissal_cooldown_active(tick));
    let wake = host.desktop_status().wake_decision;
    drop(reviews);
    if admitted != 0 {
        println!("Desktop facts admitted: {admitted}");
    }
    if let Some(wake) = wake
        && Some(wake) != previous
    {
        println!("Desktop wake {} ({})", wake.decision(), wake.code());
    }
    Ok(dispatch_poll)
}

fn poll_for_judgement(
    host: &mut Host,
    now: Clock,
    tick: i64,
    session: Session,
    signals: SituationSignals,
    activity: &Mutex<Activity>,
    approved_judgement: bool,
) -> Result<top_brain::Poll, Error> {
    let mut sample = poll(host, now, tick, session, signals, None, activity)?;
    sample.wake_allowed &= if approved_judgement {
        host.take_approved_foreground_judgement(session)?
    } else {
        host.take_active_foreground_review(session)?
    };
    Ok(sample)
}

fn dispatch_poll(
    host: &Host,
    now: Clock,
    tick: i64,
    session: Session,
    signals: SituationSignals,
    activity: &Mutex<Activity>,
) -> top_brain::Poll {
    let status = host.desktop_status();
    let activity = activity
        .lock()
        .map(|mut bucket| std::mem::take(&mut *bucket))
        .unwrap_or_default();
    let blocked = top_brain::session_block(session)
        .or_else(|| {
            host.policy()
                .quiet()
                .then_some(top_brain::BlockReason::QuietHours)
        })
        .or_else(|| {
            host.policy()
                .recovery()
                .is_some()
                .then_some(top_brain::BlockReason::ResidentStatusUnreadable)
        });
    let telemetry = if activity == Activity::Unknown {
        SituationTelemetry::Unavailable
    } else {
        SituationTelemetry::Sample {
            context: CoarseContext {
                activity,
                session_lock: match session {
                    Session::Unlocked => SessionLock::Unlocked,
                    Session::Locked => SessionLock::Locked,
                    Session::Unknown => SessionLock::Unknown,
                },
                connectivity: signals.connectivity,
                power: signals.power,
            },
            // Keep the dispatch window shorter than the resident's live sample lifetime.
            valid_until_ms: tick.saturating_add(2 * POLL_INTERVAL.as_millis() as i64),
        }
    };
    top_brain::Poll {
        now,
        tick,
        telemetry,
        assessment: status.situation,
        wake_allowed: activity != Activity::Unknown
            && matches!(
                status.wake_decision,
                Some(WakeReason::ActiveForeground | WakeReason::Coalesced)
            )
            && host.policy().may_collect(SourceId::IdleTime),
        dismissal_cooldown: false,
        blocked,
    }
}

fn poll_at(
    host: &mut Host,
    clock: Clock,
    monotonic_ms: i64,
    session: Session,
    signals: SituationSignals,
    reviews: Option<&mut WorkspaceReviews>,
) -> Result<usize, Error> {
    let cooling_down = reviews
        .as_ref()
        .is_some_and(|reviews| reviews.dismissal_cooldown_active(monotonic_ms));
    let previous_draft = cooling_down
        .then(|| host.desktop_status().latest_escalation_draft(clock))
        .flatten();
    let admitted = host.poll_with_coarse_signals(clock, monotonic_ms, session, signals)?;
    // A new sustained outage warrants the existing local advisory during
    // workspace cooldown. The card and dispatcher stay gated independently.
    if cooling_down
        && let Some(draft) = host.desktop_status().latest_escalation_draft(clock)
        && Some(draft) != previous_draft
        && draft.advice.reason == SituationReason::OfflineSustained
    {
        let _ = writeln!(
            stderr().lock(),
            "Desktop dismissal cooldown bypass kind={ACTION_OPEN_WORKSPACE} reason=offline_sustained effect=local_draft"
        );
    }
    if host.policy().state() == LifecycleState::Running
        && let Some(reviews) = reviews
    {
        let edge = host.take_active_foreground_review(session)?;
        reviews.observe(clock.unix_ms, monotonic_ms, edge)?;
    }
    Ok(admitted)
}

#[cfg(test)]
#[path = "desktop_resident/proactivity_tests.rs"]
mod proactivity_tests;

#[cfg(test)]
mod tests {
    use super::{CoarseSignals, Host, SituationSignals, poll_at};
    use crate::coarse_sensing::PowerState;
    use cyberspine_agent::resident::{
        Clock, PendingReviews, Session,
        desktop::{PollSelection, PollSource, PollUnavailable},
        workspace::{IdentityError, WorkspaceIdentity},
    };
    use cyberspine_app::workspace_review::{
        WorkspaceBlocked, WorkspaceRegistration, WorkspaceReviews,
    };
    use cyberspine_core::review::{Identity, Outcome, Status};
    use cyberspine_ipc::ApprovalFailure;
    use cyberspine_mcp::Provider;
    use cyberspine_sensing_win::WifiConnectivity;
    use cyberspine_store::approvals::{Ledger, Transition};
    use std::{
        collections::VecDeque,
        path::PathBuf,
        sync::{
            Arc, Mutex,
            atomic::{AtomicI64, Ordering},
        },
        time::{SystemTime, UNIX_EPOCH},
    };

    const REVIEW_MS: i64 = 60_000;

    // Capture the same streams the Windows tray appends to resident.log.
    pub(super) fn capture_resident_log(test: &str) -> Option<(String, String)> {
        const CHILD: &str = "CYBERSPINE_TEST_CAPTURE_RESIDENT_LOG";
        let (_, test) = test.split_once("::").unwrap();
        if std::env::var(CHILD).as_deref() == Ok(test) {
            return None;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, test)
            .env_remove(cyberspine_topbrain::deepseek::API_KEY_ENV)
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{test}: log fixture did not pass"
        );
        Some((stdout, stderr))
    }

    #[test]
    fn workspace_resume_options_require_unambiguous_manual_mappings() {
        use super::{Options, WINDOWS_ENDPOINT_FLAG};

        let args = [
            WINDOWS_ENDPOINT_FLAG,
            "sid",
            "--resume-workspace-for",
            "Editor.exe",
            "Notes",
            r"C:\Study\Notes",
            "--resume-workspace-for",
            "Reader.exe",
            "Books",
            r"C:\Study\Books",
        ]
        .map(str::to_owned);
        let parsed = Options::parse(&args, WINDOWS_ENDPOINT_FLAG).unwrap();
        assert!(!parsed.suggest_workspace_on_unlock);
        let mut enabled = args.to_vec();
        enabled.push("--suggest-workspace-on-unlock".into());
        assert!(
            Options::parse(&enabled, WINDOWS_ENDPOINT_FLAG)
                .unwrap()
                .suggest_workspace_on_unlock
        );
        assert!(
            Options::parse(
                &[
                    WINDOWS_ENDPOINT_FLAG,
                    "sid",
                    "--suggest-workspace-on-unlock"
                ]
                .map(str::to_owned),
                WINDOWS_ENDPOINT_FLAG
            )
            .is_none()
        );
        assert_eq!(parsed.resume_workspaces[0].app, "Editor.exe");
        assert_eq!(
            parsed.resume_workspaces[1].registration.path,
            PathBuf::from(r"C:\Study\Books")
        );

        for (index, value) in [(7, "EDITOR.exe"), (8, " notes ")] {
            let mut ambiguous = args.clone();
            ambiguous[index] = value.into();
            assert!(Options::parse(&ambiguous, WINDOWS_ENDPOINT_FLAG).is_none());
        }
        for extra in [
            &["--workspace", "Other", r"C:\Other"][..],
            &["--resume-workspace-after-lock", "Other.exe"],
            &["--no-sense-foreground"],
            &["--approve-deepseek-judgement", "observed"],
        ] {
            let mut mixed = args.to_vec();
            mixed.extend(extra.iter().map(|arg| (*arg).to_owned()));
            assert!(Options::parse(&mixed, WINDOWS_ENDPOINT_FLAG).is_none());
        }

        assert!(
            Options::parse(
                &[
                    WINDOWS_ENDPOINT_FLAG,
                    "sid",
                    "--workspace",
                    "Notes",
                    r"C:\Study\Notes",
                    "--resume-workspace-after-lock",
                    "Editor.exe",
                ]
                .map(str::to_owned),
                WINDOWS_ENDPOINT_FLAG,
            )
            .is_some()
        );
    }

    #[cfg(unix)]
    mod unix_ipc {
        use super::*;
        use crate::desktop_resident::{
            Activity, DesktopProviders, DesktopStatusProviders, DispatchPollSource, StopListener,
            WeeklyCountsCache, attach_desktop_providers, poll, top_brain,
            weekly_counts::beijing_day_start,
        };
        use cyberspine_agent::{Agent, resident::Pause};
        use cyberspine_ipc::{
            Client, DailyCount, DailyCountsBucket, DailyFocusSummary, DismissalActionKind,
            DismissalFailure, DismissalRejectReason, DismissalReply, DismissalRequest,
            DraftAbsenceReason, DraftAbsenceReasonProvider, DurationBucket,
            EscalationDraftCategory, EscalationDraftReason, EscalationDraftSummary,
            EscalationDurationBucket, InterruptionBucket, PendingReviewItem, PerceptionFreshness,
            PerceptionHeartbeatProvider, ReviewExpiryBucket, Server, SituationStatus,
            WeeklyCountsBucket, WeeklyDayCounts,
        };
        use cyberspine_journal::episode::{DailyCountStore, MinuteBucket};
        use cyberspine_store::Store;
        use std::{
            io::{Read, Write},
            os::unix::{fs::PermissionsExt, net::UnixStream},
            path::Path,
            sync::atomic::AtomicBool,
            time::Duration,
        };

        fn at(ms: i64) -> Clock {
            Clock {
                unix_ms: 43_200_000 + ms,
                offset_minutes_east: 0,
            }
        }

        struct Desktop {
            host: Arc<Mutex<Host>>,
            reviews: Arc<Mutex<WorkspaceReviews>>,
            request: DismissalRequest,
            activity: Arc<Mutex<Activity>>,
        }

        impl Desktop {
            fn new(path: &Path) -> Self {
                Self::with_reviews(WorkspaceReviews::open(&path.join("approvals.db"), &[]).unwrap())
            }

            fn with_reviews(mut reviews: WorkspaceReviews) -> Self {
                let activity = Arc::new(Mutex::new(Activity::Unknown));
                let mut host = Host::start_with_desktop(
                    at(0),
                    vec![],
                    DispatchPollSource {
                        source: Samples(
                            ["A.exe", "B.exe", "B.exe", "B.exe", "C.exe", "D.exe"].into(),
                        ),
                        activity: activity.clone(),
                    },
                    PollSelection {
                        foreground: true,
                        idle: true,
                    },
                )
                .unwrap();
                for ms in [0, 1_000] {
                    poll_at(
                        &mut host,
                        at(ms),
                        ms,
                        Session::Unlocked,
                        SituationSignals::default(),
                        Some(&mut reviews),
                    )
                    .unwrap();
                }
                let card = reviews.confirmation(at(1_000).unix_ms).unwrap().unwrap();
                Self {
                    request: DismissalRequest {
                        proposal_id: card.confirmation.review.identity.proposal_id,
                        action_kind: DismissalActionKind::OpenWorkspace,
                        timestamp_ms: at(2_000).unix_ms,
                    },
                    host: Arc::new(Mutex::new(host)),
                    reviews: Arc::new(Mutex::new(reviews)),
                    activity,
                }
            }

            fn attach(
                &self,
                server: Server,
                observe: impl Fn() -> Option<(Clock, Session)> + Clone + Send + Sync + 'static,
            ) -> Server {
                attach_desktop_providers(
                    server,
                    self.host.clone(),
                    Some(self.reviews.clone()),
                    observe.clone(),
                    move || observe().unwrap().0.unix_ms - at(0).unix_ms,
                    Arc::default(),
                )
            }

            fn poll(&self, ms: i64, signals: &CoarseSignals) -> top_brain::Poll {
                poll(
                    &mut self.host.lock().unwrap(),
                    at(ms),
                    ms,
                    Session::Unlocked,
                    signals.situation_signals(),
                    Some(&self.reviews),
                    &self.activity,
                )
                .unwrap()
            }
        }

        fn exchange<T>(server: &Server, request: impl FnOnce() -> T) -> T {
            let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
            let provider = agent.provider();
            std::thread::scope(|scope| {
                scope.spawn(|| server.serve_one(&provider).unwrap());
                request()
            })
        }

        fn exchange_status<T>(
            server: &Server,
            provider: &impl Provider,
            request: impl FnOnce() -> T,
        ) -> T {
            let stop = AtomicBool::new(false);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    server
                        .serve_coarse_until(provider, || stop.load(Ordering::Relaxed))
                        .unwrap();
                });
                let _stop = StopListener(&stop);
                request()
            })
        }

        fn endpoint(scratch: &Scratch) -> Server {
            std::fs::set_permissions(&scratch.0, std::fs::Permissions::from_mode(0o700)).unwrap();
            Server::bind(&scratch.0).unwrap()
        }

        fn focus_host() -> Host {
            Host::start_with_desktop(
                at(0),
                vec![],
                Samples(VecDeque::new()),
                PollSelection {
                    foreground: false,
                    idle: true,
                },
            )
            .unwrap()
        }

        fn read_focus(host: Arc<Mutex<Host>>, ms: i64) -> Option<DailyFocusSummary> {
            let scratch = Scratch::new();
            let server = attach_desktop_providers(
                endpoint(&scratch),
                host,
                None,
                move || Some((at(ms), Session::Unlocked)),
                move || ms,
                Arc::default(),
            );
            let ui = Client::open_ui(&scratch.0).unwrap();
            exchange(&server, || ui.daily_focus())
        }

        #[test]
        fn trial_card_counts_once_in_the_tray_status_until_expiry() {
            use cyberspine_ipc::TrialReply;
            use cyberspine_mcp::PendingProposalCountBucket::{One, Zero};

            let scratch = Scratch::new();
            let path = scratch.0.join("approvals.db");
            let entry = scratch.register_directory();
            let reviews = WorkspaceReviews::open(&path, &[entry]).unwrap();
            let host = Arc::new(Mutex::new(
                Host::start_with_desktop(
                    at(0),
                    vec![],
                    Samples(VecDeque::new()),
                    PollSelection {
                        foreground: true,
                        idle: true,
                    },
                )
                .unwrap(),
            ));
            let elapsed = Arc::new(AtomicI64::new(0));
            let time = Arc::clone(&elapsed);
            let observe = move || Some((at(time.load(Ordering::Relaxed)), Session::Unlocked));
            let provider = Host::read_running_provider_with_approvals(
                &host,
                Some(PendingReviews::open(&path).unwrap()),
                observe.clone(),
            )
            .unwrap();
            let server = attach_desktop_providers(
                endpoint(&scratch),
                host.clone(),
                Some(Arc::new(Mutex::new(reviews))),
                observe,
                || 0,
                Arc::default(),
            );
            let ui = Client::open_ui(&scratch.0).unwrap();

            exchange_status(&server, &provider, || {
                let count = || {
                    ui.ui_resident_status_with_control()
                        .unwrap()
                        .pending_proposal_count_bucket
                };
                assert!(matches!(count(), Zero));
                assert_eq!(ui.start_confirmation_trial(), Some(TrialReply::Started));
                assert_eq!(ui.pending_reviews().unwrap().len(), 1);
                assert!(matches!(count(), One));
                elapsed.store(REVIEW_MS, Ordering::Relaxed);
                assert!(matches!(count(), Zero));
                assert!(ui.pending_reviews().unwrap().is_empty());
            });
        }

        #[test]
        fn ui_control_reads_a_new_heartbeat_after_resume_without_an_approval_ledger() {
            use crate::desktop_resident::{Control, clock, elapsed_ms};
            use cyberspine_ipc::{ControlReply, ControlRequest, ControlState, ControlTarget};
            use std::time::Instant;

            let start = Instant::now();
            let host = Arc::new(Mutex::new(focus_host()));
            let sample = || {
                host.lock()
                    .unwrap()
                    .poll_with_session(clock().unwrap(), elapsed_ms(start), Session::Unlocked)
                    .unwrap();
            };
            sample();
            let control = Arc::new(Control::new(host.clone(), start).unwrap());
            let provider = Host::read_running_provider_with_approvals(&host, None, || {
                Some((clock()?, Session::Unlocked))
            })
            .unwrap();
            let scratch = Scratch::new();
            let server = endpoint(&scratch).with_control_handler(control);
            let ui = Client::open_ui(&scratch.0).unwrap();

            exchange_status(&server, &provider, || {
                assert!(ui.ui_resident_status_with_control().is_none());
                let running = ui.control_status().unwrap();
                assert_eq!(
                    (running.state, running.heartbeat),
                    (ControlState::Running, PerceptionFreshness::Recent)
                );
                assert_eq!(
                    ui.set_control_target(ControlRequest {
                        target: ControlTarget::PauseFull,
                        revision: running.revision,
                    }),
                    Some(ControlReply::Completed)
                );
                let paused = ui.control_status().unwrap();
                assert_eq!(
                    (paused.state, paused.heartbeat),
                    (ControlState::Paused, PerceptionFreshness::Unknown)
                );
                assert_eq!(
                    ui.set_control_target(ControlRequest {
                        target: ControlTarget::Resume,
                        revision: paused.revision,
                    }),
                    Some(ControlReply::Completed)
                );
                let resumed = ui.control_status().unwrap();
                assert_eq!(
                    (resumed.state, resumed.heartbeat),
                    (ControlState::Running, PerceptionFreshness::Unknown)
                );
                sample();
                let fresh = ui.control_status().unwrap();
                assert_eq!(fresh.revision, resumed.revision);
                assert_eq!(fresh.heartbeat, PerceptionFreshness::Recent);
            });
        }

        #[test]
        fn daily_focus_provider_preserves_no_data() {
            let host = Arc::new(Mutex::new(focus_host()));
            assert_eq!(read_focus(host, 0), Some(DailyFocusSummary::NoData));
        }

        #[test]
        fn ui_daily_counts_read_judged_rounds_and_hide_paused_snapshots() {
            let scratch = Scratch::new();
            let host = Arc::new(Mutex::new(focus_host()));
            let elapsed = Arc::new(AtomicI64::new(0));
            let observe = {
                let elapsed = elapsed.clone();
                move || Some((at(elapsed.load(Ordering::Relaxed)), Session::Unlocked))
            };
            let path = scratch.0.join("approvals.db");
            let _reviews = WorkspaceReviews::open(&path, &[]).unwrap();
            let provider = Host::read_provider_with_approvals(
                &host,
                Some(PendingReviews::open(&path).unwrap()),
                observe.clone(),
            )
            .unwrap();
            let server = attach_desktop_providers(
                endpoint(&scratch),
                host.clone(),
                None,
                observe,
                || 0,
                Arc::default(),
            );
            let ui = Client::open_ui(&scratch.0).unwrap();
            let read = || {
                exchange_status(&server, &provider, || {
                    ui.ui_resident_status().unwrap().daily_counts
                })
            };
            assert_eq!(read(), DailyCountsBucket::NoData {});

            let offline = CoarseSignals {
                wifi: Some(WifiConnectivity::NotConnected),
                power: Some(PowerState::Ac),
            }
            .situation_signals();
            for ms in [0, 1_000, 2_000, 3_000] {
                host.lock()
                    .unwrap()
                    .poll_with_coarse_signals(at(ms), ms, Session::Unlocked, offline)
                    .unwrap();
            }
            elapsed.store(3_000, Ordering::Relaxed);
            assert_eq!(
                read(),
                DailyCountsBucket::Counts {
                    rounds: DailyCount::from_capped_count(4).unwrap(),
                    quiet: DailyCount::from_capped_count(3).unwrap(),
                    escalated: DailyCount::from_capped_count(1).unwrap(),
                }
            );

            host.lock().unwrap().pause(at(3_000), Pause::Sensing);
            assert_eq!(read(), DailyCountsBucket::Unknown {});
        }

        #[test]
        fn ui_weekly_counts_read_journal_and_keep_calendar_gaps() {
            let scratch = Scratch::new();
            let cache = Arc::new(WeeklyCountsCache::default());
            let host = Arc::new(Mutex::new(focus_host()));
            let observe = || Some((at(0), Session::Unlocked));
            let path = scratch.0.join("approvals.db");
            let _reviews = WorkspaceReviews::open(&path, &[]).unwrap();
            let provider = Host::read_provider_with_approvals(
                &host,
                Some(PendingReviews::open(&path).unwrap()),
                observe,
            )
            .unwrap();
            let server = attach_desktop_providers(
                endpoint(&scratch),
                host.clone(),
                None,
                observe,
                || 0,
                cache.clone(),
            );
            let ui = Client::open_ui(&scratch.0).unwrap();
            let read = || {
                exchange_status(&server, &provider, || {
                    ui.ui_resident_status().unwrap().weekly_counts
                })
            };
            assert_eq!(read(), WeeklyCountsBucket::Unknown {});

            let now = crate::mcp_stdio::clock().unwrap();
            let today = beijing_day_start(now).unwrap();
            cache.refresh(&scratch.0, now);
            assert_eq!(read(), WeeklyCountsBucket::NoData {});

            let store = DailyCountStore::new(&scratch.0);
            let three_days_ago =
                MinuteBucket::from_unix_ms((today.unix_minute() - 3 * 1440) * 60_000);
            store.record_day(three_days_ago, 1, 0, 0).unwrap();
            store.record_day(today, 2, 98, 2).unwrap();
            cache.refresh(&scratch.0, now);
            let WeeklyCountsBucket::Counts(week) = read() else {
                panic!("expected persisted weekly counts");
            };
            let zero = DailyCount::from_capped_count(0).unwrap();
            let mut expected_days = [WeeklyDayCounts::NoData {}; 7];
            expected_days[3] = WeeklyDayCounts::Counts {
                rounds: zero,
                quiet: zero,
                escalated: zero,
            };
            expected_days[6] = WeeklyDayCounts::Counts {
                rounds: DailyCount::from_capped_count(99).unwrap(),
                quiet: DailyCount::from_capped_count(98).unwrap(),
                escalated: DailyCount::from_capped_count(2).unwrap(),
            };
            assert_eq!(week.days(), &expected_days);
            assert_eq!(week.recorded_days(), 2);
            assert!(week.rounds().is_capped());

            let tomorrow = Clock {
                unix_ms: now.unix_ms + 86_400_000,
                ..now
            };
            assert_eq!(cache.read_at(tomorrow), None);
            cache.refresh(&scratch.0.join("missing"), now);
            assert_eq!(read(), WeeklyCountsBucket::Unknown {});
        }

        #[test]
        fn daily_focus_provider_preserves_uncredited_gap() {
            let mut host = focus_host();
            host.poll_with_session(at(0), 0, Session::Unlocked).unwrap();
            assert_eq!(
                read_focus(Arc::new(Mutex::new(host)), 6_000),
                Some(DailyFocusSummary::Summarized {
                    total_focus: None,
                    longest_stretch: None,
                    interruptions: InterruptionBucket::None,
                    has_unknown_gaps: true,
                })
            );
        }

        #[test]
        fn daily_focus_provider_preserves_live_buckets() {
            let mut host = focus_host();
            for ms in (0..=60_000).step_by(1_000) {
                host.poll_with_session(at(ms), ms, Session::Unlocked)
                    .unwrap();
            }
            assert_eq!(
                read_focus(Arc::new(Mutex::new(host)), 60_000),
                Some(DailyFocusSummary::Summarized {
                    total_focus: Some(DurationBucket::OneToFiveMinutes),
                    longest_stretch: Some(DurationBucket::OneToFiveMinutes),
                    interruptions: InterruptionBucket::None,
                    has_unknown_gaps: false,
                })
            );
        }

        #[test]
        fn daily_focus_provider_is_unavailable_before_start_and_during_pause() {
            let starting = Host::new(at(0), None, Duration::ZERO, vec![]).unwrap();
            assert_eq!(read_focus(Arc::new(Mutex::new(starting)), 0), None);

            let mut host = focus_host();
            for ms in [0, 1_000] {
                host.poll_with_session(at(ms), ms, Session::Unlocked)
                    .unwrap();
            }
            let host = Arc::new(Mutex::new(host));
            for mode in [Pause::Sensing, Pause::Full] {
                host.lock().unwrap().pause(at(1_000), mode);
                assert_eq!(read_focus(host.clone(), 1_000), None);
                host.lock().unwrap().resume(at(1_000));
            }
        }

        #[test]
        fn perception_heartbeat_provider_maps_resident_age_and_pause() {
            use PerceptionFreshness::{Recent, Stale};

            let host = Arc::new(Mutex::new(
                Host::new(at(0), None, Duration::ZERO, vec![]).unwrap(),
            ));
            let elapsed = AtomicI64::new(0);
            let heartbeat = DesktopStatusProviders {
                desktop: Arc::new(DesktopProviders {
                    host: host.clone(),
                    reviews: None,
                    observe: || Some((at(0), Session::Unlocked)),
                }),
                monotonic_ms: || elapsed.load(Ordering::Relaxed),
            };
            assert_eq!(heartbeat.perception_freshness(), None);
            host.lock().unwrap().start(at(0));
            assert_eq!(heartbeat.perception_freshness(), None);
            *host.lock().unwrap() = focus_host();
            assert_eq!(heartbeat.perception_freshness(), None);

            host.lock()
                .unwrap()
                .poll_with_session(at(1), 1, Session::Unlocked)
                .unwrap();
            for (ms, expected) in [
                (0, None),
                (1, Some(Recent)),
                (1_000, Some(Recent)),
                (1_001, Some(Recent)),
                (5_000, Some(Recent)),
                (5_001, Some(Stale)),
            ] {
                elapsed.store(ms, Ordering::Relaxed);
                assert_eq!(heartbeat.perception_freshness(), expected, "tick {ms} ms");
            }

            for mode in [Pause::Sensing, Pause::Full] {
                host.lock().unwrap().pause(at(1), mode);
                assert_eq!(heartbeat.perception_freshness(), None);
                host.lock().unwrap().resume(at(1));
                elapsed.store(1, Ordering::Relaxed);
                assert_eq!(heartbeat.perception_freshness(), None);
            }
            let _busy = host.lock().unwrap();
            assert_eq!(heartbeat.perception_freshness(), None);
        }

        #[test]
        fn draft_absence_provider_preserves_resident_buckets_and_unavailable_reads() {
            use DraftAbsenceReason::{Expired, NoDraft, Present, Unknown, Unreadable};

            let host = Arc::new(Mutex::new(focus_host()));
            let now = Mutex::new(Some((at(0), Session::Unlocked)));
            let elapsed = AtomicI64::new(0);
            let status = DesktopStatusProviders {
                desktop: Arc::new(DesktopProviders {
                    host: host.clone(),
                    reviews: None,
                    observe: || *now.lock().unwrap(),
                }),
                monotonic_ms: || elapsed.load(Ordering::Relaxed),
            };
            let reason = || status.draft_absence_reason().unwrap_or_default();
            assert_eq!(reason(), Unknown);

            let offline = CoarseSignals {
                wifi: Some(WifiConnectivity::NotConnected),
                power: Some(PowerState::Battery),
            }
            .situation_signals();
            let poll = |ms| {
                poll_at(
                    &mut host.lock().unwrap(),
                    at(ms),
                    ms,
                    Session::Unlocked,
                    offline,
                    None,
                )
                .unwrap();
            };
            poll(0);
            assert_eq!(reason(), NoDraft);
            elapsed.store(5_000, Ordering::Relaxed);
            assert_eq!(reason(), Unknown);
            elapsed.store(0, Ordering::Relaxed);

            for mode in [Pause::Sensing, Pause::Full] {
                host.lock().unwrap().pause(at(0), mode);
                assert_eq!(reason(), Unknown);
                host.lock().unwrap().resume(at(0));
            }

            for ms in [1_000, 2_000, 3_000] {
                poll(ms);
            }
            *now.lock().unwrap() = None;
            assert_eq!(reason(), Unknown);
            *now.lock().unwrap() = Some((at(3_000), Session::Unlocked));
            assert_eq!(reason(), Unknown); // Monotonic clock behind the last poll.
            elapsed.store(62_000, Ordering::Relaxed);
            assert_eq!(reason(), Present);
            *now.lock().unwrap() = Some((at(1_803_000), Session::Unlocked));
            assert_eq!(reason(), Expired);

            {
                let _busy = host.lock().unwrap();
                assert_eq!(reason(), Unreadable);
            }
            let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = host.lock().unwrap();
                panic!("poison the resident status lock");
            }));
            assert!(poisoned.is_err());
            assert_eq!(reason(), Unreadable);
        }

        #[test]
        fn ui_perception_heartbeat_reads_registered_provider() {
            use PerceptionFreshness::{Recent, Stale, Unknown};

            let scratch = Scratch::new();
            let host = Arc::new(Mutex::new(focus_host()));
            let elapsed = Arc::new(AtomicI64::new(0));
            let provider = Host::coarse_status_provider(&host, || {
                Some((at(10_000), Session::Unlocked, Some(0)))
            });
            let server = attach_desktop_providers(
                endpoint(&scratch),
                host.clone(),
                None,
                || Some((at(10_000), Session::Unlocked)),
                {
                    let elapsed = elapsed.clone();
                    move || elapsed.load(Ordering::Relaxed)
                },
                Arc::default(),
            );
            let ui = Client::open_ui(&scratch.0).unwrap();
            let stop = AtomicBool::new(false);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    server
                        .serve_coarse_until(&provider, || stop.load(Ordering::Relaxed))
                        .unwrap();
                });
                let _stop = StopListener(&stop);
                let freshness = || ui.ui_resident_status().unwrap().perception_freshness;
                assert_eq!(freshness(), Unknown);

                host.lock()
                    .unwrap()
                    .poll_with_session(at(10_000), 0, Session::Unlocked)
                    .unwrap();
                assert_eq!(freshness(), Recent);
                elapsed.store(5_000, Ordering::Relaxed);
                assert_eq!(freshness(), Stale);
                host.lock().unwrap().pause(at(10_000), Pause::Sensing);
                assert_eq!(freshness(), Unknown);
            });
        }

        #[test]
        fn ui_situation_tracks_resident_polls_and_exposes_only_the_coarse_cooldown_reason() {
            use SituationStatus::*;

            let scratch = Scratch::new();
            let host = Arc::new(Mutex::new(focus_host()));
            let path = scratch.0.join("approvals.db");
            let _reviews = WorkspaceReviews::open(&path, &[]).unwrap();
            let elapsed = Arc::new(AtomicI64::new(0));
            let observe = {
                let elapsed = elapsed.clone();
                move || Some((at(elapsed.load(Ordering::Relaxed)), Session::Unlocked))
            };
            let provider = Host::read_provider_with_approvals(
                &host,
                Some(PendingReviews::open(&path).unwrap()),
                observe.clone(),
            )
            .unwrap();
            let server = attach_desktop_providers(
                endpoint(&scratch),
                host.clone(),
                None,
                observe,
                || 0,
                Arc::default(),
            );
            let ui = Client::open_ui(&scratch.0).unwrap();
            let stop = AtomicBool::new(false);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    server
                        .serve_coarse_until(&provider, || stop.load(Ordering::Relaxed))
                        .unwrap();
                });
                let _stop = StopListener(&stop);
                let situation = || ui.ui_resident_status().unwrap().situation;
                assert_eq!(situation(), None);

                host.lock()
                    .unwrap()
                    .record_dismissal(cyberspine_policy::ACTION_OPEN_WORKSPACE, at(0).unix_ms);
                let offline = CoarseSignals {
                    wifi: Some(WifiConnectivity::NotConnected),
                    power: Some(PowerState::Battery),
                }
                .situation_signals();
                for (ms, signals, expected) in [
                    (0, SituationSignals::default(), UnjudgedUnavailableTelemetry),
                    (1_000, offline, WatchOfflineObserved),
                    (2_000, offline, WatchOfflineObserved),
                    (3_000, offline, WatchDismissalCooldown),
                ] {
                    elapsed.store(ms, Ordering::Relaxed);
                    poll_at(
                        &mut host.lock().unwrap(),
                        at(ms),
                        ms,
                        Session::Unlocked,
                        signals,
                        None,
                    )
                    .unwrap();
                    // The UI client accepts only the fixed situation code.
                    assert_eq!(situation(), Some(expected), "poll at {ms} ms");
                }
                host.lock().unwrap().pause(at(3_000), Pause::Sensing);
                assert_eq!(situation(), None);
            });
        }

        #[test]
        fn ui_status_uses_a_fresh_reading_after_a_gap_without_losing_the_draft() {
            let scratch = Scratch::new();
            let host = Arc::new(Mutex::new(focus_host()));
            let path = scratch.0.join("approvals.db");
            let _reviews = WorkspaceReviews::open(&path, &[]).unwrap();
            let current = Arc::new(Mutex::new(Some((at(0), Session::Unlocked))));
            let observe = {
                let current = current.clone();
                move || *current.lock().unwrap()
            };
            let provider = Host::read_provider_with_approvals(
                &host,
                Some(PendingReviews::open(&path).unwrap()),
                observe.clone(),
            )
            .unwrap();
            let (server, ui) =
                cyberspine_ipc::test_support::connected(cyberspine_ipc::Role::Ui).unwrap();
            let server = attach_desktop_providers(
                server,
                host.clone(),
                None,
                observe,
                {
                    let current = current.clone();
                    move || {
                        current
                            .lock()
                            .unwrap()
                            .map_or(0, |(now, _)| now.unix_ms - at(0).unix_ms)
                    }
                },
                Arc::default(),
            );
            let stop = AtomicBool::new(false);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    server
                        .serve_coarse_until(&provider, || stop.load(Ordering::Relaxed))
                        .unwrap();
                });
                let _stop = StopListener(&stop);
                let status = ui.ui_resident_status().unwrap();
                assert_eq!(status.escalation_draft, None);
                assert_eq!(status.draft_absence_reason, DraftAbsenceReason::Unknown);

                let offline = CoarseSignals {
                    wifi: Some(WifiConnectivity::NotConnected),
                    power: Some(PowerState::Battery),
                }
                .situation_signals();
                let poll = |ms| {
                    poll_at(
                        &mut host.lock().unwrap(),
                        at(ms),
                        ms,
                        Session::Unlocked,
                        offline,
                        None,
                    )
                    .unwrap();
                    *current.lock().unwrap() = Some((at(ms), Session::Unlocked));
                };
                poll(0);
                assert_eq!(
                    ui.ui_resident_status().unwrap().draft_absence_reason,
                    DraftAbsenceReason::NoDraft
                );
                for ms in [1_000, 2_000] {
                    poll(ms);
                }
                let draft = Some(EscalationDraftSummary {
                    category: EscalationDraftCategory::Escalate,
                    reason: EscalationDraftReason::OfflineSustained,
                    duration: EscalationDurationBucket::UnderOneMinute,
                });
                assert_eq!(ui.ui_resident_status().unwrap().escalation_draft, draft);

                poll(62_000);
                let status = ui.ui_resident_status().unwrap();
                assert_eq!(
                    status.situation,
                    Some(SituationStatus::WatchAlreadyEscalated)
                );
                assert_eq!(status.escalation_draft, draft);
                assert_eq!(status.draft_absence_reason, DraftAbsenceReason::Present);

                *current.lock().unwrap() = None;
                assert!(ui.ui_resident_status().is_none());

                // Task 179's 30-minute cap is exclusive, even without another poll.
                *current.lock().unwrap() = Some((at(1_801_999), Session::Unlocked));
                assert_eq!(ui.ui_resident_status().unwrap().escalation_draft, draft);
                *current.lock().unwrap() = Some((at(1_802_000), Session::Unlocked));
                let status = ui.ui_resident_status().unwrap();
                assert_eq!(status.escalation_draft, None);
                assert_eq!(status.draft_absence_reason, DraftAbsenceReason::Expired);
            });
        }

        #[test]
        fn ui_dismissal_acks_and_suppresses_the_next_review_without_replay_extension() {
            let scratch = Scratch::new();
            let desktop = Desktop::new(&scratch.0);
            let elapsed = Arc::new(AtomicI64::new(3_000));
            let server = desktop.attach(endpoint(&scratch), {
                let elapsed = elapsed.clone();
                move || Some((at(elapsed.load(Ordering::Relaxed)), Session::Unlocked))
            });
            let ui = Client::open_ui(&scratch.0).unwrap();
            // The client rejects feed items with any additional wire fields.
            let items = exchange(&server, || ui.pending_reviews()).unwrap();
            assert_eq!(
                items,
                [PendingReviewItem {
                    proposal_id: desktop.request.proposal_id,
                    target_label: None,
                    trial: None,
                    details: None,
                    action_kind: DismissalActionKind::OpenWorkspace,
                    expiry_bucket: ReviewExpiryBucket::OneMinuteOrLess,
                    approve_enabled: false,
                }]
            );
            let dismiss = || {
                exchange(&server, || {
                    ui.dismiss(DismissalRequest {
                        proposal_id: items[0].proposal_id,
                        action_kind: items[0].action_kind,
                        ..desktop.request
                    })
                })
            };
            let cancellation = cyberspine_topbrain::Cancellation::default();
            desktop
                .reviews
                .lock()
                .unwrap()
                .track_dispatch(cancellation.clone());
            assert_eq!(dismiss(), Some(DismissalReply::Ack));
            assert!(cancellation.is_cancelled());
            assert_eq!(exchange(&server, || ui.pending_reviews()), Some(Vec::new()));
            elapsed.store(10_000, Ordering::Relaxed);
            assert_eq!(dismiss(), Some(DismissalReply::Ack));

            // At 61s the original card and ledger backoff have expired. The
            // next wake edge is suppressed, and another passes at the deadline.
            let online = CoarseSignals {
                wifi: Some(WifiConnectivity::Connected),
                power: Some(PowerState::Ac),
            };
            let availability = online.availability();
            let mut dispatcher = top_brain::Dispatcher::new(Some(availability));
            for ms in [60_000, 61_000, 62_000] {
                let poll = desktop.poll(ms, &online);
                if ms == 61_000 {
                    assert!(poll.wake_allowed);
                }
                assert!(
                    dispatcher
                        .prepare_logged(poll, availability, || panic!(
                            "cooldown must gate configuration"
                        ))
                        .is_none()
                );
            }
            assert_eq!(
                desktop
                    .host
                    .lock()
                    .unwrap()
                    .desktop_status()
                    .last_escalation_sequence,
                Some(2)
            );
            assert!(
                desktop
                    .reviews
                    .lock()
                    .unwrap()
                    .confirmation(at(62_000).unix_ms)
                    .unwrap()
                    .is_none()
            );
            assert!(
                dispatcher
                    .prepare_logged(desktop.poll(63_000, &online), availability, || true)
                    .is_some()
            );
            elapsed.store(63_000, Ordering::Relaxed);
            let new_items = exchange(&server, || ui.pending_reviews()).unwrap();
            assert_eq!(new_items.len(), 1);
            assert_ne!(new_items[0].proposal_id, desktop.request.proposal_id);
            assert_eq!(
                exchange(&server, || ui.dismiss_detailed(desktop.request)),
                Some(Err(DismissalFailure::ExpiredProposal))
            );
            let ledger = Ledger::open(scratch.0.join("approvals.db")).unwrap();
            let records = ledger.records().unwrap();
            let dismissals: Vec<_> = records
                .iter()
                .filter(|record| matches!(record.metadata.transition, Transition::Dismissed { .. }))
                .collect();
            assert_eq!(dismissals.len(), 1);
            assert_eq!(dismissals[0].at_ms, at(3_000).unix_ms);
            assert!(
                records
                    .iter()
                    .any(|record| record.at_ms == at(63_000).unix_ms
                        && matches!(record.metadata.transition, Transition::Proposed { .. }))
            );
        }

        #[test]
        fn sustained_offline_can_emit_a_local_draft_during_workspace_cooldown() {
            let scratch = Scratch::new();
            let desktop = Desktop::new(&scratch.0);
            let server =
                desktop.attach(endpoint(&scratch), || Some((at(2_000), Session::Unlocked)));
            let ui = Client::open_ui(&scratch.0).unwrap();
            assert_eq!(
                exchange(&server, || ui.dismiss(desktop.request)),
                Some(DismissalReply::Ack)
            );
            let offline = CoarseSignals {
                wifi: Some(WifiConnectivity::NotConnected),
                power: Some(PowerState::Battery),
            };
            let availability = offline.availability();
            let mut dispatcher = top_brain::Dispatcher::new(Some(availability));
            for ms in [3_000, 4_000, 5_000] {
                let poll = desktop.poll(ms, &offline);
                assert!(poll.dismissal_cooldown);
                assert!(
                    dispatcher
                        .prepare_logged(poll, availability, || panic!(
                            "local draft must not consult"
                        ))
                        .is_none()
                );
                let host = desktop.host.lock().unwrap();
                let draft = host.desktop_status().latest_escalation_draft(at(ms));
                assert_eq!(
                    draft.map(|draft| draft.advice.reason.code()),
                    (ms == 5_000).then_some("offline_sustained")
                );
            }
        }

        fn gate2_exchange<T>(
            desktop: &Desktop,
            ms: i64,
            request: impl FnOnce(
                &cyberspine_ipc::ReadClient<cyberspine_ipc::test_support::PairedStream>,
            ) -> T,
        ) -> T {
            gate2_exchange_with(&desktop.host, &desktop.reviews, ms, request)
        }

        fn gate2_exchange_with<T>(
            host: &Arc<Mutex<Host>>,
            reviews: &Arc<Mutex<WorkspaceReviews>>,
            ms: i64,
            request: impl FnOnce(
                &cyberspine_ipc::ReadClient<cyberspine_ipc::test_support::PairedStream>,
            ) -> T,
        ) -> T {
            use cyberspine_ipc::{Role, test_support::pair};

            let (server, ui) = pair(Role::Ui).unwrap();
            let server = attach_desktop_providers(
                server,
                Arc::clone(host),
                Some(Arc::clone(reviews)),
                move || Some((at(ms), Session::Unlocked)),
                move || ms,
                Arc::default(),
            );
            let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
            let provider = agent.provider();
            std::thread::scope(|scope| {
                scope.spawn(|| server.serve_one(&provider).unwrap());
                request(&ui)
            })
        }

        #[test]
        fn pending_workspace_feed_decisions_and_cooldowns_are_independent() {
            use cyberspine_app::workspace_review::{Offer, WorkspaceBinding};
            use cyberspine_ipc::ReviewReason;

            let scratch = Scratch::new();
            let bindings = ["Editor", "Terminal", "Notes"].map(|name| {
                let path = scratch.0.join(name);
                std::fs::create_dir(&path).unwrap();
                WorkspaceBinding {
                    app: format!("{name}.exe"),
                    registration: WorkspaceRegistration {
                        display_name: name.into(),
                        path,
                    },
                }
            });
            let expected = bindings[1].registration.path.canonicalize().unwrap();
            let opened = Arc::new(Mutex::new(Vec::new()));
            let reviews = Arc::new(Mutex::new(
                WorkspaceReviews::open_for_resume_with_opener(
                    &scratch.0.join("approvals.db"),
                    &bindings,
                    false,
                    || CountingOpener(opened.clone(), Ok(())),
                )
                .unwrap(),
            ));
            let host = Arc::new(Mutex::new(
                Host::start_with_desktop(
                    at(0),
                    vec![],
                    Samples(VecDeque::new()),
                    PollSelection {
                        foreground: true,
                        idle: true,
                    },
                )
                .unwrap(),
            ));
            let offer = |ms, tick, target| {
                reviews
                    .lock()
                    .unwrap()
                    .offer_resume(at(ms).unix_ms, tick, target, ReviewReason::Unlock)
                    .unwrap()
            };
            let feed = |ms| {
                gate2_exchange_with(&host, &reviews, ms, |ui| ui.detailed_pending_reviews())
                    .unwrap()
            };

            for target in 0..bindings.len() {
                assert!(matches!(offer(1_000, 1_000, target), Offer::Pending));
            }
            let cards = feed(1_000);
            // A new frontend owns a fresh IPC client. The resident still owns
            // the same proposals, including their original IDs and deadlines.
            assert_eq!(feed(1_500), cards);
            let [editor, terminal, notes] = cards.as_slice() else {
                panic!("expected three pending suggestions, got {cards:?}");
            };
            assert_eq!(editor.target_label.as_deref(), Some("Editor"));
            assert_eq!(terminal.target_label.as_deref(), Some("Terminal"));
            let reject = |ms, proposal_id| {
                gate2_exchange_with(&host, &reviews, ms, |ui| {
                    ui.reject_review(DismissalRequest {
                        proposal_id,
                        timestamp_ms: at(ms).unix_ms,
                        action_kind: DismissalActionKind::OpenWorkspace,
                    })
                })
            };
            assert_eq!(reject(2_000, editor.proposal_id), Some(DismissalReply::Ack));
            assert_eq!(feed(2_000), [terminal.clone(), notes.clone()]);
            assert_eq!(reject(3_000, notes.proposal_id), Some(DismissalReply::Ack));
            assert_eq!(reject(3_001, editor.proposal_id), Some(DismissalReply::Ack));
            assert_eq!(feed(3_001), vec![terminal.clone()]);
            assert!(opened.lock().unwrap().is_empty());

            let receipt = gate2_exchange_with(&host, &reviews, 4_000, |ui| {
                ui.approve(terminal.proposal_id)
            })
            .unwrap()
            .unwrap();
            assert_eq!(receipt.proposal_id, terminal.proposal_id);
            assert_eq!(receipt.result, Ok(()));
            assert_eq!(*opened.lock().unwrap(), [expected]);
            assert!(feed(4_000).is_empty());

            // The wall clock has already passed both ledger cooldowns. Each
            // directory keeps its own 30-minute monotonic deadline.
            let wall = 31 * 60_000;
            let first = 2_000 + 30 * 60_000;
            let second = 3_000 + 30 * 60_000;
            assert!(matches!(offer(wall, first - 1, 0), Offer::Skipped));
            assert!(matches!(offer(wall, first, 0), Offer::Pending));
            assert!(matches!(offer(wall, second - 1, 2), Offer::Skipped));
            assert_eq!(feed(wall).len(), 1);
            assert!(matches!(offer(wall + 1_000, second, 2), Offer::Pending));
            let new_cards = feed(wall + 1_000);
            assert_eq!(new_cards.len(), 2);
            assert_ne!(new_cards[0].proposal_id, editor.proposal_id);
            assert_ne!(new_cards[1].proposal_id, notes.proposal_id);
            assert_eq!(feed(wall + 60_000), [new_cards[1].clone()]);
        }

        #[test]
        fn judgement_history_reads_the_retained_window_without_widening_recent_judgements() {
            use cyberspine_ipc::{
                JUDGEMENT_HISTORY_LIMIT, JudgementObservations, JudgementOutcome, JudgementRound,
                LocalVerdict, MAX_JUDGEMENT_ROUNDS,
            };

            let scratch = Scratch::new();
            let desktop = Desktop::new(&scratch.0);
            let path = scratch.0.join("judgement-history.db");
            let mut reviews = WorkspaceReviews::open(&path, &[]).unwrap();
            assert!(reviews.judgement_history().unwrap().is_empty());
            let limit = JUDGEMENT_HISTORY_LIMIT as u128;
            for id in 1..=limit + 2 {
                reviews
                    .write_judgement(&JudgementRound {
                        id,
                        at_ms: 1_797_436_800_000 + id as i64,
                        local: LocalVerdict::Quiet,
                        top_called: Some(false),
                        outcome: JudgementOutcome::Quiet,
                        observations: Some(JudgementObservations {
                            app: Some(format!("Editor {id}")),
                            wifi_connected: Some(false),
                            on_battery: Some(true),
                        }),
                        block: None,
                        decision_outcome: None,
                    })
                    .unwrap();
            }
            drop(reviews);
            let reopened = Arc::new(Mutex::new(WorkspaceReviews::open(&path, &[]).unwrap()));
            let history =
                gate2_exchange_with(&desktop.host, &reopened, 0, |ui| ui.judgement_history())
                    .unwrap();
            assert_eq!(
                history.iter().map(|round| round.id).collect::<Vec<_>>(),
                (3..=limit + 2).rev().collect::<Vec<_>>()
            );
            assert_eq!(
                history.last().unwrap().observed_text(),
                "前台：Editor 3，Wi-Fi 未连接，电池供电"
            );
            let recent =
                gate2_exchange_with(&desktop.host, &reopened, 0, |ui| ui.recent_judgements())
                    .unwrap();
            assert_eq!(recent, history[..MAX_JUDGEMENT_ROUNDS]);
        }

        #[test]
        fn workspace_resume_selects_the_recorded_app_and_opens_only_its_approved_directory() {
            use crate::desktop_resident::{
                resume,
                today::{Reading, Timeline},
            };
            use cyberspine_app::workspace_review::WorkspaceBinding;
            use cyberspine_ipc::{ControlRevision, TrialReply, WorkspaceResumeReply as Reply};
            use std::time::Instant;

            let day = 86_400_000;
            let clock = move |ms| at(day + ms);
            let scratch = Scratch::new();
            let editor = scratch.register_directory();
            let expected_editor = editor.path.canonicalize().unwrap();
            let terminal_path = scratch.0.join("terminal");
            std::fs::create_dir(&terminal_path).unwrap();
            let expected_terminal = terminal_path.canonicalize().unwrap();
            let mut bindings = [
                WorkspaceBinding {
                    app: "TERMINAL.exe".into(),
                    registration: WorkspaceRegistration {
                        display_name: "Terminal files".into(),
                        path: terminal_path.clone(),
                    },
                },
                WorkspaceBinding {
                    app: "editor.exe".into(),
                    registration: editor,
                },
            ];
            let path = scratch.0.join("approvals.db");
            let opened = Arc::new(Mutex::new(Vec::new()));
            let reviews = Arc::new(Mutex::new(
                WorkspaceReviews::open_for_resume_with_opener(&path, &bindings, false, || {
                    CountingOpener(opened.clone(), Ok(()))
                })
                .unwrap(),
            ));
            assert_eq!(
                reviews.lock().unwrap().start_trial(day),
                TrialReply::WorkspaceUnavailable
            );
            let host = Arc::new(Mutex::new(
                Host::start_with_desktop(
                    clock(0),
                    vec![],
                    Samples(VecDeque::new()),
                    PollSelection {
                        foreground: true,
                        idle: true,
                    },
                )
                .unwrap(),
            ));
            let timeline = Arc::new(Timeline::open(&scratch.0, clock(0)).unwrap());
            let revision = ControlRevision::new_instance().unwrap();
            let sample = |ms, reading| timeline.observe(clock(ms), ms, revision, reading);
            let exchange_request = |ms, session| {
                let (server, ui) =
                    cyberspine_ipc::test_support::pair(cyberspine_ipc::Role::Ui).unwrap();
                let server = server.with_workspace_resume_handler(Arc::new(resume::Request {
                    desktop: DesktopProviders {
                        host: host.clone(),
                        reviews: Some(reviews.clone()),
                        observe: move || Some((clock(ms), session)),
                    },
                    timeline: Some(timeline.clone()),
                    start: Instant::now(),
                }));
                let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
                let provider = agent.provider();
                std::thread::scope(|scope| {
                    scope.spawn(|| server.serve_one(&provider).unwrap());
                    ui.request_workspace_resume().unwrap()
                })
            };

            for tick in (0..=60_000).step_by(1_000) {
                sample(tick, Some(Reading::App("Editor.exe")));
            }
            assert_eq!(
                exchange_request(60_000, Session::Unlocked),
                Reply::NoRecentLock
            );
            sample(61_000, Some(Reading::Locked));
            sample(62_000, Some(Reading::Locked));
            sample(63_000, Some(Reading::App("Terminal.exe")));

            assert_eq!(
                exchange_request(64_000, Session::Locked),
                Reply::Unavailable
            );
            assert_eq!(
                exchange_request(363_000, Session::Unlocked),
                Reply::NoRecentLock
            );
            assert!(Ledger::open(&path).unwrap().records().unwrap().is_empty());

            assert_eq!(
                exchange_request(64_000, Session::Unlocked),
                Reply::Ready {
                    app: "Editor.exe".into(),
                    foreground_ms: 61_000,
                    workspace: "Workspace".into(),
                }
            );
            assert_eq!(
                exchange_request(64_000, Session::Unlocked),
                Reply::AlreadyPending
            );
            let cards = gate2_exchange_with(&host, &reviews, day + 64_000, |ui| {
                ui.named_pending_reviews()
            })
            .unwrap();
            assert_eq!(cards[0].target_label.as_deref(), Some("Workspace"));
            let id = cards[0].proposal_id;
            assert!(opened.lock().unwrap().is_empty());
            assert_eq!(
                gate2_exchange_with(&host, &reviews, day + 64_000, |ui| ui.approve(id ^ 1)),
                Some(Err(ApprovalFailure::UnknownProposal))
            );
            assert!(opened.lock().unwrap().is_empty());
            let receipt = gate2_exchange_with(&host, &reviews, day + 64_000, |ui| ui.approve(id))
                .unwrap()
                .unwrap();
            assert_eq!(receipt.result, Ok(()));
            assert_eq!(
                opened.lock().unwrap().as_slice(),
                std::slice::from_ref(&expected_editor),
            );
            // A later lock separated by an unobserved gap cannot use this app
            // or fall back to the earlier, qualifying lock.
            for tick in (65_000..=125_000).step_by(1_000) {
                sample(tick, Some(Reading::App("Editor.exe")));
            }
            timeline.interrupt(clock(126_000));
            sample(127_000, Some(Reading::Locked));
            sample(128_000, Some(Reading::Locked));
            assert_eq!(
                exchange_request(129_000, Session::Unlocked),
                Reply::NoMatchingActivity
            );
            sample(129_000, Some(Reading::App("Unregistered.exe")));
            for tick in (130_000..=189_000).step_by(1_000) {
                sample(tick, Some(Reading::App("Unregistered.exe")));
            }
            sample(190_000, Some(Reading::Locked));
            sample(191_000, Some(Reading::App("Terminal.exe")));
            assert_eq!(
                exchange_request(192_000, Session::Unlocked),
                Reply::NoMatchingActivity
            );

            for tick in (192_000..=251_000).step_by(1_000) {
                sample(tick, Some(Reading::App("Terminal.exe")));
            }
            sample(252_000, Some(Reading::Locked));
            sample(253_000, Some(Reading::App("Editor.exe")));
            assert_eq!(
                exchange_request(254_000, Session::Unlocked),
                Reply::Ready {
                    app: "Terminal.exe".into(),
                    foreground_ms: 61_000,
                    workspace: "Terminal files".into(),
                }
            );
            let cards = gate2_exchange_with(&host, &reviews, day + 254_000, |ui| {
                ui.named_pending_reviews()
            })
            .unwrap();
            assert_eq!(cards[0].target_label.as_deref(), Some("Terminal files"));
            assert_eq!(
                gate2_exchange_with(&host, &reviews, day + 254_000, |ui| ui.approve(id)),
                Some(Err(ApprovalFailure::ClosedProposal))
            );
            assert_eq!(
                opened.lock().unwrap().as_slice(),
                std::slice::from_ref(&expected_editor),
            );
            let terminal_receipt = gate2_exchange_with(&host, &reviews, day + 254_000, |ui| {
                ui.approve(cards[0].proposal_id)
            })
            .unwrap()
            .unwrap();
            assert_eq!(terminal_receipt.result, Ok(()));
            assert_eq!(
                *opened.lock().unwrap(),
                [expected_editor, expected_terminal]
            );

            // A missing mapped directory cannot produce a new review for another folder.
            std::fs::remove_dir(&terminal_path).unwrap();
            let ledger = Ledger::open(&path).unwrap();
            let before = ledger.records().unwrap().len();
            assert_eq!(
                exchange_request(315_000, Session::Unlocked),
                Reply::WorkspaceUnavailable
            );
            assert_eq!(ledger.records().unwrap().len(), before);

            drop(reviews);
            bindings.reverse();
            let mut reopened = WorkspaceReviews::open_for_resume(&path, &bindings, false).unwrap();
            assert_eq!(
                reopened.recent_receipts().unwrap(),
                [terminal_receipt, receipt]
            );
        }

        #[test]
        fn gate2_foreground_judgement_correlates_card_and_receipt_across_restart() {
            use crate::desktop_resident::{
                Control, DesktopLoop, DesktopWork,
                judgement::{LaunchApproval, LocalDecision},
                poll_for_judgement,
            };
            use cyberspine_core::Availability;
            use cyberspine_ipc::{JudgementOutcome as Outcome, LocalVerdict};
            use cyberspine_topbrain::{Advice, BriefPlan};
            use std::time::Instant;

            for (quiet, session, top, scoped) in [
                (false, Session::Unlocked, None, false),
                (false, Session::Unlocked, Some(Ok(true)), false),
                (false, Session::Unlocked, Some(Ok(false)), false),
                (
                    false,
                    Session::Unlocked,
                    Some(Err(Outcome::TimedOut)),
                    false,
                ),
                (false, Session::Unlocked, Some(Err(Outcome::Offline)), false),
                (true, Session::Unlocked, Some(Ok(true)), false),
                (true, Session::Locked, None, false),
                (false, Session::Unlocked, Some(Ok(true)), true),
            ] {
                let at = |ms| Clock {
                    offset_minutes_east: if quiet { 720 } else { 0 },
                    ..at(ms)
                };
                let scratch = Scratch::new();
                let entry = scratch.register_directory();
                let path = scratch.0.join("approvals.db");
                let opened = Arc::new(Mutex::new(Vec::new()));
                let reviews = Arc::new(Mutex::new(
                    WorkspaceReviews::open_with_opener(
                        &path,
                        std::slice::from_ref(&entry),
                        CountingOpener(opened.clone(), Ok(())),
                    )
                    .unwrap(),
                ));
                let activity = Arc::new(Mutex::new(Activity::Unknown));
                let middle = if scoped { "Unrelated.exe" } else { "B.exe" };
                let judgement_at = if scoped { 4_000 } else { 1_000 };
                let launch_approval = || LaunchApproval {
                    availability: Availability::Observed,
                    app: scoped.then(|| "b.EXE".to_owned()),
                };
                let start_host = || {
                    Arc::new(Mutex::new(
                        Host::start_with_desktop(
                            at(0),
                            vec![],
                            DispatchPollSource {
                                source: Samples(["A.exe", middle, middle, "B.exe", "B.exe"].into()),
                                activity: activity.clone(),
                            },
                            PollSelection {
                                foreground: true,
                                idle: true,
                            },
                        )
                        .unwrap(),
                    ))
                };
                let host = start_host();
                assert_eq!(host.lock().unwrap().policy().quiet(), quiet);
                let control = Control::new(host.clone(), Instant::now()).unwrap();
                let mut runtime = DesktopLoop {
                    worker_pending: false,
                    detector: Default::default(),
                    dispatcher: top_brain::Dispatcher::new(None),
                    judgement_approval: Some(Some(launch_approval())),
                    activity: activity.clone(),
                    reviews: Some(reviews.clone()),
                    revision: control.lock().unwrap().1.revision,
                };
                assert_eq!(
                    gate2_exchange_with(&host, &reviews, 0, |ui| ui.recent_judgements()),
                    Some(vec![])
                );

                let (mut local_calls, mut top_calls) = (0, 0);
                // Keep polling through the existing foreground coalescer and wake rearm.
                for ms in [0, 1_000, 2_000, 3_000, 4_000] {
                    let work = runtime
                        .prepare_tick(
                            &control,
                            || ms,
                            || Some(at(ms)),
                            |host, _, activity, now, tick, _, approved_judgement| {
                                let signals = CoarseSignals {
                                    wifi: Some(WifiConnectivity::Connected),
                                    power: Some(PowerState::Ac),
                                };
                                Ok((
                                    poll_for_judgement(
                                        host,
                                        now,
                                        tick,
                                        session,
                                        signals.situation_signals(),
                                        activity,
                                        approved_judgement,
                                    )?,
                                    signals.availability(),
                                ))
                            },
                            || panic!("legacy dispatcher must not consult in judgement mode"),
                        )
                        .unwrap();
                    if ms < judgement_at {
                        assert!(
                            work.is_none(),
                            "an unrelated foreground app must leave approval pending"
                        );
                        assert_eq!(
                            runtime.judgement_approval,
                            Some((session == Session::Unlocked).then(launch_approval))
                        );
                    }
                    if let Some((DesktopWork::Judgement(round), flight)) = work {
                        assert_eq!(
                            ms, judgement_at,
                            "only the foreground transition starts the round"
                        );
                        round
                            .complete(
                                &control,
                                &flight,
                                &reviews,
                                |availability| {
                                    assert_eq!(availability, Availability::Observed);
                                    local_calls += 1;
                                    Ok(if top.is_some() {
                                        LocalDecision::Escalate
                                    } else {
                                        LocalDecision::Quiet
                                    })
                                },
                                |availability| {
                                    assert_eq!(availability, Availability::Observed);
                                    top_calls += 1;
                                    (
                                        true,
                                        top.expect("quiet must never call top brain").map(|ask| {
                                            BriefPlan {
                                                recommendations: ask
                                                    .then_some(Advice::AskUser)
                                                    .into_iter()
                                                    .collect(),
                                                expires_at_ms: at(10_000).unix_ms,
                                            }
                                        }),
                                    )
                                },
                                || Some((at(ms), session, ms)),
                            )
                            .unwrap();
                    }
                }
                assert_eq!(runtime.judgement_approval, Some(None));
                let rounds =
                    gate2_exchange_with(&host, &reviews, 4_000, |ui| ui.recent_judgements())
                        .unwrap();
                if session == Session::Locked {
                    assert_eq!([local_calls, top_calls], [0, 0]);
                    assert!(rounds.is_empty());
                    continue;
                }
                assert_eq!([local_calls, top_calls], [1, usize::from(top.is_some())]);
                assert_eq!(rounds.len(), 1);
                let round = &rounds[0];
                assert_eq!(round.at_ms, at(judgement_at).unix_ms);
                let context = round.observations.as_ref().unwrap();
                assert_eq!(context.app.as_deref(), Some("B.exe"));
                assert_eq!(context.wifi_connected, Some(true));
                assert_eq!(context.on_battery, Some(false));
                let explanation = round.explanation("08:00");
                assert!(explanation.contains("前台：B.exe，Wi-Fi 已连接，已接电源"));
                assert!(explanation.contains(if top.is_some() {
                    "已询问，本地判断建议再核对一次"
                } else {
                    "不用打扰，这次切换没有产生需要确认的建议。云端判断：未询问"
                }));
                assert_eq!(
                    explanation.contains("待确认建议：打开工作区"),
                    top == Some(Ok(true))
                );
                assert_eq!(round.top_called, Some(top.is_some()));
                assert_eq!(
                    round.local,
                    if top.is_some() {
                        LocalVerdict::Escalate
                    } else {
                        LocalVerdict::Quiet
                    }
                );
                assert_eq!(
                    round.outcome,
                    match top {
                        None => Outcome::Quiet,
                        Some(Err(reason)) => reason,
                        Some(Ok(true)) => Outcome::CardPending,
                        Some(Ok(false)) => Outcome::NoActionAdvised,
                    }
                );

                assert!(opened.lock().unwrap().is_empty());
                let cards =
                    gate2_exchange_with(&host, &reviews, 4_000, |ui| ui.pending_reviews()).unwrap();
                let receipts = if top == Some(Ok(true)) {
                    assert_eq!(cards.len(), 1);
                    assert_eq!(cards[0].proposal_id, round.id);
                    let receipt =
                        gate2_exchange_with(&host, &reviews, 4_000, |ui| ui.approve(round.id))
                            .unwrap()
                            .unwrap();
                    assert_eq!(receipt.proposal_id, round.id);
                    assert_eq!(receipt.result, Ok(()));
                    assert_eq!(
                        *opened.lock().unwrap(),
                        [entry.path.canonicalize().unwrap()]
                    );
                    vec![receipt]
                } else {
                    assert!(cards.is_empty());
                    vec![]
                };

                drop((control, host, runtime, reviews));
                let reopened =
                    Arc::new(Mutex::new(WorkspaceReviews::open(&path, &[entry]).unwrap()));
                let restarted = start_host();
                assert_eq!(
                    gate2_exchange_with(&restarted, &reopened, 5_000, |ui| ui.recent_judgements()),
                    Some(rounds)
                );
                assert_eq!(
                    gate2_exchange_with(&restarted, &reopened, 5_000, |ui| ui
                        .recent_action_receipts()),
                    Some(receipts)
                );
            }
        }

        #[test]
        fn gate2_ui_approval_executes_once_and_receipt_survives_restart() {
            for (outcome, writeback_failure) in [
                (Ok(()), false),
                (Err(cyberspine_executor::OpenError::DispatchFailed), false),
                (Ok(()), true),
            ] {
                let scratch = Scratch::new();
                let entry = scratch.register_directory();
                let path = scratch.0.join("approvals.db");
                let opened = Arc::new(Mutex::new(Vec::new()));
                let reviews = WorkspaceReviews::open_with_opener(
                    &path,
                    std::slice::from_ref(&entry),
                    CountingOpener(opened.clone(), outcome),
                )
                .unwrap();
                let desktop = Desktop::with_reviews(reviews);
                let id = desktop.request.proposal_id;
                assert_eq!(
                    gate2_exchange(&desktop, 2_000, |ui| ui.recent_action_receipts()),
                    Some(vec![])
                );
                let reviews =
                    gate2_exchange(&desktop, 2_000, |ui| ui.named_pending_reviews()).unwrap();
                let [review] = reviews.as_slice() else {
                    panic!("one review expected")
                };
                assert!(review.approve_enabled);
                assert_eq!(review.proposal_id, id);
                assert_eq!(
                    review.target_label.as_deref(),
                    Some(entry.display_name.as_str())
                );
                assert_eq!(
                    gate2_exchange(&desktop, 2_000, |ui| ui.approve(0)),
                    Some(Err(ApprovalFailure::UnknownProposal))
                );

                assert!(opened.lock().unwrap().is_empty());

                let receipt = if writeback_failure {
                    let connection = rusqlite::Connection::open(&path).unwrap();
                    connection
                        .execute_batch(
                            "CREATE TRIGGER fail_receipt BEFORE INSERT ON audit
                         WHEN NEW.action = 'action_executed'
                         BEGIN SELECT RAISE(ABORT, 'receipt write failed'); END;",
                        )
                        .unwrap();
                    assert_eq!(
                        gate2_exchange(&desktop, 2_000, |ui| ui.approve(id)),
                        Some(Err(ApprovalFailure::ReceiptUnavailable)),
                    );
                    assert_eq!(
                        gate2_exchange(&desktop, 2_000, |ui| ui.approve(id)),
                        Some(Err(ApprovalFailure::ClosedProposal)),
                    );
                    assert_eq!(
                        gate2_exchange(&desktop, 2_000, |ui| ui.recent_action_receipts()),
                        None
                    );
                    connection
                        .execute_batch("DROP TRIGGER fail_receipt")
                        .unwrap();
                    gate2_exchange(&desktop, 2_000, |ui| ui.recent_action_receipts()).unwrap()[0]
                } else {
                    gate2_exchange(&desktop, 2_000, |ui| ui.approve(id))
                        .unwrap()
                        .unwrap()
                };
                assert_eq!(receipt.action_kind, DismissalActionKind::OpenWorkspace);
                assert!(receipt.at_ms >= at(2_000).unix_ms);
                assert_eq!(
                    receipt.result,
                    outcome.map_err(|_| cyberspine_ipc::ExecutionFailure::OpenFailed)
                );
                assert_eq!(
                    gate2_exchange(&desktop, 2_000, |ui| ui.recent_action_receipts()),
                    Some(vec![receipt])
                );
                assert_eq!(
                    gate2_exchange(&desktop, 2_000, |ui| ui.pending_reviews()),
                    Some(vec![])
                );
                assert_eq!(
                    gate2_exchange(&desktop, 2_000, |ui| ui.approve(id)),
                    Some(Err(ApprovalFailure::ClosedProposal))
                );
                assert_eq!(
                    *opened.lock().unwrap(),
                    [entry.path.canonicalize().unwrap()]
                );

                drop(desktop);
                let mut reopened = WorkspaceReviews::open_with_opener(
                    &path,
                    &[entry],
                    CountingOpener(opened.clone(), outcome),
                )
                .unwrap();
                assert_eq!(reopened.recent_receipts().unwrap(), [receipt]);
                assert_eq!(
                    reopened.approve(id, at(3_000).unix_ms),
                    Err(ApprovalFailure::ClosedProposal)
                );
                assert_eq!(opened.lock().unwrap().len(), 1);
            }
        }

        struct CountingOpener(
            Arc<Mutex<Vec<PathBuf>>>,
            Result<(), cyberspine_executor::OpenError>,
        );

        impl cyberspine_executor::Opener for CountingOpener {
            fn open(&mut self, path: &Path) -> Result<(), cyberspine_executor::OpenError> {
                self.0.lock().unwrap().push(path.to_owned());
                self.1
            }
        }

        #[test]
        fn gate2_ui_declined_blocked_or_expired_review_never_executes() {
            for decision in ["dismiss", "reject", "blocked", "expired"] {
                let scratch = Scratch::new();
                let entry = scratch.register_directory();
                let opened = Arc::new(Mutex::new(Vec::new()));
                let reviews = WorkspaceReviews::open_with_opener(
                    &scratch.0.join("approvals.db"),
                    std::slice::from_ref(&entry),
                    CountingOpener(opened.clone(), Ok(())),
                )
                .unwrap();
                let desktop = Desktop::with_reviews(reviews);
                let ms = if decision == "expired" {
                    1_000 + REVIEW_MS
                } else {
                    2_000
                };
                let expected = match decision {
                    "dismiss" => {
                        assert_eq!(
                            gate2_exchange(&desktop, ms, |ui| ui.dismiss(desktop.request)),
                            Some(DismissalReply::Ack)
                        );
                        ApprovalFailure::ClosedProposal
                    }
                    "reject" => {
                        assert_eq!(
                            gate2_exchange(&desktop, ms, |ui| ui.reject_review(desktop.request)),
                            Some(DismissalReply::Ack)
                        );
                        ApprovalFailure::ClosedProposal
                    }
                    "blocked" => {
                        std::fs::remove_dir(&entry.path).unwrap();
                        assert!(
                            !gate2_exchange(&desktop, ms, |ui| ui.pending_reviews()).unwrap()[0]
                                .approve_enabled
                        );
                        ApprovalFailure::Blocked
                    }
                    "expired" => ApprovalFailure::ExpiredProposal,
                    _ => unreachable!(),
                };
                assert_eq!(
                    gate2_exchange(&desktop, ms, |ui| ui.approve(desktop.request.proposal_id)),
                    Some(Err(expected)),
                );
                assert!(opened.lock().unwrap().is_empty());
                assert_eq!(
                    gate2_exchange(&desktop, ms, |ui| ui.recent_action_receipts()),
                    Some(vec![])
                );
            }
        }

        #[test]
        fn review_feed_uses_resident_clock_at_the_expiry_boundary() {
            let scratch = Scratch::new();
            let desktop = Desktop::new(&scratch.0);
            let elapsed = Arc::new(AtomicI64::new(1_000));
            let server = desktop.attach(endpoint(&scratch), {
                let elapsed = elapsed.clone();
                move || Some((at(elapsed.load(Ordering::Relaxed)), Session::Unlocked))
            });
            let ui = Client::open_ui(&scratch.0).unwrap();
            let feed = || exchange(&server, || ui.pending_reviews());
            let expected = Some(vec![PendingReviewItem {
                proposal_id: desktop.request.proposal_id,
                target_label: None,
                trial: None,
                details: None,
                action_kind: DismissalActionKind::OpenWorkspace,
                expiry_bucket: ReviewExpiryBucket::OneMinuteOrLess,
                approve_enabled: false,
            }]);
            assert_eq!(feed(), expected);
            elapsed.store(1_000 + REVIEW_MS - 1, Ordering::Relaxed);
            assert_eq!(feed(), expected);
            elapsed.store(1_000 + REVIEW_MS, Ordering::Relaxed);
            assert_eq!(feed(), Some(Vec::new()));
            assert_eq!(
                exchange(&server, || ui.dismiss_detailed(desktop.request)),
                Some(Err(DismissalFailure::ExpiredProposal))
            );
            assert!(
                !desktop
                    .reviews
                    .lock()
                    .unwrap()
                    .dismissal_cooldown_active(1_000 + REVIEW_MS)
            );
        }

        #[test]
        fn rejected_dismissals_leave_the_review_and_cooldown_unchanged() {
            use DismissalRejectReason::{Denied, Unavailable};

            let scratch = Scratch::new();
            let desktop = Desktop::new(&scratch.0);
            let server = attach_desktop_providers(
                endpoint(&scratch),
                desktop.host.clone(),
                None,
                || Some((at(2_000), Session::Unlocked)),
                || 0,
                Arc::default(),
            );
            let ui = Client::open_ui(&scratch.0).unwrap();
            let empty = exchange(&server, || ui.dismiss(desktop.request));
            assert_eq!(empty, Some(DismissalReply::Rejected(Unavailable)));
            assert_eq!(exchange(&server, || ui.pending_reviews()), None);

            let session = Arc::new(Mutex::new(Session::Unlocked));
            let server = desktop.attach(server, {
                let session = session.clone();
                move || Some((at(2_000), *session.lock().ok()?))
            });
            let unknown = DismissalRequest {
                proposal_id: 0,
                ..desktop.request
            };
            assert_eq!(
                exchange(&server, || ui.dismiss_detailed(unknown)),
                Some(Err(DismissalFailure::UnknownProposal))
            );
            assert_eq!(
                exchange(&server, || ui.dismiss(unknown)),
                Some(DismissalReply::Rejected(Denied))
            );
            for (socket, token, kind) in [
                ("agent.sock", "mcp.token", "open_workspace"),
                ("ui.sock", "ui.token", "unknown_kind"),
            ] {
                exchange(&server, || {
                    let mut stream = UnixStream::connect(scratch.0.join(socket)).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let body = serde_json::json!({
                        "version": 1,
                        "token": std::fs::read(scratch.0.join(token)).unwrap(),
                        "method": "dismiss",
                        "proposal_id": desktop.request.proposal_id.to_string(),
                        "action_kind": kind,
                        "timestamp_ms": desktop.request.timestamp_ms,
                    })
                    .to_string();
                    stream
                        .write_all(&(body.len() as u32).to_be_bytes())
                        .unwrap();
                    stream.write_all(body.as_bytes()).unwrap();
                    let mut reply = Vec::new();
                    stream.read_to_end(&mut reply).unwrap();
                    assert!(reply.is_empty());
                });
            }

            let dismiss = || exchange(&server, || ui.dismiss(desktop.request));
            let feed = || exchange(&server, || ui.pending_reviews());
            *session.lock().unwrap() = Session::Locked;
            assert_eq!(dismiss(), Some(DismissalReply::Rejected(Denied)));
            assert_eq!(feed(), None);
            *session.lock().unwrap() = Session::Unknown;
            assert_eq!(dismiss(), Some(DismissalReply::Rejected(Unavailable)));
            assert_eq!(feed(), None);
            *session.lock().unwrap() = Session::Unlocked;
            let mut host = desktop.host.lock().unwrap();
            host.pause(at(2_000), Pause::Full);
            drop(host);
            assert_eq!(dismiss(), Some(DismissalReply::Rejected(Denied)));
            assert_eq!(feed(), None);

            let review = desktop
                .reviews
                .lock()
                .unwrap()
                .confirmation(at(2_000).unix_ms)
                .unwrap()
                .unwrap()
                .confirmation
                .review;
            assert!(matches!(review.status, Status::Pending { .. }));
            let mut host = desktop.host.lock().unwrap();
            host.resume(at(2_000));
            for ms in [3_000, 4_000] {
                host.poll_with_session(at(ms), ms, Session::Unlocked)
                    .unwrap();
            }
            assert!(
                !host
                    .take_active_foreground_review(Session::Unlocked)
                    .unwrap()
            );
            for ms in [5_000, 6_000] {
                host.poll_with_session(at(ms), ms, Session::Unlocked)
                    .unwrap();
            }
            assert!(
                host.take_active_foreground_review(Session::Unlocked)
                    .unwrap()
            );
        }
    }

    struct Samples(VecDeque<&'static str>);

    impl PollSource for Samples {
        fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
            Ok(self.0.pop_front().unwrap().into())
        }

        fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
            Ok(0)
        }
    }

    pub(super) struct Scratch(pub(super) PathBuf);

    impl Scratch {
        pub(super) fn new() -> Self {
            let scratch = Self(std::env::temp_dir().join(format!(
                "cyberspine-workspace-{}-{}",
                std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
            )));
            std::fs::create_dir(&scratch.0).unwrap();
            scratch
        }

        pub(super) fn register_directory(&self) -> WorkspaceRegistration {
            let path = self.0.join("workspace");
            std::fs::create_dir(&path).unwrap();
            WorkspaceRegistration {
                display_name: "Workspace".into(),
                path,
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn provider_work_keeps_the_same_foreground_sample_current() {
        use super::{Control, DesktopLoop, overview, top_brain};
        use cyberspine_ipc::today::TodayActivityProvider;
        use std::time::{Duration, Instant};

        let start = Instant::now() - Duration::from_secs(8);
        let now = super::clock().unwrap();
        let host = Arc::new(Mutex::new(
            Host::start_with_desktop(
                now,
                Vec::new(),
                Samples(["A.exe"; 9].into()),
                PollSelection {
                    foreground: true,
                    idle: false,
                },
            )
            .unwrap(),
        ));
        let control = Arc::new(Control::new(host, start).unwrap());
        let mut runtime = DesktopLoop {
            worker_pending: true,
            detector: super::TransitionDetector::default(),
            dispatcher: top_brain::Dispatcher::new(None),
            judgement_approval: None,
            activity: Arc::new(Mutex::new(super::Activity::Unknown)),
            reviews: None,
            revision: control.lock().unwrap().1.revision,
        };
        let flight = control.lock().unwrap().1.begin();
        let current_tick = super::elapsed_ms(start);
        let reads = overview::Reads {
            control: control.clone(),
            timeline: None,
            start,
        };
        for tick in (0..=8).map(|second| current_tick - 8_000 + second * 1_000) {
            let wall = Clock {
                unix_ms: now.unix_ms + tick,
                ..now
            };
            let dispatch = runtime
                .prepare_tick(
                    &control,
                    || tick,
                    || Some(wall),
                    |host, _, activity, now, tick, gate, _| {
                        let observed = super::poll(
                            host,
                            now,
                            tick,
                            Session::Unlocked,
                            SituationSignals::default(),
                            None,
                            activity,
                        )?;
                        gate.recent.observe(now, tick, host.foreground_at(tick));
                        Ok((observed, cyberspine_core::Availability::Unavailable))
                    },
                    || panic!("must not prepare another provider flight"),
                )
                .unwrap();
            assert!(dispatch.is_none());
        }
        let status = reads.overview_live().unwrap();
        assert!(status.fresh_for_ms.is_some_and(|lease| lease > 0));
        let span = status.foreground.unwrap();
        assert_eq!(span.app, "A.exe");
        assert_eq!(span.duration_ms, 8_000);
        // The old per-client wall-clock cutoff discarded this reply if the
        // display clock moved. Authority comes from the resident tick.
        assert!(span.observed_ms > super::clock().unwrap().unix_ms);
        assert!(control.lock().unwrap().1.finish(&flight));
    }

    #[test]
    fn pause_skips_the_full_tick_and_resume_uses_fresh_baselines() {
        use super::{
            Activity, Control, DesktopLoop, DispatchPollSource, POWER, WIFI, poll, top_brain,
        };
        use cyberspine_agent::resident::DailyActivitySnapshot;
        use cyberspine_core::Availability;
        use cyberspine_ipc::{ControlHandler, ControlReply, ControlRequest, ControlTarget};
        use cyberspine_policy::sensor_permissions::{SensorOptIn, SensorPermissionRegistry};
        use cyberspine_sensing_win::PowerSource;
        use std::{cell::Cell, sync::atomic::AtomicUsize, time::Instant};

        struct Counted([Arc<AtomicUsize>; 2]);

        impl PollSource for Counted {
            fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
                self.0[0].fetch_add(1, Ordering::Relaxed);
                Ok("A.exe".into())
            }

            fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
                self.0[1].fetch_add(1, Ordering::Relaxed);
                Ok(0)
            }
        }

        let at = |ms| Clock {
            unix_ms: 43_200_000 + ms,
            offset_minutes_east: 0,
        };
        let activity = Arc::new(Mutex::new(Activity::Unknown));
        let calls = [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))];
        let selected = PollSelection {
            foreground: true,
            idle: true,
        };
        let host = Arc::new(Mutex::new(
            Host::start_with_desktop(
                at(0),
                vec![],
                DispatchPollSource {
                    source: Counted(calls.clone()),
                    activity: activity.clone(),
                },
                selected,
            )
            .unwrap(),
        ));
        let control = Control::new(host.clone(), Instant::now()).unwrap();
        let mut runtime = DesktopLoop {
            worker_pending: false,
            detector: Default::default(),
            dispatcher: top_brain::Dispatcher::new(Some(Availability::Observed)),
            judgement_approval: None,
            activity,
            reviews: None,
            revision: control.status().unwrap().revision,
        };
        let mut permissions = SensorPermissionRegistry::default();
        for id in [WIFI, POWER] {
            permissions.enable(SensorOptIn::record_explicit(id, at(0).unix_ms).unwrap());
        }
        let session_calls = Cell::new(0);
        let wifi_calls = Cell::new(0);
        let power_calls = Cell::new(0);
        let config_calls = Cell::new(0);
        let sent = Cell::new(0);
        let mut transitions = Vec::new();
        let mut tick = |runtime: &mut DesktopLoop, ms, online| {
            let work = runtime
                .prepare_tick(
                    &control,
                    || ms,
                    || Some(at(ms)),
                    |host, detector, activity, now, ms, _, _| {
                        session_calls.set(session_calls.get() + 1);
                        let coarse = CoarseSignals::read(
                            &permissions,
                            || {
                                wifi_calls.set(wifi_calls.get() + 1);
                                if online {
                                    WifiConnectivity::Connected
                                } else {
                                    WifiConnectivity::NotConnected
                                }
                            },
                            || {
                                power_calls.set(power_calls.get() + 1);
                                if online {
                                    PowerSource::Ac
                                } else {
                                    PowerSource::Battery { level_bucket: None }
                                }
                            },
                        );
                        let mut sampled = poll(
                            host,
                            now,
                            ms,
                            Session::Unlocked,
                            coarse.situation_signals(),
                            None,
                            activity,
                        )?;
                        // Ensure the dispatcher would probe its configuration on this fixture.
                        sampled.wake_allowed = ms >= 2_000;
                        let observed = coarse.availability();
                        coarse.emit_transitions(detector, ms, now.unix_ms, |line| {
                            transitions.push(line)
                        });
                        Ok((sampled, observed))
                    },
                    || {
                        config_calls.set(config_calls.get() + 1);
                        true
                    },
                )
                .unwrap();
            if let Some((_, flight)) = work {
                sent.set(sent.get() + 1);
                assert!(control.lock().unwrap().1.finish(&flight));
            }
        };
        let set = |target, ms| {
            control
                .set_with_clock(
                    ControlRequest {
                        target,
                        revision: control.status().unwrap().revision,
                    },
                    || Some(at(ms)),
                )
                .unwrap()
        };

        // Revoke a launch approval that has never reached the provider. Both
        // channels have an unconfirmed transition at the time of the pause.
        tick(&mut runtime, 0, false);
        tick(&mut runtime, 1_000, true);
        assert_eq!(config_calls.get(), 0);
        let status_before = host.lock().unwrap().desktop_status();
        let counts_before = host.lock().unwrap().daily_activity_snapshot(at(1_000));
        assert_eq!(
            set(ControlTarget::PauseFull, 1_001),
            ControlReply::Completed
        );
        for ms in [2_000, 5_000, 15_000] {
            tick(&mut runtime, ms, true);
        }

        assert_eq!(
            calls.each_ref().map(|count| count.load(Ordering::Relaxed)),
            [2, 2]
        );
        assert_eq!(
            [session_calls.get(), wifi_calls.get(), power_calls.get()],
            [2; 3]
        );
        assert_eq!((config_calls.get(), sent.get()), (0, 0));
        let paused = host.lock().unwrap().desktop_status();
        assert_eq!(paused.pending_escalations, 0);
        assert_eq!(
            paused.last_escalation_sequence,
            status_before.last_escalation_sequence
        );
        assert_eq!(
            host.lock().unwrap().daily_activity_snapshot(at(15_000)),
            counts_before
        );
        assert_eq!(set(ControlTarget::Resume, 15_000), ControlReply::Completed);
        assert!(
            host.lock()
                .unwrap()
                .audited_snapshot(at(15_000))
                .unwrap()
                .facts
                .is_empty()
        );
        assert_eq!(host.lock().unwrap().perception_tick_age(15_000), None);

        tick(&mut runtime, 15_001, true);
        tick(&mut runtime, 16_001, true);
        assert_eq!(
            calls.each_ref().map(|count| count.load(Ordering::Relaxed)),
            [4, 4]
        );
        assert_eq!(
            [session_calls.get(), wifi_calls.get(), power_calls.get()],
            [4; 3]
        );
        assert_eq!((config_calls.get(), sent.get()), (0, 0));
        assert!(transitions.is_empty());
        let DailyActivitySnapshot::Observed(before) = counts_before else {
            panic!("expected baseline rounds")
        };
        let DailyActivitySnapshot::Observed(after) =
            host.lock().unwrap().daily_activity_snapshot(at(16_001))
        else {
            panic!("expected resumed rounds");
        };
        assert_eq!(after.rounds, before.rounds + 2);
        assert_eq!(after.escalated, before.escalated);
        assert_eq!(
            host.lock()
                .unwrap()
                .desktop_status()
                .last_escalation_sequence,
            status_before.last_escalation_sequence
        );
    }

    #[test]
    fn desktop_poll_passes_current_coarse_readings_to_situation_judgement() {
        use cyberspine_cognition::wake_gate::situation::{
            SituationAssessment, SituationDecision, SituationReason,
        };
        let initial = Clock {
            unix_ms: 43_200_000,
            offset_minutes_east: 0,
        };
        let mut host = Host::start_with_desktop(
            initial,
            vec![],
            Samples(VecDeque::new()),
            PollSelection {
                foreground: false,
                idle: true,
            },
        )
        .unwrap();
        for (ms, power, decision, reason) in [
            (
                0,
                Some(PowerState::Battery),
                SituationDecision::Watch,
                SituationReason::OfflineObserved,
            ),
            (
                1_000,
                None,
                SituationDecision::Unjudged,
                SituationReason::UnavailableTelemetry,
            ),
        ] {
            let signals = CoarseSignals {
                wifi: Some(WifiConnectivity::NotConnected),
                power,
            };
            poll_at(
                &mut host,
                Clock {
                    unix_ms: initial.unix_ms + ms,
                    ..initial
                },
                ms,
                Session::Unlocked,
                signals.situation_signals(),
                None,
            )
            .unwrap();
            assert_eq!(
                host.desktop_status().situation,
                Some(SituationAssessment { decision, reason })
            );
        }
    }

    #[test]
    fn resident_wake_uses_the_existing_idle_read_for_dispatch() {
        use super::{
            Activity, DispatchPollSource, SituationTelemetry, WakeReason, dispatch_poll, top_brain,
        };
        use cyberspine_core::Availability;

        let now = Clock {
            unix_ms: 43_200_000,
            offset_minutes_east: 0,
        };
        let activity = Arc::new(Mutex::new(Activity::Unknown));
        let mut host = Host::start_with_desktop(
            now,
            vec![],
            DispatchPollSource {
                source: Samples(["A.exe", "B.exe"].into()),
                activity: activity.clone(),
            },
            PollSelection {
                foreground: true,
                idle: true,
            },
        )
        .unwrap();
        let signals = CoarseSignals {
            wifi: Some(WifiConnectivity::Connected),
            power: Some(PowerState::Ac),
        }
        .situation_signals();
        let mut dispatcher = top_brain::Dispatcher::new(Some(Availability::Observed));
        let mut prepared = false;
        for (tick, session) in [
            (0, Session::Unlocked),
            (1_000, Session::Unlocked),
            (2_000, Session::Locked),
        ] {
            let now = Clock {
                unix_ms: now.unix_ms + tick,
                ..now
            };
            poll_at(&mut host, now, tick, session, signals, None).unwrap();
            let poll = dispatch_poll(&host, now, tick, session, signals, &activity);
            if session == Session::Locked {
                assert_eq!(poll.blocked, Some(top_brain::BlockReason::SessionLocked));
                assert_eq!(poll.telemetry, SituationTelemetry::Unavailable);
                assert!(!poll.wake_allowed);
                assert_eq!(
                    top_brain::admit(
                        &mut host,
                        now,
                        session,
                        top_brain::Admission::ApprovedJudgement
                    ),
                    Err(top_brain::BlockReason::SessionLocked)
                );
            } else {
                assert!(
                    matches!(poll.telemetry, SituationTelemetry::Sample { context, .. } if context.activity == Activity::Active)
                );
                assert_eq!(
                    poll.assessment.unwrap().reason,
                    super::SituationReason::ContextClear
                );
                let woke =
                    host.desktop_status().wake_decision == Some(WakeReason::ActiveForeground);
                let dispatched = dispatcher
                    .prepare_logged(poll, Availability::Observed, || {
                        assert!(woke);
                        true
                    })
                    .is_some();
                assert_eq!(dispatched, woke);
                prepared |= dispatched;
            }
        }
        assert!(prepared, "an eligible foreground wake must reach dispatch");

        let midnight = Clock {
            unix_ms: now.unix_ms + 3_000,
            offset_minutes_east: 720,
        };
        host.refresh_policy(midnight);
        let poll = dispatch_poll(
            &host,
            midnight,
            3_000,
            Session::Unlocked,
            signals,
            &activity,
        );
        assert_eq!(poll.blocked, Some(top_brain::BlockReason::QuietHours));
        let mut brief = top_brain::Dispatcher::new(Some(Availability::Observed));
        assert!(
            brief
                .prepare_logged(poll, Availability::Observed, || {
                    panic!("quiet-hours brief must not consult the provider")
                })
                .is_none()
        );
        assert_eq!(
            top_brain::admit(
                &mut host,
                midnight,
                Session::Unlocked,
                top_brain::Admission::Brief
            ),
            Err(top_brain::BlockReason::QuietHours)
        );
    }

    #[test]
    fn gated_foreground_episodes_create_one_review_per_cooldown() {
        // Fixed midday UTC: a real clock falls inside default quiet hours
        // in the evening and suppresses the review this test expects.
        let initial = Clock {
            unix_ms: 1_797_249_600_000,
            offset_minutes_east: 0,
        };
        let scratch = Scratch::new();
        let path = scratch.0.join("approval.db");
        let mut reviews = WorkspaceReviews::open(&path, &[]).unwrap();
        let host = Arc::new(Mutex::new(
            Host::start_with_desktop(
                initial,
                vec![],
                Samples(
                    [
                        "A.exe", "B.exe", "B.exe", "C.exe", "C.exe", "D.exe", "E.exe",
                    ]
                    .into(),
                ),
                PollSelection {
                    foreground: true,
                    idle: true,
                },
            )
            .unwrap(),
        ));
        let elapsed = Arc::new(AtomicI64::new(0));
        let at = move |ms| Clock {
            unix_ms: initial.unix_ms + ms,
            ..initial
        };
        let provider = Host::read_provider_with_approvals(
            &host,
            Some(PendingReviews::open(&path).unwrap()),
            {
                let elapsed = elapsed.clone();
                move || Some((at(elapsed.load(Ordering::Relaxed)), Session::Unlocked))
            },
        )
        .unwrap();
        let ledger = Ledger::open(&path).unwrap();
        for (ms, expected, proposed) in [
            (0, "zero", 0),
            (1_000, "one", 1),
            (2_000, "one", 1),
            (3_000, "one", 1),
            (4_000, "one", 1),
            (1_000 + REVIEW_MS, "zero", 1),
            (2_000 + REVIEW_MS, "one", 2),
        ] {
            poll_at(
                &mut host.lock().unwrap(),
                at(ms),
                ms,
                Session::Unlocked,
                SituationSignals::default(),
                Some(&mut reviews),
            )
            .unwrap();
            elapsed.store(ms, Ordering::Relaxed);
            let status = provider.coarse_resident_status().unwrap();
            assert_eq!(
                serde_json::to_value(status).unwrap()["pending_proposal_count_bucket"],
                expected,
                "poll at {ms}"
            );
            assert_eq!(
                ledger
                    .records()
                    .unwrap()
                    .iter()
                    .filter(|record| matches!(
                        record.metadata.transition,
                        Transition::Proposed { .. }
                    ))
                    .count(),
                proposed,
                "poll at {ms}",
            );
        }
    }

    fn assert_blocked(reviews: &mut WorkspaceReviews, now: i64, reason: WorkspaceBlocked) {
        let view = reviews.confirmation(now).unwrap().unwrap();
        assert_eq!(view.blocked, Some(reason));
        assert!(view.confirmation.display_name.is_none());
        assert!(matches!(
            view.confirmation.review.status,
            Status::Pending { .. }
        ));
        let shown = view.confirmation.review.identity;
        assert!(matches!(
            reviews.approve(shown.proposal_id, now),
            Err(ApprovalFailure::Blocked)
        ));
    }

    #[test]
    fn unregistered_workspace_stays_disabled() {
        let scratch = Scratch::new();
        let _unregistered = scratch.register_directory();
        let mut reviews = WorkspaceReviews::open(&scratch.0.join("approvals.db"), &[]).unwrap();
        reviews.observe(1, 1, true).unwrap();
        assert_blocked(&mut reviews, 2, WorkspaceBlocked::Unregistered);
    }

    #[test]
    fn duplicate_registration_stays_disabled() {
        let scratch = Scratch::new();
        let entry = scratch.register_directory();
        let duplicate = WorkspaceRegistration {
            display_name: entry.display_name.clone(),
            path: entry.path.clone(),
        };
        let mut reviews =
            WorkspaceReviews::open(&scratch.0.join("approvals.db"), &[entry, duplicate]).unwrap();
        reviews.observe(1, 1, true).unwrap();
        assert_blocked(&mut reviews, 2, WorkspaceBlocked::Ambiguous);
    }

    struct TestOpener(Result<(), cyberspine_executor::OpenError>);

    #[test]
    fn unlock_suggestion_uses_the_pre_lock_app_and_requires_approval() {
        use super::{
            resume,
            today::{Reading, Timeline},
        };
        use cyberspine_app::workspace_review::WorkspaceBinding;
        use cyberspine_ipc::{ControlRevision, WorkspaceResumeReply};
        use std::path::Path;

        let scratch = Scratch::new();
        let registration = scratch.register_directory();
        let expected = registration.path.canonicalize().unwrap();
        let opened = Arc::new(Mutex::new(Vec::<PathBuf>::new()));

        struct RecordingOpener(Arc<Mutex<Vec<PathBuf>>>);
        impl cyberspine_executor::Opener for RecordingOpener {
            fn open(&mut self, path: &Path) -> Result<(), cyberspine_executor::OpenError> {
                self.0.lock().unwrap().push(path.to_owned());
                Ok(())
            }
        }

        let reviews = Mutex::new(
            WorkspaceReviews::open_for_resume_with_opener(
                &scratch.0.join("approvals.db"),
                &[WorkspaceBinding {
                    app: "Editor.exe".into(),
                    registration,
                }],
                false,
                || RecordingOpener(opened.clone()),
            )
            .unwrap(),
        );
        let at = |ms| Clock {
            unix_ms: 144_000_000 + ms,
            offset_minutes_east: 0,
        };
        let timeline = Timeline::open(&scratch.0, at(0)).unwrap();
        let revision = ControlRevision::new_instance().unwrap();
        let observe =
            |ms, reading| timeline.observe_and_match_unlock(at(ms), ms, revision, Some(reading));
        for ms in (0..=60_000).step_by(1_000) {
            assert!(observe(ms, Reading::App("Editor.exe")).is_none());
        }
        // Idle before locking can preserve the app without adding foreground time.
        assert!(observe(61_000, Reading::Idle).is_none());
        assert!(observe(62_000, Reading::Locked).is_none());
        assert!(observe(63_000, Reading::Locked).is_none());
        let lock = observe(64_000, Reading::App("Browser.exe")).unwrap();
        assert_eq!(
            resume::on_unlock(&reviews, at(64_000), 64_000, lock),
            WorkspaceResumeReply::Ready {
                app: "Editor.exe".into(),
                foreground_ms: 60_000,
                workspace: "Workspace".into(),
            }
        );
        assert!(observe(65_000, Reading::App("Browser.exe")).is_none());
        assert!(opened.lock().unwrap().is_empty());
        let mut reviews = reviews.into_inner().unwrap();
        let id = reviews
            .current_review(at(65_000).unix_ms)
            .unwrap()
            .unwrap()
            .identity
            .proposal_id;
        assert!(reviews.approve(id ^ 1, at(66_000).unix_ms).is_err());
        assert!(opened.lock().unwrap().is_empty());
        let receipt = reviews.approve(id, at(67_000).unix_ms).unwrap();
        assert_eq!(receipt.result, Ok(()));
        assert_eq!(*opened.lock().unwrap(), [expected]);
        assert_eq!(reviews.recent_receipts().unwrap(), [receipt]);
    }

    #[test]
    fn confirmation_trial_and_resume_share_one_pending_card_for_a_single_mapping() {
        use cyberspine_app::workspace_review::{Offer, WorkspaceBinding};
        use cyberspine_ipc::TrialReply;

        let scratch = Scratch::new();
        let binding = WorkspaceBinding {
            app: "Editor.exe".into(),
            registration: scratch.register_directory(),
        };
        let mut reviews = WorkspaceReviews::open_for_resume_with_opener(
            &scratch.0.join("approvals.db"),
            std::slice::from_ref(&binding),
            false,
            || TestOpener(Ok(())),
        )
        .unwrap();
        let target = reviews.resume_target("editor.exe").unwrap();
        assert_eq!(reviews.start_trial(1), TrialReply::Started);
        assert!(matches!(
            reviews.offer_resume(2, 2, target, cyberspine_ipc::ReviewReason::Unlock),
            Ok(Offer::Skipped)
        ));
        let trial_id = reviews
            .confirmation(2)
            .unwrap()
            .unwrap()
            .confirmation
            .review
            .identity
            .proposal_id;
        assert_eq!(reviews.approve(trial_id, 3).unwrap().result, Ok(()));
        assert!(matches!(
            reviews.offer_resume(
                REVIEW_MS + 4,
                REVIEW_MS + 4,
                target,
                cyberspine_ipc::ReviewReason::Unlock
            ),
            Ok(Offer::Pending)
        ));
        assert_eq!(reviews.start_trial(REVIEW_MS + 5), TrialReply::Busy);
        let card = reviews.confirmation(REVIEW_MS + 5).unwrap().unwrap();
        assert!(card.trial.is_none());
        assert_ne!(card.confirmation.review.identity.proposal_id, trial_id);
    }

    #[test]
    fn confirmation_trial_executes_only_after_approval_and_keeps_receipts() {
        use cyberspine_ipc::{ExecutionFailure, TrialReply};
        use std::path::Path;

        for expected in [
            Ok(()),
            Err(ExecutionFailure::Ignored),
            Err(ExecutionFailure::TimedOut),
        ] {
            let scratch = Scratch::new();
            let entry = scratch.register_directory();
            let db = scratch.0.join("approvals.db");
            let calls = Arc::new(Mutex::new(Vec::new()));
            let opened = calls.clone();
            struct RecordingOpener(Arc<Mutex<Vec<PathBuf>>>);
            impl cyberspine_executor::Opener for RecordingOpener {
                fn open(&mut self, path: &Path) -> Result<(), cyberspine_executor::OpenError> {
                    self.0.lock().unwrap().push(path.to_owned());
                    Ok(())
                }
            }
            let mut reviews = WorkspaceReviews::open_with_opener(
                &db,
                std::slice::from_ref(&entry),
                RecordingOpener(opened),
            )
            .unwrap();
            assert_eq!(reviews.start_trial(1), TrialReply::Started);
            assert_eq!(reviews.start_trial(2), TrialReply::Busy);
            let card = reviews.confirmation(2).unwrap().unwrap();
            let trial = card.trial.unwrap();
            // The card shows the canonical path (verbatim prefix
            // stripped); the raw temp path may differ on runners whose
            // TEMP contains short names or junctions.
            let canonical = entry.path.canonicalize().unwrap();
            let canonical = canonical.to_str().unwrap();
            let expected_path = canonical.strip_prefix(r"\\?\").unwrap_or(canonical);
            assert_eq!(trial.path, expected_path);
            let deadline = trial.expires_at_ms;
            let id = card.confirmation.review.identity.proposal_id;
            assert!(calls.lock().unwrap().is_empty());
            match expected {
                Ok(()) => {
                    assert_eq!(reviews.approve(id, 3).unwrap().result, expected);
                    assert_eq!(*calls.lock().unwrap(), [entry.path.canonicalize().unwrap()]);
                }
                Err(ExecutionFailure::Ignored) => assert!(reviews.dismiss(id, 3, 3).unwrap()),
                Err(ExecutionFailure::TimedOut) => {
                    assert_eq!(
                        reviews.approve(id, deadline),
                        Err(ApprovalFailure::ExpiredProposal)
                    );
                }
                _ => unreachable!(),
            }
            assert!(reviews.approve(id, deadline + 1).is_err());
            assert_eq!(calls.lock().unwrap().len(), usize::from(expected.is_ok()));
            let receipts = reviews.recent_receipts().unwrap();
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].result, expected);
            drop(reviews);
            let mut restarted = WorkspaceReviews::open(&db, &[entry]).unwrap();
            assert_eq!(restarted.recent_receipts().unwrap(), receipts);
        }
    }

    #[test]
    fn winui_checks_before_approval_and_again_before_opening() {
        use cyberspine_ipc::ExecutionFailure;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct RecordingOpener(Arc<AtomicUsize>);
        impl cyberspine_executor::Opener for RecordingOpener {
            fn open(&mut self, _: &std::path::Path) -> Result<(), cyberspine_executor::OpenError> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
        }

        for second in [Ok(()), Err(ApprovalFailure::WindowChanged)] {
            let scratch = Scratch::new();
            let entry = scratch.register_directory();
            let db = scratch.0.join("approvals.db");
            let calls = Arc::new(AtomicUsize::new(0));
            let mut reviews = WorkspaceReviews::open_with_opener(
                &db,
                std::slice::from_ref(&entry),
                RecordingOpener(calls.clone()),
            )
            .unwrap();
            let id = show_registered(&mut reviews).proposal_id;

            assert_eq!(
                reviews.approve_checked(id, 3, || Err(ApprovalFailure::ContextUnverified)),
                Err(ApprovalFailure::ContextUnverified)
            );
            assert!(reviews.recent_receipts().unwrap().is_empty());
            assert_eq!(calls.load(Ordering::Relaxed), 0);
            let mut reads = [Ok(()), second].into_iter();
            assert_eq!(
                reviews
                    .approve_checked(id, 4, || reads.next().unwrap())
                    .map(|receipt| receipt.result),
                second.map(|()| Ok(()))
            );
            assert!(reads.next().is_none());
            assert_eq!(calls.load(Ordering::Relaxed), usize::from(second.is_ok()));
            assert!(reviews.approve_checked(id, 5, || unreachable!()).is_err());
            let receipts = reviews.recent_receipts().unwrap();
            assert_eq!(receipts.len(), 1);
            assert_eq!(
                receipts[0].result,
                second.map_err(|_| ExecutionFailure::AuthorizationFailed)
            );
            drop(reviews);
            let mut restarted = WorkspaceReviews::open(&db, &[entry]).unwrap();
            assert_eq!(restarted.recent_receipts().unwrap(), receipts);
        }
    }

    impl cyberspine_executor::Opener for TestOpener {
        fn open(&mut self, _: &std::path::Path) -> Result<(), cyberspine_executor::OpenError> {
            self.0
        }
    }

    fn show_registered(reviews: &mut WorkspaceReviews) -> Identity {
        reviews.observe(1, 1, true).unwrap();
        let view = reviews.confirmation(2).unwrap().unwrap();
        assert_eq!(view.blocked, None);
        assert_eq!(view.confirmation.display_name, Some("Workspace"));
        view.confirmation.review.identity
    }

    #[test]
    fn vanished_path_disables_pending_approval() {
        let scratch = Scratch::new();
        let entry = scratch.register_directory();
        let mut reviews = WorkspaceReviews::open(
            &scratch.0.join("approvals.db"),
            std::slice::from_ref(&entry),
        )
        .unwrap();
        let shown = show_registered(&mut reviews);
        std::fs::remove_dir(&entry.path).unwrap();
        // A stale card also fails when the host sends approval without a fresh read.
        assert!(matches!(
            reviews.approve(shown.proposal_id, 3),
            Err(ApprovalFailure::Blocked)
        ));
        assert_blocked(
            &mut reviews,
            4,
            WorkspaceBlocked::Directory(IdentityError::Missing),
        );
    }

    #[test]
    fn replacement_at_same_path_changes_digest_and_disables_pending_approval() {
        let scratch = Scratch::new();
        let entry = scratch.register_directory();
        let original = WorkspaceIdentity::read(&entry.path).unwrap();
        assert_eq!(
            WorkspaceIdentity::read(&entry.path).unwrap().digest(),
            original.digest()
        );
        let mut reviews = WorkspaceReviews::open(
            &scratch.0.join("approvals.db"),
            std::slice::from_ref(&entry),
        )
        .unwrap();
        show_registered(&mut reviews);
        std::fs::rename(&entry.path, scratch.0.join("original")).unwrap();
        std::fs::create_dir(&entry.path).unwrap();
        let replacement = WorkspaceIdentity::read(&entry.path).unwrap();
        assert_eq!(original.canonical_path(), replacement.canonical_path());
        assert_ne!(original.digest(), replacement.digest());
        assert_blocked(
            &mut reviews,
            3,
            WorkspaceBlocked::Directory(IdentityError::Changed),
        );

        // A fresh registration of the replacement can be explicitly approved.
        let mut fresh = WorkspaceReviews::open_with_opener(
            &scratch.0.join("fresh.db"),
            &[entry],
            TestOpener(Ok(())),
        )
        .unwrap();
        let shown = show_registered(&mut fresh);
        fresh.approve(shown.proposal_id, 3).unwrap();
        let view = fresh.confirmation(4).unwrap().unwrap();
        assert_eq!(
            view.confirmation.review.status,
            Status::Closed(Outcome::Consumed)
        );
    }
}
