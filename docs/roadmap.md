# Roadmap

The development priority is the Windows PC loop from observed activity to an
explained suggestion and the result of a specific approved action. The table
describes the 412 candidate from source. Windows PC validation remains pending.
Record the candidate SHA and actual results using the
[Windows package checklist](windows-pc-acceptance.md).

| Priority | Candidate behavior | Verify on Windows |
| --- | --- | --- |
| Activity | Opt-in foreground recording, Beijing-time activity chart and app shares, gap explanations, and daily summary. | Compare known foreground use, lock, idle and pause periods with the timeline and summary. |
| Reasons | WinUI shows resident judgments and fixed reasons. Optional DeepSeek judgment has a separate authorized trial. | Exercise quiet and suggestion outcomes and compare their reasons with the activity. |
| Help | Unlock or return to a registered app can prompt a workspace suggestion. The three proactivity levels share a single-use approval and receipt path. Ignoring or expiry applies a five-minute cooldown, rejection thirty, scoped to the registered directory. | Observe whether Explorer opens the exact folder once and whether the receipt survives restart. Check the three levels, cooldown and the no-launch paths. |
| Dialogue | Choose installed Codex, bundled Codex or DeepSeek. Local app-usage answers show query evidence. Sending a usage statistic to DeepSeek uses a separate authorization path. | Check each service, configuration failures and recovery, query coverage and the actual outbound data. |
| Desktop | The local packaging script builds a single ZIP. The Rust tray and package launcher open WinUI 3. The client records startup stages and handles close/reopen while the resident continues. | Build locally, check the ZIP, then test Explorer launch, tray and package reopen, focus, timing and reconnect. |
| Local plugins | WinUI can install, upgrade, enable, disable and uninstall compatible local perception packages. | Check installation and collection controls, child shutdown, and preserved activity history. |

Use the [WinUI guide](winui3-client.md) for entrances and development builds.
The [Gate 2 kit](../tools/gate2-acceptance/README.md) records the retired GPUI
trial and the optional, separately authorized DeepSeek judgment trial.

## After the core loop

- Measure decision quality, latency, memory and power before integrating an
  on-device model into the resident. Existing replay and loopback probes are
  engineering experiments. See [runtime evaluation](local-model-runtime-eval.md).
- Add sensor and data controls for demonstrated scenarios. Continuous tracking
  of build results through plugins is a later goal.
- Expand provider selection and read-only MCP interoperability. Product-level
  specialist-agent delegation is a later goal. The ACP adapter is an isolated
  single-turn trial.
- Evaluate signed updates and broader third-party distribution, including an
  online community plugin catalog.
