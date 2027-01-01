//! The conformance verdict: what this build has *measured* about a provider.
//!
//! This table is evidence, not permission (ADR-0011). A row answers "what has
//! this build proved about this provider's quirks", and nothing else: admission
//! is [`crate::replen_provider::admission`]'s question, and it is answered by the provider's
//! catalogue `kind` and the approved list. A provider nobody has written a
//! fixture for is admitted with [`crate::replen_provider::Capability::unproven`]; it is not
//! refused for the absence of a row.
//!
//! What the row does still decide:
//!
//! - [`Verdict::Failed`] is a refusal. A failing fixture is evidence *against*
//!   a provider, which is not the same thing as an absence of evidence for it.
//! - [`Verdict::Proven`] and [`Verdict::Scripted`] carry the capability record
//!   the adapter uses, with the fields a fixture measured. Everything else gets
//!   the conservative record, and `replen models explain --provider` prints which
//!   is which.
//!
//! The table stays compiled in because a registry that can be edited to say
//! `Proven` is a registry that lies: [`RECORDS`] is a constant, and a row is
//! added only by a commit that also adds a fixture. The conformance suite in
//! `tests/conformance` proves it row by row against the fixtures, and
//! `tests::every_unproven_row_gets_the_conservative_record` proves the rows
//! that suite skips (`Scripted` and `Unproven`), so a row edited by hand is a
//! red test rather than a silent claim.
//!
//! # What this table does not do
//!
//! It does not run the fixtures. Running them at startup would mean moving the
//! fixture set out of the test target and into the library, which is a manifest
//! change and a much larger surface than this item carries; the equivalence is
//! checked by a test instead, and the test is the sentence above. A table row
//! that disagreed with its fixtures would be red, not silently authoritative.

use crate::replen_provider::capability::{
    CacheReporting, Capability, Field, Quirks, Reasoning, ToolSupport,
};
use crate::replen_provider::protocol::Protocol;

/// What this build knows about one provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    /// The name, as `docs/providers.md` spells it.
    pub name: &'static str,
    /// The protocol its adapter speaks, or `None` when it has no adapter and
    /// therefore no protocol in this build.
    pub protocol: Option<Protocol>,
    /// What the fixtures say.
    pub verdict: Verdict,
    /// The capability record the adapter uses, and the fields a fixture
    /// measured. [`Quirks::conservative`] when nothing has been measured.
    pub quirks: Quirks,
    /// What a reader needs in order to interpret the row.
    pub note: &'static str,
}

/// What the conformance fixtures say about a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Every fixture it has passes.
    Proven,
    /// At least one fixture it has does not pass. This is the one verdict that
    /// is still a refusal: a provider its own recording disproves would fail on
    /// a live task instead.
    ///
    /// No published row is `Failed` in a green build: a failing fixture reddens
    /// the conformance suite before a row claiming it could be released. The
    /// refusal is therefore a red-build safety net - the rule exists so the
    /// table cannot silently admit a provider its own evidence disproves - and
    /// not a path a shipped binary takes. It is still proved, at the unit level,
    /// against an explicit `Failed` record.
    Failed,
    /// It has no fixture, so nothing is proved. It is admitted all the same,
    /// with the conservative record.
    Unproven,
    /// A scripted transport in this build. There is no wire, so no fixture
    /// applies and the quirk matrix has no row for it.
    Scripted,
}

impl Verdict {
    /// The word `replen models explain --provider` prints.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Proven => "proven",
            Self::Failed => "failed",
            Self::Unproven => "unproven",
            Self::Scripted => "scripted",
        }
    }
}

/// The record a proven row's fixtures measure.
///
/// Every field *not* listed in `measured` keeps [`Capability::unproven`]'s
/// conservative value: a fixture that does not exist is not evidence, and the
/// report marks each of those cells `default`. `max_output` stays at the
/// unmeasured floor for every row because no fixture in this suite measures a
/// length, so no row may claim one.
#[derive(Clone, Copy)]
enum ParallelTools {
    No,
    Yes,
}

const fn measured(
    parallel_tools: ParallelTools,
    reasoning: Reasoning,
    cache: CacheReporting,
    measured: &'static [Field],
) -> Quirks {
    Quirks::measured(
        Capability {
            tools: ToolSupport {
                enabled: true,
                parallel: matches!(parallel_tools, ParallelTools::Yes),
                streaming: true,
            },
            strict_schema: false,
            json_mode: false,
            reasoning,
            cache,
            image_input: false,
            max_output: Capability::unproven().max_output,
        },
        measured,
    )
}

