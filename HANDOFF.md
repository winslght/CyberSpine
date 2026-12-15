# 晋宇现在能在基于 d636791 的 WinUI 3「待确认」里查看建议和截止时间，批准打开一次、忽略或拒绝，并回看处理结果。

## Try the core loop

Exit the running CyberSpine tray and resident before changing launch options.
Use a single revision for WinUI and the resident. In PowerShell at the repo root, build the console resident into the shared Builds cache.

```powershell
cargo build --locked --release -p cyberspine-app --target-dir ..\Builds\Cache\Cargo
$bin = (Resolve-Path ..\Builds\Cache\Cargo\release).Path
```

Replace the examples with existing local folders and applications. Leave
this terminal running. The launch flags enable suggestions after a recorded
unlock and after returning to Notepad.

```powershell
& "$bin\cyberspine.exe" --launch `
  --suggest-workspace-on-unlock `
  --suggest-workspace-on-return notepad.exe `
  --resume-workspace-for notepad.exe Notes 'C:\Work\Notes' `
  --resume-workspace-for WindowsTerminal.exe Terminal 'C:\Work\Terminal'
```

1. In a second PowerShell 7 terminal, build and open the
   [WinUI client](docs/winui3-client.md#构建与启动) using the full path to
   `../Builds/Cache/Cargo/release/cyberspine.exe`. Switch between your real apps
   and check that the overview and timeline reflect the observed activity.
2. Keep one mapped app in the foreground continuously for at least one minute.
   Lock the session briefly so the resident records it, then unlock it.
   In WinUI, open 「待确认」 and check the workspace name, reason and expiry.
3. Click 「批准打开」 once. Check that Explorer opens the mapped folder and that
   「最近打开记录」 shows the result. Restart with the same arguments and confirm that
   the same receipt is visible without another request to Explorer.
4. Try 「忽略」, 「拒绝」 and letting a suggestion expire. Check that the folder
   stays closed and no new execution receipt appears. Also try a lock
   preceded by an unmapped app and check that the resident stays quiet.
5. Close WinUI and check that its process exits while the resident keeps
   recording. Reopen WinUI and check that activity recorded while it was
   closed is visible.
6. With the previous card resolved, keep Notepad in the foreground for
   ten minutes, switch to one other app for 5 seconds to 2 minutes, then
   switch back to Notepad for at least 15 seconds. Check the reason in the
   WinUI window along with the registered workspace name.
   This app-return trigger checks one qualifying return per resident run.
   Restart before repeating the trial.

For a manual offer, leave off `--suggest-workspace-on-unlock` and run
`cyberspine.exe --resume-workspace` within five minutes of the recorded
unlock. A single-app mapping can instead be configured with
`--workspace LABEL ABS_DIR --resume-workspace-after-lock APP.exe`.
For an app-return suggestion alone, use
`--workspace LABEL ABS_DIR --suggest-workspace-on-return APP.exe`.

## Other trials

- **Packaged launch, confirmation and cloud judgment.** On a clean revision,
  run [Package-Gate1.ps1](tools/Package-Gate1.ps1). The package includes the
  Rust tray, resident, GPUI and receipt-check kit. Build WinUI separately.
  Follow the [acceptance kit](tools/gate2-acceptance/README.md) to exercise the
  confirmation card locally or test one authorized DeepSeek judgment in a
  separate launch. The resume mapping and DeepSeek trial options are mutually
  exclusive.
- **Foreground and planning experiments.** The console build exposes
  `--focus-wrap-up`, `--activity-goal`, and `--agent --makeup-calendar`
  for review of recorded activity and explicit saving of a proposed local
  calendar file. The opt-in `--record-foreground-judgement` launch switch
  records shadow judgments, readable with `--foreground-judgements`. See
  [CLI help](crates/cyberspine-app/src/main.rs) for arguments. These are
  separate from the WinUI pages and the workspace acceptance path.

## 晋宇电脑上的复验（基于 d636791）

- 用同版 WinUI 和 Rust 后台运行。断连时显示无法读取，处理完建议后显示空状态。真实前台切换产生的建议显示登记名称、触发原因和北京时间截止时刻。
- 点击一次「批准打开」，后台只记了一条资源管理器接受请求的回执，WinUI 可见。窗口枚举未核对到资源管理器中的目标目录。
- 重启后台并沿用同一验收数据库，WinUI 仍能读回该回执。分别点击「忽略」和「拒绝」，建议消失，执行回执仍只有原来那一条。
- 关窗后 WinUI 正常退出，同一个 Rust 后台仍能应答。验收结束后停止了隔离后台。

See the [roadmap](docs/roadmap.md) for the remaining WinUI/GPUI performance comparison.
