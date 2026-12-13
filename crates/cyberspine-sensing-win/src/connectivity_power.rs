use crate::{WifiConnectivity, poll_wifi_connectivity};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatteryLevelBucket {
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PowerSource {
    Ac,
    Battery {
        /// `None` means the source is known but the charge level is unavailable.
        level_bucket: Option<BatteryLevelBucket>,
    },
    Unknown,
}

/// Coarse system facts for an explicitly requested poll.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConnectivityPowerSnapshot {
    /// `None` means WiFi connection status is unknown.
    pub wifi_connected: Option<bool>,
    pub power: PowerSource,
}

impl ConnectivityPowerSnapshot {
    /// Encode the coarse facts using the crate's existing JSON representation.
    pub fn to_json(self) -> Value {
        let power = match self.power {
            PowerSource::Ac => json!({"source": "ac"}),
            PowerSource::Battery { level_bucket } => {
                let level_bucket = level_bucket.map(|bucket| match bucket {
                    BatteryLevelBucket::Low => "low",
                    BatteryLevelBucket::Medium => "medium",
                    BatteryLevelBucket::High => "high",
                });
                json!({"source": "battery", "level_bucket": level_bucket})
            }
            PowerSource::Unknown => json!({"source": "unknown"}),
        };
        json!({"wifi_connected": self.wifi_connected, "power": power})
    }
}

/// Take one snapshot when both cells are enabled. Each reading can fail independently.
pub fn poll_connectivity_power() -> ConnectivityPowerSnapshot {
    ConnectivityPowerSnapshot {
        wifi_connected: poll_wifi_connected(),
        power: poll_power(),
    }
}

/// Poll Wi-Fi alone in the existing boolean form. Call only after caller opt-in.
/// Use [`poll_wifi_connectivity`] to preserve the reason for an unknown reading.
pub fn poll_wifi_connected() -> Option<bool> {
    match poll_wifi_connectivity() {
        WifiConnectivity::Connected => Some(true),
        WifiConnectivity::NotConnected => Some(false),
        WifiConnectivity::Unknown(_) => None,
    }
}

/// Poll power alone. The Win32 call is unverified on a native Windows device.
pub fn poll_power() -> PowerSource {
    #[cfg(windows)]
    {
        coarse_power(super::windows::power_status())
    }
    #[cfg(not(windows))]
    {
        PowerSource::Unknown
    }
}

#[cfg(any(windows, test))]
fn coarse_power(
    status: Option<windows_sys::Win32::System::Power::SYSTEM_POWER_STATUS>,
) -> PowerSource {
    let Some(status) = status else {
        return PowerSource::Unknown;
    };
    let level_bucket = match status.BatteryLifePercent {
        0..=19 => Some(BatteryLevelBucket::Low),
        20..=79 => Some(BatteryLevelBucket::Medium),
        80..=100 => Some(BatteryLevelBucket::High),
        _ => None,
    };
    match (status.ACLineStatus, status.BatteryFlag) {
        (1, _) => PowerSource::Ac,
        (0, 0..=15) => PowerSource::Battery { level_bucket },
        // The flag can be unknown even when the percentage is available.
        (0, 255) if level_bucket.is_some() => PowerSource::Battery { level_bucket },
        _ => PowerSource::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Power::SYSTEM_POWER_STATUS;

    fn status(ac: u8, flag: u8, percent: u8) -> Option<SYSTEM_POWER_STATUS> {
        Some(SYSTEM_POWER_STATUS {
            ACLineStatus: ac,
            BatteryFlag: flag,
            BatteryLifePercent: percent,
            ..Default::default()
        })
    }

    #[test]
    fn battery_bucket_boundaries_strip_the_exact_percent() {
        use BatteryLevelBucket::{High, Low, Medium};
        for (percent, level_bucket) in [
            (0, Some(Low)),
            (19, Some(Low)),
            (20, Some(Medium)),
            (79, Some(Medium)),
            (80, Some(High)),
            (100, Some(High)),
            (101, None),
            (255, None),
        ] {
            assert_eq!(
                coarse_power(status(0, 0, percent)),
                PowerSource::Battery { level_bucket }
            );
        }
    }

    #[test]
    fn power_source_requires_evidence() {
        assert_eq!(coarse_power(None), PowerSource::Unknown);
        for unusable in [status(255, 1, 88), status(0, 128, 88), status(0, 255, 255)] {
            assert_eq!(coarse_power(unusable), PowerSource::Unknown);
        }
        assert_eq!(coarse_power(status(1, 255, 255)), PowerSource::Ac);
        assert_eq!(
            coarse_power(status(0, 255, 88)),
            PowerSource::Battery {
                level_bucket: Some(BatteryLevelBucket::High),
            }
        );
    }

    #[test]
    fn debug_and_json_contain_only_coarse_facts() {
        let snapshot = ConnectivityPowerSnapshot {
            wifi_connected: None,
            power: coarse_power(status(0, 0, 57)),
        };
        assert_eq!(
            format!("{snapshot:?}"),
            "ConnectivityPowerSnapshot { wifi_connected: None, power: Battery { level_bucket: Some(Medium) } }"
        );
        assert_eq!(
            snapshot.to_json(),
            json!({"wifi_connected": null, "power": {"source": "battery", "level_bucket": "medium"}})
        );
        let failed_power = ConnectivityPowerSnapshot {
            wifi_connected: Some(false),
            power: coarse_power(None),
        };
        assert_eq!(
            failed_power.to_json(),
            json!({"wifi_connected": false, "power": {"source": "unknown"}})
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_reports_both_cells_unknown() {
        assert_eq!(
            poll_connectivity_power(),
            ConnectivityPowerSnapshot {
                wifi_connected: None,
                power: PowerSource::Unknown,
            }
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a native Windows device and manual comparison with Wi-Fi and power state"]
    fn windows_connectivity_power_probe() {
        println!("Wi-Fi = {:?}", poll_wifi_connectivity());
        println!("Power = {:?}", poll_power());
    }
}
