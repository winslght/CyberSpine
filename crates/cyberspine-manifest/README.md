# V1 capability boundary

Use one host-owned Grants table for the entire active cohort. Admit every
manifest before use. The host supplies a stable canonical principal across
extension IDs and roles. Neither an ID nor a digest authenticates a caller.
Only the host can decide that input is fresh sensor data. Derived data must
use relay with its original envelope, even across multiple hops. These checks
model labels and roles only. No read, dispatch, approval or audit is performed.

The binding is over ordered typed fields, including names and list boundaries,
plus principal. There is no wire encoding here. A change in field order also
invalidates a grant. The host must use the same immutable presentation for
check and use. Different roles have disjoint V1 operations, so their
intersection is empty. Same-role declarations share the highest floor.

All public failures are the same payload-free Restricted refusal, including
schema errors, stale grants, class mismatches and origin conflicts. Varying
the error kind or its floor could reveal gated class, membership or provenance.
Keep the entire decision behind the host's disclosure gate, including the fact
of refusal. This contract makes no constant-time guarantee.

## Dependency review

Reuse workspace RustCrypto sha2 0.11.3 for SHA-256 manifest binding (MIT OR
Apache-2.0). Cached upstream changelog records maintenance fixes on 2026-11-30.
Live status unchecked offline. Retaining exact snapshots would also support
comparison but would retain additional input and supply no digest. The standard
library's DefaultHasher provides no cryptographic collision guarantee.

## Host migration

Use validate(Presentation { principal, fields }) to obtain the opaque Manifest.
The successful snapshot replaces the old unbound Accepted flag. Pass it and
the current presentation to Grants::stamp or Grants::relay. A refusal exposes
only Refused::floor(). Principal names use the same case-sensitive ASCII syntax
and byte limit as extension IDs. Normalize aliases before crossing this boundary.

Each envelope retains one borrowed principal and role per distinct participant
for its lifetime. A relay checks that history even if the active cohort changes.
The original extension ID and data class survive each hop. Keep the cohort and
relay chain bounded at the host. The table scans all active grants per check
and each successful relay copies the participant map.
