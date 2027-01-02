//! The kernel wire: the frame set a `CPython` runtime and this host speak.
//!
//! `crates/replen-kernel/PROTOCOL.md` is the specification and this module is its
//! Rust transcription, so the two are read together and `tests/protocol_
//! conformance.rs` holds them to each other: every field this module encodes is
//! a row in that document's tables, and the test fails when either side gains a
//! field alone.
//!
//! Four rules shape the module.
//!
//! - **The frame set is closed.** Six requests out, ten events in, and a
//!   kind outside the set is a typed refusal rather than a forward-compatible
//!   extra. The host and the runtime ship in one tree, so an unknown kind means
//!   one of them is stale, and saying so is cheaper than guessing what it
//!   meant. A *field* outside the documented set is refused for the same
//!   reason: an undocumented field is a field nobody validates.
//! - **A frame never contains a literal newline.** One JSON object per line,
//!   `\n` terminated, UTF-8. A string with a newline in it travels escaped, and
//!   [`encode_request`] refuses a frame that would break the rule rather than
//!   relying on serde to keep doing it.
//! - **A frame is bounded, and the bound is derived.** [`MAX_FRAME_BYTES`] is
//!   computed from the caps the protocol permits, not picked, and the
//!   derivation is checked by the compiler. A frame past it is a typed refusal;
//!   the reader stops accumulating instead of growing an allocation.
//! - **A cell's bytes do not travel inline.** A result above
//!   [`RESULT_INLINE_CAP_CHARS`] becomes a file the frame *names*, which is
//!   `SPEC.md` section 6 mechanism 4: bytes go to disk and the model reads the
//!   slice it needs.
//!
//! The module is Linux-only in effect, like the crate: the runtime is a child
//! process and the supervisor's teardown is a process group.

use core::fmt;
use std::collections::BTreeSet;

use crate::replen_core::Version;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::replen_kernel::xid;

/// The version of the kernel wire, `major.minor`.
///
/// Distinct from [`crate::replen_core::PROTOCOL`], which is the *client* protocol between
/// a client and the daemon. The kernel wire is private to one agent run, so a
/// client never speaks it and the two version numbers are independent.
///
/// # Why 2.2
///
/// A `done` frame gained an optional `namespace` member: what the cell did to
/// the namespace, which only the interpreter can observe. It is optional for a
/// peer that reports no delta, but a frame is a closed object, so a 2.1 host
/// refuses the member as undocumented and a refused event is a teardown rather
/// than a retry - the mid-run failure the lockstep rule in `PROTOCOL.md` exists
/// to convert into a refusal at `ready`.
///
/// # Why 2.1
///
/// A `call` event gained an optional `background` field and the runtime gained
/// the `wait` event, so a cell can register a job and ask for its outcome from a
/// later cell. Both halves write, and an older peer would refuse the new field
/// at the first deferred call, so the lockstep rule in `PROTOCOL.md` is what
/// makes the change visible at `ready` rather than in the middle of a run.
///
/// # Why 2.0 was a major
///
/// A `restore` began requiring the identity the `snapshot` reply reported; a
/// 1.0 peer can satisfy neither half. That change was incompatible rather than
/// additive, which is what a major version marks.
pub const KERNEL_PROTOCOL: Version = Version::new(2, 2);

/// The documented cap on one string a frame carries, in **characters**.
///
/// Characters rather than bytes because the runtime measures a Python `str`
/// by its length, and the host must accept every frame the cap permits. It
/// bounds a `done` frame's `error.message` and `error.traceback` and a
/// `stderr` event's `text`.
pub const TEXT_CAP_CHARS: usize = 1_048_576;

/// The most binding names one `snapshot` or `restored` report may list.
///
/// A namespace is a model's working memory, not a package index: four thousand
/// names is already far past what a cell binds by hand, and the cap is what
/// keeps a report from becoming the largest frame on the wire. A runtime that
/// reports more is refused by name rather than believed, because the count is
/// the only thing that bounds the frame's own size.
pub const MAX_REPORTED_BINDINGS: usize = 4096;

/// The most names one list of a `done` frame's namespace delta may carry.
///
/// Each of the delta's two lists - the names a cell added and the earlier names
/// it read - is capped here, and the delta's `hidden` count says how many names
/// the caps dropped. A cell can bind five hundred names in one statement and a
/// report that grew with the cell would be the largest frame on the wire; a
/// report that clipped silently would read as a complete one.
///
/// Smaller than [`MAX_REPORTED_BINDINGS`] because the two measure different
/// things: a snapshot is a whole namespace a restore has to rebuild, and a delta
/// is what one cell did to it, which a reader compares by eye.
pub const MAX_DELTA_NAMES: usize = 256;

/// The longest name one delta entry may carry, in characters.
///
/// A Python identifier has no length limit worth honouring here, and this is not
/// one: it is the point past which a name is not a name a model typed, and the
/// frame's own bound is what a caller feels.
///
/// It is **public** because the runtime applies it too: a name this crate would
/// refuse is a name the producer must not emit, and a report that dropped it
/// counts it in `hidden` rather than letting the frame fail. The two halves are
/// held together by `the_python_caps_match_the_rust_caps`.
pub const MAX_DELTA_NAME_CHARS: usize = 256;

/// The cap on a cell's result that may travel **inside** a frame, in
/// characters.
///
/// Above it the runtime writes the text to the cell's `result.txt` and reports
/// `result_artifact` instead. Sixteen kibibytes is already more prose than a
/// model reads in one go, and the artifact is one `out(n)` call away.
pub const RESULT_INLINE_CAP_CHARS: usize = 16_384;

/// The cap on one display fact's `data`, in **characters** of its JSON.
///
/// A display fact is a drawing instruction, not a drawing: a diff of forty
/// thousand lines is refused and the caller is told to write it to an artifact
/// and name it in a `note`, not sent as forty thousand lines of frame
/// (`ADR-0009`, point 4). Above this cap the fact is refused by name rather than
/// clipped, because a truncated diff draws a line that was never in the file.
///
/// Measured on the encoded JSON, like [`RESULT_INLINE_CAP_CHARS`]: a caller that
/// wants to send more writes it to an artifact and emits a `note` naming the
/// path.
pub const MAX_DISPLAY_CHARS: usize = 16_384;

/// The most bytes one escaped character may occupy in a frame.
///
/// The runtime serializes with `ensure_ascii`, so a non-ASCII character is
/// written as `\uXXXX` (six bytes) and an astral one as a surrogate pair
/// (twelve). A byte-per-character bound would refuse a frame the protocol
/// permits.
const MAX_ESCAPED_BYTES_PER_CHAR: usize = 12;

/// The most bytes one frame may be.
///
/// Derived from the caps above rather than chosen:
///
/// ```text
/// 2 * 1,048,576 characters * 12 bytes  = 24 MiB  (an error's two capped strings)
/// + 1 MiB                                        (a result artifact's path and
///                                                 the frame's own overhead)
/// + 1 MiB                                        (the keys, the ids, the
///                                                 counts around them)
/// ```
///
/// What it is *for*: the runtime is a child process this host started, not a
/// network peer, but a bug in it must still cost a typed refusal rather than an
/// out-of-memory kill. What it is *not*: a budget. A frame below the bound is
/// delivered whole.
pub const MAX_FRAME_BYTES: usize =
    2 * TEXT_CAP_CHARS * MAX_ESCAPED_BYTES_PER_CHAR + (1 << 20) + (1 << 20);

// The derivation above, checked by the compiler: an edit that shrinks the bound
// below a permitted frame fails the build rather than a cell's result.
const _: () = {
    assert!(MAX_FRAME_BYTES >= 2 * TEXT_CAP_CHARS * MAX_ESCAPED_BYTES_PER_CHAR);
    assert!(MAX_FRAME_BYTES > RESULT_INLINE_CAP_CHARS * MAX_ESCAPED_BYTES_PER_CHAR);
    assert!(MAX_FRAME_BYTES > MAX_DISPLAY_CHARS * MAX_ESCAPED_BYTES_PER_CHAR);
    assert!(RESULT_INLINE_CAP_CHARS < TEXT_CAP_CHARS);
    assert!(MAX_DISPLAY_CHARS < TEXT_CAP_CHARS);
};

// ---------------------------------------------------------------- cell ids

/// The identifier a cell's frames are keyed by.
///
/// A newtype rather than a `String` because it reaches two places that must not
/// be given arbitrary text: a JSON frame, where it is escaped anyway, and a
/// directory name under `out/`, where it is not. The alphabet is therefore
/// fixed here, and [`CellId::new`] is the only way to make one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CellId(String);

impl CellId {
    /// The longest identifier the protocol accepts.
    pub const MAX_CHARS: usize = 64;

