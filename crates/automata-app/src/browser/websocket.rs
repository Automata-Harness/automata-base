//! The live transport: one WebSocket, built from `std` and nothing else.
//!
//! `WebDriver` `BiDi` is JSON over a WebSocket, and this module is that WebSocket.
//! It is deliberately a small RFC 6455 client - the handshake, client-masked
//! frames, fragmentation, ping/pong and close - because the two alternatives
//! are worse here: a dependency is a manifest change no item owns, and a
//! browser driver that fetches its own build fights "vendored and pinned,
//! nothing fetched at runtime". The browser is the operator's; this only speaks
//! to it.
//!
//! # What it refuses
//!
//! - **`wss://`** by name. The transport is loopback only, and a TLS client
//!   would need a second dependency and a root store; a remote `BiDi` endpoint is
//!   out of scope until an item owns TLS on this path.
//! - **A handshake whose `Sec-WebSocket-Accept` is wrong.** It is the one thing
//!   the server's answer proves, and skipping it would accept any HTTP server
//!   that answered 101.
//! - **A binary frame**, a frame over [`MAX_FRAME_BYTES`], and a masked
//!   server-to-client frame (RFC 6455 forbids one).
//!
//! # One command at a time
//!
//! [`WsTransport::call`] holds the socket for the whole exchange: send the
//! request, read frames until the response with the matching id, buffering
//! every event it passes. That is what makes [`Transport::events`] the log the
//! console and network observations read, without a second reader thread and
//! without a queue between the browser and the adapter.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::browser::session::{
    GuardAnswer, NetworkGuard, Transport, TransportError, blocked_bidi_request, guard_command,
};

/// The largest frame this client accepts.
pub const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;

/// How long one read may block before the transport is treated as dead.
pub const READ_TIMEOUT: Duration = Duration::from_secs(300);

/// The WebSocket GUID RFC 6455 uses for the accept hash.
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// One WebSocket connection.
pub struct WebSocket {
    stream: TcpStream,
    closed: bool,
}

impl WebSocket {
    /// Connect to a `ws://` URL.
    ///
    /// # Errors
    ///
    /// [`TransportError::Closed`] when the socket or the handshake fails, and
    /// [`TransportError::Malformed`] when the server's answer is not a valid
    /// WebSocket upgrade.
    pub fn connect(url: &str) -> Result<Self, TransportError> {
        let (host, port, path) = parse_ws(url)?;
        let mut stream =
            TcpStream::connect((host.as_str(), port)).map_err(|error| TransportError::Closed {
                reason: format!("cannot reach {host}:{port}: {error}"),
            })?;
        stream
            .set_read_timeout(Some(READ_TIMEOUT))
            .map_err(|error| TransportError::Closed {
                reason: error.to_string(),
            })?;
        stream
            .set_nodelay(true)
            .map_err(|error| TransportError::Closed {
                reason: error.to_string(),
            })?;

        let key = base64_encode(&handshake_key());
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| TransportError::Closed {
                reason: error.to_string(),
            })?;

