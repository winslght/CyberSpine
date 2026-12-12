//! Unverified transport only. The trusted launcher must provision the token,
//! resolve the session SID and verify the server before sending any bytes.
use super::*;
use std::{
    fs::{File, OpenOptions},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT,
    },
    System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_REJECT_REMOTE_CLIENTS,
    },
};

fn name(sid: &str) -> io::Result<String> {
    if !sid.starts_with("S-1-") || !sid[4..].bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(format!(r"\\.\pipe\CyberSpine-{sid}"))
}

pub struct PipeListener(File);
pub struct Connection(File);

impl ReadServer<PipeListener> {
    /// Use the current interactive user's trusted SID, never request data.
    pub fn bind_legacy_pipe(sid: &str, token: [u8; 32], audit: Store) -> io::Result<Self> {
        let path: Vec<_> = name(sid)?.encode_utf16().chain([0]).collect();
        let acl: Vec<_> = format!("D:P(A;;GA;;;{sid})")
            .encode_utf16()
            .chain([0])
            .collect();
        let mut descriptor = null_mut();
        // SAFETY: both strings are NUL terminated. The allocated descriptor
        // lives through CreateNamedPipeW and is freed on either outcome.
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                acl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let attrs = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let handle = CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                4096,
                3000,
                &attrs,
            );
            let error = io::Error::last_os_error();
            LocalFree(descriptor);
            if handle == INVALID_HANDLE_VALUE {
                return Err(error);
            }
            Ok(Self {
                listener: PipeListener(File::from_raw_handle(handle)),
                token,
                audit: Mutex::new(audit),
                ui_token: None,
                timeout: FRAME_TIMEOUT,
            })
        }
    }
}

impl Listener for PipeListener {
    type Stream = Connection;
    fn accept(&self) -> io::Result<(Role, Connection)> {
        let pipe = self.0.try_clone()?;
        // SAFETY: live synchronous pipe handle, no OVERLAPPED state.
        if unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
                return Err(error);
            }
        }
        Ok((Role::Mcp, Connection(pipe)))
    }
}

impl Read for Connection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.0.read(bytes)
    }
}

impl Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.sync_all()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // SAFETY: disconnect before dropping the duplicate. The listener
        // retains the original handle across exchanges.
        unsafe {
            DisconnectNamedPipe(self.0.as_raw_handle());
        }
    }
}

pub struct PipePath {
    name: String,
    verify_server: fn(&File) -> io::Result<()>,
}

impl ReadClient<PipePath> {
    pub fn open_legacy_pipe(
        sid: &str,
        token: [u8; 32],
        verify_server: fn(&File) -> io::Result<()>,
    ) -> io::Result<Self> {
        Ok(Self {
            role: Role::Mcp,
            timeout: FRAME_TIMEOUT,
            endpoint: PipePath {
                name: name(sid)?,
                verify_server,
            },
            token,
        })
    }
}

impl Connector for PipePath {
    type Stream = File;
    fn connect(&self) -> io::Result<File> {
        let pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
            .open(&self.name)?;
        (self.verify_server)(&pipe)?;
        Ok(pipe)
    }
}

// Fail closed until the pipe adapter supports cancellable I/O.
impl FrameStream for File {
    fn set_remaining(&self, _: Duration) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl FrameStream for Connection {
    fn set_remaining(&self, remaining: Duration) -> io::Result<()> {
        self.0.set_remaining(remaining)
    }
}
