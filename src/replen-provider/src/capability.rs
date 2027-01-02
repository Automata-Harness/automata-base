//! The capability record, and the table a provider keeps of them.
//!
//! `SPEC.md` section 7.1: "`OI`-compatible is a spectrum, not a boolean. Each
//! model carries a capability record." Routing reads it instead of guessing,
//! and the adapter reads it before it builds a body, so a request that asks for
//! something the model cannot do is refused before it costs anything.
//!
//! The nine fields are the nine the design names, in the design's order:
//! tools, parallel tools, streaming tools, strict schema, JSON mode, reasoning
//! field, cache fields, image input, max output. Two of the three columns that
//! `docs/providers.md` records per provider - reasoning and cache reporting -
//! are enums in the design's own vocabulary (`effort`, `budget`, `level`;
//! `automatic`, `explicit`, `implicit`, `no`) rather than booleans, because a
//! provider that reports cache reads automatically and one that needs a marker
//! on every message are not the same shape to the code that builds a request.
//!
//! # What is deliberately absent
//!
//! No capability says *how* a provider spells its reasoning field. The adapter
//! owns that spelling; a caller that could see it would be a caller that
//! special-cases a provider. [`Feature`] is the vocabulary a caller is allowed
//! to ask in, and it is the vocabulary a refusal names.

use core::fmt;
use std::collections::BTreeMap;

/// One capability a caller can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Feature {
    /// The model can call tools at all.
    Tools,
    /// The model can ask for several tools in one turn.
    ParallelTools,
    /// Tool calls arrive inside the stream rather than after it.
    StreamingTools,
    /// The model accepts a strict JSON schema for a tool's arguments.
    StrictSchema,
    /// The model can be constrained to emit a JSON object.
    JsonMode,
    /// The model has a reasoning field to set.
    Reasoning,
    /// The provider reports cache reads or writes.
    Cache,
    /// The model accepts images.
    ImageInput,
}

impl Feature {
    /// Every feature, so a test can loop and miss none.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::Tools,
            Self::ParallelTools,
            Self::StreamingTools,
            Self::StrictSchema,
            Self::JsonMode,
            Self::Reasoning,
            Self::Cache,
            Self::ImageInput,
        ]
    }

    /// The name a refusal uses, which is the name in `docs/providers.md`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tools => "tools",
            Self::ParallelTools => "parallel_tools",
            Self::StreamingTools => "streaming_tools",
            Self::StrictSchema => "strict_schema",
            Self::JsonMode => "json_mode",
            Self::Reasoning => "reasoning_field",
            Self::Cache => "cache_fields",
            Self::ImageInput => "image_input",
        }
    }
}

impl fmt::Display for Feature {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// How a provider lets a caller ask for reasoning.
///
/// The four values are `docs/providers.md`'s "Reasoning" column: a provider
/// with no such control, one with an effort level, one with an explicit token
/// budget, and one with a named level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reasoning {
    /// The protocol has no reasoning control.
    None,
    /// An effort level: low, medium, high.
    Effort,
    /// An explicit token budget.
    Budget,
    /// A named level, which is not the same scale as effort.
    Level,
}

impl Reasoning {
    /// Whether the model has any reasoning control at all.
    #[must_use]
    pub const fn is_supported(self) -> bool {
        !matches!(self, Self::None)
    }

    /// The name `docs/providers.md` uses.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "n/a",
            Self::Effort => "effort",
            Self::Budget => "budget",
            Self::Level => "level",
        }
    }
}

/// How a provider reports cache reads and writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheReporting {
    /// The provider counts cache reads itself and reports them in usage.
    Automatic,
    /// The caller marks the cached region on every request.
    Explicit,
    /// The provider caches implicitly and reports what it hit.
    Implicit,
    /// The provider reports nothing about caching.
    None,
}

impl CacheReporting {
    /// Whether the provider says anything about caching.
    #[must_use]
    pub const fn is_supported(self) -> bool {
        !matches!(self, Self::None)
    }

    /// The name `docs/providers.md` uses.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Explicit => "explicit",
            Self::Implicit => "implicit",
            Self::None => "no",
        }
    }
}

