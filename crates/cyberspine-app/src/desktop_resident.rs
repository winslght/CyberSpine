use crate::coarse_sensing::{CoarseSignals, POWER, TransitionDetector, WIFI, permission_status};
use crate::mcp_stdio::{clock, session};
use cyberspine_agent::{
    Error, ResidentController,
    resident::{
        Clock, DropAudit, PendingReviews, Session,
        desktop::{POLL_INTERVAL, PollSelection},
    },
};
use cyberspine_app::workspace_review::{WorkspaceRegistration, WorkspaceReviews};
use cyberspine_ipc::{ConsoleShutdown, ReadServer, StoppableListener};
use cyberspine_policy::sensor_permissions::{SensorOptIn, SensorPermissionRegistry};
use std::{
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Instant,
};

#[cfg(unix)]
const USAGE: &str =
    "Usage: cyberspine --agent --serve --ipc DIR [--approvals DB] [--workspace LABEL ABS_DIR]";
#[cfg(windows)]
const USAGE: &str = "Usage: cyberspine --agent --serve --ipc-user-sid SID [--approvals DB] [--sense-foreground] [--sense-idle] [--sense-wifi] [--sense-power] [--workspace LABEL ABS_DIR]";

struct Options {
    selected: PollSelection,
    sense_wifi: bool,
    sense_power: bool,
    endpoint: String,
    approvals: Option<PathBuf>,
    workspaces: Vec<WorkspaceRegistration>,
}

impl Options {
    fn parse(args: &[String]) -> Option<Self> {
        #[cfg(unix)]
        let endpoint_flag = "--ipc";
        #[cfg(windows)]
        let endpoint_flag = "--ipc-user-sid";

        let mut endpoint = None;
        let mut options = Self {
            selected: PollSelection::default(),
            sense_wifi: false,
            sense_power: false,
            endpoint: String::new(),
            approvals: None,
            workspaces: Vec::new(),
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
                "--workspace" => options.workspaces.push(WorkspaceRegistration {
                    display_name: args.next()?.clone(),
                    path: PathBuf::from(args.next()?),
                }),
                #[cfg(windows)]
                "--sense-foreground" => options.selected.foreground = true,
                #[cfg(windows)]
                "--sense-idle" => options.selected.idle = true,
                #[cfg(windows)]
                "--sense-wifi" if !options.sense_wifi => options.sense_wifi = true,
                #[cfg(windows)]
                "--sense-power" if !options.sense_power => options.sense_power = true,
                _ => return None,
            }
        }
        options.endpoint = endpoint?;
        Some(options)
    }
}

pub fn serve(args: &[String]) -> ExitCode {
    let Some(options) = Options::parse(args) else {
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
    let server = match bind(&options.endpoint) {
        Ok(server) => server,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    #[cfg(windows)]
    let (server, _published_ui_token) = server;
    match run(server, &shutdown, options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("Desktop resident stopped after a local error");
            ExitCode::FAILURE
        }
    }
}

#[cfg(unix)]
fn bind(dir: &str) -> Result<cyberspine_ipc::Server, &'static str> {
    cyberspine_ipc::Server::bind(dir.as_ref()).map_err(|error| match error.kind() {
        std::io::ErrorKind::AddrInUse => "Local agent already running",
        _ => "Cannot bind private IPC endpoint",
    })
}

#[cfg(windows)]
fn bind(
    sid: &str,
) -> Result<
    (
        cyberspine_ipc::windows::Server,
        Option<cyberspine_ipc::windows::PublishedUiToken>,
    ),
    &'static str,
> {
    use cyberspine_ipc::windows::{BindPipeError, Server, publish_ui_token};
    use std::io::{IsTerminal, Read, Write, stderr, stdin};

    let mut input = stdin().lock();
    let mut mcp = [0; 32];
    let mut ui = [0; 32];
    if input.is_terminal()
        || input.read_exact(&mut mcp).is_err()
        || input.read_exact(&mut ui).is_err()
    {
        return Err("Cannot read IPC provisioning from the trusted launcher");
    }
    let server = Server::bind_desktop_pipe(sid, mcp, ui).map_err(|error| match error {
        BindPipeError::AlreadyRunning(_) => "Local agent already running",
        BindPipeError::Io(_) => "Cannot bind private IPC endpoint",
    })?;
    let published_ui_token = match publish_ui_token(&ui) {
        Ok(guard) => Some(guard),
        Err(error) => {
            let _ = writeln!(
                stderr().lock(),
                "Cannot publish desktop resident Ui token ({}). Continuing to serve.",
                error.kind()
            );
            None
        }
    };
    Ok((server, published_ui_token))
}

type Host = ResidentController<Vec<DropAudit>>;

