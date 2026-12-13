//! Unverified Windows transport. The trusted launcher supplies the interactive
//! user SID, independent installation tokens and the server identity check.
use super::*;
use std::{
    cell::Cell,
    fs::{File, OpenOptions},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    ptr::{null, null_mut},
    sync::Arc,
    thread::sleep,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING,
        INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT,
    },
    System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
        GetNamedPipeClientSessionId, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS,
        SetNamedPipeHandleState,
    },
    System::RemoteDesktop::ProcessIdToSessionId,
};

pub type Server = ReadServer<PipeListener>;
pub type Client = ReadClient<PipePath>;

pub struct PipeListener {
    endpoints: Mutex<[(Role, Arc<File>); 2]>,
    server_session: u32,
}

fn session(pid: u32) -> Option<u32> {
    let mut id = 0;
    // SAFETY: the output is a live writable DWORD for this synchronous call.
    let ok = unsafe { ProcessIdToSessionId(pid, &mut id) };
    (ok != 0 && id != u32::MAX).then_some(id)
}

impl Server {
    /// Supply a trusted user SID and two independent 32-byte random tokens
    /// persisted by the launcher. Both endpoints grant access to the same SID.
    pub fn bind_pipe(sid: &str, mcp: Token, ui: Token, audit: Store) -> io::Result<Self> {
        if authenticated(&mcp, &ui) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        audit
            .verify_audit_chain()
            .map_err(|_| io::Error::other("Invalid IPC audit"))?;
        let server_session = session(std::process::id()).ok_or(io::ErrorKind::PermissionDenied)?;
        let acl = pipe::user_acl(sid)?;
        let endpoints = [
            (Role::Ui, create(&acl, Role::Ui, &ui)?),
            (Role::Mcp, create(&acl, Role::Mcp, &mcp)?),
        ];
        Ok(Self {
            listener: PipeListener {
                endpoints: Mutex::new(endpoints),
                server_session,
            },
            token: mcp,
            ui_token: Some(ui),
            audit: Mutex::new(audit),
            timeout: FRAME_TIMEOUT,
            ask: None,
            seen_asks: Mutex::new(std::collections::VecDeque::new()),
            shed: Default::default(),
        })
    }
}

fn create(acl: &str, role: Role, token: &Token) -> io::Result<Arc<File>> {
    let acl: Vec<_> = acl.encode_utf16().chain([0]).collect();
    let path: Vec<_> = pipe::name(role, token).encode_utf16().chain([0]).collect();
    let mut descriptor = null_mut();
    // SAFETY: Both strings are NUL terminated. The
    // descriptor lives through creation. File takes the sole valid handle.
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
        // SAFETY: path is terminated and attrs borrows the live descriptor.
        let handle = CreateNamedPipeW(
            path.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
            1,
            65536,
            4096,
            3000,
            &attrs,
        );
        let error = io::Error::last_os_error();
        // SAFETY: release the converted descriptor once, even on create failure.
        LocalFree(descriptor);
        if handle == INVALID_HANDLE_VALUE {
            return Err(error);
        }
        // SAFETY: transfer sole ownership of the valid pipe handle to File.
        Ok(Arc::new(File::from_raw_handle(handle)))
    }
}

impl Listener for PipeListener {
    type Stream = Connection;

    fn identity(&self, stream: &Connection) -> PeerIdentity {
        // The stream holds the instance until disconnect. PID lookup alone
        // could refer to a recycled PID, so require the pipe session too.
        let handle = stream.file.as_raw_handle();
        let mut pid = 0;
        // SAFETY: live server handle and writable DWORD, borrowed synchronously.
        let ok = unsafe { GetNamedPipeClientProcessId(handle, &mut pid) };
        let pid = (ok != 0 && pid != 0).then_some(pid);
        let mut id = 0;
        // SAFETY: same connected handle and a separate live DWORD output.
        let ok = unsafe { GetNamedPipeClientSessionId(handle, &mut id) };
        let pipe_session_id = (ok != 0 && id != u32::MAX).then_some(id);
        PeerIdentity {
            boundary: admission::Boundary::NamedPipe {
                server_session: self.server_session,
            },
            facts: admission::Facts {
                pid,
                session_id: pid.and_then(session),
                pipe_session_id,
                ..admission::Facts::default()
            },
        }
    }

