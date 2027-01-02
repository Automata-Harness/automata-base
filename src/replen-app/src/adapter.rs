//! The one trait an application is driven through, and the refusal vocabulary.
//!
//! [`Adapter`] is the whole surface: an adapter says what it is (`hello`), what
//! it can reach (`targets`), what one target allows (`describe`), and then
//! answers the five verbs the protocol names. There is no ninth verb and no
//! per-application method, which is the claim this item has to make good: one
//! implementation is a class, two implementations of the same trait are a
//! protocol, and `crates/replen-app/tests/one_protocol.rs` is the second
//! implementation - deliberately trivial, and red if the trait ever grows a
//! desktop-shaped assumption.
//!
//! # Why the trait does not hold the gate
//!
//! A gate is not the adapter's business. [`crate::replen_app::Apps`] asks it before it asks
//! any adapter, so there is exactly one chokepoint and no way for an adapter to
//! be reached around it. An adapter that took a gate could forget to call it;
//! one that cannot take one cannot.
//!
//! # Errors
//!
//! Every verb answers [`AppError`], and [`AppError::refusal`] is the one
//! translation into the protocol's vocabulary. An adapter that invented its own
//! refusal shape would be a second refusal vocabulary, which is the same defect
//! as a second protocol one layer down.

use crate::replen_proto::app::{
    AppAct, AppActed, AppDescribed, AppHello, AppInspect, AppObserve, AppObserved, AppSnapshot,
    AppSnapshotTaken, AppStep, AppStepped, AppTarget, AppTree, AppWaitFor, AppWaited,
};
use crate::replen_proto::{Code, Refusal, Value};

use crate::replen_app::artifact::ArtifactError;

/// One application, driven through the protocol's eight verbs.
///
/// Every method takes the protocol's params type and answers the protocol's
/// result type. That is deliberate: an adapter cannot invent a shape, and a
/// caller cannot depend on one it did not read from `docs/protocol.md`.
pub trait Adapter: Send + Sync {
    /// What this adapter is, and how its targets advance.
    fn hello(&self) -> AppHello;

    /// Every target this adapter can reach right now.
    ///
    /// # Errors
    ///
    /// The adapter's own refusal when the target list cannot be read - a
    /// session bus that is not there is [`AppError::Failed`], not an empty list,
    /// because "no applications" and "no way to ask" are different answers.
    fn targets(&self) -> Result<Vec<AppTarget>, AppError>;

    /// One target's declared vocabulary.
    ///
    /// # Errors
    ///
    /// [`AppError::UnknownTarget`] when the target is not one of
    /// [`Adapter::targets`].
    fn describe(&self, target: &str) -> Result<AppDescribed, AppError>;

    /// One bounded read of a target's tree.
    ///
    /// A target that publishes no tree answers [`AppTree::absent`] with the
    /// reason; it does not answer an empty tree.
    ///
    /// # Errors
    ///
    /// The adapter's own refusal when the read fails.
    fn inspect(&self, params: &AppInspect) -> Result<AppTree, AppError>;

    /// Act once, and report the typed postcondition.
    ///
    /// # Errors
    ///
    /// The adapter's own refusal when the action cannot be delivered.
    fn act(&self, params: &AppAct) -> Result<AppActed, AppError>;

    /// Produce an artifact, or a value.
    ///
    /// # Errors
    ///
    /// [`AppError::Unsupported`] when the target cannot produce the observation
    /// the caller named.
    fn observe(&self, params: &AppObserve) -> Result<AppObserved, AppError>;

    /// Advance a steppable target.
    ///
    /// # Errors
    ///
    /// [`AppError::NotSteppable`] naming the mode the target declared.
    fn step(&self, params: &AppStep) -> Result<AppStepped, AppError>;

    /// Write a replayable artifact of the target's state.
    ///
    /// # Errors
    ///
    /// The adapter's own refusal when the state cannot be serialised.
    fn snapshot(&self, params: &AppSnapshot) -> Result<AppSnapshotTaken, AppError>;

    /// Wait for a predicate, bounded by the caller's deadline.
    ///
    /// This is the only wait in the crate. An adapter with an event source waits
    /// on it; one without refuses rather than polling, because a poll loop is a
    /// `sleep` with extra steps and a `sleep` is not a synchronisation primitive
    /// here.
    ///
    /// # Errors
    ///
    /// The adapter's own refusal when it cannot evaluate the predicate.
    fn wait_for(&self, params: &AppWaitFor) -> Result<AppWaited, AppError>;
}

