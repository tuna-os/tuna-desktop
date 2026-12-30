//! A minimal HTTP/1.1 client for local daemons.
//!
//! One request per connection (`Connection: close`), a fixed timeout,
//! and a response cap, so a wedged or hostile local daemon can neither
//! hang nor flood an extension. Chunked responses are decoded; nothing
//! else of HTTP beyond what Tailscale's LocalAPI and Syncthing's REST
//! API answer with is supported.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::Path;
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

/// Send `request` over the Unix socket at `socket`.
pub fn unix(socket: &Path, request: &Request) -> io::Result<Response> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    exchange(
        &mut stream,
        request,
        TOTAL_TIMEOUT,
        UnixStream::set_read_timeout,
    )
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

// Streaming bodies, for files too big for [`MAX_RESPONSE`]. Reading
// stops at the end of the body; a connection that closes before it is
// complete is `UnexpectedEof`, so a short transfer is never mistaken
// for a whole one.

enum Body {
    Length(u64),
    Chunked { left: u64, done: bool },
    Close,
}

/// The reader over the socket plus bytes already read past the header.
pub struct StreamBody<R: Read> {
    inner: io::Chain<io::Cursor<Vec<u8>>, R>,
    kind: Body,
}

impl<R: Read> Read for StreamBody<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let eof = || io::Error::new(io::ErrorKind::UnexpectedEof, "body ended early");
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad chunked body");
        if buf.is_empty() {
            return Ok(0);
        }
        match &mut self.kind {
            Body::Length(left) => {
                if *left == 0 {
                    return Ok(0);
                }
                let want = buf.len().min(*left as usize);
                let n = self.inner.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(eof());
                }
                *left -= n as u64;
                Ok(n)
            }
            Body::Close => self.inner.read(buf),
            Body::Chunked { left, done } => {
                if *done {
                    return Ok(0);
                }
                if *left == 0 {
                    // A chunk-size line: hex digits, optional extension.
                    let mut line = Vec::new();
                    let mut b = [0u8; 1];
                    while !line.ends_with(b"\r\n") {
                        if self.inner.read(&mut b)? == 0 {
                            return Err(eof());
                        }
                        line.push(b[0]);
                        if line.len() > 64 {
                            return Err(bad());
                        }
                    }
                    let text = std::str::from_utf8(&line[..line.len() - 2]).map_err(|_| bad())?;
                    let size = u64::from_str_radix(text.split(';').next().unwrap_or("").trim(), 16)
                        .map_err(|_| bad())?;
                    if size == 0 {
                        *done = true;
                        return Ok(0);
                    }
                    *left = size;
                }
                let want = buf.len().min(*left as usize);
                let n = self.inner.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(eof());
                }
                *left -= n as u64;
                if *left == 0 {
                    // The CRLF after the chunk data.
                    let mut crlf = [0u8; 2];
                    self.inner.read_exact(&mut crlf).map_err(|_| eof())?;
                    if &crlf != b"\r\n" {
                        return Err(bad());
                    }
                }
                Ok(n)
            }
        }
    }
}

/// Send `request` over the Unix socket and return once the headers are
/// in; the body streams from the returned reader, each read bounded by
/// [`TIMEOUT`]. Nothing is capped here: the caller decides what to keep.
pub fn unix_stream(socket: &Path, request: &Request) -> io::Result<(u16, StreamBody<UnixStream>)> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(&request.encode())?;
    open(stream)
}

/// [`unix_stream`] for a feed that is quiet until it has news: once the
/// headers are in, reads wait for as long as it takes.
pub fn unix_watch(socket: &Path, request: &Request) -> io::Result<(u16, StreamBody<UnixStream>)> {
    let stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    // The same socket, to lift the timeout after the head is read.
    let handle = stream.try_clone()?;
    let mut writer = &stream;
    writer.write_all(&request.encode())?;
    let answer = open(stream)?;
    handle.set_read_timeout(None)?;
    Ok(answer)
}

/// Read the response head from `stream` and wrap what follows.
pub fn open<R: Read>(mut stream: R) -> io::Result<(u16, StreamBody<R>)> {
    let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_string());
    let mut raw = Vec::new();
    let mut b = [0u8; 1024];
    let split = loop {
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if raw.len() > 64 * 1024 {
            return Err(bad("header too large"));
        }
        let n = stream.read(&mut b)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "no header end",
            ));
        }
        raw.extend_from_slice(&b[..n]);
    };
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| bad("header not UTF-8"))?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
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
            length = v.parse::<u64>().ok();
        }
    }
    let kind = if chunked {
        Body::Chunked {
            left: 0,
            done: false,
        }
    } else if let Some(n) = length {
        Body::Length(n)
    } else {
        Body::Close
    };
    let rest = raw[split + 4..].to_vec();
    Ok((
        status,
        StreamBody {
            inner: io::Cursor::new(rest).chain(stream),
            kind,
        },
    ))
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
    fn streams_length_and_chunked_bodies_and_flags_short_ones() {
        let read = |raw: &[u8]| -> io::Result<Vec<u8>> {
            let (_, mut body) = open(raw)?;
            let mut out = Vec::new();
            body.read_to_end(&mut out)?;
            Ok(out)
        };
        assert_eq!(
            read(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhelloEXTRA").unwrap(),
            b"hello"
        );
        assert_eq!(
            read(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n")
                .unwrap(),
            b"abcde"
        );
        let short = read(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhello").unwrap_err();
        assert_eq!(short.kind(), io::ErrorKind::UnexpectedEof);
        let cut =
            read(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel").unwrap_err();
        assert_eq!(cut.kind(), io::ErrorKind::UnexpectedEof);
        let (status, _) =
            open(&b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"[..]).unwrap();
        assert_eq!(status, 404);
    }

    #[test]
    fn round_trip_over_a_unix_socket() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}")
                .unwrap();
            req
        });
        let r = unix(
            &path,
            &Request {
                method: "PATCH",
                path: "/localapi/v0/prefs",
                host: "local-tailscaled.sock",
                body: Some(br#"{"WantRunning":true}"#.to_vec()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.json().unwrap()["ok"], true);
        let sent = server.join().unwrap();
        assert!(sent.starts_with("PATCH /localapi/v0/prefs HTTP/1.1\r\n"));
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
