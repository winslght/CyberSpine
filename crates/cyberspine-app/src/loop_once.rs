use cyberspine_journal::episode::{Code, EpisodeJournal, MinuteBucket, WriteError};
use cyberspine_policy::sensor_permissions::{SensorOptIn, SensorPermissionRegistry};
use cyberspine_sensing_win::{
    BatteryLevelBucket, ConnectivityPowerSnapshot, PowerSource, poll_power, poll_wifi_connected,
};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

const WIFI: &str = "win.wifi";
const POWER: &str = "win.power";

pub(super) fn run(args: &[String]) -> ExitCode {
    let sense_power = match args {
        [] => false,
        [flag] if flag == "--sense-power" => true,
        _ => {
            eprintln!("Usage: cyberspine --loop-once [--sense-power]");
            return ExitCode::from(2);
        }
    };
    let Some(now_ms) = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
    else {
        eprintln!("Loop could not read the system clock");
        return ExitCode::FAILURE;
    };

    let mut permissions = SensorPermissionRegistry::default();
    if sense_power {
        let Ok(opt_in) = SensorOptIn::record_explicit(POWER, now_ms) else {
            eprintln!("Power permission could not be registered");
            return ExitCode::FAILURE;
        };
        permissions.enable(opt_in);
    }

    if report(&permissions, MinuteBucket::from_unix_ms(now_ms as u64)).is_err() {
        eprintln!("Loop could not record its journal episode");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn report(permissions: &SensorPermissionRegistry, bucket: MinuteBucket) -> Result<(), WriteError> {
    // Check each cell before polling. The combined poll would also touch denied cells.
    let wifi_allowed = permissions.is_enabled(WIFI);
    let power_allowed = permissions.is_enabled(POWER);
    let snapshot = ConnectivityPowerSnapshot {
        wifi_connected: wifi_allowed.then(poll_wifi_connected).flatten(),
        power: power_allowed
            .then(poll_power)
            .unwrap_or(PowerSource::Unknown),
    };
    let wifi_observed = snapshot.wifi_connected.is_some();
    let power_observed = snapshot.power != PowerSource::Unknown;
    let (code, decision) = decide(snapshot.power);

    let mut journal = EpisodeJournal::default();
    let id = journal.start()?;
    if wifi_observed || power_observed {
        journal.record(id, bucket, Code::Sensed)?;
    }
    journal.record(id, bucket, code)?;

    let observation = |observed| if observed { "observed" } else { "unknown" };
    println!(
        "sensing: wifi={} power={}",
        observation(wifi_observed),
        observation(power_observed)
    );
    println!("permission: wifi {}", permission_status(permissions, WIFI));
    println!(
        "permission: power {}",
        permission_status(permissions, POWER)
    );
    println!("decision: {decision} (rules-only)");
    for row in journal.rows() {
        println!("journal: in-memory | {row}");
    }
    println!("next: top-brain: not-connected");
    Ok(())
}

fn permission_status(permissions: &SensorPermissionRegistry, sensor: &str) -> &'static str {
    match permissions.active_opt_in(sensor) {
        Ok(Some(_)) => "allowed (this run)",
        Ok(None) => "denied/off",
        Err(_) => "denied/off (unregistered)",
    }
}

fn decide(power: PowerSource) -> (Code, &'static str) {
    match power {
        PowerSource::Battery {
            level_bucket: Some(BatteryLevelBucket::Low),
        } => (Code::WakeEscalate, "escalate"),
        _ => (Code::WakeQuiet, "quiet"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_observed_low_battery_maps_to_escalation() {
        for power in [PowerSource::Unknown, PowerSource::Ac] {
            assert_eq!(decide(power), (Code::WakeQuiet, "quiet"));
        }
        for (level_bucket, expected) in [
            (None, (Code::WakeQuiet, "quiet")),
            (Some(BatteryLevelBucket::Medium), (Code::WakeQuiet, "quiet")),
            (Some(BatteryLevelBucket::High), (Code::WakeQuiet, "quiet")),
            (
                Some(BatteryLevelBucket::Low),
                (Code::WakeEscalate, "escalate"),
            ),
        ] {
            assert_eq!(decide(PowerSource::Battery { level_bucket }), expected);
        }
    }
}