/// What a model can do with tools.
///
/// The three flags travel together because they answer one question - what a
/// request may ask the model to do with tools - and keeping them as three
/// separate fields of [`Capability`] would make the record a struct of six
/// booleans, which the pedantic lint says reads as a wall of flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolSupport {
    /// The model can call tools.
    pub enabled: bool,
    /// The model can ask for several tools in one turn.
    pub parallel: bool,
    /// Tool calls arrive inside the stream.
    pub streaming: bool,
}

/// What one model can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capability {
    /// What the model can do with tools.
    pub tools: ToolSupport,
    /// The model accepts a strict JSON schema.
    pub strict_schema: bool,
    /// The model can be constrained to emit a JSON object.
    pub json_mode: bool,
    /// How reasoning is asked for.
    pub reasoning: Reasoning,
    /// How caching is reported.
    pub cache: CacheReporting,
    /// The model accepts images.
    pub image_input: bool,
    /// The largest output the model will produce, in tokens.
    pub max_output: u32,
}

impl Capability {
    /// A record for a model that can do nothing beyond answer in text.
    ///
    /// This is what a request that asks for nothing gets, and the point of it is
    /// that the refusals it produces are loud: a caller that asks for tools on
    /// this record is told so, rather than discovering it in a 400. It is *not*
    /// the record an unmeasured provider is admitted with - that one keeps tools
    /// and streaming on, because an admitted provider that cannot call a tool is
    /// the same wall one call later. See [`Self::unproven`].
    #[must_use]
    pub const fn minimal() -> Self {
        Self {
            tools: ToolSupport {
                enabled: false,
                parallel: false,
                streaming: false,
            },
            strict_schema: false,
            json_mode: false,
            reasoning: Reasoning::None,
            cache: CacheReporting::None,
            image_input: false,
            max_output: 4_096,
        }
    }

    /// The conservative record an unmeasured provider is admitted with.
    ///
    /// A provider with no fixture behind it is admitted (ADR-0011), and every
    /// choice here is the safe direction rather than the likely one:
    ///
    /// | field | value | why |
    /// |---|---|---|
    /// | `tools` | yes | `repl` is the only capability surface; a provider without it cannot do the work |
    /// | `streaming_tools` | yes | the chat-completions wire streams tool calls by construction |
    /// | `parallel_tools` | no | a request that asks for several tools in one turn is not made until somebody measures it |
    /// | `strict_schema` | no | a strict-schema request would be refused before it costs anything |
    /// | `json_mode` | no | same, for the JSON-object mode |
    /// | `reasoning` | none | no reasoning field is sent, so a task that asked for effort gets the provider's default |
    /// | `cache` | none | every request is charged at full price; the budget may over-report, never under-report |
    /// | `image_input` | no | an image request is refused rather than dropped silently |
    /// | `max_output` | 4096 | the floor [`Self::minimal`] already carries; a longer answer is truncated and the truncation is reported |
    ///
    /// It is deliberately **not** [`Self::minimal`]: that record turns tools
    /// off, so a provider would be admitted and then unable to do the work.
    /// Raising any cell is proving the provider, which is a fixture.
    #[must_use]
    pub const fn unproven() -> Self {
        Self {
            tools: ToolSupport {
                enabled: true,
                parallel: false,
                streaming: true,
            },
            strict_schema: false,
            json_mode: false,
            reasoning: Reasoning::None,
            cache: CacheReporting::None,
            image_input: false,
            max_output: 4_096,
        }
    }

    /// A record for a fully-featured `OI`-compatible endpoint.
    ///
    /// A *shape*, not a measurement: `docs/providers.md` is explicit that every
    /// cell it holds is a hypothesis until a fixture replaces it. `max_output`
    /// is a round number a test can reason about; no configuration field sets
    /// it - `ProviderEntry` carries only `kind`, `base_url` and `default_model`
    /// - so a record that wants a real limit needs a fixture that measured one.
    #[must_use]
    pub const fn reference() -> Self {
        Self {
            tools: ToolSupport {
                enabled: true,
                parallel: true,
                streaming: true,
            },
            strict_schema: true,
            json_mode: true,
            reasoning: Reasoning::Effort,
            cache: CacheReporting::Automatic,
            image_input: true,
            max_output: 16_384,
        }
    }

