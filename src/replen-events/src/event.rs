//! The event record: the eight facts every row of the log carries.
//!
//! An event is a fact, not a command. It says what happened, in the past
//! tense, and it is never rewritten. The log is the state; everything else in
//! the harness is a projection over it.
//!
//! Two of the eight are supplied by the caller and two are supplied by the
//! store, and the split is deliberate:
//!
//! | Field | Supplied by | Why |
//! |---|---|---|
//! | `seq` | the store | it is the log's own counter, not the caller's |
//! | `ts` | the caller | the store never reads a clock, so replay cannot either |
//! | `actor` | the caller | who acted is knowledge the caller has |
//! | `kind`, `payload` | the caller | the fact itself |
//! | `correlation` | the caller | the command this belongs to |
//! | `causation` | the caller | the event that caused it |
//! | `idempotency_key` | the caller | the retry that must not duplicate |
//!
//! [`EventDraft`] is an event with everything but its position, and that is
//! the type an appender builds. [`Event`] is the same record with the position
//! the store assigned, and that is the type a reader gets back.

use core::fmt;
use core::str::FromStr;

use crate::replen_events::payload::Payload;

/// A 1-based position in the log.
///
/// Positions are dense: the log starts at [`Seq::FIRST`] and every append takes
/// the next one. Zero is not a position, and the type says so.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Seq(u64);

impl Seq {
    /// The first position in a log.
    pub const FIRST: Self = Self(1);

    /// Wrap a raw position.
    ///
    /// # Errors
    ///
    /// Returns [`SeqError::Zero`] when `value` is 0, which is not a position.
    pub const fn new(value: u64) -> Result<Self, SeqError> {
        if value == 0 {
            return Err(SeqError::Zero);
        }
        Ok(Self(value))
    }

    /// The raw position.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The position that follows this one.
    ///
    /// # Errors
    ///
    /// Returns [`SeqError::Exhausted`] when `self` is already the last `u64`.
    pub fn next(self) -> Result<Self, SeqError> {
        self.0.checked_add(1).map(Seq).ok_or(SeqError::Exhausted)
    }
}

impl fmt::Display for Seq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for Seq {
    type Err = SeqError;

    fn from_str(text: &str) -> Result<Self, SeqError> {
        let value = text.parse::<u64>().map_err(|_| SeqError::NotANumber {
            input: text.to_owned(),
        })?;
        Self::new(value)
    }
}

/// Why a value is not a log position.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SeqError {
    /// Zero is not a position; the log starts at one.
    Zero,
    /// The log has run out of positions. Unreachable in practice: a `u64` at
    /// one event per microsecond lasts half a million years.
    Exhausted,
    /// The text is not an unsigned integer.
    NotANumber {
        /// The text that was offered.
        input: String,
    },
}

impl fmt::Display for SeqError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Zero => f.write_str("a log position starts at 1, not 0"),
            Self::Exhausted => f.write_str("the log has no further position"),
            Self::NotANumber { input } => {
                write!(f, "`{input}` is not a log position")
            }
        }
    }
}

impl std::error::Error for SeqError {}

/// Milliseconds since the Unix epoch, as the caller measured them.
///
/// The store never reads a clock. A caller that cannot supply a time cannot
/// append, which is the mechanical reason replay is reproducible: the time is
/// a recorded fact like every other, not something the replay path recomputes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Timestamp(i64);

impl Timestamp {
    /// A timestamp in milliseconds since the Unix epoch.
    #[must_use]
    pub const fn from_millis(millis: i64) -> Self {
        Self(millis)
    }

