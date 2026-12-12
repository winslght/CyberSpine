use super::*;
use Decision::*;

fn interval(id: u64) -> Job {
    Job {
        id: JobId(id),
        kind: JobKind(42),
        first_due: 10,
        schedule: Schedule::Interval(NonZeroU64::new(5).unwrap()),
        missed: MissedRun::RunOnceCoalesced,
        enabled: true,
    }
}

fn scheduler(limit: usize) -> Scheduler {
    Scheduler::new(NonZeroUsize::new(limit).unwrap(), None)
}

fn event(id: u64, at: u64, decision: Decision) -> AuditEvent {
    AuditEvent {
        id: JobId(id),
        kind: JobKind(42),
        at,
        decision,
    }
}

#[test]
fn interval_boundaries_and_repeat_poll() {
    let mut s = scheduler(1);
    s.register(interval(1)).unwrap();
    assert_eq!(s.next_due(), Some(10));
    assert!(s.poll(9).is_empty());
    let events = s.poll(10);
    assert_eq!(events, [event(1, 10, Fired)]);
    assert!(s.finish(events[0].run().unwrap()));
    assert_eq!(s.next_due(), Some(15));
    assert!(s.poll(10).is_empty());
    assert!(s.poll(14).is_empty());
    assert_eq!(s.poll(15), [event(1, 15, Fired)]);
}

#[test]
fn one_shot_is_exhausted_after_completion() {
    let mut s = scheduler(1);
    s.register(Job {
        schedule: Schedule::Once,
        ..interval(1)
    })
    .unwrap();
    let events = s.poll(10);
    assert_eq!(events, [event(1, 10, Fired)]);
    assert!(s.finish(events[0].run().unwrap()));
    assert_eq!(s.next_due(), None);
    assert!(s.poll(100).is_empty());
}

#[test]
fn per_job_policies_preserve_phase_and_order() {
    let mut s = scheduler(2);
    s.register(interval(2)).unwrap();
    s.register(Job {
        missed: MissedRun::Skip,
        ..interval(1)
    })
    .unwrap();
    let events = s.poll(27);
    assert_eq!(
        events,
        [event(1, 27, SkippedMissed), event(2, 27, Coalesced)]
    );
    assert!(events[0].run().is_none());
    assert!(s.finish(events[1].run().unwrap()));
    assert!(s.poll(27).is_empty());
    assert_eq!(s.next_due(), Some(30));
    assert_eq!(s.poll(40), [event(1, 40, Fired), event(2, 40, Coalesced)]);
}

#[test]
fn quiet_is_half_open_and_deferred_work_does_not_drift() {
    let mut s = Scheduler::new(NonZeroUsize::MIN, QuietHours::new(10, 22));
    s.register(Job {
        missed: MissedRun::Skip,
        ..interval(1)
    })
    .unwrap();
    let events = s.poll(10);
    assert_eq!(events, [event(1, 10, SuppressedQuiet)]);
    assert!(events[0].run().is_none());
    assert_eq!(s.next_due(), Some(22));
    assert!(s.poll(21).is_empty());
    assert_eq!(s.poll(22), [event(1, 22, Coalesced)]);
    assert_eq!(s.next_due(), Some(25));
}

#[test]
fn overnight_quiet_releases_one_shot_on_first_awake_poll() {
    let mut s = Scheduler::new(NonZeroUsize::MIN, QuietHours::new(DAY - 60, 60));
    s.register(Job {
        schedule: Schedule::Once,
        first_due: DAY - 1,
        ..interval(1)
    })
    .unwrap();
    assert_eq!(s.poll(DAY - 1), [event(1, DAY - 1, SuppressedQuiet)]);
    assert_eq!(s.next_due(), Some(DAY + 60));
    assert!(s.poll(DAY).is_empty());
    assert_eq!(s.poll(DAY + 61), [event(1, DAY + 61, Fired)]);
    assert_eq!(s.next_due(), None);
    assert!(QuietHours::new(0, DAY).is_none());
    assert!(QuietHours::new(1, 1).is_none());
}

#[test]
fn same_job_cannot_overlap_even_with_spare_capacity() {
    let mut s = scheduler(2);
    s.register(interval(1)).unwrap();
    let first = s.poll(10)[0].run().unwrap();
    assert_eq!(s.poll(15), [event(1, 15, RefusedOverlap)]);
    assert!(s.finish(first));
    assert!(!s.finish(first));
    assert!(s.poll(15).is_empty());
    let second = s.poll(20)[0].run().unwrap();
    assert!(!s.finish(first));
    assert_eq!(s.poll(25), [event(1, 25, RefusedOverlap)]);
    assert!(s.finish(second));
}

