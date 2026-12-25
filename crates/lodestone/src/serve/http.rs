//! Just enough HTTP/1.1 for the camera's page: one thread per connection.
use serde_json::{Value, json};
use std::borrow::Cow;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const MAX_HEAD: u64 = 16 * 1024;
const MAX_BODY: usize = 2_000_000;
const MAX_CONNECTIONS: usize = 64;
/// How long a browser may keep an unused connection open.
const IDLE: Duration = Duration::from_secs(30);
/// A viewer that takes nothing for this long is gone.
const STUCK: Duration = Duration::from_secs(10);

#[derive(Debug, Default, PartialEq)]
pub struct Request {
    pub method: String,
    /// Decoded, without the query.
    pub path: String,
    pub query: String,
    pub body: Vec<u8>,
    host: String,
    /// The site whose page sent this, if a browser says so.
    origin: Option<String>,
    close: bool,
}

impl Request {
    /// The body as JSON; an empty one is `{}`.
    pub fn json(&self) -> Result<Value, String> {
        if self.body.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(&self.body).map_err(|e| format!("not valid JSON: {e}"))
    }

    pub fn param(&self, name: &str) -> Option<String> {
        let mut pairs = self.query.split('&').filter_map(|p| p.split_once('='));
        pairs.find(|(k, _)| *k == name).map(|(_, v)| decode(v))
    }

    /// Sent by a page of another site, which must not be able to change settings.
    pub fn is_foreign(&self) -> bool {
        let Some(origin) = &self.origin else {
            return false;
        };
        let site = origin.split_once("://").map_or("", |(_, site)| site);
        !site.eq_ignore_ascii_case(&self.host)
    }
}

type Stream = Box<dyn FnOnce(&mut TcpStream) -> io::Result<()>>;

enum Body {
    Whole(Cow<'static, [u8]>),
    /// Written as it's made, until it ends or the viewer leaves.
    Stream(Stream),
}

pub struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Body,
}

impl Reply {
    pub fn bytes(kind: &str, body: impl Into<Cow<'static, [u8]>>) -> Self {
        Self {
            status: 200,
            headers: vec![("Content-Type", kind.into())],
            body: Body::Whole(body.into()),
        }
    }

    pub fn json(value: &impl serde::Serialize) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_default();
        Self::bytes("application/json", body).header("Cache-Control", "no-store")
    }

    pub fn error(status: u16, message: impl std::fmt::Display) -> Self {
        Self::json(&json!({"error": message.to_string()})).status(status)
    }

    pub fn stream(
        kind: &str,
        write: impl FnOnce(&mut TcpStream) -> io::Result<()> + 'static,
    ) -> Self {
        Self {
            status: 200,
            headers: vec![
                ("Content-Type", kind.into()),
                ("Cache-Control", "no-store".into()),
            ],
            body: Body::Stream(Box::new(write)),
        }
    }

    pub fn status(self, status: u16) -> Self {
        Self { status, ..self }
    }

    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// Returns whether the connection can be used again.
    fn send(self, to: &mut TcpStream, close: bool) -> io::Result<bool> {
        let close = close || matches!(self.body, Body::Stream(_));
        let mut head = format!("HTTP/1.1 {} {}\r\n", self.status, reason(self.status));
        for (name, value) in &self.headers {
            head += &format!("{name}: {value}\r\n");
        }
        if close {
            head += "Connection: close\r\n";
        }
        match self.body {
            Body::Whole(body) => {
                head += &format!("Content-Length: {}\r\n\r\n", body.len());
                let mut all = head.into_bytes();
                all.extend_from_slice(&body);
                to.write_all(&all)?;
            }
            Body::Stream(write) => {
                to.write_all((head + "\r\n").as_bytes())?;
                write(to)?;
            }
        }
        Ok(!close)
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        423 => "Locked",
        _ => "Internal Server Error",
    }
}

/// `%41` and the like, as text.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten();
        let byte = hex
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(byte.unwrap_or(b[i]));
        i += if byte.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// The next request. None if the connection ended instead. `go_ahead` is called when the sender
