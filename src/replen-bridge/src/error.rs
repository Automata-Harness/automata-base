//! The refusal a capability crosses the boundary as, and the codes it may use.
//!
//! `docs/errors.md` is the contract. The closed set, the classes and the catalogue
//! live in `replen-errors`, which owns the taxonomy; this module is the projection a
//! capability call crosses with. Three rules from the document are structural
//! here rather than remembered.
//!
//! - **The set is closed, and it is not this crate's.** [`ErrorCode`] is
//!   `crate::replen_errors::ErrorCode`, re-exported rather than restated: a second enum here
//!   would be a second set, and a code the bridge could emit that the taxonomy did
//!   not know is exactly the drift `docs/errors.md` forbids. A test reads the
//!   document and compares every variant's spelling and class with it, and a test
//!   in `replen-errors` does the same for the whole set.
//! - **`retryable` is derived, never set.** [`ErrorEnvelope`] has no `retryable`
//!   field and no `class` field: the code is the only source, and
//!   [`ErrorEnvelope::to_object`] reads it. A refusal that could set the flag by
//!   hand would be a refusal that can lie about whether a retry is worth the
//!   budget.
//! - **The model sees the code and one sentence.** The message is built here,
//!   ASCII, and the detail that does not fit a sentence goes into `details`, which
//!   is structured and is what the model branches on after the code.
//!
//! # The envelope is a projection
//!
//! `crate::replen_errors::ErrorReport` is the whole record: thirteen fields, including the
//! hint, the next actions and the artifact. [`ErrorEnvelope`] is the five-field
//! projection the protocol carries - `code`, `message`, `details`, `retryable`,
//! `correlation_id` - because the kernel's [`CapabilityErrorObject`] is that shape
//! and a cell reads `error.code` and `error.details`. The narrowing loses nothing
//! the model needs: the class, the hint and the next actions are all functions of
//! the code, so a surface that has the code can recover them from the catalogue.

use core::fmt;

use crate::replen_kernel::capability::InvokeError;
use crate::replen_kernel::protocol::CapabilityErrorObject;
use serde_json::{Value, json};

pub use crate::replen_errors::{ErrorClass, ErrorCode};

/// One refusal, as the protocol carries it.
///
/// There is no `class` field and no `retryable` field: both are
/// [`ErrorCode`]'s at the moment the frame is built, so the flag and the class
/// cannot disagree. The code is the enum and not a string, so an envelope cannot
/// be built around a spelling the taxonomy does not know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorEnvelope {
    /// The stable code, `namespace.reason`, from `docs/errors.md`.
    pub code: ErrorCode,
    /// One sentence: what failed, why, what to do next.
    pub message: String,
    /// Structured detail. Never a secret, never a path the caller may not read.
    pub details: Value,
    /// The `call` this refusal answers, written from the call event rather
    /// than from a handler.
    pub correlation_id: String,
}

impl ErrorEnvelope {
    /// Build an envelope for one of the codes in the closed set.
    ///
    /// This is the only constructor, and it takes the enum: a refusal cannot carry
    /// a code that is not a row of `docs/errors.md`, and it cannot state a class
    /// that disagrees with the row it carries.
    #[must_use]
    pub fn new(
        code: ErrorCode,
        message: impl Into<String>,
        details: Value,
        correlation_id: impl Into<String>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            details,
            correlation_id: correlation_id.into(),
        }
    }

    /// The class `docs/errors.md` gives the code, which decides `retryable`.
    #[must_use]
    pub const fn class(&self) -> ErrorClass {
        self.code.class()
    }

    /// Whether the same call may succeed later, from the code's class.
    #[must_use]
    pub const fn retryable(&self) -> bool {
        self.code.retryable()
    }

    /// The frame shape the protocol carries.
    #[must_use]
    pub fn to_object(&self) -> CapabilityErrorObject {
        CapabilityErrorObject {
            code: self.code.as_str().to_owned(),
            message: self.message.clone(),
            details: self.details.clone(),
            retryable: self.retryable(),
            correlation_id: self.correlation_id.clone(),
        }
    }

    /// Rebuild an envelope from the frame shape, when a job stored one.
    ///
    /// The stored object crossed the same projection [`ErrorEnvelope::to_object`]
    /// wrote, so the round trip is exact for a code in the closed set. A spelling
    /// outside it is [`ErrorCode::InternalUnexpected`], which is the document's
    /// rule for a code the taxonomy does not know.
    #[must_use]
    pub fn from_object(object: CapabilityErrorObject) -> Self {
        Self {
            code: ErrorCode::parse(&object.code).unwrap_or(ErrorCode::InternalUnexpected),
            message: object.message,
            details: object.details,
            correlation_id: object.correlation_id,
        }
    }

    /// The envelope a failed invocation becomes.
    ///
    /// `handler` is the envelope the handler itself produced, when there was
    /// one: `CapabilityRegistry::invoke` reports a failure as a sentence,
    /// because the registry is about bytes and not about codes, so the bridge
    /// keeps the typed envelope beside the closure and restores it here. That is
    /// the difference between a refusal that arrives with `permission.denied`
    /// and one that arrives as the word "denied".
    ///
    /// The correlation id is the invoke's, never the handler's. A handler is
    /// given the cell and the deadline and cannot see the call id, so the
    /// envelope it built may carry an empty or a stale one; overwriting it with
    /// `correlation_id` is what makes every route - the cell and the MCP
    /// adapter - name the call it is answering.
    #[must_use]
    pub fn from_invoke(correlation_id: &str, error: &InvokeError, handler: Option<Self>) -> Self {
        if let Some(mut envelope) = handler {
            correlation_id.clone_into(&mut envelope.correlation_id);
            return envelope;
        }
        match error {
            InvokeError::Unknown { name } => Self::new(
                ErrorCode::ToolUnknown,
                format!("`{name}` is not a capability this host declares"),
                json!({"capability": name}),
                correlation_id,
            ),
            InvokeError::Failed { name, message } => Self::new(
                ErrorCode::ToolFailed,
                format!("`{name}` failed: {message}"),
                json!({"capability": name}),
                correlation_id,
            ),
            InvokeError::NotDeterministic {
                name,
                first,
                second,
            } => Self::new(
                ErrorCode::InternalUnexpected,
                format!(
                    "`{name}` declared itself deterministic and returned two different results \
                     for one set of arguments; it is refused for the rest of this kernel"
                ),
                json!({"capability": name, "first": first, "second": second}),
                correlation_id,
            ),
            InvokeError::Poisoned { name } => Self::new(
                ErrorCode::InternalUnexpected,
                format!("`{name}` is refused: it broke its determinism declaration earlier"),
                json!({"capability": name}),
                correlation_id,
            ),
            InvokeError::Encoding { name, detail } => Self::new(
                ErrorCode::InternalUnexpected,
                format!("`{name}` could not encode an argument or a result: {detail}"),
                json!({"capability": name, "detail": detail}),
                correlation_id,
            ),
            InvokeError::NotDeferrable { name, deferral } => Self::new(
                ErrorCode::ToolInvalidArgument,
                format!(
                    "`{name}` declared `{}` deferral, so this call cannot be answered that way",
                    deferral.as_str()
                ),
                json!({"capability": name, "deferral": deferral.as_str()}),
                correlation_id,
            ),
        }
    }
}

