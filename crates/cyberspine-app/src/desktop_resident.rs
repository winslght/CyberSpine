use crate::mcp_stdio::{clock, session};
use cyberspine_agent::{
    Error, ResidentController,
    resident::{
        Clock, DropAudit, PendingReviews, Session,
        desktop::{POLL_INTERVAL, PollSelection},
    },
};
use cyberspine_ipc::{ConsoleShutdown, ReadServer, StoppableListener};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Instant,
};

mod workspace_review;
use workspace_review::WorkspaceReviews;

#[cfg(unix)]
const USAGE: &str = "Usage: cyberspine --agent --serve --ipc DIR [--approvals DB]";
#[cfg(windows)]
const USAGE: &str = "Usage: cyberspine --agent --serve --ipc-user-sid SID [--approvals DB] [--sense-foreground] [--sense-idle]";

struct Options {
    selected: PollSelection,
    endpoint: String,
    approvals: Option<PathBuf>,
}

impl Options {
    fn parse(args: &[String]) -> Option<Self> {
        #[cfg(unix)]
        let endpoint_flag = "--ipc";
        #[cfg(windows)]
        let endpoint_flag = "--ipc-user-sid";

        let mut endpoint = None;
        let mut approvals = None;
        #[allow(unused_mut)]
        let mut selected = PollSelection::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                flag if flag == endpoint_flag && endpoint.is_none() => {
                    endpoint = Some(args.next()?.clone());
                }
                "--approvals" if approvals.is_none() => {
                    approvals = Some(PathBuf::from(args.next()?));
                }
                #[cfg(windows)]
                "--sense-foreground" => selected.foreground = true,
                #[cfg(windows)]
                "--sense-idle" => selected.idle = true,
                _ => return None,
            }
        }
        Some(Self {
            selected,
            endpoint: endpoint?,
            approvals,
        })
    }
}

pub fn serve(args: &[String]) -> ExitCode {
    let Some(Options {
        selected,
        endpoint,
        approvals,
    }) = Options::parse(args)
    else {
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
    let server = match bind(&endpoint) {
        Ok(server) => server,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    match run(server, &shutdown, selected, approvals.as_deref()) {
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
fn bind(sid: &str) -> Result<cyberspine_ipc::windows::Server, &'static str> {
    use cyberspine_ipc::windows::{BindPipeError, Server};
    use std::io::{IsTerminal, Read, stdin};

    let mut input = stdin().lock();
    let mut mcp = [0; 32];
    let mut ui = [0; 32];
    if input.is_terminal()
        || input.read_exact(&mut mcp).is_err()
        || input.read_exact(&mut ui).is_err()
    {
        return Err("Cannot read IPC provisioning from the trusted launcher");
    }
    Server::bind_desktop_pipe(sid, mcp, ui).map_err(|error| match error {
        BindPipeError::AlreadyRunning(_) => "Local agent already running",
        BindPipeError::Io(_) => "Cannot bind private IPC endpoint",
    })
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

fn run<L>(
    server: ReadServer<L>,
    shutdown: &ConsoleShutdown,
    selected: PollSelection,
    approvals: Option<&Path>,
) -> Result<(), Error>
where
    L: StoppableListener + Sync,
    L::Stream: Send,
{
    let host = Arc::new(Mutex::new(start_host(
        clock().ok_or(Error::Unavailable)?,
        selected,
    )?));
    let mut reviews = approvals
        .filter(|_| selected.foreground && selected.idle)
        .and_then(|path| WorkspaceReviews::open(path).ok());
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
                "Desktop resident running. Foreground enabled: {}. Idle enabled: {}.",
                selected.foreground, selected.idle
            );
            (|| {
                while !shutdown.requested() && !listener.is_finished() {
                    poll(&host, start, selected, reviews.as_mut())?;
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
