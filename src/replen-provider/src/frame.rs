//! The frame layer: what a protocol decoder produces and the turn builder reads.
//!
//! This module is private, and that is the point: [`WireFinish`] names the
//! reasons a provider gives for ending a turn, which is exactly the
//! `finish_reason` a caller must never see. A frame is the smallest normalised
//! statement a provider makes. It is *not* what a caller sees - [`crate::replen_provider::Event`]
//! is - and it is not what the wire says either: a frame has already lost the
//! provider's field names, its `choices` array, and its `delta` wrapper. Keeping
//! the layer is what lets one turn builder serve more than one wire format
//! without the formats knowing about each other.
//!
//! # The shape is `replen-testkit`'s
//!
//! `crate::replen_testkit::provider::Frame` is the same enum, variant for variant, with
//! one addition: every tool-call frame here also carries `index`, because the
//! `OI` wire sends arguments fragments tagged with the position of the call in
//! the turn and sends the call id only on the first fragment. Reassembling
//! interleaved parallel calls without that index is guesswork.
//!
//! The fake's vocabulary and this one are transcribed rather than linked: the
//! census in `scripts/scaffold.py` does not yet let `replen-provider` depend on
//! `replen-testkit`, and a manifest is not an implementer's to edit. The
//! correspondence is one to one:
//!
//! | `crate::replen_testkit::Quirk` | fixture in `tests/quirks.rs` |
//! |---|---|
//! | `StopReasonAfterToolCalls` | `tool_calls_stream_finish_reason_stop_is_not_an_empty_answer` |
//! | `MissingToolArguments` | `tool_calls_stream_missing_arguments_normalise_to_an_empty_object` |
//! | `NullToolArguments` | `tool_calls_stream_null_arguments_normalise_to_an_empty_object` |
//! | `ToolIdentifiedByName` | `tool_calls_stream_identified_by_name` |
//! | `SerializedParallelCalls` | `tool_calls_stream_reassembles_serialised_parallel_calls` |
//! | `ReasoningInsideOutput` | `usage_normalized_reasoning_inside_output` |
//! | `ReasoningSeparate` | `usage_normalized_reasoning_reported_separately` |
//! | `CacheReported` | `usage_normalized_cache_reported` |
//! | `CacheUnreported` | `usage_normalized_cache_unreported` |
//! | `CacheDoubleCounted` | `usage_normalized_cache_double_counted` |
//! | `KeepAliveAndEmptyDelta` | `tool_calls_stream_survives_keepalives_and_empty_deltas` |
//! | `TruncatedArguments` | `tool_calls_stream_truncated_arguments_are_not_dispatchable` |
//! | `ErrorMidStream` | `an_error_mid_stream_fails_the_turn_and_keeps_what_was_billed` |
//! | `RateLimited` | `a_rate_limit_is_refused_before_any_frame` |

use crate::replen_provider::usage::Usage;

/// One normalised statement from a provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// A fragment of the answer text.
    Text {
        /// The fragment, as it arrived.
        fragment: String,
    },
    /// A fragment of provider-reported reasoning/thinking text.
    Reasoning {
        /// The reasoning fragment; kept out of the answer text.
        fragment: String,
    },
    /// A provider-native reasoning block opens.
    ReasoningStart {
        /// The wire block index, when the protocol numbers blocks.
        index: Option<u32>,
        /// The block kind, such as `thinking` or `redacted_thinking`.
        kind: String,
        /// Initial text or opaque payload carried by the opening block.
        payload: String,
    },
    /// A fragment of a provider-native reasoning block.
    ReasoningText {
        /// The wire block index, when the protocol numbers blocks.
        index: Option<u32>,
        /// The text fragment; kept out of the answer.
        fragment: String,
    },
    /// An opaque signature or encrypted payload for a reasoning block.
    ReasoningSignature {
        /// The wire block index, when the protocol numbers blocks.
        index: Option<u32>,
        /// The byte-exact signature to preserve.
        signature: String,
    },
    /// A provider-native reasoning block closes.
    ReasoningEnd {
        /// The wire block index, when the protocol numbers blocks.
        index: Option<u32>,
    },
    /// A tool call begins, or a fragment of one names it.
    ToolCallStart {
        /// The call's position in the turn, when the wire says.
        index: Option<u32>,
        /// The provider's call id, when it has one.
        id: Option<String>,
        /// The tool's name, when this frame carries it.
        name: String,
    },
    /// A fragment of the call's JSON arguments.
    ToolCallArguments {
        /// The call's position in the turn, when the wire says.
        index: Option<u32>,
        /// The fragment. Concatenation across fragments yields the arguments.
        fragment: String,
    },
    /// A tool call ends, for the protocols that say so.
    ToolCallEnd {
        /// The call's position in the turn, when the wire says.
        index: Option<u32>,
        /// The provider's call id, when the wire says.
        id: Option<String>,
    },
    /// Token counts from one provider report, already normalised.
    Usage(Usage),
    /// The turn is ending, and the wire gave a reason.
    Finish(WireFinish),
    /// The provider reported a failure after the stream had started.
    Error {
        /// The status the provider would have sent.
        status: u16,
        /// Its message.
        message: String,
    },
}

