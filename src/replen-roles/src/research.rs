//! What a plan says it researched, and the rules that make it evidence.
//!
//! A plan may be written without research: an offline machine, a throttled
//! source and a topic with no literature are all ordinary. What a plan may not
//! do is leave a reader guessing which of them happened. So the record is three
//! lists and one optional sentence, and each answers a question the reader would
//! otherwise have to ask the model:
//!
//! | key | the question it answers |
//! |---|---|
//! | `searches` | what was asked, who answered, who did not, and how much came back |
//! | `findings` | what the reading changed, and why |
//! | `gaps` | what was looked for and not found |
//! | `skipped` | why the plan did not research at all |
//!
//! # A finding is a mechanism, not a mention
//!
//! `{ claim, source: { identifier, accessed_at }, mechanism, verdict }`, and the
//! verdict is one of [`VERDICTS`]: `adopt`, `reject` - which carries a reason
//! from [`REASONS`] - or `gap`. A finding with no `mechanism` is refused,
//! because "there is a project called X" is not a finding about anything: it
//! does not say what X does, whether that is our problem, or what it costs.
//!
//! The `source` is the pair a reader needs to check the claim: the identifier
//! the source published and the instant the bytes behind it were read. A
//! citation without an `accessed_at` is a memory, not a source, and it is
//! refused as one. Both travel out of `replen-research` with every item it returns
//! (`research.search`'s payload), so a plan copies the pair rather than
//! inventing one; that crate's own test holds it to carrying both.
//!
//! # A search that returns nothing is a gap, not an absence
//!
//! A search with `returned: 0` needs a `gaps` entry naming that query. "No prior
//! art exists" is almost never true, and a search that found nothing is evidence
//! that the query was wrong - which is a fact a plan can state and a claim it
//! cannot make.
//!
//! When a source *failed*, its name and typed reason travel in `degraded`, and
//! the gap must name it. A throttled source is degraded, not empty: a gap that
//! reads "nothing was published on this" while a source was down is the exact
//! defect `X7.8`'s degradation reporting exists to prevent, and reading it as
//! "nothing found" would turn a partial answer into a false absence.
//!
//! # Why the shape is declared here
//!
//! This crate owns every role's output contract, so the plan's research record
//! is declared beside the steps it belongs to, in the same JSON subset
//! [`crate::replen_roles::schema`] enforces. The shape the schema can state - the required
//! keys, the closed verdict and reason sets - is enforced by the walk. The
//! meaning the subset cannot state is [`check`], which runs after the walk:
//! non-blank text, a `reject` that names its reason, an empty search that names
//! its gap, a degraded source the gap names. One list backs both halves, so the
//! schema and the check cannot drift apart.
//!
//! The `reject`-needs-a-reason rule is in the check rather than in an `anyOf`
//! in the schema on purpose. The subset's `anyOf` reports the *first* failing
//! alternative, so a finding with an invented verdict was refused with "the
//! required key `reason` is missing" - a complaint about the wrong key, in a
//! report whose real defect the walk had already found. A model fixes what it is
//! told; telling it the wrong thing costs a turn.

use serde_json::{Value, json};

use crate::replen_roles::schema::SchemaError;

/// The verdicts a finding may carry, in the order the skill names them.
///
/// `adopt` is a mechanism this plan will use; `reject` is one it will not, with
/// a reason from [`REASONS`]; `gap` is something the source could not settle.
pub const VERDICTS: [&str; 3] = ["adopt", "reject", "gap"];

/// The three reasons a `reject` verdict may give.
///
/// Closed on purpose, and it is the whole judgement the item asks for: a
/// mechanism we reject either solves a different problem, costs more than it
/// saves, or is what this tree already does under another name. A fourth reason
/// is a sentence that decides nothing, and a plan that cannot pick one of the
/// three has not understood what it read.
pub const REASONS: [&str; 3] = [
    "different-problem",
    "costs-more-than-it-saves",
    "already-done",
];

