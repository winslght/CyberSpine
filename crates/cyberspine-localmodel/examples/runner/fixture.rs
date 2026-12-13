use cyberspine_localmodel::{MAX_RESIDUE_TOKENS, llama::FixtureEndpoint};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    net::TcpStream,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub enum Mode {
    Peak,
    Slow,
    Malformed,
    Empty,
    Oversized,
    Absent,
    OverTokens,
}

pub fn start(mode: Mode, delay: Duration) -> io::Result<(FixtureEndpoint, Server)> {
    let (endpoint, listener) = FixtureEndpoint::bind()?;
    listener.set_nonblocking(true)?;
    let (stop, rx) = mpsc::channel();
    if matches!(mode, Mode::Absent) {
        drop(listener);
        return Ok((endpoint, Server { stop, worker: None }));
    }
    let worker = thread::Builder::new().spawn(move || {
        let mut requests = 0;
        loop {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    requests += 1;
                    let Ok(peak) = read_peak(&mut socket) else { continue };
                    if !delay.is_zero() && stopped(&rx, delay) {
                        break;
                    }
                    let body = reply(mode, peak);
                    if socket.set_write_timeout(Some(Duration::from_millis(100))).is_ok() {
                        let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if stopped(&rx, Duration::from_millis(1)) { break; }
                }
                Err(_) => break,
            }
        }
        requests
    })?;
    Ok((
        endpoint,
        Server {
            stop,
            worker: Some(worker),
        },
    ))
}

fn stopped(rx: &mpsc::Receiver<()>, wait: Duration) -> bool {
    !matches!(rx.recv_timeout(wait), Err(mpsc::RecvTimeoutError::Timeout))
}

pub struct Server {
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<usize>>,
}

impl Server {
    pub fn finish(self) -> Option<usize> {
        let _ = self.stop.send(());
        self.worker.map_or(Some(0), |worker| worker.join().ok())
    }
}

fn read_peak(socket: &mut TcpStream) -> io::Result<bool> {
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut buf = [0; 4096];
    let mut used = 0;
    while used < buf.len() {
        socket.set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
        let n = socket.read(&mut buf[used..])?;
        if n == 0 {
            break;
        }
        used += n;
        if let Ok(raw) = std::str::from_utf8(&buf[..used])
            && let Some((headers, body)) = raw.split_once("\r\n\r\n")
            && headers.starts_with("POST /completion HTTP/1.1\r\n")
            && let Ok(request) = serde_json::from_str::<Value>(body)
            && let Some(prompt) = request["prompt"].as_str()
            && prompt.starts_with("Now ")
        {
            return Ok(prompt.starts_with(r#"Now "peak";"#));
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

fn reply(mode: Mode, peak: bool) -> String {
    let content = match mode {
        Mode::Malformed => return "private-canary{".into(),
        Mode::Oversized => return "private-canary".repeat(700),
        Mode::Empty => "",
        _ if peak => "E",
        _ => "Q",
    };
    json!({
        "stop": true, "truncated": false, "content": content,
        "tokens_evaluated": 96,
        "tokens_predicted": if matches!(mode, Mode::OverTokens) { MAX_RESIDUE_TOKENS + 1 } else { 1 }
    })
    .to_string()
}
