# Task 099 handoff

- Commit `task-099` · `Show the latest closed-loop episode in the UI shell`
  (parent `0861858`). Resolve its hash with
  `git show -s --format=%H task-099` in the delivery clone.
- Requested model and effort · `gpt-6.2-sol` · medium.
- User-visible gain · The shell can show the latest episode from sensing
  through journal result using fixed labels. A partial record leaves missing
  stages unknown. The disconnected preview shows “No data (not connected)”.
  “Loop not run yet” requires an explicit report from the source.
- Evidence · `cargo test -p cyberspine-ui` passed 65 unit tests and 8 doctests
  offline on Linux. Tests cover disconnected and connected empty states,
  complete and incomplete episodes, and stale snapshot handling. The shared
  Cargo target was read-only, so the run used a temporary target directory.
  Formatting and whitespace checks passed.
- Unverified · Windows GPUI runtime. Live resident episode delivery is pending.
  The UI mirrors the public task 092 projection within the dependency
  restriction.
- Delivery · The original checkout's Git metadata is read-only. The batched
  commit was made in a writable local clone and exported as a Git bundle.
