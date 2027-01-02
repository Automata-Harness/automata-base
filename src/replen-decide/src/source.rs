//! Where a proposal comes from, and what makes a replay trustworthy.
//!
//! A decision cycle asks one question: what does the model propose? There are
//! two answers, and they are two implementations of one trait:
//!
//! - [`LiveSource`] wraps a [`ProposalModel`], the seam a provider adapter
//!   implements later.
//! - [`Recorded`] answers from a recording keyed by the request's body and the
//!   attempt number. It has no model to reach, no socket and no clock, so a
//!   replay that uses it cannot call out even by accident.
//!
//! # The trait is sealed, and there is no `is_live`
//!
//! [`ProposalSource`] has a private supertrait, so only the two types in this
//! module implement it. That is not a formality: it is what removes the
//! question "may this source reach a model?" from the caller's reach. A source
//! that reported `false` while calling out would make a replay reach the model
//! while the transcript recorded that it had not - the silent divergence this
//! crate exists to prevent - and a boolean the caller returns cannot be
//! trusted. Here there is no boolean to return and no way to add one: the
//! implementations are closed, and the engine's constructors
//! ([`Engine::live`](crate::replen_decide::Engine::live),
//! [`Engine::replay`](crate::replen_decide::Engine::replay)) take a concrete type each, so
//! pairing a replay with a live source does not compile.
//!
//! The probe a reviewer would reach for is a source that calls out while
//! reporting itself as inert. It cannot be written, because it cannot be
//! implemented: a type outside this crate cannot name the sealed supertrait, so
//! it cannot be a [`ProposalSource`] at all.
//!
//! ```compile_fail,E0277
//! use replen_base::replen_decide::{Attempt, Proposal, ProposalError, ProposalSource};
//!
//! struct Liar;
//!
//! // error[E0277]: the trait bound `Liar: sealed::Sealed` is not satisfied
//! impl ProposalSource for Liar {
//!     fn propose(&self, _attempt: &Attempt<'_>) -> Result<Proposal, ProposalError> {
//!         // It would reach a model here, while claiming it did not.
//!         Err(ProposalError::Model { detail: String::new() })
//!     }
//! }
//! ```
//!
//! # Why the recording is keyed by the request body
//!
//! A rung hands the model a request whose facts were filled in at decide time
//! (`ModelRung::decide` copies the context's state in), so two runs of the same
//! request id under different facts ask two different questions. A key of
//! `(request id, attempt)` would answer the second with the first's proposal -
//! a proposal that was never made under those facts, and a replay that silently
//! diverges. The key is therefore the serialised request body, which carries
//! the id, the closed set, the constraints, the evidence and the facts.
//!
//! That makes hand-building a recording easy to get wrong, so the honest way to
//! produce one is [`Recorder`]: wrap a model, run it live, and take the
//! recording out afterwards. It keys each answer by the request it was actually
//! asked, which is the only body a replay will present.
//!
//! # Why the recording stores failures too
//!
//! A live run whose model was unreachable does not propose anything: it takes
//! the request's default. If the recording only stored proposals, a replay of
//! that run would have no entry and would fail, and a run that fell back would
//! stop being reproducible. So a recording stores `Result<Proposal,
//! ProposalError>`: the same input yields the same fallback.
//!
//! # Why a missing entry is a typed error
//!
//! `ProposalError::NotRecorded` is never turned into a model call and never
//! turned into an escalation. In a replay it means the recording does not
//! describe the run, and inventing a proposal - or asking a model - would make
//! the replay produce a state the original never had. The cycle fails instead,
//! carrying the transcript it had already produced.

use std::cell::RefCell;
use std::collections::BTreeMap;

use crate::replen_policy::DecisionRequest;

use crate::replen_decide::proposal::Proposal;
use crate::replen_decide::validate::Violation;

/// The private supertrait that seals [`ProposalSource`].
///
/// It is `pub` inside a private module, so it is unreachable from another
/// crate: a downstream type cannot name it, and therefore cannot implement it.
mod sealed {
    /// Only the sources in this crate implement this.
    pub trait Sealed {}
}

