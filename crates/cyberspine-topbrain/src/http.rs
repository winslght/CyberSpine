use crate::{
    Api, ApprovedDispatch, Cancellation, Error, Origin, ProviderId, Route, Scheme, Transport,
    TransportError,
    wire::{MAX_BRIEF_REQUEST_BYTES, MAX_RESPONSE_BYTES},
};
use std::{
    fmt,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::{Duration, Instant},
};

const MAX_HEADERS_BYTES: u64 = 8 * 1024;
const MAX_KEY_BYTES: usize = 2048;
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// Trusted, local lookup for one approved route. Return a borrowed key promptly.
pub trait SecretProvider {
    fn api_key(&self, provider: ProviderId, origin: &Origin) -> Option<&str>;
}

/// A single-request HTTP/1.1 client fixed to 127.0.0.1 and an explicit port.
/// Use with `GatedProvider::plan_brief` and synthetic loopback credentials.
pub struct LoopbackHttp<S> {
    origin: Origin,
    provider: ProviderId,
    secrets: S,
}

impl<S> LoopbackHttp<S> {
    pub fn new(provider: ProviderId, port: u16, secrets: S) -> Result<Self, Error> {
        Ok(Self {
            origin: Origin::new(Scheme::Http, "127.0.0.1", port)?,
            provider,
            secrets,
        })
    }

    pub fn origin(&self) -> &Origin {
        &self.origin
    }
}

impl<S> fmt::Debug for LoopbackHttp<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoopbackHttp")
            .field("port", &self.origin.port)
            .finish_non_exhaustive()
    }
}

// Keep this sink private so the public Transport trait cannot route a fact
// projection to it. Only the brief entry point supplies a dispatch.
pub(crate) struct BriefSink<'a, S>(pub(crate) &'a LoopbackHttp<S>);

impl<S: SecretProvider> Transport for BriefSink<'_, S> {
    fn route(&self) -> Route<'_> {
        Route::Direct(self.0.provider, &self.0.origin)
    }

    fn send(&mut self, dispatch: ApprovedDispatch<'_>) -> Result<Vec<u8>, TransportError> {
        dispatch.deliver(self.route(), |api, body, remaining_ms, cancel| {
            if api != Api::ChatCompletions {
                return Err(TransportError::Refused);
            }
            if body.len() > MAX_BRIEF_REQUEST_BYTES {
                return Err(TransportError::TooLarge);
            }
            let deadline = Deadline {
                end: Instant::now() + Duration::from_millis(remaining_ms),
                cancel,
            };
            let key = self
                .0
                .secrets
                .api_key(self.0.provider, &self.0.origin)
                .ok_or(TransportError::MissingCredential)?;
            if key.is_empty()
                || key.len() > MAX_KEY_BYTES
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
            {
                return Err(TransportError::InvalidCredential);
            }
            let port = self.0.origin.port.get();
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            let socket =
                TcpStream::connect_timeout(&address, deadline.remaining().map_err(io_error)?)
                    .map_err(|error| match error.kind() {
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
                            TransportError::Timeout
                        }
                        _ => TransportError::Offline,
                    })?;
            let mut stream = TimedStream { socket, deadline };
            send_request(&mut stream, port, key, body).map_err(io_error)?;
            let reply = read_response(&mut BufReader::new(&mut stream))?;
            stream.deadline.remaining().map_err(io_error)?;
            Ok(reply)
        })
    }
}

fn send_request(mut out: impl Write, port: u16, key: &str, body: &[u8]) -> io::Result<()> {
    write!(
        out,
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\nAccept: application/json\r\n\
         Connection: close\r\nContent-Length: {}\r\nAuthorization: Bearer ",
        body.len(),
    )?;
    out.write_all(key.as_bytes())?;
    out.write_all(b"\r\n\r\n")?;
    out.write_all(body)
}

struct Deadline<'a> {
    end: Instant,
    cancel: &'a Cancellation,
}

