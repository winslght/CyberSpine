# One Windows validation session

> These component checks include GPUI comparison evidence. For current WinUI lifecycle and performance checks use the [WinUI client guide](../../docs/winui3-client.md). For an interactive activity and approved-action run use the [Windows handoff](../../HANDOFF.md).

Use a short, trusted checkout on a disposable standard-user interactive desktop
with permission for the two sensors. Close private applications. Use an offline,
credential-free test environment with trusted tools and Cargo configuration,
no network access, no custom runners or build wrappers. Build scripts execute
code. Use a non-elevated VS 2022 x64 developer shell with PowerShell 7.4+,
Desktop C++, Windows SDK, CMake, Rust 1.100+ MSVC, the x64 Windows standard
library and pre-cached dependencies. Nothing here installs prerequisites.
Keep missing prerequisites as gaps. Do not run a second resident.

From the repo root, run one command at a time. Omit `-Execute` for a dry run
(no child process, build, collection or file creation). Inventory also checks
PATH and cache presence in dry mode. Common.ps1 is a sourced library.

```powershell
pwsh -NoProfile -File tools/windows-validation/Inventory.ps1 -Execute
pwsh -NoProfile -File tools/windows-validation/Workspace.ps1 -Execute
pwsh -NoProfile -File tools/windows-validation/Pipe.ps1 -Execute
pwsh -NoProfile -File tools/windows-validation/Sensing.ps1 -Execute
pwsh -NoProfile -File tools/windows-validation/Preview.ps1 -Execute
pwsh -NoProfile -File tools/windows-validation/Preview.ps1 -Execute -Opaque
```

Keep each single JSON object locally alongside commit, OS build, scale, theme,
power mode and checklist ID. Record only outcomes, counts, hashes and timings.
Exclude names, SIDs, paths, titles, content, raw output, screenshots and dumps.
Read `status` and step exit codes, not the shell exit status. Only `passed`
supports the narrow automated observation. A nonzero exit or timeout records
a failure at that step. A missing step, `planned`, `unsupported`, `elevated`,
`incomplete`, absent JSON or ambiguous result leaves the claim **unverified**.
Record discrepancies even when a smoke passes. Stop on cleanup failure and
inspect only this invocation's new .validation-GUID directory. Normal exit
removes the staged files, target and temp tree. Forced shell termination can
interrupt cleanup. Standard toolchain caches may update during execution.

Inventory checks archive presence for the host pins and tool versions.
Confirm VS workload and SDK independently. PATH/cache hits cannot establish
linkability or complete transitive availability. Workspace uses the repo lock.
Sensing stages an isolated local crate using the existing core and Windows
adapter. Preview stages the host sources and adjusts the relative UI dependency,
using the host lock if present or resolving offline in scratch. Compare lock
hashes across runs. A temporary lock leaves reproducibility and lock review
open. No live agent, real approvals or installed tray are needed.

## Synthetic evidence runner (PowerShell 5.1 or later)

From the repo root on Windows, in a disposable standard-user profile with the
prerequisites and trusted offline Cargo configuration above, run:

```powershell
powershell.exe -NoProfile -File tools/windows-validation/Evidence.ps1 -Execute
```

Omit `-Execute` for a dry run. This opt-in runner runs the ignored ACP Job
Object tests, IPC named-pipe library and integration tests, and Credential
Manager synthetic round-trip sequentially. Cargo uses `-j 2` to bound build
parallelism and fan noise; each test binary uses `--test-threads=1`. The
Credential Manager test briefly writes and deletes a synthetic credential in
the current profile; use a disposable profile. The current identity SID is
passed only in the process environment during the pipe tests and restored
afterwards. Interactive sensing and GPUI preview are reported as skipped: they
need a user-present desktop and are never started by this runner.

The summary and timestamped UTF-8 report in gitignored
`target/windows-validation/` show commit, tree state, shell session, interactive
window-station flag, tool versions, counts and filtered failure lines. The
window-station flag does not establish that a desktop is unlocked or that a
user is present. The report omits raw Cargo output and panic details to avoid
recording private paths or sensitive values. A nonzero Cargo exit, missing
summary, unexpected test count or failing test makes the set fail and the
runner exit nonzero. If setup fails before the report is written, the runner
exits nonzero and prints a generic error. Session 0 receives a prominent warning:
pipe identity and Credential Manager failures there may be session limitations,
not a product verdict. Investigate locally and repeat in the appropriate user
session. Cargo build artifacts and caches may remain; the runner creates no
temporary files of its own. An interrupted synthetic test may leave its own
temporary artifacts or credential behind.

## Evidence checklist

P2, J2, S2, T1 and X rows describe remaining gates for separate authorized
fixtures. Do not modify accounts, policies, persistence or services, simulate
power loss or connect external clients in this session. Leave every unrun
case unverified. References use line numbers under docs/ at this revision.