#[test]
fn global_limit_uses_id_order_and_consumes_refused_one_shot() {
    let mut s = scheduler(1);
    s.register(Job {
        schedule: Schedule::Once,
        ..interval(2)
    })
    .unwrap();
    s.register(interval(1)).unwrap();
    let events = s.poll(10);
    assert_eq!(events, [event(1, 10, Fired), event(2, 10, RefusedOverlap)]);
    assert!(events[1].run().is_none());
    assert!(s.finish(events[0].run().unwrap()));
    assert_eq!(s.poll(15), [event(1, 15, Fired)]);
}

#[test]
fn disabled_job_cannot_be_replaced_by_duplicate() {
    let mut s = scheduler(1);
    s.register(Job {
        enabled: false,
        ..interval(1)
    })
    .unwrap();
    assert_eq!(s.register(interval(1)), Err(JobId(1)));
    assert_eq!(s.next_due(), None);
    assert!(s.poll(10).is_empty());
    assert!(s.poll(100).is_empty());
}

#[test]
fn clock_regression_cannot_replay_or_admit_new_work_early() {
    let mut s = scheduler(2);
    s.register(interval(1)).unwrap();
    let run = s.poll(100)[0].run().unwrap();
    assert!(s.finish(run));
    s.register(interval(2)).unwrap();
    assert_eq!(s.next_due(), Some(100));
    for now in [99, 10, 50, 99] {
        assert!(s.poll(now).is_empty());
    }
    assert_eq!(s.poll(100), [event(2, 100, Coalesced)]);
    assert!(s.poll(100).is_empty());
    assert_eq!(s.next_due(), Some(105));
}

#[test]
fn maximum_gap_exhausts_without_wrapping() {
    let mut s = scheduler(1);
    s.register(Job {
        first_due: 0,
        schedule: Schedule::Interval(NonZeroU64::MIN),
        ..interval(1)
    })
    .unwrap();
    assert_eq!(s.poll(u64::MAX), [event(1, u64::MAX, Coalesced)]);
    assert!(s.poll(u64::MAX).is_empty());
    assert_eq!(s.next_due(), None);
}

#[test]
fn resident_hold_has_no_wake_time_and_reserves_no_slot() {
    let mut s = scheduler(1);
    s.register(Job {
        missed: MissedRun::Skip,
        ..interval(1)
    })
    .unwrap();
    s.register(Job {
        first_due: 25,
        ..interval(2)
    })
    .unwrap();
    assert!(s.hold_due(9).is_empty());
    assert_eq!(s.hold_due(10), [event(1, 10, SuppressedResident)]);
    assert_eq!(s.next_due(), Some(25));
    assert!(s.hold_due(21).is_empty());
    assert!(s.poll(20).is_empty());
    let events = s.poll(22);
    assert_eq!(events, [event(1, 22, Coalesced)]);
    assert!(s.finish(events[0].run().unwrap()));
    assert_eq!(s.next_due(), Some(25));
    assert_eq!(
        s.hold_due(25),
        [
            event(1, 25, SuppressedResident),
            event(2, 25, SuppressedResident)
        ]
    );
    assert_eq!(s.next_due(), None);
    assert!(s.hold_due(u64::MAX).is_empty());
}

#[test]
fn held_one_shot_runs_only_once_even_on_same_second_unlock() {
    let mut s = scheduler(1);
    s.register(Job {
        schedule: Schedule::Once,
        ..interval(1)
    })
    .unwrap();
    assert_eq!(s.hold_due(10), [event(1, 10, SuppressedResident)]);
    assert!(s.hold_due(10).is_empty());
    let events = s.poll(10);
    assert_eq!(events, [event(1, 10, Fired)]);
    assert!(s.finish(events[0].run().unwrap()));
    assert!(s.hold_due(11).is_empty());
    assert!(s.poll(12).is_empty());
}

#[test]
fn hold_does_not_resurrect_an_already_missed_skip_job() {
    let mut s = scheduler(1);
    s.register(Job {
        schedule: Schedule::Once,
        missed: MissedRun::Skip,
        ..interval(1)
    })
    .unwrap();
    assert_eq!(s.hold_due(11), [event(1, 11, SkippedMissed)]);
    assert!(s.hold_due(11).is_empty());
    assert!(s.poll(12).is_empty());
}
