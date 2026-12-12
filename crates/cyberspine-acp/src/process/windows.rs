//! Windows build and runtime unverified. See docs/limb-containment.md.
use crate::limits::JobLimits;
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
        Err(io::ErrorKind::Other.into())
    } else {
        Ok(())
    }
}

/// SAFETY: caller transfers ownership of a fresh kernel handle on success.
unsafe fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        Err(io::ErrorKind::Other.into())
    } else {
        // SAFETY: checked handle, ownership transferred by caller.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}

impl Group {
    fn create(budget: &JobLimits) -> io::Result<Self> {
        // SAFETY: null attributes and name create a private non-inheritable
        // job. Transfer its sole handle to RAII before any fallible setup.
        let job = unsafe { owned(CreateJobObjectW(ptr::null(), ptr::null()))? };
        let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                    | JOB_OBJECT_LIMIT_JOB_MEMORY,
                ActiveProcessLimit: budget.processes,
                ..Default::default()
            },
            JobMemoryLimit: budget.memory_bytes,
            ..Default::default()
        };
        // SAFETY: live job and initialized buffer matching the class and size.
        check(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        })?;
        Ok(Self(job))
    }

    pub(super) fn spawn(command: &mut Command, budget: &JobLimits) -> io::Result<(Self, Child)> {
        let group = Self::create(budget)?;
        let mut child = Self::suspended(command)?;
        group.attach_or_kill(&mut child)?;
        Ok((group, child))
    }

    fn suspended(command: &mut Command) -> io::Result<Child> {
        command
            .creation_flags(CREATE_SUSPENDED)
            .spawn()
            .map_err(|e| e.kind().into())
    }

    fn attach_or_kill(&self, child: &mut Child) -> io::Result<()> {
        if self.attach(child).is_err() {
            // No resume or retry outside the job. Avoid waiting indefinitely
            // on a suspended process if termination itself was denied.
            if child.kill().is_ok() {
                let _ = child.wait();
            }
            return Err(io::ErrorKind::Other.into());
        }
        Ok(())
    }

    fn attach(&self, child: &Child) -> io::Result<()> {
        // SAFETY: both handles remain live. The primary thread cannot run
        // child code until ResumeThread below, strictly after assignment.
        check(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) })?;

        // Command closes the primary thread handle. Require a unique thread
        // in the suspended process and recheck ownership after OpenThread.
        // SAFETY: system thread snapshot, fresh handle transferred to RAII.
        let snapshot = unsafe { owned(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0))? };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut id = None;
        // SAFETY: live snapshot and writable entry with the required size.
        check(unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) })?;
        loop {
            if entry.th32OwnerProcessID == child.id() && id.replace(entry.th32ThreadID).is_some() {
                return Err(io::ErrorKind::Other.into());
            }
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            // SAFETY: same live snapshot and reset entry size.
            if unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) } == 0 {
                if io::Error::last_os_error().raw_os_error()
                    != Some(windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES as i32)
                {
                    return Err(io::ErrorKind::Other.into());
                }
                break;
            }
        }
        let id = id.ok_or(io::ErrorKind::Other)?;
        // SAFETY: request a non-inheritable handle and immediately own it.
        let thread = unsafe {
            owned(OpenThread(
                THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                0,
                id,
            ))?
        };
        // SAFETY: live thread handle with query access.
        if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != child.id() {
            return Err(io::ErrorKind::Other.into());
        }
        // SAFETY: verified job member, live handle with suspend/resume access.
        if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
            return Err(io::ErrorKind::Other.into());
        }
        Ok(())
    }

    pub(super) fn terminate(&self, _: &Child) -> bool {
        // SAFETY: this group owns the live job handle.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) != 0 }
    }
}

#[cfg(test)]
mod tests;
