//! The typed `stop` of `run.finished`.
//!
//! `run.finished` ends a turn, and its `stop` member says why. Until this module
//! existed that member was a plain string on both ends: the daemon published
//! `crate::replen_agent::StopReason::code`, and `replen-tui` matched the literal
//! `"stop.cancelled"` and `"failed"`. A client that branches on a string that
//! nothing validated is branching on vocabulary, and a spelling nobody has seen
//! before reaches a `match` with no arm for it - silently.
//!
//! So the member is a closed set, [`Stop`], and both ends name the variant.
//! The wire is unchanged: a `Stop` serialises as the string it always was, and
//! `docs/protocol.md` still says `stop.answer`, `failed` and the rest. What
//! changed is where the spellings live - one list here, with [`Stop::ALL`]
//! generated from it - instead of one literal per `match` arm.
//!
//! # `data` is still opaque
//!
//! [`crate::replen_proto::event`] is deliberate about this: a client that meets a `data`
//! member it does not know ignores it, and that is what lets the daemon add a
//! fact without a protocol bump. This type is not a schema for `data`. It is
//! the vocabulary of the one member both ends must agree on, shared so they
//! cannot disagree - which is what the string version guaranteed the opposite
//! of.
//!
//! # An unknown spelling
//!
//! [`Stop::Unknown`] is how a newer daemon's stop arrives here. It is a
//! variant, not a fallthrough: a client that matches `Stop` names it, and
//! adding a variant to this file reddens every such match until it is given a
//! branch. The alternative - a bare string with a `_` arm - is the defect this
//! module removes.

use core::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Generate the closed set, [`Stop::ALL`], the wire text and the parser from
/// one list.
///
/// One list writes all four, so a spelling cannot exist in the enum and be
/// missing from [`Stop::ALL`] (a test that only iterates `ALL` would then never
/// see it), and a variant cannot be added without a text - the `match` in
/// [`Stop::text`] is generated from the same rows and is exhaustive.
macro_rules! stops {
    ($(
        $(#[$meta:meta])*
        $variant:ident => $text:literal,
    )+) => {
        /// Why a run ended, as `run.finished` reports it.
        ///
        /// The set is closed and it is **not** `#[non_exhaustive]`: a client
        /// matches it exhaustively, so a variant added here is a compile error
        /// in every client until each one decides what the new stop means. That
        /// is the whole point of the type - the string version let a new
        /// spelling reach a `match` and take no arm at all.
        ///
        /// [`Stop::Unknown`] is the one variant the daemon never publishes: it
        /// is what this build makes of a spelling it does not know, kept so
        /// forward compatibility does not need a wildcard arm.
        #[derive(Clone, PartialEq, Eq, Hash, Debug)]
        pub enum Stop {
            $(
                $(#[$meta])*
                $variant,
            )+
            /// A stop this build does not know: a newer daemon's spelling.
            ///
            /// Carried verbatim so a client can log or echo it, and never
            /// produced by a daemon of this build - every publisher names a
            /// known variant.
            Unknown {
                /// The spelling, exactly as it arrived.
                text: String,
            },
        }

        impl Stop {
            /// Every stop this build knows, in the order `docs/protocol.md`
            /// and `integration/ai-manager/contract.json` list them.
            ///
            /// Generated from the same list as the enum, so it cannot omit a
            /// variant the enum has. [`Stop::Unknown`] is deliberately absent:
            /// it is not a stop the protocol defines.
            pub const ALL: &'static [Stop] = &[$(Stop::$variant),+];

            /// The spelling the daemon publishes and a client branches on.
            #[must_use]
            pub fn text(&self) -> &str {
                match self {
                    $(Stop::$variant => $text,)+
                    Stop::Unknown { text } => text,
                }
            }

            /// The variant a wire spelling names.
            ///
            /// A spelling this build does not know is [`Stop::Unknown`], which
            /// keeps the text: the parse is total, so no caller needs a
            /// wildcard arm and no spelling is silently dropped.
            #[must_use]
            pub fn parse(text: &str) -> Stop {
                match text {
                    $($text => Stop::$variant,)+
                    other => Stop::Unknown {
                        text: other.to_owned(),
                    },
                }
            }
        }
    };
}

stops! {
    /// The model answered. The ordinary end of a turn.
    Answer => "stop.answer",
    /// The model ran out of output room.
    Length => "stop.length",
    /// The provider's filter cut the turn off.
    Filtered => "stop.filtered",
    /// Somebody outside the run asked it to stop.
    Cancelled => "stop.cancelled",
    /// The run used its model calls.
    LimitTurns => "stop.limit.turns",
    /// The run used its time.
    LimitWallClock => "stop.limit.wall_clock",
    /// The run used its weighted tokens.
    LimitTokens => "stop.limit.tokens",
    /// The run used its tool calls.
    LimitToolCalls => "stop.limit.tool_calls",
    /// The budget could not reserve the next turn.
    Budget => "stop.budget",
    /// The run could not be carried out: `error.recorded` carries the cause.
    ///
    /// The one spelling that is not `stop.*`. It is a sentinel in the same
    /// member rather than a second field, so a client that reads `stop` learns
    /// that the run is over in one place; modelling it here is what stops it
    /// being a string that happens to be in the field.
    Failed => "failed",
}

impl Serialize for Stop {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.text())
    }
}

impl<'de> Deserialize<'de> for Stop {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(Self::parse(&text))
    }
}

impl fmt::Display for Stop {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.text())
    }
}

#[cfg(test)]
mod tests {
    use super::Stop;
    use crate::replen_proto::Value;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// The repository root, so the tests can read the documents and the
    /// fixture that state this vocabulary.
    fn root() -> std::path::PathBuf {
        std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-proto"))
            .join("..")
            .join("..")
    }

