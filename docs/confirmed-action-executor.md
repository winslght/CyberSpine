# Confirmed workspace executor

> This page covers the executor contracts and original adapter evaluation. The live desktop path is wired in the [resident workspace review](../crates/cyberspine-app/src/desktop_resident/workspace_review.rs). Use the [Windows PC checklist](windows-pc-acceptance.md#批准后执行一次并留下回执仍未真机验收) for end-to-end checks.

## Offline dependency review

Both internal dependencies inherit the [workspace license](../Cargo.toml). The v1
cyberspine-actions book owns authorization and replay protection. A separate
token ledger would split that authority. cyberspine-policy provides the
current Policy, action constant and existing SHA-256 helper. Reusing it avoids
a direct crypto dependency. Filesystem checks and test fixtures use std.
No new external packages.

## Flow and trust boundary

The portable executor runs the confirmed-action flow for the trusted resident.
An injected `Opener` is trusted code with access to the resolved path. Never
accept one from a bridge.

1. Before proposing, the resident constructs one immutable Executor per
   registered (workspace ID, opener ID) pair from its own absolute directory,
   allowed roots and opener. Keep this mapping unique and stable for the
   lifetime of all grants, including across ledger recovery. Never take a
   path, root or executable from the proposal source.
2. Use the [v1 confirmation flow](actions-approval.md). Supply the displayed
   ActionProposal, opaque Approval by value, original ApprovalBook, current
   policy and trusted nondecreasing milliseconds to execute.
3. Refuse a different pair before touching the book. Otherwise call
   ApprovalBook::consume once. It checks the exact snapshot, binding, live
   state, exclusive deadline, registration and policy. Expiry, replay,
   mismatch, rollback and storage errors all fail closed. A pre-consumption
   refusal can leave a live ledger grant subject to v1 recovery rules.
4. Only after commit, resolve and confine the directory again. Call the
   opener at most once with the canonical path. Refusal, opener failure or
   crash after consumption requires fresh approval. No automatic retries.
5. Each normal execute return queues one record for drain_audit, including
   early refusals. Registration is configuration, outside this attempt log.
   The three fields are open_workspace, the typed result and the attempted
   pair's v1 scope digest (SHA-256 of `workspace/v1\0<workspace>\0<opener>`
   using NUL separators). No path, IDs, nonce or diagnostic strings. Digests
   can be guessed and linked. Keep records private and drain promptly.
   The queue is volatile and separate from the book's consumption audit.
   Process loss or a panicking adapter can lose a result.

## Execution receipt and undo intent

`execute_with_receipt` returns the result and a fixed-size receipt from one
confirmed executor attempt. It records the action code, the supplied attempt
time rounded down to a minute bucket, an outcome code and reversibility. The
receipt carries no target identifier, digest, path, title, command text or
approval. `DispatchAccepted` records the configured opener's return value.
`NotReversible` covers accepted workspace opens and refusals before dispatch.
`Unknown` covers dispatch failures, where side effects may be uncertain.

`UndoIntent::from_receipt` requires both an accepted outcome and an executor-
established undo kind. The current executor defines zero undo kinds, so all
current receipts return `None`. Any future intent is proposal input. The
resident must resolve the exact parameters, apply current policy, assign an
expiry and obtain fresh user confirmation. An intent carries no authority to
dispatch or reuse the original approval.

## Directory checks and v2 integration

Registration canonicalizes all existing absolute directories with
std::fs::canonicalize, saving the resolved roots and target. At execution,
resolve the original target again. Require a directory equal to or below
at least one saved root by Path component comparison, and equal to the
original resolved target. Empty roots deny all. Missing, inaccessible,
relative and non-directory inputs fail closed. A symlink or junction
resolving outside all roots fails, as does redirection to a different
in-root path. A trusted root alias registers its resolved destination.
No string prefix matching or manual case folding.

These checks depend on the platform resolver. They cannot pin an object,
detect same-path replacement, block races after checking or establish
Windows reparse safety. Only use trusted local trees. The supplied time
is a single sample at consumption. There is no launch-time deadline guard.

V1 binds IDs only. When actions-v2 lands, adapt the portable registration and consume
boundary to compare the confirmed registry revision and workspace/opener
identities against freshly verified objects. Invalidate stale mappings,
keep verified handles through dispatch, recheck time and policy, and refuse
if substitution cannot be excluded. Keep durable result write-back and require crash reconciliation for the stronger identity-bound flow.

## Windows adapter

The resident uses [`cyberspine_executor::WindowsOpener`](../crates/cyberspine-executor/src/windows.rs).
It rechecks the directory and calls `ShellExecuteW` with the fixed
`explore` verb. The resident verifies the review context and attempts to
store the outcome as a receipt. Shell acceptance records the dispatch
result. The actual Explorer window and persistence across restart require
the PC acceptance run.


`cyberspine_executor_win::WindowsOpener` rechecks the executor's canonical
directory, then passes its full native wide path to `ShellExecuteW` with
the fixed `open` verb. The adapter reports `DispatchFailed` when the shell
rejects the request, and returns `IdentityUnverified` on non-Windows hosts.
This separate adapter is a standalone evaluation path. Shell acceptance and
visible Explorer behavior require device verification, including UNC and long paths.
The adapter rechecks the path without pinning the directory object.

## Windows follow-up for stronger containment

- [ ] On supported Windows builds, verify the expected system Explorer
  image via a trusted system directory, final handle path, volume/file ID,
  Microsoft signature and ACLs. Verify the actual handler's image, user,
  integrity and interactive session. Test a same-name decoy, path search
  manipulation, binary replacement and an existing Explorer instance.
  Any ambiguous handler or identity must refuse.
- [ ] Inspect every ancestor and final component for reparse tags using
  handles. Compare final volume and directory IDs to registered values.
  Test junctions, symlinks, mount points, unknown tags, UNC/device paths,
  case-sensitive directories, short names, access denial and concurrent
  rename/replacement. Require zero escaped opens even under races.
- [ ] Evaluate CreateProcessW with a verified absolute application path
  and separately encoded argument against ShellExecuteW with a fixed verb.
  Test spaces, Unicode, option-like names, association overrides, delegation
  and existing-shell reuse. Prefer explicit process creation only if the
  actual handler stays verified and containable. Reject untrackable
  handoff, with no shell fallback. Record the decision and device evidence.
- [ ] For a dedicated child, test suspended creation, assignment to a
  kill-on-close Job Object before resume, bounded lifetime and descendant
  cleanup. Exercise nested jobs, breakaway, assignment/resume failure,
  timeout, parent crash and handle leaks. Verify no unassigned execution
  or surviving descendants. Never attach or terminate the user's desktop
  shell. If Explorer delegates outside containment, keep execution disabled.
- [ ] Verify focus, DPI/theme, latency, one visible open per success,
  refusal without side effects and payload-free audit across all failures.