    /// Validate and wrap an identifier.
    ///
    /// The alphabet is ASCII letters, digits, `.`, `_` and `-`, which is what a
    /// directory name and a JSON key both accept without escaping.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Invalid`] when `text` is empty, longer than
    /// [`CellId::MAX_CHARS`], or holds a character outside the alphabet.
    pub fn new(text: impl Into<String>) -> Result<Self, ProtocolError> {
        let text = text.into();
        if text.is_empty() || text.chars().count() > Self::MAX_CHARS {
            return Err(ProtocolError::Invalid {
                field: "id",
                reason: format!(
                    "must be 1 to {} characters, found {}",
                    Self::MAX_CHARS,
                    text.chars().count()
                ),
            });
        }
        if !text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(ProtocolError::Invalid {
                field: "id",
                reason: "must be ASCII letters, digits, `.`, `_` or `-`".to_owned(),
            });
        }
        Ok(Self(text))
    }

    /// The identifier as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CellId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for CellId {
    type Error = ProtocolError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<CellId> for String {
    fn from(value: CellId) -> Self {
        value.0
    }
}

/// The identifier one capability call is keyed by, `call-<n>`.
///
/// A capability call happens *inside* a cell: the runtime writes a `call` event,
/// blocks the cell, and the host answers with a `return` frame. The two are
/// matched by this id rather than by the cell's, because a cell makes many calls
/// and an answer must be matched to the call it belongs to. The alphabet is
/// [`CellId`]'s, reused rather than restated: two id shapes on one wire is a
/// second validation rule to forget.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CallId(CellId);

impl CallId {
    /// The longest identifier the protocol accepts, which is [`CellId`]'s.
    pub const MAX_CHARS: usize = CellId::MAX_CHARS;

    /// Validate and wrap a call identifier.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Invalid`] when `text` is empty, longer than
    /// [`CallId::MAX_CHARS`], or holds a character outside [`CellId`]'s
    /// alphabet.
    pub fn new(text: impl Into<String>) -> Result<Self, ProtocolError> {
        CellId::new(text).map(Self)
    }

    /// The identifier as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for CallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<String> for CallId {
    type Error = ProtocolError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<CallId> for String {
    fn from(value: CallId) -> Self {
        value.0.into()
    }
}

// ---------------------------------------------------------------- requests

/// One request the host sends to the runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Run one cell.
    Execute(ExecuteRequest),
    /// Interrupt the running cell, or the one named.
    Interrupt(InterruptRequest),
    /// Answer a capability call the cell is blocked on.
    Return(ReturnRequest),
    /// Write the namespace to a file.
    Snapshot(SnapshotRequest),
    /// Read a namespace back from a file.
    Restore(RestoreRequest),
    /// Kill what the cell started and exit.
    Shutdown(ShutdownRequest),
}

/// `execute`: run one cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecuteRequest {
    /// The request id the cell's frames are keyed by.
    pub id: CellId,
    /// The cell's source.
    pub code: String,
    /// The file fd 1 is redirected onto for this cell.
    pub stdout: String,
    /// The file fd 2 is redirected onto for this cell.
    pub stderr: String,
}

/// `interrupt`: stop the running cell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterruptRequest {
    /// The request to interrupt, or `None` for whatever is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<CellId>,
}

/// `shutdown`: drain and exit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShutdownRequest {
    /// The request id, when the caller wants a `done` frame before the `exit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<CellId>,
}

/// `snapshot`: write the namespace to a file.
///
/// The path is the host's, not the cell's: a snapshot outlives the cell that
/// produced it and is read back by a different process, so it cannot live under
/// `out/<n>/` where the artifact store would confine it to one cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotRequest {
    /// The request id the answer is keyed by.
    pub id: CellId,
    /// The file the namespace is written to.
    pub path: String,
}

/// `restore`: read a namespace back from a file.
///
/// The identity is the `(device, inode)` the host recorded for the snapshot it
/// wrote, as `device:inode` - the pair the `snapshot` reply reported. The file
/// between the two requests is a name the cell can replace, so the runtime
/// opens it without following the last name and compares the descriptor's pair
/// with this one before a byte is read; a request without it is not a restore
/// this protocol can answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreRequest {
    /// The request id the answer is keyed by.
    pub id: CellId,
    /// The file the namespace is read from.
    pub path: String,
    /// The `(device, inode)` the host recorded, as `device:inode`.
    pub identity: String,
}

// ------------------------------------------------------- capability calls

/// `call`: a cell asked for a native capability.
///
/// The one frame that travels *while a cell runs*, and the reason the runtime
/// keeps a reader thread: the cell blocks inside the call, the host runs the
/// capability, and the answer comes back as [`ReturnRequest`] on the same
/// stream. `R2.4`'s bridge is the only producer, and `Bridge::call` is the only
/// consumer: a capability a cell reaches by another route is a capability whose
/// determinism declaration nobody proved.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallEvent {
    /// The cell that asked. A call from a cell that is not the running one is a
    /// runtime bug, and the host refuses it by name.
    pub id: CellId,
    /// The correlation id the answer is keyed by, `call-<n>`.
    pub call: CallId,
    /// `namespace.member`, as the Python name spells it.
    pub capability: String,
    /// The keyword arguments, one JSON object.
    pub arguments: serde_json::Value,
    /// Whether the caller asked for a job instead of the value.
    ///
    /// A job is registered under `call` and the answer is `{"job": "<call>"}`;
    /// the cell may end and a later cell asks for the outcome with a [`WaitEvent`].
    /// The capability's descriptor decides whether the class permits it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub background: bool,
}

impl Serialize for CallEvent {
    /// Serialize the five documented fields, omitting `background` at its
    /// default.
    ///
    /// This is written by hand because `skip_serializing_if` would require a
    /// predicate that takes `&bool`, and a one-byte copy passed by reference is
    /// exactly what `trivially_copy_pass_by_ref` refuses.
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct as _;
        let fields = if self.background { 5 } else { 4 };
        let mut state = serializer.serialize_struct("CallEvent", fields)?;
        state.serialize_field("id", &self.id)?;
        state.serialize_field("call", &self.call)?;
        state.serialize_field("capability", &self.capability)?;
        state.serialize_field("arguments", &self.arguments)?;
        if self.background {
            state.serialize_field("background", &self.background)?;
        }
        state.end()
    }
}

/// `return`: the host's answer to one [`CallEvent`].
///
/// The error is [`CapabilityErrorObject`] rather than a sentence, because a
/// capability's refusal carries a code from `docs/errors.md` and a cell
/// branches on the code, never on the message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReturnRequest {
    /// The call this answers.
    pub call: CallId,
    /// Whether the capability returned or refused.
    pub status: CallStatus,
    /// The capability's value, when it returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    /// Why it refused, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CapabilityErrorObject>,
    /// How long the handler took, as the host measured it.
    pub duration_ms: u64,
}

/// How one capability call settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStatus {
    /// The capability returned a value.
    Ok,
    /// The capability refused, with a typed error.
    Error,
}

impl CallStatus {
    /// The frame spelling, for a message.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
        }
    }
}

/// One refusal, as `docs/errors.md` defines the envelope.
///
/// The five fields are the document's, not this module's invention: `code` is
/// the stable machine-readable string a cell branches on, `message` is one
/// sentence, `details` is structured and secret-free, `retryable` is derived
/// from the code's class, and `correlation_id` is the call this refusal
/// answers, written from the `call` event. A refusal that lost any of the five
/// across the boundary would be a refusal the model cannot act on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityErrorObject {
    /// The stable code, `namespace.reason`, from the closed set.
    pub code: String,
    /// One sentence: what failed, why, what to do next.
    pub message: String,
    /// Structured detail, never a secret and never a path the caller may not read.
    pub details: serde_json::Value,
    /// Whether the same call may succeed later. Derived from the code's class.
    pub retryable: bool,
    /// The call this refusal answers, written from the `call` event rather
    /// than from a handler.
    pub correlation_id: String,
}

/// `abandon`: the runtime stopped waiting for a call.
///
/// A cell that is interrupted while blocked in a capability stops waiting before
/// the host has answered, and the answer then has no reader. The runtime says so
/// rather than leaving the host to guess, and the host records it: an answer
/// nobody wanted is a fact about the run, not a fault in it.
///
/// The frame is written by the cell's thread, which is the only thread that
/// writes, so it cannot interleave with another frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbandonEvent {
    /// The call nobody is waiting for any more.
    pub call: CallId,
}

/// `wait`: the cell asked for the outcome of a deferred call.
///
/// A background call answered `{"job": "<call>"}` and the cell ended. A later
/// cell holds the job id and writes this event; the host blocks until the job
/// is terminal or the cell's deadline passes, then answers with a `return` frame
/// keyed by the same call id. The frame is the whole of `Job.wait()`: the model
/// waits in the cell and there is no poll loop in Python.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaitEvent {
    /// The call whose job the cell is waiting for.
    pub call: CallId,
}

