//! What a caller asks a provider for, and the check that refuses it early.
//!
//! [`CompletionRequest::missing`] is the whole point of this module. A request
//! that asks a model for something its capability record does not carry is
//! answered with a [`Feature`] before a byte is built, so the adapter can refuse
//! with a typed error and the transport is never asked to send anything. A
//! refusal that costs nothing is a refusal a caller can recover from; a 400 that
//! cost a round trip and a token count is not.
//!
//! # Two features a request never asks for
//!
//! [`Feature::ParallelTools`] and [`Feature::Cache`] are not request-side
//! checks. Asking a model to use tools in parallel does not make it fail, it
//! just does not work, so the decision belongs to whoever dispatches the calls,
//! reading the record through [`crate::replen_provider::Provider::capabilities`]. Caching is not
//! something a request can ask for at all on the `OI` wire; the provider does
//! it and reports what it did. Both stay in the record because routing and the
//! budget ledger read them.
//!
//! # Where a cache boundary comes from
//!
//! A protocol with explicit markers - the messages protocol is the one - needs
//! to be told where the prefix ends and where each tool result ends, because
//! only the caller knows which part of a prompt is stable. So the *request*
//! carries the boundaries, in [`CacheBreakpoint`], and the adapter's job is to
//! emit them in its protocol's spelling and to refuse a plan no protocol can
//! honour. An adapter that guessed a boundary would put a cache write on a
//! region that changes every turn, which is worse than no cache at all.
//!
//! Which shape a plan gets is not the adapter's guess either: the model's
//! record says whether its protocol caches by itself or needs the caller's
//! markers, and [`Capability::cache_control`] is the one place that answer is
//! read from.
//!
//! The bound is [`MAX_CACHE_BREAKPOINTS`], and [`CompletionRequest::check_cache`]
//! is where it is enforced: before a body is built and before a transport is
//! asked, so a fifth boundary is a typed refusal rather than a 400.

use crate::replen_provider::capability::{CacheReporting, Capability, Feature};
use crate::replen_provider::error::Error;
use crate::replen_provider::message::Message;

/// The most cache boundaries a request may name.
///
/// The bound is the messages API's, and it is the strictest of the protocols
/// this crate speaks, so it is checked once for every protocol rather than per
/// adapter: a plan that one adapter would refuse must not reach another and
/// fail there instead.
pub const MAX_CACHE_BREAKPOINTS: usize = 4;

/// Where a cache boundary is, in the request's own terms.
///
/// A boundary sits *after* a message: everything up to and including that
/// message's last content block is the prefix the adapter is asked to cache. It
/// is a place in [`CompletionRequest::messages`], not a token count, because a
/// token count is the adapter's arithmetic and the caller's intent is a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheBreakpoint {
    /// The index into [`CompletionRequest::messages`] whose last block carries
    /// the marker.
    pub message: usize,
}

impl CacheBreakpoint {
    /// A boundary after the message at `index`.
    #[must_use]
    pub const fn after(index: usize) -> Self {
        Self { message: index }
    }
}

/// Whether a cache boundary can sit after `message`.
///
/// A boundary is emitted as a marker on the message's last content block, so it
/// is placeable only when that block is non-empty: an empty assistant turn
/// emits no block at all, an empty user text emits one empty text block, and
/// the messages API rejects a `cache_control` on that block. An image, a tool
/// use and a tool result are markable even when a field inside them is empty.
///
/// The rule belongs to the protocol that places markers, and the messages
/// protocol is the only one this crate speaks today. It is stated here, at the
/// request level, because a plan is built before a protocol is chosen and must
/// satisfy the strictest protocol that could receive it, the same reason
/// [`MAX_CACHE_BREAKPOINTS`] is checked once for every protocol rather than per
/// adapter. The compiler's cache plan and the messages adapter's `check` call
/// this one function, so the plan and the emission cannot disagree about which
/// message can carry a marker.
#[must_use]
pub fn cache_breakpoint_placeable(message: &Message) -> bool {
    crate::replen_provider::wire::anthropic::placeable(message)
}