/// waits for permission to send the body.
fn read_request(
    from: &mut impl BufRead,
    mut go_ahead: impl FnMut() -> io::Result<()>,
) -> io::Result<Option<Request>> {
    let mut head = from.by_ref().take(MAX_HEAD);
    let mut line = String::new();
    let mut next = |line: &mut String| -> io::Result<bool> {
        line.clear();
        let n = head.read_line(line)?;
        if n > 0 && !line.ends_with('\n') {
            return Err(bad("the request is cut off or too long"));
        }
        line.truncate(line.trim_end().len());
        Ok(n > 0)
    };
    if !next(&mut line)? {
        return Ok(None);
    }
    let mut parts = line.split(' ');
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(bad("not an HTTP request"));
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut r = Request {
        method: method.into(),
        path: decode(path),
        query: query.into(),
        close: version != "HTTP/1.1",
        ..Request::default()
    };
    let (mut length, mut waits) = (0, false);
    loop {
        if !next(&mut line)? {
            return Err(bad("the request is cut off"));
        }
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(bad("a header has no colon"));
        };
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                length = value.parse().map_err(|_| bad("bad Content-Length"))?;
            }
            "transfer-encoding" => return Err(bad("chunked requests aren't supported")),
            "connection" => r.close |= value.eq_ignore_ascii_case("close"),
            "expect" => waits = value.eq_ignore_ascii_case("100-continue"),
            "host" => r.host = value.into(),
            "origin" => r.origin = Some(value.into()),
            _ => {}
        }
    }
    if length > MAX_BODY {
        return Err(bad("request too large"));
    }
    if waits {
        go_ahead()?;
    }
    r.body.resize(length, 0);
    from.read_exact(&mut r.body)?;
    Ok(Some(r))
}

fn talk(mut to: TcpStream, answer: &impl Fn(Request, IpAddr) -> Reply) -> io::Result<()> {
    let peer = to.peer_addr()?.ip().to_canonical();
    to.set_read_timeout(Some(IDLE))?;
    to.set_write_timeout(Some(STUCK))?;
    to.set_nodelay(true)?;
    let mut from = BufReader::new(to.try_clone()?);
    loop {
        let go_ahead = || (&to).write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let request = match read_request(&mut from, go_ahead) {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                return Reply::error(400, e).send(&mut to, true).map(|_| ());
            }
            Err(e) => return Err(e),
        };
        let close = request.close;
        if !answer(request, peer).send(&mut to, close)? {
            return Ok(());
        }
    }
}

/// Answers requests in the background, for as long as the program runs.
pub fn serve(
    listener: TcpListener,
    answer: impl Fn(Request, IpAddr) -> Reply + Send + Sync + 'static,
) {
    let answer = Arc::new(answer);
    let open = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let Ok(connection) = connection else {
                std::thread::sleep(Duration::from_millis(50)); // out of files, say
                continue;
            };
            if open.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
                open.fetch_sub(1, Ordering::Relaxed);
                continue; // hangs up
            }
            let (answer, held) = (answer.clone(), Held(open.clone()));
            std::thread::spawn(move || {
                let _held = held;
                let _ = talk(connection, &*answer); // the viewer left
            });
        }
    });
}

/// One open connection, given back even if answering it panics.
struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> io::Result<Option<Request>> {
        read_request(&mut text.as_bytes(), || Ok(()))
    }

    #[test]
    fn reads_requests() {
        let text = "POST /api/a%20b?x=1&sha=ab%63 HTTP/1.1\r\nHost: cam:5800\r\n\
                    content-length: 7\r\n\r\n{\"a\":1}GET / HTTP/1.1\r\n\r\n";
        let mut from = text.as_bytes();
        let r = read_request(&mut from, || Ok(())).unwrap().unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/api/a b"));
        assert_eq!(r.param("sha").as_deref(), Some("abc"));
        assert_eq!(r.param("nope"), None);
        assert_eq!(r.json().unwrap(), json!({"a": 1}));
        assert!(!r.close);
        let r = read_request(&mut from, || Ok(())).unwrap().unwrap();
        assert_eq!((r.path.as_str(), r.json().unwrap()), ("/", json!({})));
        assert_eq!(read_request(&mut from, || Ok(())).unwrap(), None);
    }

    #[test]
    fn refuses_bad_requests() {
        for text in [
            "hello\r\n\r\n",
            "GET / HTTP/1.1\r\nHost",
            "POST / HTTP/1.1\r\nContent-Length: 3000000\r\n\r\n",
            "POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
            "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
        ] {
            assert!(read(text).is_err(), "{text}");
        }
        assert!(read(&format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(20_000))).is_err());
        assert_eq!(decode("%zz%4"), "%zz%4");
    }

    #[test]
    fn knows_other_sites() {
        let from = |origin: &str| {
            let text = format!("POST / HTTP/1.1\r\nHost: cam:5800\r\n{origin}\r\n");
            read(&text).unwrap().unwrap().is_foreign()
        };
        assert!(!from(""));
        assert!(!from("Origin: http://cam:5800\r\n"));
        assert!(from("Origin: http://evil.example\r\n"));
        assert!(from("Origin: null\r\n"));
    }
}
