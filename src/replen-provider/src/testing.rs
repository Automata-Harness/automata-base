//! A transport that plays a recorded answer, so a test can exercise the real
//! adapter without a socket.
//!
//! `SPEC.md` section 7.2 and section 12 both say the offline gate runs with no
//! network, and `replen-testkit`'s `NoNetwork` guard is the tripwire for the
//! sanctioned path. This is the other half: a [`Transport`] that a test can hand
//! to the real adapter, so the thing under test is the real adapter rather than
//! a fake of it.
//!
//! It is not the only transport a test may use. `tests/transport.rs` drives the
//! real [`crate::replen_provider::NetTransport`] against a listener on `127.0.0.1`, because the
//! boundary between the request and the socket is exactly what that file
//! proves. A test that is not proving the boundary can play a script instead and
//! need no socket at all.
//!
//! # The pieces matter as much as the bytes
//!
//! [`Scripted::chunked`] delivers one piece per `read` call, which is the only
//! way to prove the parser survives a `data:` line split across two reads. A
//! transport that handed the whole body over at once would make every test in
//! this crate pass against a parser that could not have worked in production.
//!
//! Nothing here is `#[cfg(test)]`: `P1.10`'s conformance suite and the daemon's
//! own tests need the same transport, and a test helper that only exists inside
//! one crate's unit tests is a test helper that gets written again.
//!
//! # Two kinds of fixture
//!
//! [`Scripted`] is the wire half: a recorded answer replayed to the real
//! adapter. [`breakpoint_shapes`] is the request half: the message shapes a
//! cache boundary is asked about, each with the verdict a boundary must get.
//! Both exist because more than one crate needs them, and a helper that only
//! exists inside one crate's unit tests is a helper that gets written again.
//!
//! The placement matrix is read by the messages adapter's own matrix test and
//! by `replen-context`'s plan test. That is the point: `replen-provider` cannot
//! depend on `replen-context` and `replen-context` cannot see this crate's private
//! wire modules, so the shared table lives here, where both sides can read it,
//! and neither side owns a private expectation column that could drift.

use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::Mutex;

use crate::replen_provider::completion::{Completion, ToolCall};
use crate::replen_provider::error::Error;
use crate::replen_provider::message::{Content, Message, Part, Role};
use crate::replen_provider::transport::{HttpRequest, Response, Transport};

/// One message shape, and whether a cache boundary can sit after it.
///
/// The verdict is the contract: the context compiler's plan and the messages
/// adapter's check must both answer every row with this value. A row added
/// here is a shape both sides must answer; a verdict one side changes alone is
/// a test that goes red on that side.
#[derive(Clone, Debug)]
pub struct BreakpointShape {
    /// What the shape is, for an assertion message.
    pub name: &'static str,
    /// The message, built with the provider's own constructors.
    pub message: Message,
    /// Whether the message's last emitted block can carry a marker.
    pub placeable: bool,
}

/// The message shapes a cache boundary is asked about, with the verdict each
/// must get.
///
/// These are the shapes the P1.36 and P1.38 reviews probed: the two empty
/// texts, the four part lists, the tool result with and without a call id, the
/// three assistant turns, and the system message both ways. The list is data
/// rather than a loop over a matrix because a reader has to be able to name
/// each shape, and because a shape added to one implementation has to be added
/// here for either side to see it.
#[must_use]
pub fn breakpoint_shapes() -> Vec<BreakpointShape> {
    let image = || Part::Image {
        url: String::from("data:image/png;base64,AA=="),
    };
    let parts = |parts: Vec<Part>| Message {
        role: Role::User,
        content: Content::Parts(parts),
        tool_calls: Vec::new(),
        tool_call_id: None,
        name: None,
        reasoning: Vec::new(),
    };
    let orphan = Message {
        role: Role::Tool,
        content: Content::Text(String::from("an answer with no call to answer")),
        tool_calls: Vec::new(),
        tool_call_id: None,
        name: None,
        reasoning: Vec::new(),
    };
    vec![
        BreakpointShape {
            name: "user text empty",
            message: Message::user(""),
            placeable: false,
        },
        BreakpointShape {
            name: "user text",
            message: Message::user("hi"),
            placeable: true,
        },
        BreakpointShape {
            name: "parts empty",
            message: parts(Vec::new()),
            placeable: false,
        },
        BreakpointShape {
            name: "parts all image",
            message: parts(vec![image()]),
            placeable: true,
        },
        BreakpointShape {
            name: "parts empty then image",
            message: parts(vec![Part::Text(String::new()), image()]),
            placeable: true,
        },
        BreakpointShape {
            name: "parts image then empty",
            message: parts(vec![image(), Part::Text(String::new())]),
            placeable: false,
        },
        BreakpointShape {
            name: "tool result with a call id",
            message: Message::tool_result("call", None, ""),
            placeable: true,
        },
        BreakpointShape {
            name: "tool result without a call id",
            message: orphan,
            placeable: false,
        },
        BreakpointShape {
            name: "assistant only tool calls",
            message: Message::assistant(&Completion {
                tool_calls: vec![ToolCall::new("call", "repl", "{}")],
                ..Completion::empty()
            }),
            placeable: true,
        },
        BreakpointShape {
            name: "assistant empty",
            message: Message::assistant(&Completion::empty()),
            placeable: false,
        },
        BreakpointShape {
            name: "assistant text",
            message: Message::assistant(&Completion {
                text: String::from("hi"),
                ..Completion::empty()
            }),
            placeable: true,
        },
        BreakpointShape {
            name: "system empty",
            message: Message::system(""),
            placeable: false,
        },
        BreakpointShape {
            name: "system text",
            message: Message::system("rules"),
            placeable: true,
        },
    ]
}