        let answer = read_handshake(&mut stream)?;
        let accept =
            header(&answer, "sec-websocket-accept").ok_or_else(|| TransportError::Malformed {
                reason: String::from("the handshake has no Sec-WebSocket-Accept"),
            })?;
        let expected = base64_encode(&sha1(format!("{key}{GUID}").as_bytes()));
        if accept != expected {
            return Err(TransportError::Malformed {
                reason: String::from(
                    "the handshake's Sec-WebSocket-Accept is not the hash of this client's key",
                ),
            });
        }
        Ok(Self {
            stream,
            closed: false,
        })
    }

    /// Send one text frame.
    ///
    /// # Errors
    ///
    /// [`TransportError::Closed`] when the socket fails.
    pub fn send_text(&mut self, text: &str) -> Result<(), TransportError> {
        if self.closed {
            return Err(TransportError::Closed {
                reason: String::from("the connection is closed"),
            });
        }
        self.write_frame(0x1, text.as_bytes())
    }

    /// Read one text message, answering pings and assembling fragments.
    ///
    /// # Errors
    ///
    /// [`TransportError::Closed`] when the remote end closes or the socket
    /// fails, and [`TransportError::Malformed`] when a frame breaks the
    /// protocol.
    pub fn read_text(&mut self) -> Result<String, TransportError> {
        let mut assembled: Vec<u8> = Vec::new();
        loop {
            let frame = self.read_frame()?;
            match frame.opcode {
                0x0 => {
                    assembled.extend_from_slice(&frame.payload);
                    if frame.fin {
                        return decode_utf8(&assembled);
                    }
                }
                0x1 => {
                    assembled.clear();
                    assembled.extend_from_slice(&frame.payload);
                    if frame.fin {
                        return decode_utf8(&assembled);
                    }
                }
                0x2 => {
                    return Err(TransportError::Malformed {
                        reason: String::from("the remote end sent a binary frame"),
                    });
                }
                0x8 => {
                    self.closed = true;
                    return Err(TransportError::Closed {
                        reason: String::from("the remote end closed the connection"),
                    });
                }
                0x9 => {
                    self.write_frame(0xa, &frame.payload)?;
                }
                0xa => {}
                other => {
                    return Err(TransportError::Malformed {
                        reason: format!("the remote end sent opcode {other}"),
                    });
                }
            }
        }
    }

    /// One frame, with the mask applied.
    fn read_frame(&mut self) -> Result<Frame, TransportError> {
        let mut header = [0_u8; 2];
        self.read_exact(&mut header)?;
        let fin = header[0] & 0x80 != 0;
        let opcode = header[0] & 0x0f;
        let masked = header[1] & 0x80 != 0;
        if masked {
            return Err(TransportError::Malformed {
                reason: String::from("a server-to-client frame is masked"),
            });
        }
        let short = header[1] & 0x7f;
        let length = match short {
            126 => {
                let mut extended = [0_u8; 2];
                self.read_exact(&mut extended)?;
                u64::from(u16::from_be_bytes(extended))
            }
            127 => {
                let mut extended = [0_u8; 8];
                self.read_exact(&mut extended)?;
                u64::from_be_bytes(extended)
            }
            other => u64::from(other),
        };
        if length > MAX_FRAME_BYTES {
            return Err(TransportError::Malformed {
                reason: format!("a {length}-byte frame is over this client's bound"),
            });
        }
        let mut payload = vec![0_u8; usize::try_from(length).unwrap_or(0)];
        self.read_exact(&mut payload)?;
        Ok(Frame {
            fin,
            opcode,
            payload,
        })
    }

    /// One frame, masked as a client must.
    fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), TransportError> {
        let mut header = Vec::with_capacity(14);
        header.push(0x80 | opcode);
        let length = payload.len();
        if length < 126 {
            header.push(0x80 | u8::try_from(length).unwrap_or(0));
        } else if let Ok(short) = u16::try_from(length) {
            header.push(0x80 | 0x7e);
            header.extend_from_slice(&short.to_be_bytes());
        } else {
            header.push(0x80 | 127);
            header.extend_from_slice(&u64::try_from(length).unwrap_or(0).to_be_bytes());
        }
        let mask = mask_key();
        header.extend_from_slice(&mask);
        let mut body = Vec::with_capacity(length);
        for (index, byte) in payload.iter().enumerate() {
            body.push(byte ^ mask[index % 4]);
        }
        self.stream
            .write_all(&header)
            .and_then(|()| self.stream.write_all(&body))
            .map_err(|error| TransportError::Closed {
                reason: error.to_string(),
            })
    }

    /// Read exactly `buffer.len()` bytes.
    fn read_exact(&mut self, buffer: &mut [u8]) -> Result<(), TransportError> {
        self.stream
            .read_exact(buffer)
            .map_err(|error| TransportError::Closed {
                reason: error.to_string(),
            })
    }
}

/// One WebSocket frame.
struct Frame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

