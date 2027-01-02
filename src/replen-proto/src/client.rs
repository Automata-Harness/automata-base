//! The reference client: a blocking client over any transport.
//!
//! It exists because the protocol needs a second implementation to be a
//! protocol at all. The tests in this crate use it, and `replen-client` builds on
//! it rather than re-deriving the framing.
//!
//! The shape is deliberately blocking: one call in, one response out, events
//! buffered in order. A terminal client and a test both want that. A client
//! that wants concurrency runs one of these per thread, which is what the
//! two-client test does.
//!
//! The deadline is the transport's, not this crate's: a client is built over a
//! socket with a read timeout, so a server that stops answering produces
//! [`ClientError::Timeout`] instead of a hung process. This crate never sleeps
//! and never retries.

use std::collections::VecDeque;
use std::io::{BufRead, Write};

use crate::replen_core::{PROTOCOL, Version, VersionMismatch};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::replen_proto::error::{Code, Refusal};
use crate::replen_proto::event::{EVENT_METHOD, EventEnvelope};
use crate::replen_proto::frame::{self, FrameError};
use crate::replen_proto::handshake::{Hello, Welcome};
use crate::replen_proto::message::{Message, Notification, Request, RequestId};
use crate::replen_proto::method::Method;

/// Why a client call failed.
#[derive(Debug)]
pub enum ClientError {
    /// The daemon refused, with a code to branch on.
    Refusal(Refusal),
    /// The frame layer failed.
    Frame(FrameError),
    /// The transport's read deadline expired: the daemon did not answer in time.
    Timeout,
    /// The daemon closed the connection.
    Closed,
    /// The daemon answered a request that was not asked.
    UnexpectedResponse {
        /// The identifier it answered with.
        id: Option<RequestId>,
    },
    /// The daemon sent something a server never sends.
    UnexpectedMessage,
    /// A result did not match the schema the protocol declares.
    Decode(String),
    /// A request could not be encoded.
    Encode(String),
    /// The welcome named a protocol version this client does not speak.
    VersionMismatch(VersionMismatch),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refusal(refusal) => write!(f, "refused: {refusal}"),
            Self::Frame(error) => write!(f, "frame: {error}"),
            Self::Timeout => f.write_str("the daemon did not answer before the deadline"),
            Self::Closed => f.write_str("the daemon closed the connection"),
            Self::UnexpectedResponse { id } => match id {
                Some(id) => write!(f, "a response arrived for request {id}"),
                None => f.write_str("an unattributed response arrived"),
            },
            Self::UnexpectedMessage => f.write_str("a server never sends a request"),
            Self::Decode(reason) => {
                write!(f, "the result does not match the schema: {reason}")
            }
            Self::Encode(reason) => write!(f, "the request could not be encoded: {reason}"),
            Self::VersionMismatch(mismatch) => {
                write!(f, "the daemon's welcome cannot be read: {mismatch}")
            }
        }
    }
}

impl std::error::Error for ClientError {}

impl ClientError {
    /// The refusal code, when the daemon refused.
    #[must_use]
    pub const fn code(&self) -> Option<Code> {
        match self {
            Self::Refusal(refusal) => Some(refusal.code),
            _ => None,
        }
    }
}

impl From<FrameError> for ClientError {
    fn from(error: FrameError) -> Self {
        if let FrameError::Io(ref io) = error
            && matches!(
                io.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
        {
            return Self::Timeout;
        }
        Self::Frame(error)
    }
}

/// A blocking client over a transport split into a reader and a writer.
#[derive(Debug)]
pub struct Client<R, W> {
    reader: R,
    writer: W,
    next_id: u64,
    pending: VecDeque<EventEnvelope>,
    welcome: Option<Welcome>,
}

impl<R: BufRead, W: Write> Client<R, W> {
    /// Wrap a transport.
    #[must_use]
    pub const fn new(reader: R, writer: W) -> Self {
        Self {
            reader,
            writer,
            next_id: 1,
            pending: VecDeque::new(),
            welcome: None,
        }
    }

