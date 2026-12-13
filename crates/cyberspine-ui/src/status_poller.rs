//! Background polling for the resident status window.

use std::io;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::status_window::{StatusWindowInput, StatusWindowSource};

const POLL_INTERVAL: Duration = Duration::from_secs(5);

/// Owns the single worker that reads resident status. Dropping it stops and joins the worker.
pub struct StatusPoller {
    stop: Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl StatusPoller {
    /// Starts an immediate read, then waits five seconds after each completion.
    /// `read` and `publish` run on the worker. The caller must bound each read's
    /// duration and publish without waiting for the UI so shutdown can join.
    pub fn start(
        read: impl FnMut() -> Option<StatusWindowInput> + Send + 'static,
        publish: impl FnMut(StatusWindowSource) + Send + 'static,
    ) -> io::Result<Self> {
        Self::spawn(read, publish, POLL_INTERVAL)
    }

    fn spawn(
        mut read: impl FnMut() -> Option<StatusWindowInput> + Send + 'static,
        mut publish: impl FnMut(StatusWindowSource) + Send + 'static,
        interval: Duration,
    ) -> io::Result<Self> {
        let (stop, stop_requested) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("resident-status".into())
            .spawn(move || {
                let mut wait = Duration::ZERO;
                while stop_requested.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
                    let completed_at = poll_once(&mut read, Instant::now, &mut publish);
                    wait = interval.saturating_sub(completed_at.elapsed());
                }
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for StatusPoller {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn poll_once(
    read: impl FnOnce() -> Option<StatusWindowInput>,
    now: impl FnOnce() -> Instant,
    publish: impl FnOnce(StatusWindowSource),
) -> Instant {
    let input = read();
    let received_at = now();
    let source = match input {
        Some(input) => StatusWindowSource::Snapshot { input, received_at },
        None => StatusWindowSource::Disconnected,
    };
    publish(source);
    received_at
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::mpsc::TryRecvError;

    use super::*;
    use crate::confirmation::card::CardStatus;
    use crate::fluent_tokens::FluentTheme;
    use crate::resident_status::{
        LastEpisodeKind, PendingProposalBucket, ResidentState, ResidentStatusInput,
    };
    use crate::status_window::StatusWindowCard;

    const RUNNING: StatusWindowInput = StatusWindowInput {
        status: ResidentStatusInput {
            state: ResidentState::Running,
            pending_proposals: PendingProposalBucket::One,
            last_episode: LastEpisodeKind::Fact,
        },
        review: None,
    };

    #[test]
    fn success_failure_and_recovery_replace_status_at_receipt() {
        let start = Instant::now();
        let clock = Cell::new(start);
        let paused = StatusWindowInput {
            status: ResidentStatusInput {
                state: ResidentState::Paused,
                pending_proposals: PendingProposalBucket::Zero,
                ..RUNNING.status
            },
            review: None,
        };
        let mut replies = [Some(RUNNING), None, Some(paused)].into_iter();
        let mut read = || {
            clock.set(clock.get() + Duration::from_secs(1));
            replies.next().unwrap()
        };
        let mut source = StatusWindowSource::Disconnected;

        for (elapsed, input, label, confirmation_status) in [
            (1, Some(RUNNING), "运行状态 · 运行中", CardStatus::Pending),
            (2, None, "连接状态 · 未连接", CardStatus::Unavailable),
            (3, Some(paused), "运行状态 · 已暂停", CardStatus::NoPending),
        ] {
            let completed_at = poll_once(&mut read, || clock.get(), |update| source = update);
            assert_eq!(completed_at, start + Duration::from_secs(elapsed));
            assert_eq!(
                source,
                match input {
                    Some(input) => StatusWindowSource::Snapshot {
                        input,
                        received_at: completed_at,
                    },
                    None => StatusWindowSource::Disconnected,
                }
            );
            let [
                StatusWindowCard::Resident(resident),
                StatusWindowCard::Confirmation(confirmation),
            ] = StatusWindowCard::project(source, completed_at, FluentTheme::Light)
            else {
                panic!("expected resident and confirmation cards");
            };
            assert_eq!(resident.lines[0], label);
            assert_eq!(confirmation.status, confirmation_status);
            if input.is_none() {
                assert_eq!(
                    resident.lines[1..],
                    ["待审核请求 · 暂无数据", "最近活动 · 暂无数据"]
                );
            }
        }
    }

    #[test]
    fn reads_do_not_overlap_and_interval_starts_at_completion() {
        let interval = Duration::from_millis(40);
        let (release, blocked) = mpsc::channel();
        let (started, starts) = mpsc::channel();
        let (published, updates) = mpsc::channel();
        let mut first = true;
        let poller = StatusPoller::spawn(
            move || {
                let _ = started.send(Instant::now());
                if first {
                    first = false;
                    let _ = blocked.recv_timeout(Duration::from_secs(2));
                }
                Some(RUNNING)
            },
            move |source| {
                let _ = published.send(source);
            },
            interval,
        )
        .unwrap();

        starts.recv_timeout(Duration::from_secs(1)).unwrap();
        let overlapping = starts.recv_timeout(interval * 2);
        release.send(()).unwrap();
        assert_eq!(overlapping, Err(RecvTimeoutError::Timeout));
        let StatusWindowSource::Snapshot { received_at, .. } =
            updates.recv_timeout(Duration::from_secs(1)).unwrap()
        else {
            panic!("expected a snapshot from the first read");
        };
        let second_started = starts.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(second_started >= received_at + interval);
        drop(poller);
    }

    #[test]
    fn shutdown_interrupts_wait_and_joins_worker() {
        let (published, updates) = mpsc::channel();
        let poller = StatusPoller::start(
            || Some(RUNNING),
            move |source| {
                let _ = published.send(source);
            },
        )
        .unwrap();

        updates.recv_timeout(Duration::from_secs(2)).unwrap();
        let (finished, shutdown) = mpsc::channel();
        let owner = thread::spawn(move || {
            drop(poller);
            finished.send(()).unwrap();
        });
        assert_eq!(shutdown.recv_timeout(Duration::from_secs(2)), Ok(()));
        assert_eq!(updates.try_recv(), Err(TryRecvError::Disconnected));
        owner.join().unwrap();
    }

    #[test]
    fn shutdown_joins_an_in_flight_read_without_starting_another() {
        let (started, starts) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let poller = StatusPoller::start(
            move || {
                let _ = started.send(());
                let _ = blocked.recv_timeout(Duration::from_secs(2));
                None
            },
            |_| {},
        )
        .unwrap();

        starts.recv_timeout(Duration::from_secs(1)).unwrap();
        let (finished, shutdown) = mpsc::channel();
        let owner = thread::spawn(move || {
            drop(poller);
            finished.send(()).unwrap();
        });
        let premature = shutdown.recv_timeout(Duration::from_millis(40));
        release.send(()).unwrap();
        assert_eq!(premature, Err(RecvTimeoutError::Timeout));
        assert_eq!(shutdown.recv_timeout(Duration::from_secs(2)), Ok(()));
        assert_eq!(starts.try_recv(), Err(TryRecvError::Disconnected));
        owner.join().unwrap();
    }
}
