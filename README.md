<p align="center"><strong>English</strong> · <a href="README_zh.md">简体中文</a></p>

<p align="center">
  <img src="docs/assets/cyberspine.svg" width="100%" alt="CyberSpine">
</p>

<p align="center">
  <a href="#why-cyberspine">Origins</a> ·
  <a href="#development-status">Status</a> ·
  <a href="#try-it-on-windows">Windows ZIP</a> ·
  <a href="#contributing">Contributing</a>
</p>

## Why CyberSpine?

CyberSpine is a Windows desktop assistant in early development. The project takes its name from the spinal cord. The idea is to let an assistant notice changes on your PC and offer help before you ask. In the current candidate, a Rust background process records and handles local activity. A C# / WinUI 3 window shows the records, the chat, and requests waiting for approval.

For example, if workspace suggestions are enabled, CyberSpine can suggest reopening a work folder you registered when you unlock Windows. Tracking build results through plugins, using a small on-device model to help make decisions, assigning work to specialist agents, and offering an online community plugin store are future goals.

## Development status

The following features are present in the source for the `0.0.1` candidate. Testing on a Windows PC is pending.

### Chat and local app usage

- **Retry a message that failed to send.** If sending fails, Chat shows **This chat turn didn't finish** (这轮对话没完成) and explains what happened. Your draft stays in the message box and you can edit it. Once the problem is fixed, click **Retry send** (重试发送).
- **Choose a chat service.** The choices below the message box are **Installed Codex** (已安装 Codex), **Bundled Codex** (集成 Codex), and **DeepSeek**. Switching services starts a new chat. On first use, CyberSpine selects DeepSeek if `DEEPSEEK_API_KEY` is set. Otherwise, it tries Installed Codex first, then Bundled Codex, then DeepSeek with a configured key. Each Codex option reports its own check result, such as a missing executable, launch failure, timeout, old version, missing required feature, or sign-in required. Use **Recheck Codex** (重新检查 Codex) after addressing the problem. If a service is unavailable, CyberSpine keeps your selection and lets you switch manually. The bundled copy comes with the Windows package. Expand **How to sign in to Bundled Codex** (集成 Codex 怎么登录) to copy the sign-in command. Enter a DeepSeek API key in **Settings** (设置).
- **Look up time spent in an app.** Ask how long you used Chrome today, for example. CyberSpine calculates the answer from records on your PC and displays it in the chat. Expand **View local query details** (查看本机查询详情) below that answer to see the query status, app, Beijing-time range, duration, and record coverage. The answer distinguishes having no activity records, having records for only part of the requested time, and finding no use of the app during the time covered by the records.
- **Send one set of usage statistics to DeepSeek.** Select DeepSeek manually, then click **Send these statistics** (发送这条统计). Before confirming, you can review the recipient, key identifier, original question, app, Beijing date, duration, record coverage, and whether the record is complete. If you choose to remember the permission, it applies to the same service, key, and app for statistics covering a single calendar day in Beijing time. You still have to click Send each time. View or revoke the permission under **Statistics sharing permissions** (统计发送授权). For ordinary chat, you can preview what may be sent and check what was shared in the reply details. See [chat and data sharing](docs/winui3-client.md#对话与插件商店).

### Usage recording and activity

- **Turn on usage recording.** The first time you open Chat with recording off and the invitation unanswered, the **Turn on usage recording?** (开启使用记录？) card lets you enable it or choose **Not now** (暂时不用). You can enable it later from the recording status in Chat or from the empty-state prompt for today in **Today's Overview** (今日概览) or **Activity** (活动记录). Recording saves foreground apps and usage periods on your PC. Window titles are off by default and have a separate switch under **Manage recording** (管理记录). Turning off usage recording also turns off title recording.
- **Review activity.** In **Activity**, choose today, yesterday, or the last three hours within today. The page shows a timeline, each app's share of the selected time, and gaps. Select a section of the chart or a list item to inspect the matching periods. You can also jump to a time in Beijing time and page through the records. **Today's Overview** and **Activity** use available records to explain gaps, such as a locked screen, idle time, paused or disabled recording, an app in the foreground too briefly to record, or a record still waiting to be saved, or a save failure. If the available records give no reason, the app says the reason is unknown.
- **Review decisions and the daily summary.** Open a recent decision or local rule change from **Today's Overview** to see its source and reasoning on the **Decisions** (判断) page. **Daily Summary** (本日小结) shows recorded foreground time and lock-screen time for the day. Expand the summary to see the records behind it.
- **Manage local plugins.** In **Plugin Store** (插件商店), search by name or description and filter by installation or enabled status. The **App and Window Perception** (应用及窗口感知) card shows the version and lets you install, upgrade, or uninstall a compatible local package. Enable the card again after installing or upgrading. See the [local plugin specification](docs/plugin-spec.md).

### Workspace suggestions and one-time approval

Enable workspace suggestions and register a folder for an app. CyberSpine can then suggest opening the folder when you unlock Windows or return to the registered app. **Settings** offers three choices under **Proactivity** (主动程度).

- **Quiet** (安静) is the default and leaves a suggestion in **Today's Overview**. Click **Prepare to open** (准备打开) to create a request for approval.
- **Active** (主动) shows the workspace and the reason in the open CyberSpine window. Click **Prepare to open** to create a request for approval.
- **Prepare for me** (代办) creates the request for approval ahead of time and shows a prompt if the window is open.

In **Pending Approval** (待确认), check the folder, reason, and expiration time. You can **Approve once** (批准这一次), ignore, or reject the request. All three settings require approval before CyberSpine tries to open the folder. Approval applies only to that request. Check **Recent opening results** (最近打开回执) for the result. See [how to try workspace approval](docs/winui3-client.md#手动试用工作区批准).

If you ignore a suggestion or let it expire, CyberSpine pauses new suggestions to open the same folder for 5 minutes. If you reject it, the pause is 30 minutes. Apps registered to the same folder share the pause. The remaining time carries over when you change the proactivity setting or restart the background process. Other folders have their own timers. The background log shows the reason and seconds remaining when a suggestion is held back. See the [Windows PC checklist for the pause after a suggestion](docs/windows-pc-acceptance.md#主动建议冷却仍未真机验收).

### Startup, logs, and reopening the window

- **Startup progress.** The window shows progress as it connects to the background process and checks the chat services. After 15 seconds of waiting for the background process, the window shows **The background process hasn't responded yet** (后台还没有回应) and the number of seconds you've waited. Click **Retry connection** (重试连接) at the top of any page to try again. You can keep editing your draft in Chat while the window connects. Under **Logs** (日志), choose **Startup timing** (启动耗时) to look up the last 100 starts on this PC by Beijing time. The log records the first window frame, when the message box became editable, when the authenticated connection to the background process was ready, and when the chat service check finished. Timing starts at process entry.
- **Background logs.** **Logs** also shows recent messages from the background process. You can filter by all messages, errors, decisions, actions, or observations.
- **Close and reopen the window.** Closing the WinUI window exits the window process. The tray and Rust background process keep running, along with activity recording if you enabled it. If you allow the tray to open the window, reopening from the tray loads the saved chat service and proactivity setting and shows any approval requests that are still valid. If the connection drops, the window shows the problem and offers **Retry connection** (重试连接).

## Try it on Windows

Build and package locally on a Windows x64 PC. The two GitHub workflows `.github/workflows/ci.yml` and `.github/workflows/windows-package.yml` have been stopped. See the [local packaging steps](docs/winui3-client.md#打包与双击启动) for prerequisites, how to check out the candidate, and how to verify the resulting package.

1. From the repository root, run `./tools/Package-CyberSpine.ps1` in PowerShell 7. The script writes `CyberSpine-yyyyMMdd-HHmm.zip` to `Builds/CyberSpinePackages` beside the repository. The name uses Beijing time.
2. Extract the entire ZIP to a new local folder. The extracted root contains `CyberSpine.exe`, `VERSION.txt`, `这个包的说明.txt`, and `runtime/`.
3. Exit any older CyberSpine tray instance from the Windows notification area. Then double-click `CyberSpine.exe` at the root of the extracted folder and keep the full `runtime/` folder beside it.

The project version is `0.0.1` in the root [Cargo.toml](Cargo.toml). It maps to Windows product version `0.0.1.0`. `VERSION.txt` records the Windows product version, commit, and build time in Beijing time.

**Windows PC validation is pending.** The candidate still needs a native Windows build, a real ZIP, and a double-click launch from the extracted folder. Startup timing, all three chat services and their data sharing, activity recording, plugin management, workspace approval and its result, the pause after a suggestion, and closing and reopening the window also need PC testing. See the [Windows PC acceptance checklist](docs/windows-pc-acceptance.md).

## Contributing

The [Git workflow](docs/git-workflow.md) defines `dev` for development and integration, `beta` for prerelease testing and acceptance, and `main` for stable releases. Create topic branches from `dev`.

| Question | Where to start |
| :--- | :--- |
| How does CyberSpine collect and process Windows activity? | [Windows sensors](crates/cyberspine-sensing-win) → [Context filtering](crates/cyberspine-context) → [MCP interface](crates/cyberspine-mcp) |
| What triggers a request for model reasoning? | [Background process](crates/cyberspine-app/src/desktop_resident.rs) → [Decision logic](crates/cyberspine-app/src/desktop_resident/judgement.rs) |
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

There is a separate DeepSeek command-line trial for model-assisted decisions. It requires explicit permission. [DeepSeek trial](tools/gate2-acceptance/README.md#云端判断验收)

[Product](docs/product.md) · [Architecture](docs/architecture.md) · [Roadmap](docs/roadmap.md) · [Early design research](docs/research-2026-12-12.md) · [Development guide](AGENTS.md) · [Windows validation](tools/windows-validation/README.md)

## License

CyberSpine is available under two license options. Choose the GNU Affero General Public License version 3 only (AGPL-3.0-only) or a separate commercial license. Contact the author about commercial licensing. [AGPL-3.0 license text](LICENSE)
