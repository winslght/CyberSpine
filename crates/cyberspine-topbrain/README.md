# Configuring the top-brain endpoint

This adapter loads an OpenAI-compatible Chat Completions route with
`EnvHttp::from_env(provider_id)`. Set the three variables in the calling
process environment when using this adapter. The current desktop judgment
trial uses the separately authorized [DeepSeek path](../../tools/gate2-acceptance/README.md#云端判断验收).

| Variable | Value |
| --- | --- |
| `CYBERSPINE_TOPBRAIN_BASE_URL` | API base URL including its version path when required, such as `https://provider.example/v1`. The adapter appends `/chat/completions`. |
| `CYBERSPINE_TOPBRAIN_MODEL` | Provider model ID, up to 128 bytes, using letters, digits, or `-._:/`. |
| `CYBERSPINE_TOPBRAIN_API_KEY` | Bearer key supplied locally. |

Any absent or empty setting returns `Error::NotConfigured`. A complete invalid
configuration returns `InvalidConfiguration` or `InvalidCredential`. HTTPS
bases accept DNS names and IPv4 addresses with optional ports and paths.
Plain HTTP is accepted only for canonical IPv4 loopback literals, for local
fixtures with synthetic keys. URLs with user information, query strings,
fragments or ambiguous paths are rejected.

Use `into_adapter` with the resident's clock, cancellation token and timeout.
The resident assigns a provider ID to the configured destination and account
and supplies its disclosure approval, taint set and audit callback to
`GatedProvider::plan_brief`. The adapter accepts the existing coarse
`EscalationBrief` and returns advisory recommendations. The callback receives
`ResponseReceived` for a validated reply or `BriefFailed` with a timestamp and
an error kind. Configuration errors are returned at load time for the resident
to handle. Persist only the audit outcome, with a timestamp and error kind on
failure.

## HTTPS client

The adapter uses system curl 7.70 or newer with HTTPS support. It expects
`curl.exe` in the Windows system directory reported by `GetSystemDirectoryW`
and `/usr/bin/curl` elsewhere.
Curl is an actively maintained HTTP/TLS client distributed under the permissive
curl license. A Rust TLS and HTTP client would add package and lockfile changes.
System curl supplies certificate verification, connection handling and HTTP
framing without adding Cargo dependencies.

The subprocess receives the bearer header and reviewed request over a pipe.
The adapter disables curl's default config, environment overrides, proxies and
redirects. It requires a verified TLS connection for HTTPS, bounds the response
and enforces a monotonic deadline across the child process. It discards curl
diagnostics. Configuration Debug output, error kinds and audit outcomes omit
the key and any request or response payload.
