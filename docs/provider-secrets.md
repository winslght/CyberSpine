# Provider credential boundary

`cyberspine-secrets` is an isolated, dependency-free workspace crate. No
production component uses it. The Windows Credential Manager backend is an
**unverified stub**. Every operation returns `Unavailable` on Windows and
`Unsupported` elsewhere. No credential API, network, environment variable,
file or alternative store is consulted. Never fall back to plaintext.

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

## Windows work remaining

Follow the [provider design](top-brain-provider.md#windows-credential-design-only).
Implement per-user Credential Manager storage with an unambiguous mapping
of both IDs to the target name. Check the Windows target independently.
Before integration, validate rotation, deletion, account separation, failure
mapping and same-user exposure on an authorized disposable Windows profile
with synthetic values. Keep automated tests isolated from OS credentials.
The in-memory backend exists only in unit tests and cannot establish Windows
behavior or protect against other processes running as the same user.
