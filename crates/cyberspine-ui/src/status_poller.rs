//! Background polling for the resident status window.

use std::io;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::confirmation::card::feed::ReviewDismissal;
use crate::shell::DismissalStatus;
use crate::status_window::{StatusWindowInput, StatusWindowSource};

const POLL_INTERVAL: Duration = Duration::from_secs(5);

enum Command {
    Stop,
    Dismiss(ReviewDismissal),
}

pub struct StatusUpdate {
    pub source: StatusWindowSource,
    pub dismissal: Option<DismissalStatus>,
}

/// Reads resident status and handles dismissals on one worker. Dropping it stops and joins the worker.
pub struct StatusPoller {
    commands: Sender<Command>,
    worker: Option<JoinHandle<()>>,
}

impl StatusPoller {
    /// Starts an immediate read, then waits five seconds after each completion.
    /// Dismissals wake the worker for a call followed by an immediate read.
    /// Bound the IPC calls and publish without waiting for the UI so shutdown can join.
    pub fn start(
        read: impl FnMut() -> StatusWindowInput + Send + 'static,
        dismiss: impl FnMut(ReviewDismissal) -> DismissalStatus + Send + 'static,
        publish: impl FnMut(StatusUpdate) + Send + 'static,
    ) -> io::Result<Self> {
        Self::spawn(read, dismiss, publish, POLL_INTERVAL)
    }

    fn spawn(
        mut read: impl FnMut() -> StatusWindowInput + Send + 'static,
        mut dismiss: impl FnMut(ReviewDismissal) -> DismissalStatus + Send + 'static,
        mut publish: impl FnMut(StatusUpdate) + Send + 'static,
        interval: Duration,
    ) -> io::Result<Self> {
        let (commands, requests) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("resident-status".into())
            .spawn(move || {
                let mut wait = Duration::ZERO;
                let mut last_focus = None;
                loop {
                    let dismissal = match requests.recv_timeout(wait) {
                        Ok(Command::Dismiss(item)) => Some(dismiss(item)),
                        Err(RecvTimeoutError::Timeout) => None,
                        Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                    };
                    // Serialize the refresh with the dismissal so an older read cannot
                    // arrive after the post-dismissal feed.
                    let input = read();
                    let received_at = Instant::now();
                    let daily_focus = input.daily_focus;
                    let source = StatusWindowSource::received(input, received_at)
                        .with_previous_focus(last_focus);
                    last_focus = daily_focus.or(last_focus);
                    publish(StatusUpdate { source, dismissal });
                    wait = interval.saturating_sub(received_at.elapsed());
                }
            })?;
        Ok(Self {
            commands,
            worker: Some(worker),
        })
    }

    pub fn dismiss(&self, item: ReviewDismissal) -> bool {
        self.commands.send(Command::Dismiss(item)).is_ok()
    }
}

impl Drop for StatusPoller {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::TryRecvError;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::confirmation::ActionKind;
    use crate::confirmation::card::CardStatus;
    use crate::confirmation::card::feed::{ReviewFeedItem, ReviewItemId, ReviewRemainingBucket};
    use crate::daily_focus::DailyFocusCountsInput;
    use crate::resident_status::{
        DraftAbsenceReason, LastEpisodeKind, PendingProposalBucket, PerceptionFreshness,
        ResidentState, ResidentStatusInput,
    };
    use crate::weekly_focus::WeeklyFocusCountsInput;

    const RUNNING: StatusWindowInput = StatusWindowInput {
        status: Some(ResidentStatusInput {
            state: ResidentState::Running,
            pending_proposals: PendingProposalBucket::One,
            last_episode: LastEpisodeKind::Fact,
            perception_freshness: PerceptionFreshness::Unknown,
            draft_absence_reason: DraftAbsenceReason::Unknown,
            daily_counts: DailyFocusCountsInput::Unknown,
            weekly_counts: WeeklyFocusCountsInput::Unknown,
        }),
        situation: None,
        escalation_draft: None,
        reviews: None,
        daily_focus: None,
    };

    fn unexpected_dismissal(_: ReviewDismissal) -> DismissalStatus {
        panic!("unexpected dismissal")
    }

