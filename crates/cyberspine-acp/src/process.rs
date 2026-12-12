use crate::Cleanup;
use std::{
    io,
    process::{Child, Command},
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::Instant,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Group;

#[cfg(unix)]
struct Group;

#[cfg(unix)]
impl Group {
    fn spawn(command: &mut Command) -> io::Result<(Self, Child)> {
        use std::os::unix::process::CommandExt;
        Ok((Self, command.process_group(0).spawn()?))
    }

    fn terminate(&self, child: &Child) -> bool {
        // SAFETY: the unreaped leader owns this positive PGID. Signal before
        // wait, even if the leader exited and only descendants are running.
        unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) == 0 }
    }
}

pub(super) struct Tree {
    group: Group,
    pub child: Child,
    finished: bool,
}

impl Tree {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let (group, child) = Group::spawn(command)?;
        Ok(Self {
            group,
            child,
            finished: false,
        })
    }

    fn finish(&mut self) -> Cleanup {
        // Never signal a recycled group ID after wait.
        self.finished = true;
        let killed = self.group.terminate(&self.child);
        if !killed && self.child.kill().is_err() {
            return Cleanup::Failed;
        }
        if self.child.wait().is_ok() && killed {
            Cleanup::Reaped
        } else {
            Cleanup::Failed
        }
    }

    pub fn supervise(mut self, deadline: Instant) -> io::Result<Watchdog> {
        let (stop, rx) = mpsc::channel();
        let worker = thread::Builder::new().spawn(move || {
            let timed_out = matches!(
                rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),
                Err(RecvTimeoutError::Timeout)
            );
            (self.finish(), timed_out)
        })?;
        Ok(Watchdog { stop, worker })
    }
}

// Also covers failure to start the watchdog.
impl Drop for Tree {
    fn drop(&mut self) {
        if !self.finished {
            self.finish();
        }
    }
}

pub(super) struct Watchdog {
    stop: Sender<()>,
    worker: JoinHandle<(Cleanup, bool)>,
}

impl Watchdog {
    pub fn stop(self) -> (Cleanup, bool) {
        let _ = self.stop.send(());
        self.worker.join().unwrap_or((Cleanup::Failed, false))
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn watchdog_expires_without_protocol_cleanup() {
    use std::time::Duration;
    let tree = Tree::spawn(Command::new("/bin/sleep").arg("30").env_clear()).unwrap();
    let watchdog = tree
        .supervise(Instant::now() + Duration::from_millis(50))
        .unwrap();
    // Keep the sender alive, as if the protocol handler were blocked.
    let until = Instant::now() + Duration::from_secs(2);
    while !watchdog.worker.is_finished() && Instant::now() < until {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(watchdog.worker.is_finished());
    assert_eq!(watchdog.stop(), (Cleanup::Reaped, true));
}
