# CyberSpine status

Run `CyberSpineResident --status` for one line with the app version, platform,
resident connection, wake explanation, and pending escalations. With no
endpoint selected, the resident is shown as “not connected.” On Windows,
check the live resident connection and observed activity in the
[WinUI client](winui3-client.md) or GPUI. The CLI probe below uses Unix sockets.

On Unix, run `CyberSpineResident --status --ipc DIR` with the directory used by
`CyberSpineResident --agent --ipc DIR`. The command uses the existing UI probe.
Only a successful reply shows “connected.” If the resident has stopped or
the probe fails, the line shows “not connected.”

The probe confirms connectivity only. The wake explanation uses the fixed
“Wake decision reason unavailable.” fallback, and pending escalations stay
unknown. The command requests no sensor data and calls no model.