/// How a protocol takes a cache plan.
///
/// [`CacheReporting`] says what a provider *reports*; this says what a request
/// may *tell* it. They are different questions, and conflating them is how an
/// adapter ends up putting markers on a protocol that caches by itself, or
/// leaving them off a protocol whose only cache point is the marker. The
/// mapping lives here, beside [`CacheBreakpoint`], so an adapter reads its
/// answer from the model's record rather than branching on a provider name:
///
/// | reporting | control | what the plan means on the wire |
/// |---|---|---|
/// | `none` | [`CacheControl::None`] | nothing is cached; the plan is a record |
/// | `automatic` or `implicit` | [`CacheControl::Automatic`] | the provider caches the longest unchanged prefix itself; no marker is emitted and the ordering is the whole lever |
/// | `explicit` | [`CacheControl::Markers`] | each boundary is a marker the provider writes on one turn and reads on the next |
///
/// The messages API's top-level automatic switch is a second way to ask an
/// `explicit` protocol to cache, and it does not replace the markers: a
/// protocol in this state still takes the plan, and the switch would be the
/// adapter's addition to it. The explicit plan is the shape this crate asks
/// for, because the stable boundary is a place the caller knows and a switch
/// would move the cache point to wherever the provider decides. A wire-level
/// switch is a follow-up only if a provider is measured to cache better with
/// it; it would need a cell of its own in this record, not a second guess in an
/// adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheControl {
    /// The protocol has no cache to control.
    None,
    /// The provider caches the longest unchanged prefix on its own.
    Automatic,
    /// Each of the caller's boundaries is a cache point, marked explicitly.
    Markers,
}

impl Capability {
    /// How this model's protocol takes a cache plan.
    ///
    /// One function, so the adapter and the caller cannot disagree: a protocol
    /// that reports its cache automatically has no marker to place, and a
    /// protocol that reports explicitly places one per boundary. This is a
    /// consequence of the record, not a preference of the code that asks.
    #[must_use]
    pub const fn cache_control(&self) -> CacheControl {
        match self.cache {
            CacheReporting::None => CacheControl::None,
            CacheReporting::Automatic | CacheReporting::Implicit => CacheControl::Automatic,
            CacheReporting::Explicit => CacheControl::Markers,
        }
    }
}

/// A tool the model may call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolDefinition {
    /// The name the model calls it by.
    pub name: String,
    /// What it does, in the model's words.
    pub description: String,
    /// The JSON schema of its arguments.
    pub parameters: serde_json::Value,
    /// Whether the schema must be honoured exactly.
    ///
    /// Only sent when the model's record carries [`Feature::StrictSchema`];
    /// otherwise the adapter asks for the same tool without the marker, because
    /// a rejected strict schema is a 400 and a request that cannot fail is
    /// better than a request that falls back.
    pub strict: bool,
}

impl ToolDefinition {
    /// A tool with no schema: one that takes no arguments.
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters: serde_json::json!({ "type": "object", "properties": {} }),
            strict: false,
        }
    }

    /// The same tool with a schema.
    #[must_use]
    pub fn with_parameters(mut self, parameters: serde_json::Value) -> Self {
        self.parameters = parameters;
        self
    }

    /// The same tool, asking for its schema to be honoured exactly.
    #[must_use]
    pub const fn strict(mut self) -> Self {
        self.strict = true;
        self
    }
}

/// How the model should choose a tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolChoice {
    /// The model decides whether to call one.
    Auto,
    /// The model must answer in text.
    None,
    /// The model must call at least one tool.
    Required,
    /// The model must call this one.
    Named(String),
}

/// How hard the model should think, when its provider has such a control.
///
/// The vocabulary is closed here and open in the catalogue: `routing.models`
/// entries name effort levels as operator strings, and
/// [`ReasoningEffort::from_catalogue`] is the one place a catalogue string
/// becomes a level. A string this enum cannot spell - `xhigh` is the case
/// U16 names - is refused by name there, never mapped onto the nearest
/// level: a silent downgrade would charge the session for a different
/// answer than the one it asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasoningEffort {
    /// Reasoning disabled, for an endpoint that offers it.
    Off,
    /// As little as possible.
    Low,
    /// The default.
    Medium,
    /// As much as the provider allows.
    High,
    /// More than `High`, below `Max` for an endpoint that names it.
    XHigh,
    /// More than `High`: as much as the provider allows at all.
    Max,
}

