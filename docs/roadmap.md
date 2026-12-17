# Roadmap

The development priority is a Windows PC loop the user can verify directly:
record real activity, read the reason for a decision, receive timely help,
and check the result. Each increment starts with one sentence describing
what the user can newly do. See the [development guide](../AGENTS.md).

| Priority | User outcome | State on `dev` | Windows acceptance |
| --- | --- | --- | --- |
| 1. Activity | See the apps just used and the time spent in each. | Rust records foreground activity. WinUI 3 reads today's totals and recent intervals. | Switch between real apps, then lock and unlock. Compare known activity with the live view and timeline. Check gaps and unknown time. |
| 2. Reasons | Understand why CyberSpine offered help or stayed quiet. | WinUI 3 renders resident judgments and rules. A foreground judgment recording mode and an authorized DeepSeek evaluation are available for trials. | Exercise both a suggestion and a quiet outcome. Compare displayed reasons with the observed activity. |
| 3. Help | Reopen a registered folder after unlock and see what happened. | The resident can generate the suggestion from the observed lock and activity. WinUI 3 and the retained GPUI client have confirmation and receipt views. | Approve once, observe Explorer, restart, and read back the receipt. Ignore or let another offer expire and observe no launch. |
| 4. Desktop experience | Read useful status from the tray and handle the whole loop in a native window. | The [CyberSpine ZIP](winui3-client.md#打包与双击启动) targets WinUI 3, with GPUI retained for historical trials and comparison. | Verify a clean extraction, double-click startup, plain-language labels, keyboard use, DPI, theme and low idle cost. |

Use the [WinUI 3 acceptance steps](winui3-client.md#windows-验收) on an
identified build. The [Gate 2 kit](../tools/gate2-acceptance/README.md) documents
the historical GPUI trial and log checks. A successful build or synthetic check
is engineering evidence. Product acceptance records the observed activity,
decision, action and receipt from the interactive Windows session.

## WinUI 3 transition

The Rust resident stays in the user session. C# and WinUI 3 provide the
on-demand client. New UI features target WinUI 3, which the current package and
tray open. Keep GPUI available for maintenance, comparison and approval trials. Compare
startup, responsiveness and memory on the same PC, and verify that closing
WinUI releases the frontend process while activity recording continues. Use
those results and the approval and receipt checks to decide GPUI retirement. See the
[client build and checks](winui3-client.md).

## After the core loop

- Use the existing optional DeepSeek API path for real model-assisted
  validation. Evaluate on-device inference using fixed inputs and measured
  decision quality, latency, memory and power before integrating a runtime.
- Expand only the sensors and data controls needed by proven scenarios.
  Keep independent permission switches, retention and audit.
- Extend provider selection, MCP interoperability and ACP specialist-agent
  work after the core loop. Validate bounded permissions, cancellation,
  cleanup and result write-back before live delegation.
- Evaluate distribution and signed updates for the chosen client. WinUI 3 can
  already manage compatible local perception packages. Broader third-party
  plugin support and an online community store remain longer-term goals.
