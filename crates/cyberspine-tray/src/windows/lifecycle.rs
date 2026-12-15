use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Write},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::{Child, Command, Stdio},
    ptr::{from_ref, null},
};

use crate::resident_launch::resident_command;
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
    },
};

pub(super) struct ProcessJob(OwnedHandle);

impl ProcessJob {
    pub(super) fn new() -> io::Result<Self> {
        // SAFETY: null arguments create a private, non-inheritable job.
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: transfer the fresh handle once.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(handle) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the handle and matching structure stay live for the call.
        if unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                from_ref(&limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    pub(super) fn spawn(&self, command: &mut Command) -> io::Result<Child> {
        let mut child = command.spawn()?;
        // SAFETY: both handles are live. The resident is waiting on stdin.
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) } == 0 {
            let error = io::Error::last_os_error();
            if child.try_wait()?.is_none() {
                child.kill()?;
            } else {
                return Ok(child);
            }
            return Err(error);
        }
        Ok(child)
    }

    pub(super) fn resident(&self, image: &Path, log: &File, args: &[&OsStr]) -> io::Result<Child> {
        let mut child = self.spawn(
            resident_command(image, args)
                .current_dir(image.parent().ok_or(io::ErrorKind::InvalidInput)?)
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::piped())
                .stdout(log.try_clone()?)
                .stderr(log.try_clone()?),
        )?;
        child
            .stdin
            .as_mut()
            .expect("managed stdin")
            .write_all(&[1])?;
        Ok(child)
    }
}

pub(super) fn stop_resident(mut child: Child) -> io::Result<bool> {
    // EOF asks the resident to stop polling and drain its existing workers.
    drop(child.stdin.take());
    // SAFETY: the child handle stays live. Keep shutdown bounded.
    match unsafe { WaitForSingleObject(child.as_raw_handle(), 5_000) } {
        WAIT_OBJECT_0 => child.wait().map(|_| true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

// Exit codes from the sibling's private --tray-resident entry point.
pub(super) fn failure_label(code: Option<i32>) -> &'static str {
    match code {
        Some(3) => "已有后台程序进程（请先退出旧版本）",
        Some(10) => "后台程序启动管道不可用",
        Some(11) => "后台程序初始化失败",
        Some(12) => "后台程序 IPC 绑定失败",
        Some(13) => "后台程序 IPC 发现文件发布失败",
        Some(14) => "后台程序运行错误",
        _ => "后台程序进程意外退出",
    }
}
