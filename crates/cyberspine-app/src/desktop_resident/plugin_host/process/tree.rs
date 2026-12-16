use std::{io, process::Command};

#[cfg(unix)]
pub(super) use std::process::Child;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub(super) use linux::Tree;

#[cfg(all(unix, not(target_os = "linux")))]
pub(super) struct Tree {
    group: Option<libc::pid_t>,
}

#[cfg(all(unix, not(target_os = "linux")))]
impl Tree {
    pub(super) fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
        use std::os::unix::process::CommandExt;
        let child = command.process_group(0).spawn()?;
        let group = Some(child.id() as libc::pid_t);
        Ok((child, Self { group }))
    }

    pub(super) fn kill(&mut self) {
        if let Some(group) = self.group.take() {
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }
}

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(super) use windows::{Child, Tree};