impl CallEvent {
    /// Check the frame against the shape the protocol documents.
    ///
    /// The arguments are an object and nothing else: a capability takes keyword
    /// arguments, and an argument list that is not a mapping has no name to
    /// validate a parameter against.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Invalid`] when `arguments` is not one JSON
    /// object, or `capability` is not a lowercase `namespace.member` of at most
    /// 128 characters.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if !self.arguments.is_object() {
            return Err(ProtocolError::Invalid {
                field: "arguments",
                reason: "a capability's arguments are one JSON object".to_owned(),
            });
        }
        check_capability_name(&self.capability)
    }
}

impl ReturnRequest {
    /// Check the frame against the shape the protocol documents.
    ///
    /// The same discipline as [`Done::validate`]: the status and the payload must
    /// agree, and every string is bounded, because a frame the host cannot encode
    /// is a frame the decoder refuses.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Shape`] when `status`, `result` and `error`
    /// contradict each other, [`ProtocolError::ResultTooLarge`] when the result
    /// is past [`RESULT_INLINE_CAP_CHARS`], and every refusal
    /// [`CapabilityErrorObject::validate`] makes about a carried error.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match (self.status, &self.result, &self.error) {
            (CallStatus::Ok, None, _) => {
                return Err(ProtocolError::Shape {
                    frame: "return",
                    detail: "status `ok` with no `result`".to_owned(),
                });
            }
            (CallStatus::Ok, Some(_), Some(_)) => {
                return Err(ProtocolError::Shape {
                    frame: "return",
                    detail: "status `ok` with an `error`".to_owned(),
                });
            }
            (CallStatus::Error, Some(_), _) => {
                return Err(ProtocolError::Shape {
                    frame: "return",
                    detail: "status `error` with a `result`".to_owned(),
                });
            }
            (CallStatus::Error, None, None) => {
                return Err(ProtocolError::Shape {
                    frame: "return",
                    detail: "status `error` with no `error`".to_owned(),
                });
            }
            _ => {}
        }
        if let Some(result) = &self.result {
            let chars = json_chars("return", "result", result)?;
            if chars > RESULT_INLINE_CAP_CHARS {
                return Err(ProtocolError::ResultTooLarge {
                    chars,
                    cap: RESULT_INLINE_CAP_CHARS,
                });
            }
        }
        if let Some(error) = &self.error {
            error.validate()?;
        }
        Ok(())
    }
}

impl CapabilityErrorObject {
    /// Check the envelope against `docs/errors.md`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Invalid`] when the code is not
    /// `namespace.reason`, the message is empty, the details are not one JSON
    /// object, or the correlation id is empty, and
    /// [`ProtocolError::TextTooLong`] when the message, the encoded details or
    /// the correlation id is past its cap.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        check_error_code(&self.code)?;
        if self.message.is_empty() {
            return Err(ProtocolError::Invalid {
                field: "error.message",
                reason: "a refusal carries one sentence".to_owned(),
            });
        }
        check_text_cap("error.message", &self.message)?;
        if !self.details.is_object() {
            return Err(ProtocolError::Invalid {
                field: "error.details",
                reason: "`details` is structured: one JSON object".to_owned(),
            });
        }
        let chars = json_chars("return", "details", &self.details)?;
        if chars > RESULT_INLINE_CAP_CHARS {
            return Err(ProtocolError::TextTooLong {
                field: "error.details",
                chars,
                cap: RESULT_INLINE_CAP_CHARS,
            });
        }
        if self.correlation_id.is_empty() {
            return Err(ProtocolError::Invalid {
                field: "error.correlation_id",
                reason: "a refusal names the call it answers".to_owned(),
            });
        }
        check_text_cap("error.correlation_id", &self.correlation_id)?;
        Ok(())
    }
}

/// The characters a JSON value occupies once encoded.
fn json_chars(
    frame: &'static str,
    field: &'static str,
    value: &serde_json::Value,
) -> Result<usize, ProtocolError> {
    serde_json::to_string(value)
        .map(|text| text.chars().count())
        .map_err(|error| ProtocolError::Shape {
            frame,
            detail: format!("`{field}` is not encodable: {error}"),
        })
}

/// A capability name is `namespace.member`, lowercase, one dot.
fn check_capability_name(name: &str) -> Result<(), ProtocolError> {
    let refused = |reason: &str| {
        Err(ProtocolError::Invalid {
            field: "capability",
            reason: reason.to_owned(),
        })
    };
    if name.is_empty() || name.chars().count() > 128 {
        return refused("must be 1 to 128 characters");
    }
    let mut parts = name.split('.');
    let (Some(namespace), Some(member), None) = (parts.next(), parts.next(), parts.next()) else {
        return refused("must be `namespace.member`");
    };
    for part in [namespace, member] {
        if part.is_empty()
            || !part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return refused("each half must be lowercase ASCII letters, digits or `_`");
        }
    }
    Ok(())
}

/// An error code is `namespace.reason`, the shape `docs/errors.md` uses.
fn check_error_code(code: &str) -> Result<(), ProtocolError> {
    let refused = |reason: &str| {
        Err(ProtocolError::Invalid {
            field: "error.code",
            reason: reason.to_owned(),
        })
    };
    if code.is_empty() || code.chars().count() > 64 {
        return refused("must be 1 to 64 characters");
    }
    let parts: Vec<&str> = code.split('.').collect();
    if parts.len() < 2 {
        return refused("must be `namespace.reason`");
    }
    for part in parts {
        let mut chars = part.chars();
        let starts_with_letter = chars.next().is_some_and(|c| c.is_ascii_lowercase());
        if !starts_with_letter
            || !part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return refused("each part must start with a lowercase letter");
        }
    }
    Ok(())
}

impl Request {
    /// The frame name, for a log line and for a test that names a frame.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Execute(_) => "execute",
            Self::Interrupt(_) => "interrupt",
            Self::Return(_) => "return",
            Self::Snapshot(_) => "snapshot",
            Self::Restore(_) => "restore",
            Self::Shutdown(_) => "shutdown",
        }
    }
}

// ------------------------------------------------------------------ events

/// One event the runtime sends to the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The first frame: what the runtime is.
    Ready(Ready),
    /// The cell wrote to stderr.
    Stderr(StderrEvent),
    /// The cell emitted a typed display fact.
    Display(DisplayEvent),
    /// The cell asked for a native capability and is blocked on the answer.
    Call(CallEvent),
    /// The cell stopped waiting for a capability call.
    Abandon(AbandonEvent),
    /// The cell is waiting for a deferred call's outcome.
    Wait(WaitEvent),
    /// The runtime could not read a request and repaired it.
    ProtocolError(ProtocolErrorEvent),
    /// One request settled.
    Done(Done),
    /// A namespace was written.
    Snapshot(NamespaceReport),
    /// A namespace was read back.
    Restored(NamespaceReport),
    /// The runtime is leaving, after a shutdown drain.
    Exit(ExitEvent),
}

/// `ready`: the first frame, before any request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    /// The wire version, which must equal [`KERNEL_PROTOCOL`]. The host applies
    /// [`crate::replen_core::Version::check_peer`], so a readable but older minor is
    /// refused at the handshake: both halves write, and a frame refuses a field
    /// it does not list.
    pub protocol: Version,
    /// The runtime package's version, for the log.
    pub runtime: String,
    /// The interpreter's version string, for the log.
    pub python: String,
}

/// `stderr`: the cell wrote to stderr.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StderrEvent {
    /// The request the text belongs to.
    pub id: CellId,
    /// The text, truncated to [`TEXT_CAP_CHARS`].
    pub text: String,
    /// Whether the text was truncated, so the host can say so rather than
    /// letting a clipped line read as a complete one.
    pub truncated: bool,
}

/// `display`: the cell emitted a typed display fact.
///
/// The frame a cell writes when it has something to show rather than something
/// to say (`ADR-0009`). It carries a **fact**, never a drawing: `{kind: "diff",
/// path, hunks}`, not `"--- a/x\n+++ b/x"`. Colours, box drawing, width fitting
/// and collapsing belong to the client, because only the client knows the
/// terminal, the theme and the density setting.
///
/// `kind` is an **open** string, and that is deliberate: a newer runtime must
/// not disconnect an older client, so a kind this build has never heard of is
/// carried rather than refused. The *shape* of the kind is closed - one word,
/// lowercase - because a kind is a name the client compares against, and a name
/// with a space in it is a sentence somebody forgot to make a fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayEvent {
    /// The cell that emitted it.
    pub id: CellId,
    /// The display kind, one word from the table `PROTOCOL.md` documents.
    pub kind: String,
    /// The fact's members, as that kind documents them.
    pub data: serde_json::Value,
}

/// `protocol_error`: a request the runtime could not read.
///
/// The runtime repairs a malformed request and keeps serving, so this is a
/// notice rather than a reason to drop the namespace: the alternative is that
/// one bad frame costs a session's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolErrorEvent {
    /// The request id, when the malformed frame carried one.
    #[serde(default)]
    pub id: Option<CellId>,
    /// One sentence naming what was wrong.
    pub message: String,
}

