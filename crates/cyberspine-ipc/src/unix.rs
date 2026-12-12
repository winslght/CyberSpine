use super::*;
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::Duration,
};

pub type Server = ReadServer<SocketListener>;
pub type Client = ReadClient<SocketPath>;

const SOCKET: &str = "agent.sock";
const TOKEN: &str = "agent.token";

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

fn open_token(dir: &Path, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(create)
        .create_new(create)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(dir.join(TOKEN))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    check_owner(&meta, 0o600)?;
    Ok(file)
}

fn read_token(mut file: &File) -> io::Result<Token> {
    let mut bytes = [0; 32];
    if file.metadata()?.len() != bytes.len() as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn busy() -> io::Error {
    io::Error::new(io::ErrorKind::AddrInUse, "local agent already running")
}

fn acquire(dir: &Path) -> io::Result<(File, Token)> {
    let (mut file, fresh) = match open_token(dir, true) {
        Ok(file) => (file, true),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (open_token(dir, false)?, false),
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
    socket: UnixListener,
    path: PathBuf,
    inode: u64,
    _lock: File,
}

impl Server {
    pub fn bind(dir: &Path) -> io::Result<Self> {
        check_dir(dir)?;
        let (lock, token) = acquire(dir)?;
        let path = dir.join(SOCKET);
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
            listener: SocketListener {
                socket,
                path,
                inode,
                _lock: lock,
            },
            token,
        })
    }
}

impl Drop for SocketListener {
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
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    Ok(stream)
}

impl Listener for SocketListener {
    type Stream = UnixStream;
    fn accept(&self) -> io::Result<UnixStream> {
        bounded(self.socket.accept()?.0)
    }
}

pub struct SocketPath(PathBuf);

impl Client {
    pub fn open(dir: &Path) -> io::Result<Self> {
        check_dir(dir)?;
        let token = read_token(&open_token(dir, false)?)?;
        Ok(Self {
            endpoint: SocketPath(dir.to_owned()),
            token,
        })
    }
}

impl Connector for SocketPath {
    type Stream = UnixStream;
    fn connect(&self) -> io::Result<UnixStream> {
        check_dir(&self.0)?;
        let path = self.0.join(SOCKET);
        let meta = path.symlink_metadata()?;
        if !meta.file_type().is_socket() || !owned(&meta) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        bounded(UnixStream::connect(path)?)
    }
}