| Step | Source markers | Procedure and acceptance evidence |
| --- | --- | --- |
| W1 | windows-sensing.md:82 | Inventory then Workspace. Require MSVC std present, Rust floor met, build and tests exit 0 with positive passed count. Record ignored separately. Counts cover libtest summaries only. Link and runtime for the selected sensors also require S1. |
| P1 | local-ipc.md:201 local-ipc.md:203 architecture.md:79 | Pipe runs exactly one ignored first_instance_and_both_roles test with current SID only in the child environment. Require passed=1 within 60 s after compilation. Covers same-process PID check, duplicate bind, equal and wrong tokens, UI/MCP role decisions and audit counts. |
| P2 | local-ipc.md:201 | DACL remains open after P1. In an isolated two-principal harness verify both effective protected ACLs grant only the intended SID, authorized connects succeed, unrelated local and remote connects fail and substitution sends zero bytes. Check tamper handling, restart/rebind, disconnect, trickle, stalled and large replies against local-ipc.md budgets. Record denial, audit and timeout counts, idle CPU and zero private payload leaks. Same SID across sessions is not isolation. |
| J1 | acp-limb-session.md:70 limb-containment.md:13 | Workspace jobPeer explicitly runs the ACP stdio fixture before the suite. Exit 0 covers normal, cancellation, timeout, flood and crash outcomes with child reaping. The grandchild assertion runs only on Linux. |
| J2 | limb-containment.md:61 | Using a dedicated synthetic tree, trace suspended launch, assignment before first execution and resume. Exercise nested job refusal, assignment/thread lookup/resume failure, parent crash, timeout and junction escape. Require zero unassigned starts, escaped opens, surviving children or grandchildren and no handle growth across repeats. Never use the desktop shell as a child. |
| S1 | windows-sensing.md:82 | Sensing polls 30 times at about 1 Hz after compilation. Watch for sensing-check.exe in Task Manager to time the switch. Keep a synthetic foreground app accessible, alternate two test apps and repeat with a user-operated lock/unlock during sampling. Require positive unlocked and foreground counts, plus locked > 0 for lock coverage. Each observed app must be basename-only and in an unlocked batch. Temporary counts are separate, unavailable sums both sensors. Check total 60. Missing states remain open. |
| S2 | sensing-coalescing.md:54 windows-sensing.md:82 | Polling cannot prove WinEventHook delivery. With a wired adapter compare synthetic switch and burst counts against delivery, coalescing and loss counts. Trace zero protected calls during denied WTS, lock, disconnect, pause or disable, fresh samples after resume and no focus theft. Repeat windows-sensing.md steps 2–5 for other sensors, power, CPU warmup and hour-long resource deltas under separate consent. |
| G1 | gpui-spike.md:113 | Preview in both modes. Require release link, windowSeen and exit 0 after manual Alt+F4 within 30 min. Compare actual visible Mica against opaque on supported Windows 11 and readable fallback with transparency off. Check accent after relaunch, light/dark/high contrast and remote fallback separately. Window presence alone cannot prove rendering. |
| G2 | gpui-spike.md:113 | Follow gpui-spike.md PC acceptance 2–5 for each mode. Record four-button Tab/reverse order, Enter/Space, pointer, focus return, Narrator names/order, IME switching, minimize/restore, 100/125/150/200% mixed DPI and disconnect without clipping. Record five first-frame times excluding build, visible/minimized 5-minute CPU/GPU, memory and handle medians/peaks after warmup and churn. Editable IME and confirmation remain open. |
| T1 | resident-lifecycle.md:152 | Tray is unwired. With a future integrated host verify one icon on simultaneous starts and Explorer recovery, pause stops calls, resume restores only grants, lock hides data, exit drains and removes icon, process and handles. Test restart paused after crash, failed drains, sleep, battery, time-zone changes, DPI/theme, focus and idle/burst power. Login persistence requires a separate authorized fixture. |
| X1 | actions-approval.md:169 actions-approval.md:178 confirmed-action-executor.md:17 confirmed-action-flow.md:24 ui-confirmation-model.md:83 ui-shell.md:100 | IdentityUnverified is a stub. Require future native review with cancel focus, expiry/disconnect and spoof rejection, verified Explorer identity, reparse and replacement refusal, one contained open per approval and sanitized audit per confirmed-action-executor.md. Preview cannot settle these. |
| X2 | actions-approval.md:172 | Physical durability requires a storage lab showing recovery, replay protection and rollback refusal after interruption. Workspace reopen tests cannot establish it. |
| X3 | local-mind-replay.md:216 top-brain-provider.md:7 | Models and providers excluded. Require separate authorized synthetic runs measuring schema, cache token accounting, quality, cancellation, logging, latency, memory, foreground impact, cost and eligibility. |
| C1 | provider-secrets.md:30 | Run the synthetic Credential Manager test in a disposable profile; record failures and repeat in a user session when session 0 limits apply. |
| X4 | research-2026-12-12.md:274 research-2026-12-12.md:332 research-2026-12-12.md:516 | Separate compatibility matrix needed for both MCP versions, fallback, cancellation, encoding and audit replay, DSH ACP version/profile behavior and unpackaged WinRT activation on each OS. |
| X5 | research-2026-12-12.md:14 research-2026-12-12.md:161 research-2026-12-12.md:1016 research-2026-12-12.md:1080 | Research legend and handoff discipline. Record measured cases, degradation and gaps per device. Recheck versions, licenses and terms before adoption. One PC cannot settle the release matrix. |

## Linux checks

Run `python3 tools/windows-validation/check.py` from the root. Standard-library
Python parses balanced delimiters, comments, quotes and escapes in the kit's
PowerShell subset, checks forbidden names and switch forwarding, and matches
English and Chinese marker lines to checklist rows. Update references when
docs move. This is structural lint only. PowerShell parsing and Windows
behavior still require the target environment.