/// Why an adapter call did not answer.
///
/// The set is closed and each member is a fact a caller branches on. The
/// adapter's own message is [`AppError::Failed`]'s `reason`, and it is carried
/// verbatim: a caller that paraphrased it would be inventing a second sentence
/// about the same failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppError {
    /// The target is not one this daemon can reach.
    UnknownTarget {
        /// The target the caller named.
        target: String,
        /// The targets that do exist, in name order.
        known: Vec<String>,
    },
    /// The broker refused to let this caller drive the target.
    Denied {
        /// The action the broker decided, `app.control`.
        action: String,
        /// The target, as the resource.
        resource: String,
        /// The broker's own sentence: the rule that refused, or the class
        /// default that answered.
        reason: String,
    },
    /// The target declares a closed action set and the action is not in it.
    UndeclaredAction {
        /// The target.
        target: String,
        /// The action the caller named.
        action: String,
        /// The actions the target does declare.
        declared: Vec<String>,
    },
    /// The target cannot be advanced by the caller.
    NotSteppable {
        /// The target.
        target: String,
        /// The mode it declared.
        step_mode: crate::replen_proto::app::StepMode,
    },
    /// The target does not produce the observation or verb the caller named.
    Unsupported {
        /// The target.
        target: String,
        /// The verb or observation.
        verb: String,
        /// What the adapter does declare.
        capabilities: Vec<String>,
    },
    /// The adapter ran and could not answer.
    Failed {
        /// The target.
        target: String,
        /// The adapter's own sentence.
        reason: String,
    },
    /// An argument is missing or malformed.
    InvalidArgument {
        /// The member.
        field: &'static str,
        /// Why it is not acceptable.
        reason: String,
    },
    /// The artifact could not be written.
    Artifact {
        /// Why.
        source: ArtifactError,
    },
}

impl AppError {
    /// The adapter ran and could not answer.
    #[must_use]
    pub fn failed(target: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Failed {
            target: target.into(),
            reason: reason.into(),
        }
    }

    /// A missing or malformed argument.
    #[must_use]
    pub fn invalid(field: &'static str, reason: impl Into<String>) -> Self {
        Self::InvalidArgument {
            field,
            reason: reason.into(),
        }
    }

    /// The protocol refusal this error is, with the detail a caller needs.
    ///
    /// One translation for the whole crate, so an adapter cannot answer with a
    /// code another adapter would spell differently for the same fact. The
    /// message is bounded to [`crate::replen_proto::error::MAX_MESSAGE`] here rather than
    /// at the frame writer, because an adapter's own sentence is the one part of
    /// a refusal whose length this crate does not control.
    #[must_use]
    pub fn refusal(&self) -> Refusal {
        bound(match self {
            Self::UnknownTarget { target, known } => {
                Refusal::invalid_params(format!("`{target}` is not a target this daemon can reach"))
                    .with_details(details(&[
                        ("target", Value::String(target.clone())),
                        ("known", strings(known)),
                    ]))
            }
            Self::Denied {
                action,
                resource,
                reason,
            } => Refusal::permission_denied(action, resource, reason.clone()),
            Self::UndeclaredAction {
                target,
                action,
                declared,
            } => Refusal::invalid_params(format!(
                "`{action}` is not an action `{target}` declares: it offers {}",
                if declared.is_empty() {
                    String::from("none")
                } else {
                    declared.join(", ")
                }
            ))
            .with_details(details(&[
                ("target", Value::String(target.clone())),
                ("action", Value::String(action.clone())),
                ("declared", strings(declared)),
            ])),
            Self::NotSteppable { target, step_mode } => Refusal::unsupported("app.step")
                .with_details(details(&[
                    ("target", Value::String(target.clone())),
                    ("step_mode", Value::String(step_mode.as_str().to_owned())),
                ])),
            Self::Unsupported {
                target,
                verb,
                capabilities,
            } => Refusal::unsupported(verb).with_details(details(&[
                ("target", Value::String(target.clone())),
                ("verb", Value::String(verb.clone())),
                ("capabilities", strings(capabilities)),
            ])),
            Self::Failed { target, reason } => Refusal::new(
                Code::ToolFailed,
                format!("the adapter could not answer for `{target}`: {reason}"),
            )
            .with_details(details(&[
                ("target", Value::String(target.clone())),
                ("reason", Value::String(reason.clone())),
            ])),
            Self::InvalidArgument { field, reason } => {
                Refusal::invalid_params(format!("`{field}`: {reason}"))
                    .with_details(details(&[("field", Value::String((*field).to_owned()))]))
            }
            Self::Artifact { source } => Refusal::new(
                Code::ToolFailed,
                format!("the artifact could not be written: {source}"),
            ),
        })
    }
}

