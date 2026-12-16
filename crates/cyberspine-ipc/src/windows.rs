//! Unverified Windows transport. The trusted launcher supplies the interactive
//! user SID and independent installation tokens.
use super::*;
pub use crate::pipe::BindPipeError;
mod approval_context;
mod discovery;
mod verifier;
pub use discovery::{
    PublishedUiToken, current_user_sid, desktop_data_path, publish_ui_token, read_ui_token,
    ui_publication_in_use,
};
use std::{
    cell::Cell,
    fs::{File, OpenOptions},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::{null, null_mut},
    sync::Arc,
    thread::sleep,
};
pub use verifier::resident_image_verifier;
use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_LISTENING, ERROR_PIPE_NOT_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        GetTokenInformation, PSID, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT,
    },
    System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
        GetNamedPipeClientSessionId, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS,
        SetNamedPipeHandleState,
    },
    System::RemoteDesktop::ProcessIdToSessionId,
    System::Threading::OpenProcessToken,
};

pub type Server = ReadServer<PipeListener>;
pub type Client = ReadClient<PipePath>;

macro_rules! diagnostic {
    ($($arg:tt)*) => {
        #[cfg(any(test, feature = "test-support"))]
        eprintln!($($arg)*);
    };
}

fn report_error(_operation: &'static str, error: io::Error) -> io::Error {
    diagnostic!(
        "pipe operation={} kind={:?} win32={:?}",
        _operation,
        error.kind(),
        error.raw_os_error()
    );
    error
}

// The returned SID borrows the TokenUser buffer for the callback only.
fn with_process_user<T>(
    process: HANDLE,
    use_sid: impl FnOnce(PSID) -> io::Result<T>,
) -> io::Result<T> {
    let mut token = null_mut();
    // SAFETY: caller supplies a live process handle and token is writable.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken returned a new owned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    const WORDS: usize =
        (size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<usize>());
    let mut user = [0usize; WORDS];
    let mut len = 0;
    // SAFETY: user is writable and aligned for TOKEN_USER, with space for the SID.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            size_of_val(&user) as u32,
            &mut len,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful TokenUser call returns TOKEN_USER with a SID in user.
    use_sid(unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid })
}

pub struct PipeListener {
    endpoints: Mutex<[(Role, Arc<File>); 2]>,
    server_session: u32,
}

fn session(pid: u32) -> Option<u32> {
    let mut id = 0;
    // SAFETY: the output is a live writable DWORD for this synchronous call.
    let ok = unsafe { ProcessIdToSessionId(pid, &mut id) };
    if ok == 0 {
        report_error("ProcessIdToSessionId", io::Error::last_os_error());
    }
    (ok != 0 && id != u32::MAX).then_some(id)
}

impl Server {
    /// Use an in-memory transport audit for an in-memory desktop resident.
    pub fn bind_desktop_pipe(sid: &str, mcp: Token, ui: Token) -> Result<Self, BindPipeError> {
        let audit = Store::open_in_memory().map_err(io::Error::other)?;
        Self::bind_pipe(sid, mcp, ui, audit)
    }

    /// Supply a trusted user SID and two independent 32-byte random tokens
    /// persisted by the launcher. Both endpoints grant access to the same SID.
    /// If a role's first instance cannot be claimed due to an ownership
    /// conflict, this returns [`BindPipeError::AlreadyRunning`] immediately.
    pub fn bind_pipe(
        sid: &str,
        mcp: Token,
        ui: Token,
        audit: Store,
    ) -> Result<Self, BindPipeError> {
        if authenticated(&mcp, &ui) {
            return Err(io::Error::from(io::ErrorKind::InvalidData).into());
        }
        audit
            .verify_audit_chain()
            .map_err(|_| io::Error::other("Invalid IPC audit"))?;
        let server_session = session(std::process::id())
            .ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
        diagnostic!("pipe server_session={server_session}");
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
            dialogue: None,
            dismissal: None,
            approval: None,
            plugins: None,
            workspace_resume: None,
            control: None,
            review_feed: None,
            daily_focus: None,
            today_activity: None,
            screen_status: None,
            situation: None,
            escalation_draft: None,
            perception_heartbeat: None,
            draft_absence_reason: None,
            daily_counts: None,
            weekly_counts: None,
            resident_version: None,
            seen_asks: Mutex::new(std::collections::VecDeque::new()),
            shed: Default::default(),
        })
    }
}

