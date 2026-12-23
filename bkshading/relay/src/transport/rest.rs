//! The relay's camera transport since shading#6: Blackmagic's REST API
//! (`http://<camera>/control/api/v1/...`) over the camera's own USB-C CDC-NCM link.
//!
//! Plain HTTP/1.1 over a blocking `std::net::TcpStream`, the same no-client-crate approach as the
//! relay's register path (`register.rs`), so the arm64 cross-build stays dependency-light. The
//! camera transport runs on blocking threads (`spawn_blocking`), hence std, not tokio. Every
//! request is bounded by one deadline (connect + write + read), so a camera that stops answering can
//! never hold a read cycle or a write. Bodies may come with a `Content-Length` or
//! `Transfer-Encoding: chunked`, or end at the close.
//!
//! A connection is kept and used again (shading#103): a Pocket 4K's web server stopped after about a
//! million of them. Requests that run at the same time have one each, so a focus command never waits
//! for a read cycle.
//!
//! Endpoints and JSON shapes are `bkshading_proto::rest`; the pure assembly is
//! `bkshading_proto::read`.

use std::fmt;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bkshading_proto::read::RestWrite;
use bkshading_proto::rest::{self, Product, RestRead};
use serde::de::DeserializeOwned;

use super::lock;

/// The camera's HTTP port (it also serves HTTPS on 443; the relay carries no TLS).
pub const CAMERA_HTTP_PORT: u16 = 80;

/// One request's whole budget: connect, send, read the answer. A camera on its own USB link
/// answers in milliseconds; a read cycle is 13 requests and the service polls `/api/state` with a
/// 1.5 s timeout, so a camera that stops answering must fail fast.
pub const REST_TIMEOUT: Duration = Duration::from_millis(1000);

/// The largest answer the relay reads (the biggest, `supportedFormats`, is a few KB).
pub const MAX_RESPONSE_BYTES: usize = 1 << 20;

/// Where the camera's REST API answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraAddr {
    pub host: String,
    pub port: u16,
}

impl fmt::Display for CameraAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

/// Parses `host`, `host:port` or `http://host[:port][/]` (the `--camera` flag). Only plain
/// `http`. Give an IPv4 address: a DNS name works, but its lookup runs outside the request deadline
/// (std has no bounded resolver) and only its first address is tried.
pub fn parse_camera_addr(raw: &str) -> Result<CameraAddr, String> {
    let t = raw.trim();
    let rest = match t.get(..7) {
        Some(scheme) if scheme.eq_ignore_ascii_case("http://") => &t[7..],
        _ => t,
    }
    .trim_end_matches('/');
    if rest.contains("://") || rest.contains('/') {
        return Err(format!(
            "camera address must be host[:port] or http://host[:port] (got {raw:?})"
        ));
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (
            h,
            p.parse::<u16>()
                .map_err(|_| format!("bad port in camera address {raw:?}"))?,
        ),
        None => (rest, CAMERA_HTTP_PORT),
    };
    if host.is_empty()
        || port == 0
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
    {
        return Err(format!("bad host in camera address {raw:?}"));
    }
    Ok(CameraAddr {
        host: host.to_string(),
        port,
    })
}

/// One HTTP answer: status and body text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

/// Why a REST call did not give a usable value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestError {
    /// No HTTP answer at all: connect refused, timeout, a reset, a malformed response. The camera
    /// is gone or not a camera — a read cycle stops at the first one.
    Transport(String),
    /// The camera answered with a non-2xx status (not implemented, refused, out of range).
    Status { status: u16, body: String },
    /// A 2xx answer whose body is not the JSON this endpoint documents.
    Decode(String),
}

impl fmt::Display for RestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RestError::Transport(e) => write!(f, "no answer: {e}"),
            RestError::Status { status, body } => {
                write!(f, "status {status}: {}", body_tail(body))
            }
            RestError::Decode(e) => write!(f, "undecodable answer: {e}"),
        }
    }
}

impl std::error::Error for RestError {}

/// The first 200 characters of a body, on one line (for logs and error messages).
pub fn body_tail(body: &str) -> String {
    let one: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 200 {
        format!("{}…", one.chars().take(200).collect::<String>())
    } else {
        one
    }
}

