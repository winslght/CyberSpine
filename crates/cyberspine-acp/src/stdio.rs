use super::{
    Cleanup, Failure, Handler, Report, Transport, Turn,
    process::{Tree, Watchdog},
    run_inner,
};
use serde_json::Value;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 1024 * 1024;
type WriteJob = (Vec<u8>, SyncSender<io::Result<()>>);

const STDOUT_LIMIT: usize = 4 * LIMIT;
const STDERR_LIMIT: usize = 64 * 1024;

/// Register once from trusted resident configuration, independently of the limb.
pub struct Workspace(PathBuf);

fn directory(path: &Path) -> io::Result<PathBuf> {
    let path = path.canonicalize()?;
    if !path.is_dir() || path.to_str().is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(path)
}

impl Workspace {
    pub fn register(root: &Path) -> io::Result<Self> {
        Ok(Self(directory(root)?))
    }

    /// Only the absolute executable and arguments are taken from the trusted
    /// command. Bind session/new to the same checked directory as the OS cwd.
    pub fn run(
        &self,
        command: &Command,
        turn: Turn<'_>,
        handler: &mut impl Handler,
    ) -> io::Result<Report> {
        let program = Path::new(command.get_program());
        if !program.is_absolute() || turn.timeout.is_zero() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let cwd = directory(&self.0.join(turn.cwd))?;
        if !cwd.starts_with(&self.0) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut clean = Command::new(program);
        clean.args(command.get_args()).env_clear().current_dir(&cwd);
        #[cfg(unix)]
        clean.env("PATH", "/usr/bin:/bin");
        #[cfg(windows)]
        clean.env(
            "SystemRoot",
            std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?,
        );

        let deadline = Instant::now()
            .checked_add(turn.timeout)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let cutoff = deadline
            .checked_add(super::CANCEL_GRACE)
            .ok_or(io::ErrorKind::InvalidInput)?;
        if turn.cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let mut peer = StdioAgent::spawn(&mut clean, cutoff)?;
        let mut report = run_inner(
            &mut peer,
            Turn {
                cwd: &cwd,
                timeout: deadline.saturating_duration_since(Instant::now()),
                ..turn
            },
            handler,
        );
        if peer.timed_out && report.outcome != Err(Failure::Cancelled) {
            report.outcome = Err(Failure::Timeout);
        }
        report.stdout_truncated = peer.stdout_truncated.load(Ordering::Acquire);
        // Allow buffered diagnostics to drain after wait, but never depend on
        // EOF from a descendant that escaped the group. Mark incomplete reads.
        report.stderr_truncated = peer
            .stderr_truncated
            .recv_timeout(Duration::from_millis(50))
            .unwrap_or(true);
        Ok(report)
    }
}

struct StdioAgent {
    watchdog: Option<Watchdog>,
    timed_out: bool,
    stdout_truncated: Arc<AtomicBool>,
    stderr_truncated: Receiver<bool>,
    incoming: Receiver<Result<Value, Failure>>,
    outgoing: SyncSender<WriteJob>,
}

impl StdioAgent {
    fn spawn(command: &mut Command, cutoff: Instant) -> io::Result<Self> {
        let (tx, incoming) = mpsc::sync_channel(1);
        let (outgoing, rx) = mpsc::sync_channel::<WriteJob>(1);
        let mut tree = Tree::spawn(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )?;
        let mut input = tree.child.stdin.take().unwrap();
        let mut output = BufReader::new(tree.child.stdout.take().unwrap());
        let mut errors = tree.child.stderr.take().unwrap();
        let stdout_truncated = Arc::new(AtomicBool::new(false));
        let (diagnostics, stderr_truncated) = mpsc::sync_channel(1);
        let agent = Self {
            watchdog: Some(tree.supervise(cutoff)?),
            timed_out: false,
            stdout_truncated: stdout_truncated.clone(),
            stderr_truncated,
            incoming,
            outgoing,
        };
        // Discard raw diagnostics. Drain excess to avoid blocking a valid turn.
        thread::Builder::new().spawn(move || {
            let mut prefix = Vec::new();
            let result = errors
                .by_ref()
                .take(STDERR_LIMIT as u64 + 1)
                .read_to_end(&mut prefix);
            let truncated = result.is_err() || prefix.len() > STDERR_LIMIT;
            drop(prefix);
            let _ = diagnostics.send(truncated);
            if truncated {
                let _ = io::copy(&mut errors, &mut io::sink());
            }
        })?;
        // Neither a silent peer nor a full stdin pipe may block the control loop.
        thread::Builder::new().spawn(move || {
            while let Ok((bytes, done)) = rx.recv() {
                let result = input.write_all(&bytes).and_then(|_| input.flush());
                if done.send(result).is_err() {
                    break;
                }
            }
        })?;
        thread::Builder::new().spawn(move || {
            let mut remaining = STDOUT_LIMIT;
            loop {
                let frame = read_frame(&mut output, &mut remaining);
                if matches!(frame, Err(Failure::OutputLimit)) {
                    stdout_truncated.store(true, Ordering::Release);
                }
                let failed = frame.is_err();
                if tx.send(frame).is_err() || failed {
                    break;
                }
            }
        })?;
        Ok(agent)
    }
}