/// `done`: one request settled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Done {
    /// The request the frame settles.
    pub id: CellId,
    /// How it settled.
    pub status: CellStatus,
    /// The cell's result, when it is small enough to travel inline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// The cell's result, when it was too large to travel inline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_artifact: Option<ArtifactClaim>,
    /// What went wrong, when something did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CellError>,
    /// The file fd 1 was redirected onto.
    pub stdout: FileReport,
    /// The file fd 2 was redirected onto.
    pub stderr: FileReport,
    /// What the cell did to the namespace, when the runtime reported it.
    ///
    /// Absent is not empty: a peer that does not report a delta (an older
    /// runtime, or a stub) says nothing about the namespace, and an empty delta
    /// says the cell ran and added no name. The two are different facts and the
    /// kernel keeps them apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<NamespaceDelta>,
    /// How long the cell took, as the runtime measured it.
    pub duration_ms: u64,
}

/// How a request settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellStatus {
    /// The cell ran to completion.
    Ok,
    /// The cell raised.
    Error,
    /// The cell was interrupted.
    Interrupted,
}

impl CellStatus {
    /// The frame spelling, for a message.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Interrupted => "interrupted",
        }
    }
}

/// A file a frame names, with the length the runtime measured.
///
/// The host never trusts the length: it stats the file. The field exists so a
/// frame that names a file it did not write is a refusal rather than a cell
/// whose output is silently empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileReport {
    /// The path, as the runtime spells it.
    pub path: String,
    /// The bytes the runtime wrote there.
    pub bytes: u64,
}

/// A result the runtime wrote to a file instead of into the frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactClaim {
    /// The path the runtime wrote.
    pub path: String,
    /// The bytes it claims to have written.
    pub bytes: u64,
}

/// What went wrong, as a typed frame rather than an error string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellError {
    /// Which kind of failure, from the closed set.
    pub kind: CellErrorKind,
    /// One sentence, the exception's `str` for a raise.
    pub message: String,
    /// The formatted traceback, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traceback: Option<String>,
}

/// The closed set of failure kinds a `done` frame may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellErrorKind {
    /// The cell raised.
    CellError,
    /// The cell outlived its deadline.
    Timeout,
    /// The cell was interrupted.
    Interrupted,
    /// The cell could not be started, or the frame could not be built.
    Protocol,
    /// The runtime failed in a way that is not the cell's fault.
    Internal,
}

impl CellErrorKind {
    /// The frame spelling, for a message.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CellError => "cell_error",
            Self::Timeout => "timeout",
            Self::Interrupted => "interrupted",
            Self::Protocol => "protocol",
            Self::Internal => "internal",
        }
    }
}

/// One name a cell bound, and what it bound the name to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamespaceBinding {
    /// The name, as the cell spelled it.
    pub name: String,
    /// What the binding is.
    pub kind: NamespaceBindingKind,
}

/// What a cell bound a new name to.
///
/// Two kinds and no third: the question a reader acts on is whether the name is
/// something it can call. A class is callable and is [`Function`] here; the
/// report does not claim to say whether the cell defined a function or a class,
/// because the namespace after the cell cannot tell those apart either.
///
/// [`Function`]: NamespaceBindingKind::Function
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NamespaceBindingKind {
    /// A value the cell cannot call.
    Constant,
    /// Something callable: a function, a lambda or a class.
    Function,
}

impl NamespaceBindingKind {
    /// The frame spelling, for a message.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Constant => "constant",
            Self::Function => "function",
        }
    }
}

/// What one cell added to the namespace, and the earlier names it read.
///
/// The report is a vector of facts, never a score: which names are new and what
/// they are, which earlier names the cell loaded, and how many names the caps
/// hid. It carries no value, no `repr` and no source line - the names are the
/// model's own identifiers and a constant can hold a credential, so the frame
/// would otherwise be a durable copy of one.
///
/// The read set is the `Name` loads of the cell's AST, which is observable; it
/// is **not** a call graph, so "the cell read `helper`" is a fact this type
/// states and "the cell called `helper` twice" is one it does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamespaceDelta {
    /// The names that were not bound before the cell, each with its kind.
    pub added: Vec<NamespaceBinding>,
    /// The names bound before the cell that the cell read.
    pub read: Vec<String>,
    /// How many names the report dropped.
    ///
    /// The count is what keeps a bounded report honest: a list at the cap with a
    /// non-zero `hidden` is a list that was cut, and a reader who needs the rest
    /// knows to ask the namespace rather than the frame. A name the frame could
    /// not carry at all - one longer than [`MAX_DELTA_NAME_CHARS`] or not a
    /// Python identifier - is counted here too, so the two ways of not being
    /// listed are one number rather than two.
    pub hidden: u64,
}

impl NamespaceDelta {
    /// Check the delta against the shape the protocol documents.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Invalid`] when a name is empty, longer than the
    /// identifier bound or not an identifier, and [`ProtocolError::Shape`] when
    /// a list is past [`MAX_DELTA_NAMES`] or holds the same name twice.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        for (field, len) in [
            ("namespace.added", self.added.len()),
            ("namespace.read", self.read.len()),
        ] {
            if len > MAX_DELTA_NAMES {
                return Err(ProtocolError::Shape {
                    frame: "done",
                    detail: format!("`{field}` lists {len} names, past the {MAX_DELTA_NAMES} cap"),
                });
            }
        }
        let mut seen = BTreeSet::new();
        for binding in &self.added {
            check_binding_name("namespace.added[].name", &binding.name)?;
            if !seen.insert(binding.name.as_str()) {
                return Err(ProtocolError::Shape {
                    frame: "done",
                    detail: format!("`namespace.added` names `{}` twice", binding.name),
                });
            }
        }
        let mut seen = BTreeSet::new();
        for name in &self.read {
            check_binding_name("namespace.read[]", name)?;
            if !seen.insert(name.as_str()) {
                return Err(ProtocolError::Shape {
                    frame: "done",
                    detail: format!("`namespace.read` names `{name}` twice"),
                });
            }
        }
        Ok(())
    }
}

/// A name in a delta is a Python identifier, bounded, and nothing else.
///
/// The check is not decoration: a name reaches a log, a report and a client, and
/// a "name" holding a space or a newline is a sentence somebody forgot to make a
/// fact. A name that is also a value, a `repr` or a source line is refused by
/// its length and its shape before anything else has to say so.
///
/// The grammar is `CPython`'s, not an approximation of it: [`crate::replen_kernel::xid`] carries
/// the `XID_Start` and `XID_Continue` tables, so `a` followed by a combining
/// mark is accepted - it is a legal Python identifier - and `x²` is refused,
/// because a name Python rejects is not a name. The runtime applies the same two
/// rules before it emits anything (`python/replen_runtime/delta.py`), so a legal
/// cell cannot produce a frame this function refuses.
fn check_binding_name(field: &'static str, name: &str) -> Result<(), ProtocolError> {
    let refused = |reason: &str| {
        Err(ProtocolError::Invalid {
            field,
            reason: reason.to_owned(),
        })
    };
    let length = name.chars().count();
    if length == 0 || length > MAX_DELTA_NAME_CHARS {
        return refused(&format!("must be 1 to {MAX_DELTA_NAME_CHARS} characters"));
    }
    let mut chars = name.chars();
    if !chars.next().is_some_and(xid::is_start) {
        return refused("must start with a letter or `_`: a name is an identifier");
    }
    if !chars.all(xid::is_continue) {
        return refused("must continue as a Python identifier does");
    }
    Ok(())
}

/// `exit`: the runtime is leaving.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitEvent {
    /// How the drain went.
    pub status: ExitStatus,
}

/// How a runtime's exit went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitStatus {
    /// Everything the cell started is gone and the interpreter is leaving.
    Ok,
    /// Something the cell started would not die.
    Error,
}

// ------------------------------------------------------- snapshot and restore

/// What a `snapshot` or `restored` frame says about one namespace.
///
/// One shape for both directions, deliberately: what was written and what came
/// back are the same three facts - which names, from which backend, into which
/// file - and a second shape would be a second place for the two to disagree.
/// The tag says which direction the report describes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamespaceReport {
    /// The request the frame settles.
    pub id: CellId,
    /// Whether the operation finished.
    pub status: NamespaceStatus,
    /// The file it wrote, or read.
    pub path: String,
    /// The file's length in bytes.
    pub bytes: u64,
    /// Which serializer produced the bytes.
    pub backend: SnapshotBackend,
    /// The names that travelled, sorted.
    pub bindings: Vec<String>,
    /// The names that did not, and why.
    pub omitted: Vec<OmittedBinding>,
    /// The bound skill names the process was started with, sorted.
    ///
    /// A snapshot writes them into its header; a restore reports the snapshot's
    /// set. The field is defaulted so a frame from a runtime without skills is
    /// still readable.
    #[serde(default)]
    pub skills: Vec<String>,
    /// On a restore, the snapshot's skills this process was not started with.
    ///
    /// A skill that disappeared between two runs is named here rather than
    /// silently missing from the restored namespace.
    #[serde(default)]
    pub missing_skills: Vec<String>,
    /// The file's identity, as `device:inode`.
    ///
    /// Written from the descriptor the runtime created (a snapshot) or read (a
    /// restore). The host records it and sends it back on the restore; a reply
    /// that carries none on a successful snapshot is a snapshot the host cannot
    /// prove, and it refuses it rather than remembering an unverifiable path.
    /// Absent on an error report, because a failed operation has no file it can
    /// vouch for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// What went wrong, when something did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SnapshotError>,
    /// How long the operation took, as the runtime measured it.
    pub duration_ms: u64,
}

