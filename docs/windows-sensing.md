# Windows sensing spike

This page covers the low-level sampler and the Wi-Fi adapter. The desktop
resident also hosts opt-in foreground usage and window-title controls through
the [perception plugin](plugin-spec.md). The built-in sampler below has no
title field. See the [Windows PC checklist](windows-pc-acceptance.md) for
recording and permission validation.

## Binding decision

Use [Microsoft windows-rs](https://github.com/microsoft/windows-rs) via
`windows-sys = "=0.61.2"` (MIT OR Apache-2.0), the upstream-maintained
generated Win32 bindings already in the lockfile and local cache. Only the
Windows adapter needs them. The higher-level `windows` projection would
provide more wrappers but requires additional packages unavailable offline.
Keep the small unsafe boundary private and check signatures on upgrades.

Non-Windows unit tests reuse the same pinned bindings as a development
dependency. This checks the adapter against the generated types on every
test build without hand-maintained mock signatures. Keep the two feature
lists in sync. The anonymous constant checks the sampler signature without
invoking it. The [Windows checklist](windows-compile.md) covers the separate
native build and link steps.

## Contract

The intended caller is the resident agent in an interactive Windows 10/11
user session. This spike starts no agent, timers, hooks, background workers,
or persistence. Use one single-threaded `WindowsSensors::default()` instance.
Inspect `descriptors()`, then call `set_enabled(id, true)` for each authorized
sensor, including the session check. All six start off. Poll with
`collect_all(now_ms)` about once per second while awake, using distinct
Unix milliseconds per batch. Each enabled sensor returns one core fact.
Source is the ID below, kind is the ID without `win.`, and ID combines source
and timestamp. Validity is five seconds. No dedupe key contains app data.

| Sensor ID | Exact observed payload | Privacy | Source and limits |
|---|---|---|---|
| win.session_lock | locked (bool) | Internal | WTSQuerySessionInformationW, local current session, WTSSessionInfoEx level 1. Accept only WTSActive with known [lock flags](https://learn.microsoft.com/en-us/windows/win32/api/wtsapi32/ns-wtsapi32-wtsinfoex_level1_w). Windows 7's reversed flags are unsupported. |
| win.foreground_app | app (string) | Sensitive | GetForegroundWindow, GetWindowThreadProcessId, OpenProcess and [QueryFullProcessImageNameW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-queryfullprocessimagenamew). Only an executable basename ending in .exe. Hosted apps may share a host identity. |
| win.idle_time | idle_ms (integer) | Internal | [GetLastInputInfo](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getlastinputinfo) and GetTickCount, session elapsed milliseconds modulo 2³². Reject deltas above half a cycle. Tick anomalies and multi-wrap gaps remain ambiguous. |
| win.power | ac_online (bool or null), battery_present (bool or null), battery_percent (0–100 or null) | Internal | GetSystemPowerStatus, [status fields](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-system_power_status). Unknown fields are null. Explicit no-battery suppresses charge. |
| win.cpu_load | cpu_percent (integer 0–100) | Internal | [GetSystemTimes](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-getsystemtimes) deltas. Kernel includes idle. Divide kernel + user − idle by kernel + user and truncate percent. On machines above 64 logical processors coverage can be limited to the calling thread's primary group. |
| win.memory_load | memory_percent (integer 0–100) | Internal | [GlobalMemoryStatusEx](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-globalmemorystatusex), dwMemoryLoad only. |

No elevation, service, debug privilege, cross-session lookup, or process
enumeration. WTS requires session query access. Foreground requests only
PROCESS_QUERY_LIMITED_INFORMATION. PID and the image path are transient
inputs. Decode just the basename, close the process handle and discard
the buffer. WTS also returns unrelated fields including user and domain.
Read only level, connection state and lock flags, then free the buffer.
Never collect window titles, typed content, keystrokes, clipboard contents,
mouse coordinates, screen pixels, notification bodies, credentials or raw
private communications. Never log raw errors, buffers or facts. Executable
names may themselves be identifying, so core excludes them from context.

## Lifecycle and failure

- Check lock first on every batch. Locked, disconnected, unknown or disabled
  lock state blocks every other OS sampler and clears CPU history. Keep
  polling only the enabled session check until a fresh unlock. Polling can
  miss brief transitions or a lock during a batch. No atomic snapshot.
- Stop polling on suspend and call `reset()` at suspend/resume. Recheck lock
  before resuming. CPU needs two valid samples at most five seconds apart.
  Sleep can affect elapsed idle time. Do not interpret it as user intent.
- Disable with `set_enabled(id, false)` before the next poll. Disabled sensors
  make no calls and emit no facts. Disabling CPU or lock clears the baseline.
  Dropping the instance stops all work. Only registry health, gate state and
  one CPU baseline persist in memory. Caller owns returned facts and should
  discard stale state on disable or expiry.
- Inspect `health()` after polling. Only observed values refresh last success.
  A missing foreground window, focus change during lookup, access denial,
  invalid data, all-unknown power status, CPU warm-up, blocked poll or API
  failure yields temporarily_unavailable with an empty object. Retry next
  poll. No error strings are retained. Non-Windows enabled sensors always
  return unavailable with an empty object. Missing input never implies zero,
  unlocked, or user inactivity.

## On-demand Wi-Fi snapshot

Call `poll_wifi_connectivity() -> WifiConnectivity` after the caller grants
Wi-Fi permission. One enabled interface in the connected state yields
`Connected`. A successful empty list or a list of explicitly disconnected
interfaces yields `NotConnected`. Any other state without a connected
interface yields `Unknown(IndeterminateState)`. A failure to open the WLAN
client or obtain the interface list yields `Unknown(ApiFailure)`. Non-Windows builds return
`Unknown(Unsupported)`. The existing `poll_wifi_connected()` maps these
outcomes to `Some(true)`, `Some(false)`, and `None` respectively.

The poll enables `Win32_NetworkManagement_WiFi` on the existing `windows-sys`
dependency. It opens a client handle, reads only `isState` from
[WlanEnumInterfaces](https://learn.microsoft.com/windows/win32/api/wlanapi/nf-wlanapi-wlanenuminterfaces),
frees the interface list, and closes the handle. Interface identifiers and
descriptions are ignored. The poll performs no scans or connection-attribute
queries and reads no SSID, BSSID, IP, MAC, signal strength, profile names, or
network payload. The snapshot covers Wi-Fi association only. Ethernet, VPN,
and Internet reachability are outside its scope.

Windows compilation, linkage, and runtime for the Wi-Fi poll are unverified.
On a Windows test device, run
`cargo test -p cyberspine-sensing-win windows_connectivity_power_probe -- --ignored --nocapture`
with consent. Compare the result while connected, manually disconnected, and
with the adapter disabled or WLAN service unavailable. Include a check with
Windows location consent off and record only the coarse outcome.

## Evidence and next real-PC run

Linux x86_64, rustc 1.100.1 (20ddd0171 2026-11-25). Only
`x86_64-unknown-linux-gnu` was installed. `rustup target add x86_64-pc-windows-msvc`
hit a read-only download cache (os error 30). With writable temporary
RUSTUP_HOME, resolving static.rust-lang.org failed while fetching
`rust-std-1.100.1-x86_64-pc-windows-msvc.tar.xz`.
`cargo check -p cyberspine-sensing-win --target x86_64-pc-windows-msvc`
failed in serde_core with E0463 (missing std). Windows compilation, linkage,
runtime and performance remain unverified.

As a signature check only, a temporary Linux copy made windows-sys
unconditional and ran `cargo rustc -p cyberspine-sensing-win --lib --
--cfg windows -Aexplicit_builtin_cfgs_in_flags -Dwarnings`. The host build
passed. This forces the adapter branch with Linux dependencies and ABI.

1. On a standard-user Windows PC, install the MSVC target, rerun the check
   above and run `cargo test -p cyberspine-sensing-win`. Run
   `cargo test -p cyberspine-sensing-win interactive_smoke -- --ignored`
   with an accessible foreground application in an unlocked interactive
   test session with consent and synthetic app names. Inspect facts locally
   in a debugger without saving payloads.
2. Switch between known apps, elevated windows and rapid focus changes.
   Confirm basename-only facts, no focus theft, no title/path in output or
   health, no dependence on scaling, multiple displays or theme changes.
3. Verify idle growth and reset with input. Lock/unlock, disconnect/reconnect,
   switch users, suspend/resume and deny WTS access. Trace call counts to
   check suppression and CPU warm-up. Check each toggle independently.
4. Plug/unplug AC, compare with Windows battery readings and a battery-free
   desktop. Compare sustained CPU and memory trends with Task Manager.
5. Measure idle CPU, wakeups, handle count and memory over an hour, including
   locked and all-disabled intervals. Record OS build, hardware, discrepancies
   and failures before selecting a production cadence.
