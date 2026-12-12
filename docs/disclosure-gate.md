# Derived text disclosure gate

`cyberspine-disclosure` is a portable, std-only library. No egress path calls
it yet. Run `cargo test --offline -p cyberspine-disclosure` on Linux.

## Threat model

A local model can copy private data into a question. A collector can hide
it in a fact kind, even on a fact with an allowed privacy label. Either can
reach a provider or client after raw payloads have been removed. Treat both
fields as untrusted. A block rejects the entire outbound request or view.
Never trim, redact a substring, retry without checks, or return rejected input
as an error. Allow still requires resident authorization and fresh evidence.

## Rules in evaluation order

The first failure returns `Verdict::Block(Reason)`. Limits match the
[top-brain projection](top-brain-provider.md) and count original UTF-8 bytes.

| Field | Reason | Block when |
| --- | --- | --- |
| Text / kind | TooLong | More than 1,024 / 128 bytes respectively |
| Text | Control | Rust `char::is_control`, U+061C, U+200B–200F, U+2028–202E, U+2060–206F or U+FEFF, including bidi overrides and isolates |
| Text / kind | Empty | Blank text after Unicode whitespace testing, or zero-byte kind |
| Kind | InvalidKind | Anything outside ASCII `a-z0-9._-`, or a separator at either end. Repeated interior separators are permitted. |
| Both | Sensitive | Any exact case-sensitive substring from the caller's borrowed in-memory slice. No normalization. An empty entry matches everything. |
| Both | Credential | A marker or diverse run as defined below |
| Text | Address | Any literal `@`, covering email and URL userinfo even without a password or dotted host |
| Text | Path | Any slash or backslash, covering Unix roots, drive paths, UNC and device paths even inside prose |

The last two rules deliberately overblock mentions, ordinary URLs, fractions
and terms such as `I/O`. A long descriptive slug or public identifier can also
trip the credential heuristic. Measure false positives on synthetic replays
before relaxing these rules.

Markers are ASCII case-insensitive substrings. They include `sk_live_`,
`sk_test_`, `rk_live_`, `hf_`, `npm_`, `pypi-`, GitHub `gh[pousr]_` and `github_pat_`, `glpat-`,
Slack `xox[bpars]-`, `AIza`, `AKIA`, `Bearer` followed by an ASCII space,
and `-----BEGIN PRIVATE KEY`. Two short prefixes have extra conditions.

- `sk-` must start the field or follow a non-ASCII-alphanumeric character
  to avoid matching words such as `disk-space`.
- `ASIA` uses the same start condition and needs a following ASCII letter or digit.
- Either prefix also matches anywhere with at least 16 immediately following
  bytes drawn from ASCII letters, digits, hyphen and underscore.

A run is a maximal sequence of ASCII letters, digits, hyphen, underscore,
plus or forward slash. Block at 32 or more bytes with at least 12 distinct
case-sensitive bytes, or at least 8 distinct bytes if the whole run is hex.
The thresholds measure character diversity. They cannot estimate secret strength.

## Audit and integration plan

The resident supplies a complete Sensitive set for the current disclosure
scope. An empty slice means a known empty set. If the scope or set cannot
be established, stop before calling the gate. Do not collect additional
private data to populate it. The gate borrows the strings and never persists
them. The caller owns their lifetime.

`check_with_audit` checks the exact field and returns an injected millisecond
timestamp, channel, field type, verdict including any block code, byte count
and fixed-size keyed digest. Keep these records local and access-controlled.
Length and repeated digests can reveal correlations. Supply a reviewed
resident-owned `KeyedHash` implementation with protected keys before use.
It receives the original bytes even for blocks and must neither retain nor
log them. The constant non-cryptographic double exists only in tests.
No production hashing, key management or audit write is implemented here.

1. In the resident, check the [LocalMind question](cognition.md) and every
   cited kind before TopBrain projection. Bind checks to the actual outgoing
   values and authorized recipient. Recheck on retries and destination changes.
2. Before [MCP](mcp-stdio.md) or [IPC](local-ipc.md) egress, check every
   exposed kind and derived text field before serialization, including both
   text and structured views. Keep enforcement in the resident.
3. Require successful local audit write-back before release. On any block,
   missing prerequisite or audit failure, withhold the whole message and
   expose only a generic failure. Test this at each wire boundary.

## Limits and stricter option

Semantic leakage, paraphrases, confusables, encoded or split secrets,
short unrecognized credentials and covert channels through valid labels
or metadata can pass. This gate cannot validate privacy classification,
consent, recipient identity or payload safety.

For template-only escalation, let the model select a closed intent enum.
Render fixed resident-owned questions and map approved kinds through a
closed vocabulary. Reject unknown values and forbid free-text slots.
Keep the same disclosure, recipient and audit checks.