fn create(acl: &str, role: Role, token: &Token) -> Result<Arc<File>, BindPipeError> {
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
            return Err(
                report_error("ConvertSecurityDescriptor", io::Error::last_os_error()).into(),
            );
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
            return Err(pipe::classify_first_instance_error(report_error(
                "CreateNamedPipeW",
                error,
            )));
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
        if ok == 0 {
            report_error("GetNamedPipeClientProcessId", io::Error::last_os_error());
        }
        let pid = (ok != 0 && pid != 0).then_some(pid);
        let mut id = 0;
        // SAFETY: same connected handle and a separate live DWORD output.
        let ok = unsafe { GetNamedPipeClientSessionId(handle, &mut id) };
        if ok == 0 {
            report_error("GetNamedPipeClientSessionId", io::Error::last_os_error());
        }
        let pipe_session_id = (ok != 0 && id != u32::MAX).then_some(id);
        let session_id = pid.and_then(session);
        diagnostic!(
            "pipe identity pid_present={} process_session={session_id:?} pipe_session={pipe_session_id:?} expected_session={}",
            pid.is_some(),
            self.server_session
        );
        PeerIdentity {
            boundary: admission::Boundary::NamedPipe {
                server_session: self.server_session,
            },
            facts: admission::Facts {
                pid,
                session_id,
                pipe_session_id,
                ..admission::Facts::default()
            },
        }
    }

    fn approval_check<'a>(
        &self,
        stream: &'a Connection,
        peer: &'a PeerIdentity,
        client: ApprovalClient,
    ) -> Result<Option<ApprovalCheck<'a>>, ApprovalFailure> {
        approval_context::prepare(stream, peer, client, self.server_session)
    }

    fn accept(&self) -> io::Result<(Role, Connection)> {
        self.accept_for_serve(Role::Ui)
    }

    fn accept_for_serve(&self, preferred: Role) -> io::Result<(Role, Connection)> {
        self.accept_until(preferred, &|| false)?
            .ok_or_else(|| io::ErrorKind::Interrupted.into())
    }
}

impl StoppableListener for PipeListener {
    fn accept_until(
        &self,
        preferred: Role,
        stopping: &dyn Fn() -> bool,
    ) -> io::Result<Option<(Role, Connection)>> {
        let endpoints = self
            .endpoints
            .lock()
            .map_err(|_| io::Error::other("IPC listener unavailable"))?;
        let [ui, mcp] = &*endpoints;
        let endpoints = match preferred {
            Role::Ui => [ui, mcp],
            Role::Mcp => [mcp, ui],
        };
        while !stopping() {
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
                        diagnostic!(
                            "pipe accept role={} win32={ERROR_PIPE_CONNECTED}",
                            role.actor()
                        );
                        return Ok(Some((*role, Connection::new(file.clone(), true))));
                    }
                    Some(ERROR_PIPE_LISTENING) => continue,
                    Some(ERROR_NO_DATA) => {
                        // Client opened and closed before accept.
                        diagnostic!("pipe accept reason=early_close win32={ERROR_NO_DATA}");
                        disconnect(file)?;
                    }
                    _ => return Err(report_error("ConnectNamedPipe", err)),
                }
            }
            sleep(Duration::from_millis(10));
        }
        Ok(None)
    }
}

fn disconnect(file: &File) -> io::Result<()> {
    // SAFETY: caller owns the server instance for this exchange.
    if unsafe { DisconnectNamedPipe(file.as_raw_handle()) } == 0 {
        return Err(report_error(
            "DisconnectNamedPipe",
            io::Error::last_os_error(),
        ));
    }
    Ok(())
}

pub struct PipePath {
    name: String,
    verify_server: Box<ServerVerifier>,
}

type ServerVerifier = dyn Fn(&File) -> io::Result<()> + Send + Sync;

