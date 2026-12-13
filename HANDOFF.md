# Task 136 handoff

Base `f26e05f`. Requested run configuration `gpt-6.2-sol`, medium effort
(Business Codex).

The **active foreground review** rule consumes the resident desktop wake
outbox after each poll. The existing gate admits an observed foreground
change while the user is active, including changes released after
coalescing. This input is already available in the resident and reduces
to a single edge. The rule also requires both sensors enabled, open
resident admission and disclosure outside lockdown. A quiet poll creates no
proposal. Task 131's one-pass shadow residue stays a diagnostic for
ambiguous context.

On Windows, launch the desktop resident with `--sense-foreground`,
`--sense-idle` and `--approvals DB` to enable the rule. The app's resident
host writes the proposal and requests a confirmation challenge through
the existing approval book. The coarse status provider reads the same
ledger. Review lifetime and the rule's cooldown are 60 seconds. Another
edge during that window is discarded. The approval book also enforces
one live proposal per pair and its existing rejection and dismissal
backoff. Audit rows contain the existing transition metadata and hashes.
The `local_mind` source tag represents the local deterministic caller.

The live resident has no resolved workspace registration. This uses the
existing unnamed review form with a reserved logical pair, no display
name and no executable mapping. The generic card disables approval.
The resident retains the challenge in memory for its lifetime. The
approval API commits proposal and challenge in separate calls, so a
stop between commits can leave a proposed entry that expires without
entering the pending bucket.

The app now uses its existing MIT workspace `cyberspine-actions`
dependency at runtime to reuse its policy and binding checks. The
confirmation challenge uses OS randomness with the Windows
system-preferred provider, with no new Cargo package. [Microsoft BCryptGenRandom documentation](https://learn.microsoft.com/en-us/windows/win32/api/bcrypt/nf-bcrypt-bcryptgenrandom)

## Verification

The integration test drives the resident poll path with coarse desktop
inputs and checks the real ledger and its projected bucket for quiet,
first wake, repeated wake, and a new episode after cooldown.

Formatting is clean. The Linux agent and app suites pass with three
existing socket-based app tests omitted. The full run reached those
tests, but the sandbox rejects filesystem Unix socket binds with
`EPERM`. The Windows GNU check stopped in the SQLite build because
`x86_64-w64-mingw32-gcc` is absent.

Still owed on a Windows PC is the live authenticated UI bucket
transition from zero to one and back to zero using the real foreground
and idle sensors. Native review of an executable workspace requires a
resolved registration and a trusted decision path.

The primary checkout's Git metadata and shared Cargo target are mounted
read-only. The local commit uses a writable clone based on `f26e05f`.
The Linux test build uses a writable copy of the shared target cache.
