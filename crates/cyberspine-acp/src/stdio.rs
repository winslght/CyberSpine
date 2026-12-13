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
    sync::atomic::{AtomicBool, Ordering},
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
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
        #[cfg(windows)]
        let limits = crate::limits::JobLimits::for_turn(turn.timeout)?;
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

        let start = Instant::now();
        let deadline = start
            .checked_add(turn.timeout)
            .ok_or(io::ErrorKind::InvalidInput)?;
        #[cfg(windows)]
        let cutoff = start
            .checked_add(limits.lifetime)
            .ok_or(io::ErrorKind::InvalidInput)?;
        #[cfg(not(windows))]
        let cutoff = deadline
            .checked_add(super::CANCEL_GRACE)
            .ok_or(io::ErrorKind::InvalidInput)?;
        if turn.cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        thread::scope(|scope| {
            let mut peer = StdioAgent::spawn(
                &mut clean,
                scope,
                cutoff,
                turn.cancel,
                #[cfg(windows)]
                &limits,
            )?;
            let mut report = run_inner(
                &mut peer,
                Turn { cwd: &cwd, ..turn },
                handler,
                Some(deadline),
            );
            if let Some(reason) = peer.escalation {
                report.outcome = Err(reason);
            }
            report.stdout_bytes = peer.stdout_bytes;
            report.stdout_truncated = peer.stdout_truncated;
            // Allow buffered diagnostics to drain after wait, but never depend on
            // EOF from a descendant that escaped the group. Mark incomplete reads.
            if let Ok((bytes, complete)) = peer.diagnostics.recv_timeout(Duration::from_millis(50))
            {
                report.stderr_bytes = bytes;
                report.stderr_complete = complete;
            }
            report.stderr_truncated =
                !report.stderr_complete || report.stderr_bytes > STDERR_LIMIT as u64;
            report.finish(start);
            Ok(report)
        })
    }
}

struct StdioAgent<'s> {
    watchdog: Watchdog<'s>,
    escalation: Option<Failure>,
    stdout_truncated: bool,
    stdout_bytes: usize,
    diagnostics: Receiver<(u64, bool)>,
    incoming: Receiver<(Result<Value, Failure>, usize)>,
    outgoing: SyncSender<WriteJob>,
}

impl<'s> StdioAgent<'s> {
    fn spawn(
        command: &mut Command,
        scope: &'s thread::Scope<'s, '_>,
        cutoff: Instant,
        cancel: &'s AtomicBool,
        #[cfg(windows)] limits: &crate::limits::JobLimits,
    ) -> io::Result<Self> {
        let (tx, incoming) = mpsc::sync_channel(1);
        let (outgoing, rx) = mpsc::sync_channel::<WriteJob>(1);
        let mut tree = Tree::spawn(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
            #[cfg(windows)]
            limits,
        )?;
        let mut input = tree.child.stdin.take().unwrap();
        let mut output = BufReader::new(tree.child.stdout.take().unwrap());
        let mut errors = tree.child.stderr.take().unwrap();
        let (tx_errors, diagnostics) = mpsc::sync_channel(1);
        let agent = Self {
            watchdog: tree.supervise(scope, cutoff, cancel)?,
            escalation: None,
            stdout_truncated: false,
            stdout_bytes: 0,
            diagnostics,
            incoming,
            outgoing,
        };
        // Discard raw diagnostics. Drain excess to avoid blocking a valid turn.
        thread::Builder::new().spawn(move || {
            let mut buf = [0; 8192];
            let mut total = 0_u64;
            let complete = loop {
                match errors.read(&mut buf) {
                    Ok(0) => break true,
                    Ok(n) => total = total.saturating_add(n as u64),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break false,
                }
            };
            let _ = tx_errors.send((total, complete));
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
            let mut total = 0;
            loop {
                let frame = read_frame(&mut output, &mut total);
                let failed = frame.is_err();
                if tx.send((frame, total)).is_err() || failed {
                    break;
                }
            }
        })?;
        Ok(agent)
    }
}

fn read_frame(reader: &mut impl BufRead, total: &mut usize) -> Result<Value, Failure> {
    let limit = LIMIT.min(STDOUT_LIMIT.saturating_sub(*total));
    let mut line = Vec::new();
    let result = reader.take(limit as u64 + 1).read_until(b'\n', &mut line);
    *total += line.len();
    result.map_err(|_| Failure::Transport)?;
    if line.is_empty() {
        return Err(Failure::Transport);
    }
    if line.len() > limit {
        return Err(Failure::OutputLimit);
    }
    if !line.ends_with(b"\n") {
        return Err(Failure::Protocol);
    }
    serde_json::from_slice(&line).map_err(|_| Failure::Protocol)
}

impl Transport for StdioAgent<'_> {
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
            Ok((frame, total)) => {
                self.stdout_bytes = total;
                self.stdout_truncated = matches!(frame, Err(Failure::OutputLimit));
                frame.map(Some)
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Failure::Transport),
        }
    }

    fn cleanup(&mut self) -> Cleanup {
        let (cleanup, escalation) = self.watchdog.stop();
        self.escalation = escalation;
        cleanup
    }
}

impl Drop for StdioAgent<'_> {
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
        let mut total = STDOUT_LIMIT - 3;
        assert_eq!(
            read_frame(&mut input, &mut total),
            Ok(serde_json::json!({}))
        );
        assert_eq!(total, STDOUT_LIMIT);
        assert_eq!(
            read_frame(&mut input, &mut total),
            Err(Failure::OutputLimit)
        );
    }

    #[test]
    fn reject_invalid_truncated_or_oversized_frames() {
        let mut total = 0;
        assert_eq!(
            read_frame(&mut vec![b' '; LIMIT + 1].as_slice(), &mut total),
            Err(Failure::OutputLimit)
        );
        assert_eq!(total, LIMIT + 1);
        for bytes in [b"{\n".to_vec(), b"{}".to_vec()] {
            assert_eq!(
                read_frame(&mut bytes.as_slice(), &mut total),
                Err(Failure::Protocol)
            );
        }
        assert_eq!(
            read_frame(&mut io::empty(), &mut total),
            Err(Failure::Transport)
        );
    }
}
