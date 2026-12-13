use cyberspine_cognition::wake_gate::{
    CoarseContext, CoarseDecision, Connectivity, Power, WakeReason,
};
use cyberspine_journal::episode::{Code, EpisodeJournal, LimbOutcome, MinuteBucket, WriteError};
use cyberspine_localmodel::{Decision, WakeAudit, WakeModelState, WakeReason as AuditReason};
use cyberspine_policy::sensor_permissions::{SensorOptIn, SensorPermissionRegistry};
use cyberspine_sensing_win::{
    PowerSource, WifiConnectivity, WifiUnknownReason, poll_power, poll_wifi_connectivity,
};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

const WIFI: &str = "win.wifi";
const POWER: &str = "win.power";

pub(super) fn run(args: &[String]) -> ExitCode {
    let mut sense_power = false;
    let mut sense_wifi = false;
    for arg in args {
        match arg.as_str() {
            "--sense-power" if !sense_power => sense_power = true,
            "--sense-wifi" if !sense_wifi => sense_wifi = true,
            _ => {
                eprintln!("Usage: cyberspine --loop-once [--sense-power] [--sense-wifi]");
                return ExitCode::from(2);
            }
        }
    }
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
    if sense_wifi && let Ok(opt_in) = SensorOptIn::record_explicit(WIFI, now_ms) {
        permissions.enable(opt_in);
    }

    if report(&permissions, MinuteBucket::from_unix_ms(now_ms as u64)).is_err() {
        eprintln!("Loop could not record its journal episode");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn report(permissions: &SensorPermissionRegistry, bucket: MinuteBucket) -> Result<(), WriteError> {
    let wifi = gated_wifi(permissions, poll_wifi_connectivity);
    let power = permissions.is_enabled(POWER).then(poll_power);
    // Connectivity is scoped to the local Wi-Fi link for this probe.
    let (wifi_label, connectivity) = match wifi {
        Some(WifiConnectivity::Connected) => ("connected", Connectivity::Online),
        Some(WifiConnectivity::NotConnected) => ("not-connected", Connectivity::Offline),
        Some(WifiConnectivity::Unknown(WifiUnknownReason::Unsupported)) => {
            ("unavailable(unsupported)", Connectivity::Unknown)
        }
        Some(WifiConnectivity::Unknown(_)) => ("unknown", Connectivity::Unknown),
        None => ("unavailable(denied)", Connectivity::Unknown),
    };
    let (power_label, coarse_power) = match power {
        Some(PowerSource::Ac) => ("Ac", Power::Ac),
        Some(PowerSource::Battery { .. }) => ("Battery", Power::Battery),
        Some(PowerSource::Unknown) => ("Unknown", Power::Unknown),
        None => ("Unavailable(denied)", Power::Unknown),
    };
    let context = CoarseContext {
        connectivity,
        power: coarse_power,
        ..CoarseContext::default()
    };
    // This probe has no candidate confidence or trusted urgency signal.
    let (decision, reason) = context.decide_escalation(false, 0);
    let (label, code, wake) = match decision {
        CoarseDecision::AllowEscalation => {
            ("allow-escalation", Code::WakeEscalate, Decision::Escalate)
        }
        CoarseDecision::Suppress => ("suppress", Code::WakeQuiet, Decision::Quiet),
        CoarseDecision::Defer => ("defer", Code::WakeDeferred, Decision::Quiet),
    };
    let audit_reason = match reason {
        WakeReason::BatteryThreshold => AuditReason::BelowWakeThreshold,
        _ => AuditReason::Unknown,
    };
    let audit = WakeAudit::from_decision(Some(wake), audit_reason, WakeModelState::RulesOnly);

    let mut journal = EpisodeJournal::default();
    let id = journal.start()?;
    if connectivity != Connectivity::Unknown || coarse_power != Power::Unknown {
        journal.record(id, bucket, Code::Sensed)?;
    }
    journal.record(id, bucket, code)?;
    journal.record_limb_receipt(id, bucket, LimbOutcome::NotRun)?;

    for row in journal.rows() {
        // The journal has no top-brain absence code. Label that gap in the episode report.
        println!(
            "wifi={wifi_label} power={power_label} decision={label} coarse-reason={} \
             wake-audit=present [{audit}] top-brain:not-connected limb:not-wired \
             journal=in-memory [{row}]",
            reason.code()
        );
    }
    println!("decision={label} stage=local-gate");
    Ok(())
}

fn gated_wifi(
    permissions: &SensorPermissionRegistry,
    poll: impl FnOnce() -> WifiConnectivity,
) -> Option<WifiConnectivity> {
    permissions.is_enabled(WIFI).then(poll)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_opt_in_does_not_poll_denied_wifi() {
        let mut permissions = SensorPermissionRegistry::default();
        permissions.enable(SensorOptIn::record_explicit(POWER, 0).unwrap());
        assert_eq!(
            gated_wifi(&permissions, || panic!("denied sensor was polled")),
            None
        );
    }
}
