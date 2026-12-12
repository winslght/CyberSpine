use super::*;
use crate::{Presentation, Value::*, validate};
use Outcome::*;
use Refusal::*;
use std::cell::Cell;

macro_rules! grant {
    ($principal:literal, $name:literal, $floor:literal) => {{
        const FIELDS: &[(&str, crate::Value<'static>)] = &[
            ("protocol_version", Version(1)),
            ("id", Text($name)),
            ("role", Text("audited_reader")),
            ("declared_floor", Text($floor)),
            ("capabilities", Capabilities(&["scoped_read"])),
        ];
        validate(Presentation {
            principal: $principal,
            fields: FIELDS,
        })
        .unwrap()
    }};
}

fn run<'a>(
    clock: &'a Cell<u64>,
    active: &[Manifest<'_>],
) -> Containment<impl FnMut() -> u64 + use<'a>> {
    Containment::new(&Grants::new(active), || clock.get())
}

fn event(c: &mut Containment<impl FnMut() -> u64>, g: &Manifest<'_>, outcome: Outcome) {
    let permit = c.begin(g).unwrap();
    c.complete(&permit, outcome).unwrap();
}

#[test]
fn unknown_or_changed_snapshot_cannot_use_a_known_name() {
    let clock = Cell::new(0);
    let g = grant!("host", "canary", "restricted");
    let mut c = run(&clock, &[g]);
    for other in [
        grant!("other", "canary", "restricted"),
        grant!("host", "canary", "public"),
    ] {
        assert_eq!(c.begin(&other).err(), Some(UnknownIdentity));
        assert_eq!(c.counters(&other), Err(UnknownIdentity));
    }
    assert_eq!(c.counters(&g), Ok(Counters::default()));
    assert_eq!(format!("{UnknownIdentity:?}"), "UnknownIdentity");
}

#[test]
fn aliases_share_budget_and_restricted_floor_but_names_do_not() {
    let clock = Cell::new(0);
    let a = grant!("a", "canary", "restricted");
    let alias = grant!("a", "alias", "public");
    let b = grant!("b", "canary", "public");
    let mut c = run(&clock, &[a, alias, b]);
    for _ in 0..BURST {
        let p = c.begin(&alias).unwrap();
        assert_eq!(p.floor(), Sensitivity::Restricted);
        c.complete(&p, Success).unwrap();
    }
    for _ in 0..RATE_STRIKES {
        assert_eq!(c.begin(&a).err(), Some(RateLimited));
    }
    clock.set(WINDOW_MS);
    assert_eq!(c.begin(&alias).err(), Some(CircuitOpen));
    assert_eq!(c.counters(&a), c.counters(&alias));
    assert!(!format!("{:?}", c.counters(&a)).contains("canary"));
    event(&mut c, &b, Success);
    assert_eq!(c.counters(&b).unwrap().admitted, 1);
    assert_eq!(RateLimited.floor(), Sensitivity::Restricted);
}

#[test]
fn window_resets_before_spam_threshold() {
    let g = grant!("a", "one", "internal");
    let t = Cell::new(0);
    let mut c = run(&t, &[g]);
    for _ in 0..BURST {
        event(&mut c, &g, Success);
    }
    t.set(WINDOW_MS - 1);
    assert_eq!(c.begin(&g).err(), Some(RateLimited));
    t.set(WINDOW_MS);
    event(&mut c, &g, Success);
}

#[test]
fn failures_must_be_consecutive_and_probe_backoff_caps_then_resets() {
    let g = grant!("a", "one", "internal");
    let t = Cell::new(0);
    let mut c = run(&t, &[g]);
    for outcome in [Error, Crash, Success, Error, Crash, Error] {
        event(&mut c, &g, outcome);
    }
    for delay in [2000, 4000, 8000, 16000, 32000, 32000] {
        t.set(t.get() + delay - 1);
        assert_eq!(c.begin(&g).err(), Some(CircuitOpen));
        t.set(t.get() + 1);
        let p = c.begin(&g).unwrap();
        assert_eq!(c.begin(&g).err(), Some(CircuitOpen));
        c.complete(&p, Crash).unwrap();
    }
    t.set(t.get() + MAX_COOLDOWN_MS);
    event(&mut c, &g, Success);
    for _ in 0..FAILURE_LIMIT {
        event(&mut c, &g, Error);
    }
    assert_eq!(c.begin(&g).err(), Some(CircuitOpen));
    t.set(t.get() + COOLDOWN_MS);
    event(&mut c, &g, Success);
    event(&mut c, &g, Success);
}

