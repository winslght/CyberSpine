<p align="center"><strong>English</strong> · <a href="README_zh.md">简体中文</a></p>

<p align="center">
  <img src="docs/assets/cyberspine.svg" width="100%" alt="CyberSpine · A local-first AI nervous system for Windows">
</p>

<h3 align="center">Giving AI agents a spinal cord</h3>

<p align="center">
  Exploring embodied intelligence on a PC through a bionic nervous-system architecture — an AI that lives on your computer, watches how you work, and helps proactively
</p>

<p align="center">
  <a href="#why-cyberspine">Origins</a> ·
  <a href="#from-perception-to-action">Architecture</a> ·
  <a href="#everything-can-be-a-plugin">Plugins</a> ·
  <a href="#development-status">Status</a> ·
  <a href="#try-it-on-windows">Windows ZIP</a> ·
  <a href="#contributing">Contributing</a>
</p>

## Why CyberSpine?

Working with many AI agents still feels like using a terminal. You enter a command. The agent thinks, calls tools, returns a result, and waits for your next input.

Between prompts, the world on your computer keeps changing. A build finishes, an application stops responding, or you return to your desk. **When you haven't asked for anything, what notices these changes? What decides whether to wake the agent?**

CyberSpine proposes a system that stays active between the computer and the primary agent, much like a spinal cord. Plugins act as nerve endings, sensing changes in the environment. A central gateway picks out meaningful events from that stream. It keeps working while the primary agent sleeps, waking it with relevant context when a situation calls for deeper reasoning.

That's where *Spine* comes from. A change in the environment can start a new round of reasoning, just as a user prompt can.

> **Early research and development** · We're starting on Windows, exploring how a computer can give an AI agent a body through which to sense and act. The architecture below describes the long-term design. See [development status](#development-status) for what works today.

## From perception to action

In this design, the computer is the agent's body. Plugins sense changes in applications, devices, and external services. Tools let the agent act on its environment. Feedback from that environment tells the agent whether its actions worked.

```mermaid
flowchart TD
    E["Computer and environment"] --> P["Sensor plugins · Monitor events"]
    P --> S["Central gateway · Filter signals and decide when to wake the agent"]
    S -->|Keep observing| P
    S -->|Wake with context| A["Primary agent · Reason and plan"]
    A -->|Propose a plan| H["Harness · Coordinate tools and specialist agents"]
    H -->|Local policy checks and user approval| X["Action plugins · Execute within scope"]
    X -->|Change the environment| E
    X -->|Report results| S
    style S fill:#10395a,stroke:#65e5cb,color:#ffffff,stroke-width:2px
```

**Imagine a long-running build.** You've switched back to your editor while the build keeps writing logs in the background. How would CyberSpine handle it?

1. **Sense the outcome.** A build plugin reports which job finished, whether it succeeded, and any error summary it has permission to read.
2. **Filter the signals.** The gateway uses rules or a lightweight AI model to group repeated events. It can wait for an automatic retry to resolve a transient error, then wake the primary agent if repeated failures block the next task.
3. **Decide whether to intervene.** The primary agent considers the failure in the context of your work. It might explain the cause, suggest a fix, or decide that an interruption would be unhelpful.
4. **Act and observe.** The harness turns a plan into tool calls and tracks execution. If the fix requires code changes, the system checks permissions and asks for approval before assigning the task to a coding agent. The next build result feeds back into the same loop.

The gateway decides **what deserves attention**. Local policy and user approval determine **what may run**. Waking the primary agent grants it no additional permissions.

## Everything can be a plugin

We want developers to be able to contribute one capability at a time. A plugin could report build results, connect a new device to the sensory network, or make a specialist tool available to the harness.

Our long-term goal is an **online community plugin store** where developers publish and maintain plugins and users choose what their agents can sense and do. Each plugin should declare what it reads, what it sends to the gateway, and what actions it can perform. The central framework manages permissions, and users can disable any sensor at any time.

WinUI 3 already has a local **Plugin Store**. Search cards by name or description and filter by installation or enabled status. The **App and Window Perception** card (`应用及窗口感知`) manages foreground-app and window-summary collection together. The store shows installed versions and can install, upgrade, or uninstall compatible local packages. Enable the card again after installing or upgrading. The store works with local packages. Online discovery and downloads through the community store are planned. See the [local plugin specification](docs/plugin-spec.md).

## Development status