/// One answer the transport will give.
#[derive(Clone, Debug)]
pub enum Scripted {
    /// A response with this status, whose body arrives in these pieces.
    Body {
        /// The status to return.
        status: u16,
        /// The pieces, one per `read`.
        pieces: Vec<Vec<u8>>,
    },
    /// A refusal, before any body.
    Refuse(Error),
}

impl Scripted {
    /// A `200` whose whole body arrives in one read.
    pub fn body(text: impl Into<String>) -> Self {
        Self::Body {
            status: 200,
            pieces: vec![text.into().into_bytes()],
        }
    }

    /// A `200` whose body arrives in these pieces, one per read.
    pub fn chunked(pieces: Vec<String>) -> Self {
        Self::Body {
            status: 200,
            pieces: pieces.into_iter().map(String::into_bytes).collect(),
        }
    }

    /// A response with a status, whose body arrives in one read.
    pub fn status(status: u16, text: impl Into<String>) -> Self {
        Self::Body {
            status,
            pieces: vec![text.into().into_bytes()],
        }
    }

    /// A refusal the transport produces instead of a response.
    #[must_use]
    pub const fn refuse(error: Error) -> Self {
        Self::Refuse(error)
    }
}

/// A transport that plays a script and records what it was asked.
#[derive(Debug)]
pub struct ScriptedTransport {
    script: Mutex<VecDeque<Scripted>>,
    sent: Mutex<Vec<HttpRequest>>,
}

impl ScriptedTransport {
    /// A transport that will give `script`, in order.
    #[must_use]
    pub fn new(script: Vec<Scripted>) -> Self {
        Self {
            script: Mutex::new(script.into()),
            sent: Mutex::new(Vec::new()),
        }
    }

    /// A transport that answers one request with one body.
    pub fn once(text: impl Into<String>) -> Self {
        Self::new(vec![Scripted::body(text)])
    }

