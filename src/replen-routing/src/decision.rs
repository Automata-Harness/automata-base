//! The decision, its fallback chain, and the reason a reader can check.
//!
//! A [`Decision`] is the whole answer routing gives: the criteria it was asked
//! about, the models that survived in the order they will be tried, and every
//! candidate that did not survive with the reason it did not. That is three
//! facts where a function returning `Option<String>` would have one, and the
//! difference is what makes the choice auditable: "we used model X" is a fact
//! about the past, and "model X was first because its provider is approved
//! first and it is trusted with a weight-3 item, and model Y was rejected
//! because it has 32k of context" is a fact an operator can disagree with.
//!
//! # Why the reason is a value and not a sentence
//!
//! [`Reason`] is a closed enum, so a caller can match on it - a report that
//! wants to count "rejected for cost" reads a variant rather than parsing
//! prose - and [`Rejection::detail`] renders the one line a human reads.
//! [`Decision::explain`] assembles those lines into the report `replen models
//! explain` prints, and it is a pure function of the decision: same criteria,
//! same catalogue, same text, with no clock and no map iteration in it.
//!
//! # Why the chain is ordered by the approved list
//!
//! A role selects membership; the approved list decides precedence. Sorting by
//! cost, or by context, or by anything a decision could compute, would let
//! adding a cheap model silently move unrelated work onto it. Ordering by the
//! approved list is the owner's rule made structural - "synthetic first,
//! refuseless second" - and the role's own order breaks ties inside one
//! provider. A policy that can be read off one list is a policy an operator can
//! change without reading code.

use crate::replen_config::CostTier;

use crate::replen_routing::catalog::Route;
use crate::replen_routing::criteria::Criteria;
use crate::replen_routing::error::RouteError;

/// Why one candidate was not chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The role has no candidate list at all.
    RoleNotConfigured,
    /// The role names a model the catalogue does not hold.
    UnknownModel,
    /// The model's provider is not in the approved order.
    ProviderNotApproved {
        /// The provider the entry names.
        provider: String,
    },
    /// The item weighs more than the model is trusted with.
    TooLarge {
        /// The item's weight.
        size: u8,
        /// The largest weight the model accepts.
        max: u8,
    },
    /// The model's context is smaller than the work needs.
    ContextTooShort {
        /// What the work needs.
        needed: u32,
        /// What the model offers.
        available: u32,
    },
    /// The model is not known good for the work's language.
    LanguageUnsupported {
        /// The language that was asked for.
        language: String,
    },
    /// The work carries an image and the model does not read them.
    NoVision,
    /// The model is dearer than the work is worth.
    TooExpensive {
        /// The model's tier.
        tier: CostTier,
        /// The ceiling the criteria set.
        ceiling: CostTier,
    },
}

/// One rejected candidate: what it was, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejection {
    name: String,
    reason: Reason,
}

impl Rejection {
    /// The catalogue name of the model, or the role when no list exists.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Why it was rejected.
    #[must_use]
    pub const fn reason(&self) -> &Reason {
        &self.reason
    }

    /// The one line a human reads, without the name.
    #[must_use]
    pub fn detail(&self) -> String {
        match &self.reason {
            Reason::RoleNotConfigured => {
                String::from("no candidate list is configured for this role")
            }
            Reason::UnknownModel => {
                String::from("the role names it and the catalogue does not hold it")
            }
            Reason::ProviderNotApproved { provider } => {
                format!("provider `{provider}` is not in the approved order")
            }
            Reason::TooLarge { size, max } => {
                format!("trusted with items up to weight {max}, and this one weighs {size}")
            }
            Reason::ContextTooShort { needed, available } => {
                format!("{available} tokens of context, and the work needs {needed}")
            }
            Reason::LanguageUnsupported { language } => {
                format!("not known good for `{language}`")
            }
            Reason::NoVision => String::from("does not read images, and the work carries one"),
            Reason::TooExpensive { tier, ceiling } => {
                format!("costs the {tier} tier, and the ceiling is {ceiling}")
            }
        }
    }

    pub(crate) fn role_not_configured(role: &str) -> Self {
        Self {
            name: role.to_owned(),
            reason: Reason::RoleNotConfigured,
        }
    }

