# Product definition

CyberSpine records what you do on your Windows PC, explains when it can help,
and can ask Windows to open a registered folder after you approve that specific request. This describes the 412 candidate implementation. Windows acceptance is pending.

## First experience

- Open the desktop window to see your current app, today's foreground time,
  and your recent activity. Gaps in observation appear as unknown.
- See what CyberSpine observed, why it stayed quiet or suggested something,
  and what it proposes to do.
- Review the exact action before approving it. Check the result after it runs,
  including after restarting CyberSpine.
- Choose installed Codex, bundled Codex or DeepSeek in dialogue. App-use answers
  use the local record and can show the query coverage. Sharing a usage summary
  with DeepSeek requires a separate user-initiated send and scope check.
- Close the window when you are done. The Rust resident continues in the
  background, with the tray as the entry point for status and controls.

Use plain language for activity, reasons and decisions. Show evidence from the
resident and distinguish observations, inferences and proposed actions.

## First end-to-end scenario

After a recorded Windows lock and unlock, CyberSpine can use the foreground
record to suggest reopening the folder registered for the app you were using.
Check the reason and folder, approve the suggestion, and verify that Explorer
opens the folder once and that the receipt survives restart. Ignore a second
suggestion and verify that no folder opens. An unlock with no matching
recorded activity should stay quiet.

WinUI 3 shows activity and judgments and has a page for approvals and receipts.
Use the [WinUI 3 trial steps](winui3-client.md#手动试用工作区批准) to
exercise the resident's approval flow and the [Windows acceptance checklist](winui3-client.md#windows-验收) to verify it.

## Current scope and later work

Deterministic local rules handle sensing, admission, policy and known scenarios
such as workspace resume. Use the optional, explicitly authorized DeepSeek
cloud path to validate model-assisted judgment and its disclosure boundary.
The local runtime and ledger stay on the PC. A small on-device model is a later
goal guided by measured accuracy and resource use.

The WinUI plugin page manages compatible local perception packages, including
installation, upgrades and collection controls. Broader third-party plugin
distribution, an online community store, stronger model planning and live
specialist-agent orchestration follow the core experience. Phase one excludes unrestricted
desktop control, raw content collection, privileged services and cloud sync.
The [architecture](architecture.md) specifies the data and permission limits.