    fn accept(&self) -> io::Result<(Role, Connection)> {
        self.accept_with_priority(Role::Ui)
    }

    fn accept_for_serve(&self, preferred: Role) -> io::Result<(Role, Connection)> {
        self.accept_with_priority(preferred)
    }
}

impl PipeListener {
    fn accept_with_priority(&self, preferred: Role) -> io::Result<(Role, Connection)> {
        let endpoints = self
            .endpoints
            .lock()
            .map_err(|_| io::Error::other("IPC listener unavailable"))?;
        let [ui, mcp] = &*endpoints;
        let endpoints = match preferred {
            Role::Ui => [ui, mcp],
            Role::Mcp => [mcp, ui],
        };
        loop {
            for (role, file) in endpoints {
                // Only the listener can issue a new reference. A live exchange
                // owns the instance until Drop has disconnected it.
                if Arc::strong_count(file) != 1 {
                    continue;
                }
                // SAFETY: synchronous nonblocking handle retained by listener.
                if unsafe { ConnectNamedPipe(file.as_raw_handle(), null_mut()) } != 0 {
                    // NOWAIT success after disconnect means listening again.
                    continue;
                }
                let err = io::Error::last_os_error();
                match err.raw_os_error().map(|e| e as u32) {
                    Some(ERROR_PIPE_CONNECTED) => {
                        return Ok((*role, Connection::new(file.clone(), true)));
                    }
                    Some(ERROR_PIPE_LISTENING) => continue,
                    Some(ERROR_NO_DATA) => {
                        // Client opened and closed before accept.
                        disconnect(file)?;
                    }
                    _ => return Err(err),
                }
            }
            sleep(Duration::from_millis(10));
        }
    }
}

