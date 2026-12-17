# Closed-loop episode journal

`cyberspine_journal::episode::EpisodeJournal` keeps the latest 128 episodes in
memory. The caller starts an episode and uses the returned handle to record each
stage it observes. Starting another episode at capacity evicts the oldest by
creation order, including incomplete episodes. Updates to evicted or foreign
handles fail.

Each episode projects to one row in this order.

`sensed → wake_decision → brief_sent → plan_received → action_proposed → approval → executed → result`

Each observed cell contains a fixed code and a whole Unix minute, rounded down
from the supplied Unix milliseconds. The handle and exact timestamp are absent
from the projection. The API has no fields for titles, paths, SSIDs or
prompt and plan text.

Unobserved cells show `Unknown`. A reported result leaves earlier gaps intact.
Late observations can fill those gaps. An identical repeat is accepted, and a
conflicting observation for the same stage is rejected.

Call `record_limb_receipt(id, bucket, outcome)` with the closed outcome from a
receipt the caller validated and associated with that episode. The journal
accepts `Completed`, `Failed`, `Unknown`, and `NotRun`. Use `NotRun` for an
explicit decision to skip the limb. The journal rejects `NotRun` when an
execution observation already exists, and vice versa. It stores only the
outcome and observation minute. The receipt takes precedence in the
`executed` cell and leaves the separate `result` cell alone.

`Complete` means all eight cells have evidence and the limb has a known
disposition. A missing receipt keeps the row `Incomplete`, even when an
execution or success was recorded. A receipt reporting `Unknown` appears
with its minute and also keeps the row `Incomplete`. `Failed` and `NotRun`
count as known dispositions. The row reports evidence only and grants no
approval or execution authority.

The timeline is lost when its journal is dropped. The dispatch journal's
on-disk format remains independent. The [single-pass CLI probe](app-composition.md#single-shot-coarse-escalation-check)
uses this projection and formatter in memory. WinUI's workspace receipts
come from the resident's separate durable receipt store.
