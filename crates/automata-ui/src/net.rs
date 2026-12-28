//! Native loopback HTTP client shared by the TUI and GUI.
//!
//! The web backend is plaintext on 127.0.0.1, so a tiny blocking client avoids
//! dragging an async HTTP stack into both native clients.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;

/// Backend failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    Address(String),
    Io(String),
    Http(String),
    Json(String),
}

impl std::fmt::Display for BackendError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Address(message)
            | Self::Io(message)
            | Self::Http(message)
            | Self::Json(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for BackendError {}

/// Blocking loopback HTTP client.
#[derive(Debug, Clone)]
pub struct BackendClient {
    host: String,
    port: u16,
    surface: Option<String>,
    focus_workspace: Arc<Mutex<Option<String>>>,
}

impl BackendClient {
    /// Parse `http://127.0.0.1:port`.
    ///
    /// # Errors
    ///
    /// Refuses non-loopback hosts and malformed URLs.
    pub fn parse(url: &str) -> Result<Self, BackendError> {
        let rest = url.strip_prefix("http://").ok_or_else(|| {
            BackendError::Address(format!(
                "unsupported backend URL `{url}`: expected http://127.0.0.1:PORT"
            ))
        })?;
        let (host, port) = rest
            .split_once(':')
            .ok_or_else(|| BackendError::Address(format!("backend URL `{url}` needs a port")))?;
        if host != "127.0.0.1" && host != "localhost" {
            return Err(BackendError::Address(format!(
                "refusing non-loopback backend host `{host}`"
            )));
        }
        let port: u16 = port
            .trim_end_matches('/')
            .parse()
            .map_err(|_| BackendError::Address(format!("invalid backend port in `{url}`")))?;
        Ok(Self {
            host: host.to_owned(),
            port,
            surface: None,
            focus_workspace: Arc::new(Mutex::new(None)),
        })
    }

    /// Announce the client surface (`tui`, `web` or `gui`) on every request.
    ///
    /// Surface identity selects plugin applicability; it is never a permission
    /// grant. Older servers ignore the header and older clients omit it.
    #[must_use]
    pub fn with_surface(mut self, surface: &str) -> Self {
        self.surface = Some(surface.to_owned());
        self
    }

    /// Focus the TUI on one workspace without changing the daemon's global
    /// active session or any other client.
    #[must_use]
    pub fn with_focus_workspace(self, workspace: &str) -> Self {
        self.set_focus_workspace(Some(workspace.to_owned()));
        self
    }

    /// Change the TUI's focused workspace after construction.
    pub fn set_focus_workspace(&self, workspace: Option<String>) {
        *self
            .focus_workspace
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = workspace;
    }

    /// The TUI's current focused workspace, when one is set.
    #[must_use]
    pub fn focus_workspace(&self) -> Option<String> {
        self.focus_workspace
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Fetch the backend health document.
    ///
    /// # Errors
    ///
    /// Returns a transport, HTTP or JSON error when the backend is unavailable.
    pub fn health(&self) -> Result<Value, BackendError> {
        let body = self.request("GET", "/api/health", None)?;
        serde_json::from_str(&body).map_err(|error| BackendError::Json(error.to_string()))
    }

    /// The loopback base URL this client targets.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}:{}", self.host, self.port)
    }

    /// Fetch the current snapshot.
    ///
    /// # Errors
    ///
    /// Returns a transport, HTTP or JSON error when the snapshot cannot be read.
    pub fn state(&self) -> Result<Value, BackendError> {
        let body = self.request("GET", "/api/state", None)?;
        serde_json::from_str(&body).map_err(|error| BackendError::Json(error.to_string()))
    }

    /// Fetch the lean snapshot used by the TUI poll loop.
    ///
    /// # Errors
    ///
    /// Returns a transport, HTTP or JSON error when the snapshot cannot be read.
    pub fn state_tui(&self) -> Result<Value, BackendError> {
        self.state_tui_timed().map(|(state, _, _)| state)
    }

    /// Fetch the lean snapshot and return `(state, request time, parse time)`.
    ///
    /// The interactive loop uses the split to attribute stalls between the
    /// daemon HTTP request and local JSON parsing in its phase log.
    ///
    /// # Errors
    ///
    /// Returns a transport, HTTP or JSON error when the snapshot cannot be read.
    pub fn state_tui_timed(&self) -> Result<(Value, Duration, Duration), BackendError> {
        let request_started = Instant::now();
        let body = self.request("GET", "/api/tui/state", None)?;
        let request_time = request_started.elapsed();
        let parse_started = Instant::now();
        let state =
            serde_json::from_str(&body).map_err(|error| BackendError::Json(error.to_string()))?;
        let parse_time = parse_started.elapsed();
        Ok((state, request_time, parse_time))
    }

    /// Fetch every captured context round with its message bodies.
    ///
    /// # Errors
    ///
    /// Returns a transport, HTTP or JSON error when the rounds cannot be read.
    pub fn context_rounds(&self) -> Result<Value, BackendError> {
        let body = self.request("GET", "/api/tui/context", None)?;
        serde_json::from_str(&body).map_err(|error| BackendError::Json(error.to_string()))
    }

    /// Fetch one captured context round with its message bodies.
    ///
    /// # Errors
    ///
    /// Returns a transport, HTTP or JSON error when the round cannot be read.
    pub fn context_round(&self, turn: u64, round: u64) -> Result<Value, BackendError> {
        let body = self.request(
            "GET",
            &format!("/api/tui/context?turn={turn}&round={round}"),
            None,
        )?;
        serde_json::from_str(&body).map_err(|error| BackendError::Json(error.to_string()))
    }

    /// Post one action.
    ///
    /// # Errors
    ///
    /// Returns a transport, HTTP or JSON error when the action is refused.
    pub fn action(&self, action: &Value) -> Result<Value, BackendError> {
        let body = self.request("POST", "/api/action", Some(&action.to_string()))?;
        serde_json::from_str(&body).map_err(|error| BackendError::Json(error.to_string()))
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<String, BackendError> {
        let mut stream = TcpStream::connect((self.host.as_str(), self.port))
            .map_err(|error| BackendError::Io(error.to_string()))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let payload = body.unwrap_or("");
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nAccept: application/json\r\n",
            self.host, self.port
        );
        if let Some(surface) = &self.surface {
            request.push_str("X-Automata-Surface: ");
            request.push_str(surface);
            request.push_str("\r\n");
        }
        if let Some(focus) = self.focus_workspace() {
            request.push_str("X-Automata-Focus-Workspace: ");
            request.push_str(&focus);
            request.push_str("\r\n");
        }
        if method == "POST" {
            request.push_str("Content-Type: application/json\r\nX-Automata-UI: 1\r\n");
            request.push_str("Content-Length: ");
            request.push_str(&payload.len().to_string());
            request.push_str("\r\n");
        }
        request.push_str("\r\n");
        request.push_str(payload);
        stream
            .write_all(request.as_bytes())
            .map_err(|error| BackendError::Io(error.to_string()))?;
        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .map_err(|error| BackendError::Io(error.to_string()))?;
        let (head, body) = response
            .split_once("\r\n\r\n")
            .ok_or_else(|| BackendError::Http(String::from("malformed HTTP response")))?;
        let status = head.lines().next().unwrap_or("");
        if !status.contains(" 200 ") {
            return Err(BackendError::Http(format!(
                "backend answered `{status}`: {}",
                body.trim()
            )));
        }
        Ok(body.to_owned())
    }
}

/// Background revision feed over the loopback `/api/tui/events` SSE stream.
///
/// The stream carries only `{epoch, revision}` change signals. The interactive
/// client fetches `/api/tui/state` only when the latest revision differs from
/// the snapshot it already holds, so a growing transcript is never parsed or
/// cloned once per daemon event. A lagged marker or broken connection falls
/// back to `/api/health`, which exposes the same revision pair cheaply.
pub struct StateFeed {
    latest: Arc<Mutex<Option<(u64, u64)>>>,
    parse_ns: Arc<AtomicU64>,
    signals: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl StateFeed {
    /// Start the worker; it reconnects and resynchronises on its own.
    #[must_use]
    pub fn start(client: BackendClient) -> Self {
        let latest = Arc::new(Mutex::new(None));
        let parse_ns = Arc::new(AtomicU64::new(0));
        let signals = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_latest = Arc::clone(&latest);
        let worker_parse_ns = Arc::clone(&parse_ns);
        let worker_signals = Arc::clone(&signals);
        let worker_stop = Arc::clone(&stop);
        let join = std::thread::Builder::new()
            .name(String::from("automata-ui-state-feed"))
            .spawn(move || {
                feed_loop(
                    &client,
                    &worker_latest,
                    &worker_parse_ns,
                    &worker_signals,
                    &worker_stop,
                );
            })
            .ok();
        Self {
            latest,
            parse_ns,
            signals,
            stop,
            join,
        }
    }

    /// Drain the background feed's cumulative parse time and signal count.
    #[must_use]
    pub fn take_stats(&self) -> (Duration, u64) {
        let parse_ns = self.parse_ns.swap(0, Ordering::Relaxed);
        let signals = self.signals.swap(0, Ordering::Relaxed);
        (Duration::from_nanos(parse_ns), signals)
    }

    /// The newest `(epoch, revision)` received from the stream or recovery.
    #[must_use]
    pub fn latest(&self) -> Option<(u64, u64)> {
        self.latest.lock().ok().and_then(|receiver| *receiver)
    }
}

impl Drop for StateFeed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn store_latest(latest: &Mutex<Option<(u64, u64)>>, revision: (u64, u64)) {
    if let Ok(mut slot) = latest.lock() {
        *slot = Some(revision);
    }
}

fn health_revision(health: &Value) -> Option<(u64, u64)> {
    let epoch = health.get("epoch").and_then(Value::as_u64).unwrap_or(0);
    let revision = health.get("revision").and_then(Value::as_u64)?;
    Some((epoch, revision))
}

fn parse_feed_revision(payload: &str) -> Option<(u64, u64)> {
    let value: Value = serde_json::from_str(payload).ok()?;
    let epoch = value.get("epoch").and_then(Value::as_u64).unwrap_or(0);
    let revision = value.get("revision").and_then(Value::as_u64)?;
    Some((epoch, revision))
}

fn feed_loop(
    client: &BackendClient,
    latest: &Mutex<Option<(u64, u64)>>,
    parse_ns: &AtomicU64,
    signals: &AtomicU64,
    stop: &AtomicBool,
) {
    while !stop.load(Ordering::SeqCst) {
        let connected = stream_events(client, latest, parse_ns, signals, stop).is_ok();
        if !connected
            && let Ok(health) = client.health()
            && let Some(revision) = health_revision(&health)
        {
            store_latest(latest, revision);
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

fn stream_events(
    client: &BackendClient,
    latest: &Mutex<Option<(u64, u64)>>,
    parse_ns: &AtomicU64,
    signals: &AtomicU64,
    stop: &AtomicBool,
) -> Result<(), BackendError> {
    let mut stream = TcpStream::connect((client.host.as_str(), client.port))
        .map_err(|error| BackendError::Io(error.to_string()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let surface = client.surface.as_ref().map_or_else(String::new, |surface| {
        format!("X-Automata-Surface: {surface}\r\n")
    });
    let request = format!(
        "GET /api/tui/events HTTP/1.1\r\nHost: {}:{}\r\nAccept: text/event-stream\r\n{surface}Connection: close\r\n\r\n",
        client.host, client.port
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| BackendError::Io(error.to_string()))?;
    let mut buffer = Vec::new();
    let mut header_end = None;
    let mut chunked = false;
    let mut decoder = ChunkedDecoder::default();
    let mut events = String::new();
    let mut scratch = [0u8; 4096];
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        match stream.read(&mut scratch) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&scratch[..read]);
                if header_end.is_none()
                    && let Some(position) = find_bytes(&buffer, b"\r\n\r\n")
                {
                    let header = String::from_utf8_lossy(&buffer[..position]).to_ascii_lowercase();
                    if !header.starts_with("http/1.1 200") && !header.starts_with("http/1.0 200") {
                        return Err(BackendError::Http(String::from(
                            "event stream refused with a non-200 status",
                        )));
                    }
                    chunked = header.lines().any(|line| {
                        line.starts_with("transfer-encoding:") && line.contains("chunked")
                    });
                    header_end = Some(position + 4);
                }
                if let Some(start) = header_end {
                    if chunked {
                        decoder.feed(&buffer[start..], &mut events);
                        buffer.truncate(start);
                    } else {
                        events.push_str(&String::from_utf8_lossy(&buffer[start..]));
                        buffer.clear();
                        header_end = Some(0);
                    }
                    for payload in drain_sse_payloads(&mut events) {
                        let parse_started = Instant::now();
                        let parsed = parse_feed_revision(&payload);
                        parse_ns.fetch_add(
                            u64::try_from(parse_started.elapsed().as_nanos()).unwrap_or(u64::MAX),
                            Ordering::Relaxed,
                        );
                        if let Some(revision) = parsed {
                            signals.fetch_add(1, Ordering::Relaxed);
                            store_latest(latest, revision);
                        } else if let Ok(health) = client.health()
                            && let Some(revision) = health_revision(&health)
                        {
                            signals.fetch_add(1, Ordering::Relaxed);
                            store_latest(latest, revision);
                        }
                    }
                }
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut => {}
            Err(error) => return Err(BackendError::Io(error.to_string())),
        }
    }
    Ok(())
}

#[derive(Default)]
struct ChunkedDecoder {
    buffer: Vec<u8>,
}

impl ChunkedDecoder {
    fn feed(&mut self, incoming: &[u8], out: &mut String) {
        self.buffer.extend_from_slice(incoming);
        while let Some(line_end) = find_bytes(&self.buffer, b"\r\n") {
            let size_text = String::from_utf8_lossy(&self.buffer[..line_end]);
            let size = usize::from_str_radix(size_text.trim().split(';').next().unwrap_or(""), 16)
                .unwrap_or(0);
            if size == 0 {
                self.buffer.drain(..line_end + 2);
                break;
            }
            let needed = line_end + 2 + size + 2;
            if self.buffer.len() < needed {
                break;
            }
            out.push_str(&String::from_utf8_lossy(
                &self.buffer[line_end + 2..line_end + 2 + size],
            ));
            self.buffer.drain(..needed);
        }
    }
}

fn drain_sse_payloads(buffer: &mut String) -> Vec<String> {
    let normalized = buffer.replace("\r\n", "\n");
    *buffer = normalized;
    let mut payloads = Vec::new();
    while let Some(position) = buffer.find("\n\n") {
        let frame: String = buffer.drain(..position + 2).collect();
        let data: Vec<&str> = frame
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|line| line.strip_prefix(' ').unwrap_or(line))
            .collect();
        if !data.is_empty() {
            payloads.push(data.join("\n"));
        }
    }
    payloads
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::{BackendClient, parse_feed_revision};

    #[test]
    fn refuses_non_loopback_hosts() {
        assert!(BackendClient::parse("http://example.com:80").is_err());
        assert!(BackendClient::parse("https://127.0.0.1:1").is_err());
        assert!(BackendClient::parse("http://127.0.0.1:8787/").is_ok());
    }

    #[test]
    fn sse_and_chunked_decoders_handle_split_frames_and_lag() {
        let mut decoder = super::ChunkedDecoder::default();
        let mut body = String::new();
        let chunk = b"10\r\ndata: {\"ok\":1}\n\n\r\n";
        decoder.feed(&chunk[..7], &mut body);
        decoder.feed(&chunk[7..], &mut body);
        let mut payloads = super::drain_sse_payloads(&mut body);
        assert_eq!(payloads.pop().as_deref(), Some(r#"{"ok":1}"#));
        let mut events = String::from("data: first\n\ndata: second\n\ndata: part");
        let payloads = super::drain_sse_payloads(&mut events);
        assert_eq!(payloads, vec!["first", "second"]);
        assert_eq!(events, "data: part");
    }

    #[test]
    fn revision_feed_parses_compact_and_lagged_signals() {
        assert_eq!(
            parse_feed_revision(r#"{"epoch":2,"revision":17}"#),
            Some((2, 17))
        );
        assert_eq!(
            parse_feed_revision(r#"{"type":"lagged","epoch":2,"revision":18}"#),
            Some((2, 18))
        );
        assert_eq!(parse_feed_revision("lagged"), None);
        assert_eq!(parse_feed_revision(r#"{"epoch":2}"#), None);
    }
}
