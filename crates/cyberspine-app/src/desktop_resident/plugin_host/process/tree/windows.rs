//! Attach the job and the exact pipe handles in CreateProcessW. A resident
//! killed during startup cannot leave a suspended child outside its job.
use super::{Command, io};
use std::{
    ffi::OsStr,
    fs::File,
    os::windows::{
        ffi::OsStrExt,
        io::{FromRawHandle, IntoRawHandle, OwnedHandle},
    },
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::SECURITY_ATTRIBUTES,
    System::{JobObjects::*, Pipes::CreatePipe, Threading::*},
};

pub(in super::super) struct Child {
    process: OwnedHandle,
    pub stdin: Option<File>,
    pub stdout: Option<File>,
    pub stderr: Option<File>,
}

impl Child {
    pub(in super::super) fn try_wait(&self) -> io::Result<Option<()>> {
        match unsafe { WaitForSingleObject(raw(&self.process), 0) } {
            WAIT_OBJECT_0 => Ok(Some(())),
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(in super::super) fn kill(&self) -> io::Result<()> {
        check(unsafe { TerminateProcess(raw(&self.process), 1) })
    }

    pub(in super::super) fn wait(&self) -> io::Result<()> {
        if unsafe { WaitForSingleObject(raw(&self.process), INFINITE) } == WAIT_OBJECT_0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

pub(in super::super) struct Tree(Option<OwnedHandle>);

impl Tree {
    pub(in super::super) fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
        // The OS owns the process tree. No child inherits the job handle.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        check(unsafe {
            SetInformationJobObject(
                raw(&job),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            )
        })?;

        let (child_in, parent_in) = pipe(true)?;
        let (parent_out, child_out) = pipe(false)?;
        let (parent_err, child_err) = pipe(false)?;
        let inherited = [raw(&child_in), raw(&child_out), raw(&child_err)];
        let jobs = [raw(&job)];
        let mut attributes = Attributes::new()?;
        // The kernel borrows these arrays until attributes are destroyed.
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, &inherited)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST as usize, &jobs)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of_val(&startup) as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = inherited;
        startup.lpAttributeList = attributes.list;
        let mut info = PROCESS_INFORMATION::default();

        let executable = wide(command.get_program());
        let cwd = wide(
            command
                .get_current_dir()
                .ok_or(io::ErrorKind::InvalidInput)?
                .as_os_str(),
        );
        let mut args = command_line(command);
        let mut env = environment(command);
        check(unsafe {
            CreateProcessW(
                executable.as_ptr(),
                args.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                env.as_mut_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        })?;

        let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
        drop(unsafe { OwnedHandle::from_raw_handle(info.hThread) });
        Ok((
            Child {
                process,
                stdin: Some(file(parent_in)),
                stdout: Some(file(parent_out)),
                stderr: Some(file(parent_err)),
            },
            Self(Some(job)),
        ))
    }

    pub(in super::super) fn kill(&mut self) {
        self.0.take();
    }
}

struct Attributes {
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    _storage: Vec<usize>,
}

impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        check(unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut bytes) })?;
        Ok(Self {
            list,
            _storage: storage,
        })
    }

    fn set(&mut self, key: usize, handles: &[HANDLE]) -> io::Result<()> {
        check(unsafe {
            UpdateProcThreadAttribute(
                self.list,
                0,
                key,
                handles.as_ptr().cast(),
                size_of_val(handles),
                null_mut(),
                null_mut(),
            )
        })
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.list) };
    }
}

fn pipe(child_reads: bool) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let (mut read, mut write) = (null_mut(), null_mut());
    check(unsafe { CreatePipe(&mut read, &mut write, &attrs, 0) })?;
    let ends = unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    };
    check(unsafe {
        SetHandleInformation(
            if child_reads { write } else { read },
            HANDLE_FLAG_INHERIT,
            0,
        )
    })?;
    Ok(ends)
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    use std::os::windows::io::AsRawHandle;
    handle.as_raw_handle()
}

fn file(handle: OwnedHandle) -> File {
    unsafe { File::from_raw_handle(handle.into_raw_handle()) }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn environment(command: &Command) -> Vec<u16> {
    // Command contains only the explicit environment allowlist. Windows expects
    // a sorted, double-NUL-terminated UTF-16 environment block.
    let mut items: Vec<_> = command
        .get_envs()
        .filter_map(|(key, value)| Some((key, value?)))
        .collect();
    items.sort_unstable_by_key(|(key, _)| key.to_ascii_uppercase());
    let mut env = Vec::new();
    for (key, value) in items {
        env.extend(
            key.encode_wide()
                .chain([b'=' as u16])
                .chain(value.encode_wide())
                .chain([0]),
        );
    }
    if env.is_empty() {
        env.push(0);
    }
    env.push(0);
    env
}

fn command_line(command: &Command) -> Vec<u16> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    let mut line = Vec::new();
    for arg in std::iter::once(command.get_program()).chain(command.get_args()) {
        if !line.is_empty() {
            line.push(b' ' as u16);
        }
        // Windows C-runtime argv rules for quotes and adjacent backslashes.
        line.push(QUOTE);
        let mut slashes = 0;
        for unit in arg.encode_wide() {
            if unit == BACKSLASH {
                slashes += 1;
                continue;
            }
            line.extend(std::iter::repeat_n(BACKSLASH, slashes));
            if unit == QUOTE {
                line.extend(std::iter::repeat_n(BACKSLASH, slashes + 1));
            }
            line.push(unit);
            slashes = 0;
        }
        line.extend(std::iter::repeat_n(BACKSLASH, slashes * 2));
        line.push(QUOTE);
    }
    line.push(0);
    line
}