    #[test]
    fn dismissal_sends_the_selected_id_and_kind_before_refresh_and_next_poll() {
        const FIRST: ReviewFeedItem = ReviewFeedItem {
            id: ReviewItemId(21),
            kind: Some(ActionKind::OpenWorkspace),
            remaining: ReviewRemainingBucket::OneMinuteOrLess,
        };
        const SELECTED: ReviewFeedItem = ReviewFeedItem {
            id: ReviewItemId(u128::MAX),
            remaining: ReviewRemainingBucket::OverOneMinute,
            ..FIRST
        };
        let pending = Arc::new(Mutex::new(vec![FIRST, SELECTED]));
        let (published, updates) = mpsc::channel();
        let (sent, requests) = mpsc::channel();
        let (started, in_flight) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let poller = StatusPoller::spawn(
            {
                let pending = Arc::clone(&pending);
                let mut reads = 0;
                move || {
                    let reviews = pending.lock().unwrap().clone();
                    reads += 1;
                    if reads == 2 {
                        started.send(()).unwrap();
                        blocked.recv_timeout(Duration::from_secs(2)).unwrap();
                    }
                    StatusWindowInput {
                        reviews: Some(reviews),
                        ..RUNNING
                    }
                }
            },
            move |item| {
                sent.send(item).unwrap();
                pending
                    .lock()
                    .unwrap()
                    .retain(|review| (review.id, review.kind) != (item.id, Some(item.kind)));
                DismissalStatus::Acknowledged
            },
            move |update| {
                let _ = published.send(update);
            },
            Duration::from_millis(40),
        )
        .unwrap();

        let initial = updates.recv_timeout(Duration::from_secs(1)).unwrap();
        let reviews = initial.source.reviews(Instant::now());
        let dismissal = reviews.cards()[1].dismissal().unwrap();
        in_flight.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(poller.dismiss(dismissal));
        release.send(()).unwrap();
        assert_eq!(
            requests.recv_timeout(Duration::from_secs(1)).unwrap(),
            ReviewDismissal {
                id: SELECTED.id,
                kind: ActionKind::OpenWorkspace,
            }
        );

        let older = updates.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(older.dismissal, None);
        assert!(older.source.can_dismiss(dismissal, Instant::now()));
        let refreshed = updates.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(refreshed.dismissal, Some(DismissalStatus::Acknowledged));
        let next_poll = updates.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(next_poll.dismissal, None);
        for update in [refreshed, next_poll] {
            let reviews = update.source.reviews(Instant::now());
            assert_eq!(reviews.status(), CardStatus::Pending);
            assert_eq!(reviews.cards().len(), 1);
            assert_eq!(reviews.cards()[0].dismissal().unwrap().id, FIRST.id);
        }
        assert_eq!(requests.try_recv(), Err(TryRecvError::Empty));
    }

    #[test]
    fn a_failed_focus_read_retains_the_previous_sentence_as_stale_until_recovery() {
        use crate::daily_focus::{
            DailyFocusInput, DailyFocusView, FocusDurationBucket, FocusInterruptionBucket,
        };

        let observed = DailyFocusInput::Summarized {
            total_focus: Some(FocusDurationBucket::FiveToThirtyMinutes),
            longest_stretch: None,
            interruptions: FocusInterruptionBucket::None,
            has_unknown_gaps: true,
        };
        let mut reads = [
            Some(observed),
            None,
            None,
            Some(DailyFocusInput::NoData),
            None,
        ]
        .into_iter();
        let (published, updates) = mpsc::channel();
        let _poller = StatusPoller::spawn(
            move || StatusWindowInput {
                daily_focus: reads.next().flatten(),
                ..RUNNING
            },
            unexpected_dismissal,
            move |update| {
                let _ = published.send(update);
            },
            Duration::from_millis(5),
        )
        .unwrap();

        for expected in [
            DailyFocusView::Current(observed),
            DailyFocusView::Stale(observed),
            DailyFocusView::Stale(observed),
            DailyFocusView::Current(DailyFocusInput::NoData),
            DailyFocusView::Stale(DailyFocusInput::NoData),
        ] {
            let update = updates.recv_timeout(Duration::from_secs(1)).unwrap();
            let focus = update.source.daily_focus(Instant::now());
            assert_eq!(focus, expected);
            if focus == DailyFocusView::Stale(observed) {
                assert_eq!(
                    focus.sentence(),
                    "专注摘要已过期，上次读到的是“今天的累计专注时间至少有5分钟，未记录到中断，但记录覆盖不完整”。"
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
                RUNNING
            },
            unexpected_dismissal,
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
        let completed = updates.recv_timeout(Duration::from_secs(1)).unwrap();
        let received_at = completed.source.fresh_until(Instant::now()).unwrap()
            - crate::status_window::STATUS_FRESHNESS_WINDOW;
        let second_started = starts.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(second_started >= received_at + interval);
        drop(poller);
    }

    #[test]
    fn shutdown_interrupts_wait_and_joins_worker() {
        let (published, updates) = mpsc::channel();
        let poller = StatusPoller::start(
            || RUNNING,
            unexpected_dismissal,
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
        assert!(matches!(
            updates.try_recv(),
            Err(TryRecvError::Disconnected)
        ));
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
                StatusWindowInput::default()
            },
            unexpected_dismissal,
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