impl Client {
    /// The callback must authenticate the resident on this handle before
    /// any token is sent. Never select a role from untrusted request data.
    pub fn open_pipe(
        role: Role,
        token: Token,
        verify_server: impl Fn(&File) -> io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            role,
            timeout: FRAME_TIMEOUT,
            endpoint: PipePath {
                name: pipe::name(role, &token),
                verify_server: Box::new(verify_server),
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
                    // This is a client open. The existing instance can become
                    // available again within the frame deadline.
                    pause(start, FRAME_TIMEOUT).inspect_err(|_| {
                        diagnostic!("pipe operation=open reason=deadline win32={ERROR_PIPE_BUSY}");
                    })?;
                }
                Err(e) => return Err(report_error("open", e)),
            }
        };
        (self.verify_server)(&file).map_err(|e| report_error("verify_server", e))?;
        // SAFETY: live client handle and mode pointer, no optional parameters.
        if unsafe { SetNamedPipeHandleState(file.as_raw_handle(), &PIPE_NOWAIT, null(), null()) }
            == 0
        {
            return Err(report_error(
                "SetNamedPipeHandleState",
                io::Error::last_os_error(),
            ));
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

fn read_pipe(file: &File, bytes: &mut [u8]) -> io::Result<usize> {
    let mut count = 0;
    let len = bytes.len().min(u32::MAX as usize) as u32;
    // SAFETY: the live handle is synchronous and the writable slice and count
    // remain valid for the call. No OVERLAPPED state is used.
    if unsafe {
        ReadFile(
            file.as_raw_handle(),
            bytes.as_mut_ptr(),
            len,
            &mut count,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(count as usize)
}

impl Read for Connection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let start = Instant::now();
        // File::read maps ERROR_NO_DATA through BrokenPipe to EOF. On a
        // connected NOWAIT pipe this code also means the writer has yet to
        // supply bytes. Preserve the raw code to retry within the frame budget.
        loop {
            match read_pipe(&self.file, bytes) {
                Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => {
                    pause(start, self.remaining.get()).inspect_err(|_| {
                        diagnostic!(
                            "pipe operation=ReadFile server_end={} reason=deadline win32={ERROR_NO_DATA}",
                            self.server
                        );
                    })?;
                }
                Ok(n) => return Ok(n),
                Err(e) => {
                    let operation = if self.server {
                        "ReadFile(server)"
                    } else {
                        "ReadFile(client)"
                    };
                    return Err(report_error(operation, e));
                }
            }
        }
    }
}

impl Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let start = Instant::now();
        loop {
            match self.file.as_ref().write(bytes) {
                Ok(0) if !bytes.is_empty() => {
                    pause(start, FRAME_TIMEOUT)
                        .map_err(|e| report_error("WriteFile(no_progress)", e))?;
                }
                Ok(n) => return Ok(n),
                Err(e) => return Err(report_error("WriteFile", e)),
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
            Err(e)
                if matches!(
                    e.raw_os_error().map(|code| code as u32),
                    Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED)
                ) =>
            {
                Ok(())
            }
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

    struct AuditDirectory(std::path::PathBuf);

    impl Drop for AuditDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tokens() -> (Token, Token) {
        let mut mcp = [0; 32];
        let mut ui = [0; 32];
        getrandom::fill(&mut mcp).unwrap();
        getrandom::fill(&mut ui).unwrap();
        (mcp, ui)
    }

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
        let (mcp, ui) = tokens();
        let bind = |other| Server::bind_pipe(&sid, mcp, other, Store::open_in_memory().unwrap());
        assert!(matches!(
            bind(mcp),
            Err(BindPipeError::Io(error)) if error.kind() == io::ErrorKind::InvalidData
        ));
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("cyberspine-roles-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let dir = AuditDirectory(dir);
        let path = dir.0.join("audit.db");
        let server = Server::bind_pipe(&sid, mcp, ui, Store::open(&path).unwrap()).unwrap();
        assert!(matches!(bind(ui), Err(BindPipeError::AlreadyRunning(_))));
        diagnostic!("pipe first_instance reason=already_running");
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
        let mut wrong_token = Client::open_pipe(Role::Ui, ui, same_process);
        wrong_token.token = mcp;
        let ui_ready = ui_client.probe();
        let wrong_token_ready = wrong_token.probe();
        let mcp_ready = mcp_client.probe();
        let mcp_read = mcp_client.sensors().is_some();
        let finished = finished.recv_timeout(Duration::from_secs(10));
        let db = rusqlite::Connection::open(&path).unwrap();
        let mut entries = db
            .prepare("SELECT actor, action, subject FROM audit ORDER BY id")
            .unwrap();
        let mut rows = entries.query([]).unwrap();
        for (role, action, reason) in [
            ("ui", "ipc_accepted", "request"),
            ("ui", "ipc_rejected", "authentication"),
            ("mcp", "ipc_rejected", "invalid_request"),
            ("mcp", "ipc_accepted", "request"),
        ] {
            let row = rows.next().unwrap().expect("missing IPC audit row");
            let actual = (
                row.get_ref(0).unwrap().as_str().unwrap(),
                row.get_ref(1).unwrap().as_str().unwrap(),
                row.get_ref(2).unwrap().as_str().unwrap(),
            );
            diagnostic!(
                "pipe audit role={} action={} reason={}",
                actual.0,
                actual.1,
                actual.2
            );
            assert_eq!(actual, (role, action, reason));
        }
        assert!(rows.next().unwrap().is_none());
        finished.unwrap();
        worker.join().unwrap();
        assert!(ui_ready, "valid UI probe failed");
        assert!(!wrong_token_ready, "wrong-role token accepted on UI");
        assert!(!mcp_ready, "UI probe accepted on MCP");
        assert!(mcp_read, "valid MCP read failed");
    }

    #[test]
    #[ignore = "requires a Windows test account with CYBERSPINE_TEST_USER_SID"]
    fn real_pipe_refuses_mismatched_expected_session() {
        let sid = std::env::var("CYBERSPINE_TEST_USER_SID").unwrap();
        let (mcp, ui) = tokens();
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
            let Err(err) = server.authorize(&mut stream, role, &peer, server.timeout, Instant::now)
            else {
                panic!("authorization accepted a mismatched session");
            };
            let err = report_error("authorize(mismatched_session)", err);
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            diagnostic!("pipe refused reason=session_mismatch actual_session={actual}");
            drop(stream);
            done.send(()).unwrap();
        });
        assert!(!client.probe());
        finished.recv_timeout(Duration::from_secs(10)).unwrap();
        worker.join().unwrap();
    }

    #[test]
    #[ignore = "requires a Windows test account with CYBERSPINE_TEST_USER_SID"]
    fn empty_nowait_pipe_waits_for_frame_deadline() {
        let sid = std::env::var("CYBERSPINE_TEST_USER_SID").unwrap();
        let (mcp, ui) = tokens();
        let server = Server::bind_pipe(&sid, mcp, ui, Store::open_in_memory().unwrap()).unwrap();
        let client = Client::open_pipe(Role::Ui, ui, same_process);
        let mut client_stream = client.endpoint.connect().unwrap();
        let (_, mut server_stream) = server.listener.accept().unwrap();

        // Keep both handles open and send no bytes while each read is pending.
        let timeout = Duration::from_millis(100);
        for stream in [&mut client_stream, &mut server_stream] {
            let raw = read_pipe(&stream.file, &mut [0]).unwrap_err();
            let raw = report_error("ReadFile(empty_connected_pipe)", raw);
            assert_eq!(raw.raw_os_error(), Some(ERROR_NO_DATA as i32));
            let start = Instant::now();
            let err = read_frame(stream, MAX_REQUEST, timeout, Instant::now).unwrap_err();
            let err = report_error("read_frame(empty)", err);
            assert_eq!(err.kind(), io::ErrorKind::TimedOut);
            assert!(start.elapsed() >= timeout);
        }
        write_frame(&mut client_stream, &serde_json::json!({}), MAX_REQUEST).unwrap();
        let frame = read_frame(&mut server_stream, MAX_REQUEST, FRAME_TIMEOUT, Instant::now)
            .expect("frame after idle read failed");
        assert!(frame == b"{}");
        drop(client_stream);
        server_stream
            .flush()
            .expect("peer close was not recognized");
        diagnostic!("pipe idle_read reason=deadline recovery=frame_received");
    }
}
