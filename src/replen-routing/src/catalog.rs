//! The model catalogue, and the route a viable entry becomes.
//!
//! The catalogue is data. `SPEC.md` section 5 puts "models, routing" in the
//! config layer, so the names of models live in the workspace configuration under the
//! marker and never
//! in a decision path: the review checklist's first line - "no model name is
//! hardcoded in a decision path" - is kept by construction here, because a
//! [`Route`] cannot be built from a string literal. Its fields are private and
//! its only constructor is [`Catalog::route`], which copies them out of an
//! entry the operator wrote.
//!
//! # The approved order
//!
//! `[routing] approved` is a list, most preferred first, and it is the whole of
//! the fallback policy: an entry whose provider is not in it is rejected with a
//! [`Rejection`], and a chain is ordered by the approved list filtered by
//! viability. "Synthetic first, refuseless second, nothing else" is therefore a
//! fact about a TOML file rather than a comparison in a function, and a test can
//! prove the second model is the one tried by moving one line in a fixture.
//!
//! # Why a missing field is refused rather than defaulted
//!
//! `replen-config` has no `Default` on any schema type, for a reason it states:
//! "a field added to a table without a value in that file is a test failure
//! rather than a silent zero". The same rule applies one layer down, and the
//! failure it prevents is concrete: a context length that defaulted to zero
//! would reject every request, and the rejection would name a criterion the
//! operator never set.

use std::collections::BTreeMap;

use crate::replen_config::{CostTier, EffectiveRouting};

use crate::replen_routing::criteria::{Criteria, MAX_SIZE, MIN_SIZE};
use crate::replen_routing::decision::Rejection;
use crate::replen_routing::error::RouteError;

/// What a model is, as routing reads it.
///
/// A struct rather than seven arguments because the seven facts travel together
/// everywhere: the catalogue stores them, [`crate::replen_routing::Entry`] validates them, and a
/// fixture states them. A struct literal also forces every field to be written,
/// which is the property [`crate::replen_routing::Entry::new`] refuses to lose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFacts {
    /// The provider this model is reached through.
    pub provider: String,
    /// The model id as the provider spells it.
    pub model: String,
    /// How many tokens of context the model accepts.
    pub context: u32,
    /// The tier an operator assigned.
    pub cost: CostTier,
    /// The languages the model is known good for.
    pub languages: Vec<String>,
    /// Whether the model accepts images.
    pub vision: bool,
    /// The largest item weight the model is trusted with.
    pub max_size: u8,
}

/// One model in the catalogue, with every field a decision reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    provider: String,
    model: String,
    context: u32,
    cost: CostTier,
    languages: Vec<String>,
    vision: bool,
    max_size: u8,
}

impl Entry {
    /// An entry from its name and its facts.
    ///
    /// # Errors
    ///
    /// [`RouteError::Incomplete`] for an empty provider or model name, and
    /// [`RouteError::SizeOutOfRange`] when `max_size` is outside the board's
    /// range. A ceiling outside the range is a typo, and a typo that silently
    /// rejected every model would be indistinguishable from a pool with no
    /// models in it.
    pub fn new(name: &str, facts: ModelFacts) -> Result<Self, RouteError> {
        if facts.provider.trim().is_empty() {
            return Err(RouteError::Incomplete {
                model: name.to_owned(),
                key: "provider",
            });
        }
        if facts.model.trim().is_empty() {
            return Err(RouteError::Incomplete {
                model: name.to_owned(),
                key: "model",
            });
        }
        if facts.context == 0 {
            return Err(RouteError::Incomplete {
                model: name.to_owned(),
                key: "context",
            });
        }
        if !(MIN_SIZE..=MAX_SIZE).contains(&facts.max_size) {
            return Err(RouteError::SizeOutOfRange {
                size: facts.max_size,
                min: MIN_SIZE,
                max: MAX_SIZE,
            });
        }
        Ok(Self {
            provider: facts.provider,
            model: facts.model,
            context: facts.context,
            cost: facts.cost,
            languages: facts.languages,
            vision: facts.vision,
            max_size: facts.max_size,
        })
    }

    /// The provider this model is reached through.
    #[must_use]
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// The model id as the provider spells it.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// How many tokens of context the model accepts.
    #[must_use]
    pub const fn context(&self) -> u32 {
        self.context
    }

    /// The tier an operator assigned.
    #[must_use]
    pub const fn cost(&self) -> CostTier {
        self.cost
    }

