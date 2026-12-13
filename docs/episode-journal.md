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

Unobserved cells show `Unknown`, and any unknown cell makes the row
`Incomplete`. A reported result leaves earlier gaps intact. Late observations
can fill those gaps. An identical repeat is accepted, and a conflicting
observation for the same stage is rejected. `Complete` means all eight cells
have evidence. The row reports evidence only and grants no approval or
execution authority.

The timeline is lost when its journal is dropped. The dispatch journal's
on-disk format remains independent. This task supplies the Rust projection and
one-line formatter for future resident and UI integration.