/// The schema of the plan's `research` object.
///
/// `searches` and `gaps` are required even when empty, because an empty array is
/// a statement and a missing key is an omission: the difference between "I
/// looked and found nothing" and "I did not look" has to be readable.
pub(crate) fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "searches": {
                "type": "array",
                "description": "one entry per query that was sent, in the order they were sent",
                "items": search_schema()
            },
            "findings": {
                "type": "array",
                "description": "what the reading changed, one finding per mechanism",
                "items": finding_schema()
            },
            "gaps": {
                "type": "array",
                "description": "what was looked for and not found",
                "items": gap_schema()
            },
            "skipped": {
                "type": "string",
                "description": "why the plan did not research at all: no network, no time, \
                                or nothing to look up. Omit it when `searches` is not empty"
            }
        },
        "required": ["searches", "findings", "gaps"],
        "additionalProperties": false
    })
}

/// The schema of one search.
fn search_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {
                "type": "string",
                "description": "the words that were sent, not a paraphrase of them"
            },
            "sources_answered": {
                "type": "array",
                "description": "the sources that answered: crossref, openalex, arxiv",
                "items": { "type": "string" }
            },
            "degraded": {
                "type": "array",
                "description": "the sources that did not answer, each with its typed reason",
                "items": {
                    "type": "object",
                    "properties": {
                        "source": { "type": "string" },
                        "reason": {
                            "type": "string",
                            "description": "the typed reason the source gave, such as \
                                            research-unavailable or net.timeout"
                        }
                    },
                    "required": ["source", "reason"],
                    "additionalProperties": false
                }
            },
            "returned": {
                "type": "integer",
                "minimum": 0,
                "description": "how many works came back"
            }
        },
        "required": ["query", "sources_answered", "degraded", "returned"],
        "additionalProperties": false
    })
}

/// The schema of one finding.
fn finding_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "claim": {
                "type": "string",
                "description": "what the source says, in one sentence"
            },
            "source": {
                "type": "object",
                "description": "the anchor a reader checks the claim against",
                "properties": {
                    "identifier": {
                        "type": "string",
                        "description": "`doi:...`, `arxiv:...` or `openalex:...`, exactly as \
                                        `research.search` returned it"
                    },
                    "accessed_at": {
                        "type": "string",
                        "description": "the RFC 3339 instant the source was read, exactly as the \
                                        search returned it"
                    }
                },
                "required": ["identifier", "accessed_at"],
                "additionalProperties": false
            },
            "mechanism": {
                "type": "string",
                "description": "what the source does, named as the decision it would change"
            },
            "verdict": {
                "enum": VERDICTS,
                "description": "adopt, reject (with a `reason`) or gap"
            },            "reason": {
                "enum": REASONS,
                "description": "required for `reject`, refused for the other two verdicts"
            }
        },
        "required": ["claim", "source", "mechanism", "verdict"],
        "additionalProperties": false
    })
}

/// The schema of one gap.
fn gap_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {
                "type": "string",
                "description": "the query that found nothing"
            },
            "why": {
                "type": "string",
                "description": "what was missing: no source returned a work, or the source that \
                                would have answered did not"
            }
        },
        "required": ["query", "why"],
        "additionalProperties": false
    })
}

/// Check the meaning of a plan's research section, after its shape.
///
/// [`crate::replen_roles::OutputSchema::validate`] runs this for the plan role, after the
/// walk. It is public because the check is part of the plan contract rather
/// than an implementation detail: a consumer that reads a stored plan, without
/// a schema in hand, holds the record to the same rules.
///
/// Every refusal names the path of the value that is wrong, in the same
/// `$.research...` spelling the walk uses, so a model given one complaint can
/// fix it in one turn.
///
/// # Errors
///
/// [`SchemaError`] for a research section whose *meaning* is wrong: an empty
/// `searches` with no `skipped` reason, searches beside a `skipped` reason, a
/// blank query, claim, mechanism, identifier or timestamp, a search that
/// returned nothing with no gap naming it, and a gap that does not name a
/// source which did not answer. A section whose *shape* is wrong is refused by
/// the walk, which runs first; this function only reads what the walk has
/// already shaped.
pub fn check(report: &Value) -> Result<(), SchemaError> {
    let Some(research) = report.get("research").and_then(Value::as_object) else {
        return Ok(());
    };
    let searches = array(research.get("searches"));
    let findings = array(research.get("findings"));
    let gaps = array(research.get("gaps"));
    check_presence(searches, text(research.get("skipped")))?;
    check_searches(searches, gaps)?;
    check_findings(findings)?;
    check_gaps(gaps)
}

