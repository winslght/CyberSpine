use cyberspine_agent::resident::desktop::{Connectivity, Power, SituationSignals};
use cyberspine_core::{Availability, TimestampMs};
use cyberspine_policy::sensor_permissions::SensorPermissionRegistry;
use cyberspine_sensing_win::{
    PowerSource, WifiConnectivity, WifiUnknownReason, poll_power, poll_wifi_connectivity,
};

// Use the workspace detector source in place to keep the app's dependency list fixed.
#[path = "../../cyberspine-sensing/src"]
mod sensing {
    pub(super) mod transitions;
}

use sensing::transitions::NetworkState;
pub(super) use sensing::transitions::{PowerState, TransitionDetector};

pub(super) const WIFI: &str = "win.wifi";
pub(super) const POWER: &str = "win.power";

pub(super) struct CoarseSignals {
    pub wifi: Option<WifiConnectivity>,
    pub power: Option<PowerState>,
}

impl CoarseSignals {
    pub fn poll(permissions: &SensorPermissionRegistry) -> Self {
        Self::read(permissions, poll_wifi_connectivity, poll_power)
    }

    pub(super) fn read(
        permissions: &SensorPermissionRegistry,
        wifi: impl FnOnce() -> WifiConnectivity,
        power: impl FnOnce() -> PowerSource,
    ) -> Self {
        Self {
            wifi: permissions.is_enabled(WIFI).then(wifi),
            power: permissions
                .is_enabled(POWER)
                .then(power)
                .map(|source| match source {
                    PowerSource::Ac => PowerState::Ac,
                    PowerSource::Battery { .. } => PowerState::Battery,
                    PowerSource::Unknown => PowerState::Unknown,
                }),
        }
    }

    pub fn situation_signals(&self) -> SituationSignals {
        SituationSignals {
            // Connectivity describes the local Wi-Fi link.
            connectivity: match self.wifi {
                Some(WifiConnectivity::Connected) => Connectivity::Online,
                Some(WifiConnectivity::NotConnected) => Connectivity::Offline,
                Some(WifiConnectivity::Unknown(_)) | None => Connectivity::Unknown,
            },
            power: match self.power {
                Some(PowerState::Ac) => Power::Ac,
                Some(PowerState::Battery) => Power::Battery,
                Some(PowerState::Unknown) | None => Power::Unknown,
            },
        }
    }

    pub fn availability(&self) -> Availability {
        if matches!(
            self.wifi,
            Some(WifiConnectivity::Connected | WifiConnectivity::NotConnected)
        ) || matches!(self.power, Some(PowerState::Ac | PowerState::Battery))
        {
            Availability::Observed
        } else if matches!(self.wifi, Some(WifiConnectivity::Unknown(reason)) if reason != WifiUnknownReason::Unsupported)
            || (cfg!(windows) && self.power == Some(PowerState::Unknown))
        {
            Availability::TemporarilyUnavailable
        } else {
            Availability::Unavailable
        }
    }

    pub fn emit_transitions(
        self,
        detector: &mut TransitionDetector,
        monotonic_ms: TimestampMs,
        unix_ms: TimestampMs,
        mut emit: impl FnMut(String),
    ) {
        if let Some(wifi) = self.wifi {
            let state = match wifi {
                WifiConnectivity::Connected => NetworkState::Connected,
                WifiConnectivity::NotConnected => NetworkState::Disconnected,
                WifiConnectivity::Unknown(_) => NetworkState::Unknown,
            };
            if let Some(episode) = detector.observe_network(monotonic_ms, state) {
                emit(format!(
                    "transition=network from={:?} to={:?} at_ms={unix_ms}",
                    episode.from, episode.to
                ));
            }
        }
        if let Some(state) = self.power
            && let Some(episode) = detector.observe_power(monotonic_ms, state)
        {
            emit(format!(
                "transition=power from={:?} to={:?} at_ms={unix_ms}",
                episode.from, episode.to
            ));
        }
    }
}

