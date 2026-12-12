//! One authenticated request per local connection. Only an AgentProvider
//! can serve reads. The client implements the existing MCP provider contract.
use cyberspine_agent::AgentProvider;
use cyberspine_core::ContextSnapshot;
use cyberspine_mcp::{Provider, SensorStatus, shareable};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{Client, Server};
#[cfg(windows)]
pub mod windows;

const VERSION: u8 = 1;
const MAX_REQUEST: usize = 1024;
const MAX_RESPONSE: usize = 1024 * 1024;
type Token = [u8; 32];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u8,
    token: Token,
    method: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    version: u8,
    result: View,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum View {
    ContextSnapshot(ContextSnapshot),
    SensorStatus(Vec<SensorStatus>),
    Unavailable,
}

fn read_frame(stream: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    stream.read_exact(&mut size)?;
    let len = u32::from_be_bytes(size) as usize;
    if !(1..=limit).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes)?;
    // Serde can also decode structs from positional arrays.
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

fn write_frame(stream: &mut impl Write, value: &impl Serialize, limit: usize) -> io::Result<()> {
    let mut bytes = vec![0; limit];
    let mut remaining = bytes.as_mut_slice();
    serde_json::to_writer(&mut remaining, value).map_err(|_| io::ErrorKind::InvalidData)?;
    let len = limit - remaining.len();
    stream.write_all(&(len as u32).to_be_bytes())?;
    stream.write_all(&bytes[..len])?;
    stream.flush()
}

fn authenticated(expected: &Token, supplied: &Token) -> bool {
    // Fixed length, no prefix-dependent branches. Keep every XOR observable
    // so an optimizer cannot substitute a short-circuiting slice comparison.
    let mut diff = 0u8;
    for i in 0..expected.len() {
        diff |= std::hint::black_box(expected[i] ^ supplied[i]);
    }
    diff == 0
}

fn safe_view(view: &ContextSnapshot) -> bool {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .is_ok_and(|now| {
            shareable(view, now.as_millis() as i64)
                && view.facts.iter().all(|f| f.dedupe_key.is_none())
        })
}

fn handle(
    stream: &mut (impl Read + Write),
    token: &Token,
    agent: &AgentProvider,
) -> io::Result<()> {
    let request: Request = serde_json::from_slice(&read_frame(stream, MAX_REQUEST)?)
        .map_err(|_| io::ErrorKind::InvalidData)?;
    if !authenticated(token, &request.token) || request.version != VERSION {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let result = match request.method.as_str() {
        "context_snapshot" => agent
            .snapshot()
            .filter(safe_view)
            .map(View::ContextSnapshot),
        "sensor_status" => agent.sensors().map(View::SensorStatus),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    write_frame(
        stream,
        &Response {
            version: VERSION,
            result: result.unwrap_or(View::Unavailable),
        },
        MAX_RESPONSE,
    )
}

/// A stream is disposed after one exchange, including on framing errors.
pub trait Listener {
    type Stream: Read + Write;
    fn accept(&self) -> io::Result<Self::Stream>;
}

pub struct ReadServer<L> {
    listener: L,
    token: Token,
}

impl<L: Listener> ReadServer<L> {
    pub fn serve_one(&self, agent: &AgentProvider) -> io::Result<()> {
        let mut stream = self.listener.accept()?;
        if handle(&mut stream, &self.token, agent).is_err() {
            eprintln!("IPC exchange rejected or interrupted");
        }
        Ok(())
    }

    pub fn serve(&self, agent: &AgentProvider) -> io::Result<()> {
        loop {
            self.serve_one(agent)?;
        }
    }
}

pub trait Connector: Send + Sync + 'static {
    type Stream: Read + Write;
    fn connect(&self) -> io::Result<Self::Stream>;
}

/// Construct only after checking the token file and endpoint ownership.
pub struct ReadClient<C> {
    endpoint: C,
    token: Token,
}

impl<C: Connector> ReadClient<C> {
    fn request(&self, method: &str) -> Option<View> {
        let mut stream = self.endpoint.connect().ok()?;
        let req = Request {
            version: VERSION,
            token: self.token,
            method: method.into(),
        };
        write_frame(&mut stream, &req, MAX_REQUEST).ok()?;
        let bytes = read_frame(&mut stream, MAX_RESPONSE).ok()?;
        let reply: Response = serde_json::from_slice(&bytes).ok()?;
        // Nested domain types allow extensions in storage. Refuse fields
        // that would be silently discarded or defaulted on the wire.
        if reply.version != VERSION
            || serde_json::to_value(&reply).ok()?
                != serde_json::from_slice::<serde_json::Value>(&bytes).ok()?
        {
            return None;
        }
        Some(reply.result)
    }
}

impl<C: Connector> Provider for ReadClient<C> {
    fn snapshot(&self) -> Option<ContextSnapshot> {
        match self.request("context_snapshot")? {
            View::ContextSnapshot(view) if safe_view(&view) => Some(view),
            _ => None,
        }
    }
    fn sensors(&self) -> Option<Vec<SensorStatus>> {
        match self.request("sensor_status")? {
            View::SensorStatus(status) => Some(status),
            _ => None,
        }
    }
}
