#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::RunEntry;

/// Read or change the same current-user startup registration as the tray menu.
#[cfg(windows)]
pub fn sign_in_startup(
    launcher: &std::path::Path,
    previous: Option<MenuState>,
    click: Option<Click>,
) -> MenuState {
    let tray = launcher.with_file_name("cyberspine-tray.exe");
    let mut registration = RunEntry {
        tray: &tray,
        launcher,
    };
    match click {
        Some(click) => MenuState::click(click, &mut registration),
        None => MenuState::read(&registration, previous),
    }
}

const RUN_LIMIT: usize = 260;

pub(crate) enum Entry {
    Missing,
    Command(String),
    Invalid,
}

pub(crate) trait Registration {
    fn read(&self) -> Result<Entry, &'static str>;
    fn expected_command(&self) -> Result<String, &'static str>;
    fn write(&mut self, command: &str) -> Result<(), &'static str>;
    fn remove(&mut self) -> Result<(), &'static str>;
}

fn startup_command(tray: &str, launcher: &str) -> Option<String> {
    if [tray, launcher]
        .iter()
        .any(|path| path.is_empty() || path.contains(['"', '\0']))
    {
        return None;
    }
    let command = format!(r#""{tray}" --launch-resident "{launcher}""#);
    (command.encode_utf16().count() <= RUN_LIMIT).then_some(command)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Enabled,
    Disabled,
    Mismatch,
}

fn status(registration: &impl Registration) -> Result<Status, &'static str> {
    match registration.read()? {
        Entry::Missing => Ok(Status::Disabled),
        Entry::Invalid => Ok(Status::Mismatch),
        Entry::Command(command) if command == registration.expected_command()? => {
            Ok(Status::Enabled)
        }
        Entry::Command(_) => Ok(Status::Mismatch),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    Enable,
    Disable,
    Repair,
}

impl Change {
    fn target(self) -> Status {
        match self {
            Self::Enable | Self::Repair => Status::Enabled,
            Self::Disable => Status::Disabled,
        }
    }

    fn apply(self, registration: &mut impl Registration) -> Result<Status, &'static str> {
        match self {
            Self::Enable | Self::Repair => {
                let command = registration.expected_command()?;
                registration.write(&command)?;
            }
            Self::Disable => registration.remove()?,
        }
        let observed = status(registration)?;
        if observed == self.target() {
            Ok(observed)
        } else {
            Err("登记回读与请求不符")
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Click {
    Change(Change),
    Refresh,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuState {
    Observed(Status),
    Unavailable(&'static str),
    Retry(Change, &'static str),
}

impl MenuState {
    pub(crate) fn read(registration: &impl Registration, previous: Option<Self>) -> Self {
        status(registration)
            .map_or_else(Self::Unavailable, Self::Observed)
            .with_retry(previous)
    }

    /// Keep a failed operation visible alongside a fresh read until its target is verified.
    pub fn with_retry(self, previous: Option<Self>) -> Self {
        // Keep the explicit retry available until a read verifies the requested state.
        if let Some(Self::Retry(change, reason)) = previous
            && self != Self::Observed(change.target())
        {
            let reason = match self {
                Self::Unavailable(reason) => reason,
                _ => reason,
            };
            return Self::Retry(change, reason);
        }
        self
    }

    pub(crate) fn click(click: Click, registration: &mut impl Registration) -> Self {
        match click {
            Click::Refresh => Self::read(registration, None),
            Click::Change(change) => change
                .apply(registration)
                .map_or_else(|reason| Self::Retry(change, reason), Self::Observed),
        }
    }

    pub fn row(self) -> (String, Click) {
        let (label, change) = match self {
            Self::Observed(Status::Enabled) => ("开机自启：已启用（点击关闭）", Change::Disable),
            Self::Observed(Status::Disabled) => ("开机自启：未启用（点击启用）", Change::Enable),
            Self::Observed(Status::Mismatch) => {
                ("开机自启：登记路径或命令不匹配（点击修复）", Change::Repair)
            }
            Self::Unavailable(reason) => {
                return (
                    format!("开机自启：不可用（{reason}，点击重读）"),
                    Click::Refresh,
                );
            }
            Self::Retry(change, reason) => {
                let retry = match change {
                    Change::Enable => "启用",
                    Change::Disable => "关闭",
                    Change::Repair => "修复",
                };
                return (
                    format!("开机自启：{retry}未完成（{reason}，点击重试{retry}）"),
                    Click::Change(change),
                );
            }
        };
        (label.into(), Click::Change(change))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAY: &str = r"C:\Program Files\脊柱\cyberspine-tray.exe";
    const LAUNCHER: &str = r"C:\Program Files\脊柱\CyberSpineResident.exe";
    const COMMAND: &str = r#""C:\Program Files\脊柱\cyberspine-tray.exe" --launch-resident "C:\Program Files\脊柱\CyberSpineResident.exe""#;
    const READ_FAILED: &str = "注册表读取失败";
    const WRITE_FAILED: &str = "注册表写入失败";

    struct FakeRunEntry {
        entry: Entry,
        fail_read: bool,
        fail_write: bool,
        ignore_write: bool,
    }

    impl FakeRunEntry {
        fn new(entry: Entry) -> Self {
            Self {
                entry,
                fail_read: false,
                fail_write: false,
                ignore_write: false,
            }
        }
    }

    impl Registration for FakeRunEntry {
        fn read(&self) -> Result<Entry, &'static str> {
            if self.fail_read {
                return Err(READ_FAILED);
            }
            Ok(match &self.entry {
                Entry::Missing => Entry::Missing,
                Entry::Invalid => Entry::Invalid,
                Entry::Command(command) => Entry::Command(command.clone()),
            })
        }

        fn expected_command(&self) -> Result<String, &'static str> {
            Ok(startup_command(TRAY, LAUNCHER).unwrap())
        }

        fn write(&mut self, command: &str) -> Result<(), &'static str> {
            if self.fail_write {
                return Err(WRITE_FAILED);
            }
            if !self.ignore_write {
                self.entry = Entry::Command(command.to_owned());
            }
            Ok(())
        }

        fn remove(&mut self) -> Result<(), &'static str> {
            self.entry = Entry::Missing;
            Ok(())
        }
    }

    #[test]
    fn uses_cli_command_format_and_utf16_limit() {
        assert_eq!(startup_command(TRAY, LAUNCHER).as_deref(), Some(COMMAND));
        let overhead = startup_command("x", LAUNCHER)
            .unwrap()
            .encode_utf16()
            .count()
            - 1;
        let path = "x".repeat(RUN_LIMIT - overhead);
        assert!(startup_command(&path, LAUNCHER).is_some());
        assert!(startup_command(&format!("{}😀", &path[1..]), LAUNCHER).is_none());
        assert!(startup_command("a\"b", LAUNCHER).is_none());
    }

    #[test]
    fn live_registration_maps_to_label_action_and_verified_next_state() {
        for (entry, label, change, next) in [
            (
                Entry::Missing,
                "开机自启：未启用（点击启用）",
                Change::Enable,
                Status::Enabled,
            ),
            (
                Entry::Command(COMMAND.into()),
                "开机自启：已启用（点击关闭）",
                Change::Disable,
                Status::Disabled,
            ),
            (
                Entry::Command(COMMAND.replace("Program Files", "Old Install")),
                "开机自启：登记路径或命令不匹配（点击修复）",
                Change::Repair,
                Status::Enabled,
            ),
            (
                Entry::Invalid,
                "开机自启：登记路径或命令不匹配（点击修复）",
                Change::Repair,
                Status::Enabled,
            ),
        ] {
            let mut registry = FakeRunEntry::new(entry);
            let observed = MenuState::read(&registry, None);
            let (actual_label, click) = observed.row();
            assert_eq!(actual_label, label);
            assert_eq!(click, Click::Change(change));
            assert_eq!(
                MenuState::click(click, &mut registry),
                MenuState::Observed(next)
            );
            assert_eq!(status(&registry), Ok(next));
        }
    }

    #[test]
    fn write_and_verification_failures_retry_the_same_operation() {
        let mut registry = FakeRunEntry::new(Entry::Invalid);
        registry.fail_write = true;
        let mismatch = MenuState::read(&registry, None);
        let click = mismatch.row().1;
        let failed = MenuState::click(click, &mut registry);
        assert_eq!(
            failed.row(),
            (
                "开机自启：修复未完成（注册表写入失败，点击重试修复）".into(),
                click
            )
        );
        assert_eq!(MenuState::read(&registry, Some(failed)), failed);

        registry.fail_write = false;
        registry.ignore_write = true;
        let failed = MenuState::click(failed.row().1, &mut registry);
        assert_eq!(
            failed,
            MenuState::Retry(Change::Repair, "登记回读与请求不符")
        );
        registry.ignore_write = false;
        assert_eq!(
            MenuState::click(failed.row().1, &mut registry),
            MenuState::Observed(Status::Enabled)
        );
    }

    #[test]
    fn unreadable_status_retries_only_read_and_failed_readback_never_reports_success() {
        let mut registry = FakeRunEntry::new(Entry::Missing);
        let disabled = MenuState::read(&registry, None);
        registry.fail_read = true;
        let unavailable = MenuState::read(&registry, Some(disabled));
        assert_eq!(
            unavailable.row(),
            (
                "开机自启：不可用（注册表读取失败，点击重读）".into(),
                Click::Refresh
            )
        );
        assert_eq!(MenuState::click(Click::Refresh, &mut registry), unavailable);
        assert!(matches!(registry.entry, Entry::Missing));

        let failed = MenuState::click(disabled.row().1, &mut registry);
        assert_eq!(failed, MenuState::Retry(Change::Enable, READ_FAILED));
        registry.fail_read = false;
        assert_eq!(
            MenuState::read(&registry, Some(failed)),
            MenuState::Observed(Status::Enabled)
        );
    }
}