    /// The handshake result, once the handshake has happened.
    #[must_use]
    pub const fn welcome(&self) -> Option<&Welcome> {
        self.welcome.as_ref()
    }

    /// How many events have arrived and not been consumed.
    #[must_use]
    pub fn pending_events(&self) -> usize {
        self.pending.len()
    }

    /// Perform the handshake.
    ///
    /// The welcome's version is checked before the rest of it is decoded: a
    /// daemon one minor away may carry a member this build does not know, and
    /// that frame is a version mismatch rather than an unknown field. The
    /// welcome must name this build's version [`PROTOCOL`] as well as the one
    /// the [`Hello`] announced. A caller may offer an older hello to probe a
    /// peer, but this build still encodes and decodes 1.1 frames, so a welcome
    /// that agrees only with the caller's older version is refused.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Encode`] when the hello cannot be serialized and
    /// [`ClientError::VersionMismatch`] when the welcome does not name this
    /// build's [`PROTOCOL`] as well as the hello's version. A welcome that
    /// cannot be read is [`ClientError::Decode`]. [`Client::call_raw`]'s
    /// failures are returned unchanged: [`ClientError::Refusal`],
    /// [`ClientError::Decode`] on a malformed event before the response,
    /// [`ClientError::UnexpectedResponse`], [`ClientError::UnexpectedMessage`],
    /// [`ClientError::Timeout`], [`ClientError::Closed`] and
    /// [`ClientError::Frame`].
    pub fn handshake(&mut self, hello: Hello) -> Result<Welcome, ClientError> {
        let announced = hello.protocol;
        let params =
            serde_json::to_value(hello).map_err(|error| ClientError::Encode(error.to_string()))?;
        let value = self.call_raw(Method::Hello, &params)?;
        let found = welcome_protocol(&value)?;
        // The build's version is checked first: it is the rule the decoders
        // actually run under, and it names both the welcome and this build.
        if let Err(mismatch) = found.check_peer(PROTOCOL) {
            return Err(ClientError::VersionMismatch(mismatch));
        }
        if let Err(mismatch) = found.check_peer(announced) {
            return Err(ClientError::VersionMismatch(mismatch));
        }
        let welcome: Welcome = serde_json::from_value(value)
            .map_err(|error| ClientError::Decode(error.to_string()))?;
        self.welcome = Some(welcome.clone());
        Ok(welcome)
    }

    /// Call a method and decode its result.
    ///
    /// Events that arrive before the response are buffered, not lost: a
    /// subscription is live while a call is in flight.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Encode`] when `params` cannot be serialized,
    /// [`ClientError::Refusal`] when the daemon refuses the call, and
    /// [`ClientError::Decode`] when the result does not match `T`. A response
    /// the client did not ask for is [`ClientError::UnexpectedResponse`], a
    /// request from the daemon is [`ClientError::UnexpectedMessage`], and the
    /// transport failures ([`ClientError::Timeout`], [`ClientError::Closed`],
    /// [`ClientError::Frame`]) come from the write or the read.
    pub fn call<P: Serialize, T: DeserializeOwned>(
        &mut self,
        method: Method,
        params: &P,
    ) -> Result<T, ClientError> {
        let id = RequestId::Number(self.next_id);
        self.next_id += 1;
        let params =
            serde_json::to_value(params).map_err(|error| ClientError::Encode(error.to_string()))?;
        let request = Message::Request(Request {
            id: id.clone(),
            method: method.name().to_owned(),
            params: Some(params),
        });
        self.send(&request)?;
        loop {
            match self.read_message()? {
                Message::Response(response) if response.id.as_ref() == Some(&id) => {
                    return match response.outcome {
                        Ok(value) => serde_json::from_value(value)
                            .map_err(|error| ClientError::Decode(error.to_string())),
                        Err(error) => Err(ClientError::Refusal(error.data)),
                    };
                }
                Message::Response(response) => {
                    return Err(ClientError::UnexpectedResponse { id: response.id });
                }
                Message::Notification(notification) => self.accept(notification)?,
                Message::Request(_) => return Err(ClientError::UnexpectedMessage),
            }
        }
    }