    /// The languages the model is known good for.
    ///
    /// Empty is a real answer and not a wildcard: it means "good for nothing
    /// language-specific", so an entry with no languages serves a criterion that
    /// names none and is rejected by one that names some.
    #[must_use]
    pub fn languages(&self) -> &[String] {
        &self.languages
    }

    /// Whether the model accepts images.
    #[must_use]
    pub const fn vision(&self) -> bool {
        self.vision
    }

    /// The largest item weight the model is trusted with.
    #[must_use]
    pub const fn max_size(&self) -> u8 {
        self.max_size
    }

    /// Why this entry cannot serve `criteria`, or `None` when it can.
    ///
    /// The checks run in the order the item lists the criteria - size, language,
    /// context, vision, cost - so a candidate rejected for several reasons
    /// reports the first one the item names. One reason is enough to remove it,
    /// and reporting all five would bury the decisive one.
    fn rejection(&self, name: &str, criteria: &Criteria) -> Option<Rejection> {
        if criteria.size() > self.max_size {
            return Some(Rejection::too_large(name, criteria.size(), self.max_size));
        }
        if let Some(language) = criteria.language()
            && !self
                .languages
                .iter()
                .any(|known| known.eq_ignore_ascii_case(language))
        {
            return Some(Rejection::language_unsupported(name, language));
        }
        if let Some(needed) = criteria.context()
            && self.context < needed
        {
            return Some(Rejection::context_too_short(name, needed, self.context));
        }
        if criteria.needs_vision() && !self.vision {
            return Some(Rejection::no_vision(name));
        }
        if let Some(ceiling) = criteria.cost_ceiling()
            && self.cost > ceiling
        {
            return Some(Rejection::too_expensive(name, self.cost, ceiling));
        }
        None
    }
}

/// One viable model, with the two ranks that explain why it sits where it does.
///
/// Built only by [`Catalog::route`]. That is deliberate: the review checklist
/// asks that no model name be hardcoded in a decision path, and a type whose
/// fields are private and whose constructor is the catalogue cannot be
/// hand-assembled out of a literal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    name: String,
    provider: String,
    model: String,
    rank: usize,
    provider_rank: usize,
}

impl Route {
    /// The name the catalogue gave it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The provider that will be called.
    #[must_use]
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// The model id to put in the request.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Where it sits in the chain, counting from one.
    #[must_use]
    pub const fn rank(&self) -> usize {
        self.rank
    }

    /// Where its provider sits in the approved list, counting from one.
    #[must_use]
    pub const fn provider_rank(&self) -> usize {
        self.provider_rank
    }

    /// The route a test needs, bypassing the catalogue.
    ///
    /// Test-only on purpose: the production path has exactly one constructor,
    /// and a public escape hatch would be the door the checklist's first line
    /// exists to keep shut.
    #[cfg(test)]
    pub(crate) fn for_test(name: &str, provider: &str, model: &str, rank: usize) -> Self {
        Self {
            name: name.to_owned(),
            provider: provider.to_owned(),
            model: model.to_owned(),
            rank,
            provider_rank: rank,
        }
    }
}

impl core::fmt::Display for Route {
    /// `provider/model`, which is how a report names what ran.
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{}/{}", self.provider, self.model)
    }
}

/// The approved providers, the roles, and the models.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    approved: Vec<String>,
    roles: BTreeMap<String, Vec<String>>,
    models: BTreeMap<String, Entry>,
}

impl Catalog {
    /// A catalogue from its three parts.
    ///
    /// The approved list keeps its order and its duplicates are dropped, because
    /// a provider listed twice would otherwise occupy two ranks and make
    /// `provider_rank` a number nobody can read. The order is what matters and
    /// duplicates cannot add to it.
    #[must_use]
    pub fn new(
        approved: Vec<String>,
        roles: BTreeMap<String, Vec<String>>,
        models: BTreeMap<String, Entry>,
    ) -> Self {
        let mut seen = Vec::with_capacity(approved.len());
        for provider in approved {
            if !seen.contains(&provider) {
                seen.push(provider);
            }
        }
        Self {
            approved: seen,
            roles,
            models,
        }
    }

