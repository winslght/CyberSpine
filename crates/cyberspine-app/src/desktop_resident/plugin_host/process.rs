//! The package process speaks only the desktop perception protocol.
mod tree;

use super::{open_package_file, ordinary};
use cyberspine_agent::resident::workspace_registrations::valid_app;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use tree::Child;

const VERSION: u8 = 2;
const FRAME_LIMIT: usize = 4096;
const LOG_LIMIT: u64 = 8192;
const DEADLINE: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub command: String,
    pub args: Vec<String>,
    pub interpreter: Option<Interpreter>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Interpreter {
    Python3,
}

impl Entry {
    pub fn valid(&self) -> bool {
        self.command.len() <= 160
            && self.command.split('/').all(|part| {
                !part.is_empty()
                    && !part.starts_with('.')
                    && !part.ends_with('.')
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
            })
            && self.args.len() <= 8
            && self
                .args
                .iter()
                .all(|arg| arg.len() <= 128 && !arg.chars().any(char::is_control))
    }

    pub fn program(&self, root: &Path) -> io::Result<PathBuf> {
        let mut path = root.to_path_buf();
        let mut parts = self.command.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            let meta = path.symlink_metadata()?;
            if !ordinary(&meta)
                || (if parts.peek().is_some() {
                    !meta.is_dir()
                } else {
                    !meta.is_file()
                })
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
        }
        #[cfg(windows)]
        if self.interpreter.is_none()
            && !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        path.canonicalize()
    }

    fn command(&self, root: &Path) -> Result<Command, Reason> {
        let program = self.program(root).map_err(|_| Reason::CannotStart)?;
        let mut command = match self.interpreter {
            None => Command::new(program),
            Some(Interpreter::Python3) => {
                let mut python = Command::new(python().ok_or(Reason::PythonMissing)?);
                python.args(["-I", "-u"]).arg(program);
                python
            }
        };
        command
            .args(&self.args)
            .current_dir(root)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        for key in ["SystemRoot", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        Ok(command)
    }
}

fn python() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let name = if cfg!(windows) {
        "python.exe"
    } else {
        "python3"
    };
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find_map(|path| path.canonicalize().ok().filter(|file| file.is_file()))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reason {
    CannotStart,
    PythonMissing,
    Exited,
    Protocol,
    Incompatible,
    Timeout,
    UnsupportedPlatform,
    SensorUnavailable,
    CollectorError,
}

