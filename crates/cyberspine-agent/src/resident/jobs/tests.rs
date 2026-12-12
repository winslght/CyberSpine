use super::*;
use crate::resident::{MissedRun, Pause, Schedule};
use cyberspine_resident::QuietHours;
use std::{num::NonZeroU64, time::Duration};

type Host = ResidentController<Vec<DropAudit>>;

fn at(unix_ms: i64) -> Clock {
    Clock {
        unix_ms,
        offset_minutes_east: 0,
    }
}

fn job(id: u64) -> Job {
    Job {
        id: JobId(id),
        kind: JobKind(7),
        first_due: 1,
        schedule: Schedule::Interval(NonZeroU64::MIN),
        missed: MissedRun::RunOnceCoalesced,
        enabled: true,
    }
}

fn host(hours: Option<QuietHours>) -> Host {
    let mut host = Host::new(at(0), hours, Duration::ZERO, vec![]).unwrap();
    host.register_job(job(1)).unwrap();
    host.start(at(0));
    let next = host
        .settings()
        .import(
            &host
                .settings()
                .export()
                .replace("quiet_end_minute=420", "quiet_end_minute=1439"),
            crate::resident::Consent::Absent,
        )
        .unwrap();
    let proof = host.confirm_settings(at(0), &next, crate::resident::Consent::Explicit);
    host.apply_settings(at(0), next, proof).unwrap();
    host
}

fn complete(_: JobId, _: JobKind) -> JobOutcome {
    JobOutcome::Completed
}

#[test]
fn both_pauses_hold_once_per_job_until_resume() {
    for mode in [Pause::Full, Pause::Sensing] {
        let mut host = host(None);
        host.register_job(job(2)).unwrap();
        host.register_job(Job {
            enabled: false,
            ..job(3)
        })
        .unwrap();
        host.pause(at(0), mode);
        for second in 1..=10_000 {
            assert_eq!(
                host.poll_jobs(at(second * 1000), Session::Unlocked, complete),
                0
            );
        }
        assert_eq!(host.audit().len(), 2);
        for (i, entry) in host.audit().iter().enumerate() {
            assert_eq!(entry.created_at_ms, 1000);
            assert_eq!(
                entry.detail,
                serde_json::json!({
                    "id": i+1, "kind": 7, "decision": "paused", "outcome": null
                })
            );
        }
        let now = at(10_000_999);
        host.resume(now);
        let mut ids = vec![];
        assert_eq!(
            host.poll_jobs(now, Session::Unlocked, |id, kind| {
                ids.push((id, kind));
                JobOutcome::Completed
            }),
            2
        );
        assert_eq!(ids, [(JobId(1), JobKind(7)), (JobId(2), JobKind(7))]);
        assert_eq!(host.poll_jobs(now, Session::Unlocked, complete), 0);
        assert_eq!(host.audit().len(), 4);
        assert!(
            host.audit()[2..]
                .iter()
                .all(|row| row.detail["decision"] == "coalesced")
        );
        host.pause(now, mode);
        assert_eq!(
            host.poll_jobs(at(10_001_000), Session::Unlocked, complete),
            0
        );
        assert_eq!(host.audit().len(), 6);
    }
}

#[test]
fn lock_and_unknown_hold_until_confirmed_unlock() {
    let mut host = host(None);
    for session in [Session::Locked, Session::Unknown, Session::Locked] {
        assert_eq!(host.poll_jobs(at(1000), session, complete), 0);
    }
    assert_eq!(host.audit().len(), 1);
    assert_eq!(host.audit()[0].detail["decision"], "session_blocked");
    assert_eq!(host.poll_jobs(at(9100), Session::Unlocked, complete), 1);
    assert_eq!(host.audit()[1].detail["decision"], "coalesced");
    assert_eq!(host.poll_jobs(at(9999), Session::Unlocked, complete), 0);
    assert_eq!(host.poll_jobs(at(10000), Session::Unlocked, complete), 1);
}

#[test]
fn resident_local_quiet_window_and_other_holds_share_one_deferral() {
    let mut host = host(QuietHours::new(1439, 1));
    let local = |ms| Clock {
        offset_minutes_east: -1,
        ..at(ms)
    };
    assert_eq!(host.poll_jobs(local(1000), Session::Unlocked, complete), 0);
    assert_eq!(host.audit()[0].detail["decision"], "quiet");
    host.pause(local(2000), Pause::Full);
    assert_eq!(host.poll_jobs(local(3000), Session::Unlocked, complete), 0);
    host.resume(local(4000));
    assert_eq!(
        host.poll_jobs(local(119999), Session::Unlocked, complete),
        0
    );
    assert_eq!(host.poll_jobs(local(120000), Session::Locked, complete), 0);
    assert_eq!(host.audit().len(), 1);
    assert_eq!(
        host.poll_jobs(local(120000), Session::Unlocked, complete),
        1
    );
    assert_eq!(host.audit()[1].detail["decision"], "coalesced");
}

#[test]
fn all_outcomes_release_slots_and_panic_does_not_abort_batch() {
    let mut host = host(None);
    host.register_job(job(2)).unwrap();
    for (second, expected) in [
        (1, "failed"),
        (2, "failed"),
        (3, "cancelled"),
        (4, "completed"),
    ] {
        assert_eq!(
            host.poll_jobs(at(second * 1000), Session::Unlocked, |id, _| {
                match (id.0, second) {
                    (1, 1) => panic!("private sentinel"),
                    (1, 2) => JobOutcome::Failed,
                    (1, 3) => JobOutcome::Cancelled,
                    _ => JobOutcome::Completed,
                }
            }),
            2
        );
        let rows = host.audit();
        assert_eq!(
            rows[rows.len() - 2].detail,
            serde_json::json!({
                "id": 1, "kind": 7, "decision": "fired", "outcome": expected
            })
        );
        assert_eq!(rows.last().unwrap().detail["outcome"], "completed");
    }
}

#[test]
fn rollback_latches_recovery_and_stop_is_terminal() {
    let mut host = host(None);
    assert_eq!(host.poll_jobs(at(2000), Session::Unlocked, complete), 1);
    assert_eq!(host.poll_jobs(at(1999), Session::Unlocked, complete), 0);
    host.resume(at(3000));
    assert_eq!(host.poll_jobs(at(3000), Session::Unlocked, complete), 0);
    host.acknowledge_recovery(at(3000));
    host.resume(at(3000));
    assert_eq!(host.poll_jobs(at(3000), Session::Unlocked, complete), 1);
    host.stop(at(3000));
    assert_eq!(host.poll_jobs(at(4000), Session::Unlocked, complete), 0);
    assert_eq!(host.audit().len(), 2);
}