    /// A catalogue from the resolved `[routing]` table.
    ///
    /// # Errors
    ///
    /// [`RouteError::Incomplete`] for any entry that leaves out a key routing
    /// reads, [`RouteError::SizeOutOfRange`] for a `max_size` outside the
    /// board's range. The error names the model and the key, so the operator
    /// reads which entry left which key out, rather than a rejection that
    /// blames a criterion they never set.
    pub fn from_config(routing: &EffectiveRouting) -> Result<Self, RouteError> {
        let mut models = BTreeMap::new();
        for (name, route) in &routing.models {
            let entry = Entry::new(
                name,
                ModelFacts {
                    provider: route
                        .provider
                        .clone()
                        .ok_or_else(|| RouteError::Incomplete {
                            model: name.clone(),
                            key: "provider",
                        })?,
                    model: route.model.clone().ok_or_else(|| RouteError::Incomplete {
                        model: name.clone(),
                        key: "model",
                    })?,
                    context: route.context.ok_or_else(|| RouteError::Incomplete {
                        model: name.clone(),
                        key: "context",
                    })?,
                    cost: route.cost.ok_or_else(|| RouteError::Incomplete {
                        model: name.clone(),
                        key: "cost",
                    })?,
                    languages: route
                        .languages
                        .clone()
                        .ok_or_else(|| RouteError::Incomplete {
                            model: name.clone(),
                            key: "languages",
                        })?,
                    vision: route.vision.ok_or_else(|| RouteError::Incomplete {
                        model: name.clone(),
                        key: "vision",
                    })?,
                    max_size: route.max_size.ok_or_else(|| RouteError::Incomplete {
                        model: name.clone(),
                        key: "max_size",
                    })?,
                },
            )?;
            models.insert(name.clone(), entry);
        }
        Ok(Self::new(
            routing.approved.clone(),
            routing.roles.clone(),
            models,
        ))
    }

    /// The approved providers, most preferred first.
    #[must_use]
    pub fn approved(&self) -> &[String] {
        &self.approved
    }

    /// Whether a provider may be called at all.
    #[must_use]
    pub fn is_approved(&self, provider: &str) -> bool {
        self.approved.iter().any(|known| known == provider)
    }

