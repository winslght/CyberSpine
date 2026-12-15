# Portable confirmation model

> This document describes the portable fixture model. The current GPUI approval and receipt workflow has its own [Windows acceptance steps](../tools/gate2-acceptance/README.md).

`cyberspine_ui::confirmation::ConfirmationModel` describes one presentation of
one pending action. The GPUI fixture preview uses it through the shell
and review projection. An `Approved` outcome records local UI intent only.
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

## Read-only registry projection

The trusted controller keeps the challenge and calls
`ApprovalBook::workspace_review(&challenge, now_ms)` on the in-memory book.
Pass the resulting `cyberspine_core::review::WorkspaceReview` to
`confirmation::review::ReviewModel::project` with a matching monotonic time
and current focus. Use one model per review. Read a fresh snapshot at each
refresh and focus change, including the first frame after reopening. Discard
the card on any read error or identity mismatch. The projection has no
subscription and cannot detect a decision made after the last read.

Show the full proposal ID and canonical SHA-256 alongside the requester
(`local_mind`, `mcp` or `top_brain`) and the designated reviewer (`ui`).
The hash identifies the proposal. It conveys no approval authority. The
registry checks the private challenge binding even for closed proposals.
Only typed metadata crosses this boundary. Workspace and opener IDs have no
disclosure classification, so both are omitted unconditionally.

Only `ReviewState::Pending` carries controls. Its low-risk registered
workspace summary uses the focus delay below. The countdown can shorten
but never extend during a presentation. A deadline read can show expiry
before the agent records it. Reads neither advance time in the ledger nor
drain events. Approved, rejected (explicit denial), dismissed, expired and
consumed reviews show an outcome without controls. A policy refusal before
admission creates no review. Approval can later show consumption or expiry.
Neither a stale pending refresh nor a replayed grant reopens a closed review.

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
same-user spoofing. Validate the live surface independently for focus,
activation, accessibility, DPI, theme, performance and spoofing resistance.
Check the trusted agent binding and test focus changes, queued input, overlays,
disconnects and deadline races on an interactive Windows desktop.
