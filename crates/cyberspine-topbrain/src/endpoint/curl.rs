use crate::{Cancellation, Scheme, TransportError, wire::MAX_RESPONSE_BYTES};
use serde::Deserialize;
use std::{
    io::{ErrorKind, Read, Write},
    ops::RangeInclusive,
    process::{Command, ExitStatus, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

const MAX_CURL_OUTPUT: usize = MAX_RESPONSE_BYTES + 8192;
const POLL: Duration = Duration::from_millis(10);

pub(crate) struct Post<'a> {
    pub url: &'a str,
    pub scheme: Scheme,
    pub authorization: &'a str,
    pub body: &'a [u8],
    pub success: RangeInclusive<u16>,
}

pub(crate) fn post(
    request: Post<'_>,
    timeout: Duration,
    cancel: &Cancellation,
    command: impl FnOnce() -> Result<Command, TransportError>,
) -> Result<(u16, Vec<u8>), TransportError> {
    let start = Instant::now();
    let remaining = || {
        if cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        timeout
            .checked_sub(start.elapsed())
            .filter(|time| !time.is_zero())
            .ok_or(TransportError::Timeout)
    };
    remaining()?;
    let payload = std::str::from_utf8(request.body)
        .ok()
        .filter(|body| body.starts_with('{'))
        .ok_or(TransportError::InvalidEnvelope)?;
    let payload = serde_json::to_string(payload).map_err(|_| TransportError::InvalidEnvelope)?;
    let protocol = if request.scheme == Scheme::Https {
        "=https"
    } else {
        "=http"
    };
    let mut command = command()?;
    let milliseconds = remaining()?.as_millis().max(1);
    let mut child = command
        .args([
            "--disable",
            "--silent",
            "--fail",
            "--globoff",
            "--no-location",
            "--noproxy",
            "*",
            "--http1.1",
            "--tlsv1.2",
            "--proto",
            protocol,
            "--max-filesize",
            &MAX_RESPONSE_BYTES.to_string(),
            "--max-time",
            &format!("{}.{:03}", milliseconds / 1000, milliseconds % 1000),
            "--write-out",
            "\\n%{json}\\n",
            "--config",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => TransportError::Unavailable,
            _ => TransportError::Offline,
        })?;

    let mut input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    thread::scope(|scope| {
        let (send, receive) = mpsc::sync_channel(1);
        let worker = thread::Builder::new().spawn_scoped(scope, move || {
            // The validated endpoint and bearer contain no config metacharacters.
            // serde_json quotes the serialized JSON for curl's config parser.
            let written = write!(
                input,
                "url = \"{}\"\nheader = \"Authorization: {}\"\n\
                 header = \"Content-Type: application/json\"\nheader = \"Accept: application/json\"\n\
                 data-binary = {payload}\n",
                request.url, request.authorization,
            );
            drop(input);
            let mut bytes = Vec::new();
            let read = output
                .take((MAX_CURL_OUTPUT + 1) as u64)
                .read_to_end(&mut bytes);
            let _ = send.send((written, read, bytes));
        });
        let result = (|| {
            worker.map_err(|_| TransportError::Transient)?;
            let (written, read, bytes) = loop {
                match receive.recv_timeout(remaining()?.min(POLL)) {
                    Ok(result) => break result,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return Err(TransportError::Transient),
                }
            };
            if bytes.len() > MAX_CURL_OUTPUT {
                return Err(TransportError::TooLarge);
            }
            let status = loop {
                let wait = remaining()?.min(POLL);
                if let Some(status) = child.try_wait().map_err(|_| TransportError::Transient)? {
                    break status;
                }
                thread::sleep(wait);
            };
            check_exit(status)?;
            written.and(read).map_err(|_| TransportError::Transient)?;
            let response = response_body(bytes, request.success)?;
            remaining()?;
            Ok(response)
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    })
}

pub(crate) fn system_curl() -> Result<Command, TransportError> {
    #[cfg(windows)]
    {
        use std::{
            ffi::OsString,
            os::windows::{ffi::OsStringExt, process::CommandExt},
            path::PathBuf,
        };

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
        }
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let mut buffer = [0u16; 260];
        // The API writes at most the supplied number of UTF-16 code units.
        let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
        if length == 0 || length as usize >= buffer.len() {
            return Err(TransportError::Unavailable);
        }
        let directory = PathBuf::from(OsString::from_wide(&buffer[..length as usize]));
        let root = directory.parent().ok_or(TransportError::Unavailable)?;
        let mut command = Command::new(directory.join("curl.exe"));
        command
            .env_clear()
            .env("SystemRoot", root)
            .current_dir(&directory)
            .creation_flags(CREATE_NO_WINDOW);
        Ok(command)
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new("/usr/bin/curl");
        command.env_clear().current_dir("/usr/bin");
        Ok(command)
    }
}

fn check_exit(status: ExitStatus) -> Result<(), TransportError> {
    match status.code() {
        Some(0) => Ok(()),
        Some(6 | 7) => Err(TransportError::Offline),
        Some(22) => Err(TransportError::HttpStatus),
        Some(28) => Err(TransportError::Timeout),
        Some(63) => Err(TransportError::TooLarge),
        _ => Err(TransportError::Transient),
    }
}

#[derive(Deserialize)]
struct ReplyMeta {
    http_code: u16,
    content_type: Option<String>,
}

fn response_body(
    mut bytes: Vec<u8>,
    success: RangeInclusive<u16>,
) -> Result<(u16, Vec<u8>), TransportError> {
    const INVALID: TransportError = TransportError::InvalidEnvelope;
    let output = bytes.strip_suffix(b"\n").ok_or(INVALID)?;
    let separator = output
        .iter()
        .rposition(|&byte| byte == b'\n')
        .ok_or(INVALID)?;
    let meta: ReplyMeta = serde_json::from_slice(&output[separator + 1..]).map_err(|_| INVALID)?;
    if !success.contains(&meta.http_code) {
        return Err(TransportError::HttpStatus);
    }
    let mime = meta
        .content_type
        .as_deref()
        .and_then(|value| value.split(';').next());
    if !mime.is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json")) {
        return Err(INVALID);
    }
    if separator > MAX_RESPONSE_BYTES {
        return Err(TransportError::TooLarge);
    }
    bytes.truncate(separator);
    Ok((meta.http_code, bytes))
}