/// Whether a snapshot or a restore finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NamespaceStatus {
    /// The operation finished, whatever it had to leave behind.
    Ok,
    /// The operation could not finish.
    Error,
}

/// Which serializer wrote the snapshot's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotBackend {
    /// `dill`, the pinned dependency: closures and cell-defined functions.
    Dill,
    /// The standard library's `pickle`, when the pin is not installed.
    Pickle,
}

impl SnapshotBackend {
    /// The frame spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dill => "dill",
            Self::Pickle => "pickle",
        }
    }
}

/// One name a snapshot could not capture, or a restore could not install.
///
/// A name is never silently dropped: `R2.2`'s item says a removed module is
/// *named*, and this is where it is named. `reason` is a closed set for the same
/// reason every other kind is - a free-form string here would be an error
/// taxonomy that nobody reviews.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OmittedBinding {
    /// The binding's name in the namespace.
    pub name: String,
    /// Why it is not in the report's `bindings`.
    pub reason: OmissionReason,
}

/// Why one binding did not travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OmissionReason {
    /// The value could not be serialized at all.
    Unpicklable,
    /// Restoring it needs a module this interpreter cannot import.
    ModuleMissing,
    /// It serialized, and reconstructing it still failed.
    LoadFailed,
}

impl OmissionReason {
    /// The frame spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unpicklable => "unpicklable",
            Self::ModuleMissing => "module_missing",
            Self::LoadFailed => "load_failed",
        }
    }
}

/// Why a snapshot or a restore could not finish.
///
/// Distinct from [`OmittedBinding`]: one name that did not travel is a fact the
/// namespace survives, and this is the operation itself failing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotError {
    /// Which kind of failure, from the closed set.
    pub kind: SnapshotErrorKind,
    /// One sentence.
    pub message: String,
}

/// The closed set of ways a snapshot or a restore fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotErrorKind {
    /// The file could not be written.
    Unwritable,
    /// The file could not be read.
    Unreadable,
    /// The file is not a snapshot this runtime reads.
    Format,
    /// The serializer failed for a reason that is not one binding's fault.
    Backend,
    /// The runtime failed in a way that is neither of the above.
    Internal,
}

impl SnapshotErrorKind {
    /// The frame spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unwritable => "unwritable",
            Self::Unreadable => "unreadable",
            Self::Format => "format",
            Self::Backend => "backend",
            Self::Internal => "internal",
        }
    }
}

impl NamespaceReport {
    /// Check the frame against the shape the protocol documents.
    ///
    /// The same discipline as [`Done::validate`]: a status and an error must
    /// agree, and the two name lists are bounded, because the count is what
    /// bounds the frame.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Shape`] when `status` and `error` contradict
    /// each other, when a name list is past [`MAX_REPORTED_BINDINGS`], when
    /// `missing_skills` names a skill outside `skills`, or when a successful
    /// report carries no `path`.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match (self.status, &self.error) {
            (NamespaceStatus::Ok, Some(_)) => {
                return Err(ProtocolError::Shape {
                    frame: "snapshot",
                    detail: "status `ok` with an `error`".to_owned(),
                });
            }
            (NamespaceStatus::Error, None) => {
                return Err(ProtocolError::Shape {
                    frame: "snapshot",
                    detail: "status `error` without an `error`".to_owned(),
                });
            }
            _ => {}
        }
        for (field, len) in [
            ("bindings", self.bindings.len()),
            ("omitted", self.omitted.len()),
            ("skills", self.skills.len()),
            ("missing_skills", self.missing_skills.len()),
        ] {
            if len > MAX_REPORTED_BINDINGS {
                return Err(ProtocolError::Shape {
                    frame: "snapshot",
                    detail: format!(
                        "`{field}` lists {len} names, past the {MAX_REPORTED_BINDINGS} cap"
                    ),
                });
            }
        }
        if !self
            .missing_skills
            .iter()
            .all(|name| self.skills.contains(name))
        {
            return Err(ProtocolError::Shape {
                frame: "snapshot",
                detail: "`missing_skills` names a skill outside `skills`".to_owned(),
            });
        }
        if self.status == NamespaceStatus::Ok && self.path.is_empty() {
            return Err(ProtocolError::Shape {
                frame: "snapshot",
                detail: "status `ok` with no `path`".to_owned(),
            });
        }
        Ok(())
    }
}

impl Event {
    /// The frame name, for a log line and for a test that names a frame.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Ready(_) => "ready",
            Self::Stderr(_) => "stderr",
            Self::Display(_) => "display",
            Self::Call(_) => "call",
            Self::Abandon(_) => "abandon",
            Self::Wait(_) => "wait",
            Self::ProtocolError(_) => "protocol_error",
            Self::Done(_) => "done",
            Self::Snapshot(_) => "snapshot",
            Self::Restored(_) => "restored",
            Self::Exit(_) => "exit",
        }
    }
}

// -------------------------------------------------------------- validation

impl Done {
    /// Check the frame against the shape the protocol documents.
    ///
    /// A `done` frame is where an ad-hoc error string would enter the system,
    /// so the shape is enforced here rather than trusted: the status and the
    /// error must agree, at most one of `result` and `result_artifact` may be
    /// present, and every capped string must be within its cap.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Shape`] when the status and the error
    /// contradict each other or both result fields are present,
    /// [`ProtocolError::ResultTooLarge`] when an inline result is past
    /// [`RESULT_INLINE_CAP_CHARS`], and [`ProtocolError::TextTooLong`] when the
    /// message or the traceback is past [`TEXT_CAP_CHARS`].
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match (self.status, &self.error) {
            (CellStatus::Ok, Some(_)) => {
                return Err(ProtocolError::Shape {
                    frame: "done",
                    detail: "status `ok` with an `error`".to_owned(),
                });
            }
            (CellStatus::Error | CellStatus::Interrupted, None) => {
                return Err(ProtocolError::Shape {
                    frame: "done",
                    detail: format!("status `{}` without an `error`", self.status.as_str()),
                });
            }
            (CellStatus::Interrupted, Some(error)) if error.kind != CellErrorKind::Interrupted => {
                return Err(ProtocolError::Shape {
                    frame: "done",
                    detail: format!(
                        "status `interrupted` with error kind `{}`",
                        error.kind.as_str()
                    ),
                });
            }
            (CellStatus::Error, Some(error)) if error.kind == CellErrorKind::Interrupted => {
                return Err(ProtocolError::Shape {
                    frame: "done",
                    detail: "status `error` with error kind `interrupted`".to_owned(),
                });
            }
            _ => {}
        }
        if self.result.is_some() && self.result_artifact.is_some() {
            return Err(ProtocolError::Shape {
                frame: "done",
                detail: "both `result` and `result_artifact`".to_owned(),
            });
        }
        if let Some(result) = &self.result {
            let chars = result.chars().count();
            if chars > RESULT_INLINE_CAP_CHARS {
                return Err(ProtocolError::ResultTooLarge {
                    chars,
                    cap: RESULT_INLINE_CAP_CHARS,
                });
            }
        }
        if let Some(error) = &self.error {
            check_text_cap("error.message", &error.message)?;
            if let Some(traceback) = &error.traceback {
                check_text_cap("error.traceback", traceback)?;
            }
        }
        if let Some(namespace) = &self.namespace {
            namespace.validate()?;
        }
        Ok(())
    }
}

impl StderrEvent {
    /// Check the text against [`TEXT_CAP_CHARS`].
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::TextTooLong`] when `text` holds more than
    /// [`TEXT_CAP_CHARS`] characters.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        check_text_cap("stderr.text", &self.text)
    }
}

impl DisplayEvent {
    /// Check the fact against the shape `PROTOCOL.md` documents.
    ///
    /// The same discipline as [`StderrEvent::validate`], and the same two
    /// bounds: the kind is a name, so its shape is closed even though its value
    /// is not, and the data is one object within [`MAX_DISPLAY_CHARS`].
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Invalid`] when `kind` is not one lowercase word
    /// or `data` is not one JSON object, and
    /// [`ProtocolError::DisplayTooLarge`] when the encoded data is past
    /// [`MAX_DISPLAY_CHARS`].
    pub fn validate(&self) -> Result<(), ProtocolError> {
        check_display_fact(&self.kind, &self.data)
    }
}

