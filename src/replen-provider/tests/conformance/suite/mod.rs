//! The suite: run every fixture, admit or refuse each provider, publish the
//! matrix.
//!
//! Three claims, and each is a test in this module rather than a sentence in a
//! document:
//!
//! 1. **Every fixture passes.** [`admit`] runs a provider's recordings through
//!    the real adapter and answers with the number that did, or a [`Refusal`]
//!    naming every quirk that did not.
//! 2. **A provider that fails one is refused.** That is what [`Refusal`] is for,
//!    and `a_provider_that_fails_a_fixture_is_refused` builds one on purpose so
//!    the refusal is proved rather than assumed.
//! 3. **The published matrix is the fixtures' output.** [`matrix::render`]
//!    renders the table by running the fixtures, and
//!    `the_published_matrix_is_generated_from_the_fixtures` compares it with the
//!    block in `docs/providers.md`. A hand-edited cell, a new provider with no
//!    fixture, and a fixture that stopped passing are all the same red test.
//! 4. **The verdict a binary links is this suite's verdict.**
//!    `replen_base::replen_provider::conformance` publishes one row per provider, and
//!    `conformance_the_published_verdict_is_what_the_fixtures_say` fails when a
//!    row's verdict, protocol or existence disagrees with what running the
//!    fixtures produced. That is what makes the record a measurement rather
//!    than a name comparison; `conformance_proven_is_not_a_permission` proves
//!    the measurement no longer decides admission.

mod matrix;
mod providers;

pub use matrix::{BEGIN, END, render};
pub use providers::{Cell, Fixture, MODEL, PROVIDERS, Provider, Quirk};

use replen_base::replen_provider::{CompletionRequest, Error, Event, Provider as _};

/// What running one fixture produced.
pub enum Verdict {
    /// The adapter produced exactly what the quirk declares.
    Handled,
    /// It did not, and here is what it did instead.
    Failed(String),
}

/// Why a provider may not be used.
pub struct Refusal {
    /// The provider's name, as the matrix spells it.
    pub provider: &'static str,
    /// Every fixture that failed, with what the adapter did instead.
    pub failures: Vec<(Quirk, String)>,
    /// Whether the refusal is "there is nothing to prove it with" rather than
    /// "it failed".
    pub unproven: bool,
}

impl core::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.unproven {
            return write!(
                formatter,
                "provider `{}` has no conformance fixture, so it is refused at \
                 startup rather than run unproven",
                self.provider
            );
        }
        write!(
            formatter,
            "provider `{}` failed {} conformance fixture(s), so it is refused at \
             startup:",
            self.provider,
            self.failures.len()
        )?;
        for (quirk, why) in &self.failures {
            write!(formatter, "\n  {} ({}): {why}", quirk.key(), quirk.bullet())?;
        }
        Ok(())
    }
}

/// Every cell of `provider`, in the matrix's column order.
pub fn cells(provider: &Provider) -> Vec<(Quirk, Cell)> {
    Quirk::ALL
        .iter()
        .map(|quirk| (*quirk, provider.cell(*quirk)))
        .collect()
}

/// Run every fixture `provider` has, and refuse it if one fails or if it has
/// none.
///
/// # Errors
///
/// [`Refusal`] naming the provider, and either every quirk that failed or the
/// fact that there was nothing to prove it with.
pub fn admit(provider: &Provider) -> Result<usize, Refusal> {
    admit_cells(provider, &cells(provider))
}

/// [`admit`], over an explicit cell list, so a test can hand in one that fails.
///
/// # Errors
///
/// As [`admit`].
pub fn admit_cells(provider: &Provider, cells: &[(Quirk, Cell)]) -> Result<usize, Refusal> {
    let mut proven = 0_usize;
    let mut failures = Vec::new();
    for (quirk, cell) in cells {
        let Cell::Proven(fixture) = cell else {
            continue;
        };
        proven = proven.saturating_add(1);
        if let Verdict::Failed(why) = verify(provider, fixture) {
            failures.push((*quirk, why));
        }
    }
    if !failures.is_empty() {
        return Err(Refusal {
            provider: provider.name,
            failures,
            unproven: false,
        });
    }
    if proven == 0 {
        return Err(Refusal {
            provider: provider.name,
            failures: Vec::new(),
            unproven: true,
        });
    }
    Ok(proven)
}

