# Task 253 · Resume a registered workspace after unlock

After unlocking Windows, you can ask CyberSpine to suggest the folder you registered for the app you were using before lock, review the suggestion, and approve it in the app. The confirmation-card trial is still available from About when the resident has one registered workspace.

## Try it on Windows

Use the Windows package from this revision. Exit the running tray and resident before switching between launch configurations. Replace the example executable names and directories with apps you use and existing absolute paths.

### Resume after unlock

Start the resident from the package directory in PowerShell and leave it running.

```powershell
.\cyberspine.exe --launch `
  --resume-workspace-for notepad.exe Notes 'C:\Work\Notes' `
  --resume-workspace-for WindowsTerminal.exe Terminal 'C:\Work\Terminal'
```

1. Keep one registered app in the foreground for at least a minute, then lock Windows. Leave it locked briefly so the resident records the lock. After unlocking, run `.\cyberspine.exe --resume-workspace` from a second terminal within five minutes of the recorded lock ending.
2. Open `.\cyberspine-ui-preview.exe` and check the workspace name under pending confirmations. Explorer should open the matching folder only after you approve. Repeat with the other app and check that the suggested folder changes. A lock preceded by an unregistered app should produce no suggestion.
3. The single-app launch configuration still uses `--workspace LABEL ABS_DIR --resume-workspace-after-lock APP.exe`.

### Confirmation-card trial

Use the original trial launch command with one registered directory.

```powershell
.\cyberspine-tray.exe --workspace 'Trial workspace' 'C:\Work\Notes'
```

Open CyberSpine, select About, then click 「【试用】试用确认卡」. Check the displayed folder and approve to open it. On a fresh trial, choose Ignore or wait 60 seconds and check the result without opening the folder. Restart with the same command to check that the results are still visible.

The trial button sends no workspace selection. With several app mappings configured, it reports that the trial workspace is unavailable. With one mapping, the trial and resume suggestion share the same pending confirmation. An open card stays in place until it is resolved or expires.

## Local delivery

The merge starts from `b9e569e` and integrates `6f0cbe2` as a merge commit. The local bundle exports `refs/heads/develop` at `/tmp/cyberspine-task253-merged.bundle`.

On Linux, `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` passed. The test run used shell pipefail while saving its output. The approval checks exercised both mapped folders and confirmed that the trial and a resume suggestion cannot replace each other's open card.

Windows desktop interaction, lock and unlock, and Explorer behavior still need a real Windows check.