    /// Whether this record carries `feature`.
    ///
    /// `ParallelTools` and `StreamingTools` both imply `Tools`: a model that
    /// cannot call a tool cannot call two of them, or stream one.
    #[must_use]
    pub const fn supports(&self, feature: Feature) -> bool {
        match feature {
            Feature::Tools => self.tools.enabled,
            Feature::ParallelTools => self.tools.enabled && self.tools.parallel,
            Feature::StreamingTools => self.tools.enabled && self.tools.streaming,
            Feature::StrictSchema => self.strict_schema,
            Feature::JsonMode => self.json_mode,
            Feature::Reasoning => self.reasoning.is_supported(),
            Feature::Cache => self.cache.is_supported(),
            Feature::ImageInput => self.image_input,
        }
    }

    /// Every feature this record does not carry.
    #[must_use]
    pub fn missing(&self) -> Vec<Feature> {
        Feature::all()
            .iter()
            .copied()
            .filter(|feature| !self.supports(*feature))
            .collect()
    }

    /// Bound a requested output limit by what the model will actually produce.
    ///
    /// A silent clamp is the defect `docs/providers.md` records; a clamp the
    /// caller can see is the fix, so the answer says whether it happened. The
    /// adapter puts the bounded value on the wire, which means the request says
    /// what will really be honoured, and carries the answer on the
    /// [`crate::replen_provider::EventStream::clamped`] it returns, so the caller learns the
    /// limit instead of meeting a silent cut.
    #[must_use]
    pub const fn bound_max_output(&self, requested: u32) -> Bounded {
        if requested > self.max_output {
            Bounded {
                value: self.max_output,
                clamped: true,
            }
        } else {
            Bounded {
                value: requested,
                clamped: false,
            }
        }
    }
}

/// A bounded output limit, and whether the bound did anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounded {
    /// The value to put on the wire.
    pub value: u32,
    /// Whether the requested value was larger than the model's limit.
    pub clamped: bool,
}

/// One field of a [`Capability`] record, for provenance.
///
/// It is the report's unit, not the adapter's: the adapter reads the record, and
/// `replen models explain --provider` reads this list so every line it prints names
/// one field. [`Field::MaxOutput`] is here and not in [`Feature`] because no
/// request can ask for a limit as a feature; it is still a cell somebody has to
/// measure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    /// The model can call tools.
    Tools,
    /// The model can ask for several tools in one turn.
    ParallelTools,
    /// Tool calls arrive inside the stream.
    StreamingTools,
    /// The model accepts a strict JSON schema.
    StrictSchema,
    /// The model can be constrained to emit a JSON object.
    JsonMode,
    /// How reasoning is asked for.
    Reasoning,
    /// How caching is reported.
    Cache,
    /// The model accepts images.
    ImageInput,
    /// The largest output the model will produce, in tokens.
    MaxOutput,
}

impl Field {
    /// Every field, in the order a capability record declares them.
    pub const ALL: &'static [Self] = &[
        Self::Tools,
        Self::ParallelTools,
        Self::StreamingTools,
        Self::StrictSchema,
        Self::JsonMode,
        Self::Reasoning,
        Self::Cache,
        Self::ImageInput,
        Self::MaxOutput,
    ];

    /// The name `docs/providers.md` and the report use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tools => "tools",
            Self::ParallelTools => "parallel_tools",
            Self::StreamingTools => "streaming_tools",
            Self::StrictSchema => "strict_schema",
            Self::JsonMode => "json_mode",
            Self::Reasoning => "reasoning_field",
            Self::Cache => "cache_fields",
            Self::ImageInput => "image_input",
            Self::MaxOutput => "max_output",
        }
    }

    /// The value `capability` carries for this field, rendered for the report.
    ///
    /// A boolean prints `yes` or `no`, the two enums print their own label, and
    /// the limit prints its number. The rendering is display only: a value is
    /// never re-read as configuration.
    #[must_use]
    pub fn value(self, capability: &Capability) -> String {
        match self {
            Self::Tools => String::from(if capability.tools.enabled {
                "yes"
            } else {
                "no"
            }),
            Self::ParallelTools => String::from(if capability.tools.parallel {
                "yes"
            } else {
                "no"
            }),
            Self::StreamingTools => String::from(if capability.tools.streaming {
                "yes"
            } else {
                "no"
            }),
            Self::StrictSchema => String::from(if capability.strict_schema {
                "yes"
            } else {
                "no"
            }),
            Self::JsonMode => String::from(if capability.json_mode { "yes" } else { "no" }),
            Self::Reasoning => capability.reasoning.label().to_owned(),
            Self::Cache => capability.cache.label().to_owned(),
            Self::ImageInput => String::from(if capability.image_input { "yes" } else { "no" }),
            Self::MaxOutput => capability.max_output.to_string(),
        }
    }
}

