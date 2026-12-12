use super::{Cleanup, Failure, Transport};
use serde_json::Value;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    thread,
    time::Instant,
};

const LIMIT: usize = 1024 * 1024;
type WriteJob = (Vec<u8>, SyncSender<io::Result<()>>);

pub struct StdioAgent {
    child: Option<Child>,
    incoming: Receiver<Result<Value, Failure>>,
    outgoing: SyncSender<WriteJob>,
}

impl StdioAgent {
    /// Caller controls executable, arguments, environment and isolation.
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let (tx, incoming) = mpsc::sync_channel(1);
        let (outgoing, rx) = mpsc::sync_channel::<WriteJob>(1);
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut agent = Self {
            child: Some(child),
            incoming,
            outgoing,
        };
        let child = agent.child.as_mut().unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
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
            loop {
                let frame = read_frame(&mut output);
                let failed = frame.is_err();
                if tx.send(frame).is_err() || failed {
                    break;
                }
            }
        })?;
        Ok(agent)
    }
}

fn read_frame(reader: &mut impl BufRead) -> Result<Value, Failure> {
    let mut line = Vec::new();
    reader
        .take(LIMIT as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|_| Failure::Transport)?;
    if line.is_empty() {
        return Err(Failure::Transport);
    }
    if line.len() > LIMIT || !line.ends_with(b"\n") {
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
        let Some(child) = self.child.as_mut() else {
            return Cleanup::Reaped;
        };
        if child.kill().is_err() && !matches!(child.try_wait(), Ok(Some(_)))
            || child.wait().is_err()
        {
            return Cleanup::Failed;
        }
        self.child = None;
        Cleanup::Reaped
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
    fn reject_invalid_truncated_or_oversized_frames() {
        for bytes in [b"{\n".to_vec(), b"{}".to_vec(), vec![b' '; LIMIT + 1]] {
            assert_eq!(read_frame(&mut bytes.as_slice()), Err(Failure::Protocol));
        }
        assert_eq!(read_frame(&mut io::empty()), Err(Failure::Transport));
    }
}