fn disconnect(file: &File) -> io::Result<()> {
    // SAFETY: caller owns the server instance for this exchange.
    if unsafe { DisconnectNamedPipe(file.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub struct PipePath {
    name: String,
    verify_server: fn(&File) -> io::Result<()>,
}

impl Client {
    /// The callback must authenticate the resident on this handle before
    /// any token is sent. Never select a role from untrusted request data.
    pub fn open_pipe(role: Role, token: Token, verify_server: fn(&File) -> io::Result<()>) -> Self {
        Self {
            role,
            timeout: FRAME_TIMEOUT,
            endpoint: PipePath {
                name: pipe::name(role, &token),
                verify_server,
            },
            token,
        }
    }
}

impl Connector for PipePath {
    type Stream = Connection;
    fn connect(&self) -> io::Result<Connection> {
        let start = Instant::now();
        let file = loop {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
                .open(&self.name)
            {
                Ok(file) => break file,
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    pause(start, FRAME_TIMEOUT)?
                }
                Err(e) => return Err(e),
            }
        };
        (self.verify_server)(&file)?;
        // SAFETY: live client handle and mode pointer, no optional parameters.
        if unsafe { SetNamedPipeHandleState(file.as_raw_handle(), &PIPE_NOWAIT, null(), null()) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Connection::new(Arc::new(file), false))
    }
}

fn pause(start: Instant, budget: Duration) -> io::Result<()> {
    let remaining = budget.saturating_sub(start.elapsed());
    if remaining.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    sleep(remaining.min(Duration::from_millis(1)));
    if start.elapsed() >= budget {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(())
}

pub struct Connection {
    file: Arc<File>,
    server: bool,
    remaining: Cell<Duration>,
}

impl Connection {
    fn new(file: Arc<File>, server: bool) -> Self {
        Self {
            file,
            server,
            remaining: Cell::new(FRAME_TIMEOUT),
        }
    }
}

impl FrameStream for Connection {
    fn set_remaining(&self, remaining: Duration) -> io::Result<()> {
        self.remaining.set(remaining);
        Ok(())
    }
}

impl Read for Connection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let start = Instant::now();
        loop {
            match self.file.as_ref().read(bytes) {
                Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => {
                    pause(start, self.remaining.get())?
                }
                result => return result,
            }
        }
    }
}

impl Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let start = Instant::now();
        loop {
            match self.file.as_ref().write(bytes) {
                Ok(0) if !bytes.is_empty() => pause(start, FRAME_TIMEOUT)?,
                result => return result,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.server {
            return Ok(());
        }
        // DisconnectNamedPipe discards unread output. Avoid unbounded
        // FlushFileBuffers by waiting a bounded time for the one-shot client
        // to close its end. Close alone cannot prove delivery.
        self.remaining.set(FRAME_TIMEOUT);
        match self.read(&mut [0]) {
            Ok(0) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            Err(e) => Err(e),
            Ok(_) => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if self.server {
            let _ = disconnect(&self.file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_agent::Agent;
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;

    fn same_process(file: &File) -> io::Result<()> {
        let mut pid = 0;
        // SAFETY: the open client handle and output pointer remain live.
        if unsafe { GetNamedPipeServerProcessId(file.as_raw_handle(), &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid != std::process::id() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires a Windows test account with CYBERSPINE_TEST_USER_SID"]
    fn first_instance_and_both_roles() {
        let sid = std::env::var("CYBERSPINE_TEST_USER_SID").unwrap();
        let mut mcp = [0; 32];
        let mut ui = [0; 32];
        getrandom::fill(&mut mcp).unwrap();
        getrandom::fill(&mut ui).unwrap();
        let bind = |other| Server::bind_pipe(&sid, mcp, other, Store::open_in_memory().unwrap());
        assert!(bind(mcp).is_err());
        let server = bind(ui).unwrap();
        assert!(bind(ui).is_err());
        let ui_client = Client::open_pipe(Role::Ui, ui, same_process);
        let mcp_client = Client::open_pipe(Role::Mcp, mcp, same_process);
        let (done, finished) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
            for _ in 0..4 {
                server.serve_one(&agent.provider()).unwrap();
            }
            assert_eq!(agent.verify_audit().unwrap(), 1);
            assert_eq!(
                server.audit.lock().unwrap().verify_audit_chain().unwrap(),
                4
            );
            done.send(()).unwrap();
        });
        assert!(ui_client.probe());
        let mut wrong_token = Client::open_pipe(Role::Ui, ui, same_process);
        wrong_token.token = mcp;
        assert!(!wrong_token.probe());
        assert!(!mcp_client.probe());
        assert!(mcp_client.sensors().is_some());
        finished.recv_timeout(Duration::from_secs(10)).unwrap();
        worker.join().unwrap();
    }

    #[test]
    #[ignore = "requires a Windows test account with CYBERSPINE_TEST_USER_SID"]
    fn real_pipe_refuses_mismatched_expected_session() {
        let sid = std::env::var("CYBERSPINE_TEST_USER_SID").unwrap();
        let mut mcp = [0; 32];
        let mut ui = [0; 32];
        getrandom::fill(&mut mcp).unwrap();
        getrandom::fill(&mut ui).unwrap();
        let mut server =
            Server::bind_pipe(&sid, mcp, ui, Store::open_in_memory().unwrap()).unwrap();
        let actual = server.listener.server_session;
        // Only the expected value is synthetic. Keep the client, handle,
        // token, identity lookups and admission path real.
        server.listener.server_session ^= 1;
        let client = Client::open_pipe(Role::Ui, ui, same_process);
        let (done, finished) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let (role, mut stream) = server.listener.accept().unwrap();
            let peer = server.listener.identity(&stream);
            assert_eq!(peer.facts.pid, Some(std::process::id()));
            assert_eq!(peer.facts.session_id, Some(actual));
            assert_eq!(peer.facts.pipe_session_id, Some(actual));
            assert!(
                matches!(server.authorize(&mut stream, role, &peer, server.timeout, Instant::now),
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied)
            );
            done.send(()).unwrap();
        });
        assert!(!client.probe());
        finished.recv_timeout(Duration::from_secs(10)).unwrap();
        worker.join().unwrap();
    }
}