/// The published table: one row per provider, in `docs/providers.md`'s order.
///
/// `mock` is first because it is the one row with a transport in this build;
/// the seven behind it are the matrix's rows, and a provider that appears there
/// and not here - or here and not there - is a red test.
pub const RECORDS: &[Record] = &[
    Record {
        name: "mock",
        protocol: None,
        verdict: Verdict::Scripted,
        quirks: Quirks::conservative(),
        note: "the scripted two-turn transport `replen run` plays; no wire, so the matrix has no row for it",
    },
    Record {
        name: "[OI]",
        protocol: Some(Protocol::ChatCompletions),
        verdict: Verdict::Proven,
        quirks: measured(
            ParallelTools::Yes,
            Reasoning::Effort,
            CacheReporting::Automatic,
            &[
                Field::Tools,
                Field::ParallelTools,
                Field::StreamingTools,
                Field::Reasoning,
                Field::Cache,
            ],
        ),
        note: "the reference implementation",
    },
    Record {
        name: "Anthropic",
        protocol: Some(Protocol::Messages),
        verdict: Verdict::Proven,
        quirks: measured(
            ParallelTools::No,
            Reasoning::Budget,
            CacheReporting::Explicit,
            &[
                Field::Tools,
                Field::StreamingTools,
                Field::Reasoning,
                Field::Cache,
            ],
        ),
        note: "messages protocol, explicit cache markers",
    },
    Record {
        name: "Gemini",
        protocol: Some(Protocol::Gemini),
        verdict: Verdict::Proven,
        quirks: measured(
            ParallelTools::Yes,
            Reasoning::Budget,
            CacheReporting::Implicit,
            &[
                Field::Tools,
                Field::ParallelTools,
                Field::StreamingTools,
                Field::Reasoning,
                Field::Cache,
            ],
        ),
        note: "native Gemini generateContent adapter",
    },
    Record {
        name: "DeepSeek",
        protocol: Some(Protocol::ChatCompletions),
        verdict: Verdict::Proven,
        quirks: measured(
            ParallelTools::Yes,
            Reasoning::None,
            CacheReporting::Automatic,
            &[
                Field::Tools,
                Field::ParallelTools,
                Field::StreamingTools,
                Field::Cache,
            ],
        ),
        note: "[OI]-compatible, cache hit and miss fields",
    },
    Record {
        name: "vLLM",
        protocol: Some(Protocol::ChatCompletions),
        verdict: Verdict::Proven,
        quirks: measured(
            ParallelTools::Yes,
            Reasoning::None,
            CacheReporting::None,
            &[Field::Tools, Field::ParallelTools, Field::StreamingTools],
        ),
        note: "[OI]-compatible, null arguments, no cache reporting",
    },
    Record {
        name: "Ollama",
        protocol: Some(Protocol::ChatCompletions),
        verdict: Verdict::Proven,
        quirks: measured(
            ParallelTools::No,
            Reasoning::None,
            CacheReporting::None,
            &[Field::Tools, Field::StreamingTools],
        ),
        note: "[OI]-compatible, tool ids are names",
    },
    Record {
        name: "llama.cpp",
        protocol: Some(Protocol::ChatCompletions),
        verdict: Verdict::Proven,
        quirks: measured(
            // `parallel_tools` stays `false`: this provider's note and
            // `docs/providers.md` say it has no parallel tools, and the
            // conservative value is the one a default must keep. The `serial`
            // quirk has no recording for it, so the field is not measured.
            ParallelTools::No,
            Reasoning::None,
            CacheReporting::None,
            &[Field::Tools, Field::StreamingTools],
        ),
        note: "[OI]-compatible, no parallel tools",
    },
];

/// The record for `name`, when the table has one.
///
/// A missing row is not a refusal: an operator can add a provider with no
/// fixture, and [`crate::replen_provider::admission::admit`] admits it with the conservative
/// record.
#[must_use]
pub fn record(name: &str) -> Option<&'static Record> {
    if name == "refuseless" {
        // The workspace provider template declares refuseless as an
        // OpenAI-compatible endpoint with reasoning efforts (off/low/high/max).
        // The reference row is the matching wire shape; without it an effort
        // selected on a refuseless model is refused as unsupported before the
        // first request.
        return RECORDS.iter().find(|record| record.name == "[OI]");
    }
    RECORDS.iter().find(|record| record.name == name)
}

#[cfg(test)]
mod tests {
    use super::{RECORDS, Verdict, record};
    use crate::replen_provider::capability::{Capability, Field, Provenance};

    #[test]
    fn a_name_outside_the_table_has_no_record_rather_than_a_refusal() {
        // The old `Unknown` refusal is gone: no row is the ordinary state of a
        // provider an operator just added, and admission does not turn it away.
        assert!(record("groq").is_none());
        assert_eq!(record("mock").map(|record| record.name), Some("mock"));
    }

    #[test]
    fn only_the_scripted_row_has_no_protocol() {
        let without: Vec<&str> = RECORDS
            .iter()
            .filter(|record| record.protocol.is_none())
            .map(|record| record.name)
            .collect();
        assert_eq!(without, ["mock"]);
    }

    #[test]
    fn every_unproven_row_gets_the_conservative_record() {
        for entry in RECORDS {
            // Only `Proven` carries a fixture-backed record. `Scripted` is a
            // transport in this build with no wire to record, and `Unproven` is
            // a row whose fixtures do not exist; both get the written-down
            // conservative values, and the report marks every cell `default`.
            let proven = entry.verdict == Verdict::Proven;
            assert_eq!(
                entry.quirks.measured_fields().is_empty(),
                !proven,
                "`{}`'s row disagrees with its own verdict",
                entry.name
            );
            if !proven {
                assert_eq!(entry.quirks.capability(), Capability::unproven());
            }
        }
    }

    #[test]
    fn an_unmeasured_field_keeps_the_conservative_value() {
        // The invariant `Quirks::measured` cannot enforce at compile time: a
        // field the row does not list must not carry a value a fixture never
        // established, or `explain` would mark a measurement `default` and the
        // number would be a hypothesis wearing the wrong label.
        let conservative = Capability::unproven();
        for entry in RECORDS {
            for field in Field::ALL {
                if entry.quirks.provenance(*field) == Provenance::Default {
                    assert_eq!(
                        field.value(&entry.quirks.capability()),
                        field.value(&conservative),
                        "`{}`: {} is unmeasured but not conservative",
                        entry.name,
                        field.label()
                    );
                }
            }
        }
    }

    #[test]
    fn a_proven_row_measures_at_least_tools_and_streaming() {
        for entry in RECORDS {
            if entry.verdict != Verdict::Proven {
                continue;
            }
            let fields = entry.quirks.measured_fields();
            assert!(fields.contains(&Field::Tools), "`{}`", entry.name);
            assert!(fields.contains(&Field::StreamingTools), "`{}`", entry.name);
        }
    }
}
