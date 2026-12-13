//! Bounded foreground and idle observation in a consenting interactive session.

use std::process::ExitCode;

#[cfg(any(windows, test))]
use {
    cyberspine_core::{Availability, Fact},
    cyberspine_sensing::desktop::{FOREGROUND_APP, IDLE_STATE},
    std::{ffi::OsString, time::Duration},
};

#[cfg(any(windows, test))]
fn parse_args(mut args: impl Iterator<Item = OsString>) -> Option<(Duration, Duration)> {
    let seconds = args.next()?.to_str()?.parse::<u64>().ok()?;
    let interval_ms = args.next()?.to_str()?.parse::<u64>().ok()?;
    (args.next().is_none() && (1..=600).contains(&seconds) && (250..=5_000).contains(&interval_ms))
        .then(|| {
            (
                Duration::from_secs(seconds),
                Duration::from_millis(interval_ms),
            )
        })
}

#[cfg(any(windows, test))]
fn idle_bucket(fact: &Fact) -> &'static str {
    match fact.availability {
        Availability::Observed => match fact.payload["bucket"].as_str() {
            Some("active") => "active",
            Some("idle") => "idle",
            Some("away") => "away",
            _ => "unknown",
        },
        Availability::TemporarilyUnavailable => "temporarily_unavailable",
        Availability::Unavailable => "unavailable",
    }
}

#[cfg(any(windows, test))]
fn format_line(offset_ms: i64, fact: Option<&Fact>, idle: &str, session: &str) -> Option<String> {
    let change = match fact {
        None => "session",
        // The desktop adapter classifies every foreground fact as Sensitive.
        Some(fact) if fact.kind == FOREGROUND_APP => match fact.availability {
            Availability::Observed => "foreground_app app=[redacted]",
            Availability::TemporarilyUnavailable => {
                "foreground_app_temporarily_unavailable app=[redacted]"
            }
            Availability::Unavailable => "foreground_app_unavailable app=[redacted]",
        },
        Some(fact) if fact.kind == IDLE_STATE => "idle_state",
        Some(_) => return None,
    };
    Some(format!(
        "+{offset_ms}ms change={change} idle={idle} session={session}"
    ))
}

#[cfg(windows)]
fn run(duration: Duration, interval: Duration) -> Result<(), &'static str> {
    use cyberspine_sensing::desktop::{
        DesktopAdapter, PollSelection, WindowsPollSource, session_locked,
    };
    use std::{
        thread::sleep,
        time::{Instant, SystemTime, UNIX_EPOCH},
    };

    let mut adapter = DesktopAdapter::new(WindowsPollSource, interval.as_millis() as i64, 30, 120)
        .map_err(|_| "Could not configure the desktop adapter")?;
    let start = Instant::now();
    let unix_start_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .ok_or("Could not read the system clock")?;
    let mut previous_session = None;
    let mut idle = "unknown";
    let mut elapsed = start.elapsed();
    while elapsed < duration {
        let offset_ms = elapsed.as_millis() as i64;
        let session = match session_locked() {
            Some(false) => "unlocked",
            Some(true) => "locked",
            None => "unknown",
        };
        let unlocked = session == "unlocked";
        if !unlocked {
            idle = "unknown";
        }
        let observed_at_ms = unix_start_ms
            .checked_add(offset_ms)
            .ok_or("System clock out of range")?;
        let facts = adapter
            .poll(
                offset_ms,
                observed_at_ms,
                PollSelection {
                    foreground: unlocked,
                    idle: unlocked,
                },
            )
            .map_err(|_| "Could not poll the desktop adapter")?;
        if let Some(fact) = facts.iter().find(|fact| fact.kind == IDLE_STATE) {
            idle = idle_bucket(fact);
        }
        if previous_session.replace(session) != Some(session)
            && let Some(line) = format_line(offset_ms, None, idle, session)
        {
            println!("{line}");
        }
        for fact in &facts {
            if let Some(line) = format_line(offset_ms, Some(fact), idle, session) {
                println!("{line}");
            }
        }

        sleep(interval.min(duration.saturating_sub(start.elapsed())));
        elapsed = start.elapsed();
    }
    Ok(())
}

#[cfg(windows)]
fn main() -> ExitCode {
    let Some((duration, interval)) = parse_args(std::env::args_os().skip(1)) else {
        eprintln!("Usage: interactive_poll <seconds (1-600)> <interval-ms (250-5000)>");
        return ExitCode::from(2);
    };
    match run(duration, interval) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("Interactive desktop polling requires Windows");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_core::PrivacyLevel;
    use serde_json::json;

    #[test]
    fn accepts_inclusive_duration_and_interval_limits() {
        for (args, seconds, interval_ms) in [(["1", "250"], 1, 250), (["600", "5000"], 600, 5_000)]
        {
            assert_eq!(
                parse_args(args.into_iter().map(OsString::from)),
                Some((
                    Duration::from_secs(seconds),
                    Duration::from_millis(interval_ms)
                ))
            );
        }
    }

    #[test]
    fn rejects_invalid_arguments() {
        for args in [
            &[][..],
            &["10"],
            &["10", "500", "extra"],
            &["bad", "500"],
            &["-1", "500"],
            &["0", "500"],
            &["601", "500"],
            &["10", "249"],
            &["10", "5001"],
            &["10", "18446744073709551616"],
        ] {
            assert_eq!(parse_args(args.iter().map(OsString::from)), None);
        }
    }

    #[test]
    fn formats_foreground_with_fixed_redaction_and_only_known_idle_buckets() {
        let mut fact = Fact {
            id: "private id".into(),
            source: "private source".into(),
            kind: FOREGROUND_APP.into(),
            observed_at_ms: 123,
            valid_until_ms: None,
            privacy: PrivacyLevel::Sensitive,
            availability: Availability::Observed,
            dedupe_key: None,
            payload: json!({"app": "private.exe", "title": "private title"}),
        };
        assert_eq!(
            format_line(42, Some(&fact), "active", "unlocked").as_deref(),
            Some("+42ms change=foreground_app app=[redacted] idle=active session=unlocked")
        );
        fact.kind = IDLE_STATE.into();
        fact.payload = json!({"bucket": "private\ntitle"});
        assert_eq!(
            format_line(43, Some(&fact), idle_bucket(&fact), "unlocked").as_deref(),
            Some("+43ms change=idle_state idle=unknown session=unlocked")
        );
        fact.payload = json!({"bucket": "away"});
        assert_eq!(idle_bucket(&fact), "away");
    }
}