    pub(crate) fn unknown_model(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            reason: Reason::UnknownModel,
        }
    }

    pub(crate) fn provider_not_approved(name: &str, provider: &str) -> Self {
        Self {
            name: name.to_owned(),
            reason: Reason::ProviderNotApproved {
                provider: provider.to_owned(),
            },
        }
    }

    pub(crate) fn too_large(name: &str, size: u8, max: u8) -> Self {
        Self {
            name: name.to_owned(),
            reason: Reason::TooLarge { size, max },
        }
    }

    pub(crate) fn context_too_short(name: &str, needed: u32, available: u32) -> Self {
        Self {
            name: name.to_owned(),
            reason: Reason::ContextTooShort { needed, available },
        }
    }

    pub(crate) fn language_unsupported(name: &str, language: &str) -> Self {
        Self {
            name: name.to_owned(),
            reason: Reason::LanguageUnsupported {
                language: language.to_owned(),
            },
        }
    }

    pub(crate) fn no_vision(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            reason: Reason::NoVision,
        }
    }

    pub(crate) fn too_expensive(name: &str, tier: CostTier, ceiling: CostTier) -> Self {
        Self {
            name: name.to_owned(),
            reason: Reason::TooExpensive { tier, ceiling },
        }
    }
}

impl core::fmt::Display for Rejection {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{}: {}", self.name, self.detail())
    }
}

/// What routing decided, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    criteria: Criteria,
    chain: Vec<Route>,
    rejected: Vec<Rejection>,
}

impl Decision {
    pub(crate) const fn new(
        criteria: Criteria,
        chain: Vec<Route>,
        rejected: Vec<Rejection>,
    ) -> Self {
        Self {
            criteria,
            chain,
            rejected,
        }
    }

    /// The criteria this answers.
    #[must_use]
    pub const fn criteria(&self) -> &Criteria {
        &self.criteria
    }

    /// The models to try, in the order to try them.
    ///
    /// The first is the choice and the rest are the fallbacks, which is why
    /// there is one list and not a "chosen" field beside a "fallbacks" field:
    /// two fields would let them disagree, and the disagreement would be a
    /// fallback that is not the next entry.
    #[must_use]
    pub fn chain(&self) -> &[Route] {
        &self.chain
    }

    /// The model that will be tried first, when one survived.
    #[must_use]
    pub fn chosen(&self) -> Option<&Route> {
        self.chain.first()
    }

    /// Every candidate that did not survive, in candidate order.
    #[must_use]
    pub fn rejected(&self) -> &[Rejection] {
        &self.rejected
    }

    /// Whether no model survived.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.chain.is_empty()
    }

    /// The choice, or the typed refusal that says there is none.
    ///
    /// A caller that needs a model calls this; `models explain` does not, so
    /// that a role nobody configured is a report rather than only an error.
    ///
    /// # Errors
    ///
    /// [`RouteError::NoViableRoute`], carrying every rejection.
    pub fn require(&self) -> Result<&Route, RouteError> {
        self.chosen().ok_or_else(|| RouteError::NoViableRoute {
            role: self.criteria.role().to_owned(),
            rejected: self.rejected.clone(),
        })
    }

    /// The one sentence that says why this model and not another.
    #[must_use]
    pub fn reason(&self) -> String {
        self.chosen().map_or_else(
            || {
                format!(
                    "no model is viable for role `{}` at weight {}: {} candidate(s) rejected",
                    self.criteria.role(),
                    self.criteria.size(),
                    self.rejected.len()
                )
            },
            |chosen| {
                format!(
                    "`{chosen}` is candidate {} of {} for role `{}` at weight {}, and \
                     provider `{}` is approved rank {}",
                    chosen.rank(),
                    self.chain.len(),
                    self.criteria.role(),
                    self.criteria.size(),
                    chosen.provider(),
                    chosen.provider_rank()
                )
            },
        )
    }

    /// The report `replen models explain` prints.
    ///
    /// A pure function of the decision: every list it walks is ordered, so the
    /// same decision renders the same bytes on every machine and in every run.
    /// The shape follows `replen config explain` - a fixed label column, then the
    /// value - because the two commands answer the same kind of question and an
    /// operator should not have to learn two layouts.
    #[must_use]
    pub fn explain(&self) -> String {
        let mut out = String::new();
        line(&mut out, "role", self.criteria.role());
        line(&mut out, "size", &self.criteria.size().to_string());
        line(
            &mut out,
            "language",
            self.criteria.language().unwrap_or("any"),
        );
        line(
            &mut out,
            "context",
            &self
                .criteria
                .context()
                .map_or_else(|| String::from("any"), |tokens| tokens.to_string()),
        );
        line(
            &mut out,
            "vision",
            if self.criteria.needs_vision() {
                "required"
            } else {
                "not required"
            },
        );
        line(
            &mut out,
            "cost",
            &self
                .criteria
                .cost_ceiling()
                .map_or_else(|| String::from("any"), |tier| format!("at most {tier}")),
        );
        match self.chosen() {
            Some(chosen) => {
                line(
                    &mut out,
                    "chosen",
                    &format!("{chosen} (rank {} of {})", chosen.rank(), self.chain.len()),
                );
                for fallback in self.chain.iter().skip(1) {
                    line(&mut out, "fallback", &fallback.to_string());
                }
            }
            None => line(&mut out, "chosen", "none"),
        }
        line(&mut out, "reason", &self.reason());
        if self.rejected.is_empty() {
            line(&mut out, "rejected", "nothing");
        } else {
            for rejection in &self.rejected {
                line(
                    &mut out,
                    "rejected",
                    &format!("{} [{}]", rejection.name(), rejection.detail()),
                );
            }
        }
        out
    }
}