/// A transport over one WebSocket, with the events it passed buffered.
pub struct WsTransport {
    socket: Mutex<WebSocket>,
    next_id: AtomicI64,
    events: Mutex<Vec<Value>>,
    guard: Mutex<Option<Arc<NetworkGuard>>>,
}

impl WsTransport {
    /// Connect to a `BiDi` remote end.
    ///
    /// # Errors
    ///
    /// [`TransportError`] from the handshake.
    pub fn connect(url: &str) -> Result<Self, TransportError> {
        Ok(Self {
            socket: Mutex::new(WebSocket::connect(url)?),
            next_id: AtomicI64::new(0),
            events: Mutex::new(Vec::new()),
            guard: Mutex::new(None),
        })
    }

    /// Read frames until the response with `id`, answering a blocked request
    /// before the command can return.
    ///
    /// A `BiDi` intercept holds a request until the client continues or fails
    /// it. Waiting for the command's response first would wait for a page that
    /// is waiting for this client, so the guard is consulted here, on the read
    /// loop, and the answer is written on the same socket. The event is still
    /// buffered: the session drains it afterwards, finds the request already
    /// answered, and turns the recorded refusal into the command's denial.
    fn exchange(&self, socket: &mut WebSocket, id: i64) -> Result<Value, TransportError> {
        loop {
            let text = socket.read_text()?;
            let value: Value =
                serde_json::from_str(&text).map_err(|error| TransportError::Malformed {
                    reason: format!("the frame is not JSON: {error}"),
                })?;
            if value.get("id").and_then(Value::as_i64) == Some(id) {
                if let Some(error) = value.get("error") {
                    let code = error
                        .get("error")
                        .and_then(Value::as_str)
                        .or_else(|| error.get("code").and_then(Value::as_str))
                        .unwrap_or("unknown")
                        .to_owned();
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    return Err(TransportError::Remote { code, message });
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
            if value.get("method").is_some() {
                if let Some(answer) = self.answer(&value) {
                    let answer_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                    let (method, params) = guard_command(&answer);
                    let frame =
                        serde_json::json!({"id": answer_id, "method": method, "params": params});
                    socket.send_text(&frame.to_string())?;
                }
                lock(&self.events).push(value);
            }
        }
    }

    /// The guard's answer for one event, when it is a blocked request.
    fn answer(&self, event: &Value) -> Option<GuardAnswer> {
        let (request, url) = blocked_bidi_request(event)?;
        let guard = lock(&self.guard).clone()?;
        guard.decide(&request, &url)
    }
}

impl Transport for WsTransport {
    #[allow(
        clippy::significant_drop_tightening,
        reason = "the socket is held for the send and the whole exchange: a second command must not interleave between the request and its response"
    )]
    fn call(&self, method: &str, params: Value) -> Result<Value, TransportError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = serde_json::json!({"id": id, "method": method, "params": params});
        let mut socket = lock(&self.socket);
        socket.send_text(&request.to_string())?;
        self.exchange(&mut socket, id)
    }

    fn events(&self) -> Vec<Value> {
        std::mem::take(&mut *lock(&self.events))
    }

    fn install_network_guard(&self, guard: Arc<NetworkGuard>) {
        *lock(&self.guard) = Some(guard);
    }
}

/// The transport's guard, recovering from a poisoned lock.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// A `ws://` URL's host, port and path.
fn parse_ws(url: &str) -> Result<(String, u16, String), TransportError> {
    if url.starts_with("wss://") {
        return Err(TransportError::Closed {
            reason: String::from(
                "a wss endpoint needs a TLS client, and this transport is loopback only",
            ),
        });
    }
    let Some(rest) = url.strip_prefix("ws://") else {
        return Err(TransportError::Closed {
            reason: String::from("a WebSocket URL begins with ws://"),
        });
    };
    let (authority, path) = rest.split_once('/').map_or_else(
        || (rest, String::from("/")),
        |(authority, path)| (authority, format!("/{path}")),
    );
    if authority.contains('@') {
        return Err(TransportError::Closed {
            reason: String::from("a WebSocket URL with userinfo is refused"),
        });
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !port.is_empty() => {
            let port: u16 = port.parse().map_err(|_| TransportError::Closed {
                reason: format!("`{port}` is not a port"),
            })?;
            (host.to_owned(), port)
        }
        _ => (authority.to_owned(), 80),
    };
    if host.is_empty() {
        return Err(TransportError::Closed {
            reason: String::from("a WebSocket URL names a host"),
        });
    }
    Ok((host, port, path))
}

