# Provider credential boundary

`cyberspine-secrets` is an isolated, dependency-free workspace crate. Its
`PlatformStore` remains a fail-closed stub returning `Unavailable` on Windows
and `Unsupported` elsewhere. The separate `cyberspine-secrets-win` crate
provides `CredentialManager`. No production caller uses the adapter. On
non-Windows every adapter operation returns `Unsupported`. There is no
plaintext, file, environment or memory fallback.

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
- Reuse Microsoft's maintained `windows-sys =0.61.2` (MIT OR Apache-2.0)
  with `Win32_Foundation` and `Win32_Security_Credentials` for error codes
  and credential bindings. Handwritten FFI would duplicate ABI definitions.

## Real-device check

On an authorized disposable Windows profile, from the workspace root run

```powershell
cargo test -p cyberspine-secrets-win --test credential_manager -- --ignored
```

Require one passing test. It checks initial absence, binary snapshots,
identity isolation, replacement at the size limit, deletion and repeated
absence. It uses a synthetic per-run target and attempts cleanup during
unwinding. Process termination or OS failure can leave an entry behind.
Check for leftovers in the disposable profile. Before connecting callers,
verify same-user exposure, persistence across logons and failure behavior
with synthetic data. See the [provider design](top-brain-provider.md#windows-credential-design-only).
