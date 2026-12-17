use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    process::Child,
};

use crate::{
    MenuEntry, open_status_window_entry,
    status_window::{
        StatusWindowReading, WINDOW_EXECUTABLE, WindowFailure, WindowOpening, WindowSettings,
        launch_command, window_image,
    },
};

use super::diagnostics;

pub(super) struct WindowLauncher {
    opening: WindowOpening,
    winui: PathBuf,
    children: Vec<Child>,
    failure: Option<WindowFailure>,
}

impl WindowLauncher {
    pub(super) fn new(tray: &Path) -> Self {
        Self {
            opening: WindowOpening::from_settings(WindowSettings::read()),
            winui: window_image(tray),
            children: Vec::new(),
            failure: None,
        }
    }

    pub(super) fn refresh_settings(&mut self) {
        let opening = WindowOpening::from_settings(WindowSettings::read());
        if self.opening != opening {
            self.opening = opening;
            self.failure = None;
        }
    }

    pub(super) fn status(&self) -> (StatusWindowReading, MenuEntry, Option<WindowFailure>) {
        use StatusWindowReading::*;

        let allowed = self.opening.allows_opening();
        let failure = if allowed {
            self.failure.or_else(|| {
                check_window_image(&self.winui)
                    .err()
                    .map(|error| image_failure(&error))
            })
        } else {
            None
        };
        let reading = self.opening.reading(failure);
        let mut entry = open_status_window_entry(allowed);
        entry.label = match reading {
            OpeningDisabled => "已关闭从托盘打开窗口",
            SettingsUnreadable => "读不到托盘设置，请重启 CyberSpine",
            _ => failure.map_or(entry.label, WindowFailure::menu_label),
        };
        (reading, entry, failure)
    }

    pub(super) fn children(&self) -> &[Child] {
        &self.children
    }

    pub(super) fn open_requested(&mut self, log: &File) -> bool {
        if !self.opening.allows_opening() {
            return false;
        }
        // A live PID can already have closed its window. Let the frontend
        // resolve every open request against the instance that owns the window.
        self.failure = None;
        let result = check_window_image(&self.winui)
            .map_err(|error| (image_failure(&error), error))
            .and_then(|()| {
                diagnostics::record(
                    log,
                    format_args!("Opening status window: {WINDOW_EXECUTABLE}"),
                );
                launch_command(&self.winui)
                    .spawn()
                    .map_err(|error| (WindowFailure::Start, error))
            });
        match result {
            Ok(child) => self.children.push(child),
            Err((failure, error)) => {
                diagnostics::record(
                    log,
                    format_args!(
                        "Cannot open sibling {WINDOW_EXECUTABLE} ({}, OS error {:?})",
                        error.kind(),
                        error.raw_os_error()
                    ),
                );
                self.failure = Some(failure);
            }
        }
        true
    }

    pub(super) fn child_exited(&mut self, index: usize, log: &File) -> bool {
        let mut child = self.children.remove(index);
        let code = child.wait().ok().and_then(|status| status.code());
        // The WinUI launch process already explained an activation failure (2).
        if matches!(code, Some(0 | 2)) {
            return false;
        }
        diagnostics::record(
            log,
            format_args!("Status window stopped: {WINDOW_EXECUTABLE} ({code:?})"),
        );
        if self.opening.allows_opening() {
            self.failure = Some(WindowFailure::Exited);
        }
        true
    }
}

fn check_window_image(image: &Path) -> io::Result<()> {
    if !image.metadata()?.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(())
}

fn image_failure(error: &io::Error) -> WindowFailure {
    if error.kind() == io::ErrorKind::NotFound {
        WindowFailure::Missing
    } else {
        WindowFailure::Unreadable
    }
}