#[test]
fn busy_spam_trips_and_old_success_cannot_close_breaker() {
    let g = grant!("a", "one", "internal");
    let t = Cell::new(0);
    let mut c = run(&t, &[g]);
    let first = c.begin(&g).unwrap();
    let second = c.begin(&g).unwrap();
    for _ in MAX_IN_FLIGHT..BURST as usize {
        assert_eq!(c.begin(&g).err(), Some(Busy));
    }
    for _ in 0..RATE_STRIKES {
        assert_eq!(c.begin(&g).err(), Some(RateLimited));
    }
    c.complete(&first, Success).unwrap();
    assert_eq!(c.begin(&g).err(), Some(CircuitOpen));
    t.set(COOLDOWN_MS);
    assert_eq!(c.begin(&g).err(), Some(CircuitOpen));
    c.complete(&second, Success).unwrap();
    let probe = c.begin(&g).unwrap();
    assert_eq!(c.begin(&g).err(), Some(CircuitOpen));
    c.complete(&probe, Success).unwrap();
}

#[test]
fn duplicate_or_foreign_permit_cannot_release_reused_capacity() {
    let g = grant!("a", "one", "internal");
    let t = Cell::new(0);
    let mut c = run(&t, &[g]);
    let mut other = run(&t, &[g]);
    let old = c.begin(&g).unwrap();
    let foreign = other.begin(&g).unwrap();
    c.complete(&old, Crash).unwrap();
    let a = c.begin(&g).unwrap();
    let b = c.begin(&g).unwrap();
    for invalid in [&old, &foreign] {
        assert_eq!(c.complete(invalid, Success), Err(InvalidCompletion));
        assert_eq!(c.begin(&g).err(), Some(Busy));
    }
    assert_eq!(c.counters(&g).unwrap().in_flight, MAX_IN_FLIGHT);
    c.complete(&a, Error).unwrap();
    c.complete(&b, Success).unwrap();
    other.complete(&foreign, Success).unwrap();
    assert_eq!(c.counters(&g).unwrap().in_flight, 0);
}

#[test]
fn rollback_during_probe_releases_once_and_reopens_from_high_water_mark() {
    let g = grant!("a", "one", "internal");
    let t = Cell::new(0);
    let mut c = run(&t, &[g]);
    for _ in 0..FAILURE_LIMIT {
        event(&mut c, &g, Crash);
    }
    t.set(COOLDOWN_MS);
    let p = c.begin(&g).unwrap();
    t.set(0);
    assert_eq!(c.begin(&g).err(), Some(ClockRollback));
    assert_eq!(c.complete(&p, Success), Err(ClockRollback));
    assert_eq!(c.complete(&p, Success), Err(InvalidCompletion));
    assert_eq!(c.counters(&g).unwrap().in_flight, 0);
    t.set(3 * COOLDOWN_MS - 1);
    assert_eq!(c.begin(&g).err(), Some(CircuitOpen));
    t.set(3 * COOLDOWN_MS);
    event(&mut c, &g, Success);
}

#[test]
fn counters_saturate_and_clock_ceiling_cannot_expire_cooldown() {
    let g = grant!("a", "one", "internal");
    let t = Cell::new(u64::MAX);
    let mut c = run(&t, &[g]);
    let max = Counters {
        admitted: u64::MAX,
        failures: u64::MAX,
        refused: u64::MAX,
        in_flight: 0,
    };
    c.states[0].totals = max;
    for _ in 0..FAILURE_LIMIT {
        event(&mut c, &g, Crash);
    }
    assert_eq!(c.begin(&g).err(), Some(CircuitOpen));
    assert_eq!(c.counters(&g), Ok(max));
}