impl Deadline<'_> {
    fn remaining(&self) -> io::Result<Duration> {
        if self.cancel.is_cancelled() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        self.end
            .checked_duration_since(Instant::now())
            .filter(|time| !time.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

struct TimedStream<'a> {
    socket: TcpStream,
    deadline: Deadline<'a>,
}

impl TimedStream<'_> {
    fn until_ready<T>(
        &mut self,
        mut operation: impl FnMut(&mut TcpStream, Duration) -> io::Result<T>,
    ) -> io::Result<T> {
        loop {
            let timeout = self.deadline.remaining()?.min(CANCEL_POLL);
            match operation(&mut self.socket, timeout) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) => {}
                result => return result,
            }
        }
    }
}

impl Read for TimedStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.until_ready(|socket, timeout| {
            socket.set_read_timeout(Some(timeout))?;
            socket.read(buf)
        })
    }
}

impl Write for TimedStream<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.until_ready(|socket, timeout| {
            socket.set_write_timeout(Some(timeout))?;
            socket.write(buf)
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn io_error(error: io::Error) -> TransportError {
    match error.kind() {
        io::ErrorKind::TimedOut => TransportError::Timeout,
        io::ErrorKind::UnexpectedEof => TransportError::InvalidEnvelope,
        _ => TransportError::Transient,
    }
}

fn read_response(mut reader: impl BufRead) -> Result<Vec<u8>, TransportError> {
    let invalid = TransportError::InvalidEnvelope;
    let mut head = (&mut reader).take(MAX_HEADERS_BYTES);
    let mut line = Vec::new();
    let status = read_header_line(&mut head, &mut line)?
        .strip_prefix("HTTP/1.1 ")
        .and_then(|status| status.split_once(' '))
        .map(|(code, _)| code)
        .filter(|code| code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_digit()))
        .ok_or(invalid)?;
    if status != "200" {
        return Err(TransportError::HttpStatus);
    }
    let mut length = None;
    let mut json_type = false;
    loop {
        let header = read_header_line(&mut head, &mut line)?;
        if header.is_empty() {
            break;
        }
        let (name, value) = header
            .split_once(':')
            .ok_or(TransportError::InvalidEnvelope)?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&b))
        {
            return Err(TransportError::InvalidEnvelope);
        }
        let value = value.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(TransportError::InvalidEnvelope);
            }
            let size = value
                .parse::<usize>()
                .map_err(|_| TransportError::TooLarge)?;
            if size > MAX_RESPONSE_BYTES {
                return Err(TransportError::TooLarge);
            }
            length = Some(size);
        } else if name.eq_ignore_ascii_case("content-type") {
            let mime = value.split(';').next().unwrap_or_default().trim();
            if json_type || !mime.eq_ignore_ascii_case("application/json") {
                return Err(TransportError::InvalidEnvelope);
            }
            json_type = true;
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            || name.eq_ignore_ascii_case("content-encoding")
        {
            return Err(TransportError::InvalidEnvelope);
        }
    }
    let size = length
        .filter(|_| json_type)
        .ok_or(TransportError::InvalidEnvelope)?;
    let mut body = vec![0; size];
    reader.read_exact(&mut body).map_err(io_error)?;
    Ok(body)
}

fn read_header_line<'a>(
    head: &mut io::Take<impl BufRead>,
    line: &'a mut Vec<u8>,
) -> Result<&'a str, TransportError> {
    line.clear();
    head.read_until(b'\n', line).map_err(io_error)?;
    let Some(text) = line.strip_suffix(b"\r\n") else {
        return Err(if head.limit() == 0 {
            TransportError::TooLarge
        } else {
            TransportError::InvalidEnvelope
        });
    };
    if !text
        .iter()
        .all(|&b| b == b'\t' || (b' '..=b'~').contains(&b))
    {
        return Err(TransportError::InvalidEnvelope);
    }
    std::str::from_utf8(text).map_err(|_| TransportError::InvalidEnvelope)
}

#[cfg(test)]
mod tests;