/// Read the HTTP handshake, up to the empty line.
fn read_handshake(stream: &mut TcpStream) -> Result<String, TransportError> {
    let mut answer = Vec::new();
    let mut byte = [0_u8; 1];
    while answer.len() < 16 * 1024 {
        stream
            .read_exact(&mut byte)
            .map_err(|error| TransportError::Closed {
                reason: error.to_string(),
            })?;
        answer.push(byte[0]);
        if answer.ends_with(b"\r\n\r\n") {
            let text = String::from_utf8(answer).map_err(|error| TransportError::Malformed {
                reason: error.to_string(),
            })?;
            let status = text.lines().next().unwrap_or_default();
            if !status.contains(" 101 ") {
                return Err(TransportError::Malformed {
                    reason: format!("the upgrade was refused: {status}"),
                });
            }
            return Ok(text);
        }
    }
    Err(TransportError::Malformed {
        reason: String::from("the handshake is over 16 KiB"),
    })
}

/// One handshake header, lowercased and trimmed.
fn header(answer: &str, name: &str) -> Option<String> {
    answer.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim().eq_ignore_ascii_case(name)).then(|| value.trim().to_owned())
    })
}

/// 16 bytes that differ between two handshakes in one process and between two
/// processes.
fn handshake_key() -> [u8; 16] {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut key = [0_u8; 16];
    key[..8].copy_from_slice(&nanos.to_be_bytes()[..8]);
    key[8..12].copy_from_slice(&std::process::id().to_be_bytes());
    key[12..].copy_from_slice(&sequence.to_be_bytes()[..4]);
    key
}

/// 4 bytes a client masks a frame with.
fn mask_key() -> [u8; 4] {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    let mut mask = [0_u8; 4];
    mask[..4].copy_from_slice(&(nanos ^ u32::try_from(sequence).unwrap_or(0)).to_be_bytes());
    mask
}

/// A UTF-8 text message, or the protocol's refusal.
fn decode_utf8(bytes: &[u8]) -> Result<String, TransportError> {
    String::from_utf8(bytes.to_vec()).map_err(|error| TransportError::Malformed {
        reason: error.to_string(),
    })
}

/// Base64, for the handshake key and its accept hash.
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        output.push(char::from(ALPHABET[usize::from(first >> 2)]));
        output.push(char::from(
            ALPHABET[usize::from((first & 0x03) << 4 | second >> 4)],
        ));
        if chunk.len() > 1 {
            output.push(char::from(
                ALPHABET[usize::from((second & 0x0f) << 2 | third >> 6)],
            ));
        } else {
            output.push('=');
        }
        if chunk.len() > 2 {
            output.push(char::from(ALPHABET[usize::from(third & 0x3f)]));
        } else {
            output.push('=');
        }
    }
    output
}