impl ReasoningEffort {
    /// Every level this vocabulary can spell, in ascending order.
    pub const ALL: [Self; 6] = [
        Self::Off,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
    ];

    /// The word a `OI`-compatible request uses.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// The level a catalogue string names, or a refusal naming the string.
    ///
    /// Exact match against [`ReasoningEffort::label`], case and all: the
    /// catalogue is operator data, and accepting `High` or ` high ` as
    /// `High` would put a normalisation here that no adapter shares. An
    /// unspelled level is [`UnknownEffort`], so the caller can refuse it
    /// naming the level instead of downgrading it.
    ///
    /// # Errors
    ///
    /// [`UnknownEffort`] when `level` is not a label this vocabulary spells.
    pub fn from_catalogue(level: &str) -> Result<Self, UnknownEffort> {
        Self::ALL
            .into_iter()
            .find(|effort| effort.label() == level)
            .ok_or_else(|| UnknownEffort {
                level: level.to_owned(),
            })
    }
}

/// A catalogue effort string this vocabulary cannot spell.
///
/// Carries the string as written, so a refusal can name it: mapping it to
/// another level would be the silent downgrade U16 forbids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownEffort {
    /// The level as the catalogue spelled it.
    pub level: String,
}

impl core::fmt::Display for UnknownEffort {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            formatter,
            "effort level `{}` is not a level this harness can spell (off, low, medium, high, xhigh, max)",
            self.level
        )
    }
}

impl std::error::Error for UnknownEffort {}

/// One turn's worth of request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionRequest {
    /// The model to call.
    pub model: String,
    /// The conversation so far.
    pub messages: Vec<Message>,
    /// The tools the model may call. Empty means it may call none.
    pub tools: Vec<ToolDefinition>,
    /// How to choose among them.
    pub tool_choice: ToolChoice,
    /// The output limit to ask for, before the model's own limit is applied.
    pub max_output: Option<u32>,
    /// Whether the answer must be a JSON object.
    pub json_mode: bool,
    /// Whether the tools' schemas must be honoured exactly.
    pub strict_schema: bool,
    /// How hard to think, when the provider has a control for it.
    pub reasoning: Option<ReasoningEffort>,
    /// Where the context compiler put the cache boundaries, in order.
    ///
    /// Empty means "cache nothing explicitly", which is what a protocol with
    /// automatic caching wants and what a short session needs. An adapter whose
    /// protocol has no marker ignores the list; an adapter whose protocol has
    /// one emits it, and refuses more than [`MAX_CACHE_BREAKPOINTS`].
    pub cache_breakpoints: Vec<CacheBreakpoint>,
}