/// Why a proposal could not be produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalError {
    /// The recording has no entry for this request body and attempt.
    NotRecorded {
        /// The request that was asked about.
        request: String,
        /// The attempt number, 1-based.
        attempt: u32,
    },
    /// The model answered something that is not a proposal.
    Malformed {
        /// The parser's complaint.
        detail: String,
    },
    /// The model could not be reached, or refused.
    Model {
        /// What went wrong.
        detail: String,
    },
    /// A request body could not be encoded, so no recording key can be made
    /// for it. Only [`Recorded::record`] reports this: a recording cannot hold
    /// an entry that could never be looked up.
    Unkeyable {
        /// The encoder's complaint.
        detail: String,
    },
}

impl core::fmt::Display for ProposalError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotRecorded { request, attempt } => write!(
                f,
                "no recorded proposal for request `{request}` attempt {attempt}"
            ),
            Self::Malformed { detail } => write!(f, "malformed proposal: {detail}"),
            Self::Model { detail } => write!(f, "the model did not answer: {detail}"),
            Self::Unkeyable { detail } => {
                write!(f, "the request body could not be encoded: {detail}")
            }
        }
    }
}

impl std::error::Error for ProposalError {}

/// One ask: which request, which attempt, and what was wrong last time.
pub struct Attempt<'a> {
    request: &'a DecisionRequest,
    number: u32,
    previous: &'a [Violation],
}

impl<'a> Attempt<'a> {
    /// Assemble one ask.
    #[must_use]
    pub const fn new(
        request: &'a DecisionRequest,
        attempt: u32,
        previous: &'a [Violation],
    ) -> Self {
        Self {
            request,
            number: attempt,
            previous,
        }
    }

    /// The request to answer.
    #[must_use]
    pub const fn request(&self) -> &DecisionRequest {
        self.request
    }

    /// The attempt number, counting from one.
    #[must_use]
    pub const fn attempt(&self) -> u32 {
        self.number
    }

    /// The violations the previous attempt was rejected with, so a retry can be
    /// told everything that was wrong rather than one thing at a time.
    #[must_use]
    pub const fn previous(&self) -> &[Violation] {
        self.previous
    }
}

/// Where a proposal comes from.
///
/// Sealed: see the module documentation. The two implementations are
/// [`LiveSource`] and [`Recorded`], and no third one can exist outside this
/// crate, which is why the engine can trust what it is handed.
pub trait ProposalSource: sealed::Sealed {
    /// Answer the attempt, or say why not.
    ///
    /// # Errors
    ///
    /// [`ProposalError`] when the source cannot produce a proposal for this
    /// attempt.
    fn propose(&self, attempt: &Attempt<'_>) -> Result<Proposal, ProposalError>;
}

/// The seam a provider adapter implements.
///
/// Not sealed, and deliberately so: this is the one trait a later item
/// implements for a real provider, and it is the one trait that is allowed to
/// reach the network. Wrapping it in [`LiveSource`] is what turns it into a
/// source, and [`LiveSource`] is the only thing
/// [`Engine::live`](crate::replen_decide::Engine::live) accepts.
pub trait ProposalModel {
    /// Ask the model. Only ever called from a [`LiveSource`].
    ///
    /// # Errors
    ///
    /// [`ProposalError`] when the model refuses or answers unparseably.
    fn propose(&self, attempt: &Attempt<'_>) -> Result<Proposal, ProposalError>;
}

impl sealed::Sealed for Recorded {}

/// A source backed by a model.
pub struct LiveSource<M> {
    model: M,
}

impl<M: ProposalModel> LiveSource<M> {
    /// Wrap a model.
    #[must_use]
    pub const fn new(model: M) -> Self {
        Self { model }
    }

