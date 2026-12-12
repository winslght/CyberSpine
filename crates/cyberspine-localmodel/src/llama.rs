//! Opt-in llama.cpp native /completion, no discovery, proxy or redirects.
use super::*;
use Error::{InvalidOutput, ProviderUnavailable};
use serde_json::json;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};

pub struct Llama;

/// Test endpoint restricted to an ephemeral IPv4 loopback listener.
pub struct FixtureEndpoint(u16);

impl FixtureEndpoint {
    pub fn bind() -> std::io::Result<(Self, std::net::TcpListener)> {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        Ok((Self(listener.local_addr()?.port()), listener))
    }
}

impl Provider for FixtureEndpoint {
    fn infer(&self, request: Request, deadline: Instant) -> Result<Inference, Error> {
        complete(self.0, request, deadline)
    }
}

impl Provider for Llama {
    fn infer(&self, request: Request, deadline: Instant) -> Result<Inference, Error> {
        complete(8080, request, deadline)
    }
}

fn remaining(deadline: Instant) -> Result<Duration, Error> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or(ProviderUnavailable)
}

fn complete(port: u16, request: Request, deadline: Instant) -> Result<Inference, Error> {
    let input = serde_json::to_string(&request).map_err(|_| InvalidOutput)?;
    let body = json!({
        "prompt": format!("Copy current into assessment. Escalate on peak or high following high. Otherwise stay quiet. Return JSON only.\nInput: {input}\nJSON:"),
        "temperature": 0, "seed": 42, "n_predict": MAX_GENERATED_TOKENS, "stream": false,
        "response_fields": ["content", "stop", "truncated", "tokens_evaluated", "tokens_predicted"],
        "json_schema": {
            "type": "object",
            "properties": {
                "assessment": {"enum": ["low","high","peak","app-a","app-b","active","idle","locked","temporary","unavailable"]},
                "decision": {"enum": ["quiet","escalate"]}
            },
            "required": ["assessment","decision"], "additionalProperties": false
        }
    }).to_string();
    let message = format!(
        "POST /completion HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut socket =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), remaining(deadline)?)
            .map_err(|_| ProviderUnavailable)?;
    let mut bytes = message.as_bytes();
    while !bytes.is_empty() {
        socket
            .set_write_timeout(Some(remaining(deadline)?))
            .map_err(|_| ProviderUnavailable)?;
        let written = socket.write(bytes).map_err(|_| ProviderUnavailable)?;
        if written == 0 {
            return Err(ProviderUnavailable);
        }
        bytes = &bytes[written..];
    }
    const MAX_WIRE: usize = 8192;
    let mut buf = [0; MAX_WIRE + 1];
    let mut used = 0;
    loop {
        socket
            .set_read_timeout(Some(remaining(deadline)?))
            .map_err(|_| ProviderUnavailable)?;
        let read = socket
            .read(&mut buf[used..])
            .map_err(|_| ProviderUnavailable)?;
        if read == 0 {
            break;
        }
        used += read;
        if used > MAX_WIRE {
            return Err(Error::LimitExceeded);
        }
    }
    parse(&buf[..used])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Completion {
    content: String,
    stop: bool,
    truncated: bool,
    tokens_evaluated: u32,
    tokens_predicted: u32,
}

fn parse(bytes: &[u8]) -> Result<Inference, Error> {
    let raw = std::str::from_utf8(bytes).map_err(|_| InvalidOutput)?;
    let (headers, body) = raw.split_once("\r\n\r\n").ok_or(InvalidOutput)?;
    let mut lines = headers.split("\r\n");
    let mut status = lines.next().ok_or(InvalidOutput)?.split_ascii_whitespace();
    if !matches!(status.next(), Some("HTTP/1.1" | "HTTP/1.0")) || status.next() != Some("200") {
        return Err(ProviderUnavailable);
    }
    let mut length = None;
    for line in lines {
        let (key, value) = line.split_once(':').ok_or(InvalidOutput)?;
        if key.trim() != key || key.eq_ignore_ascii_case("transfer-encoding") {
            return Err(InvalidOutput);
        }
        if key.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(InvalidOutput);
            }
            length = Some(value.trim().parse::<usize>().map_err(|_| InvalidOutput)?);
        }
    }
    if length != Some(body.len()) || !body.trim_start().starts_with('{') {
        return Err(InvalidOutput);
    }
    let completion: Completion = serde_json::from_str(body).map_err(|_| InvalidOutput)?;
    if completion.tokens_evaluated == 0 || completion.tokens_predicted == 0 {
        return Err(InvalidOutput);
    }
    Ok(Inference {
        prompt_tokens: completion.tokens_evaluated,
        generated_tokens: completion.tokens_predicted,
        response: if completion.stop && !completion.truncated {
            Response::decode(completion.content.as_bytes())
        } else {
            Err(InvalidOutput)
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn loopback_completion() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(MAX_TIMEOUT)).unwrap();
            let mut request = String::new();
            let mut buf = [0; 2048];
            loop {
                let n = socket.read(&mut buf).unwrap();
                assert!(n > 0);
                request.push_str(std::str::from_utf8(&buf[..n]).unwrap());
                if let Some((headers, body)) = request.split_once("\r\n\r\n")
                    && serde_json::from_str::<serde_json::Value>(body).is_ok()
                {
                    assert!(headers.starts_with("POST /completion HTTP/1.1"));
                    assert!(!headers.to_lowercase().contains("authorization"));
                    break;
                }
            }
            let body = json!({"stop":true,"truncated":false,"tokens_evaluated":90,"tokens_predicted":11,"content":r#"{"assessment":"low","decision":"quiet"}"#}).to_string();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let result = complete(
            port,
            Request {
                current: Situation::Low,
                prior: None,
                availability: Availability::Observed,
                privacy: PrivacyLevel::Internal,
            },
            Instant::now() + MAX_TIMEOUT,
        );
        server.join().unwrap();
        assert_eq!(result.unwrap().response.unwrap().decision, Decision::Quiet);
    }

    #[test]
    fn completion_requires_valid_usage_and_complete_content() {
        fn decode(body: serde_json::Value) -> Result<Inference, Error> {
            let body = body.to_string();
            let wire = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            parse(wire.as_bytes())
        }
        let mut body = json!({
            "content": r#"{"assessment":"peak","decision":"escalate"}"#,
            "stop": true, "truncated": false, "tokens_evaluated": 105
        });
        assert!(matches!(decode(body.clone()), Err(InvalidOutput)));
        for invalid in [json!(0), json!(-1), json!("12"), json!(4294967296_u64)] {
            body["tokens_predicted"] = invalid;
            assert!(matches!(decode(body.clone()), Err(InvalidOutput)));
        }
        body["tokens_predicted"] = json!(12);
        let sample = decode(body.clone()).unwrap();
        assert_eq!((sample.prompt_tokens, sample.generated_tokens), (105, 12));
        assert_eq!(sample.response.unwrap().decision, Decision::Escalate);
        body["truncated"] = json!(true);
        assert_eq!(decode(body).unwrap().response, Err(InvalidOutput));
    }

    #[test]
    fn reject_redirects_and_invalid_framing() {
        for response in [
            "HTTP/1.1 302 Found\r\nLocation: /\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{}",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
        ] {
            assert!(parse(response.as_bytes()).is_err());
        }
    }
}
