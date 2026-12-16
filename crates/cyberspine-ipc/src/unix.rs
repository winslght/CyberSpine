use super::*;
use crate::provisioning::UI_TOKEN_FILE;
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    os::fd::AsRawFd,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
};

pub type Server = ReadServer<SocketListener>;
pub type Client = ReadClient<SocketPath>;

const SOCKET: &str = "agent.sock";
const MCP: &str = "mcp.token";
const LEGACY: &str = "agent.token";
const UI_SOCKET: &str = "ui.sock";

fn owned(meta: &fs::Metadata) -> bool {
    // SAFETY: geteuid has no preconditions.
    meta.uid() == unsafe { libc::geteuid() }
}

fn check_owner(meta: &fs::Metadata, mode: u32) -> io::Result<()> {
    if !owned(meta) || meta.mode() & 0o7777 != mode {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn check_dir(dir: &Path) -> io::Result<()> {
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    check_owner(&meta, 0o700)
}

fn open_token(dir: &Path, name: &str, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(create)
        .create_new(create)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(dir.join(name))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    check_owner(&meta, 0o600)?;
    Ok(file)
}

fn read_token(file: &File) -> io::Result<Token> {
    if file.metadata()?.len() != size_of::<Token>() as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    provisioning::read_token(file)
}

fn busy() -> io::Error {
    io::Error::new(io::ErrorKind::AddrInUse, "local agent already running")
}

fn acquire(dir: &Path, name: &str) -> io::Result<(File, Token)> {
    let (mut file, fresh) = match open_token(dir, name, true) {
        Ok(file) => (file, true),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            (open_token(dir, name, false)?, false)
        }
        Err(err) => return Err(err),
    };
    file.try_lock().map_err(|err| match err {
        TryLockError::WouldBlock => busy(),
        TryLockError::Error(err) => err,
    })?;
    let token = if fresh {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| io::Error::other("OS randomness unavailable"))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        bytes
    } else {
        read_token(&file)?
    };
    Ok((file, token))
}

pub struct SocketListener {
    mcp: Endpoint,
    ui: Option<Endpoint>,
}

struct Endpoint {
    socket: UnixListener,
    path: PathBuf,
    inode: u64,
    _lock: File,
}