/// Where a capability value came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provenance {
    /// A fixture behind the row demonstrated it.
    Measured,
    /// Nobody measured it, so it is [`Capability::unproven`]'s conservative
    /// value.
    Default,
}

impl Provenance {
    /// The word the report prints.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::Default => "default",
        }
    }
}

impl fmt::Display for Provenance {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// The capability record an adapter uses, and which fields a fixture measured.
///
/// The two travel together so a caller cannot read a default as a measurement:
/// a record with an empty `measured` list is [`Quirks::conservative`], and every
/// field of a partially measured record that is not listed keeps the
/// conservative value. The conformance suite checks that last property for
/// every published row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quirks {
    capability: Capability,
    measured: &'static [Field],
}

impl Quirks {
    /// The conservative record: every field is a default.
    #[must_use]
    pub const fn conservative() -> Self {
        Self {
            capability: Capability::unproven(),
            measured: &[],
        }
    }

    /// A record whose `measured` fields are backed by a fixture.
    ///
    /// Every field *not* listed must carry [`Capability::unproven`]'s value, so
    /// an unmeasured cell never reads as a measurement. The constructor cannot
    /// enforce that at compile time, so the conformance suite asserts it for
    /// every row it publishes.
    #[must_use]
    pub const fn measured(capability: Capability, measured: &'static [Field]) -> Self {
        Self {
            capability,
            measured,
        }
    }

    /// The record the adapter reads.
    #[must_use]
    pub const fn capability(&self) -> Capability {
        self.capability
    }

    /// The fields a fixture measured.
    #[must_use]
    pub const fn measured_fields(&self) -> &'static [Field] {
        self.measured
    }

    /// Where `field` comes from.
    #[must_use]
    pub fn provenance(&self, field: Field) -> Provenance {
        if self.measured.contains(&field) {
            Provenance::Measured
        } else {
            Provenance::Default
        }
    }
}

/// The capability records a provider knows, by model name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CapabilityTable {
    entries: BTreeMap<String, Capability>,
}

impl CapabilityTable {
    /// An empty table. Every model lookup refuses.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same table with one more record.
    #[must_use]
    pub fn with(mut self, model: impl Into<String>, capability: Capability) -> Self {
        self.entries.insert(model.into(), capability);
        self
    }

    /// Add a record.
    pub fn insert(&mut self, model: impl Into<String>, capability: Capability) {
        self.entries.insert(model.into(), capability);
    }

    /// The record for `model`, when the table has one.
    #[must_use]
    pub fn get(&self, model: &str) -> Option<Capability> {
        self.entries.get(model).copied()
    }

    /// Every model the table knows, in order.
    pub fn models(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// How many records the table holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the table holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Bounded, CacheReporting, Capability, CapabilityTable, Feature, Field, Provenance, Quirks,
        Reasoning,
    };

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_minimal_record_supports_nothing() -> Fallible {
        let minimal = Capability::minimal();
        assert!(
            minimal.missing().len() == Feature::all().len(),
            "a minimal record must refuse every feature"
        );
        assert!(!minimal.supports(Feature::Tools));
        Ok(())
    }

    #[test]
    fn an_unproven_record_keeps_tools_and_streaming_on() -> Fallible {
        let unproven = Capability::unproven();
        assert!(unproven.supports(Feature::Tools));
        assert!(unproven.supports(Feature::StreamingTools));
        // Everything else is the safe direction, and each of these is a
        // refusal the adapter can produce before a byte is sent.
        for feature in [
            Feature::ParallelTools,
            Feature::StrictSchema,
            Feature::JsonMode,
            Feature::Reasoning,
            Feature::Cache,
            Feature::ImageInput,
        ] {
            assert!(!unproven.supports(feature), "{feature} is on");
        }
        // The floor is the one `minimal` already carries: one number means
        // "nobody measured this", and a second floor would drift from it.
        assert_eq!(unproven.max_output, Capability::minimal().max_output);
        assert_eq!(unproven.max_output, 4_096);
        Ok(())
    }