/// The shape every display fact has, whatever its kind.
///
/// One function for two callers - the decoder that reads a `display` frame and
/// [`crate::replen_kernel::display::DisplayFact`], which is what the supervisor hands back -
/// because a fact the host accepted must not be a fact the encoder would refuse.
///
/// `kind` is **open**: a kind this build has never heard of is a kind a newer
/// runtime added, and refusing it would disconnect an older client (`ADR-0009`,
/// point 5). Only the kind's *shape* is closed.
///
/// # Errors
///
/// Returns [`ProtocolError::Invalid`] when `kind` is not one lowercase word or
/// `data` is not one JSON object, and [`ProtocolError::DisplayTooLarge`] when
/// the encoded data is past [`MAX_DISPLAY_CHARS`].
pub fn check_display_fact(kind: &str, data: &serde_json::Value) -> Result<(), ProtocolError> {
    let refused = |field: &'static str, reason: &str| {
        Err(ProtocolError::Invalid {
            field,
            reason: reason.to_owned(),
        })
    };
    if kind.is_empty() || kind.chars().count() > 64 {
        return refused("display.kind", "must be 1 to 64 characters");
    }
    if !kind
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return refused(
            "display.kind",
            "must be lowercase ASCII letters, digits or `_`: a kind is a name, not a sentence",
        );
    }
    if !data.is_object() {
        return refused(
            "display.data",
            "a display fact's data is one JSON object: a client reads it by member name",
        );
    }
    let chars = json_chars("display", "display.data", data)?;
    if chars > MAX_DISPLAY_CHARS {
        return Err(ProtocolError::DisplayTooLarge {
            chars,
            cap: MAX_DISPLAY_CHARS,
        });
    }
    Ok(())
}

fn check_text_cap(field: &'static str, text: &str) -> Result<(), ProtocolError> {
    let chars = text.chars().count();
    if chars > TEXT_CAP_CHARS {
        return Err(ProtocolError::TextTooLong {
            field,
            chars,
            cap: TEXT_CAP_CHARS,
        });
    }
    Ok(())
}

/// Clip a string to `cap` characters, reporting whether it was clipped.
///
/// The one truncation the protocol permits, so a caller cannot invent a second
/// spelling of "this was cut".
#[must_use]
pub fn truncate_chars(text: &str, cap: usize) -> (String, bool) {
    match text.char_indices().nth(cap) {
        Some((at, _)) => (text[..at].to_owned(), true),
        None => (text.to_owned(), false),
    }
}

// ---------------------------------------------------------------- encoding

/// Encode one request as a line, without its terminating newline.
///
/// # Errors
///
/// Returns [`ProtocolError::Shape`] when the request's body cannot be
/// serialized or is not an object, and [`ProtocolError::FrameTooLarge`] when
/// the encoded line is past [`MAX_FRAME_BYTES`].
pub fn encode_request(request: &Request) -> Result<String, ProtocolError> {
    let (kind, body) = match request {
        Request::Execute(request) => ("execute", encode_body(request)?),
        Request::Interrupt(request) => ("interrupt", encode_body(request)?),
        Request::Return(request) => ("return", encode_body(request)?),
        Request::Snapshot(request) => ("snapshot", encode_body(request)?),
        Request::Restore(request) => ("restore", encode_body(request)?),
        Request::Shutdown(request) => ("shutdown", encode_body(request)?),
    };
    encode_tagged("type", kind, body)
}

/// Encode one event as a line, without its terminating newline.
///
/// # Errors
///
/// Returns [`ProtocolError::Shape`] when the event's body cannot be serialized
/// or is not an object, and [`ProtocolError::FrameTooLarge`] when the encoded
/// line is past [`MAX_FRAME_BYTES`].
pub fn encode_event(event: &Event) -> Result<String, ProtocolError> {
    let (kind, body) = match event {
        Event::Ready(event) => ("ready", encode_body(event)?),
        Event::Stderr(event) => ("stderr", encode_body(event)?),
        Event::Display(event) => ("display", encode_body(event)?),
        Event::Call(event) => ("call", encode_body(event)?),
        Event::Abandon(event) => ("abandon", encode_body(event)?),
        Event::Wait(event) => ("wait", encode_body(event)?),
        Event::ProtocolError(event) => ("protocol_error", encode_body(event)?),
        Event::Done(event) => ("done", encode_body(event)?),
        Event::Snapshot(event) => ("snapshot", encode_body(event)?),
        Event::Restored(event) => ("restored", encode_body(event)?),
        Event::Exit(event) => ("exit", encode_body(event)?),
    };
    encode_tagged("event", kind, body)
}

fn encode_body<T: Serialize>(body: &T) -> Result<serde_json::Value, ProtocolError> {
    serde_json::to_value(body).map_err(|error| ProtocolError::Shape {
        frame: "encode",
        detail: error.to_string(),
    })
}

fn encode_tagged(tag: &str, kind: &str, body: serde_json::Value) -> Result<String, ProtocolError> {
    let serde_json::Value::Object(mut object) = body else {
        return Err(ProtocolError::Shape {
            frame: "encode",
            detail: "a frame body must be an object".to_owned(),
        });
    };
    object.insert(tag.to_owned(), serde_json::Value::String(kind.to_owned()));
    let line = serde_json::to_string(&serde_json::Value::Object(object)).map_err(|error| {
        ProtocolError::Shape {
            frame: "encode",
            detail: error.to_string(),
        }
    })?;
    check_frame(&line)?;
    Ok(line)
}

/// Decode one request line.
///
/// # Errors
///
/// Returns [`ProtocolError`] when `line` is not one documented request: not
/// JSON, a missing or unknown `type`, an undocumented field, a body the
/// request's shape refuses, a line past [`MAX_FRAME_BYTES`] or carrying a
/// literal newline, or a `return` whose status and payload disagree.
pub fn decode_request(line: &str) -> Result<Request, ProtocolError> {
    let (kind, body) = split_frame(line, "type")?;
    let request = match kind.as_str() {
        "execute" => Request::Execute(body_of(
            "execute",
            body,
            field_list(REQUEST_FIELDS, "execute"),
        )?),
        "interrupt" => Request::Interrupt(body_of(
            "interrupt",
            body,
            field_list(REQUEST_FIELDS, "interrupt"),
        )?),
        "return" => Request::Return(body_of(
            "return",
            body,
            field_list(REQUEST_FIELDS, "return"),
        )?),
        "snapshot" => Request::Snapshot(body_of(
            "snapshot",
            body,
            field_list(REQUEST_FIELDS, "snapshot"),
        )?),
        "restore" => Request::Restore(body_of(
            "restore",
            body,
            field_list(REQUEST_FIELDS, "restore"),
        )?),
        "shutdown" => Request::Shutdown(body_of(
            "shutdown",
            body,
            field_list(REQUEST_FIELDS, "shutdown"),
        )?),
        other => {
            return Err(ProtocolError::UnknownKind {
                kind: other.to_owned(),
                tag: "type",
            });
        }
    };
    if let Request::Return(response) = &request {
        response.validate()?;
    }
    Ok(request)
}

/// Decode one event line.
///
/// # Errors
///
/// Returns [`ProtocolError`] when `line` is not one documented event: not JSON,
/// a missing or unknown `event`, an undocumented field, a body the event's
/// shape refuses, a line past [`MAX_FRAME_BYTES`] or carrying a literal
/// newline, or a field that fails the validation its frame documents.
pub fn decode_event(line: &str) -> Result<Event, ProtocolError> {
    let (kind, body) = split_frame(line, "event")?;
    let event = match kind.as_str() {
        "ready" => Event::Ready(body_of("ready", body, field_list(EVENT_FIELDS, "ready"))?),
        "stderr" => Event::Stderr(body_of("stderr", body, field_list(EVENT_FIELDS, "stderr"))?),
        "display" => Event::Display(body_of(
            "display",
            body,
            field_list(EVENT_FIELDS, "display"),
        )?),
        "call" => Event::Call(body_of("call", body, field_list(EVENT_FIELDS, "call"))?),
        "abandon" => Event::Abandon(body_of(
            "abandon",
            body,
            field_list(EVENT_FIELDS, "abandon"),
        )?),
        "wait" => Event::Wait(body_of("wait", body, field_list(EVENT_FIELDS, "wait"))?),
        "protocol_error" => Event::ProtocolError(body_of(
            "protocol_error",
            body,
            field_list(EVENT_FIELDS, "protocol_error"),
        )?),
        "done" => Event::Done(body_of("done", body, field_list(EVENT_FIELDS, "done"))?),
        "snapshot" => Event::Snapshot(body_of(
            "snapshot",
            body,
            field_list(EVENT_FIELDS, "snapshot"),
        )?),
        "restored" => Event::Restored(body_of(
            "restored",
            body,
            field_list(EVENT_FIELDS, "restored"),
        )?),
        "exit" => Event::Exit(body_of("exit", body, field_list(EVENT_FIELDS, "exit"))?),
        other => {
            return Err(ProtocolError::UnknownKind {
                kind: other.to_owned(),
                tag: "event",
            });
        }
    };
    match &event {
        Event::Done(done) => done.validate()?,
        Event::Stderr(stderr) => stderr.validate()?,
        Event::Display(display) => display.validate()?,
        Event::Call(call) => call.validate()?,
        Event::Snapshot(report) | Event::Restored(report) => report.validate()?,
        _ => {}
    }
    Ok(event)
}