impl Reason {
    pub fn notice(self) -> &'static str {
        match self {
            Self::CannotStart => "插件启动失败。",
            Self::PythonMissing => "找不到 Python 3。安装后让后台能从 PATH 找到它，再开启。",
            Self::Exited => "插件意外退出。",
            Self::Protocol => "插件发来的数据不符合规范。",
            Self::Incompatible => "插件和后台的协议版本不兼容。",
            Self::Timeout => "插件没有按时回应。",
            Self::UnsupportedPlatform => "这个插件只能在 Windows 上读取前台应用。",
            Self::SensorUnavailable => "暂时读不到前台应用。",
            Self::CollectorError => "插件读取前台应用时出错。",
        }
    }

    fn permanent(self) -> bool {
        matches!(
            self,
            Self::Incompatible | Self::UnsupportedPlatform | Self::PythonMissing
        )
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame<B> {
    protocol: u8,
    plugin_id: String,
    generation: u64,
    sequence: u64,
    priority: Priority,
    unix_ms: i64,
    body: B,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Priority {
    Control,
    Normal,
    Urgent,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Down {
    Hello { supported_versions: [u8; 1] },
    SetEnabled { enabled: bool },
    Pause,
    Resume,
    Ping,
    Sample,
    Shutdown,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Up {
    Hello { supported_versions: Vec<u8> },
    Pong {},
    Perception { app: String },
    Unavailable {},
    ReflexUnavailable {},
    Error { code: ErrorCode },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ErrorCode {
    UnsupportedPlatform,
    CollectorError,
}

struct Running {
    child: Child,
    tree: tree::Tree,
    input: SyncSender<Frame<Down>>,
    output: Receiver<Result<Frame<Up>, Reason>>,
    id: String,
    generation: u64,
    sent: u64,
    received: u64,
    hello: Option<Instant>,
    active: bool,
    ping: Option<Instant>,
    sample: Option<Instant>,
    last_sample: Option<Instant>,
    discard_sample: bool,
}

impl Running {
    fn start(
        root: &Path,
        entry: &Entry,
        id: &str,
        generation: u64,
        wall: i64,
    ) -> Result<Self, Reason> {
        let mut command = entry.command(root)?;
        let (mut child, tree) = tree::Tree::spawn(&mut command).map_err(|_| Reason::CannotStart)?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let (input, writes) = mpsc::sync_channel(8);
        let (reads, output) = mpsc::sync_channel(8);
        let mut running = Self {
            child,
            tree,
            input,
            output,
            id: id.into(),
            generation,
            sent: 0,
            received: 0,
            hello: Some(Instant::now()),
            active: false,
            ping: None,
            sample: None,
            last_sample: None,
            discard_sample: false,
        };
        thread::Builder::new()
            .spawn(move || {
                for frame in writes {
                    if serde_json::to_writer(&mut stdin, &frame).is_err()
                        || stdin.write_all(b"\n").is_err()
                        || stdin.flush().is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|_| Reason::CannotStart)?;
        thread::Builder::new()
            .spawn(move || {
                let mut stdout = BufReader::new(stdout);
                let mut bytes = Vec::with_capacity(FRAME_LIMIT + 1);
                loop {
                    bytes.clear();
                    let frame = match stdout
                        .by_ref()
                        .take((FRAME_LIMIT + 1) as u64)
                        .read_until(b'\n', &mut bytes)
                    {
                        Ok(0) => break,
                        Ok(_) if bytes.len() <= FRAME_LIMIT && bytes.last() == Some(&b'\n') => {
                            serde_json::from_slice(&bytes).map_err(|_| Reason::Protocol)
                        }
                        _ => Err(Reason::Protocol),
                    };
                    let failed = frame.is_err();
                    if reads.try_send(frame).is_err() || failed {
                        break;
                    }
                }
            })
            .map_err(|_| Reason::CannotStart)?;
        thread::Builder::new()
            .spawn(move || {
                // Consume bounded diagnostic output, without logging user-supplied text.
                if let Ok(bytes) = io::copy(&mut stderr.take(LOG_LIMIT), &mut io::sink())
                    && bytes > 0
                {
                    eprintln!("plugin_stderr bytes={bytes}");
                }
                // Closing the pipe bounds output even if a plugin keeps writing.
            })
            .map_err(|_| Reason::CannotStart)?;
        running.send(
            wall,
            Down::Hello {
                supported_versions: [VERSION],
            },
        )?;
        Ok(running)
    }

    fn send(&mut self, wall: i64, body: Down) -> Result<(), Reason> {
        self.sent = self.sent.checked_add(1).ok_or(Reason::Protocol)?;
        self.input
            .try_send(Frame {
                protocol: VERSION,
                plugin_id: self.id.clone(),
                generation: self.generation,
                sequence: self.sent,
                priority: Priority::Control,
                unix_ms: wall.max(0),
                body,
            })
            .map_err(|_| Reason::Exited)
    }

    fn stop(&mut self, wall: i64) {
        let _ = self.send(wall, Down::SetEnabled { enabled: false });
        let _ = self.send(wall, Down::Shutdown);
        let deadline = Instant::now() + Duration::from_millis(120);
        while Instant::now() < deadline && matches!(self.child.try_wait(), Ok(None)) {
            thread::sleep(Duration::from_millis(5));
        }
        self.tree.kill();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn tick(&mut self, wall: i64, collect: bool, reflex: bool) -> Result<Reading, Reason> {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return Err(Reason::Exited);
        }
        let now = Instant::now();
        if [self.hello, self.ping, self.sample]
            .into_iter()
            .flatten()
            .any(|sent| now.duration_since(sent) > DEADLINE)
        {
            return Err(Reason::Timeout);
        }
        if !collect && self.sample.is_some() {
            self.discard_sample = true;
        }
        let mut reading = Reading::NoSample;
        for _ in 0..8 {
            let frame = match self.output.try_recv() {
                Ok(result) => result?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Err(Reason::Exited),
            };
            let sequence_valid = if self.received == 0 {
                frame.sequence == 1
            } else {
                frame.sequence > self.received
            };
            if frame.protocol != VERSION
                || frame.plugin_id != self.id
                || frame.generation != self.generation
                || !sequence_valid
                || frame.unix_ms < 0
            {
                return Err(Reason::Protocol);
            }
            self.received = frame.sequence;
            match (frame.priority, frame.body) {
                (Priority::Control, Up::Hello { supported_versions })
                    if self.hello.take().is_some() =>
                {
                    if !supported_versions.contains(&VERSION) {
                        return Err(Reason::Incompatible);
                    }
                    self.send(wall, Down::SetEnabled { enabled: true })?;
                    self.active = collect;
                    self.send(wall, if collect { Down::Resume } else { Down::Pause })?;
                }
                (Priority::Control, Up::Pong {})
                    if self.hello.is_none() && self.ping.take().is_some() => {}
                (Priority::Normal, Up::Perception { app })
                    if valid_app(&app) && self.sample.is_some() =>
                {
                    let sent = self.sample.take().expect("outstanding sample");
                    if collect
                        && !self.discard_sample
                        && now.duration_since(sent) < Duration::from_secs(2)
                    {
                        reading = Reading::App(app);
                    }
                }
                (Priority::Normal, Up::Unavailable {}) if self.sample.take().is_some() => {
                    if collect && !self.discard_sample {
                        reading = Reading::Unavailable;
                    }
                }
                (Priority::Urgent, Up::ReflexUnavailable {})
                    if reflex && self.sample.take().is_some() =>
                {
                    if collect && !self.discard_sample {
                        reading = Reading::Reflex;
                    }
                }
                (Priority::Normal, Up::Error { code }) if self.hello.is_none() => {
                    return Err(match code {
                        ErrorCode::UnsupportedPlatform => Reason::UnsupportedPlatform,
                        ErrorCode::CollectorError => Reason::CollectorError,
                    });
                }
                _ => return Err(Reason::Protocol),
            }
        }

        if self.hello.is_none() {
            if self.active != collect {
                self.send(wall, if collect { Down::Resume } else { Down::Pause })?;
                self.active = collect;
            }
            if self.ping.is_none() {
                self.send(wall, Down::Ping)?;
                self.ping = Some(now);
            }
            if collect
                && self.sample.is_none()
                && self
                    .last_sample
                    .is_none_or(|sent| now.duration_since(sent) >= Duration::from_secs(1))
            {
                self.send(wall, Down::Sample)?;
                self.sample = Some(now);
                self.last_sample = Some(now);
                self.discard_sample = false;
            }
        }
        Ok(reading)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.tree.kill();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) enum Reading {
    NoSample,
    App(String),
    Unavailable,
    Reflex,
}

#[derive(Default)]
pub(super) struct Supervisor {
    running: Option<Running>,
    failures: u8,
    retry: Option<Instant>,
    pub notice: Option<Reason>,
    reflex_reported: bool,
}

pub(super) struct Tick {
    pub wall: i64,
    pub collect: bool,
    pub reflex: bool,
}

impl Supervisor {
    pub fn ready(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.hello.is_none())
    }

    pub fn stop(&mut self, wall: i64) {
        if let Some(mut running) = self.running.take() {
            running.stop(wall);
        }
        *self = Self::default();
    }

    pub fn invalidate_sample(&mut self) {
        self.reflex_reported = false;
        if let Some(running) = &mut self.running {
            running.discard_sample = true;
        }
    }

    pub fn tick(
        &mut self,
        root: &Path,
        entry: &Entry,
        id: &str,
        generation: &mut u64,
        tick: Tick,
    ) -> Result<Reading, Reason> {
        let Tick {
            wall,
            collect,
            reflex,
        } = tick;
        if self.retry.is_some_and(|until| Instant::now() < until) {
            return Ok(Reading::NoSample);
        }
        let result = if let Some(running) = &mut self.running {
            running.tick(wall, collect, reflex)
        } else {
            *generation = generation.checked_add(1).ok_or(Reason::CannotStart)?;
            Running::start(root, entry, id, *generation, wall).map(|running| {
                self.running = Some(running);
                Reading::NoSample
            })
        };
        match result {
            Err(reason) => {
                self.running = None;
                self.failures += 1;
                self.notice = Some(reason);
                self.reflex_reported = false;
                if reason.permanent() || self.failures >= 4 {
                    return Err(reason);
                }
                self.retry = Some(Instant::now() + Duration::from_secs(1 << (self.failures - 1)));
                Ok(Reading::NoSample)
            }
            Ok(reading) => {
                if matches!(reading, Reading::Reflex) {
                    if !self.reflex_reported {
                        println!("plugin_reflex id={id} sensor_unavailable");
                        self.reflex_reported = true;
                    }
                } else if matches!(reading, Reading::App(_)) {
                    self.reflex_reported = false;
                }
                match reading {
                    Reading::App(_) => self.notice = None,
                    Reading::Unavailable | Reading::Reflex => {
                        self.notice = Some(Reason::SensorUnavailable)
                    }
                    Reading::NoSample
                        if self
                            .running
                            .as_ref()
                            .is_some_and(|running| running.hello.is_none())
                            && !matches!(self.notice, Some(Reason::SensorUnavailable)) =>
                    {
                        self.notice = None
                    }
                    Reading::NoSample => {}
                }
                Ok(reading)
            }
        }
    }
}

pub(super) fn copy_package(source: &Path, target: &Path) -> io::Result<()> {
    fn copy(
        source: &Path,
        target: &Path,
        depth: u8,
        files: &mut u32,
        bytes: &mut u64,
    ) -> io::Result<()> {
        if depth == 0 || !ordinary(&source.symlink_metadata()?) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            *files = files.checked_sub(1).ok_or(io::ErrorKind::InvalidInput)?;
            let path = entry.path();
            let dest = target.join(entry.file_name());
            let meta = path.symlink_metadata()?;
            if !ordinary(&meta) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            if meta.is_dir() {
                fs::create_dir(&dest)?;
                copy(&path, &dest, depth - 1, files, bytes)?;
            } else if meta.is_file() {
                let mut input = open_package_file(&path)?.take(*bytes + 1);
                let mut output = fs::File::create_new(&dest)?;
                *bytes = bytes
                    .checked_sub(io::copy(&mut input, &mut output)?)
                    .ok_or(io::ErrorKind::InvalidInput)?;
                #[cfg(unix)]
                fs::set_permissions(dest, meta.permissions())?;
            } else {
                return Err(io::ErrorKind::InvalidInput.into());
            }
        }
        Ok(())
    }
    copy(source, target, 8, &mut 512, &mut (64 * 1024 * 1024))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
