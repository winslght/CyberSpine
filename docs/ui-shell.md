# Portable UI shell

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

Use only the [existing review projection](ui-confirmation-model.md) for
cards. Use fixed localized labels for audit categories. Pass only audit ID,
timestamp and action label. Unknown labels become Other. The 32 highest
distinct audit IDs appear newest first, regardless of wall-clock changes.
The last row for a duplicate ID wins. A new snapshot replaces the timeline.

Start focus on status. Follow `focus_order` for Tab and reverse it for
Shift+Tab. Cards sort by proposal ID and offer dismiss, deny and then
approve once enabled. Report the full identity to `focus` while inside
a card and `None` when leaving it or losing window focus. Reconcile focus
by identity after updates. Return to status if the focused card disappears.

Map `SHORTCUTS` only inside the focused card. Ctrl+Enter requests approval,
Escape dismisses and activating the focused deny control requests denial.
Ignore repeats and IME composition. Never bind plain Enter to approval.
Buttons and shortcuts both call `decide` with a fresh time. A returned
intent retires the local card. Only the resident agent can authorize, apply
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

Bind the Ask surface to `cyberspine_ui::ask::AskState`. Use `compose` to
start or edit a draft. Context starts off for each new draft. `submit`
returns the exact query, context choice and deadline budget for dispatch
and moves the model into `Submitting`. Supply nonzero, increasing request
IDs and associate each completion with the ID from its submission. Keep
IDs unique across model replacement if old callbacks can reach the new
model.

Use one monotonic millisecond source. Read the countdown with
`remaining_ms` and call `expire` on timer updates and before handling
input or completions. `receive_reply` also checks the deadline, so a reply
at or after it cannot reach the display even if the timer runs late.
Cancellation and local timeout stop waiting for the answer. The resident
may still finish, and discarded replies increment a counter.

Render answer text and context counters only from `AskPhase::Answered`.
The model refuses blank answers, answers over 8192 UTF-8 bytes, and answers
with control (other than newline/tab formatting) or directional-formatting
characters. A refused matching answer is terminal (`AskPhase::InvalidAnswer`
with a fixed label): the server sends one reply per request, so the model
must not stay in `Submitting` waiting for a second reply. Other outcomes use
fixed local labels.

## Unverified Windows host work

Build and run GPUI on an interactive Windows desktop. Verify IME composition,
keyboard and screen reader navigation, activation and focus loss, high
contrast and theme changes, reduced motion, per-monitor DPI scaling, Mica
and opaque fallback, tray open/close and restore, lock and reconnect races,
and idle and refresh performance. Test authenticated agent binding and
expiry races before connecting any live decision control.