/// Whether the plan looked, and said so.
///
/// One of the two answers is required: searches, or the reason there are none.
/// A plan with neither leaves a reader unable to tell "I looked and found
/// nothing" from "I did not look", and that difference is the whole point of
/// the record.
fn check_presence(searches: &[Value], skipped: &str) -> Result<(), SchemaError> {
    if searches.is_empty() && skipped.is_empty() {
        return Err(SchemaError::at(
            "$.research",
            "the plan states what it researched: `searches` is empty, so `skipped` must name \
             why there were none (no network, no time, nothing to look up)",
        ));
    }
    if !searches.is_empty() && !skipped.is_empty() {
        return Err(SchemaError::at(
            "$.research.skipped",
            "the plan ran searches and also says it skipped research; keep the searches and \
             drop `skipped`, or drop the searches and say why there were none",
        ));
    }
    Ok(())
}

/// Each search: a query, the sources that failed, and a gap when nothing came
/// back.
fn check_searches(searches: &[Value], gaps: &[Value]) -> Result<(), SchemaError> {
    for (index, search) in searches.iter().enumerate() {
        let path = format!("$.research.searches[{index}]");
        let query = text(search.get("query"));
        if query.is_empty() {
            return Err(SchemaError::at(
                &format!("{path}.query"),
                "a search names the words it sent, so a later reader can send them again",
            ));
        }
        let degraded = array(search.get("degraded"));
        for (position, source) in degraded.iter().enumerate() {
            for key in ["source", "reason"] {
                if text(source.get(key)).is_empty() {
                    return Err(SchemaError::at(
                        &format!("{path}.degraded[{position}].{key}"),
                        "a degraded source is named with its typed reason; an unnamed failure \
                         reads as an empty result",
                    ));
                }
            }
        }
        if search.get("returned").and_then(Value::as_u64) != Some(0) {
            continue;
        }
        let Some(gap) = gap_for(gaps, query) else {
            return Err(SchemaError::at(
                &path,
                format!(
                    "the search for `{query}` returned nothing and no `gaps` entry names it; an \
                     empty result is a gap, never evidence that nothing exists"
                ),
            ));
        };
        check_gap_names_degraded(&path, query, degraded, gap)?;
    }
    Ok(())
}

/// A gap for a search that returned nothing names every source that failed.
///
/// This is the rule a degraded source exists for: "nothing was published on
/// this" is a claim about the literature, and a source that never answered did
/// not support it.
fn check_gap_names_degraded(
    path: &str,
    query: &str,
    degraded: &[Value],
    gap: &Value,
) -> Result<(), SchemaError> {
    let why = text(gap.get("why")).to_lowercase();
    for source in degraded {
        let name = text(source.get("source"));
        if name.is_empty() || why.contains(&name.to_lowercase()) {
            continue;
        }
        return Err(SchemaError::at(
            &format!("{path}.degraded"),
            format!(
                "the gap for `{query}` does not name `{name}`, which did not answer; a \
                 throttled source is degraded, not empty, and the gap has to say so"
            ),
        ));
    }
    Ok(())
}

/// Each finding: a claim, a mechanism, a cited pair, and a reason when it
/// rejects.
fn check_findings(findings: &[Value]) -> Result<(), SchemaError> {
    for (index, finding) in findings.iter().enumerate() {
        let path = format!("$.research.findings[{index}]");
        if text(finding.get("claim")).is_empty() {
            return Err(SchemaError::at(
                &format!("{path}.claim"),
                "a finding states the claim it makes, in one sentence",
            ));
        }
        if text(finding.get("mechanism")).is_empty() {
            return Err(SchemaError::at(
                &format!("{path}.mechanism"),
                "a finding names the mechanism it is about; \"there is a project called X\" is \
                 not a finding about anything",
            ));
        }
        let source = finding.get("source");
        for key in ["identifier", "accessed_at"] {
            if text(source.and_then(|source| source.get(key))).is_empty() {
                return Err(SchemaError::at(
                    &format!("{path}.source.{key}"),
                    "a finding cites the identifier and the instant it was read; a citation \
                     without both is a memory, not a source",
                ));
            }
        }
        if text(finding.get("verdict")) == "reject" && text(finding.get("reason")).is_empty() {
            return Err(SchemaError::at(
                &format!("{path}.reason"),
                "a `reject` finding names its `reason`: one of different-problem, \
                 costs-more-than-it-saves, already-done",
            ));
        }
    }
    Ok(())
}

