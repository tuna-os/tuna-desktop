//! A minimal HTTP/1.1 client for local daemons.
//!
//! One request per connection (`Connection: close`), a fixed timeout,
//! and a response cap, so a wedged or hostile local daemon can neither
//! hang nor flood an extension. Chunked responses are decoded; nothing
//! else of HTTP beyond what such a daemon's API answers with is supported.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// Largest response read.
pub const MAX_RESPONSE: usize = 4 * 1024 * 1024;
pub const TIMEOUT: Duration = Duration::from_secs(10);
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// A request: method, path, extra headers and an optional JSON body.
#[derive(Debug, Clone, Default)]
pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub host: &'a str,
    pub headers: Vec<(&'a str, String)>,
    pub body: Option<Vec<u8>>,
}

impl Request<'_> {
    fn encode(&self) -> Vec<u8> {
        let mut out = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: application/json\r\n",
            self.method, self.path, self.host
        );
        for (k, v) in &self.headers {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        if let Some(body) = &self.body {
            out.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            ));
        }
        out.push_str("\r\n");
        let mut bytes = out.into_bytes();
        if let Some(body) = &self.body {
            bytes.extend_from_slice(body);
        }
        bytes
    }
}

/// Send `request` over TCP to `addr` (a loopback daemon).
pub fn tcp(addr: SocketAddr, request: &Request) -> io::Result<Response> {
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    exchange(
        &mut stream,
        request,
        TOTAL_TIMEOUT,
        TcpStream::set_read_timeout,
    )
}

struct ByDeadline<'a, S> {
    stream: &'a mut S,
    deadline: Instant,
    set_read_timeout: fn(&S, Option<Duration>) -> io::Result<()>,
}

impl<S: Read> Read for ByDeadline<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        (self.set_read_timeout)(self.stream, Some(left.min(TIMEOUT)))?;
        self.stream.read(buf).map_err(|error| match error.kind() {
            io::ErrorKind::WouldBlock => io::ErrorKind::TimedOut.into(),
            _ => error,
        })
    }
}

fn exchange<S: Read + Write>(
    stream: &mut S,
    request: &Request,
    total: Duration,
    set_read_timeout: fn(&S, Option<Duration>) -> io::Result<()>,
) -> io::Result<Response> {
    let deadline = Instant::now() + total;
    stream.write_all(&request.encode())?;
    let mut raw = Vec::new();
    ByDeadline {
        stream,
        deadline,
        set_read_timeout,
    }
    .take(MAX_RESPONSE as u64 + 1)
    .read_to_end(&mut raw)?;
    if raw.len() > MAX_RESPONSE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "response too large",
        ));
    }
    parse(&raw)
}

/// Parse a complete response.
pub fn parse(raw: &[u8]) -> io::Result<Response> {
    let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_string());
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| bad("no header end"))?;
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| bad("header not UTF-8"))?;
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(|| bad("no status line"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| bad("bad status line"))?;
    let mut chunked = false;
    let mut length = None;
    for line in lines {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        if k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked") {
            chunked = true;
        } else if k == "content-length" {
            length = v.parse::<usize>().ok();
        }
    }
    let body = if chunked {
        dechunk(body).ok_or_else(|| bad("bad chunked body"))?
    } else if let Some(n) = length {
        body.get(..n).ok_or_else(|| bad("short body"))?.to_vec()
    } else {
        body.to_vec()
    };
    Ok(Response { status, body })
}

fn dechunk(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let end = body.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(&body[..end]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        body = &body[end + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(body.get(..size)?);
        body = body.get(size + 2..)?;
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn parses_length_and_chunked_bodies() {
        let r = parse(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}extra").unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"{}"[..]));
        let r = parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n")
            .unwrap();
        assert_eq!(r.json().unwrap()["a"], 1);
        let r = parse(b"HTTP/1.0 403 Forbidden\r\n\r\nno").unwrap();
        assert!(!r.ok());
        assert!(parse(b"garbage").is_err());
    }

    #[test]
    fn round_trip_over_tcp() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}")
                .unwrap();
            req
        });
        let r = tcp(
            addr,
            &Request {
                method: "PATCH",
                path: "/readings",
                host: "127.0.0.1",
                body: Some(br#"{"WantRunning":true}"#.to_vec()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.json().unwrap()["ok"], true);
        let sent = server.join().unwrap();
        assert!(sent.starts_with("PATCH /readings HTTP/1.1\r\n"));
        assert!(sent.contains("Content-Length: 20"));
    }

    #[test]
    fn a_trickling_answer_ends_at_the_overall_deadline() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let trickle = std::thread::spawn(move || {
            for byte in b"HTTP/1.1 200 OK\r\nContent-Length: 400\r\n\r\n"
                .iter()
                .cycle()
                .take(100)
            {
                if server.write_all(&[*byte]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let started = Instant::now();
        let error = exchange(
            &mut client,
            &Request::default(),
            Duration::from_millis(300),
            UnixStream::set_read_timeout,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(client);
        trickle.join().unwrap();
    }
}