/// One label-and-value line, with the label column the width of `rejected`.
fn line(out: &mut String, label: &str, value: &str) {
    out.push_str(label);
    for _ in label.len()..9 {
        out.push(' ');
    }
    out.push_str(value);
    out.push('\n');
}

#[cfg(test)]
mod tests {
    use crate::replen_config::CostTier;

    use crate::replen_routing::catalog::Route;
    use crate::replen_routing::criteria::Criteria;
    use crate::replen_routing::decision::{Decision, Reason, Rejection};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_chosen_decision_names_the_model_and_the_rank() -> Fallible {
        let criteria = Criteria::new("implementation", 3)?;
        let chain = vec![
            Route::for_test("a", "synthetic", "big", 1),
            Route::for_test("b", "refuseless", "fast", 2),
        ];
        let decision = Decision::new(criteria, chain, Vec::new());
        assert_eq!(decision.chosen().map(Route::name), Some("a"));
        assert_eq!(decision.chain().len(), 2);
        let reason = decision.reason();
        assert!(reason.contains("synthetic/big"), "{reason}");
        assert!(reason.contains("weight 3"), "{reason}");
        assert!(decision.require().is_ok());
        Ok(())
    }

    #[test]
    fn an_empty_decision_requires_a_typed_refusal() -> Fallible {
        let criteria = Criteria::new("review", 1)?;
        let decision = Decision::new(
            criteria,
            Vec::new(),
            vec![Rejection::role_not_configured("review")],
        );
        assert!(decision.is_empty());
        assert!(decision.chosen().is_none());
        let error = decision.require().err().ok_or("a model was required")?;
        assert_eq!(error.code(), "routing.no_viable_route");
        assert_eq!(error.rejected().len(), 1);
        assert!(decision.reason().contains("no model is viable"));
        Ok(())
    }

    #[test]
    fn every_reason_renders_a_distinct_line() -> Fallible {
        let reasons = [
            Rejection::role_not_configured("r"),
            Rejection::unknown_model("m"),
            Rejection::provider_not_approved("m", "p"),
            Rejection::too_large("m", 6, 2),
            Rejection::context_too_short("m", 200_000, 32_000),
            Rejection::language_unsupported("m", "cobol"),
            Rejection::no_vision("m"),
            Rejection::too_expensive("m", CostTier::High, CostTier::Low),
        ];
        let mut details: Vec<String> = reasons.iter().map(Rejection::detail).collect();
        let count = details.len();
        details.sort();
        details.dedup();
        assert_eq!(details.len(), count, "two reasons render the same line");
        Ok(())
    }

    #[test]
    fn the_explanation_lists_the_chain_and_every_rejection() -> Fallible {
        let criteria = Criteria::new("implementation", 2)?.with_language("rust");
        let chain = vec![Route::for_test("a", "synthetic", "big", 1)];
        let rejected = vec![
            Rejection::provider_not_approved("open", "openrouter"),
            Rejection::context_too_short("small", 200_000, 32_000),
        ];
        let decision = Decision::new(criteria, chain, rejected);
        let text = decision.explain();
        for needle in [
            "role     implementation",
            "language rust",
            "chosen   synthetic/big (rank 1 of 1)",
            "reason   ",
            "rejected open [provider `openrouter` is not in the approved order]",
            "rejected small [32000 tokens of context, and the work needs 200000]",
        ] {
            assert!(text.contains(needle), "missing `{needle}` in:\n{text}");
        }
        assert_eq!(text, decision.explain(), "the report is deterministic");
        assert!(!text.contains("fallback"), "one model has no fallback line");
        Ok(())
    }

    #[test]
    fn a_decision_with_no_rejection_says_so() -> Fallible {
        let criteria = Criteria::new("implementation", 1)?;
        let decision = Decision::new(
            criteria,
            vec![Route::for_test("a", "p", "m", 1)],
            Vec::new(),
        );
        assert!(decision.explain().contains("rejected nothing"));
        Ok(())
    }

    #[test]
    fn a_reason_round_trips_through_its_accessor() -> Fallible {
        let rejection = Rejection::no_vision("m");
        assert_eq!(rejection.name(), "m");
        assert_eq!(rejection.reason(), &Reason::NoVision);
        Ok(())
    }
}