/// Cut a refusal's message to the length `docs/errors.md` allows.
fn bound(mut refusal: Refusal) -> Refusal {
    let limit = crate::replen_proto::error::MAX_MESSAGE;
    if refusal.message.chars().count() <= limit {
        return refusal;
    }
    let mut message: String = refusal.message.chars().take(limit - 3).collect();
    message.push_str("...");
    refusal.message = message;
    refusal
}

impl std::fmt::Display for AppError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.refusal().message)
    }
}

impl std::error::Error for AppError {}

impl From<ArtifactError> for AppError {
    fn from(source: ArtifactError) -> Self {
        Self::Artifact { source }
    }
}

/// One `details` object from a list of members.
fn details(members: &[(&str, Value)]) -> Value {
    let mut map = serde_json::Map::new();
    for (key, value) in members {
        map.insert((*key).to_owned(), value.clone());
    }
    Value::Object(map)
}

/// A list of strings as a JSON array.
fn strings(values: &[String]) -> Value {
    Value::Array(values.iter().cloned().map(Value::String).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_denial_is_the_brokers_sentence_and_names_the_target() {
        let error = AppError::Denied {
            action: String::from("app.control"),
            resource: String::from("desktop-1"),
            reason: String::from("no rule allowed app.control for desktop-1"),
        };
        let refusal = error.refusal();
        assert_eq!(refusal.code, Code::PermissionDenied);
        assert!(refusal.message.contains("desktop-1"), "{}", refusal.message);
        let details = match refusal.details {
            Some(Value::Object(map)) => map,
            other => panic!("expected an object, got {other:?}"),
        };
        assert_eq!(
            details.get("action").and_then(Value::as_str),
            Some("app.control")
        );
        assert_eq!(
            details.get("reason").and_then(Value::as_str),
            Some("no rule allowed app.control for desktop-1")
        );
    }

    #[test]
    fn an_undeclared_action_is_refused_by_name_with_the_declared_set() {
        let error = AppError::UndeclaredAction {
            target: String::from("fixture"),
            action: String::from("detonate"),
            declared: vec![String::from("press")],
        };
        let refusal = error.refusal();
        assert_eq!(refusal.code, Code::InvalidParams);
        assert!(refusal.message.contains("detonate"), "{}", refusal.message);
        assert!(refusal.message.contains("press"), "{}", refusal.message);
    }

    #[test]
    fn a_real_time_target_refuses_step_naming_its_mode() {
        let error = AppError::NotSteppable {
            target: String::from("desktop-1"),
            step_mode: crate::replen_proto::app::StepMode::Realtime,
        };
        let refusal = error.refusal();
        assert_eq!(refusal.code, Code::UnsupportedMethod);
        assert_eq!(
            refusal
                .details
                .as_ref()
                .and_then(|value| value.get("step_mode")),
            Some(&Value::String(String::from("realtime")))
        );
    }

    #[test]
    fn every_error_carries_a_message_inside_the_protocols_bound() {
        // `docs/errors.md` caps a message at 240 characters. A reason an adapter
        // produced can be longer than that, and a refusal that overflows the
        // bound is refused by the frame writer rather than by the reader.
        let long = "x".repeat(400);
        let errors = [
            AppError::failed("fixture", long.clone()),
            AppError::invalid("path", long.clone()),
            AppError::Artifact {
                source: ArtifactError::InvalidName { name: long },
            },
        ];
        for error in errors {
            assert!(
                error.refusal().message.len() <= crate::replen_proto::error::MAX_MESSAGE,
                "{} is over the bound",
                error.refusal().message
            );
        }
    }
}