/// Each gap: the query that found nothing, and why it found nothing.
fn check_gaps(gaps: &[Value]) -> Result<(), SchemaError> {
    for (index, gap) in gaps.iter().enumerate() {
        let path = format!("$.research.gaps[{index}]");
        for key in ["query", "why"] {
            if text(gap.get(key)).is_empty() {
                return Err(SchemaError::at(
                    &format!("{path}.{key}"),
                    "a gap names the query that found nothing and why it found nothing",
                ));
            }
        }
    }
    Ok(())
}

/// The gap whose `query` is `query`, compared trimmed and case-insensitively.
fn gap_for<'a>(gaps: &'a [Value], query: &str) -> Option<&'a Value> {
    gaps.iter()
        .find(|gap| text(gap.get("query")).to_lowercase() == query.trim().to_lowercase())
}

/// An array at `value`, or the empty slice when it is absent or not an array.
fn array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// The trimmed string at `value`, or `""` when it is absent or not a string.
fn text(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).map_or("", str::trim)
}

#[cfg(test)]
mod tests {
    use super::{REASONS, VERDICTS};
    use crate::replen_roles::capability::ReadCapability;
    use crate::replen_roles::role::{Role, RoleId};
    use crate::replen_roles::schema::Validated;
    use serde_json::{Value, json};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// A plan report with the given `research` section.
    ///
    /// The steps are the smallest graph the plan's own rules accept: one
    /// weight-1 slice, so a refusal below is about the research record and never
    /// about the step graph.
    fn plan_with(research: &Value) -> Value {
        json!({
            "steps": [{ "title": "compare the idea with the state of the art", "weight": 1 }],
            "notes": "the research record is the part under test",
            "research": research
        })
    }

    /// A search that asked one query and got `returned` works back.
    fn search(query: &str, returned: u64) -> Value {
        json!({
            "query": query,
            "sources_answered": ["crossref"],
            "degraded": [],
            "returned": returned
        })
    }

    /// A finding that cites one paper.
    fn finding(verdict: &str) -> Value {
        json!({
            "claim": "reflective prompt evolution mutates a population of prompts",
            "source": {
                "identifier": "arxiv:2507.19457",
                "accessed_at": "2026-11-28T21:00:00Z"
            },
            "mechanism": "a reflector rewrites the prompt from the trace of a failed attempt",
            "verdict": verdict
        })
    }

    fn validate(report: &Value) -> Result<Validated, Box<dyn std::error::Error>> {
        Ok(Role::of(RoleId::Plan)?.validate_output(report)?)
    }

    /// The refusal a report earns, or an error when it is accepted.
    ///
    /// Returning the refusal rather than panicking keeps a test that asserts on
    /// the wrong report failing with the report's own text.
    fn refused(report: &Value) -> Result<String, Box<dyn std::error::Error>> {
        match validate(report) {
            Ok(_) => Err(format!("the report was accepted: {report}").into()),
            Err(error) => Ok(error.to_string()),
        }
    }

    #[test]
    fn research_is_a_capability_of_its_own_and_only_the_plan_agent_holds_it() -> Fallible {
        // The item's rule: `research.read` is separate from `knowledge.read`
        // because one leaves the machine and the other does not, and the plan
        // agent is the one role that gains it.
        assert_ne!(
            ReadCapability::Research.name(),
            ReadCapability::KnowledgeRead.name()
        );
        let mut holders = Vec::new();
        for role in Role::all()? {
            if role.admit("research.read").is_ok() {
                holders.push(role.id().as_str());
            }
        }
        assert_eq!(holders, vec!["plan"]);
        // And the plan agent still holds everything it held before: one read is
        // added and nothing is taken away.
        for name in ["plan.write", "knowledge.read", "vault.read", "plan.read"] {
            assert_eq!(Role::of(RoleId::Plan)?.admit(name)?.name(), name);
        }
        Ok(())
    }