/// The exact request bytes of one call.
pub fn build_request(method: &str, addr: &CameraAddr, path: &str, body: Option<&str>) -> String {
    let mut req = format!(
        "{method} {prefix}{path} HTTP/1.1\r\nHost: {addr}\r\nAccept: application/json\r\n",
        prefix = rest::API_PREFIX,
    );
    match body {
        Some(b) => req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}",
            b.len()
        )),
        None => req.push_str("Content-Length: 0\r\n\r\n"),
    }
    req
}

/// Where the header block ends (the index just past `\r\n\r\n`).
fn header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// Decodes a `Transfer-Encoding: chunked` body. `Ok(None)` = not complete yet (the terminating
/// zero-size chunk has not arrived).
pub fn decode_chunked(mut data: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = data.windows(2).position(|w| w == b"\r\n") else {
            return Ok(None);
        };
        let size_line = std::str::from_utf8(&data[..line_end])
            .map_err(|_| "chunk size line is not text".to_string())?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("bad chunk size {size_hex:?}"))?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(Some(out));
        }
        if size > MAX_RESPONSE_BYTES {
            return Err(format!(
                "chunk of {size} bytes is over the {MAX_RESPONSE_BYTES}-byte cap"
            ));
        }
        if data.len() < size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

/// Parses a raw HTTP/1.x response. `Ok(None)` = not complete yet; `eof` = the peer closed, so a
/// body without a length ends here.
pub fn parse_response(raw: &[u8], eof: bool) -> Result<Option<HttpResponse>, String> {
    Ok(parse_answer(raw, eof)?.map(|(resp, _)| resp))
}

/// [`parse_response`], and whether the connection can carry another request: the answer leaves it
/// open, and nothing stands behind its end.
fn parse_answer(raw: &[u8], eof: bool) -> Result<Option<(HttpResponse, bool)>, String> {
    // Interim 1xx answers (100 Continue) come before the real one: skip them, in a loop (a broken
    // peer sending thousands must not recurse the stack away).
    let mut raw = raw;
    let (end, head) = loop {
        let Some(end) = header_end(raw) else {
            return if eof {
                Err(format!(
                    "connection closed before the headers ended ({} bytes)",
                    raw.len()
                ))
            } else {
                Ok(None)
            };
        };
        let head = String::from_utf8_lossy(&raw[..end]).into_owned();
        let interim = head.starts_with("HTTP/1.")
            && head
                .split_whitespace()
                .nth(1)
                .is_some_and(|c| c.starts_with('1') && c.len() == 3);
        if !interim {
            break (end, head);
        }
        raw = &raw[end..];
    };
    let status = {
        let line = head.lines().next().unwrap_or("");
        let mut parts = line.split_whitespace();
        let version = parts.next().unwrap_or("");
        if !version.starts_with("HTTP/1.") {
            return Err(format!("not an HTTP/1.x status line: {line:?}"));
        }
        parts
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| format!("no status code in {line:?}"))?
    };
    let body = &raw[end..];
    let chunked = header_value(&head, "transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let mut ends_here = false;
    let bytes: Vec<u8> = if chunked {
        match decode_chunked(body)? {
            Some(b) => {
                ends_here = body.ends_with(b"\r\n0\r\n\r\n") || body == b"0\r\n\r\n";
                b
            }
            None if eof => return Err("connection closed inside a chunked body".into()),
            None => return Ok(None),
        }
    } else if let Some(len) = header_value(&head, "content-length") {
        let len: usize = len
            .parse()
            .map_err(|_| format!("bad Content-Length {len:?}"))?;
        if body.len() < len {
            return if eof {
                Err(format!(
                    "connection closed after {} of {len} body bytes",
                    body.len()
                ))
            } else {
                Ok(None)
            };
        }
        ends_here = body.len() == len;
        body[..len].to_vec()
    } else if status == 204 || status == 304 {
        ends_here = body.is_empty();
        Vec::new()
    } else if eof {
        body.to_vec()
    } else {
        return Ok(None);
    };
    let closes =
        header_value(&head, "connection").is_some_and(|v| v.to_ascii_lowercase().contains("close"));
    let keeps = ends_here && !eof && !closes && head.starts_with("HTTP/1.1 ");
    let resp = HttpResponse {
        status,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    };
    Ok(Some((resp, keeps)))
}