- **Activity, judgments, and logs** · The Rust resident records Windows foreground activity. In the [WinUI 3 client](docs/winui3-client.md), open a recent judgment from the overview to see its source and reasoning, jump to a Beijing-time instant in today's or yesterday's activity, and read recent raw resident log lines in the Logs page.
- **First help scenario** · With workspace resume enabled, the resident can suggest reopening a registered folder after you unlock Windows. Use WinUI 3's [Pending Approval page](docs/winui3-client.md#手动试用工作区批准) to review the suggestion, approve the opening, and view the recorded result. The [Windows acceptance checklist](docs/winui3-client.md#windows-验收) also covers ignoring, rejecting, and letting suggestions expire.
- **Dialogue** · Choose **Installed Codex**, **Bundled Codex**, or **DeepSeek** in WinUI 3. **Auto** prefers ready services in that order. Installed Codex can reuse a compatible local sign-in. Bundled Codex ships in the ZIP and has its own sign-in. DeepSeek needs an API key. Both Codex choices can query permitted local records. DeepSeek can receive permitted activity context with an explicitly selected DeepSeek turn. Auto fallback to DeepSeek sends conversation content only. See the [dialogue settings and data details](docs/winui3-client.md#对话与插件商店).
- **Model-assisted judgment** · An optional [DeepSeek trial](tools/gate2-acceptance/README.md#云端判断验收) exercises explicitly authorized cloud judgment. A small on-device model and live specialist-agent delegation are later goals.

The current package launches **C# / WinUI 3**. The tray opens the same client when window opening is enabled. Closing its window exits the frontend process while the Rust resident continues running. GPUI is still kept for maintenance, comparison, and historical approval trials. The [roadmap](docs/roadmap.md) tracks the checks needed before GPUI retirement.

## Try it on Windows

1. Download the `CyberSpine-yyyyMMdd-HHmm.zip` artifact from a successful [Windows package workflow](.github/workflows/windows-package.yml) run.
2. Extract the whole ZIP into a local folder on Windows x64. The single ZIP contains `CyberSpine.exe`, `VERSION.txt`, and `runtime/` at its root.
3. Double-click the extracted root `CyberSpine.exe`. Keep `runtime/` beside it. `VERSION.txt` records the commit, Beijing build time, and product version.

Windows product versions follow `0.0.1.x`. This baseline maps Cargo `0.0.1` to Windows `0.0.1.0`. See [packaging and versioning](docs/winui3-client.md#打包与双击启动).

**Windows PC validation is pending for this baseline.** The workflow is configured to check the downloadable ZIP and the bundled Codex handshake on a hosted runner. Clean extraction and double-click startup, all three dialogue services, plugin management and collection, and the workspace approval and receipt flow still need interactive [Windows acceptance](docs/winui3-client.md#windows-验收).

## Contributing

The [Git workflow](docs/git-workflow.md) defines `dev` for development and integration, `beta` for prerelease testing and acceptance, and `main` for stable releases. Create topic branches from `dev`.

If you're new to the codebase, pick a question and follow the relevant code path.

| Question | Where to start |
| :--- | :--- |
| How do Windows signals become context? | [Windows sensors](crates/cyberspine-sensing-win) → [Context filtering](crates/cyberspine-context) → [MCP interface](crates/cyberspine-mcp) |
| What triggers a request for model reasoning? | [Desktop resident](crates/cyberspine-app/src/desktop_resident.rs) → [Decision logic](crates/cyberspine-app/src/desktop_resident/judgement.rs) |
| How can I check what was approved against what ran? | [Workspace review](crates/cyberspine-app/src/desktop_resident/workspace_review.rs) → [Execution receipts](crates/cyberspine-app/src/desktop_resident/workspace_review/receipt_audit.rs) |

Run these commands from the repository root with Rust installed. On Windows, use the x64 MSVC toolchain and Visual Studio C++ Build Tools.

```powershell
# Print redacted diagnostics
cargo run -p cyberspine-app -- --diagnose

# Inspect a context snapshot built from simulated data
cargo run -p cyberspine-app -- --context-demo

# Run the workspace tests
cargo test --workspace
```

Changes to desktop interactions also need validation on a Windows PC. When submitting a change, describe what triggered the behavior, what you observed, and what still needs testing.

[Product](docs/product.md) · [Architecture](docs/architecture.md) · [Roadmap](docs/roadmap.md) · [Early design research](docs/research-2026-12-12.md) · [Development guide](AGENTS.md) · [Windows validation](tools/windows-validation/README.md) · [Approval and receipt checks](tools/gate2-acceptance/README.md) · [AGPL-3.0](LICENSE)

## License

CyberSpine is available under either the GNU Affero General Public License version 3 only ([AGPL-3.0-only](LICENSE)) or a separate commercial license. Contact the author about commercial licensing for closed-source use.
