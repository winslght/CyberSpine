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

## Unverified Windows host work

Build and run GPUI on an interactive Windows desktop. Verify IME composition,
keyboard and screen reader navigation, activation and focus loss, high
contrast and theme changes, reduced motion, per-monitor DPI scaling, Mica
and opaque fallback, tray open/close and restore, lock and reconnect races,
and idle and refresh performance. Test authenticated agent binding and
expiry races before connecting any live decision control.