/// Why the wire said the turn ended.
///
/// Deliberately not [`crate::replen_provider::TurnEnd`]: this is the provider's claim, and the
/// builder's job is to decide whether to believe it. `Unstated` is a wire that
/// ended without saying, which is a shape rather than a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireFinish {
    /// The model finished speaking.
    Stop,
    /// The model wants tools run.
    ToolCalls,
    /// The output hit its limit.
    Length,
    /// The provider's filter cut it off.
    Filtered,
    /// A reason this adapter does not know, or none at all.
    Unstated,
}

impl WireFinish {
    /// The reason a `OI`-compatible `finish_reason` names.
    ///
    /// An unknown word becomes [`WireFinish::Unstated`] rather than an error: a
    /// provider that invents a reason is not a provider whose stream is
    /// unreadable, and the accumulated tool calls decide the turn anyway.
    ///
    /// Two spellings that are real elsewhere are read as the word they mean
    /// rather than falling to `Unstated`: `end_turn` is the messages
    /// protocol's `stop` and `max_tokens` is its `length`. A compatible
    /// server that echoes its upstream's vocabulary would otherwise have a
    /// complete turn labelled truncated, because an unread word claims
    /// nothing.
    pub fn parse(reason: &str) -> Self {
        match reason.trim() {
            "stop" | "end_turn" => Self::Stop,
            "tool_calls" | "function_call" => Self::ToolCalls,
            "length" | "max_tokens" => Self::Length,
            "content_filter" => Self::Filtered,
            _ => Self::Unstated,
        }
    }

    /// Whether the provider said it cut the turn off rather than finished it.
    ///
    /// This is the only thing that makes an unclosed tool call a truncation
    /// instead of a defect: the provider said it ran out of room.
    pub const fn is_cut(self) -> bool {
        matches!(self, Self::Length | Self::Filtered)
    }

    /// Whether this is a reason the adapter understands.
    ///
    /// Only an understood reason is a claim that the turn ended. An unknown
    /// word is a wire that said nothing usable, so a stream that ends on one
    /// and never sends `[DONE]` is a dropped connection rather than a finished
    /// turn - the difference between a truncation the caller may retry and a
    /// body it must report as malformed. Without this predicate
    /// [`WireFinish::Stop`] would carry no behaviour: it would be
    /// indistinguishable from [`WireFinish::Unstated`] everywhere the turn
    /// builder looks.
    pub const fn is_known(self) -> bool {
        !matches!(self, Self::Unstated)
    }
}

#[cfg(test)]
mod tests {
    use super::WireFinish;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn every_reason_the_wire_uses_parses() -> Fallible {
        assert_eq!(WireFinish::parse("stop"), WireFinish::Stop);
        assert_eq!(WireFinish::parse("tool_calls"), WireFinish::ToolCalls);
        assert_eq!(WireFinish::parse("function_call"), WireFinish::ToolCalls);
        assert_eq!(WireFinish::parse("length"), WireFinish::Length);
        assert_eq!(WireFinish::parse("content_filter"), WireFinish::Filtered);
        assert_eq!(WireFinish::parse(" stop "), WireFinish::Stop);
        // The two spellings a compatible endpoint echoes from its upstream.
        assert_eq!(WireFinish::parse("end_turn"), WireFinish::Stop);
        assert_eq!(WireFinish::parse("max_tokens"), WireFinish::Length);
        Ok(())
    }

    #[test]
    fn an_unknown_reason_is_unstated_and_not_an_error() -> Fallible {
        assert_eq!(WireFinish::parse("something_new"), WireFinish::Unstated);
        assert_eq!(WireFinish::parse(""), WireFinish::Unstated);
        Ok(())
    }

    #[test]
    fn only_a_cut_reason_is_a_cut() -> Fallible {
        assert!(WireFinish::Length.is_cut());
        assert!(WireFinish::Filtered.is_cut());
        assert!(!WireFinish::Stop.is_cut());
        assert!(!WireFinish::ToolCalls.is_cut());
        assert!(!WireFinish::Unstated.is_cut());
        Ok(())
    }

    #[test]
    fn every_reason_but_an_unknown_one_is_known() -> Fallible {
        // A cut reason is a known reason too: `is_known` answers "did the wire
        // say something this adapter can read", which `is_cut` refines.
        assert!(WireFinish::Stop.is_known());
        assert!(WireFinish::ToolCalls.is_known());
        assert!(WireFinish::Length.is_known());
        assert!(WireFinish::Filtered.is_known());
        assert!(!WireFinish::Unstated.is_known());
        assert!(!WireFinish::parse("something_new").is_known());
        Ok(())
    }
}