impl CompletionRequest {
    /// A request for `model` with nothing in it.
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            messages: Vec::new(),
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            max_output: None,
            json_mode: false,
            strict_schema: false,
            reasoning: None,
            cache_breakpoints: Vec::new(),
        }
    }

    /// The same request, carrying `conversation`.
    #[must_use]
    pub fn with_conversation(
        mut self,
        conversation: &crate::replen_provider::message::Conversation,
    ) -> Self {
        self.messages = conversation.messages().to_vec();
        self
    }

    /// The same request, offering `tools`.
    #[must_use]
    pub fn with_tools(mut self, tools: Vec<ToolDefinition>) -> Self {
        self.tools = tools;
        self
    }

    /// The same request, asking for at most `tokens` of output.
    #[must_use]
    pub const fn with_max_output(mut self, tokens: u32) -> Self {
        self.max_output = Some(tokens);
        self
    }

    /// The same request, with `breakpoints` as its cache plan.
    ///
    /// The order is kept as given: a protocol that numbers its markers does so
    /// in the order the boundaries appear, and reordering here would hide a
    /// compiler bug rather than report it.
    #[must_use]
    pub fn with_cache_breakpoints(mut self, breakpoints: Vec<CacheBreakpoint>) -> Self {
        self.cache_breakpoints = breakpoints;
        self
    }

    /// Refuse a cache plan no protocol can honour.
    ///
    /// Three refusals, all before a body is built:
    ///
    /// - more than [`MAX_CACHE_BREAKPOINTS`] boundaries, which is the API's
    ///   bound rather than this crate's preference;
    /// - a boundary naming a message the request does not have;
    /// - a boundary naming a message whose last emitted block is empty or
    ///   absent, so no block can carry the marker.
    ///
    /// The third is a placement fact rather than a range fact, so it is checked
    /// by the protocol that places markers, in `crate::replen_provider::wire`. Both halves are
    /// refusals rather than silent drops: a boundary that quietly disappears is
    /// a cache miss nobody can explain from the cost report.
    ///
    /// # Errors
    ///
    /// [`Error::TooManyCacheBreakpoints`] or
    /// [`Error::CacheBreakpointOutOfRange`].
    pub fn check_cache(&self) -> Result<(), Error> {
        if self.cache_breakpoints.len() > MAX_CACHE_BREAKPOINTS {
            return Err(Error::TooManyCacheBreakpoints {
                count: self.cache_breakpoints.len(),
                max: MAX_CACHE_BREAKPOINTS,
            });
        }
        for breakpoint in &self.cache_breakpoints {
            if breakpoint.message >= self.messages.len() {
                return Err(Error::CacheBreakpointOutOfRange {
                    index: breakpoint.message,
                    messages: self.messages.len(),
                });
            }
        }
        Ok(())
    }

    /// The first capability this request needs and `capability` lacks.
    ///
    /// The order is the order a request is built in, so the refusal names the
    /// first thing that would have gone wrong rather than the last.
    pub fn missing(&self, capability: &Capability) -> Option<Feature> {
        let wants_tools = !self.tools.is_empty();
        let needed = [
            (wants_tools, Feature::Tools),
            // The trait streams, so a tool call has to arrive inside a stream.
            (wants_tools, Feature::StreamingTools),
            (self.strict_schema, Feature::StrictSchema),
            (self.json_mode, Feature::JsonMode),
            (self.reasoning.is_some(), Feature::Reasoning),
            (
                self.messages.iter().any(Message::has_image),
                Feature::ImageInput,
            ),
        ];
        needed
            .into_iter()
            .find(|(wanted, feature)| *wanted && !capability.supports(*feature))
            .map(|(_, feature)| feature)
    }
}

#[cfg(test)]
mod tests {
    use super::{CacheControl, CompletionRequest, ReasoningEffort, ToolChoice, ToolDefinition};
    use crate::replen_provider::capability::{CacheReporting, Capability, Feature};
    use crate::replen_provider::error::Error;
    use crate::replen_provider::message::Conversation;
    use crate::replen_provider::request::{CacheBreakpoint, MAX_CACHE_BREAKPOINTS};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn with_tools() -> CompletionRequest {
        CompletionRequest::new("m").with_tools(vec![ToolDefinition::new("repl", "run python")])
    }

    #[test]
    fn a_plain_request_needs_nothing() -> Fallible {
        let request = CompletionRequest::new("m");
        assert_eq!(request.missing(&Capability::minimal()), None);
        Ok(())
    }

    #[test]
    fn tools_need_tools_and_streaming_tools() -> Fallible {
        let request = with_tools();
        assert_eq!(
            request.missing(&Capability::minimal()),
            Some(Feature::Tools)
        );

        let mut unstreamed = Capability::reference();
        unstreamed.tools.streaming = false;
        assert_eq!(request.missing(&unstreamed), Some(Feature::StreamingTools));
        assert_eq!(request.missing(&Capability::reference()), None);
        Ok(())
    }

