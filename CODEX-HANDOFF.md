# Resident agent core

The new `cyberspine-agent` crate owns a sensing registry, a SQLite store and
an advisory cognition loop. Construct `Agent::new` with an open store and a
cooldown, register each trusted sensor with its current consent setting, then
use `poll` or `admit`. The owner calls `tick` with authorized local providers.
Only the in-process read handle implements the MCP provider contract.

## Data and privacy

- Startup verifies the audit chain and applies default retention. Registration
  and consent come from the caller on every start. Until registration, stored
  heads are invisible. Disabling stops polls and push admission, clears live
  references and resets in-memory cognition, including its cooldown.
- This slice accepts expiring facts with flat JSON objects and declared fields.
  Adapters must supply safe IDs, values and accurate labels. Restricted facts
  are rejected. Sensitive facts can stay in local history. Only Public and
  Internal heads contribute to either read or cognition. Local dedupe keys
  are removed before disclosure.
- Each new event and its audit write commit together. Each MCP read requires
  a successful payload-free audit write. A fresh gate per snapshot keeps
  repeated reads stable. The earliest included expiry bounds snapshot life.
  Missing eligible data reports temporary unavailability for enabled sensors.
- No new external packages or schema changes. The tests reuse workspace
  rusqlite to inspect audit rows and simulate audit write failure.

## Verification and limits

All 62 workspace tests passed on Linux. Formatting, Clippy and the CLI smoke check passed.

Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`
and `cargo test --workspace`. Agent tests use synthetic readings, a local
cognition stub, real SQLite including file reopen, and the MCP provider trait.
They cover replay, privacy, disable, poll failure, expiry, audit integrity
and rollback. The app test launches the binary and checks its smoke result.

`cargo run -- --agent` runs a single empty in-memory poll, reads both views,
verifies two audit records and exits. The stdio process remains disconnected.
Authenticated IPC, durable consent configuration, scheduled retention, session
and tray lifecycle, live Windows sensing and real model providers are outside
this slice. Validation is Linux-only.