fn field_list(
    table: &'static [(&'static str, &'static [&'static str])],
    kind: &str,
) -> &'static [&'static str] {
    table
        .iter()
        .find(|(name, _)| *name == kind)
        .map_or(&[], |(_, fields)| *fields)
}

/// Split a line into its kind and its body, leaving the body unvalidated.
fn split_frame(
    line: &str,
    tag: &'static str,
) -> Result<(String, serde_json::Map<String, serde_json::Value>), ProtocolError> {
    check_frame(line)?;
    let value: serde_json::Value =
        serde_json::from_str(line).map_err(|error| ProtocolError::NotJson {
            detail: error.to_string(),
        })?;
    let serde_json::Value::Object(mut object) = value else {
        return Err(ProtocolError::NotJson {
            detail: "a frame must be a JSON object".to_owned(),
        });
    };
    let Some(serde_json::Value::String(kind)) = object.remove(tag) else {
        return Err(ProtocolError::MissingField {
            field: tag,
            frame: tag,
        });
    };
    Ok((kind, object))
}

/// Refuse an undocumented field, then deserialize the body.
fn body_of<T: DeserializeOwned>(
    frame: &'static str,
    body: serde_json::Map<String, serde_json::Value>,
    documented: &'static [&'static str],
) -> Result<T, ProtocolError> {
    for field in body.keys() {
        if !documented.contains(&field.as_str()) {
            return Err(ProtocolError::UnknownField {
                field: field.clone(),
                frame,
            });
        }
    }
    serde_json::from_value(serde_json::Value::Object(body)).map_err(|error| ProtocolError::Body {
        frame,
        detail: error.to_string(),
    })
}

/// Refuse a frame that is not one line of UTF-8 within [`MAX_FRAME_BYTES`].
///
/// # Errors
///
/// Returns [`ProtocolError::FrameTooLarge`] when `line` is longer than
/// [`MAX_FRAME_BYTES`], and [`ProtocolError::EmbeddedNewline`] when it contains
/// a literal newline or carriage return.
pub fn check_frame(line: &str) -> Result<(), ProtocolError> {
    if line.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            bytes: line.len(),
            cap: MAX_FRAME_BYTES,
        });
    }
    if line.contains('\n') || line.contains('\r') {
        return Err(ProtocolError::EmbeddedNewline);
    }
    Ok(())
}

// ----------------------------------------------------------------- refusals

/// Why a frame, or a frame's contents, was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    /// The line is not JSON.
    NotJson {
        /// What the parser said.
        detail: String,
    },
    /// The tag is present but the frame does not fit the shape its tag names.
    Body {
        /// The tag that was read.
        frame: &'static str,
        /// What serde said.
        detail: String,
    },
    /// The tag is absent.
    MissingField {
        /// The field that was expected.
        field: &'static str,
        /// The frame it was expected in.
        frame: &'static str,
    },
    /// The tag names a kind outside the closed set.
    UnknownKind {
        /// The kind that was read.
        kind: String,
        /// The tag it was read from.
        tag: &'static str,
    },
    /// A field the protocol does not document.
    UnknownField {
        /// The field.
        field: String,
        /// The frame it was found in.
        frame: &'static str,
    },
    /// A field that does not hold what the protocol says it holds.
    Invalid {
        /// The field.
        field: &'static str,
        /// Why it was refused.
        reason: String,
    },
    /// A `done` frame whose fields contradict each other.
    Shape {
        /// The frame.
        frame: &'static str,
        /// What contradicts what.
        detail: String,
    },
    /// A frame longer than [`MAX_FRAME_BYTES`].
    FrameTooLarge {
        /// The bytes the frame holds.
        bytes: usize,
        /// The cap.
        cap: usize,
    },
    /// A result that should have become an artifact instead.
    ResultTooLarge {
        /// The characters it holds.
        chars: usize,
        /// The cap.
        cap: usize,
    },
    /// A capped string past its cap.
    TextTooLong {
        /// The field.
        field: &'static str,
        /// The characters it holds.
        chars: usize,
        /// The cap.
        cap: usize,
    },
    /// A display fact past [`MAX_DISPLAY_CHARS`].
    ///
    /// Distinct from [`ProtocolError::TextTooLong`] because the remedy is
    /// different: an oversized display fact is not clipped, it becomes an
    /// artifact the client is told to read.
    DisplayTooLarge {
        /// The characters its `data` holds.
        chars: usize,
        /// The cap.
        cap: usize,
    },
    /// A frame that would break the one-object-per-line rule.
    EmbeddedNewline,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotJson { detail } => write!(f, "not a JSON frame: {detail}"),
            Self::Body { frame, detail } => {
                write!(f, "a `{frame}` frame does not fit its shape: {detail}")
            }
            Self::MissingField { field, frame } => {
                write!(f, "a `{frame}` frame is missing `{field}`")
            }
            Self::UnknownKind { kind, tag } => {
                write!(f, "`{kind}` is not a documented `{tag}`")
            }
            Self::UnknownField { field, frame } => {
                write!(f, "`{field}` is not a documented field of `{frame}`")
            }
            Self::Invalid { field, reason } => write!(f, "`{field}` is refused: {reason}"),
            Self::Shape { frame, detail } => {
                write!(f, "a `{frame}` frame contradicts itself: {detail}")
            }
            Self::FrameTooLarge { bytes, cap } => {
                write!(f, "a frame of {bytes} bytes is past the {cap}-byte cap")
            }
            Self::ResultTooLarge { chars, cap } => write!(
                f,
                "a result of {chars} characters is past the {cap}-character inline cap \
                 and must be an artifact"
            ),
            Self::TextTooLong { field, chars, cap } => {
                write!(f, "`{field}` holds {chars} characters, past the {cap} cap")
            }
            Self::DisplayTooLarge { chars, cap } => write!(
                f,
                "a display fact of {chars} characters is past the {cap}-character cap \
                 and must be an artifact"
            ),
            Self::EmbeddedNewline => f.write_str("a frame must not contain a literal newline"),
        }
    }
}

impl std::error::Error for ProtocolError {}

// ------------------------------------------------------- the documented keys

/// The fields each request frame carries, as `PROTOCOL.md` documents them.
///
/// The conformance suite reads the document and compares it with the encoder's
/// own keys, so a field added here and not there fails a test.
pub const REQUEST_FIELDS: &[(&str, &[&str])] = &[
    ("execute", &["type", "id", "code", "stdout", "stderr"]),
    ("interrupt", &["type", "id"]),
    (
        "return",
        &["type", "call", "status", "result", "error", "duration_ms"],
    ),
    ("snapshot", &["type", "id", "path"]),
    ("restore", &["type", "id", "path", "identity"]),
    ("shutdown", &["type", "id"]),
];

/// The fields each event frame carries, as `PROTOCOL.md` documents them.
pub const EVENT_FIELDS: &[(&str, &[&str])] = &[
    ("ready", &["event", "protocol", "runtime", "python"]),
    ("stderr", &["event", "id", "text", "truncated"]),
    ("display", &["event", "id", "kind", "data"]),
    (
        "call",
        &[
            "event",
            "id",
            "call",
            "capability",
            "arguments",
            "background",
        ],
    ),
    ("abandon", &["event", "call"]),
    ("wait", &["event", "call"]),
    ("protocol_error", &["event", "id", "message"]),
    (
        "done",
        &[
            "event",
            "id",
            "status",
            "result",
            "result_artifact",
            "error",
            "stdout",
            "stderr",
            "namespace",
            "duration_ms",
        ],
    ),
    ("exit", &["event", "status"]),
    ("snapshot", NAMESPACE_REPORT_FIELDS),
    ("restored", NAMESPACE_REPORT_FIELDS),
];

/// The fields a `snapshot` and a `restored` report share.
///
/// One list, two frames: `PROTOCOL.md` documents both tables with these fields
/// and the conformance suite compares each against this one.
const NAMESPACE_REPORT_FIELDS: &[&str] = &[
    "event",
    "id",
    "status",
    "path",
    "bytes",
    "backend",
    "bindings",
    "omitted",
    "skills",
    "missing_skills",
    "identity",
    "error",
    "duration_ms",
];

/// The fields a nested object in a frame carries.
pub const NESTED_FIELDS: &[(&str, &[&str])] = &[
    ("file_report", &["path", "bytes"]),
    ("artifact_claim", &["path", "bytes"]),
    ("cell_error", &["kind", "message", "traceback"]),
    (
        "capability_error",
        &["code", "message", "details", "retryable", "correlation_id"],
    ),
    ("omitted_binding", &["name", "reason"]),
    ("namespace_binding", &["name", "kind"]),
    ("snapshot_error", &["kind", "message"]),
];