    #[test]
    fn a_reference_record_supports_everything() -> Fallible {
        let reference = Capability::reference();
        assert!(
            reference.missing().is_empty(),
            "a reference record must refuse nothing: {:?}",
            reference.missing()
        );
        Ok(())
    }

    #[test]
    fn streaming_and_parallel_tools_imply_tools() -> Fallible {
        let mut record = Capability::reference();
        record.tools.enabled = false;
        assert!(!record.supports(Feature::Tools));
        assert!(!record.supports(Feature::ParallelTools));
        assert!(!record.supports(Feature::StreamingTools));
        Ok(())
    }

    #[test]
    fn reasoning_and_cache_are_read_from_their_enums() -> Fallible {
        let mut record = Capability::minimal();
        assert!(!record.supports(Feature::Reasoning));
        assert!(!record.supports(Feature::Cache));
        record.reasoning = Reasoning::Budget;
        record.cache = CacheReporting::Explicit;
        assert!(record.supports(Feature::Reasoning));
        assert!(record.supports(Feature::Cache));
        assert_eq!(Reasoning::None.label(), "n/a");
        assert_eq!(CacheReporting::None.label(), "no");
        Ok(())
    }

    #[test]
    fn every_feature_has_a_distinct_label() -> Fallible {
        let mut labels: Vec<&str> = Feature::all().iter().map(|f| f.label()).collect();
        let count = labels.len();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), count, "two features share a label");
        Ok(())
    }

    #[test]
    fn every_field_has_a_line_and_a_distinct_label() -> Fallible {
        // The report walks `Field::ALL`, so a capability field with no variant
        // here is a value an operator never sees. Nine cells, nine lines.
        assert_eq!(Field::ALL.len(), 9);
        let mut labels: Vec<&str> = Field::ALL.iter().map(|field| field.label()).collect();
        let count = labels.len();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), count, "two fields share a label");
        let record = Capability::unproven();
        for field in Field::ALL {
            assert!(
                !field.value(&record).is_empty(),
                "{} has no value",
                field.label()
            );
        }
        Ok(())
    }

    #[test]
    fn a_conservative_record_marks_every_field_as_a_default() -> Fallible {
        let quirks = Quirks::conservative();
        assert_eq!(quirks.capability(), Capability::unproven());
        assert_eq!(quirks.measured_fields(), []);
        for field in Field::ALL {
            assert_eq!(
                quirks.provenance(*field),
                Provenance::Default,
                "{} is marked measured with no fixture",
                field.label()
            );
        }
        assert_eq!(Provenance::Default.label(), "default");
        assert_eq!(Provenance::Measured.label(), "measured");
        Ok(())
    }

    #[test]
    fn a_measured_field_is_the_only_one_not_marked_default() -> Fallible {
        let quirks = Quirks::measured(
            Capability::unproven(),
            &[Field::Tools, Field::StreamingTools],
        );
        assert_eq!(quirks.provenance(Field::Tools), Provenance::Measured);
        assert_eq!(
            quirks.provenance(Field::StreamingTools),
            Provenance::Measured
        );
        assert_eq!(quirks.provenance(Field::Cache), Provenance::Default);
        assert_eq!(quirks.measured_fields().len(), 2);
        Ok(())
    }

    #[test]
    fn an_output_limit_is_bounded_and_says_whether_it_was() -> Fallible {
        let record = Capability::reference();
        assert_eq!(
            record.bound_max_output(1_000),
            Bounded {
                value: 1_000,
                clamped: false
            }
        );
        assert_eq!(
            record.bound_max_output(200_000),
            Bounded {
                value: 16_384,
                clamped: true
            }
        );
        Ok(())
    }

    #[test]
    fn the_table_refuses_a_model_it_does_not_hold() -> Fallible {
        let table = CapabilityTable::new().with("known", Capability::reference());
        assert!(table.get("known").is_some());
        assert!(table.get("unknown").is_none());
        assert_eq!(table.models().collect::<Vec<_>>(), vec!["known"]);
        Ok(())
    }
}