fn read_frame(reader: &mut impl BufRead, remaining: &mut usize) -> Result<Value, Failure> {
    let mut line = Vec::new();
    reader
        .take(LIMIT.min(*remaining) as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|_| Failure::Transport)?;
    if line.is_empty() {
        return Err(Failure::Transport);
    }
    if line.len() > LIMIT.min(*remaining) {
        return Err(Failure::OutputLimit);
    }
    *remaining -= line.len();
    if !line.ends_with(b"\n") {
        return Err(Failure::Protocol);
    }
    serde_json::from_slice(&line).map_err(|_| Failure::Protocol)
}

impl Transport for StdioAgent {
    fn send(&mut self, frame: Value, until: Instant) -> Result<(), Failure> {
        let mut bytes = serde_json::to_vec(&frame).map_err(|_| Failure::Protocol)?;
        bytes.push(b'\n');
        if bytes.len() > LIMIT {
            return Err(Failure::InvalidInput);
        }
        if Instant::now() >= until {
            return Err(Failure::Timeout);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.outgoing
            .try_send((bytes, tx))
            .map_err(|_| Failure::Transport)?;
        rx.recv_timeout(until.saturating_duration_since(Instant::now()))
            .map_err(|e| match e {
                RecvTimeoutError::Timeout => Failure::Timeout,
                RecvTimeoutError::Disconnected => Failure::Transport,
            })?
            .map_err(|_| Failure::Transport)
    }

    fn receive(&mut self, until: Instant) -> Result<Option<Value>, Failure> {
        match self
            .incoming
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            Ok(frame) => frame.map(Some),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Failure::Transport),
        }
    }

    fn cleanup(&mut self) -> Cleanup {
        let Some(watchdog) = self.watchdog.take() else {
            return Cleanup::Reaped;
        };
        let (cleanup, timed_out) = watchdog.stop();
        self.timed_out = timed_out;
        cleanup
    }
}

impl Drop for StdioAgent {
    fn drop(&mut self) {
        self.cleanup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_budget_includes_line_feed() {
        let mut input = b"{}\n{}\n".as_slice();
        let mut remaining = 3;
        assert_eq!(
            read_frame(&mut input, &mut remaining),
            Ok(serde_json::json!({}))
        );
        assert_eq!(remaining, 0);
        assert_eq!(
            read_frame(&mut input, &mut remaining),
            Err(Failure::OutputLimit)
        );
    }

    #[test]
    fn reject_invalid_truncated_or_oversized_frames() {
        let mut remaining = STDOUT_LIMIT;
        assert_eq!(
            read_frame(&mut vec![b' '; LIMIT + 1].as_slice(), &mut remaining),
            Err(Failure::OutputLimit)
        );
        for bytes in [b"{\n".to_vec(), b"{}".to_vec()] {
            assert_eq!(
                read_frame(&mut bytes.as_slice(), &mut remaining),
                Err(Failure::Protocol)
            );
        }
        assert_eq!(
            read_frame(&mut io::empty(), &mut remaining),
            Err(Failure::Transport)
        );
    }
}
