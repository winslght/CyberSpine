# Portable confirmation model

`cyberspine_ui::confirmation::ConfirmationModel` describes one presentation of
one pending action. It has no connection to the GPUI preview or the older
`Confirmation` review card. An `Approved` outcome records local UI intent only.
The resident agent retains responsibility for session authentication, exact
proposal and parameter binding, policy, expiry, execution and audit.

## Display contract

Supply an already classified `Summary`. This base supports opening a registered
workspace. The action and target are closed enums, and risk uses the core
`RiskLevel`. If a request cannot be classified, do not present it. Use fixed
labels for these values. There is no field for a payload, identifier, title,
path or free-form label. Two workspaces can look identical, so this view alone
cannot establish informed consent for a particular target.

Call `present` when the surface becomes visible. Supply an absolute deadline
and dispatch times from the same monotonic clock. Never restart the proposal
lifetime when presenting. `view(now)` returns the summary, positive remaining
duration and approval availability while presented. Round up when displaying
whole seconds. Refresh on a timer and discard stale views. There is no
background timer in the model.

## Input and outcomes

The surface starts unfocused. Report focus gain and loss explicitly. Approval
requires one full second of continuous focus after presentation. Losing focus
resets the delay. An early attempt is consumed and never queued. This delay
is a provisional UI choice pending desktop testing.

| Intent | Control event | Keyboard event |
| --- | --- | --- |
| Approve | `Approve(ActivateApproveButton)` | `Approve(KeyboardCtrlEnter)` |
| Reject | `Reject` | `KeyboardReject` (activate the focused Reject control) |
| Dismiss | `Dismiss` | `KeyboardEscape` |

A future host should start with neutral focus, ignore repeats and held keys,
and require a fresh deliberate activation. Plain Enter must never implicitly
approve. Reject and dismiss need no delay. Dismiss on close or disconnect.
Only explicit rejection represents refusal for the agent's scoped cooldown.

Pass a fresh dispatch time to `handle`, even when the last frame showed
approval enabled. At or after the deadline, expiry wins over every input.
A backwards clock sample during review dismisses the surface. The first
transition from `Presented` to `Approved`, `Rejected`, `Dismissed` or `Expired`
is final. All later calls return the same state and no view. Consume the
outcome once and retire the instance.

## Validation boundary

Portable tests exercise injected times and semantic events. A caller can
construct a gesture in code. The type cannot prove human input or prevent
same-user spoofing. A real GPUI/native confirmation surface, Windows focus
and activation behavior, accessibility, DPI, themes, performance and resistance
to spoofing remain unverified. Before enabling any live decision, validate
the trusted agent binding and test focus changes, queued input, overlays,
disconnects and deadline races on an interactive Windows desktop.
