//! Linux synthetic stdio server spike. Trusted executable and directory ancestors
//! only. Confines initial cwd, not filesystem access. Descendants must stay in
//! the original process group. No real model transport or resident wiring.
use crate::{Inference, MAX_OUTPUT, Provider, Request, Response};
use cyberspine_cognition::Error;
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const TICK: Duration = Duration::from_millis(2);
const LIMIT: Duration = Duration::from_secs(2);
const RESTARTS: u8 = 3;

pub struct Launch {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub root: PathBuf,
    pub cwd: PathBuf,
    pub readiness: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Starting,
    Ready,
    Busy,
    Completed,
    ReadinessTimeout,
    RequestTimeout,
    OutputLimit,
    InvalidFrame,
    TransportFailure,
    Reaped,
    CleanupFailed,
    Backoff(Duration),
    Exhausted,
    Stopped,
}

#[derive(Clone, Default)]
pub struct Audit(Arc<Mutex<VecDeque<Event>>>);

impl Audit {
    fn record(&self, event: Event) {
        let mut events = self.0.lock().unwrap();
        if events.len() == 128 {
            events.pop_front();
        }
        events.push_back(event);
    }

    pub fn snapshot(&self) -> Vec<Event> {
        self.0.lock().unwrap().iter().copied().collect()
    }
}

struct Job {
    request: Request,
    deadline: Instant,
    reply: mpsc::SyncSender<Result<Inference, Error>>,
}

/// One active request and one waiting slot. Failure never replays a request.
/// The restart allowance is shared across the entire supervisor lifetime.
pub struct Server {
    jobs: mpsc::SyncSender<Job>,
    audit: Audit,
    worker: Option<thread::JoinHandle<()>>,
    stop: mpsc::Sender<()>,
}

impl Server {
    pub fn start(mut launch: Launch) -> Result<Self, Error> {
        let root = launch
            .root
            .canonicalize()
            .map_err(|_| Error::ProviderUnavailable)?;
        launch.cwd = root
            .join(launch.cwd)
            .canonicalize()
            .map_err(|_| Error::ProviderUnavailable)?;
        if !launch.executable.is_absolute()
            || !launch.cwd.is_dir()
            || !launch.cwd.starts_with(root)
            || launch.readiness.is_zero()
            || launch.readiness > LIMIT
        {
            return Err(Error::ProviderUnavailable);
        }
        let (jobs, rx) = mpsc::sync_channel(1);
        let (stop, shutdown) = mpsc::channel();
        let audit = Audit::default();
        let log = audit.clone();
        let worker = thread::Builder::new()
            .spawn(move || {
                supervise(launch, rx, shutdown, &log);
                log.record(Event::Stopped);
            })
            .map_err(|_| Error::ProviderUnavailable)?;
        Ok(Self {
            jobs,
            audit,
            worker: Some(worker),
            stop,
        })
    }

    pub fn audit(&self) -> Audit {
        self.audit.clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Provider for Server {
    fn infer(&self, request: Request, deadline: Instant) -> Result<Inference, Error> {
        let now = Instant::now();
        if deadline <= now {
            return Err(Error::ProviderUnavailable);
        }
        let deadline = deadline.min(now + LIMIT);
        let (reply, rx) = mpsc::sync_channel(1);
        self.jobs
            .try_send(Job {
                request,
                deadline,
                reply,
            })
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => Error::Backoff,
                mpsc::TrySendError::Disconnected(_) => Error::ProviderUnavailable,
            })?;
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| Error::ProviderUnavailable)?
    }
}

