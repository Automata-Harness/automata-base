//! Questions, triage and policy auto-answers.
//!
//! # Only three roles may put a question to a person
//!
//! The plan agent asks about a decision that is the user's, the orchestrator
//! decides what becomes a question, and the mentor asks when the person's
//! question is one the evidence cannot answer. An implementer and a reviewer
//! report. This crate makes that structural rather than procedural, the way
//! `replen-roles` made the reviewer's write path absent rather than denied:
//!
//! - [`Question`] has a private field and no public constructor. The only way to
//!   obtain one outside this crate is [`AskAuthority::open`].
//! - [`AskAuthority<A>`] is generic over a marker that implements the sealed
//!   [`Askable`] trait, and the trait is implemented for exactly the three roles
//!   that may ask. `AskAuthority<ImplementerAsker>` is not a type with a
//!   constructor; it is a type that does not satisfy its own bound.
//! - [`Triage::route`] takes an `&AskAuthority`, so the orchestrator's router
//!   cannot be called by anything that does not hold one.
//!
//! ```compile_fail,E0277
//! use replen_base::replen_questions::{AskAuthority, ImplementerAsker};
//!
//! // A worker has no ask authority: the marker does not implement `Askable`,
//! // and the trait is sealed, so no expression anywhere builds this.
//! fn door(authority: AskAuthority<ImplementerAsker>) {}
//! ```
//!
//! A worker is not silenced, it is *routed*: [`WorkerReport`] carries its
//! suggestions and its questions as text, and turning text into a draft -
//! choosing the kind, the options, the recommendation - is the orchestrator's
//! work and its authority's signature.
//!
//! # An unanswered question is durable, visible and blocked
//!
//! A question's life is four facts in [`QuestionEvent`] - asked, answered,
//! cancelled and merged - and the [`Inbox`] is a fold over them. Three
//! consequences, each of which is a test in `tests/`:
//!
//! - **durable**: the facts serialize to one line each, and [`Inbox::replay`]
//!   rebuilds the inbox from those lines. A restart loses nothing, because
//!   nothing lives in a variable that a restart drops.
//! - **visible**: [`Inbox::view`] is what a client draws - blocking first, then
//!   waiting, longest wait first - and [`Surfaces::route`] says every surface a
//!   question appears on. A blocking question reaches the inbox and the editor
//!   client, or the configuration is refused at construction.
//! - **blocked, not slow**: [`Inbox::blocked_runs`] names the runs waiting on an
//!   open blocking question, derived from the facts rather than from a run's own
//!   record. A run that has not noticed it is blocked is still blocked.
//!
//! **Questions do not expire.** [`State`] moves only when a fact moves it, and
//! every closing fact carries a reason. There is no clock in this crate: times
//! are parameters, so a replay at a different wall clock is the same inbox, and
//! an open question stays open until a person answers it or it is cancelled.
//!
//! # Triage is a pure function
//!
//! [`Triage::route`] applies four rules in one order - deduplicate against the
//! open questions, apply the first matching [`Policy`] rule, ask the user when
//! blocking, queue when not - and every route carries its rationale. It reads no
//! clock, holds no map, and consults no model: the same draft against the same
//! inbox and policy routes the same way, on this machine or the next.
//!
//! # One question, every client
//!
//! [`surface`] maps a question onto ACP's `session/request_permission` and
//! `elicitation/create` and maps a reply back onto the *same*
//! [`QuestionEvent::Answered`] an answer at the TUI's inbox produces. The source
//! differs; the fact, the state and the audit line do not.
//!
//! **No agent ever blocks on stdin.** There is nothing here to block on: a
//! question is a fact, an answer is a fact, and the run that waits is blocked
//! because [`Inbox::blocked_runs`] says so, not because a process is parked on a
//! terminal read. A surface that is not attached is a configuration error
//! ([`QuestionError::NoSurface`]), never a silent wait for input that will not
//! come.
//!
//! # The budget top-up
//!
//! [`TopUp`] is the one question whose answer may raise a budget's capacity:
//! `SPEC.md` section 4's rung 5, the human decision that `replen-budget`'s deficit
//! rule leaves as the only way out. It refuses anything that is not an increase,
//! and a pool with no deficit has nothing to top up.
//!
//! # What is not here
//!
//! The store, the daemon and the wire. This crate is the vocabulary, the fold,
//! the router and the surface mapping; appending a fact is `replen-store`'s,
//! exposing an inbox is `replen-proto`'s, and the ACP envelope - `sessionId`, the
//! `toolCall` a permission request names - is the daemon's. A fabricated session
//! id here would be a lie in a protocol another program parses.

#![deny(missing_docs)]

pub mod ask;
pub mod error;
pub mod event;
pub mod inbox;
pub mod report;
pub mod surface;
pub mod topup;
pub mod triage;

pub use ask::{
    AskAuthority, Askable, Choice, ImplementerAsker, PlanAsker, Question, QuestionDraft,
    QuestionId, QuestionKind, QuestionMode, QuestionRecord, RoleMarker,
};
pub use error::QuestionError;
pub use event::{Answer, AnswerSource, DuplicateAsk, QuestionEvent};
pub use inbox::{Inbox, InboxView, Merge, RecordedAnswer, State, Waiting};
pub use report::{Suggestion, WorkerReport};
pub use surface::{AcpRequest, Presence, Surface, Surfaces};
pub use topup::{Pool, TopUp};
pub use triage::{Policy, Route, Rule, Triage, When};

#[cfg(test)]
mod tests {
    use crate::replen_roles::{Role, RoleId};

    use super::{
        AskAuthority, ImplementerAsker, Inbox, PlanAsker, QuestionDraft, QuestionError, QuestionId,
        QuestionKind, RoleMarker, State, Triage,
    };

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn the_wall_and_the_durable_inbox_are_reachable_from_the_public_surface() -> Fallible {
        let implementer = Role::of(RoleId::Implementer)?;
        let refused = AskAuthority::<PlanAsker>::of(&implementer).err();
        assert!(matches!(refused, Some(QuestionError::WrongRole { .. })));
        let plan = Role::of(RoleId::Plan)?;
        let authority = AskAuthority::<PlanAsker>::of(&plan)?;
        let triage = Triage::without_policy();
        let route = triage.route(
            &Inbox::empty(),
            &authority,
            QuestionDraft::blocking(QuestionKind::RiskAcceptance, "accept the risk?")
                .with_choice("accept", "recorded")
                .with_choice("decline", "the run stops")
                .recommending(0),
            1_000,
        )?;
        let inbox = Inbox::replay(route.events())?;
        assert_eq!(inbox.state(QuestionId::first()), Some(State::Open));
        assert_eq!(inbox.blocking().len(), 1);
        Ok(())
    }

    #[test]
    fn the_markers_name_their_roles() {
        assert_eq!(PlanAsker::ROLE, RoleId::Plan);
        assert_eq!(ImplementerAsker::ROLE, RoleId::Implementer);
    }
}