    #[test]
    fn every_stop_has_a_distinct_text() -> Fallible {
        let mut texts: Vec<&str> = Stop::ALL.iter().map(Stop::text).collect();
        let count = texts.len();
        texts.sort_unstable();
        texts.dedup();
        assert_eq!(texts.len(), count, "two stops share a text: {texts:?}");
        for stop in Stop::ALL {
            assert!(stop.text().is_ascii(), "{} is not ASCII", stop.text());
        }
        Ok(())
    }

    #[test]
    fn every_text_parses_back_to_its_own_variant() {
        // The round trip is the invariant the daemon and the client share: what
        // one publishes as a text, the other reads as the same variant. A
        // renamed `stops!` row on either side of the pair reddens here.
        for stop in Stop::ALL {
            assert_eq!(&Stop::parse(stop.text()), stop, "{}", stop.text());
        }
    }

    #[test]
    fn an_invented_spelling_is_unknown_and_never_a_known_stop() -> Fallible {
        // The defect this type removes: a spelling nobody validated reaching a
        // `match` as if it were vocabulary. An unknown value is `Unknown`, it
        // keeps its text, it is not in `ALL`, and it survives a round trip - so
        // a client can say what it saw instead of guessing at a known stop.
        let invented = "stop.invented";
        let stop = Stop::parse(invented);
        assert_eq!(
            stop,
            Stop::Unknown {
                text: invented.to_owned()
            }
        );
        assert!(
            !Stop::ALL.contains(&stop),
            "an invented spelling joined the closed set"
        );
        assert_eq!(stop.text(), invented, "the text is kept, not discarded");
        assert_eq!(
            serde_json::to_value(&stop)?,
            Value::String(invented.to_owned()),
            "an unknown spelling round-trips as itself"
        );
        // And the parse is not a panic path: every byte a daemon can send is a
        // `Stop`, so a client never has to guess whether the field parsed.
        assert_eq!(
            Stop::parse(""),
            Stop::Unknown {
                text: String::new()
            }
        );
        Ok(())
    }

    #[test]
    fn every_stop_serialises_as_its_text() -> Fallible {
        // The wire is a string, unchanged by the type. If serde and `text()`
        // ever disagreed, the string a client branches on would depend on which
        // side built it.
        for stop in Stop::ALL {
            let wire = serde_json::to_value(stop)?;
            assert_eq!(
                wire,
                Value::String(stop.text().to_owned()),
                "{} serialises as a different string than it names",
                stop.text()
            );
            let back: Stop = serde_json::from_value(wire)?;
            assert_eq!(&back, stop);
        }
        Ok(())
    }

    #[test]
    fn the_fixture_and_the_document_carry_the_whole_vocabulary() -> Fallible {
        // `integration/ai-manager/contract.json` is the shape an external
        // consumer pins and `docs/protocol.md` is the prose contract. Both are
        // read rather than restated: a stop added to this file without the
        // fixture and the document reddens here, which is what makes "the field
        // is typed" a claim a reader can check.
        let fixture = root()
            .join("integration")
            .join("ai-manager")
            .join("contract.json");
        let text = std::fs::read_to_string(&fixture)
            .map_err(|error| format!("cannot read {}: {error}", fixture.display()))?;
        let contract: Value = serde_json::from_str(&text)?;
        let stated: Vec<&str> = contract["event"]["stops"]
            .as_array()
            .ok_or("the fixture has no `event.stops` list")?
            .iter()
            .map(|row| row.as_str().unwrap_or_default())
            .collect();
        let served: Vec<&str> = Stop::ALL.iter().map(Stop::text).collect();
        assert_eq!(
            stated, served,
            "the stop vocabulary moved without the fixture"
        );

        // The document half reads the `run.finished` paragraph and compares its
        // member list, in order, with `Stop::ALL` - the same equality the
        // fixture arm above asserts, one document instead of one JSON list.
        //
        // It is scoped to the paragraph on purpose. A whole-file `contains` for
        // each spelling cannot see a removal: `failed` appears five more times
        // in unrelated prose, so deleting it from the member list stayed green.
        // A list compared as a list reddens on the removal, on a rename and on
        // a reordering.
        let document = std::fs::read_to_string(root().join("docs").join("protocol.md"))?;
        let paragraph = stop_paragraph(&document)?;
        let documented: Vec<&str> = backticked(paragraph)
            .into_iter()
            .filter(|token| *token == "failed" || (token.starts_with("stop.") && *token != "stop."))
            .collect();
        assert_eq!(
            documented, served,
            "the `run.finished` paragraph of docs/protocol.md no longer lists the stop vocabulary"
        );
        Ok(())
    }

    /// The `docs/protocol.md` paragraph that lists the stop vocabulary.
    ///
    /// It is located by its own lead-in sentence and runs to the next blank
    /// line, so the guard reads one paragraph rather than the whole file: a
    /// spelling deleted from this list reddens even though the word still
    /// appears elsewhere in the document.
    fn stop_paragraph(document: &str) -> Result<&str, String> {
        const MARKER: &str = "Its members are";
        let start = document
            .find(MARKER)
            .ok_or_else(|| format!("docs/protocol.md has no `{MARKER}` sentence"))?;
        let rest = &document[start..];
        let end = rest.find("\n\n").ok_or("the stop paragraph never ends")?;
        Ok(&rest[..end])
    }

    /// Every backticked token in `text`, in the order it appears.
    fn backticked(text: &str) -> Vec<&str> {
        let mut tokens = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find('`') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('`') else {
                break;
            };
            tokens.push(&after[..close]);
            rest = &after[close + 1..];
        }
        tokens
    }
}
