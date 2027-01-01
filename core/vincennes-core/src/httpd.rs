//! A small HTTP server for this Mac only. The helper and the gateway both answer through it.
//!
//! It listens on 127.0.0.1. Every request needs the secret token, has to name this Mac in `Host`, and
//! may not come from a web page: browsers add an `Origin`, and nothing here is meant for them. That
//! closes the usual ways for a site to reach a local server, DNS rebinding included.

use serde_json::{json, Value};
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 40 * 1024 * 1024;
const MAX_OPEN: usize = 64;
const PATIENCE: Duration = Duration::from_secs(30);

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// Where an answer goes. Dropping it unanswered closes the connection.
pub struct Responder {
    stream: TcpStream,
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        _ => "Error",
    }
}

impl Responder {
    pub async fn send(mut self, status: u16, mime: &str, body: &[u8]) -> io::Result<()> {
        let head = format!(
            "HTTP/1.1 {status} {}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
            reason(status),
            body.len()
        );
        self.stream.write_all(head.as_bytes()).await?;
        self.stream.write_all(body).await?;
        self.stream.shutdown().await
    }

    pub async fn json(self, status: u16, value: &Value) -> io::Result<()> {
        self.send(status, "application/json", value.to_string().as_bytes()).await
    }

    pub async fn problem(self, status: u16, message: &str) -> io::Result<()> {
        self.json(status, &json!({"error": {"message": message, "type": "invalid_request_error"}})).await
    }

    /// Starts a stream of server-sent events. The length is not known, so the end of the connection ends it.
    pub async fn events(mut self) -> io::Result<EventStream> {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nX-Accel-Buffering: no\r\nConnection: close\r\n\r\n";
        self.stream.write_all(head.as_bytes()).await?;
        Ok(EventStream { stream: self.stream })
    }

    /// Ends when the other side hangs up. Lets work that nobody waits for any more be stopped.
    pub async fn gone(&mut self) {
        let mut rest = [0u8; 256];
        while matches!(self.stream.read(&mut rest).await, Ok(n) if n > 0) {}
    }
}

pub struct EventStream {
    stream: TcpStream,
}

impl EventStream {
    pub async fn event(&mut self, value: &Value) -> io::Result<()> {
        self.raw(&format!("data: {value}\n\n")).await
    }

    pub async fn raw(&mut self, text: &str) -> io::Result<()> {
        self.stream.write_all(text.as_bytes()).await?;
        self.stream.flush().await
    }

    pub async fn gone(&mut self) {
        let mut rest = [0u8; 256];
        while matches!(self.stream.read(&mut rest).await, Ok(n) if n > 0) {}
    }

    pub async fn end(mut self) -> io::Result<()> {
        self.stream.shutdown().await
    }
}

/// Compares in the same time whatever the difference is.
pub fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |sum, (x, y)| sum | (x ^ y)) == 0
}

/// What is wrong with a request before anything looks at what it asks for.
fn refusal(request: &Request, token: &str) -> Option<(u16, &'static str)> {
    if request.header("origin").is_some_and(|o| !o.is_empty()) {
        return Some((403, "Web pages can't use this."));
    }
    let host = request.header("host").unwrap_or("");
    let name = host.rsplit_once(':').filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit())).map_or(host, |(name, _)| name);
    if name != "127.0.0.1" && name != "localhost" {
        return Some((403, "This answers only to 127.0.0.1."));
    }
    let given = request.header("authorization").and_then(|a| a.strip_prefix("Bearer ")).unwrap_or("").trim();
    if !same_secret(given.as_bytes(), token.as_bytes()) {
        return Some((401, "The token is missing or wrong."));
    }
    None
}

async fn read_request(stream: &mut TcpStream) -> io::Result<Result<Request, u16>> {
    let mut buffer = Vec::new();
    let end = loop {
        // Only the new bytes can hold the end of the head.
        let from = buffer.len().saturating_sub(3);
        if stream.read_buf(&mut buffer).await? == 0 {
            return Ok(Err(400));
        }
        if let Some(at) = buffer[from..].windows(4).position(|w| w == b"\r\n\r\n") {
            break from + at;
        }
        if buffer.len() > MAX_HEAD {
            return Ok(Err(413));
        }
    };
    let Ok(head) = std::str::from_utf8(&buffer[..end]) else { return Ok(Err(400)) };
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(target), Some("HTTP/1.1" | "HTTP/1.0")) = (first.next(), first.next(), first.next()) else {
        return Ok(Err(400));
    };
    let headers: Vec<(String, String)> =
        lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).collect();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut request = Request { method: method.to_owned(), path: path.to_owned(), query: query.to_owned(), headers, body: Vec::new() };
    let mut body = buffer.split_off(end + 4);
    if request.header("transfer-encoding").is_some_and(|t| t.eq_ignore_ascii_case("chunked")) {
        request.body = match unchunk(stream, body).await? {
            Some(body) => body,
            None => return Ok(Err(413)),
        };
        return Ok(Ok(request));
    }
    let length: usize = request.header("content-length").map_or(Some(0), |n| n.parse().ok()).unwrap_or(usize::MAX);
    if length > MAX_BODY {
        return Ok(Err(413));
    }
    while body.len() < length {
        if stream.read_buf(&mut body).await? == 0 {
            return Ok(Err(400));
        }
    }
    body.truncate(length);
    request.body = body;
    Ok(Ok(request))
}

