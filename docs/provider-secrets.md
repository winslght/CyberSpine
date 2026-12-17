# Provider credential boundary

`cyberspine-secrets` is an isolated, dependency-free workspace crate. Its
`PlatformStore` remains a fail-closed stub returning `Unavailable` on Windows
and `Unsupported` elsewhere. The separate `cyberspine-secrets-win` crate
provides `CredentialManager`. On non-Windows every adapter operation returns
`Unsupported`. The adapter itself only uses Windows Credential Manager.

WinUI writes and clears the user-selected DeepSeek dialogue credential through
the native UI bridge. The resident reads it for each new dialogue request.
When the entry is absent or the platform has no Credential Manager, dialogue
can use the resident process's `DEEPSEEK_API_KEY`. Settings receives a status
from dialogue IPC. Credential bytes stay out of IPC and settings files.

## Contract

- The trusted caller assigns a stable, unique `ProviderIdentity` per provider,
  validated origin and account. A handle pairs that identity with a slot.
  Keep both IDs independent of key material. Reusing an identity across
  accounts defeats isolation. A handle grants no authorization.
- `put` consumes a `Secret` and replaces only the exact handle. Values are
  opaque bytes, 1 through 2,048 inclusive. The test fake accepts 64 live
  handles across all identities. At capacity, rotation still works, and
  insertion fails without eviction. These are local design limits.
- `get` creates an owned snapshot. After deletion, reads and repeated deletes
  return `Missing`. Previously returned copies survive until dropped.
- Errors carry only a category. Debug output redacts handles and secrets.
  Keep exposed bytes out of logs, errors, prompts, config and audit records.
  Drop snapshots promptly. The owned box is filled with zeros on drop, even
  on size rejection. The optimizer barrier is best effort. This cannot cover
  earlier copies, caller buffers, paging, crash dumps or process abort.

## Windows Credential Manager adapter

**Windows compile and runtime UNVERIFIED.** Linux tests type-check the Win32
bindings and exercise pure helpers. They cannot establish Windows behavior.

- Use generic credentials with local-machine persistence for the current
  user across logons on this computer. Credential Manager provides user-scope
  DPAPI protection at rest against other users and offline disk access.
  **Processes running as the same user can read these entries.** Same-user
  malware can also replace or delete them. Treat returned data as untrusted.
- Targets are `CyberSpine/provider/v1/<identity>/<slot>`. Each component is
  exactly 32 lowercase hexadecimal digits, preserving all 128 bits even
  under case-insensitive comparison. Targets are visible metadata. They
  contain only IDs and fixed text. The current private-field Handle API
  requires 256 comparisons using its identity-then-slot ordering to recover
  both IDs. Preserve this mapping if adding accessors or changing ordering.
- [CredWriteW](https://learn.microsoft.com/en-us/windows/win32/api/wincred/nf-wincred-credwritew)
  borrows validated bytes directly and replaces the exact target. Windows
  controls capacity. The fake's 64-entry limit is local to that test store.
  Disk-full writes map to `Full`. Only missing reads and deletes map to
  `Missing`. Other OS errors map to `Unavailable`.
- [CredReadW](https://learn.microsoft.com/en-us/windows/win32/api/wincred/nf-wincred-credreadw)
  returns a single allocation. Validate the size before copying into a
  snapshot. The adapter wipes the returned blob before freeing the block,
  including on size rejection. This cannot erase internal OS copies.
  Error 1312 (`ERROR_NO_SUCH_LOGON_SESSION`) means the caller's token has
  no usable logon credential set. Network logons can lack a credential
  set. Windows process session ID 0 alone does not establish this error.
- Reuse Microsoft's maintained `windows-sys =0.61.2` (MIT OR Apache-2.0)
  with `Win32_Foundation` and `Win32_Security_Credentials` for error codes
  and credential bindings. The Windows round-trip test uses
  `Win32_System_RemoteDesktop` to label its process session.

## Real-device check

From the workspace root, use a PowerShell window opened in the signed-in
desktop of an authorized disposable Windows profile.

```powershell
(Get-Process -Id $PID).SessionId
$env:CYBERSPINE_REQUIRE_CREDENTIAL_ROUND_TRIP = '1'
cargo test --offline -p cyberspine-secrets-win --lib synthetic_round_trip -- --ignored --test-threads=1 --nocapture
Remove-Item Env:CYBERSPINE_REQUIRE_CREDENTIAL_ROUND_TRIP
```

Require one passing test and `credential PASS synthetic_round_trip`. It
checks initial absence, binary snapshots,
identity isolation, replacement at the size limit, deletion and repeated
absence. It uses a synthetic per-run target and attempts cleanup during
unwinding. Process termination or OS failure can leave an entry behind.
Check for leftovers in the disposable profile.

To diagnose an SSH logon, rerun the same Cargo command with
`CYBERSPINE_REQUIRE_CREDENTIAL_ROUND_TRIP` unset. If the initial
`CredReadW` returns 1312, the test prints
`credential SKIP reason=no_logon_credential_set` and exits before a
write. A skip is reported as `ok` by the Rust test harness. Any other
unexpected error fails the test. Diagnostics use the operation name,
Win32 code and numeric process session. They omit credential targets
and bytes.

Verify same-user exposure, persistence across logons, and failure behavior
with synthetic data. The dialogue credential path is already wired for those
checks. See the [provider notes](top-brain-provider.md#credentials).
