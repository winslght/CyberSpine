# Windows handoff

On `develop`, WinUI 3 shows the Rust resident's activity and judgments.
The first help scenario is reopening a registered workspace after an observed
unlock. Review the offer and its receipt in GPUI.

## Try the core loop

Exit the running CyberSpine tray and resident before changing launch options.
Use a single revision for both clients and the resident. In a Windows
PowerShell terminal at the repo root, build the console resident and the
GPUI review client into the same directory. The GPUI client verifies the
resident against its sibling `cyberspine.exe`.

```powershell
cargo build --locked --release -p cyberspine-app
cargo build --locked --release --manifest-path crates/cyberspine-ui/host/Cargo.toml --target-dir target
```

Replace the examples with existing local folders and applications. Leave
this terminal running. The launch flag enables the automatic suggestion
after a recorded unlock.

```powershell
.\target\release\cyberspine.exe --launch `
  --suggest-workspace-on-unlock `
  --resume-workspace-for notepad.exe Notes 'C:\Work\Notes' `
  --resume-workspace-for WindowsTerminal.exe Terminal 'C:\Work\Terminal'
```

1. In a second PowerShell 7 terminal, build and open the
   [WinUI client](docs/winui3-client.md#构建与启动) using the full path to
   `target/release/cyberspine.exe`. Switch between your real apps and check
   that the overview and timeline reflect the observed activity.
2. Keep one mapped app in the foreground continuously for at least one minute.
   Lock the session briefly so the resident records it, then unlock it.
   Check the reason in the resident terminal and the pending folder in
   `target/release/cyberspine-ui-preview.exe`.
3. Approve once. Check that Explorer opens the mapped folder and that GPUI
   displays a new receipt. Restart with the same arguments and confirm that
   the same receipt is visible without another request to Explorer.
4. Repeat and ignore the suggestion or let it expire. Check that the folder
   stays closed and no new execution receipt appears. Also try a lock
   preceded by an unmapped app and check that the resident stays quiet.
5. Close WinUI and check that its process exits while the resident keeps
   recording. Reopen WinUI and check that activity recorded while it was
   closed is visible.

For a manual offer, leave off `--suggest-workspace-on-unlock` and run
`cyberspine.exe --resume-workspace` within five minutes of the recorded
unlock. A single-app mapping can instead be configured with
`--workspace LABEL ABS_DIR --resume-workspace-after-lock APP.exe`.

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

Record the commit, the observed activity and reason, the user decision, and
the result from one interactive run. The merged implementation is available
for trial. The full Windows workflow and the WinUI/GPUI performance comparison
remain acceptance work in the [roadmap](docs/roadmap.md).