    /// The requests it was asked, in order.
    pub fn sent(&self) -> Vec<HttpRequest> {
        match self.sent.lock() {
            Ok(sent) => sent.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// How many requests it was asked.
    pub fn sends(&self) -> usize {
        match self.sent.lock() {
            Ok(sent) => sent.len(),
            Err(poisoned) => poisoned.into_inner().len(),
        }
    }

    /// How many answers are left unplayed.
    pub fn remaining(&self) -> usize {
        match self.script.lock() {
            Ok(script) => script.len(),
            Err(poisoned) => poisoned.into_inner().len(),
        }
    }
}

impl Transport for ScriptedTransport {
    fn send(&self, request: HttpRequest) -> Result<Response, Error> {
        match self.sent.lock() {
            Ok(mut sent) => sent.push(request),
            Err(poisoned) => poisoned.into_inner().push(request),
        }
        let next = match self.script.lock() {
            Ok(mut script) => script.pop_front(),
            Err(poisoned) => poisoned.into_inner().pop_front(),
        };
        match next {
            Some(Scripted::Body { status, pieces }) => Ok(Response::new(
                status,
                Vec::new(),
                Box::new(Pieces::new(pieces)),
            )),
            Some(Scripted::Refuse(error)) => Err(error),
            None => Err(Error::Transport {
                message: String::from("the scripted transport ran out of answers"),
            }),
        }
    }
}

/// A reader that hands over one piece per `read` call.
#[derive(Debug)]
struct Pieces {
    pieces: VecDeque<Vec<u8>>,
    offset: usize,
}

impl Pieces {
    fn new(pieces: Vec<Vec<u8>>) -> Self {
        Self {
            pieces: pieces.into(),
            offset: 0,
        }
    }
}

impl Read for Pieces {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(piece) = self.pieces.front() else {
                return Ok(0);
            };
            let remaining = piece.len().saturating_sub(self.offset);
            if remaining == 0 {
                self.pieces.pop_front();
                self.offset = 0;
                continue;
            }
            let take = remaining.min(buffer.len());
            if take == 0 {
                // A zero-length buffer is a request for nothing, not a read.
                return Ok(0);
            }
            buffer[..take].copy_from_slice(&piece[self.offset..self.offset + take]);
            self.offset += take;
            if self.offset == piece.len() {
                self.pieces.pop_front();
                self.offset = 0;
            }
            return Ok(take);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::{Pieces, Scripted, ScriptedTransport};
    use crate::replen_provider::error::Error;
    use crate::replen_provider::transport::{HttpRequest, Transport};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn request() -> HttpRequest {
        HttpRequest::post(
            "https://example/v1/chat/completions",
            Vec::new(),
            Vec::new(),
        )
    }

    #[test]
    fn a_scripted_body_reads_back_whole() -> Fallible {
        let transport = ScriptedTransport::once("data: one\n\n");
        let response = transport.send(request())?;
        assert_eq!(response.status(), 200);
        assert!(response.is_success());
        let mut text = String::new();
        response.into_body().read_to_string(&mut text)?;
        assert_eq!(text, "data: one\n\n");
        assert_eq!(transport.sends(), 1);
        Ok(())
    }

    #[test]
    fn a_chunked_body_hands_over_one_piece_per_read() -> Fallible {
        let transport = ScriptedTransport::new(vec![Scripted::chunked(vec![
            String::from("data: al"),
            String::from("pha\n\n"),
        ])]);
        let response = transport.send(request())?;
        let mut body = response.into_body();
        let mut buffer = [0_u8; 64];
        let first = body.read(&mut buffer)?;
        assert_eq!(&buffer[..first], b"data: al");
        let second = body.read(&mut buffer)?;
        assert_eq!(&buffer[..second], b"pha\n\n");
        assert_eq!(body.read(&mut buffer)?, 0);
        Ok(())
    }

    #[test]
    fn a_piece_larger_than_the_buffer_is_split_not_lost() -> Fallible {
        let mut pieces = Pieces::new(vec![b"abcdef".to_vec()]);
        let mut buffer = [0_u8; 4];
        assert_eq!(pieces.read(&mut buffer)?, 4);
        assert_eq!(&buffer, b"abcd");
        assert_eq!(pieces.read(&mut buffer)?, 2);
        assert_eq!(&buffer[..2], b"ef");
        assert_eq!(pieces.read(&mut buffer)?, 0);
        Ok(())
    }

    #[test]
    fn an_empty_piece_is_skipped_rather_than_read() -> Fallible {
        let mut pieces = Pieces::new(vec![Vec::new(), b"x".to_vec()]);
        let mut buffer = [0_u8; 4];
        assert_eq!(pieces.read(&mut buffer)?, 1);
        assert_eq!(&buffer[..1], b"x");
        Ok(())
    }

    #[test]
    fn the_transport_records_the_request_it_was_asked() -> Fallible {
        let transport = ScriptedTransport::once("");
        let _ = transport.send(request())?;
        let sent = transport.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent.first().map(HttpRequest::url),
            Some("https://example/v1/chat/completions")
        );
        assert_eq!(transport.remaining(), 0);
        Ok(())
    }

    #[test]
    fn a_refusal_is_returned_instead_of_a_response() -> Fallible {
        let transport = ScriptedTransport::new(vec![Scripted::refuse(Error::RateLimited {
            retry_after: None,
        })]);
        let error = transport.send(request()).err();
        assert!(
            matches!(error, Some(Error::RateLimited { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_script_that_runs_out_says_so() -> Fallible {
        let transport = ScriptedTransport::new(Vec::new());
        let error = transport.send(request()).err();
        assert!(
            matches!(error, Some(Error::Transport { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_status_can_be_scripted_with_a_body() -> Fallible {
        let transport = ScriptedTransport::new(vec![Scripted::status(429, "slow down")]);
        let response = transport.send(request())?;
        assert_eq!(response.status(), 429);
        assert!(!response.is_success());
        Ok(())
    }
}