    /// Send a request and return its raw result, for a test that wants to see
    /// the wire shape rather than a decoded struct.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Refusal`] when the daemon refuses the call, a
    /// frame does not parse as a message of this protocol, or a notification
    /// is not this protocol's event; [`ClientError::Decode`] when an event
    /// notification's params are not an [`EventEnvelope`];
    /// [`ClientError::UnexpectedResponse`] when a response arrives for a
    /// request this call did not send; and [`ClientError::UnexpectedMessage`]
    /// when the daemon sends a request. [`ClientError::Timeout`],
    /// [`ClientError::Closed`] and [`ClientError::Frame`] come from the
    /// transport, on the write or the read.
    pub fn call_raw(&mut self, method: Method, params: &Value) -> Result<Value, ClientError> {
        let id = RequestId::Number(self.next_id);
        self.next_id += 1;
        let request = Message::Request(Request {
            id: id.clone(),
            method: method.name().to_owned(),
            params: Some(params.clone()),
        });
        self.send(&request)?;
        loop {
            match self.read_message()? {
                Message::Response(response) if response.id.as_ref() == Some(&id) => {
                    return match response.outcome {
                        Ok(value) => Ok(value),
                        Err(error) => Err(ClientError::Refusal(error.data)),
                    };
                }
                Message::Response(response) => {
                    return Err(ClientError::UnexpectedResponse { id: response.id });
                }
                Message::Notification(notification) => self.accept(notification)?,
                Message::Request(_) => return Err(ClientError::UnexpectedMessage),
            }
        }
    }

    /// Send a raw frame, for a test that wants to prove the parser's behaviour
    /// on bytes a well-behaved client would never send.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Frame`] when the frame cannot be written, and
    /// [`ClientError::Timeout`] when the transport's write deadline expired.
    pub fn send_text(&mut self, text: &str) -> Result<(), ClientError> {
        frame::write_frame(&mut self.writer, text).map_err(ClientError::from)
    }

    /// Read one message, for a test that wants the frame rather than a result.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Closed`] at end of stream,
    /// [`ClientError::Timeout`] when the transport's read deadline expired,
    /// [`ClientError::Frame`] for any other frame failure, and
    /// [`ClientError::Refusal`] when the frame is not a message of this
    /// protocol.
    pub fn read_message(&mut self) -> Result<Message, ClientError> {
        let text = frame::read_frame(&mut self.reader, frame::MAX_FRAME_BYTES)?
            .ok_or(ClientError::Closed)?;
        Message::parse(&text).map_err(ClientError::Refusal)
    }

    /// The next event, buffered or freshly read.
    ///
    /// # Errors
    ///
    /// Returns the failures [`Client::read_message`] reports, plus
    /// [`ClientError::Decode`] when an event notification's params are not an
    /// [`EventEnvelope`], [`ClientError::UnexpectedResponse`] or
    /// [`ClientError::UnexpectedMessage`] when the daemon sends something other
    /// than an event notification, and [`ClientError::Refusal`] when a
    /// notification is not this protocol's event.
    pub fn next_event(&mut self) -> Result<EventEnvelope, ClientError> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Ok(event);
            }
            let message = self.read_message()?;
            match message {
                Message::Notification(notification) => self.accept(notification)?,
                Message::Response(response) => {
                    return Err(ClientError::UnexpectedResponse { id: response.id });
                }
                Message::Request(_) => return Err(ClientError::UnexpectedMessage),
            }
        }
    }

    fn send(&mut self, message: &Message) -> Result<(), ClientError> {
        let frame = message.to_frame().map_err(ClientError::from)?;
        frame::write_frame(&mut self.writer, &frame).map_err(ClientError::from)
    }

    /// Buffer an `event` notification, or refuse a notification the protocol
    /// does not define.
    fn accept(&mut self, notification: Notification) -> Result<(), ClientError> {
        if notification.method != EVENT_METHOD {
            return Err(ClientError::Refusal(Refusal::internal(format!(
                "`{}` is not a notification of this protocol",
                notification.method,
            ))));
        }
        let params = notification.params.unwrap_or(Value::Null);
        let event: EventEnvelope = serde_json::from_value(params)
            .map_err(|error| ClientError::Decode(error.to_string()))?;
        self.pending.push_back(event);
        Ok(())
    }
}