/// SHA-1, the one hash the WebSocket handshake needs.
///
/// It is not a security primitive here: the handshake proves the server's
/// answer, and the browser is the operator's. The test vectors are the
/// standard's, so a wrong implementation reds before a socket is opened.
#[must_use]
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let mut message = data.to_vec();
    let bits = u64::try_from(data.len())
        .unwrap_or(u64::MAX)
        .wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bits.to_be_bytes());

    for chunk in message.as_chunks::<64>().0 {
        let mut words = [0_u32; 80];
        for (index, slot) in words.iter_mut().take(16).enumerate() {
            let at = index * 4;
            *slot = u32::from_be_bytes([chunk[at], chunk[at + 1], chunk[at + 2], chunk[at + 3]]);
        }
        for index in 16..80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
        }
        let [mut h_a, mut h_b, mut h_c, mut h_d, mut h_e] = state;
        for (index, word) in words.iter().enumerate() {
            let (choose, constant) = match index {
                0..=19 => ((h_b & h_c) | ((!h_b) & h_d), 0x5a82_7999),
                20..=39 => (h_b ^ h_c ^ h_d, 0x6ed9_eba1),
                40..=59 => ((h_b & h_c) | (h_b & h_d) | (h_c & h_d), 0x8f1b_bcdc),
                _ => (h_b ^ h_c ^ h_d, 0xca62_c1d6),
            };
            let temp = h_a
                .rotate_left(5)
                .wrapping_add(choose)
                .wrapping_add(h_e)
                .wrapping_add(constant)
                .wrapping_add(*word);
            h_e = h_d;
            h_d = h_c;
            h_c = h_b.rotate_left(30);
            h_b = h_a;
            h_a = temp;
        }
        state[0] = state[0].wrapping_add(h_a);
        state[1] = state[1].wrapping_add(h_b);
        state[2] = state[2].wrapping_add(h_c);
        state[3] = state[3].wrapping_add(h_d);
        state[4] = state[4].wrapping_add(h_e);
    }

    let mut digest = [0_u8; 20];
    for (index, word) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[test]
    fn sha1_matches_the_standard_vectors() {
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    }

    #[test]
    fn base64_matches_the_standard_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
    }

    #[test]
    fn a_ws_url_is_parsed_and_wss_is_refused_by_name() {
        let Ok((host, port, path)) = parse_ws("ws://127.0.0.1:9222/session") else {
            panic!("a ws URL");
        };
        assert_eq!(host, "127.0.0.1");
        assert_eq!(port, 9222);
        assert_eq!(path, "/session");
        let error = parse_ws("wss://example.test/").err();
        assert!(
            matches!(error, Some(TransportError::Closed { .. })),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_round_trip_carries_the_response_and_buffers_the_event() -> Result<(), TransportError> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|error| TransportError::Closed {
                reason: error.to_string(),
            })?;
        let address = listener
            .local_addr()
            .map_err(|error| TransportError::Closed {
                reason: error.to_string(),
            })?;
        let server = std::thread::spawn(move || {
            let mut stream = accept(&listener);
            let request = read_client_text(&mut stream);
            assert!(request.contains("session.new"), "{request}");
            write_server_text(
                &mut stream,
                &serde_json::json!({"method": "log.entryAdded", "params": {"level": "info", "text": "loaded"}})
                    .to_string(),
            );
            write_server_text(
                &mut stream,
                &serde_json::json!({"id": 0, "result": {"ok": true}}).to_string(),
            );
        });
        let transport = WsTransport::connect(&format!("ws://{address}/session"))?;
        let result = transport.call("session.new", serde_json::json!({}))?;
        assert_eq!(result, serde_json::json!({"ok": true}));
        let events = transport.events();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].get("method").and_then(Value::as_str),
            Some("log.entryAdded")
        );
        server
            .join()
            .unwrap_or_else(|_| panic!("the server thread"));
        Ok(())
    }

    #[test]
    fn the_guard_answers_a_blocked_request_before_the_command_returns() -> Result<(), TransportError>
    {
        use crate::browser::policy::NetworkPolicy;

        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|error| TransportError::Closed {
                reason: error.to_string(),
            })?;
        let address = listener
            .local_addr()
            .map_err(|error| TransportError::Closed {
                reason: error.to_string(),
            })?;
        let server = std::thread::spawn(move || {
            let mut stream = accept(&listener);
            let request = read_client_text(&mut stream);
            assert!(request.contains("browsingContext.navigate"), "{request}");
            // The browser holds the request until it hears an answer; the outer
            // command's response is sent only after that answer is read.
            write_server_text(
                &mut stream,
                &serde_json::json!({
                    "method": "network.beforeRequestSent",
                    "params": {
                        "isBlocked": true,
                        "request": {"request": "req-1", "url": "http://evil.test/x"},
                    },
                })
                .to_string(),
            );
            let answer = read_client_text(&mut stream);
            assert!(answer.contains("network.failRequest"), "{answer}");
            assert!(answer.contains("req-1"), "{answer}");
            write_server_text(
                &mut stream,
                &serde_json::json!({"id": 0, "result": {"url": "http://127.0.0.1:8080/"}})
                    .to_string(),
            );
        });
        let Ok(policy) = NetworkPolicy::new(["127.0.0.1:8080"]) else {
            panic!("the rule is valid");
        };
        let transport = WsTransport::connect(&format!("ws://{address}/session"))?;
        let guard = Arc::new(NetworkGuard::new(policy));
        transport.install_network_guard(Arc::clone(&guard));
        let result = transport.call(
            "browsingContext.navigate",
            serde_json::json!({"url": "http://127.0.0.1:8080/"}),
        )?;
        assert_eq!(
            result.get("url").and_then(Value::as_str),
            Some("http://127.0.0.1:8080/")
        );
        let refusals = guard.take_refusals();
        assert_eq!(refusals.len(), 1, "the blocked URL was not refused");
        assert!(refusals[0].url.contains("evil.test"), "{:?}", refusals[0]);
        assert_eq!(transport.events().len(), 1, "the event was not buffered");
        server
            .join()
            .unwrap_or_else(|_| panic!("the server thread"));
        Ok(())
    }

    /// Accept one connection and complete the WebSocket handshake.
    fn accept(listener: &TcpListener) -> TcpStream {
        let (mut stream, _) = listener
            .accept()
            .unwrap_or_else(|error| panic!("one connection: {error}"));
        let mut reader = BufReader::new(
            stream
                .try_clone()
                .unwrap_or_else(|error| panic!("a cloned stream: {error}")),
        );
        let mut key = String::new();
        loop {
            let mut line = String::new();
            reader
                .read_line(&mut line)
                .unwrap_or_else(|error| panic!("a request line: {error}"));
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.strip_prefix("Sec-WebSocket-Key:") {
                key = value.trim().to_owned();
            }
        }
        let accept = base64_encode(&sha1(format!("{key}{GUID}").as_bytes()));
        let answer = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream
            .write_all(answer.as_bytes())
            .unwrap_or_else(|error| panic!("the handshake: {error}"));
        stream
    }

    /// Read one masked client text frame, unmask it, and return its text.
    fn read_client_text(stream: &mut TcpStream) -> String {
        let mut header = [0_u8; 2];
        stream
            .read_exact(&mut header)
            .unwrap_or_else(|error| panic!("a frame header: {error}"));
        assert_eq!(header[0] & 0x0f, 0x1, "a text frame");
        let masked = header[1] & 0x80 != 0;
        assert!(masked, "a client frame is masked");
        let length = usize::from(header[1] & 0x7f);
        let mut mask = [0_u8; 4];
        stream
            .read_exact(&mut mask)
            .unwrap_or_else(|error| panic!("the mask: {error}"));
        let mut payload = vec![0_u8; length];
        stream
            .read_exact(&mut payload)
            .unwrap_or_else(|error| panic!("the payload: {error}"));
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
        String::from_utf8(payload).unwrap_or_else(|error| panic!("utf-8: {error}"))
    }

    /// Write one unmasked server text frame.
    fn write_server_text(stream: &mut TcpStream, text: &str) {
        let bytes = text.as_bytes();
        assert!(bytes.len() < 126);
        let mut frame = vec![0x81, u8::try_from(bytes.len()).unwrap_or(0)];
        frame.extend_from_slice(bytes);
        stream
            .write_all(&frame)
            .unwrap_or_else(|error| panic!("a server frame: {error}"));
    }

    /// A byte string as lowercase hex, for the SHA-1 vectors.
    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        bytes.iter().fold(String::new(), |mut output, byte| {
            let _ = write!(output, "{byte:02x}");
            output
        })
    }
}
