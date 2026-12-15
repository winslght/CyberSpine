# Portable UI shell

> Portable Rust view-model and GPUI design notes. For the current Windows activity and judgment pages, see the [WinUI client](winui3-client.md). The existing GPUI review client still serves the [Windows approval trial](../HANDOFF.md).

`cyberspine_ui::shell::Shell` is an in-memory reducer for one resident
session. It has no transport, storage, background tasks or clock source.
Create a new instance on disconnect, read failure or sequence reset. Before
the first snapshot, `view` returns `None`. Show an unknown/disconnected
state and discard previous controls.

Supply complete snapshots with strictly increasing sequence numbers.
Older or repeated numbers leave all state untouched. The host supplies
monotonic times for every call and must account for delivery latency in
review durations. Refresh the view on a timer and before handling input.
Within a continuous presentation, later snapshots can shorten a deadline.
Omission ends that presentation. Reintroducing the proposal after omission
starts a new, unfocused presentation. The agent must validate current
eligibility independently.

Running, paused and quiet preserve review access. Lock hides cards and
clears focus. Sensing and audit availability remain distinct, including
temporary outages. Either outage marks health degraded. An empty unavailable
audit feed cannot establish that nothing happened.

## Rendering and input

Call `Shell::apply_with_status` with the snapshot, optional wake explanation
and optional pending-escalation count. Pass a stable wake-gate code and a
pre-reviewed, payload-free line. Display `ShellView::wake_line` and
`ShellView::pending_escalations_line` in the status area. The shell bounds the
wake line to 120 UTF-8 bytes and uses a fixed fallback for missing, unknown,
blank or unusable explanations. A missing escalation count displays as unknown.
Reported counts display as 0, 1, 2–5 or 6+.

Use only the [existing review projection](ui-confirmation-model.md) for
cards. Use fixed localized labels for audit categories. Pass only audit ID,
timestamp and action label. Unknown labels become Other. The 32 highest
distinct audit IDs appear newest first, regardless of wall-clock changes.
The last row for a duplicate ID wins. A new snapshot replaces the timeline.

## Latest closed-loop episode

When journal data is available, select the latest row in creation order
with `journal.rows().next_back()` and pass it to
`cyberspine_ui::shell::episode::journal_episode_lines`. Render the resulting
lines in the status area with the same snapshot sequence as the rest of
the status. An empty journal displays “No episode recorded”. The heading
uses the journal's completeness. The eight stage lines use fixed labels
and include the recorded Unix minute only when there is an observation.
An absent execution stage displays “Not recorded”. A bare execution
observation identifies the missing receipt. A recorded limb outcome
displays “Completed”, “Failed”, “Unknown” or “Not run” independently of the
journal result. The projection carries no identifiers or payloads.

The existing shell snapshot accepts `LatestEpisode` through
`Shell::apply_with_episode`. A newer snapshot without episode data clears
the previous episode. Before the first snapshot, the preview shows “No
data (not connected)”. Use “Loop not run yet” only when the source can
affirm that the loop has yet to run.

The standalone GPUI preview starts disconnected. Live resident episode
delivery is pending.

## Keyboard and review controls

Start focus on status. Follow `focus_order` for Tab and reverse it for
Shift+Tab. Cards sort by proposal ID and offer dismiss, deny and then
approve once enabled. Report exact control focus with `set_focus` and
report Status on window focus loss. Unavailable controls fall back to Status.

Route Enter and Space through `shortcut`. They activate only a focused
Dismiss or Deny control. Ctrl+Enter requests approval after one second of
continuous focus on the same card. Escape dismisses the focused review.
Route a review window close through `close_review` using the window's
review identity, including after focus loss. Ignore repeats and IME
composition. Explicit button actions call `decide` with a fresh time.
A returned intent retires the local card. Only the resident agent can authorize, apply
cooldown, execute or write audit history. No live decision path is wired.

When `reduced_motion` is true, skip transitions and animation. Preserve focus,
feedback and countdown updates regardless of motion preferences.

## Read-only timeline pages

Use `cyberspine_ui::shell::timeline::page` for chronological display.
The shell still chooses its audit window by ID as described above. Build a
fixed event slice from that window with `Event::audit` and from timestamped
sensing status with `Event::sensing`. The latter accepts the availability
from `Health::sensing`. Keep the audit feed's availability visible separately.
Only supply proposal, confirmation and action categories for explicit events
of those kinds. A review alone implies no decision or execution.

Supply the source privacy classification separately since `TimelineEntry`
does not carry it. Use Restricted when unknown. Only pass pre-reviewed
display labels in `redacted_summary`. Filtering controls, line separators
and directional overrides and limiting labels to 120 Unicode scalar values
cannot redact arbitrary prose. Never supply raw details. An optional numeric
correlation ID must come from trusted metadata. Sensitive and restricted
events keep only age, category, severity, a quiet flag and a Hidden marker.
They carry neither text nor correlation ID. Set `resident` only from
contemporaneous status. Group as quiet only for explicit Quiet observations.

Call `page(&events, now_ms, None, limit)` and pass the returned `next` as
the cursor until it is absent. Keep the slice, order and Unix millisecond
reference time fixed across pages. Restart on snapshot replacement. Each
page scans the slice with bounded scratch space and returns 1–32 rows when
available. Newest timestamps come first with input order breaking ties.
Render elapsed whole minutes or Future for clock skew. No exact timestamp
is included in a row.

## Portable Ask

Bind the Ask surface to `cyberspine_ui::ask::AskState`. The host supplies
a public, never-reissued client process incarnation and calls `connect`
when a connection is ready or an authoritative resident epoch change
is detected. Connection generations are unique within the client process.
A request ID includes that connection and its per-connection sequence.
Keep the full local ID with each dispatch and completion. The transport
owns any mapping to backend request IDs.

Use `compose` to start or edit a draft. Context starts off for each new
draft. `submit` returns a send intent with the exact query, context
choice and deadline budget. Report connection loss or send failure
with the connection ID from the dispatch. A loss retires pending work
as Unavailable, and a new epoch retires it as Stale. Old connection loss
events and replies cannot affect the current request.

Use one monotonic millisecond source. Read the countdown with
`remaining_ms` and call `expire` when the local deadline is reached.
Cancellation, local expiry, connection loss and epoch replacement retire
pending work immediately and return at most one cancel intent for the
original dispatch. Apply that intent to its original connection before
sending more work. The transport should abort a queued send or retire
the in-flight dispatch, and may discard the intent if the dispatch has
already closed. Backend work may continue until its own deadline.
A matching terminal reply received at or after the local deadline closes
the request as a local timeout and never reaches the display. Discarded
replies increment a counter.

Render answer text and context counters only from `AskPhase::Answered`.
The model refuses blank answers, answers over 8192 UTF-8 bytes, and answers
with control (other than newline/tab formatting) or directional-formatting
characters. A refused matching reply completes its dispatch. The
`AskPhase::InvalidAnswer` phase carries the original draft and context
choice so the user can edit or retry with a fresh request ID. Other
outcomes use fixed local labels. The send and cancel intents are a
portable host boundary. Live IPC and GPUI wiring are still pending.

## Unverified Windows host work

Build and run GPUI on an interactive Windows desktop. Verify IME composition,
keyboard and screen reader navigation, activation and focus loss, high
contrast and theme changes, reduced motion, per-monitor DPI scaling, Mica
and opaque fallback, tray open/close and restore, lock and reconnect races,
and idle and refresh performance. Test authenticated agent binding and
expiry races before connecting any live decision control.