/// The JSON body of a write (`None` = a bodiless PUT, `doAuto`). A frame rate is only the change:
/// [`RestClient::write`] sends it inside the camera's whole format ([`format_body`]).
pub fn write_body(w: &RestWrite) -> Option<String> {
    let v = match w {
        RestWrite::FrameRate(label) => serde_json::json!({ "frameRate": label }),
        RestWrite::ApertureStop(f) => serde_json::json!({ "apertureStop": f }),
        RestWrite::Iso(n) => serde_json::json!({ "iso": n }),
        RestWrite::ShutterSpeed(n) => serde_json::json!({ "shutterSpeed": n }),
        RestWrite::ShutterAngle(n) => serde_json::json!({ "shutterAngle": n }),
        RestWrite::WhiteBalance(k) => serde_json::json!({ "whiteBalance": k }),
        RestWrite::Tint(t) => serde_json::json!({ "whiteBalanceTint": t }),
        RestWrite::AutoWhiteBalance => return None,
    };
    Some(v.to_string())
}

/// The body that changes only the frame rate of `format` (the camera's own `GET system/format`). The
/// Pocket 4K at fw 9.8 answers 400 "Invalid format" unless all four fields are there (shading#79,
/// live cam5 21.12.2026). `offSpeedEnabled` is never sent: the camera keeps it (shading#77).
pub fn format_body(format: &serde_json::Value, label: &str) -> String {
    let mut body = serde_json::Map::new();
    for key in ["codec", "recordResolution", "sensorResolution"] {
        if let Some(v) = format.get(key).filter(|v| !v.is_null()) {
            body.insert(key.into(), v.clone());
        }
    }
    body.insert("frameRate".into(), label.into());
    serde_json::Value::Object(body).to_string()
}

/// The body that changes only the codec of `format` (the camera's own `GET system/format`,
/// shading#83). Like [`format_body`], with the frame rate kept.
pub fn codec_body(format: &serde_json::Value, codec: &str) -> String {
    let mut with_codec = format.clone();
    with_codec["codec"] = codec.into();
    let rate = format.get("frameRate").and_then(|r| r.as_str());
    format_body(&with_codec, rate.unwrap_or_default())
}

/// A write that did not happen, and the request that failed: the `PUT` with the body that was sent,
/// or the `GET` a frame-rate write starts with.
#[derive(Debug)]
pub struct WriteFailed {
    pub error: RestError,
    pub request: String,
}

/// How long an unused connection is kept. The read cycle comes every 10 s; a Pocket 4K still
/// answered on one after 30 s (measured 23.12.2026).
const MAX_IDLE: Duration = Duration::from_secs(30);

/// The unused connections to one camera, and what went over all of them.
#[derive(Debug, Default)]
struct Pool {
    idle: Mutex<Vec<(TcpStream, Instant)>>,
    connections: AtomicU64,
    requests: AtomicU64,
}

impl Pool {
    /// The connection used last, when the camera has not closed it.
    fn take(&self) -> Option<TcpStream> {
        let mut idle = lock(&self.idle);
        idle.retain(|(_, since)| since.elapsed() < MAX_IDLE);
        while let Some((stream, _)) = idle.pop() {
            if is_open(&stream) {
                return Some(stream);
            }
        }
        None
    }

    fn put(&self, stream: TcpStream) {
        lock(&self.idle).push((stream, Instant::now()));
    }

    /// One of them broke: the others are of the same camera, before the same loss.
    fn clear(&self) {
        lock(&self.idle).clear();
    }
}

/// Whether nothing waits on an unused connection: neither its end nor bytes nobody asked for.
fn is_open(stream: &TcpStream) -> bool {
    let peeked = stream
        .set_nonblocking(true)
        .and_then(|()| stream.peek(&mut [0u8]));
    stream.set_nonblocking(false).is_ok()
        && peeked.is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
}

/// Why an exchange gave no answer.
enum Broken {
    /// The connection ended before the first byte of an answer.
    Ended(String),
    Failed(String),
}

