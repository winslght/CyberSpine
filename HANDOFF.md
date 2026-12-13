# Task 060 handoff

Unix `--agent --ipc` attaches `ResidentAskHandler` to the authenticated UI
endpoint. It uses a started `ResidentController`, the existing split-lock
Ask flow and `FakeAskProvider`. The existing MCP reads and legacy MCP mode
continue to use their configured ledger and sensor allowlist. The listener
remains sequential. Ask's provider wait uses the requested budget, capped
at 30 seconds, with frame I/O and resident audit work outside that bound.

The implementation stays within the app composition scope. Ask owns an
in-memory, hash-chained ledger with payload-free outcome rows. It has no
registered sources, so a context request yields an empty snapshot. The
existing store and allowlist are used for MCP reads. The transport audit
persists, and the Ask outcome ledger lasts for the process lifetime and
has no rotation. No dependencies were added.

## Linux checks

- The serve composition ran over real bidirectional anonymous Unix
  pipes. UI Ask returned the fake answer, and Ask with valid MCP
  authentication closed the exchange without reaching the handler.
- A barrier provider held an Ask while the test paused the controller,
  cycled the test session through lock/unlock, or rotated its taint. Each
  case withheld the answer. The test verifies the Ask audit chain and null
  details.
- A tainted query requesting context was denied. Its only resident audit
  row was the outcome, which confirms the snapshot was skipped.
- A separate test launches the CLI and checks UI and MCP requests over
  its named sockets and inspects the persisted transport audit. The
  sandbox rejects Unix socket `bind` with `EPERM`, which also blocks the
  existing Unix listener tests. The pipe fixture is enabled by the
  app's dev dependency and leaves production endpoint admission intact.
- `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `--ask-demo` and `--diagnose` passed. `cargo test --workspace` reached
  the app's named-socket tests and failed at listener setup for both the
  new Ask test and the existing MCP test.
- A follow-up workspace run passed 510 tests after skipping the named
  Unix-socket tests and excluding the ACP crate. ACP unit and integration
  tests passed in the unfiltered run. Its custom stdio harness takes positional
  arguments, so the libtest filters could not be passed to it.

## Boundaries

The Unix CLI uses a synthetic unlocked session. OS lock tracking, live
pause and taint controls, stored Ask context, persistent Ask outcome
logging, a GPUI Ask surface and a real model adapter are outside this
implementation. Windows CLI wiring, compilation and real named-pipe
runtime were unverified.

Model `gpt-6.2-sol` as specified by the task. The runtime reasoning effort
was not exposed to the assistant.

The workspace `.git` is read-only. The commit was made on top of
`1bef3610e744eab44c14f336dfd090292cdff22a` in a writable local clone and
exported to `target/task060.bundle`.