fn open_audit(dir: &Path) -> io::Result<Mutex<Store>> {
    let path = dir.join("ipc-audit.db");
    let file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(&path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    check_owner(&meta, 0o600)?;
    let store = Store::open(path).map_err(|_| io::Error::other("Cannot open IPC audit"))?;
    store
        .verify_audit_chain()
        .map_err(|_| io::Error::other("Invalid IPC audit"))?;
    Ok(Mutex::new(store))
}

impl Server {
    pub fn bind(dir: &Path) -> io::Result<Self> {
        check_dir(dir)?;
        let (lock, token) = acquire(dir, MCP)?;
        let (ui_lock, ui_token) = acquire(dir, UI_TOKEN_FILE)?;
        if authenticated(&token, &ui_token) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let ui = Endpoint::bind(dir.join(UI_SOCKET), ui_lock)?;
        let mcp = Endpoint::bind(dir.join(SOCKET), lock)?;
        Ok(Self {
            audit: open_audit(dir)?,
            listener: SocketListener { mcp, ui: Some(ui) },
            token,
            ui_token: Some(ui_token),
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

    /// Development only. The original single token can access MCP reads only.
    pub fn bind_legacy(dir: &Path) -> io::Result<Self> {
        check_dir(dir)?;
        let (lock, token) = acquire(dir, LEGACY)?;
        let mcp = Endpoint::bind(dir.join(SOCKET), lock)?;
        Ok(Self {
            audit: open_audit(dir)?,
            listener: SocketListener { mcp, ui: None },
            token,
            ui_token: None,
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

impl Endpoint {
    fn bind(path: PathBuf, lock: File) -> io::Result<Self> {
        if let Ok(meta) = path.symlink_metadata() {
            if !meta.file_type().is_socket() || !owned(&meta) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            match UnixStream::connect(&path) {
                Ok(_) => return Err(busy()),
                Err(err) if err.kind() == io::ErrorKind::ConnectionRefused => {
                    fs::remove_file(&path)?
                }
                Err(err) => return Err(err),
            }
        }
        let socket = UnixListener::bind(&path)?;
        let inode = path.symlink_metadata()?.ino();
        Ok(Self {
            socket,
            path,
            inode,
            _lock: lock,
        })
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if self
            .path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_socket() && m.ino() == self.inode)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn bounded(stream: UnixStream) -> io::Result<UnixStream> {
    let timeout = Some(Duration::from_secs(3));

    stream.set_write_timeout(timeout)?;
    Ok(stream)
}

impl FrameStream for UnixStream {
    fn set_remaining(&self, remaining: Duration) -> io::Result<()> {
        self.set_read_timeout(Some(remaining))
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use super::*;
    use std::{
        cell::Cell,
        io::{PipeReader, PipeWriter, pipe},
    };

    pub struct PipeStream {
        input: PipeReader,
        output: PipeWriter,
        remaining: Cell<Duration>,
    }

    impl Read for PipeStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let millis = self.remaining.get().as_millis().clamp(1, i32::MAX as u128) as i32;
            let mut fd = libc::pollfd {
                fd: self.input.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: fd is one live descriptor valid for the call.
            match unsafe { libc::poll(&mut fd, 1, millis) } {
                -1 => Err(io::Error::last_os_error()),
                0 => Err(io::ErrorKind::TimedOut.into()),
                _ => self.input.read(buffer),
            }
        }
    }

    impl Write for PipeStream {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.output.write(buffer)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.output.flush()
        }
    }

    impl FrameStream for PipeStream {
        fn set_remaining(&self, remaining: Duration) -> io::Result<()> {
            self.remaining.set(remaining);
            Ok(())
        }
    }

    pub(crate) fn streams() -> io::Result<(PipeStream, PipeStream)> {
        let (server_input, client_output) = pipe()?;
        let (client_input, server_output) = pipe()?;
        let stream = |input, output| PipeStream {
            input,
            output,
            remaining: Cell::new(FRAME_TIMEOUT),
        };
        Ok((
            stream(server_input, server_output),
            stream(client_input, client_output),
        ))
    }

    pub struct PairedStream(Role, Mutex<Option<PipeStream>>);

    impl Connector for PairedStream {
        type Stream = PipeStream;

        fn connect(&self) -> io::Result<PipeStream> {
            self.1
                .lock()
                .map_err(|_| io::Error::other("Paired stream lock unavailable"))?
                .take()
                .ok_or_else(|| io::ErrorKind::NotConnected.into())
        }
    }

    impl Listener for PairedStream {
        type Stream = PipeStream;

        fn accept(&self) -> io::Result<(Role, PipeStream)> {
            Ok((self.0, self.connect()?))
        }

        fn identity(&self, _: &PipeStream) -> PeerIdentity {
            PeerIdentity {
                boundary: admission::Boundary::UnixSocket,
                ..PeerIdentity::default()
            }
        }
    }

    const MCP_FIXTURE_TOKEN: Token = [1; 32];
    const UI_FIXTURE_TOKEN: Token = [2; 32];

    fn server<L>(listener: L) -> io::Result<ReadServer<L>> {
        Ok(ReadServer {
            listener,
            token: MCP_FIXTURE_TOKEN,
            ui_token: Some(UI_FIXTURE_TOKEN),
            timeout: FRAME_TIMEOUT,
            audit: Mutex::new(Store::open_in_memory().map_err(io::Error::other)?),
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
            seen_asks: Mutex::new(Default::default()),
            shed: Default::default(),
        })
    }

    fn client<C>(endpoint: C, role: Role) -> ReadClient<C> {
        ReadClient {
            endpoint,
            role,
            timeout: FRAME_TIMEOUT,
            token: match role {
                Role::Mcp => MCP_FIXTURE_TOKEN,
                Role::Ui => UI_FIXTURE_TOKEN,
            },
        }
    }

    /// Exercise one framed exchange over two real anonymous Unix pipes.
    /// Filesystem endpoint and token provisioning are outside this fixture.
    pub fn pair(role: Role) -> io::Result<(ReadServer<PairedStream>, ReadClient<PairedStream>)> {
        let (incoming, outgoing) = streams()?;
        let endpoint = |stream| PairedStream(role, Mutex::new(Some(stream)));
        Ok((
            server(endpoint(incoming))?,
            client(endpoint(outgoing), role),
        ))
    }

    type Incoming = (Role, PipeStream);

    pub struct PipeListener(Mutex<std::sync::mpsc::Receiver<Incoming>>);
    pub struct PipeConnector(Role, std::sync::mpsc::Sender<Incoming>);

    impl Listener for PipeListener {
        type Stream = PipeStream;

        fn accept(&self) -> io::Result<Incoming> {
            self.0
                .lock()
                .map_err(|_| io::Error::other("Pipe listener lock unavailable"))?
                .recv()
                .map_err(io::Error::other)
        }

        fn identity(&self, _: &PipeStream) -> PeerIdentity {
            PeerIdentity {
                boundary: admission::Boundary::UnixSocket,
                ..PeerIdentity::default()
            }
        }
    }

    impl StoppableListener for PipeListener {
        fn accept_until(
            &self,
            _preferred: Role,
            stopping: &dyn Fn() -> bool,
        ) -> io::Result<Option<Incoming>> {
            use std::sync::mpsc::RecvTimeoutError;
            let incoming = self
                .0
                .lock()
                .map_err(|_| io::Error::other("Pipe listener lock unavailable"))?;
            while !stopping() {
                match incoming.recv_timeout(Duration::from_millis(10)) {
                    Ok(connection) => return Ok(Some(connection)),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return Ok(None),
                }
            }
            Ok(None)
        }
    }

    impl Connector for PipeConnector {
        type Stream = PipeStream;

        fn connect(&self) -> io::Result<PipeStream> {
            let (incoming, outgoing) = streams()?;
            self.1
                .send((self.0, incoming))
                .map_err(|_| io::ErrorKind::NotConnected)?;
            Ok(outgoing)
        }
    }

    /// Exercise a running server with a pair of anonymous Unix pipes per exchange.
    pub fn connected(
        role: Role,
    ) -> io::Result<(ReadServer<PipeListener>, ReadClient<PipeConnector>)> {
        let (sender, receiver) = std::sync::mpsc::channel();
        Ok((
            server(PipeListener(Mutex::new(receiver)))?,
            client(PipeConnector(role, sender), role),
        ))
    }
}

impl Listener for SocketListener {
    type Stream = UnixStream;

    fn identity(&self, _: &Self::Stream) -> PeerIdentity {
        PeerIdentity {
            boundary: admission::Boundary::UnixSocket,
            ..PeerIdentity::default()
        }
    }

    fn accept(&self) -> io::Result<(Role, UnixStream)> {
        self.accept_for_serve(Role::Ui)
    }

    fn accept_for_serve(&self, preferred: Role) -> io::Result<(Role, UnixStream)> {
        self.accept_with_priority(preferred, None)?
            .ok_or_else(|| io::ErrorKind::Interrupted.into())
    }
}

impl StoppableListener for SocketListener {
    fn accept_until(
        &self,
        preferred: Role,
        stopping: &dyn Fn() -> bool,
    ) -> io::Result<Option<(Role, UnixStream)>> {
        self.accept_with_priority(preferred, Some(stopping))
    }
}

impl SocketListener {
    fn accept_with_priority(
        &self,
        preferred: Role,
        stopping: Option<&dyn Fn() -> bool>,
    ) -> io::Result<Option<(Role, UnixStream)>> {
        let mut endpoints = [(Role::Ui, self.ui.as_ref()), (Role::Mcp, Some(&self.mcp))];
        if preferred == Role::Mcp {
            endpoints.swap(0, 1);
        }
        let mut fds = endpoints.map(|(_, endpoint)| libc::pollfd {
            fd: endpoint.map_or(-1, |endpoint| endpoint.socket.as_raw_fd()),
            events: libc::POLLIN,
            revents: 0,
        });
        loop {
            if stopping.is_some_and(|stop| stop()) {
                return Ok(None);
            }
            let timeout_ms = if stopping.is_some() { 1_000 } else { -1 };
            // SAFETY: both descriptors remain live and poll has exactly two entries.
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout_ms) };
            if ready < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if ready == 0 {
                continue;
            }
            if stopping.is_some_and(|stop| stop()) {
                return Ok(None);
            }
            let (role, endpoint) = fds
                .iter()
                .zip(endpoints)
                .find_map(|(fd, (role, endpoint))| {
                    endpoint
                        .filter(|_| fd.revents & libc::POLLIN != 0)
                        .map(|endpoint| (role, endpoint))
                })
                .ok_or_else(|| io::Error::other("IPC listener unavailable"))?;
            match endpoint.socket.accept() {
                Ok((stream, _)) => return Ok(Some((role, bounded(stream)?))),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
    }
}

pub struct SocketPath(PathBuf, &'static str);

impl Client {
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::open_endpoint(dir, MCP, SOCKET)
    }

    pub fn open_ui(dir: &Path) -> io::Result<Self> {
        Self::open_endpoint(dir, UI_TOKEN_FILE, UI_SOCKET)
    }

    pub fn open_legacy(dir: &Path) -> io::Result<Self> {
        Self::open_endpoint(dir, LEGACY, SOCKET)
    }

    fn open_endpoint(dir: &Path, name: &str, socket: &'static str) -> io::Result<Self> {
        check_dir(dir)?;
        let token = read_token(&open_token(dir, name, false)?)?;
        Ok(Self {
            role: if name == UI_TOKEN_FILE {
                Role::Ui
            } else {
                Role::Mcp
            },
            endpoint: SocketPath(dir.to_owned(), socket),
            token,
            timeout: FRAME_TIMEOUT,
        })
    }
}

impl Connector for SocketPath {
    type Stream = UnixStream;
    fn connect(&self) -> io::Result<UnixStream> {
        check_dir(&self.0)?;
        let path = self.0.join(self.1);
        let meta = path.symlink_metadata()?;
        if !meta.file_type().is_socket() || !owned(&meta) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        bounded(UnixStream::connect(path)?)
    }
}