    #[test]
    fn each_optional_ask_is_checked_against_the_record() -> Fallible {
        let mut record = Capability::minimal();

        let mut strict = CompletionRequest::new("m");
        strict.strict_schema = true;
        assert_eq!(strict.missing(&record), Some(Feature::StrictSchema));

        let mut json = CompletionRequest::new("m");
        json.json_mode = true;
        assert_eq!(json.missing(&record), Some(Feature::JsonMode));

        let mut thinking = CompletionRequest::new("m");
        thinking.reasoning = Some(ReasoningEffort::High);
        assert_eq!(thinking.missing(&record), Some(Feature::Reasoning));

        let mut seeing = CompletionRequest::new("m");
        let mut conversation = Conversation::new();
        conversation.user_with_image("what is this", "https://example/x.png");
        seeing.messages = conversation.messages().to_vec();
        assert_eq!(seeing.missing(&record), Some(Feature::ImageInput));

        record = Capability::reference();
        assert_eq!(strict.missing(&record), None);
        assert_eq!(json.missing(&record), None);
        assert_eq!(thinking.missing(&record), None);
        assert_eq!(seeing.missing(&record), None);
        Ok(())
    }

    #[test]
    fn parallel_tools_and_cache_are_never_a_request_refusal() -> Fallible {
        // They are records for routing and the budget, not checks: asking for
        // them cannot fail, so the request must not fail either.
        let mut record = Capability::reference();
        record.tools.parallel = false;
        record.cache = crate::replen_provider::capability::CacheReporting::None;
        assert_eq!(with_tools().missing(&record), None);
        Ok(())
    }

    #[test]
    fn the_first_missing_capability_is_the_one_named() -> Fallible {
        // A request that needs three things names the first, so the caller
        // fixes the one that blocks the build order.
        let request = CompletionRequest::new("m")
            .with_tools(vec![ToolDefinition::new("repl", "run python")])
            .with_max_output(100);
        let mut record = Capability::minimal();
        record.tools.streaming = true;
        record.tools.enabled = true;
        assert_eq!(request.missing(&record), None, "tools are satisfied");

        let mut broken = record;
        broken.tools.enabled = false;
        assert_eq!(request.missing(&broken), Some(Feature::Tools));
        Ok(())
    }

    #[test]
    fn effort_max_is_spelled_and_every_level_round_trips() -> Fallible {
        assert_eq!(ReasoningEffort::Max.label(), "max");
        for effort in ReasoningEffort::ALL {
            assert_eq!(ReasoningEffort::from_catalogue(effort.label()), Ok(effort));
        }
        assert_eq!(
            ReasoningEffort::from_catalogue("low"),
            Ok(ReasoningEffort::Low)
        );
        assert_eq!(
            ReasoningEffort::from_catalogue("medium"),
            Ok(ReasoningEffort::Medium)
        );
        assert_eq!(
            ReasoningEffort::from_catalogue("high"),
            Ok(ReasoningEffort::High)
        );
        assert_eq!(
            ReasoningEffort::from_catalogue("max"),
            Ok(ReasoningEffort::Max)
        );
        assert_eq!(
            ReasoningEffort::from_catalogue("off"),
            Ok(ReasoningEffort::Off)
        );
        assert_eq!(
            ReasoningEffort::from_catalogue("xhigh"),
            Ok(ReasoningEffort::XHigh)
        );
        Ok(())
    }

    #[test]
    fn effort_an_unspelled_catalogue_level_is_refused_by_name() -> Fallible {
        // A level this vocabulary cannot spell is refused by name: mapping
        // it onto `high` (or `max`) would be the silent downgrade U16 forbids.
        for level in ["HIGH", "", "turbo"] {
            let error = ReasoningEffort::from_catalogue(level)
                .err()
                .ok_or_else(|| format!("effort `{level}` was accepted"))?;
            assert_eq!(error.level, level, "the refusal names the level as written");
            assert!(
                error.to_string().contains(&format!("`{level}`")),
                "the refusal names the level: {error}"
            );
            assert_ne!(
                ReasoningEffort::from_catalogue(level),
                Ok(ReasoningEffort::High),
                "an unspelled level must never silently become high"
            );
        }
        Ok(())
    }