/// The protocol version a `welcome` result names, read before the rest of the
/// result is decoded.
///
/// The version is the first fact the client needs: a daemon one minor away is
/// refused as a mismatch even when its welcome also carries a member this build
/// does not know. Decoding the whole [`Welcome`] first would report that member
/// instead, naming a field that is evidence of the version.
fn welcome_protocol(value: &Value) -> Result<Version, ClientError> {
    let Some(text) = value.get("protocol") else {
        return Err(ClientError::Decode(
            "the welcome does not carry a `protocol` version".to_owned(),
        ));
    };
    let Some(text) = text.as_str() else {
        return Err(ClientError::Decode(
            "the welcome's `protocol` is not a string".to_owned(),
        ));
    };
    Version::parse(text).map_err(|error| ClientError::Decode(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_proto::handshake::{ClientInfo, FeatureSet};
    use crate::replen_proto::message::Response;
    use std::io::Cursor;

    fn hello() -> Hello {
        Hello::new(
            crate::replen_core::PROTOCOL,
            ClientInfo::new("client-test", None),
            FeatureSet::new(),
        )
    }

    fn client(answer: &str) -> Client<Cursor<Vec<u8>>, Vec<u8>> {
        Client::new(Cursor::new(answer.as_bytes().to_vec()), Vec::new())
    }

    fn welcome_line(protocol: Version, extra: &str) -> Result<String, ClientError> {
        let result = serde_json::from_str(&format!(
            r#"{{"protocol":"{protocol}","server":{{"name":"replend","version":"0.1.0"}},"features":[]{extra}}}"#
        ))
        .map_err(|error| ClientError::Decode(error.to_string()))?;
        let mut frame = Message::Response(Response::result(RequestId::Number(1), result))
            .to_frame()
            .map_err(ClientError::from)?;
        frame.push('\n');
        Ok(frame)
    }

    fn behind() -> Version {
        crate::replen_core::PROTOCOL
            .minor()
            .checked_sub(1)
            .map_or_else(
                || panic!("the protocol must have a minor below it for this test"),
                |minor| Version::new(crate::replen_core::PROTOCOL.major(), minor),
            )
    }

    fn ahead() -> Version {
        Version::new(
            crate::replen_core::PROTOCOL.major(),
            crate::replen_core::PROTOCOL.minor() + 1,
        )
    }

    #[test]
    fn a_matching_welcome_is_read_and_kept() -> Result<(), Box<dyn std::error::Error>> {
        let answer = welcome_line(crate::replen_core::PROTOCOL, "")?;
        let mut client = client(&answer);
        let welcome = client.handshake(hello())?;
        assert_eq!(welcome.protocol, crate::replen_core::PROTOCOL);
        assert_eq!(
            client.welcome().map(|welcome| welcome.protocol),
            Some(crate::replen_core::PROTOCOL)
        );
        Ok(())
    }

    #[test]
    fn an_older_hello_with_a_matching_welcome_is_refused_by_this_build() {
        let older = behind();
        let answer = match welcome_line(older, "") {
            Ok(answer) => answer,
            Err(error) => panic!("the test welcome did not encode: {error}"),
        };
        let mut client = client(&answer);
        let hello = Hello::new(
            older,
            ClientInfo::new("older-client", None),
            FeatureSet::new(),
        );
        let Some(error) = client.handshake(hello).err() else {
            panic!(
                "a caller hello {older} and a matching welcome were accepted by {}",
                crate::replen_core::PROTOCOL
            );
        };
        assert!(
            matches!(
                error,
                ClientError::VersionMismatch(VersionMismatch::Minor { .. })
            ),
            "unexpected: {error}"
        );
        let message = error.to_string();
        assert!(
            message.contains(&older.to_string()),
            "the refusal must name the welcome's version: {message}"
        );
        assert!(
            message.contains(&crate::replen_core::PROTOCOL.to_string()),
            "the refusal must name this build's version: {message}"
        );
    }

    #[test]
    fn a_welcome_from_one_minor_behind_names_both_versions() {
        let answer = match welcome_line(behind(), "") {
            Ok(answer) => answer,
            Err(error) => panic!("the test welcome did not encode: {error}"),
        };
        let mut client = client(&answer);
        let Some(error) = client.handshake(hello()).err() else {
            panic!(
                "a welcome from {} was accepted by {}",
                behind(),
                crate::replen_core::PROTOCOL
            );
        };
        assert!(
            matches!(
                error,
                ClientError::VersionMismatch(VersionMismatch::Minor { .. })
            ),
            "unexpected: {error}"
        );
        let message = error.to_string();
        assert!(
            message.contains(&behind().to_string()),
            "the refusal must name the daemon's version: {message}"
        );
        assert!(
            message.contains(&crate::replen_core::PROTOCOL.to_string()),
            "the refusal must name this client's version: {message}"
        );
    }

    #[test]
    fn a_welcome_from_one_minor_ahead_names_both_versions() {
        let answer = match welcome_line(ahead(), "") {
            Ok(answer) => answer,
            Err(error) => panic!("the test welcome did not encode: {error}"),
        };
        let mut client = client(&answer);
        let Some(error) = client.handshake(hello()).err() else {
            panic!(
                "a welcome from {} was accepted by {}",
                ahead(),
                crate::replen_core::PROTOCOL
            );
        };
        assert!(
            matches!(
                error,
                ClientError::VersionMismatch(VersionMismatch::Minor { .. })
            ),
            "unexpected: {error}"
        );
        let message = error.to_string();
        assert!(message.contains(&ahead().to_string()), "{message}");
        assert!(
            message.contains(&crate::replen_core::PROTOCOL.to_string()),
            "{message}"
        );
    }

    #[test]
    fn a_welcome_from_another_minor_is_a_version_mismatch_not_a_decode_error() {
        // The unknown member is evidence of the version: it is the member a
        // 1.1 welcome added. It must be refused as the version, before the
        // strict decoder names the field.
        let answer = match welcome_line(behind(), r#","addon":"future""#) {
            Ok(answer) => answer,
            Err(error) => panic!("the test welcome did not encode: {error}"),
        };
        let mut client = client(&answer);
        let Some(error) = client.handshake(hello()).err() else {
            panic!(
                "a welcome from {} with an unknown member was accepted",
                behind()
            );
        };
        assert!(
            matches!(error, ClientError::VersionMismatch(_)),
            "the unknown member was reported instead of the version: {error}"
        );
    }

    #[test]
    fn a_matching_welcome_still_refuses_an_unknown_member() {
        let answer = match welcome_line(crate::replen_core::PROTOCOL, r#","addon":"future""#) {
            Ok(answer) => answer,
            Err(error) => panic!("the test welcome did not encode: {error}"),
        };
        let mut client = client(&answer);
        let Some(error) = client.handshake(hello()).err() else {
            panic!("a welcome with an unknown member was accepted");
        };
        assert!(
            matches!(error, ClientError::Decode(_)),
            "a peer on this version must be decoded strictly: {error}"
        );
        assert!(error.to_string().contains("addon"), "{error}");
    }

    #[test]
    fn a_timeout_from_the_transport_is_a_timeout_not_a_frame_error() {
        let error = ClientError::from(FrameError::Io(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "the read deadline expired",
        )));
        assert!(matches!(error, ClientError::Timeout), "{error}");
    }

    #[test]
    fn a_real_io_failure_stays_a_frame_error() {
        let error = ClientError::from(FrameError::Io(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "the peer closed",
        )));
        assert!(matches!(error, ClientError::Frame(_)), "{error}");
    }
}