    /// The catalogue name of every model, in name order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.models.keys().map(String::as_str)
    }

    /// The entry behind a catalogue name.
    #[must_use]
    pub fn entry(&self, name: &str) -> Option<&Entry> {
        self.models.get(name)
    }

    /// The models a role may use, in the order the operator wrote them.
    #[must_use]
    pub fn role(&self, role: &str) -> Option<&[String]> {
        self.roles.get(role).map(Vec::as_slice)
    }

    /// Decide which models may serve `criteria`, and why the rest may not.
    ///
    /// A total function: an empty chain is a decision that chose nothing, with
    /// the reasons attached, and [`crate::replen_routing::Decision::require`] is what turns it
    /// into a typed error for a caller that needed a model. Splitting the two
    /// is what lets `models explain` print a useful report for a role nobody
    /// configured instead of only failing.
    ///
    /// The chain is ordered by the approved list, then by the role's own order
    /// within one provider. That is the item's sentence - "the workspace model
    /// order is respected: the approved default first, the approved fallback
    /// second" - made structural: a role selects *membership* and the approved
    /// list decides *precedence*, so a role that happens to list the fallback
    /// first still tries the approved default first. The sort key is explicit
    /// and the sort is stable, so there is no iteration order to depend on.
    #[must_use]
    pub fn route(&self, criteria: &Criteria) -> crate::replen_routing::decision::Decision {
        let mut rejected = Vec::new();
        let Some(names) = self.roles.get(criteria.role()) else {
            rejected.push(Rejection::role_not_configured(criteria.role()));
            return crate::replen_routing::decision::Decision::new(
                criteria.clone(),
                Vec::new(),
                rejected,
            );
        };
        let mut viable: Vec<(usize, Route)> = Vec::new();
        for (position, name) in names.iter().enumerate() {
            let Some(entry) = self.models.get(name) else {
                rejected.push(Rejection::unknown_model(name));
                continue;
            };
            let Some(provider_rank) = self
                .approved
                .iter()
                .position(|approved| approved == &entry.provider)
                .map(|index| index.saturating_add(1))
            else {
                rejected.push(Rejection::provider_not_approved(name, &entry.provider));
                continue;
            };
            if let Some(reason) = entry.rejection(name, criteria) {
                rejected.push(reason);
                continue;
            }
            viable.push((
                position,
                Route {
                    name: name.clone(),
                    provider: entry.provider.clone(),
                    model: entry.model.clone(),
                    // Filled in after the sort: the rank is the position in
                    // the chain, and the chain is not built yet.
                    rank: 0,
                    provider_rank,
                },
            ));
        }
        // The approved order first, the role's own order within a provider
        // second. Both keys are numbers this catalogue computed, so the result
        // is a pure function of the catalogue and the criteria.
        viable.sort_by_key(|(position, route)| (route.provider_rank, *position));
        let chain = viable
            .into_iter()
            .enumerate()
            .map(|(index, (_, mut route))| {
                route.rank = index.saturating_add(1);
                route
            })
            .collect();
        crate::replen_routing::decision::Decision::new(criteria.clone(), chain, rejected)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::replen_config::CostTier;

    use super::{Catalog, Entry, ModelFacts};
    use crate::replen_routing::criteria::Criteria;
    use crate::replen_routing::decision::Reason;
    use crate::replen_routing::error::RouteError;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// The facts a test model has, with the fields a test rarely varies at
    /// their usual values.
    fn facts(provider: &str, model: &str) -> ModelFacts {
        ModelFacts {
            provider: provider.to_owned(),
            model: model.to_owned(),
            context: 200_000,
            cost: CostTier::Standard,
            languages: vec![String::from("rust"), String::from("python")],
            vision: true,
            max_size: 5,
        }
    }

    /// A catalogue with one approved provider and one model good at everything.
    fn catalog() -> Result<Catalog, RouteError> {
        let mut models = BTreeMap::new();
        models.insert(
            String::from("main"),
            Entry::new("main", facts("primary", "big-model"))?,
        );
        let mut roles = BTreeMap::new();
        roles.insert(String::from("implementation"), vec![String::from("main")]);
        Ok(Catalog::new(vec![String::from("primary")], roles, models))
    }

    #[test]
    fn a_viable_entry_becomes_the_chosen_route() -> Fallible {
        let catalog = catalog()?;
        let decision = catalog.route(&Criteria::new("implementation", 2)?);
        let chosen = decision.chosen().ok_or("nothing was chosen")?;
        assert_eq!(chosen.name(), "main");
        assert_eq!(chosen.provider(), "primary");
        assert_eq!(chosen.model(), "big-model");
        assert_eq!(chosen.rank(), 1);
        assert_eq!(chosen.provider_rank(), 1);
        assert_eq!(decision.rejected().len(), 0);
        Ok(())
    }

    #[test]
    fn an_unapproved_provider_is_rejected_rather_than_chosen() -> Fallible {
        let mut models = BTreeMap::new();
        let mut unapproved = facts("forbidden", "big-model");
        unapproved.cost = CostTier::Low;
        unapproved.languages = Vec::new();
        unapproved.max_size = 6;
        models.insert(String::from("main"), Entry::new("main", unapproved)?);
        let mut roles = BTreeMap::new();
        roles.insert(String::from("implementation"), vec![String::from("main")]);
        let catalog = Catalog::new(vec![String::from("primary")], roles, models);
        let decision = catalog.route(&Criteria::new("implementation", 2)?);
        assert!(
            decision.chosen().is_none(),
            "an unapproved model was chosen"
        );
        assert_eq!(decision.rejected().len(), 1);
        assert!(matches!(
            decision.rejected().first().map(crate::replen_routing::decision::Rejection::reason),
            Some(Reason::ProviderNotApproved { provider }) if provider == "forbidden"
        ));
        Ok(())
    }

    #[test]
    fn an_unknown_role_is_a_decision_with_a_reason() -> Fallible {
        let catalog = catalog()?;
        let decision = catalog.route(&Criteria::new("review", 1)?);
        assert!(decision.chosen().is_none());
        assert!(matches!(
            decision
                .rejected()
                .first()
                .map(crate::replen_routing::decision::Rejection::reason),
            Some(Reason::RoleNotConfigured)
        ));
        assert_eq!(
            decision
                .require()
                .err()
                .map(|error| error.code().to_owned()),
            Some(String::from("routing.no_viable_route"))
        );
        Ok(())
    }

    #[test]
    fn every_criterion_can_reject_a_candidate() -> Fallible {
        let catalog = catalog()?;
        let cases: [(Criteria, Reason); 4] = [
            (
                Criteria::new("implementation", 6)?,
                Reason::TooLarge { size: 6, max: 5 },
            ),
            (
                Criteria::new("implementation", 1)?.with_language("cobol"),
                Reason::LanguageUnsupported {
                    language: String::from("cobol"),
                },
            ),
            (
                Criteria::new("implementation", 1)?.with_context(300_000),
                Reason::ContextTooShort {
                    needed: 300_000,
                    available: 200_000,
                },
            ),
            (
                Criteria::new("implementation", 1)?.with_cost_ceiling(CostTier::Low),
                Reason::TooExpensive {
                    tier: CostTier::Standard,
                    ceiling: CostTier::Low,
                },
            ),
        ];
        for (criteria, expected) in cases {
            let decision = catalog.route(&criteria);
            let reason = decision
                .rejected()
                .first()
                .map(crate::replen_routing::decision::Rejection::reason)
                .cloned()
                .ok_or("the candidate was not rejected")?;
            assert_eq!(reason, expected);
            assert!(decision.chosen().is_none());
        }
        // The ceiling that equals the tier admits it.
        let admitted = catalog
            .route(&Criteria::new("implementation", 1)?.with_cost_ceiling(CostTier::Standard));
        assert!(admitted.chosen().is_some(), "an equal ceiling must admit");
        Ok(())
    }

    #[test]
    fn a_model_that_cannot_see_is_rejected_for_vision() -> Fallible {
        // The catalogue's only model reads text but not images, so a request
        // carrying an image has nowhere to go and says why.
        let mut blind = facts("primary", "big-model");
        blind.vision = false;
        let mut models = BTreeMap::new();
        models.insert(String::from("main"), Entry::new("main", blind)?);
        let mut roles = BTreeMap::new();
        roles.insert(String::from("implementation"), vec![String::from("main")]);
        let catalog = Catalog::new(vec![String::from("primary")], roles, models);

        let decision = catalog.route(&Criteria::new("implementation", 1)?.with_vision());
        assert!(decision.chosen().is_none(), "a blind model was chosen");
        assert_eq!(decision.rejected().len(), 1);
        assert!(matches!(
            decision
                .rejected()
                .first()
                .map(crate::replen_routing::decision::Rejection::reason),
            Some(Reason::NoVision)
        ));
        Ok(())
    }

    #[test]
    fn a_role_that_names_an_absent_model_is_rejected_as_unknown() -> Fallible {
        // A role may name a model the catalogue does not hold; that is a
        // rejection with a reason, not a panic and not a silent skip.
        let mut roles = BTreeMap::new();
        roles.insert(String::from("implementation"), vec![String::from("ghost")]);
        let catalog = Catalog::new(vec![String::from("primary")], roles, BTreeMap::new());

        let decision = catalog.route(&Criteria::new("implementation", 1)?);
        assert!(decision.chosen().is_none(), "an absent model was chosen");
        assert_eq!(decision.rejected().len(), 1);
        let rejection = decision.rejected().first().ok_or("no rejection")?;
        assert_eq!(rejection.name(), "ghost");
        assert_eq!(rejection.reason(), &Reason::UnknownModel);
        Ok(())
    }

    #[test]
    fn a_language_match_ignores_case() -> Fallible {
        let catalog = catalog()?;
        let decision = catalog.route(&Criteria::new("implementation", 1)?.with_language("RUST"));
        assert!(decision.chosen().is_some(), "`RUST` must match `rust`");
        Ok(())
    }

    #[test]
    fn an_entry_missing_a_field_is_refused_by_name() {
        let mut nameless = facts("", "m");
        nameless.context = 1;
        nameless.cost = CostTier::Low;
        nameless.languages = Vec::new();
        nameless.vision = false;
        nameless.max_size = 1;
        assert_eq!(
            Entry::new("main", nameless),
            Err(RouteError::Incomplete {
                model: String::from("main"),
                key: "provider"
            })
        );
        let mut no_model = facts("p", "m");
        no_model.model = String::new();
        assert_eq!(
            Entry::new("main", no_model),
            Err(RouteError::Incomplete {
                model: String::from("main"),
                key: "model"
            })
        );
        let mut no_context = facts("p", "m");
        no_context.context = 0;
        assert_eq!(
            Entry::new("main", no_context),
            Err(RouteError::Incomplete {
                model: String::from("main"),
                key: "context"
            })
        );
        let mut too_large = facts("p", "m");
        too_large.max_size = 9;
        assert_eq!(
            Entry::new("main", too_large),
            Err(RouteError::SizeOutOfRange {
                size: 9,
                min: 1,
                max: 6
            })
        );
    }

    #[test]
    fn a_duplicate_in_the_approved_list_does_not_add_a_rank() -> Fallible {
        let catalog = Catalog::new(
            vec![String::from("a"), String::from("a"), String::from("b")],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert_eq!(catalog.approved(), ["a", "b"]);
        Ok(())
    }
}
