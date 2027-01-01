//! What a caller asks for, in the vocabulary a decision is made in.
//!
//! The six criteria are the item's list, in its order: role, size, language,
//! context length, vision, cost tier. Four are optional because most work does
//! not constrain them - a turn with no image in it does not care whether the
//! model reads images - and two are mandatory because a decision that does not
//! know what the work is for is not a decision: the role, which selects the
//! candidate list, and the size, which is the one number the board and the
//! budget already share.
//!
//! # Why size is a weight and not four names
//!
//! `SPEC.md` section 6: "A credit is one ordinary agent turn, and it is the same
//! unit as an item's size weight. ... S is 1 credit, M is 2, L is 4, XL is 6."
//! A type with four variants would force every caller to translate a number the
//! board already has into a name, and the one place that translation could
//! disagree with the ledger is the place nobody would look. So size is a weight,
//! it is checked once against the range the board uses, and a catalogue entry
//! caps it with [`crate::replen_routing::Entry::max_size`]. A weight of 3 - between M and L, and
//! what `replen models explain --size 3` passes - is a legitimate question: it asks
//! for a model trusted with more than an M and less than an L.
//!
//! # Why the cost tier is a ceiling and not a target
//!
//! An operator says "this work is worth at most the standard tier", never "find
//! me the model closest to standard". A target would make the choice depend on
//! which models happen to be configured, so adding a cheap model would silently
//! move unrelated work onto it. A ceiling only ever removes candidates, and a
//! removal is a rejection a reader can see in the explanation.

use crate::replen_config::CostTier;

use crate::replen_routing::error::RouteError;

/// The smallest item weight routing accepts.
///
/// One credit, the weight of an S item (`SPEC.md` section 6).
pub const MIN_SIZE: u8 = 1;

/// The largest item weight routing accepts.
///
/// Six credits, the weight of an XL item (`SPEC.md` section 6).
pub const MAX_SIZE: u8 = 6;

/// What a request needs from a model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Criteria {
    role: String,
    size: u8,
    language: Option<String>,
    context: Option<u32>,
    vision: bool,
    cost: Option<CostTier>,
}

impl Criteria {
    /// Criteria for `role` at item weight `size`, constraining nothing else.
    ///
    /// # Errors
    ///
    /// [`RouteError::SizeOutOfRange`] when `size` is outside the inclusive
    /// [`MIN_SIZE`] to [`MAX_SIZE`] range. Refused rather than clamped: a weight of
    /// zero is not a small item, it is a caller that forgot to set one, and
    /// clamping it would pick a model for work whose cost nobody stated.
    pub fn new(role: impl Into<String>, size: u8) -> Result<Self, RouteError> {
        if !(MIN_SIZE..=MAX_SIZE).contains(&size) {
            return Err(RouteError::SizeOutOfRange {
                size,
                min: MIN_SIZE,
                max: MAX_SIZE,
            });
        }
        Ok(Self {
            role: role.into(),
            size,
            language: None,
            context: None,
            vision: false,
            cost: None,
        })
    }

    /// The same criteria, needing a model trusted with `language`.
    ///
    /// The language is matched case-insensitively against the entry's own list,
    /// because `Rust` and `rust` are the same language and a catalogue that
    /// spelled it one way should not be invisible to a caller that spelled it
    /// the other.
    #[must_use]
    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = Some(language.into());
        self
    }

    /// The same criteria, needing at least `tokens` of context.
    #[must_use]
    pub const fn with_context(mut self, tokens: u32) -> Self {
        self.context = Some(tokens);
        self
    }

    /// The same criteria, needing a model that reads images.
    #[must_use]
    pub const fn with_vision(mut self) -> Self {
        self.vision = true;
        self
    }

    /// The same criteria, refusing anything dearer than `ceiling`.
    #[must_use]
    pub const fn with_cost_ceiling(mut self, ceiling: CostTier) -> Self {
        self.cost = Some(ceiling);
        self
    }

    /// The role whose candidate list is consulted.
    #[must_use]
    pub fn role(&self) -> &str {
        &self.role
    }

    /// The item weight the work carries.
    #[must_use]
    pub const fn size(&self) -> u8 {
        self.size
    }

    /// The language the work is in, when it says.
    #[must_use]
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// The context the work needs, when it says.
    #[must_use]
    pub const fn context(&self) -> Option<u32> {
        self.context
    }

    /// Whether the work carries an image.
    #[must_use]
    pub const fn needs_vision(&self) -> bool {
        self.vision
    }

    /// The dearest tier this work is worth, when it says.
    #[must_use]
    pub const fn cost_ceiling(&self) -> Option<CostTier> {
        self.cost
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_config::CostTier;

    use super::{Criteria, MAX_SIZE, MIN_SIZE};
    use crate::replen_routing::error::RouteError;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_weight_outside_the_board_range_is_refused() {
        assert_eq!(
            Criteria::new("implementation", 0),
            Err(RouteError::SizeOutOfRange {
                size: 0,
                min: MIN_SIZE,
                max: MAX_SIZE
            })
        );
        assert_eq!(
            Criteria::new("implementation", MAX_SIZE + 1),
            Err(RouteError::SizeOutOfRange {
                size: MAX_SIZE + 1,
                min: MIN_SIZE,
                max: MAX_SIZE
            })
        );
        // The board's four sizes and the weight between M and L are all legal.
        for size in [1, 2, 3, 4, 6] {
            assert!(Criteria::new("implementation", size).is_ok(), "size {size}");
        }
    }

    #[test]
    fn the_optional_criteria_default_to_unconstrained() -> Fallible {
        let criteria = Criteria::new("implementation", 2)?;
        assert_eq!(criteria.role(), "implementation");
        assert_eq!(criteria.size(), 2);
        assert_eq!(criteria.language(), None);
        assert_eq!(criteria.context(), None);
        assert!(!criteria.needs_vision());
        assert_eq!(criteria.cost_ceiling(), None);
        Ok(())
    }

    #[test]
    fn every_optional_criterion_can_be_set() -> Fallible {
        let criteria = Criteria::new("implementation", 4)?
            .with_language("rust")
            .with_context(200_000)
            .with_vision()
            .with_cost_ceiling(CostTier::Standard);
        assert_eq!(criteria.language(), Some("rust"));
        assert_eq!(criteria.context(), Some(200_000));
        assert!(criteria.needs_vision());
        assert_eq!(criteria.cost_ceiling(), Some(CostTier::Standard));
        Ok(())
    }
}
