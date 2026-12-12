use cyberspine_core::Availability::{Observed, TemporarilyUnavailable, Unavailable};
use cyberspine_sensing_win::WindowsSensors;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn main() {
    let mut sensors = WindowsSensors::default();
    for id in ["win.session_lock", "win.foreground_app"] {
        assert!(sensors.set_enabled(id, true));
    }
    let mut counts = [0_u32; 6];
    for _ in 0..30 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let facts = sensors.collect_all(now.as_millis() as i64);
        let [lock, foreground] = facts.as_slice() else {
            panic!()
        };
        assert!(lock.source == "win.session_lock" && foreground.source == "win.foreground_app");
        for fact in &facts {
            assert!(fact.validate().is_ok());
            let fields = fact.payload.as_object().unwrap();
            assert!(fields.len() == usize::from(fact.availability == Observed));
        }
        let state = match lock.availability {
            Observed => usize::from(lock.payload["locked"].as_bool().unwrap()),
            TemporarilyUnavailable => 2,
            Unavailable => 5,
        };
        counts[state] += 1;
        counts[match foreground.availability {
            Observed => {
                assert!(state == 0);
                let app = foreground.payload["app"].as_str().unwrap();
                assert!(app.to_ascii_lowercase().ends_with(".exe") && !app.contains(['/', '\\']));
                3
            }
            TemporarilyUnavailable => 4,
            Unavailable => 5,
        }] += 1;
        drop(facts);
        std::thread::sleep(Duration::from_secs(1));
    }
    let [a, b, c, d, e, f] = counts;
    println!("{a} {b} {c} {d} {e} {f}");
}