pub(super) fn permission_status(permissions: &SensorPermissionRegistry) -> String {
    let label = |id| {
        if permissions.is_enabled(id) {
            "opted-in"
        } else {
            "unavailable(denied)"
        }
    };
    format!("wifi={} power={}", label(WIFI), label(POWER))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_policy::sensor_permissions::SensorOptIn;
    use cyberspine_sensing_win::BatteryLevelBucket;

    const BATTERY: PowerSource = PowerSource::Battery {
        level_bucket: Some(BatteryLevelBucket::Low),
    };

    fn opt_in(ids: &[&str]) -> SensorPermissionRegistry {
        let mut permissions = SensorPermissionRegistry::default();
        for id in ids {
            permissions.enable(SensorOptIn::record_explicit(id, 0).unwrap());
        }
        permissions
    }

    #[test]
    fn baseline_is_silent_and_settled_changes_emit_once_per_domain() {
        let permissions = opt_in(&[WIFI, POWER]);
        let mut detector = TransitionDetector::default();
        for (ms, wifi, power) in [
            (0, WifiConnectivity::Connected, PowerSource::Ac),
            (100, WifiConnectivity::NotConnected, BATTERY),
            (1_099, WifiConnectivity::NotConnected, BATTERY),
            (1_100, WifiConnectivity::NotConnected, BATTERY),
            (2_200, WifiConnectivity::NotConnected, BATTERY),
        ] {
            let mut lines = Vec::new();
            CoarseSignals::read(&permissions, || wifi, || power).emit_transitions(
                &mut detector,
                ms,
                5_000 + ms,
                |line| lines.push(line),
            );
            if ms == 1_100 {
                assert_eq!(
                    lines,
                    [
                        "transition=network from=Connected to=Disconnected at_ms=6100",
                        "transition=power from=Ac to=Battery at_ms=6100",
                    ]
                );
            } else {
                assert!(lines.is_empty(), "at {ms} ms: {lines:?}");
            }
        }
    }

    #[test]
    fn flap_and_unknown_each_restart_debounce() {
        let permissions = opt_in(&[WIFI, POWER]);
        for (interruption_wifi, interruption_power) in [
            (WifiConnectivity::Connected, PowerSource::Ac),
            (
                WifiConnectivity::Unknown(WifiUnknownReason::ApiFailure),
                PowerSource::Unknown,
            ),
        ] {
            let mut detector = TransitionDetector::default();
            let mut lines = Vec::new();
            for (ms, wifi, power) in [
                (0, WifiConnectivity::Connected, PowerSource::Ac),
                (100, WifiConnectivity::NotConnected, BATTERY),
                (400, interruption_wifi, interruption_power),
                (500, WifiConnectivity::NotConnected, BATTERY),
                (1_100, WifiConnectivity::NotConnected, BATTERY),
                (1_500, WifiConnectivity::NotConnected, BATTERY),
            ] {
                CoarseSignals::read(&permissions, || wifi, || power).emit_transitions(
                    &mut detector,
                    ms,
                    5_000 + ms,
                    |line| lines.push(line),
                );
            }
            assert_eq!(
                lines,
                [
                    "transition=network from=Connected to=Disconnected at_ms=6500",
                    "transition=power from=Ac to=Battery at_ms=6500",
                ]
            );
        }
    }

    #[test]
    fn denied_sensors_are_unavailable_and_never_polled() {
        let permissions = SensorPermissionRegistry::default();
        assert_eq!(
            permission_status(&permissions),
            "wifi=unavailable(denied) power=unavailable(denied)"
        );
        let mut detector = TransitionDetector::default();
        let signals = CoarseSignals::read(
            &permissions,
            || panic!("denied Wi-Fi polled"),
            || panic!("denied power polled"),
        );
        assert!(matches!(
            signals.situation_signals(),
            SituationSignals {
                connectivity: Connectivity::Unknown,
                power: Power::Unknown,
            }
        ));
        signals.emit_transitions(&mut detector, 0, 0, |_| panic!("denied episode emitted"));

        let permissions = opt_in(&[POWER]);
        let signals = CoarseSignals::read(
            &permissions,
            || panic!("power opt-in enabled Wi-Fi"),
            || PowerSource::Ac,
        );
        assert!(matches!(
            signals.situation_signals(),
            SituationSignals {
                connectivity: Connectivity::Unknown,
                power: Power::Ac,
            }
        ));
        let permissions = opt_in(&[WIFI]);
        let signals = CoarseSignals::read(
            &permissions,
            || WifiConnectivity::Connected,
            || panic!("Wi-Fi opt-in enabled power"),
        );
        assert!(matches!(
            signals.situation_signals(),
            SituationSignals {
                connectivity: Connectivity::Online,
                power: Power::Unknown,
            }
        ));
    }

    #[test]
    fn unavailable_coarse_samples_are_unknown() {
        let permissions = opt_in(&[WIFI, POWER]);
        for reason in [
            WifiUnknownReason::ApiFailure,
            WifiUnknownReason::Unsupported,
        ] {
            let signals = CoarseSignals::read(
                &permissions,
                || WifiConnectivity::Unknown(reason),
                || PowerSource::Unknown,
            );
            assert!(matches!(
                signals.situation_signals(),
                SituationSignals {
                    connectivity: Connectivity::Unknown,
                    power: Power::Unknown,
                }
            ));
        }
    }
}