    #[test]
    fn a_plan_with_research_disabled_is_valid() -> Fallible {
        // An offline machine writes a plan like any other; it says so, and the
        // findings are optional because there are none.
        let disabled = plan_with(&json!({
            "searches": [],
            "findings": [],
            "gaps": [],
            "skipped": "the machine has no network"
        }));
        validate(&disabled)?;
        // What is refused is the omission: a plan with no searches and no
        // reason leaves a reader unable to tell "looked, found nothing" from
        // "did not look".
        let silent = plan_with(&json!({ "searches": [], "findings": [], "gaps": [] }));
        let refusal = refused(&silent)?;
        assert!(refusal.contains("`skipped` must name why"), "{refusal}");
        Ok(())
    }

    #[test]
    fn a_plan_that_says_only_that_it_skipped_is_refused() -> Fallible {
        // `skipped` adds to the three lists; it does not replace them. The
        // prompt said it replaced them, and the shape that sentence describes
        // is refused by the walk, before `check` ever sees the record: the
        // three lists are required keys, so a bare reason has no `searches`.
        let only_a_reason = plan_with(&json!({ "skipped": "the machine has no network" }));
        let refusal = refused(&only_a_reason)?;
        assert!(
            refusal.contains("the required key `searches` is missing"),
            "{refusal}"
        );
        // The shape the prompt now describes: the three lists, empty, and the
        // reason beside them.
        validate(&plan_with(&json!({
            "searches": [],
            "findings": [],
            "gaps": [],
            "skipped": "the machine has no network"
        })))?;
        Ok(())
    }

    #[test]
    fn a_research_finding_without_a_mechanism_is_refused() -> Fallible {
        // "There is a project called X" is not a finding about anything.
        let mut absent = finding("adopt");
        if let Some(object) = absent.as_object_mut() {
            object.remove("mechanism");
        }
        let report = plan_with(&json!({
            "searches": [search("reflective prompt evolution", 1)],
            "findings": [absent],
            "gaps": []
        }));
        let refusal = refused(&report)?;
        assert!(refusal.contains("mechanism"), "{refusal}");

        // A blank one is the same defect wearing a key.
        let mut blank = finding("adopt");
        blank["mechanism"] = Value::String("   ".to_owned());
        let report = plan_with(&json!({
            "searches": [search("reflective prompt evolution", 1)],
            "findings": [blank],
            "gaps": []
        }));
        let refusal = refused(&report)?;
        assert!(
            refusal.contains("not a finding about anything"),
            "{refusal}"
        );
        Ok(())
    }

    #[test]
    fn a_research_reject_without_a_reason_is_refused() -> Fallible {
        let report = plan_with(&json!({
            "searches": [search("reflective prompt evolution", 1)],
            "findings": [finding("reject")],
            "gaps": []
        }));
        let refusal = refused(&report)?;
        assert!(refusal.contains("reason"), "{refusal}");

        // Each of the three reasons is accepted, and a fourth is not.
        for reason in REASONS {
            let mut rejected = finding("reject");
            rejected["reason"] = Value::String(reason.to_owned());
            let report = plan_with(&json!({
                "searches": [search("reflective prompt evolution", 1)],
                "findings": [rejected],
                "gaps": []
            }));
            validate(&report)?;
        }
        let mut invented = finding("reject");
        invented["reason"] = Value::String("it feels wrong".to_owned());
        let report = plan_with(&json!({
            "searches": [search("reflective prompt evolution", 1)],
            "findings": [invented],
            "gaps": []
        }));
        let refusal = refused(&report)?;
        assert!(refusal.contains("reason"), "{refusal}");
        Ok(())
    }

