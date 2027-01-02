//! The catalogue: which evals exist, in what tier, guarding which component.
//!
//! `evals/catalogue.txt` is the recorded expectation of the suite's shape. The
//! full-suite test renders the actual catalogue and compares it with the file,
//! so deleting an eval or moving one between tiers is a red gate rather than a
//! quieter suite. That is the same argument `SPEC.md` section 12 makes about a
//! skip not being a pass: a suite that shrinks without a red is a suite that
//! can be gamed by deleting the case that fails.
//!
//! The file is checked in rather than generated at run time because a generated
//! expectation is not an expectation. Changing the suite is two edits in one
//! commit: the eval and the line that records it.

use crate::replen_evals::scenario::Eval;

/// Where the recorded catalogue lives, relative to the crate root.
pub const CATALOGUE_PATH: &str = "evals/catalogue.txt";

/// The catalogue lines for `evals`, one per eval, in order.
///
/// `id<TAB>tier<TAB>component`, so the file diffs by eval rather than by column
/// width and a component change is visible on the line it belongs to.
#[must_use]
pub fn render(evals: &[Eval]) -> String {
    let mut text = String::new();
    for eval in evals {
        text.push_str(eval.id);
        text.push('\t');
        text.push_str(eval.tier.label());
        text.push('\t');
        text.push_str(eval.component);
        text.push('\n');
    }
    text
}