/// Run one fixture through the provider's real adapter.
pub fn verify(provider: &Provider, fixture: &Fixture) -> Verdict {
    let adapter = provider.adapter(fixture);
    let request = CompletionRequest::new(MODEL).with_tools(providers::tools());
    match fixture {
        Fixture::Turn { expected, .. } => match adapter.complete(&request) {
            Ok(got) if &got == expected => Verdict::Handled,
            Ok(got) => Verdict::Failed(format!("expected {expected:?}, got {got:?}")),
            Err(error) => Verdict::Failed(format!("the turn was refused: {error}")),
        },
        Fixture::MidStream { status, text, .. } => {
            let mut stream = match adapter.stream(&request) {
                Ok(stream) => stream,
                Err(error) => {
                    return Verdict::Failed(format!("the stream was refused: {error}"));
                }
            };
            let mut seen = String::new();
            let mut failure = None;
            for item in &mut stream {
                match item {
                    Ok(Event::Text { fragment }) => seen.push_str(&fragment),
                    Ok(_) => {}
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            match failure {
                Some(Error::Server { status: got, .. }) if got == *status && seen == *text => {
                    Verdict::Handled
                }
                Some(other) => Verdict::Failed(format!(
                    "expected a {status} failure after `{text}`, got {other:?} after `{seen}`"
                )),
                None => Verdict::Failed(format!(
                    "the stream ended after `{seen}` without the failure it must report"
                )),
            }
        }
        Fixture::Refusal(want) => match adapter.stream(&request) {
            Ok(_) => Verdict::Failed(String::from(
                "the request was accepted, so the refusal was not proved",
            )),
            Err(got) if &got == want => Verdict::Handled,
            Err(got) => Verdict::Failed(format!("expected {want:?}, got {got:?}")),
        },
    }
}

type Fallible = Result<(), Box<dyn std::error::Error>>;

// ------------------------------------------------------------------- tests

#[test]
fn conformance_every_provider_answers_every_fixture_it_has() -> Fallible {
    let mut total = 0_usize;
    for provider in PROVIDERS {
        // A row with no adapter is covered by
        // `a_provider_with_no_adapter_is_unproven_and_refused`: it has nothing
        // to run, and admitting it is a refusal rather than a pass.
        if !provider.has_adapter() {
            continue;
        }
        match admit(provider) {
            Ok(proven) => total = total.saturating_add(proven),
            Err(refusal) => return Err(refusal.to_string().into()),
        }
    }
    assert!(
        total >= Quirk::ALL.len(),
        "the suite ran {total} fixtures, which is fewer than the {} quirks",
        Quirk::ALL.len()
    );
    Ok(())
}

#[test]
fn conformance_every_quirk_has_a_fixture_somewhere() {
    // A quirk column that is empty is a quirk nobody proved. That is allowed
    // for a protocol that cannot produce it, but not for the suite as a whole.
    for quirk in Quirk::ALL {
        let proven = PROVIDERS
            .iter()
            .filter(|provider| matches!(provider.cell(*quirk), Cell::Proven(_)))
            .count();
        assert!(
            proven > 0,
            "no provider has a fixture for `{}`: {}",
            quirk.key(),
            quirk.bullet()
        );
    }
}

#[test]
fn conformance_a_provider_that_fails_a_fixture_is_refused_at_startup() -> Fallible {
    // A provider record that claims one quirk, with a fixture that does not
    // show it: the adapter answers a plain turn, so a tool turn was expected.
    let broken = Provider {
        name: "broken",
        protocol: replen_base::replen_provider::Protocol::ChatCompletions,
        note: "a fixture that must fail",
        calls: providers::Calls {
            ids: true,
            serialises: true,
            omits_arguments: true,
        },
        reports_reasoning: false,
        reasoning: replen_base::replen_provider::Reasoning::None,
        cache: providers::CacheShape::None,
        stream: providers::Stream {
            lies_about_stop: true,
            keepalives: true,
        },
        double_counts_cache: false,
    };
    let cells = [(
        Quirk::StopReasonAfterToolCalls,
        Cell::Proven(Fixture::Turn {
            body: [
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
                "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            ]
            .concat(),
            expected: providers::answer("hi", replen_base::replen_provider::TurnEnd::ToolCalls),
        }),
    )];
    let Err(refusal) = admit_cells(&broken, &cells) else {
        return Err("a provider whose fixture failed was admitted".into());
    };
    assert_eq!(refusal.provider, "broken");
    assert_eq!(refusal.failures.len(), 1);
    assert_eq!(
        refusal.failures.first().map(|(quirk, _)| *quirk),
        Some(Quirk::StopReasonAfterToolCalls)
    );
    let message = refusal.to_string();
    assert!(message.contains("refused at startup"), "{message}");
    assert!(message.contains("stop"), "{message}");
    Ok(())
}

#[test]
fn conformance_a_provider_with_no_fixture_is_unproven_and_refused() -> Fallible {
    // A provider whose cells are all holes is refused as unproven rather than
    // assumed; the matrix renders those cells as dashes.
    let provider = PROVIDERS
        .iter()
        .find(|provider| provider.name == "Gemini")
        .ok_or("the matrix must keep the Gemini row")?;
    let Err(refusal) = admit_cells(provider, &[]) else {
        return Err("a provider with no fixture was admitted".into());
    };
    assert!(refusal.unproven, "the refusal must say nothing proved it");
    assert!(refusal.to_string().contains("no conformance fixture"));
    Ok(())
}

#[test]
fn conformance_the_published_verdict_is_what_the_fixtures_say() -> Fallible {
    // The table in `replen_base::replen_provider::conformance` is what a binary links, so it is
    // the one place a wrong claim would reach a user instead of a test. This is
    // the proof that it is not wrong: every row's verdict is the verdict this
    // suite gets by running the fixtures, and the two row sets are the same set.
    for record in replen_base::replen_provider::conformance::RECORDS {
        if record.verdict == replen_base::replen_provider::conformance::Verdict::Scripted {
            // A scripted transport has no wire, so the matrix has no row for it
            // and there is nothing to run. Its absence from `PROVIDERS` below is
            // the check.
            continue;
        }
        let provider = PROVIDERS
            .iter()
            .find(|provider| provider.name == record.name)
            .ok_or_else(|| {
                format!(
                    "the conformance table names `{}`, which has no fixtures",
                    record.name
                )
            })?;
        let protocol = provider.has_adapter().then_some(provider.protocol);
        assert_eq!(
            record.protocol, protocol,
            "`{}`: the table's protocol is not the one its fixtures speak",
            record.name
        );
        let verdict = match admit(provider) {
            Ok(_) => replen_base::replen_provider::conformance::Verdict::Proven,
            Err(refusal) if refusal.unproven => {
                replen_base::replen_provider::conformance::Verdict::Unproven
            }
            Err(_) => replen_base::replen_provider::conformance::Verdict::Failed,
        };
        assert_eq!(
            record.verdict, verdict,
            "`{}`: the table says {:?} and the fixtures say {verdict:?}",
            record.name, record.verdict
        );
    }
    for provider in PROVIDERS {
        replen_base::replen_provider::conformance::record(provider.name).ok_or_else(|| {
            format!(
                "`{}` has fixtures and no row in the conformance table",
                provider.name
            )
        })?;
    }
    Ok(())
}

#[test]
fn conformance_a_measured_field_has_a_fixture_behind_it() -> Fallible {
    // `Record::quirks` is what `replen models explain --provider` prints as
    // `measured`, so two things must hold for every published row and both are
    // checked here, field by field:
    //
    // 1. a field marked `measured` has a matrix cell that demonstrates it, and
    //    a field the matrix cannot demonstrate is `default`;
    // 2. the value printed for a measured field is the value its fixtures
    //    declare, not merely a value parked beside them. A row that claims
    //    `reasoning budget` for a provider whose wire takes an effort is red,
    //    even though a reasoning fixture exists.
    //
    // The second half is the whole point of ADR-0011 decision 4: the table is
    // evidence, and evidence a fixture contradicts is not evidence.
    use replen_base::replen_provider::capability::{Capability, Field, Provenance, ToolSupport};

    let conservative = Capability::unproven();
    for record in replen_base::replen_provider::conformance::RECORDS {
        if record.verdict == replen_base::replen_provider::conformance::Verdict::Scripted {
            // A scripted transport has no matrix row; its record is the
            // conservative one and is checked by its own unit test.
            continue;
        }
        let provider = PROVIDERS
            .iter()
            .find(|provider| provider.name == record.name)
            .ok_or_else(|| format!("`{}` has no fixtures", record.name))?;
        // The control a provider takes and the reasoning fixture it carries are
        // the same fact stated twice; a row that declared one without the other
        // would be a claim nothing demonstrates.
        assert_eq!(
            provider.reasoning.is_supported(),
            provider.reports_reasoning,
            "`{}`: the declared reasoning control and its reasoning fixtures disagree",
            provider.name
        );
        if record.verdict != replen_base::replen_provider::conformance::Verdict::Proven {
            continue;
        }
        let proven = |quirk: Quirk| matches!(provider.cell(quirk), Cell::Proven(_));
        let tool_turn = proven(Quirk::StopReasonAfterToolCalls)
            || proven(Quirk::MissingToolArguments)
            || proven(Quirk::NullToolArguments)
            || proven(Quirk::SerializedParallelCalls);
        // What this provider's fixtures declare the record must be. Every cell
        // a fixture does not measure keeps the conservative value, so a default
        // can never be read as a measurement either.
        let expected = Capability {
            tools: ToolSupport {
                enabled: tool_turn,
                parallel: proven(Quirk::SerializedParallelCalls),
                streaming: tool_turn,
            },
            strict_schema: false,
            json_mode: false,
            reasoning: provider.reasoning,
            cache: provider.cache.reporting(),
            image_input: false,
            max_output: conservative.max_output,
        };
        let capability = record.quirks.capability();
        for field in Field::ALL {
            let measured = record.quirks.provenance(*field) == Provenance::Measured;
            let supported = match field {
                // A tool turn's fixtures prove both that the wire carries calls
                // and that it streams them.
                Field::Tools | Field::StreamingTools => tool_turn,
                Field::ParallelTools => proven(Quirk::SerializedParallelCalls),
                Field::Reasoning => {
                    proven(Quirk::ReasoningInsideOutput) || proven(Quirk::ReasoningSeparate)
                }
                Field::Cache => {
                    proven(Quirk::CacheReported)
                        || proven(Quirk::CacheUnreported)
                        || proven(Quirk::CacheDoubleCounted)
                }
                // No fixture in this suite measures these, so no row may claim
                // it. A row that did would need the fixture first.
                Field::StrictSchema | Field::JsonMode | Field::ImageInput | Field::MaxOutput => {
                    false
                }
            };
            assert_eq!(
                measured,
                supported,
                "`{}`: {} is measured={measured} and fixture-backed={supported}",
                record.name,
                field.label()
            );
            let got = field.value(&capability);
            if measured {
                assert_eq!(
                    got,
                    field.value(&expected),
                    "`{}`: {} claims `{got}`, which its fixtures do not declare",
                    record.name,
                    field.label()
                );
            } else {
                assert_eq!(
                    got,
                    field.value(&conservative),
                    "`{}`: {} is a default but not the conservative value",
                    record.name,
                    field.label()
                );
            }
        }
    }
    Ok(())
}

#[test]
fn conformance_proven_is_not_a_permission() -> Fallible {
    // What replaced `runnable`: the verdict is a measurement and decides
    // nothing. A proved provider and an unproved one are both admitted when
    // their catalogue kind and the approved list admit them; only a failing
    // fixture refuses, and that is proved in `replen_base::replen_provider::admission`'s own
    // tests because the published table has no `Failed` row.
    let proven = replen_base::replen_provider::admit(
        "Anthropic",
        Some(replen_base::replen_provider::AdapterKind::Anthropic),
        &[String::from("Anthropic")],
    )?;
    assert_eq!(
        proven.verdict,
        replen_base::replen_provider::conformance::Verdict::Proven
    );
    let unproven = replen_base::replen_provider::admit(
        "Groq",
        Some(replen_base::replen_provider::AdapterKind::Local),
        &[String::from("Groq")],
    )?;
    assert_eq!(
        unproven.verdict,
        replen_base::replen_provider::conformance::Verdict::Unproven
    );
    assert_eq!(
        unproven.capability(),
        replen_base::replen_provider::Capability::unproven(),
        "a provider with no fixture gets the conservative record"
    );
    Ok(())
}

#[test]
fn conformance_the_published_matrix_is_generated_from_the_fixtures() -> Fallible {
    let published = matrix::published()?;
    let generated = render();
    if matrix::normalize(published) == matrix::normalize(&generated) {
        return Ok(());
    }
    Err(format!(
        "docs/providers.md's quirk matrix is not what the fixtures produce.\n\
         The block between `{BEGIN}` and `{END}` is generated: replace it with\n\n{generated}\n\n\
         and change the fixtures, not the table, if a cell is wrong."
    )
    .into())
}