/// The keys of a JSON object, sorted, for a set comparison in a test.
#[must_use]
pub fn keys_of(value: &serde_json::Value) -> BTreeSet<String> {
    match value {
        serde_json::Value::Object(object) => object.keys().cloned().collect(),
        _ => BTreeSet::new(),
    }
}

#[cfg(test)]
mod tests {
    //! The namespace delta, held to its own shape.
    //!
    //! The frame-level conformance suite lives in `tests/protocol_conformance.rs`
    //! and reads `PROTOCOL.md`'s tables; these are the checks that belong to the
    //! type itself - what a delta may carry, and what it may not.

    use super::{
        CellStatus, Done, Event, FileReport, MAX_DELTA_NAME_CHARS, MAX_DELTA_NAMES,
        NamespaceBinding, NamespaceBindingKind, NamespaceDelta, ProtocolError,
    };
    use crate::replen_kernel::protocol::{CellId, decode_event, encode_event};

    /// The house shape for a test that can fail on a refusal it did not expect.
    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// A `done` frame carrying `delta`, with the least else the shape needs.
    fn done_with(delta: NamespaceDelta) -> Result<Done, ProtocolError> {
        Ok(Done {
            id: CellId::new("cell-1")?,
            status: CellStatus::Ok,
            result: None,
            result_artifact: None,
            error: None,
            stdout: FileReport {
                path: "/out/1/stdout.txt".to_owned(),
                bytes: 0,
            },
            stderr: FileReport {
                path: "/out/1/stderr.txt".to_owned(),
                bytes: 0,
            },
            namespace: Some(delta),
            duration_ms: 1,
        })
    }

    fn binding(name: &str, kind: NamespaceBindingKind) -> NamespaceBinding {
        NamespaceBinding {
            name: name.to_owned(),
            kind,
        }
    }

    fn delta() -> NamespaceDelta {
        NamespaceDelta {
            added: vec![
                binding("LIMIT", NamespaceBindingKind::Constant),
                binding("double", NamespaceBindingKind::Function),
            ],
            read: vec!["helper".to_owned()],
            hidden: 3,
        }
    }

    #[test]
    fn namespace_delta_round_trips_through_a_done_frame() -> Fallible {
        let frame = done_with(delta())?;
        let line = encode_event(&Event::Done(frame.clone()))?;
        assert_eq!(
            decode_event(&line)?,
            Event::Done(frame),
            "the frame is {line}"
        );
        // The kinds are names on the wire, not discriminants a reader guesses.
        assert!(line.contains(r#""kind":"constant""#), "{line}");
        assert!(line.contains(r#""kind":"function""#), "{line}");
        assert!(line.contains(r#""hidden":3"#), "{line}");
        Ok(())
    }

    #[test]
    fn namespace_delta_absent_is_not_an_empty_one() -> Fallible {
        // A peer that says nothing and a cell that added nothing are different
        // facts, and the frame keeps them apart: one has no field, the other has
        // three empty members.
        let mut frame = done_with(delta())?;
        frame.namespace = None;
        let line = encode_event(&Event::Done(frame))?;
        assert!(
            !line.contains("namespace"),
            "an absent delta is not written"
        );
        let Event::Done(decoded) = decode_event(&line)? else {
            return Err("a done frame decodes to one".into());
        };
        assert_eq!(decoded.namespace, None);

        let empty = done_with(NamespaceDelta {
            added: Vec::new(),
            read: Vec::new(),
            hidden: 0,
        })?;
        let line = encode_event(&Event::Done(empty))?;
        let value: serde_json::Value = serde_json::from_str(&line)?;
        assert_eq!(value["namespace"]["added"], serde_json::json!([]));
        assert_eq!(value["namespace"]["read"], serde_json::json!([]));
        assert_eq!(value["namespace"]["hidden"], serde_json::json!(0));
        Ok(())
    }

    #[test]
    fn namespace_delta_refuses_more_names_than_the_cap() {
        let over = NamespaceDelta {
            added: (0..=MAX_DELTA_NAMES)
                .map(|index| binding(&format!("name_{index}"), NamespaceBindingKind::Constant))
                .collect(),
            read: Vec::new(),
            hidden: 0,
        };
        assert!(
            matches!(
                over.validate(),
                Err(ProtocolError::Shape { frame: "done", .. })
            ),
            "a list past the cap must be refused: {:?}",
            over.validate()
        );
        let at_cap = NamespaceDelta {
            added: over.added.iter().take(MAX_DELTA_NAMES).cloned().collect(),
            ..over
        };
        assert!(at_cap.validate().is_ok(), "the cap itself is allowed");
    }

    #[test]
    fn namespace_delta_refuses_a_name_that_is_not_an_identifier() -> Fallible {
        for refused in [
            "",
            "has space",
            "1leading",
            "with-dash",
            "new\nline",
            // Python rejects this one: `x²` is not an identifier, because a
            // superscript two is not `XID_Continue`. `char::is_alphanumeric`
            // accepts it, which is the approximation this rule replaced.
            "x\u{b2}",
        ] {
            let frame = done_with(NamespaceDelta {
                added: vec![binding(refused, NamespaceBindingKind::Constant)],
                read: Vec::new(),
                hidden: 0,
            })?;
            assert!(
                matches!(
                    frame.validate(),
                    Err(ProtocolError::Invalid {
                        field: "namespace.added[].name",
                        ..
                    })
                ),
                "`{refused}` must be refused: {:?}",
                frame.validate()
            );
        }
        // A name that is a source line is refused by the same rule, which is the
        // one a value or a repr would have to pass to reach the frame.
        let frame = done_with(NamespaceDelta {
            added: Vec::new(),
            read: vec!["x = 'sk-live-0123456789abcdef'".to_owned()],
            hidden: 0,
        })?;
        assert!(matches!(
            frame.validate(),
            Err(ProtocolError::Invalid {
                field: "namespace.read[]",
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn namespace_delta_carries_the_names_a_python_cell_can_bind() -> Fallible {
        // Two names a legal cell produces and the old approximation refused:
        // a combining mark is `XID_Continue` (`'a\\u{335}'.isidentifier()` is
        // true) and a 256-character name is at the bound rather than past it.
        let long = "n".repeat(MAX_DELTA_NAME_CHARS);
        let mark = "a\u{335}";
        let frame = done_with(NamespaceDelta {
            added: vec![
                binding(&long, NamespaceBindingKind::Constant),
                binding(mark, NamespaceBindingKind::Constant),
            ],
            read: Vec::new(),
            hidden: 0,
        })?;
        assert!(frame.validate().is_ok(), "{:?}", frame.validate());
        // And one character past the bound is still refused, so the bound is a
        // bound and not a suggestion.
        let too_long = "n".repeat(MAX_DELTA_NAME_CHARS + 1);
        let frame = done_with(NamespaceDelta {
            added: vec![binding(&too_long, NamespaceBindingKind::Constant)],
            read: Vec::new(),
            hidden: 0,
        })?;
        assert!(
            matches!(
                frame.validate(),
                Err(ProtocolError::Invalid {
                    field: "namespace.added[].name",
                    ..
                })
            ),
            "a name past the bound must be refused: {:?}",
            frame.validate()
        );
        Ok(())
    }

    #[test]
    fn namespace_delta_refuses_the_same_name_twice() -> Fallible {
        // One entry per name is what makes "a name rebound in the cell is one
        // entry" a checked claim rather than a convention.
        let frame = done_with(NamespaceDelta {
            added: vec![
                binding("value", NamespaceBindingKind::Constant),
                binding("value", NamespaceBindingKind::Function),
            ],
            read: Vec::new(),
            hidden: 0,
        })?;
        assert!(
            matches!(
                frame.validate(),
                Err(ProtocolError::Shape { frame: "done", .. })
            ),
            "a duplicate name must be refused: {:?}",
            frame.validate()
        );
        Ok(())
    }

    #[test]
    fn namespace_delta_carries_no_member_for_a_value() -> Fallible {
        // The shape is the guarantee: there is nowhere in a `NamespaceBinding`
        // to put a value, a repr or a source line, so a frame cannot carry one.
        let frame = done_with(delta())?;
        let line = encode_event(&Event::Done(frame))?;
        let value: serde_json::Value = serde_json::from_str(&line)?;
        let namespace = &value["namespace"];
        assert_eq!(
            super::keys_of(namespace),
            ["added", "hidden", "read"]
                .iter()
                .map(|key| (*key).to_owned())
                .collect()
        );
        let entries = namespace["added"].as_array().ok_or("`added` is a list")?;
        for entry in entries {
            assert_eq!(
                super::keys_of(entry),
                ["kind", "name"]
                    .iter()
                    .map(|key| (*key).to_owned())
                    .collect()
            );
        }
        Ok(())
    }
}