fn start_host(clock: Clock, selected: PollSelection) -> Result<Host, Error> {
    #[cfg(windows)]
    {
        use cyberspine_agent::resident::desktop::WindowsPollSource;
        ResidentController::start_with_desktop(clock, Vec::new(), WindowsPollSource, selected)
    }
    #[cfg(unix)]
    {
        let _ = selected;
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

fn run<L>(server: ReadServer<L>, shutdown: &ConsoleShutdown, options: Options) -> Result<(), Error>
where
    L: StoppableListener + Sync,
    L::Stream: Send,
{
    let initial_clock = clock().ok_or(Error::Unavailable)?;
    let Options {
        selected,
        sense_wifi,
        sense_power,
        approvals,
        workspaces,
        ..
    } = options;
    let mut permissions = SensorPermissionRegistry::default();
    for (requested, id) in [(sense_wifi, WIFI), (sense_power, POWER)] {
        if requested {
            permissions.enable(
                SensorOptIn::record_explicit(id, initial_clock.unix_ms)
                    .map_err(|_| Error::Unavailable)?,
            );
        }
    }
    let mut detector = TransitionDetector::default();
    let host = Arc::new(Mutex::new(start_host(initial_clock, selected)?));
    let approvals = approvals.as_deref();
    let mut reviews = approvals
        .filter(|_| selected.foreground && selected.idle)
        .and_then(|path| WorkspaceReviews::open(path, &workspaces).ok());
    let approvals = approvals.and_then(|path| PendingReviews::open(path).ok());
    let provider = ResidentController::read_provider_with_approvals(&host, approvals, || {
        Some((clock()?, session()))
    })?;
    let stop_listener = AtomicBool::new(false);
    let start = Instant::now();
    let (poll_result, listener_result) = thread::scope(|scope| {
        let listener = scope.spawn(|| {
            server.serve_coarse_until(&provider, || {
                shutdown.requested() || stop_listener.load(Ordering::Relaxed)
            })
        });
        let poll_result: Result<(), Error> = {
            let _stop = StopListener(&stop_listener);
            println!(
                "Desktop resident running. Foreground enabled: {}. Idle enabled: {}. {}",
                selected.foreground,
                selected.idle,
                permission_status(&permissions)
            );
            (|| {
                while !shutdown.requested() && !listener.is_finished() {
                    poll(&host, start, selected, reviews.as_mut())?;
                    let signals = CoarseSignals::poll(&permissions);
                    signals.emit_transitions(
                        &mut detector,
                        start.elapsed().as_millis() as i64,
                        clock().ok_or(Error::Unavailable)?.unix_ms,
                        |line| println!("{line}"),
                    );
                    thread::sleep(POLL_INTERVAL);
                }
                Ok(())
            })()
        };
        (poll_result, listener.join())
    });
    if let Some(now) = clock() {
        host.lock().map_err(|_| Error::Unavailable)?.stop(now);
    }
    poll_result?;
    listener_result
        .map_err(|_| Error::Unavailable)?
        .map_err(|_| Error::Unavailable)
}

fn poll(
    host: &Mutex<Host>,
    start: Instant,
    selected: PollSelection,
    reviews: Option<&mut WorkspaceReviews>,
) -> Result<(), Error> {
    let mut host = host.lock().map_err(|_| Error::Unavailable)?;
    let session = if selected.foreground || selected.idle {
        session()
    } else {
        Session::Unknown
    };
    let previous = host.desktop_status().wake_decision;
    let admitted = poll_at(
        &mut host,
        clock().ok_or(Error::Unavailable)?,
        start.elapsed().as_millis() as i64,
        session,
        reviews,
    )?;
    let wake = host.desktop_status().wake_decision;
    drop(host);
    if admitted != 0 {
        println!("Desktop facts admitted: {admitted}");
    }
    if let Some(wake) = wake
        && Some(wake) != previous
    {
        println!("Desktop wake {} ({})", wake.decision(), wake.code());
    }
    Ok(())
}

fn poll_at(
    host: &mut Host,
    clock: Clock,
    monotonic_ms: i64,
    session: Session,
    reviews: Option<&mut WorkspaceReviews>,
) -> Result<usize, Error> {
    let admitted = host.poll_with_session(clock, monotonic_ms, session)?;
    if let Some(reviews) = reviews {
        let edge = host.take_active_foreground_review(session)?;
        reviews.observe(clock.unix_ms, edge)?;
    }
    Ok(admitted)
}

#[cfg(test)]
mod workspace_review_tests {
    use super::{Host, poll_at};
    use cyberspine_agent::resident::{
        Clock, PendingReviews, Session,
        desktop::{PollSelection, PollSource, PollUnavailable},
        workspace::{IdentityError, WorkspaceIdentity},
    };
    use cyberspine_app::workspace_review::{
        WorkspaceBlocked, WorkspaceRegistration, WorkspaceReviews,
    };
    use cyberspine_core::review::{Identity, Outcome, Status};
    use cyberspine_mcp::Provider;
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

    struct Samples(VecDeque<&'static str>);

    impl PollSource for Samples {
        fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
            Ok(self.0.pop_front().unwrap().into())
        }

        fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
            Ok(0)
        }
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let scratch = Self(std::env::temp_dir().join(format!(
                "cyberspine-workspace-{}-{}",
                std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
            )));
            std::fs::create_dir(&scratch.0).unwrap();
            scratch
        }

        fn register_directory(&self) -> WorkspaceRegistration {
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
    fn gated_foreground_episodes_create_one_review_per_cooldown() {
        let initial = super::clock().unwrap();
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
            reviews.approve(shown, now),
            Err(cyberspine_agent::Error::Rejected)
        ));
    }

    #[test]
    fn unregistered_workspace_stays_disabled() {
        let scratch = Scratch::new();
        let _unregistered = scratch.register_directory();
        let mut reviews = WorkspaceReviews::open(&scratch.0.join("approvals.db"), &[]).unwrap();
        reviews.observe(1, true).unwrap();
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
        reviews.observe(1, true).unwrap();
        assert_blocked(&mut reviews, 2, WorkspaceBlocked::Ambiguous);
    }

    fn show_registered(reviews: &mut WorkspaceReviews) -> Identity {
        reviews.observe(1, true).unwrap();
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
            reviews.approve(shown, 3),
            Err(cyberspine_agent::Error::Rejected)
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
        let mut fresh = WorkspaceReviews::open(&scratch.0.join("fresh.db"), &[entry]).unwrap();
        let shown = show_registered(&mut fresh);
        fresh.approve(shown, 3).unwrap();
        let view = fresh.confirmation(4).unwrap().unwrap();
        assert_eq!(
            view.confirmation.review.status,
            Status::Closed(Outcome::Approved)
        );
    }
}
