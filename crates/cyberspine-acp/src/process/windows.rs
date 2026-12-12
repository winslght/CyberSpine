//! Uncompiled Windows implementation. See docs/limb-containment.md.
use std::{
    io,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Child, Command},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*},
};

pub(super) struct Group(OwnedHandle);

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// SAFETY: caller transfers ownership of a fresh kernel handle on success.
unsafe fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: checked handle, ownership transferred by caller.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}

impl Group {
    pub(super) fn spawn(command: &mut Command) -> io::Result<(Self, Child)> {
        // SAFETY: unnamed, non-inheritable job. The limit buffer is live
        // and sized for the requested information class.
        let job = unsafe {
            let job = owned(CreateJobObjectW(ptr::null(), ptr::null()))?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            check(SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            ))?;
            job
        };
        let mut child = command.creation_flags(CREATE_SUSPENDED).spawn()?;
        let group = Self(job);
        if let Err(error) = group.attach(&child) {
            child.kill()?;
            child.wait()?;
            return Err(error);
        }
        Ok((group, child))
    }

    fn attach(&self, child: &Child) -> io::Result<()> {
        // SAFETY: live job and process handles. std Command retains no
        // accessible primary thread handle, so locate the suspended thread
        // and verify ownership again after opening it.
        unsafe {
            check(AssignProcessToJobObject(
                self.0.as_raw_handle(),
                child.as_raw_handle(),
            ))?;
            let snapshot = owned(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0))?;
            let mut entry = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            check(Thread32First(snapshot.as_raw_handle(), &mut entry))?;
            while entry.th32OwnerProcessID != child.id() {
                check(Thread32Next(snapshot.as_raw_handle(), &mut entry))?;
            }
            let thread = owned(OpenThread(
                THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                0,
                entry.th32ThreadID,
            ))?;
            if GetProcessIdOfThread(thread.as_raw_handle()) != child.id()
                || ResumeThread(thread.as_raw_handle()) != 1
            {
                return Err(io::Error::other("failed to resume job member"));
            }
        }
        Ok(())
    }

    pub(super) fn terminate(&self, _: &Child) -> bool {
        // SAFETY: this group owns the live job handle.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) != 0 }
    }
}