    /// The milliseconds since the Unix epoch.
    #[must_use]
    pub const fn millis(self) -> i64 {
        self.0
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for Timestamp {
    type Err = TimestampError;

    fn from_str(text: &str) -> Result<Self, TimestampError> {
        text.parse::<i64>()
            .map(Timestamp)
            .map_err(|_| TimestampError {
                input: text.to_owned(),
            })
    }
}

/// Why a value is not a timestamp.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TimestampError {
    /// The text that was offered.
    pub input: String,
}

impl fmt::Display for TimestampError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` is not a timestamp in milliseconds since the epoch",
            self.input
        )
    }
}

impl std::error::Error for TimestampError {}

/// Who acted.
///
/// This is a closed vocabulary: the harness names its own actors, so an
/// unknown one is a refusal rather than something to preserve. An event
/// *kind*, by contrast, may come from an addon, and [`Payload`] keeps the
/// unknown ones. The line between the two is that this crate owns the actor
/// list and does not own the kind list.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Actor {
    /// The human owner.
    User,
    /// The harness itself: a rule, a scheduler, a migration.
    System,
    /// The daemon process.
    Daemon,
    /// A model, named by the provider's model id.
    Model {
        /// The model id, as the provider spells it.
        model: String,
    },
    /// A tool, named by its registered name.
    Tool {
        /// The tool name.
        tool: String,
    },
}

impl Actor {
    /// The one-line wire form: `user`, `system`, `daemon`, `model:<id>`,
    /// `tool:<name>`.
    ///
    /// Flat rather than nested so the column sorts and greps as text. The
    /// separator is the first colon only, so a model id that contains one
    /// round-trips.
    #[must_use]
    pub fn as_wire(&self) -> String {
        match self {
            Self::User => String::from("user"),
            Self::System => String::from("system"),
            Self::Daemon => String::from("daemon"),
            Self::Model { model } => format!("model:{model}"),
            Self::Tool { tool } => format!("tool:{tool}"),
        }
    }

    /// Parse the wire form.
    ///
    /// # Errors
    ///
    /// Returns [`ActorError::Unknown`] when `text` names no actor this build
    /// knows, and [`ActorError::Empty`] when the prefix is there and the name
    /// after it is not.
    pub fn parse(text: &str) -> Result<Self, ActorError> {
        if text == "user" {
            return Ok(Self::User);
        }
        if text == "system" {
            return Ok(Self::System);
        }
        if text == "daemon" {
            return Ok(Self::Daemon);
        }
        if let Some(model) = text.strip_prefix("model:") {
            if model.is_empty() {
                return Err(ActorError::Empty { prefix: "model" });
            }
            return Ok(Self::Model {
                model: model.to_owned(),
            });
        }
        if let Some(tool) = text.strip_prefix("tool:") {
            if tool.is_empty() {
                return Err(ActorError::Empty { prefix: "tool" });
            }
            return Ok(Self::Tool {
                tool: tool.to_owned(),
            });
        }
        Err(ActorError::Unknown {
            text: text.to_owned(),
        })
    }
}

impl fmt::Display for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_wire())
    }
}

/// Why a value is not an actor.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ActorError {
    /// The text names no actor this build knows.
    Unknown {
        /// The text that was offered.
        text: String,
    },
    /// The prefix was there and the name after it was not.
    Empty {
        /// The prefix, without its colon.
        prefix: &'static str,
    },
}

impl fmt::Display for ActorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown { text } => write!(
                f,
                "`{text}` is not an actor: expected `user`, `system`, `daemon`, \
                 `model:<id>` or `tool:<name>`"
            ),
            Self::Empty { prefix } => {
                write!(f, "`{prefix}:` names no actor")
            }
        }
    }
}

impl std::error::Error for ActorError {}

/// A correlation identifier: everything that belongs to one logical command.
///
/// A prompt, the model calls it causes, the tool calls those cause and the
/// budget they settle all carry the same correlation, so the audit can answer
/// "what happened because of this" without walking a graph.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Correlation(String);

impl Correlation {
    /// Name a correlation.
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Correlation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The key that makes a retried append a no-op.
///
/// The store enforces it: the same key twice returns the first append's
/// position and writes nothing. A command that can be retried without one is a
/// command that will one day be applied twice.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    /// Name a key.
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for IdempotencyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One fact, as it is stored.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Event {
    /// The position the store assigned. Dense, 1-based, never reused.
    pub seq: Seq,
    /// When the caller says it happened.
    pub ts: Timestamp,
    /// Who caused it.
    pub actor: Actor,
    /// What it is, and its body.
    pub payload: Payload,
    /// The command it belongs to, when it belongs to one.
    pub correlation: Option<Correlation>,
    /// The position of the event that caused this one.
    pub causation: Option<Seq>,
    /// The key that makes a retry a no-op, when the append is retryable.
    pub idempotency_key: Option<IdempotencyKey>,
}

impl Event {
    /// The kind discriminator, which is the payload's tag.
    #[must_use]
    pub fn kind(&self) -> &str {
        self.payload.kind()
    }

    /// Whether this build understands the kind.
    ///
    /// An event this build does not understand is still a fact: it keeps its
    /// position, its time, its actor and its bytes. It is reported here so a
    /// caller can say so out loud instead of pretending the log is complete.
    #[must_use]
    pub const fn is_known(&self) -> bool {
        self.payload.is_known()
    }
}

/// An event that has not been appended yet: everything except its position.
///
/// The store assigns the position, so a caller cannot choose one, reuse one or
/// leave a hole. Builders are chained because every field but the first three
/// is optional and naming them in an argument list would make two string
/// parameters swappable.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EventDraft {
    /// When the caller says it happened.
    pub ts: Timestamp,
    /// Who caused it.
    pub actor: Actor,
    /// What it is, and its body.
    pub payload: Payload,
    /// The command it belongs to.
    pub correlation: Option<Correlation>,
    /// The position of the event that caused it.
    pub causation: Option<Seq>,
    /// The key that makes a retry a no-op.
    pub idempotency_key: Option<IdempotencyKey>,
}

impl EventDraft {
    /// A draft with no correlation, no cause and no idempotency key.
    #[must_use]
    pub const fn new(ts: Timestamp, actor: Actor, payload: Payload) -> Self {
        Self {
            ts,
            actor,
            payload,
            correlation: None,
            causation: None,
            idempotency_key: None,
        }
    }

    /// Attach the command this event belongs to.
    #[must_use]
    pub fn correlated(mut self, correlation: Correlation) -> Self {
        self.correlation = Some(correlation);
        self
    }

    /// Attach the event that caused this one.
    #[must_use]
    pub const fn caused_by(mut self, cause: Seq) -> Self {
        self.causation = Some(cause);
        self
    }

    /// Attach the key that makes a retry a no-op.
    #[must_use]
    pub fn idempotent(mut self, key: IdempotencyKey) -> Self {
        self.idempotency_key = Some(key);
        self
    }

    /// Stamp the position the store assigned, producing the stored event.
    #[must_use]
    pub fn at(self, seq: Seq) -> Event {
        Event {
            seq,
            ts: self.ts,
            actor: self.actor,
            payload: self.payload,
            correlation: self.correlation,
            causation: self.causation,
            idempotency_key: self.idempotency_key,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_core::SessionId;
    use crate::replen_events::payload::ItemState;

    fn session(text: &str) -> SessionId {
        // Every literal below is 26 Crockford base32 characters.
        SessionId::parse(text).unwrap_or_else(|error| panic!("{text} should parse: {error}"))
    }

    #[test]
    fn a_position_starts_at_one() {
        assert_eq!(Seq::new(0), Err(SeqError::Zero));
        assert_eq!(Seq::new(1), Ok(Seq::FIRST));
        assert_eq!(Seq::FIRST.get(), 1);
    }

    #[test]
    fn positions_count_up_and_parse_from_text() {
        let second = Seq::FIRST.next();
        assert_eq!(second, Ok(Seq(2)));
        assert_eq!(Seq::FIRST.to_string(), "1");
        assert_eq!("42".parse::<Seq>(), Ok(Seq(42)));
        assert_eq!("0".parse::<Seq>(), Err(SeqError::Zero));
        assert_eq!(
            "many".parse::<Seq>(),
            Err(SeqError::NotANumber {
                input: String::from("many")
            })
        );
    }

    #[test]
    fn a_timestamp_is_milliseconds_and_round_trips() {
        let stamp = Timestamp::from_millis(1_700_000_000_123);
        assert_eq!(stamp.millis(), 1_700_000_000_123);
        assert_eq!(stamp.to_string(), "1700000000123");
        assert_eq!("1700000000123".parse::<Timestamp>(), Ok(stamp));
        assert!("soon".parse::<Timestamp>().is_err());
    }

    #[test]
    fn every_actor_round_trips_through_its_wire_form() {
        let actors = [
            Actor::User,
            Actor::System,
            Actor::Daemon,
            Actor::Model {
                model: String::from("mock-1"),
            },
            Actor::Tool {
                tool: String::from("repl"),
            },
        ];
        for actor in actors {
            let wire = actor.as_wire();
            assert_eq!(Actor::parse(&wire), Ok(actor.clone()));
            assert_eq!(actor.to_string(), wire);
        }
    }

    #[test]
    fn an_actor_name_may_contain_a_colon() {
        let actor = Actor::Model {
            model: String::from("vendor:model"),
        };
        assert_eq!(actor.as_wire(), "model:vendor:model");
        assert_eq!(Actor::parse("model:vendor:model"), Ok(actor));
    }

    #[test]
    fn an_unknown_or_empty_actor_is_a_typed_refusal() {
        assert_eq!(
            Actor::parse("kernel"),
            Err(ActorError::Unknown {
                text: String::from("kernel")
            })
        );
        assert_eq!(
            Actor::parse("model:"),
            Err(ActorError::Empty { prefix: "model" })
        );
        assert_eq!(
            Actor::parse("tool:"),
            Err(ActorError::Empty { prefix: "tool" })
        );
    }

    #[test]
    fn a_draft_becomes_an_event_at_the_position_it_is_given() {
        let draft = EventDraft::new(
            Timestamp::from_millis(7),
            Actor::User,
            Payload::SessionResumed {
                session: session("sess_0000000000000000000000000a"),
            },
        )
        .correlated(Correlation::new("cor_1"))
        .caused_by(Seq(4))
        .idempotent(IdempotencyKey::new("once"));

        let event = draft.at(Seq(5));
        assert_eq!(event.seq, Seq(5));
        assert_eq!(event.ts, Timestamp::from_millis(7));
        assert_eq!(event.actor, Actor::User);
        assert_eq!(event.kind(), "session.resumed");
        assert!(event.is_known());
        assert_eq!(
            event.correlation.as_ref().map(Correlation::as_str),
            Some("cor_1")
        );
        assert_eq!(event.causation, Some(Seq(4)));
        assert_eq!(
            event.idempotency_key.as_ref().map(IdempotencyKey::as_str),
            Some("once")
        );
    }

    #[test]
    fn a_new_draft_carries_no_correlation_cause_or_key() {
        let plan = crate::replen_core::PlanId::parse("plan_0000000000000000000000000a")
            .unwrap_or_else(|error| panic!("plan should parse: {error}"));
        let node = crate::replen_core::NodeId::parse("node_0000000000000000000000000a")
            .unwrap_or_else(|error| panic!("node should parse: {error}"));
        let draft = EventDraft::new(
            Timestamp::from_millis(0),
            Actor::System,
            Payload::PlanItemTransitioned {
                plan,
                node,
                from: ItemState::Open,
                to: ItemState::InProgress,
            },
        );
        assert_eq!(draft.correlation, None);
        assert_eq!(draft.causation, None);
        assert_eq!(draft.idempotency_key, None);
    }
}