impl fmt::Display for ErrorEnvelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for ErrorEnvelope {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_comes_from_the_class_and_not_from_the_caller() {
        let terminal = ErrorEnvelope::new(
            ErrorCode::ToolUnknown,
            "no such capability",
            json!({}),
            "call-1",
        );
        assert!(!terminal.retryable());
        let retryable = ErrorEnvelope::new(
            ErrorCode::KernelTimeout,
            "the cell outlived its deadline",
            json!({}),
            "call-2",
        );
        assert!(retryable.retryable());
        assert_eq!(retryable.class(), ErrorClass::Retryable);
        assert!(retryable.to_object().retryable);
        assert!(!terminal.to_object().retryable);
    }

    #[test]
    fn a_handler_envelope_is_not_replaced_by_the_registrys_sentence() {
        let handler = ErrorEnvelope::new(
            ErrorCode::PermissionDenied,
            "write to /etc/hosts denied",
            json!({"action": "fs.write"}),
            "call-1",
        );
        let restored = ErrorEnvelope::from_invoke(
            "call-1",
            &InvokeError::Failed {
                name: "fs.write".to_owned(),
                message: "write to /etc/hosts denied".to_owned(),
            },
            Some(handler.clone()),
        );
        assert_eq!(restored, handler);
    }

    #[test]
    fn a_handler_supplied_id_is_overwritten_by_the_invoke() {
        // A handler that builds its own envelope can put any id in it. The
        // refusal must name the call the bridge is answering, so the invoke's
        // id wins and the handler's cannot.
        let handler = ErrorEnvelope::new(
            ErrorCode::PermissionDenied,
            "write to /etc/hosts denied",
            json!({"action": "fs.write"}),
            "call-stale",
        );
        let restored = ErrorEnvelope::from_invoke(
            "call-7",
            &InvokeError::Failed {
                name: "fs.write".to_owned(),
                message: "write to /etc/hosts denied".to_owned(),
            },
            Some(handler),
        );
        assert_eq!(restored.correlation_id, "call-7");
        // The rest of the handler's envelope survives: the bridge corrects one
        // field, it does not rebuild the refusal.
        assert_eq!(restored.code, ErrorCode::PermissionDenied);
        assert_eq!(restored.details["action"], "fs.write");
        assert_eq!(restored.message, "write to /etc/hosts denied");
    }

    #[test]
    fn a_registry_failure_without_an_envelope_is_still_typed() {
        let envelope = ErrorEnvelope::from_invoke(
            "call-3",
            &InvokeError::Failed {
                name: "fs.read".to_owned(),
                message: "no such file".to_owned(),
            },
            None,
        );
        assert_eq!(envelope.code, ErrorCode::ToolFailed);
        assert_eq!(envelope.correlation_id, "call-3");
    }

    #[test]
    fn a_determinism_violation_is_a_harness_bug_and_says_so() {
        let envelope = ErrorEnvelope::from_invoke(
            "call-4",
            &InvokeError::NotDeterministic {
                name: "count.now".to_owned(),
                first: "1".to_owned(),
                second: "2".to_owned(),
            },
            None,
        );
        assert_eq!(envelope.code, ErrorCode::InternalUnexpected);
        assert_eq!(envelope.class(), ErrorClass::NeedsHuman);
        assert!(!envelope.retryable());
        assert!(envelope.message.contains("deterministic"));
    }

    #[test]
    fn a_handler_can_emit_a_code_the_bridge_does_not_raise_itself() {
        // `path.not_found` is a row of `docs/errors.md` that a capability
        // produces, not the bridge: the carrier has to hold it, and its class is
        // the taxonomy's rather than a class the handler states.
        let envelope = ErrorEnvelope::new(
            ErrorCode::PathNotFound,
            "no such file: a.txt",
            json!({"path": "a.txt"}),
            "call-5",
        );
        assert_eq!(envelope.code.as_str(), "path.not_found");
        assert!(!envelope.retryable());
        assert_eq!(envelope.to_object().code, "path.not_found");
    }
}
