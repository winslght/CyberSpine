use crate::{CANCEL_GRACE, Cleanup, Failure, POLL};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    io,
    process::{Child, Command},
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread::{self, ScopedJoinHandle},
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
    pub fn spawn(
        command: &mut Command,
        #[cfg(windows)] limits: &crate::limits::JobLimits,
    ) -> io::Result<Self> {
        let (group, child) = Group::spawn(
            command,
            #[cfg(windows)]
            limits,
        )?;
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

    pub fn supervise<'s>(
        mut self,
        scope: &'s thread::Scope<'s, '_>,
        mut cutoff: Instant,
        cancel: &'s AtomicBool,
    ) -> io::Result<Watchdog<'s>> {
        let (stop, rx) = mpsc::channel();
        // Observe cancellation independently of blocked callbacks and pipe I/O.
        let worker = thread::Builder::new().spawn_scoped(scope, move || {
            let mut reason = Failure::Timeout;
            loop {
                let now = Instant::now();
                if reason != Failure::Cancelled && cancel.load(Ordering::Acquire) {
                    cutoff = cutoff.min(now + CANCEL_GRACE);
                    reason = Failure::Cancelled;
                }
                if now >= cutoff {
                    return (self.finish(), Some(reason));
                }
                match rx.recv_timeout((cutoff - now).min(POLL)) {
                    Err(RecvTimeoutError::Timeout) => continue,
                    _ => return (self.finish(), None),
                }
            }
        })?;
        Ok(Watchdog {
            stop,
            worker: Some(worker),
            result: (Cleanup::Failed, None),
        })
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

pub(super) struct Watchdog<'s> {
    stop: Sender<()>,
    worker: Option<ScopedJoinHandle<'s, (Cleanup, Option<Failure>)>>,
    result: (Cleanup, Option<Failure>),
}

impl Watchdog<'_> {
    pub fn stop(&mut self) -> (Cleanup, Option<Failure>) {
        if let Some(worker) = self.worker.take() {
            let _ = self.stop.send(());
            self.result = worker.join().unwrap_or((Cleanup::Failed, None));
        }
        self.result
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn watchdog_expires_without_protocol_cleanup() {
    use std::time::Duration;
    let cancel = AtomicBool::new(false);
    for (budget, reason) in [
        (Duration::from_millis(50), Failure::Timeout),
        (Duration::from_secs(10), Failure::Cancelled),
    ] {
        thread::scope(|scope| {
            let tree = Tree::spawn(Command::new("/bin/sleep").arg("30").env_clear()).unwrap();
            let mut watchdog = tree
                .supervise(scope, Instant::now() + budget, &cancel)
                .unwrap();
            cancel.store(reason == Failure::Cancelled, Ordering::Release);
            // Keep the sender alive, as if the protocol handler were blocked.
            let until = Instant::now() + Duration::from_secs(2);
            while !watchdog.worker.as_ref().unwrap().is_finished() && Instant::now() < until {
                thread::sleep(Duration::from_millis(10));
            }
            assert!(watchdog.worker.as_ref().unwrap().is_finished());
            assert_eq!(watchdog.stop(), (Cleanup::Reaped, Some(reason)));
            assert_eq!(watchdog.stop(), (Cleanup::Reaped, Some(reason)));
        });
    }
}

#[cfg(test)]
#[test]
fn double_close_keeps_failed_cleanup() {
    thread::scope(|scope| {
        let (stop, rx) = mpsc::channel();
        let mut watchdog = Watchdog {
            stop,
            worker: Some(scope.spawn(move || {
                rx.recv().unwrap();
                (Cleanup::Failed, Some(Failure::Timeout))
            })),
            result: (Cleanup::Failed, None),
        };
        assert_eq!(watchdog.stop(), (Cleanup::Failed, Some(Failure::Timeout)));
        assert_eq!(watchdog.stop(), (Cleanup::Failed, Some(Failure::Timeout)));
    })
}