fn supervise(launch: Launch, jobs: mpsc::Receiver<Job>, stop: mpsc::Receiver<()>, log: &Audit) {
    for attempt in 0..=RESTARTS {
        if attempt > 0 {
            let delay = Duration::from_millis(25 << (attempt - 1));
            log.record(Event::Backoff(delay));
            if stop.recv_timeout(delay).is_ok() {
                return;
            }
        }
        if stop.try_recv().is_ok() {
            return;
        }
        log.record(Event::Starting);
        let deadline = Instant::now() + launch.readiness;
        let child = Command::new(&launch.executable)
            .args(&launch.args)
            .current_dir(&launch.cwd)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        let Ok(child) = child else {
            log.record(Event::TransportFailure);
            continue;
        };
        let mut group = Group(Some(child));
        let result = serve(group.0.as_mut().unwrap(), deadline, &jobs, &stop, log);
        if let Err(event) = result {
            log.record(event);
        }
        if !group.cleanup() {
            log.record(Event::CleanupFailed);
            return;
        }
        log.record(Event::Reaped);
        if result.is_ok() {
            return;
        }
    }
    log.record(Event::Exhausted);
}

struct Group(Option<Child>);

impl Group {
    fn cleanup(&mut self) -> bool {
        let Some(mut child) = self.0.take() else {
            return true;
        };
        // SAFETY: process_group(0) made this child leader. Never reap it
        // before signalling, so its PID cannot be recycled in between.
        let killed = unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) == 0 };
        if !killed {
            let _ = child.kill();
        }
        child.wait().is_ok() && killed
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn nonblocking(pipe: &impl AsRawFd) -> Result<(), Event> {
    // SAFETY: freshly created, exclusively owned pipe, no other status flags.
    if unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(Event::TransportFailure);
    }
    Ok(())
}

fn serve(
    child: &mut Child,
    deadline: Instant,
    jobs: &mpsc::Receiver<Job>,
    stop: &mpsc::Receiver<()>,
    log: &Audit,
) -> Result<(), Event> {
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    nonblocking(&input)?;
    nonblocking(&output)?;
    if exchange(
        &mut input,
        &mut output,
        b"ping\n",
        deadline,
        Event::ReadinessTimeout,
    )? != b"ready"
    {
        return Err(Event::InvalidFrame);
    }
    log.record(Event::Ready);
    while stop.try_recv().is_err() {
        // Detect EOF or unsolicited output even with no queued work.
        match output.read(&mut [0]) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
            Ok(1) => return Err(Event::InvalidFrame),
            _ => return Err(Event::TransportFailure),
        }
        let job = match jobs.recv_timeout(Duration::from_millis(20)) {
            Ok(job) => job,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return Ok(()),
        };
        if Instant::now() >= job.deadline {
            continue;
        }
        log.record(Event::Busy);
        let mut bytes = serde_json::to_vec(&job.request).map_err(|_| Event::InvalidFrame)?;
        bytes.push(b'\n');
        let frame = exchange(
            &mut input,
            &mut output,
            &bytes,
            job.deadline,
            Event::RequestTimeout,
        )?;
        let response = Response::decode(&frame).map_err(|_| Event::InvalidFrame)?;
        log.record(Event::Completed);
        let _ = job.reply.send(Ok(Inference {
            response: Ok(response),
            prompt_tokens: 96,
            generated_tokens: 12,
        }));
    }
    Ok(())
}

// One short atomic pipe write and a single bounded line. Never block in
// read_line, wait for EOF, or allocate according to peer-supplied lengths.
fn exchange(
    input: &mut impl Write,
    output: &mut impl Read,
    bytes: &[u8],
    deadline: Instant,
    timeout: Event,
) -> Result<Vec<u8>, Event> {
    if Instant::now() >= deadline {
        return Err(timeout);
    }
    input
        .write_all(bytes)
        .map_err(|_| Event::TransportFailure)?;
    let mut buf = [0; MAX_OUTPUT + 1];
    let mut used = 0;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timeout);
        }
        match output.read(&mut buf[used..]) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(TICK.min(remaining)),
            Ok(0) | Err(_) => return Err(Event::TransportFailure),
            Ok(n) => {
                used += n;
                if Instant::now() >= deadline {
                    return Err(timeout);
                }
                if let Some(end) = buf[..used].iter().position(|&b| b == b'\n') {
                    if end + 1 != used {
                        return Err(Event::InvalidFrame);
                    }
                    return Ok(buf[..end].to_vec());
                }
                if used == buf.len() {
                    return Err(Event::OutputLimit);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