impl Broken {
    fn text(self) -> String {
        match self {
            Broken::Ended(e) | Broken::Failed(e) => e,
        }
    }
}

/// What is left of one request's budget.
struct Deadline {
    at: Instant,
    budget: Duration,
}

impl Deadline {
    fn left(&self, what: &str) -> Result<Duration, String> {
        self.at
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| format!("{what}: no answer within {} ms", self.budget.as_millis()))
    }
}

/// A REST client for one camera address. Its clones share the camera's connections.
#[derive(Debug, Clone)]
pub struct RestClient {
    pub addr: CameraAddr,
    pub timeout: Duration,
    pool: Arc<Pool>,
}

impl RestClient {
    pub fn new(addr: CameraAddr, timeout: Duration) -> Self {
        RestClient {
            addr,
            timeout,
            pool: Arc::default(),
        }
    }

    /// The same camera and connections with another budget per request.
    pub fn with_timeout(&self, timeout: Duration) -> Self {
        RestClient {
            timeout,
            ..self.clone()
        }
    }

    /// The connections opened and the requests sent since this camera was found.
    pub fn traffic(&self) -> (u64, u64) {
        (
            self.pool.connections.load(Ordering::Relaxed),
            self.pool.requests.load(Ordering::Relaxed),
        )
    }

    fn socket_addr(&self) -> Result<SocketAddr, String> {
        (self.addr.host.as_str(), self.addr.port)
            .to_socket_addrs()
            .map_err(|e| format!("resolve {}: {e}", self.addr))?
            .next()
            .ok_or_else(|| format!("resolve {}: no address", self.addr))
    }