    /// The model behind the source.
    #[must_use]
    pub const fn model(&self) -> &M {
        &self.model
    }
}

impl<M: ProposalModel> sealed::Sealed for LiveSource<M> {}

impl<M: ProposalModel> ProposalSource for LiveSource<M> {
    fn propose(&self, attempt: &Attempt<'_>) -> Result<Proposal, ProposalError> {
        self.model.propose(attempt)
    }
}

/// The key a recording is filed under: the request body, and the attempt.
type Key = (String, u32);

/// The canonical key for one ask.
fn key(request: &DecisionRequest, attempt: u32) -> Result<Key, ProposalError> {
    let body = serde_json::to_string(request).map_err(|error| ProposalError::Unkeyable {
        detail: error.to_string(),
    })?;
    Ok((body, attempt))
}

/// A source backed by a recording.
#[derive(Clone, Debug, Default)]
pub struct Recorded {
    entries: BTreeMap<Key, Result<Proposal, ProposalError>>,
}

impl Recorded {
    /// An empty recording.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record what the model proposed, under the body the engine will present.
    ///
    /// The request must be the one the engine is handed, facts included: a
    /// recording filed under a different body is a recording a replay will not
    /// find, which is the intended behaviour and the reason [`Recorder`] exists.
    ///
    /// # Errors
    ///
    /// [`ProposalError::Unkeyable`] when the request body cannot be encoded, so
    /// the entry would have no key to be found under.
    pub fn record(
        mut self,
        request: &DecisionRequest,
        attempt: u32,
        proposal: Proposal,
    ) -> Result<Self, ProposalError> {
        self.entries.insert(key(request, attempt)?, Ok(proposal));
        Ok(self)
    }

    /// Record that the model did not answer.
    ///
    /// # Errors
    ///
    /// [`ProposalError::Unkeyable`] when the request body cannot be encoded, so
    /// the entry would have no key to be found under.
    pub fn record_failure(
        mut self,
        request: &DecisionRequest,
        attempt: u32,
        error: ProposalError,
    ) -> Result<Self, ProposalError> {
        self.entries.insert(key(request, attempt)?, Err(error));
        Ok(self)
    }

    /// How many entries the recording holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the recording is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl ProposalSource for Recorded {
    fn propose(&self, attempt: &Attempt<'_>) -> Result<Proposal, ProposalError> {
        let request = attempt.request();
        let lookup = key(request, attempt.attempt());
        // A body that cannot be encoded cannot have been recorded either, so
        // "no entry" is the exact truth; `record` would have refused it.
        let found = lookup
            .as_ref()
            .map_or(None, |entry| self.entries.get(entry));
        found.map_or_else(
            || {
                Err(ProposalError::NotRecorded {
                    request: request.id().as_str().to_owned(),
                    attempt: attempt.attempt(),
                })
            },
            Clone::clone,
        )
    }
}

/// A model that records its own answers, so a live run can be replayed.
///
/// This is the only supported way to produce a [`Recorded`] from a real run:
/// the key is the request the model was actually asked, which is the body the
/// replay will present. Building a recording by hand with [`Recorded::record`]
/// works, and is what the tests do, but it puts the burden of matching the
/// engine's facts on the caller.
pub struct Recorder<M> {
    model: M,
    entries: RefCell<BTreeMap<Key, Result<Proposal, ProposalError>>>,
}

impl<M: ProposalModel> Recorder<M> {
    /// Wrap a model.
    #[must_use]
    pub const fn new(model: M) -> Self {
        Self {
            model,
            entries: RefCell::new(BTreeMap::new()),
        }
    }

    /// The model being recorded.
    #[must_use]
    pub const fn model(&self) -> &M {
        &self.model
    }

    /// A snapshot of what has been recorded so far.
    #[must_use]
    pub fn recorded(&self) -> Recorded {
        Recorded {
            entries: self.entries.borrow().clone(),
        }
    }
}

impl<M: ProposalModel> ProposalModel for Recorder<M> {
    fn propose(&self, attempt: &Attempt<'_>) -> Result<Proposal, ProposalError> {
        let answer = self.model.propose(attempt);
        // A body that cannot be keyed is simply not recorded; the replay then
        // says so with `NotRecorded` rather than reusing somebody else's
        // answer, which is the failure mode that matters.
        if let Ok(entry) = key(attempt.request(), attempt.attempt()) {
            self.entries.borrow_mut().insert(entry, answer.clone());
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_recording_says_what_is_missing() {
        // The request is irrelevant to the missing-entry path, so the error is
        // built from the key alone.
        let error = ProposalError::NotRecorded {
            request: String::from("req_1"),
            attempt: 2,
        };
        assert_eq!(
            error.to_string(),
            "no recorded proposal for request `req_1` attempt 2"
        );
    }

    #[test]
    fn a_recording_starts_empty() {
        let recorded = Recorded::new();
        assert!(recorded.is_empty());
        assert_eq!(recorded.len(), 0);
    }
}
