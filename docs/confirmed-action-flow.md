# Confirmed workspace action (offline test)

> This page documents the offline fixture. The Windows resident has an interactive approval and receipt path. Use the [PC checklist](windows-pc-acceptance.md#批准后执行一次并留下回执仍未真机验收) to observe Explorer and read back the receipt on the candidate build.

Run `cargo test --offline -p cyberspine-actions --test confirmed_flow`.
The integration target includes the portable UI and executor sources by
path to keep Cargo dependencies unchanged. Their unit tests also run here.

A simulated resident proposes a registered pair under policy and holds the
challenge and exact snapshot. The UI sees a low-risk workspace summary and
the original deadline. Injected focus and input drive the decision. Only
approval yields a grant. The executor consumes it before a fake opener checks
the committed row through a separate connection and counts the call.

Rejection, dismissal, expiry during review or before dispatch, and a changed
target digest produce zero calls. A second handle recovered before consumption
fails after reopening the ledger. A mismatch leaves the original grant subject
to its deadline and policy. The test checks the durable approval history and
the separate in-memory attempt records for payload leakage. Digests remain
linkable. A crash after consumption can lose the attempt or its result.

This uses temporary directories and SQLite. Input, identities and opening are
fake. The summary cannot distinguish workspaces or authenticate a human.
A same-user limb may spoof input or interfere with user-writable state.
There is no resident wiring, native UI, launch or durable result write-back.
Windows focus, containment and identity checks remain unverified.