    #[test]
    fn a_research_verdict_outside_the_closed_set_is_refused() -> Fallible {
        assert_eq!(VERDICTS, ["adopt", "reject", "gap"]);
        let report = plan_with(&json!({
            "searches": [search("anything", 1)],
            "findings": [finding("maybe")],
            "gaps": []
        }));
        let refusal = refused(&report)?;
        assert!(refusal.contains("maybe"), "{refusal}");
        Ok(())
    }

    #[test]
    fn a_research_search_that_returns_nothing_is_a_gap_not_an_absence() -> Fallible {
        // The nonsense query: no source returns a work for it, which is evidence
        // that the query was wrong, not that nothing exists.
        let unstated = plan_with(&json!({
            "searches": [search("zzzz two-layer sparse compression qqqq", 0)],
            "findings": [],
            "gaps": []
        }));
        let refusal = refused(&unstated)?;
        assert!(
            refusal.contains("never evidence that nothing exists"),
            "{refusal}"
        );

        let stated = plan_with(&json!({
            "searches": [search("zzzz two-layer sparse compression qqqq", 0)],
            "findings": [],
            "gaps": [{
                "query": "zzzz two-layer sparse compression qqqq",
                "why": "no source returned a work for these words; the query is the gap"
            }]
        }));
        validate(&stated)?;
        Ok(())
    }

    #[test]
    fn a_research_gap_names_a_degraded_source() -> Fallible {
        // One source answered and one was throttled. A gap that reads "nothing
        // was published on this" is false: OpenAlex never said.
        let throttled = |why: &str| {
            json!({
                "searches": [{
                    "query": "reflective prompt evolution",
                    "sources_answered": ["crossref"],
                    "degraded": [{ "source": "openalex", "reason": "research-unavailable" }],
                    "returned": 0
                }],
                "findings": [],
                "gaps": [{ "query": "reflective prompt evolution", "why": why }]
            })
        };
        let silent = plan_with(&throttled("no source returned a work for this query"));
        let refusal = refused(&silent)?;
        assert!(refusal.contains("openalex"), "{refusal}");
        assert!(refusal.contains("degraded, not empty"), "{refusal}");

        let named = plan_with(&throttled(
            "openalex did not answer (research-unavailable), so a zero result is not an absence",
        ));
        validate(&named)?;
        Ok(())
    }

    #[test]
    fn a_research_finding_cites_its_identifier_and_access_time() -> Fallible {
        // The pair a reader checks: no timestamp is a memory, no identifier is
        // a rumour.
        for key in ["identifier", "accessed_at"] {
            let mut uncited = finding("adopt");
            if let Some(source) = uncited["source"].as_object_mut() {
                source.remove(key);
            }
            let report = plan_with(&json!({
                "searches": [search("reflective prompt evolution", 1)],
                "findings": [uncited],
                "gaps": []
            }));
            let refusal = refused(&report)?;
            assert!(refusal.contains(key), "{key}: {refusal}");
        }
        let mut blank = finding("adopt");
        blank["source"]["accessed_at"] = Value::String(String::new());
        let report = plan_with(&json!({
            "searches": [search("reflective prompt evolution", 1)],
            "findings": [blank],
            "gaps": []
        }));
        let refusal = refused(&report)?;
        assert!(refusal.contains("memory, not a source"), "{refusal}");
        Ok(())
    }

    #[test]
    fn a_research_section_that_claims_both_a_search_and_a_skip_is_refused() -> Fallible {
        let report = plan_with(&json!({
            "searches": [search("reflective prompt evolution", 1)],
            "findings": [],
            "gaps": [],
            "skipped": "the machine has no network"
        }));
        let refusal = refused(&report)?;
        assert!(refusal.contains("drop `skipped`"), "{refusal}");
        Ok(())
    }

    #[test]
    fn a_plan_with_no_research_section_at_all_is_refused() -> Fallible {
        // The key is required: a plan that says nothing about what it looked at
        // is the "researched: yes" defect in its other form.
        let report = json!({
            "steps": [{ "title": "compare the idea with the state of the art", "weight": 1 }],
            "notes": "no research record"
        });
        let refusal = refused(&report)?;
        assert!(refusal.contains("research"), "{refusal}");
        Ok(())
    }
}