    /// One HTTP exchange inside [`RestClient::timeout`]. `Err` only for a transport failure.
    ///
    /// A kept connection that ends before the answer begins costs one more try on a new one: the
    /// camera had closed it. That is for `GET` and `PUT`, whose repetition changes nothing. A `POST`
    /// (a record press) goes over a new connection and is sent once.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<HttpResponse, String> {
        let deadline = Deadline {
            at: Instant::now() + self.timeout,
            budget: self.timeout,
        };
        let request = build_request(method, &self.addr, path, body);
        self.pool.requests.fetch_add(1, Ordering::Relaxed);
        if matches!(method, "GET" | "PUT") {
            if let Some(stream) = self.pool.take() {
                match self.exchange(stream, &request, &deadline) {
                    Err(Broken::Ended(e)) => {
                        tracing::debug!(camera = %self.addr, method, path, error = %e, "kept connection ended; asking on a new one");
                    }
                    other => return other.map_err(Broken::text),
                }
            }
        }
        let sa = self.socket_addr()?;
        let stream = TcpStream::connect_timeout(&sa, deadline.left("connect")?)
            .map_err(|e| format!("connect {}: {e}", self.addr))?;
        self.pool.connections.fetch_add(1, Ordering::Relaxed);
        self.exchange(stream, &request, &deadline)
            .map_err(Broken::text)
    }

    /// Sends `request` and reads its answer. The connection is kept when the answer allows it; after
    /// a failure it is closed, so a late answer is never read as the next one's.
    fn exchange(
        &self,
        mut stream: TcpStream,
        request: &str,
        deadline: &Deadline,
    ) -> Result<HttpResponse, Broken> {
        let result = self.talk(&mut stream, request, deadline);
        match result {
            Ok((resp, keeps)) => {
                if keeps {
                    self.pool.put(stream);
                }
                Ok(resp)
            }
            Err(e) => {
                // Reset, not a plain close: the kernel would still deliver a command that waits in
                // the socket when the link is back, after a newer one.
                let reset = socket2::SockRef::from(&stream).set_linger(Some(Duration::ZERO));
                if let Err(error) = reset {
                    tracing::warn!(camera = %self.addr, %error, "a failed camera connection could not be reset");
                }
                self.pool.clear();
                Err(e)
            }
        }
    }

    fn talk(
        &self,
        stream: &mut TcpStream,
        request: &str,
        deadline: &Deadline,
    ) -> Result<(HttpResponse, bool), Broken> {
        let timed_out = |e: &std::io::Error| {
            matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
        };
        let left = |what: &str| deadline.left(what).map_err(Broken::Failed);
        stream
            .set_write_timeout(Some(left("write")?))
            .map_err(|e| Broken::Failed(format!("set write timeout: {e}")))?;
        stream.write_all(request.as_bytes()).map_err(|e| {
            let text = format!("write: {e}");
            if timed_out(&e) {
                Broken::Failed(text)
            } else {
                Broken::Ended(text)
            }
        })?;
        let mut raw: Vec<u8> = Vec::with_capacity(4096);
        let mut buf = [0u8; 4096];
        loop {
            stream
                .set_read_timeout(Some(left("read")?))
                .map_err(|e| Broken::Failed(format!("set read timeout: {e}")))?;
            let n = match stream.read(&mut buf) {
                Ok(0) if raw.is_empty() => {
                    return Err(Broken::Ended("connection closed without an answer".into()))
                }
                Ok(n) => n,
                Err(e) if timed_out(&e) => {
                    return Err(Broken::Failed(format!(
                        "read: no complete answer within {} ms ({} bytes so far)",
                        deadline.budget.as_millis(),
                        raw.len()
                    )))
                }
                Err(e) if raw.is_empty() => return Err(Broken::Ended(format!("read: {e}"))),
                Err(e) => return Err(Broken::Failed(format!("read: {e}"))),
            };
            raw.extend_from_slice(&buf[..n]);
            if raw.len() > MAX_RESPONSE_BYTES {
                return Err(Broken::Failed(format!(
                    "answer larger than {MAX_RESPONSE_BYTES} bytes"
                )));
            }
            if let Some(answer) = parse_answer(&raw, n == 0).map_err(Broken::Failed)? {
                return Ok(answer);
            }
        }
    }

    /// `GET` an endpoint and decode its documented JSON.
    pub fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, RestError> {
        let started = Instant::now();
        let resp = self
            .request("GET", path, None)
            .map_err(RestError::Transport)?;
        tracing::debug!(
            camera = %self.addr, path, status = resp.status,
            duration_ms = started.elapsed().as_millis() as u64,
            body = %body_tail(&resp.body),
            "camera REST GET"
        );
        if !(200..300).contains(&resp.status) {
            return Err(RestError::Status {
                status: resp.status,
                body: resp.body,
            });
        }
        serde_json::from_str(&resp.body).map_err(|e| RestError::Decode(format!("{path}: {e}")))
    }

    /// `GET system/product` — the probe that tells a camera from anything else at an address.
    pub fn product(&self) -> Result<Product, RestError> {
        self.get_json(rest::PRODUCT)
    }

    /// One read cycle: every [`rest::READ_ENDPOINTS`] in order. A transport failure ends the cycle
    /// (`Err`: the camera is gone, the caller goes offline); an endpoint that answers an error
    /// status or an undecodable body is just missing this cycle, never a failed read. Every
    /// capability endpoint is optional (the 6K at fw 8.6 serves no lists or descriptions); the
    /// missing ones come back with their error so the session can tell "not served" (404/501,
    /// logged ONCE) from a failure (logged every cycle).
    pub fn read_all(&self) -> Result<(RestRead, Vec<(String, RestError)>), String> {
        fn one<T: DeserializeOwned>(
            c: &RestClient,
            path: &str,
            missing: &mut Vec<(String, RestError)>,
        ) -> Result<Option<T>, String> {
            match c.get_json::<T>(path) {
                Ok(v) => Ok(Some(v)),
                Err(RestError::Transport(e)) => Err(format!("GET {path}: {e}")),
                Err(e) => {
                    missing.push((path.to_string(), e));
                    Ok(None)
                }
            }
        }
        let started = Instant::now();
        let mut missing: Vec<(String, RestError)> = Vec::new();
        let m = &mut missing;
        let read = RestRead {
            iso: one(self, rest::ISO, m)?,
            supported_isos: one(self, rest::SUPPORTED_ISOS, m)?,
            shutter: one(self, rest::SHUTTER, m)?,
            supported_shutters: one(self, rest::SUPPORTED_SHUTTERS, m)?,
            white_balance: one(self, rest::WHITE_BALANCE, m)?,
            white_balance_description: one(self, rest::WHITE_BALANCE_DESCRIPTION, m)?,
            tint: one(self, rest::TINT, m)?,
            iris: one(self, rest::IRIS, m)?,
            iris_description: one(self, rest::IRIS_DESCRIPTION, m)?,
            focus: one(self, rest::FOCUS, m)?,
            format: one(self, rest::FORMAT, m)?,
            supported_formats: one(self, rest::SUPPORTED_FORMATS, m)?,
        };
        let (connections, requests) = self.traffic();
        tracing::info!(
            camera = %self.addr,
            endpoints = rest::READ_ENDPOINTS.len(),
            missing = missing.len(),
            duration_ms = started.elapsed().as_millis() as u64,
            connections, requests,
            "camera REST read cycle"
        );
        Ok((read, missing))
    }

    /// One planned write as a `PUT`, logged at info with its body, status and duration. A frame rate
    /// reads the format first, so nothing changed on the camera meanwhile is written back.
    pub fn write(&self, w: &RestWrite) -> Result<(), WriteFailed> {
        let path = w.path();
        let body = match w {
            RestWrite::FrameRate(label) => match self.get_json::<serde_json::Value>(path) {
                Ok(format) => Some(format_body(&format, label)),
                Err(error) => {
                    tracing::warn!(camera = %self.addr, path, %error, "frame rate not written: the camera's format was not read");
                    let request = format!("GET {}{path}", rest::API_PREFIX);
                    return Err(WriteFailed { error, request });
                }
            },
            _ => write_body(w),
        };
        self.put(path, body.as_deref())
    }

    /// One `PUT`, logged at INFO with its body, status and duration.
    pub fn put(&self, path: &str, body: Option<&str>) -> Result<(), WriteFailed> {
        self.put_logged(path, body, false)
    }

    /// One `PUT` of a stream of them (a colour wheel drag, shading#83): its success at DEBUG.
    pub fn put_quiet(&self, path: &str, body: &str) -> Result<(), WriteFailed> {
        self.put_logged(path, Some(body), true)
    }

    fn put_logged(&self, path: &str, body: Option<&str>, quiet: bool) -> Result<(), WriteFailed> {
        let sent = body.unwrap_or_default();
        let started = Instant::now();
        let result = self.request("PUT", path, body);
        let duration_ms = started.elapsed().as_millis() as u64;
        let error = match result {
            Ok(resp) if (200..300).contains(&resp.status) => {
                if quiet {
                    tracing::debug!(
                        camera = %self.addr, path, body = sent,
                        status = resp.status, duration_ms, "camera REST PUT"
                    );
                } else {
                    tracing::info!(
                        camera = %self.addr, path, body = sent,
                        status = resp.status, duration_ms, "camera REST PUT"
                    );
                }
                return Ok(());
            }
            Ok(resp) => {
                tracing::warn!(
                    camera = %self.addr, path, body = sent,
                    status = resp.status, duration_ms, answer = %body_tail(&resp.body),
                    "camera REST PUT refused"
                );
                RestError::Status {
                    status: resp.status,
                    body: resp.body,
                }
            }
            Err(e) => {
                tracing::warn!(
                    camera = %self.addr, path, body = sent,
                    duration_ms, error = %e, "camera REST PUT failed"
                );
                RestError::Transport(e)
            }
        };
        Err(WriteFailed {
            error,
            request: format!("PUT {}{path} {sent}", rest::API_PREFIX),
        })
    }
}

/// `e` as the source of an error whose text is `msg` (shading#17): `to_string()` stays `msg`, the
/// pinned answer text, while the HTTP layer still finds the `RestError` (`downcast_ref`) to name
/// the reason.
pub fn camera_err(e: RestError, msg: String) -> anyhow::Error {
    anyhow::Error::new(e).context(msg)
}

/// No camera answers its REST API, so nothing was written (shading#17: `camera-offline`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CameraOffline;

impl fmt::Display for CameraOffline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("camera offline: no camera answers its REST API, nothing written")
    }
}

impl std::error::Error for CameraOffline {}