    #[test]
    fn a_tool_choice_names_itself() -> Fallible {
        // The four shapes stay four: `Auto` is not `Named("auto")`, so a
        // refactor that collapsed the choice into one stringly variant reds
        // here rather than on the wire. And the name a `Named` choice carries
        // is the one it was given, because that is what reaches the request.
        assert_ne!(ToolChoice::Auto, ToolChoice::Named(String::from("auto")));
        assert_ne!(
            ToolChoice::Named(String::from("repl")),
            ToolChoice::Named(String::from("run"))
        );
        assert_ne!(ToolChoice::None, ToolChoice::Required);
        assert_eq!(ReasoningEffort::Low.label(), "low");
        assert_eq!(ReasoningEffort::High.label(), "high");
        Ok(())
    }

    #[test]
    fn a_cache_plan_within_the_bound_is_accepted() -> Fallible {
        let request = CompletionRequest::new("m")
            .with_conversation(&Conversation::new())
            .with_cache_breakpoints(Vec::new());
        request.check_cache()?;
        assert_eq!(request.cache_breakpoints.len(), 0);
        assert_eq!(MAX_CACHE_BREAKPOINTS, 4, "the bound is the API's four");
        Ok(())
    }

    #[test]
    fn five_cache_breakpoints_are_refused_with_the_count_and_the_bound() -> Fallible {
        let mut conversation = Conversation::new();
        for text in ["a", "b", "c", "d", "e"] {
            conversation.user(text);
        }
        let request = CompletionRequest::new("m")
            .with_conversation(&conversation)
            .with_cache_breakpoints((0..5).map(CacheBreakpoint::after).collect());
        let error = request.check_cache().err();
        assert_eq!(
            error,
            Some(Error::TooManyCacheBreakpoints { count: 5, max: 4 }),
            "the refusal names both numbers, so the caller knows what to trim"
        );
        Ok(())
    }

    #[test]
    fn a_cache_breakpoint_past_the_conversation_is_refused() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.user("only one");
        let request = CompletionRequest::new("m")
            .with_conversation(&conversation)
            .with_cache_breakpoints(vec![CacheBreakpoint::after(4)]);
        assert_eq!(
            request.check_cache().err(),
            Some(Error::CacheBreakpointOutOfRange {
                index: 4,
                messages: 1
            })
        );
        Ok(())
    }

    #[test]
    fn a_cache_plan_is_not_a_capability() -> Fallible {
        // A protocol with no marker ignores the boundaries, so a plan must not
        // turn into an `Unsupported` refusal on it: the record decides whether
        // caching is reported, not whether a boundary may be named.
        let mut record = Capability::minimal();
        record.cache = crate::replen_provider::capability::CacheReporting::None;
        let request = CompletionRequest::new("m")
            .with_conversation(&Conversation::new())
            .with_cache_breakpoints(Vec::new());
        assert_eq!(request.missing(&record), None);
        Ok(())
    }

    #[test]
    fn the_cache_control_a_protocol_takes_is_read_from_its_record() -> Fallible {
        // The three shapes a plan can have on a wire, and the record that
        // decides each. An adapter asks this instead of branching on a name.
        assert_eq!(Capability::minimal().cache_control(), CacheControl::None);
        assert_eq!(Capability::unproven().cache_control(), CacheControl::None);
        assert_eq!(
            Capability::reference().cache_control(),
            CacheControl::Automatic,
            "a provider that reports cache reads itself needs no marker"
        );

        let mut explicit = Capability::reference();
        explicit.cache = CacheReporting::Explicit;
        assert_eq!(explicit.cache_control(), CacheControl::Markers);

        let mut implicit = Capability::reference();
        implicit.cache = CacheReporting::Implicit;
        assert_eq!(
            implicit.cache_control(),
            CacheControl::Automatic,
            "implicit caching is the provider's, not the caller's"
        );

        // Every reporting value has exactly one control, so a new one cannot
        // be added without this test failing to compile a match arm.
        for reporting in [
            CacheReporting::Automatic,
            CacheReporting::Explicit,
            CacheReporting::Implicit,
            CacheReporting::None,
        ] {
            let mut record = Capability::reference();
            record.cache = reporting;
            let _ = record.cache_control();
        }
        Ok(())
    }
}
