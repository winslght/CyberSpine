# Windows handoff

You can ask CyberSpine to suggest reopening a registered workspace after
unlocking Windows or returning to a registered app. Both triggers can run
together. The first pending suggestion stays in place until you act on it
or it expires. WinUI 3 shows the resident's activity and judgments. Review
workspace suggestions and their receipts in GPUI.

## Try the core loop

Exit the running CyberSpine tray and resident before changing launch options.
Use a single revision for both clients and the resident. In a Windows
PowerShell terminal at the repo root, build the console resident and the
GPUI review client into the same directory. The GPUI client verifies the
resident against its sibling `cyberspine.exe`.

```powershell
cargo build --locked --release -p cyberspine-app
cargo build --locked --release --manifest-path crates/cyberspine-ui/host/Cargo.toml --target-dir ..\Builds\Cache\Cargo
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
   Check the reason in the resident terminal and the pending folder in
   `../Builds/Cache/Cargo/release/cyberspine-ui-preview.exe`.
3. Approve once. Check that Explorer opens the mapped folder and that GPUI
   displays a new receipt. Restart with the same arguments and confirm that
   the same receipt is visible without another request to Explorer.
4. Repeat and ignore the suggestion or let it expire. Check that the folder
   stays closed and no new execution receipt appears. Also try a lock
   preceded by an unmapped app and check that the resident stays quiet.
5. Close WinUI and check that its process exits while the resident keeps
   recording. Reopen WinUI and check that activity recorded while it was
   closed is visible.
6. With the previous card resolved, keep Notepad in the foreground for
   ten minutes, switch to one other app for 5 seconds to 2 minutes, then
   switch back to Notepad for at least 15 seconds. Check the reason in the
   resident terminal and the Notes folder on the GPUI confirmation card.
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

Formatting, strict workspace Clippy, and the workspace tests passed on Linux.
The integration tests verified that the pending proposal and its folder stay
the same in both trigger orders. The app and its test targets also passed a
Windows GNU compile check with the SQLite build set to use an external library.
The interactive Windows workflow, including the Explorer launch and the
WinUI/GPUI performance comparison, remains to be verified on a Windows PC.
Record the commit, observed activity and reason, user decision, and result
from an interactive run. See the [roadmap](docs/roadmap.md).