/// Some clients send a body in chunks. `None` when it is too long or broken.
async fn unchunk(stream: &mut TcpStream, mut buffer: Vec<u8>) -> io::Result<Option<Vec<u8>>> {
    let (mut out, mut at) = (Vec::new(), 0);
    loop {
        let line = loop {
            if let Some(end) = buffer[at..].windows(2).position(|w| w == b"\r\n") {
                break at + end;
            }
            if buffer.len() > MAX_BODY + MAX_HEAD || stream.read_buf(&mut buffer).await? == 0 {
                return Ok(None);
            }
        };
        let size = std::str::from_utf8(&buffer[at..line]).ok().and_then(|s| usize::from_str_radix(s.split(';').next()?.trim(), 16).ok());
        let Some(size) = size.filter(|s| *s <= MAX_BODY && out.len() + s <= MAX_BODY) else { return Ok(None) };
        at = line + 2;
        while buffer.len() < at + size + 2 {
            if stream.read_buf(&mut buffer).await? == 0 {
                return Ok(None);
            }
        }
        if size == 0 {
            return Ok(Some(out));
        }
        out.extend_from_slice(&buffer[at..at + size]);
        at += size + 2;
    }
}

/// Binds the port, or any free one when it is taken or zero.
pub async fn bind(port: u16) -> io::Result<TcpListener> {
    match TcpListener::bind(("127.0.0.1", port)).await {
        Err(e) if port != 0 && e.kind() == io::ErrorKind::AddrInUse => TcpListener::bind(("127.0.0.1", 0)).await,
        other => other,
    }
}

/// Answers until `stop`. Each request runs on its own, and ends with the server.
pub async fn serve<F, W>(listener: TcpListener, token: String, stop: CancellationToken, handler: F)
where
    F: Fn(Request, Responder) -> W + Send + Sync + 'static,
    W: Future<Output = ()> + Send + 'static,
{
    let (handler, token, room) = (Arc::new(handler), Arc::new(token), Arc::new(Semaphore::new(MAX_OPEN)));
    loop {
        let accepted = tokio::select! {
            _ = stop.cancelled() => return,
            accepted = listener.accept() => accepted,
        };
        let Ok((mut stream, _)) = accepted else {
            // Out of file handles, most likely. A pause keeps the loop from spinning.
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Ok(place) = room.clone().try_acquire_owned() else { continue };
        let (handler, token, stop) = (handler.clone(), token.clone(), stop.clone());
        tokio::spawn(async move {
            let _place = place;
            let work = async {
                let _ = stream.set_nodelay(true);
                let request = match tokio::time::timeout(PATIENCE, read_request(&mut stream)).await {
                    Ok(Ok(Ok(request))) => request,
                    Ok(Ok(Err(status))) => return drop(Responder { stream }.problem(status, "That request can't be read.").await),
                    _ => return,
                };
                let responder = Responder { stream };
                match refusal(&request, &token) {
                    Some((status, why)) => drop(responder.problem(status, why).await),
                    None => handler(request, responder).await,
                }
            };
            tokio::select! { _ = stop.cancelled() => {}, _ = work => {} }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends raw bytes and gives the whole answer.
    async fn say(port: u16, raw: &[u8]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(raw).await.unwrap();
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn only_the_right_caller_gets_in() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        runtime.block_on(async {
            let listener = bind(0).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let stop = CancellationToken::new();
            tokio::spawn(serve(listener, "s3cret".into(), stop.clone(), |request: Request, to: Responder| async move {
                let _ = to.json(200, &json!({"path": request.path, "body": String::from_utf8_lossy(&request.body)})).await;
            }));
            let good = say(port, b"POST /a?b=1 HTTP/1.1\r\nHost: 127.0.0.1:9\r\nAuthorization: Bearer s3cret\r\nContent-Length: 2\r\n\r\nhi").await;
            assert!(good.starts_with("HTTP/1.1 200") && good.contains(r#""body":"hi""#) && good.contains(r#""path":"/a""#), "{good}");
            let chunked = say(
                port,
                b"POST / HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer s3cret\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n3;x=y\r\n yo\r\n0\r\n\r\n",
            )
            .await;
            assert!(chunked.contains(r#""body":"hi yo""#), "{chunked}");
            for (raw, status) in [
                ("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n", 401),
                ("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer s3cre7\r\n\r\n", 401),
                ("GET / HTTP/1.1\r\nHost: evil.example\r\nAuthorization: Bearer s3cret\r\n\r\n", 403),
                ("GET / HTTP/1.1\r\nHost: 127.0.0.1.evil.example\r\nAuthorization: Bearer s3cret\r\n\r\n", 403),
                ("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://venice.ai\r\nAuthorization: Bearer s3cret\r\n\r\n", 403),
                ("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: null\r\nAuthorization: Bearer s3cret\r\n\r\n", 403),
                ("nonsense\r\n\r\n", 400),
                ("POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 99999999999\r\n\r\n", 413),
                ("POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: -4\r\n\r\n", 413),
            ] {
                let answer = say(port, raw.as_bytes()).await;
                assert!(answer.starts_with(&format!("HTTP/1.1 {status} ")), "{raw} got {answer}");
            }
            stop.cancel();
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
        });
    }

    #[test]
    fn secrets_compare_whole() {
        assert!(same_secret(b"abc", b"abc"));
        assert!(!same_secret(b"abc", b"abd") && !same_secret(b"abc", b"ab") && !same_secret(b"", b"a"));
    }
}
