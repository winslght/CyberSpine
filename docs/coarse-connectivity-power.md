# Coarse connectivity and power polling

`cyberspine-sensing-win::poll_connectivity_power()` reads both cells once. A
resident with only one cell enabled can call `poll_wifi_connected()` or
`poll_power()` on its own. The snapshot has no background work or persistence
and is independent of the existing sensor registry.

`wifi_connected` is an optional boolean. An empty value means unknown. The
Windows adapter enables `Win32_NetworkManagement_WiFi` and reads association
state using Native Wi-Fi interface enumeration. It returns unknown on API
failure, indeterminate state or an unsupported platform. See the
[Windows sensing contract](windows-sensing.md#on-demand-wi-fi-snapshot). The snapshot and its JSON representation carry no SSID, BSSID,
interface name, or IP address. [Microsoft WLAN API documentation](https://learn.microsoft.com/en-us/windows/win32/api/wlanapi/nf-wlanapi-wlanenuminterfaces)

The Windows power poll shares the existing `GetSystemPowerStatus` adapter.
AC online gives `Ac`. AC offline with evidence of a battery gives `Battery`.
Valid battery levels use `Low` (0–19%), `Medium` (20–79%), or `High` (80–100%).
A known battery source can have an unknown level. A failed call or an unknown
source gives `Unknown`, as does polling on a non-Windows platform. Exact
percentages and remaining time stay out of the coarse snapshot. [Microsoft system power status documentation](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-system_power_status)

The native Windows power call still requires device verification. On an
unlocked Windows laptop, run this once while plugged in and once after
unplugging. Compare the power source and bucket with Windows Settings. With
consent, also repeat while Wi-Fi is associated and disconnected. Confirm
`true` and `false` respectively when Windows reports a definite state.

```powershell
cargo test -p cyberspine-sensing-win --lib windows_connectivity_power_probe -- --ignored --nocapture
```
