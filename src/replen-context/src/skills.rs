//! The level-1 skills catalog: a query, and a token budget.
//!
//! `SPEC.md` section 6 mechanism 12 says a skill costs about a hundred tokens
//! until it activates, and the way that stays true at a hundred skills is that
//! the catalog is metadata only. [`CatalogEntry`] has no field for
//! `instructions`; the body is `replen-skills`' `Activations::body`, which answers
//! only after an activation.
//!
//! # The query
//!
//! [`SkillCatalog::query`] orders the entries by how well a task matches their
//! labels - the name, the category, the declared triggers and the description -
//! and breaks every tie by name. The score is integer arithmetic over a sorted
//! word list, so the same task over the same catalog is the same order on every
//! machine. The flat entry set is what this crate can hold today; when S5.7
//! indexes skills as graph nodes, the nodes become the entries and this query
//! and its budget stay the consumer of them.
//!
//! # The budget
//!
//! [`SkillCatalog::select`] keeps the most relevant prefix that fits and adds a
//! marker line for the rest:
//!
//! ```text
//! skill build-log-triage [build]: Triage a failing build log and name the first actionable error.
//! skill prompt-engineering [prompts]: Write the role prompt short.
//! 48 more elided
//! ```
//!
//! The count lives on [`Selection::elided`] as well as on the marker line, so
//! an entry cannot be dropped without the caller being able to see how many
//! were. When even the marker does not fit, the selection is empty and
//! [`Selection::elided`] is still the whole catalog: a count reported over no
//! bytes is still better than a silent drop.
//!
//! # What is not here
//!
//! The activation state is `replen-skills::activate`'s, and the section header and
//! the fit against the request's pool are [`crate::replen_context::Compiler`]'s. This module is
//! the piece between them: a catalog query with its own budget, so the skills
//! section can be cut by relevance instead of by whichever line happened to be
//! last.

use std::collections::BTreeSet;

use crate::replen_context::limits::SectionKind;
use crate::replen_context::section::normalise;
use crate::replen_context::tokens::{Meter, Tokens};

/// The longest description a catalog entry should carry, in characters.
///
/// The parser refuses a longer one (`crate::replen_skills::DESCRIPTION_MAX_CHARS`), and
/// the number is repeated here because this module is what turns the bound into
/// a ~100-token line: a 200-character description plus a name and a category is
/// under a hundred of the compiler's tokens.
const DESCRIPTION_MAX_CHARS: usize = 200;

/// How many content words a task must share with a description before it
/// counts as a relevance signal.
const DESCRIPTION_MATCH_WORDS: usize = 2;

/// The words a match ignores, because every description uses them.
const STOP_WORDS: [&str; 31] = [
    "about", "after", "and", "any", "are", "before", "but", "can", "for", "from", "has", "how",
    "into", "its", "not", "only", "over", "the", "than", "that", "them", "then", "there", "these",
    "they", "this", "use", "when", "where", "with", "you",
];

/// One level-1 catalog entry.
///
/// The type is the section's input, not a second discovery mechanism: the only
/// producer is the caller that reads `crate::replen_skills::Catalog`, and there is no
/// directory walk here. It carries the optional triggers because they are
/// relevance labels the query reads; [`Self::line`] never renders them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    name: String,
    category: String,
    description: String,
    triggers: Vec<String>,
}

impl CatalogEntry {
    /// An entry from the three fields level 1 always shows.
    ///
    /// Every field is flattened to one line, so a description cannot add a line
    /// to the catalog and cannot look like the next entry. A description longer
    /// than `DESCRIPTION_MAX_CHARS` is not refused here - the manifest is the
    /// gate - but it is truncated so a hand-built entry cannot blow the line
    /// budget by itself.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        category: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            name: one_line(&name.into()),
            category: one_line(&category.into()),
            description: truncate(&one_line(&description.into())),
            triggers: Vec::new(),
        }
    }

    /// The same entry with the triggers the query may match.
    #[must_use]
    pub fn with_triggers<I, S>(mut self, triggers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.triggers = triggers
            .into_iter()
            .map(|trigger| one_line(&trigger.into()))
            .filter(|trigger| !trigger.is_empty())
            .collect();
        self
    }

    /// The name the model activates it by.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The catalog grouping.
    #[must_use]
    pub fn category(&self) -> &str {
        &self.category
    }

    /// The one sentence that says what it is for.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The phrases that offer the skill, used by the query and never rendered.
    #[must_use]
    pub fn triggers(&self) -> &[String] {
        &self.triggers
    }

    /// The whole catalog line: name, category and description.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "skill {} [{}]: {}",
            self.name, self.category, self.description
        )
    }
}

/// The catalog, as the query and the budget see it.
#[derive(Clone, Debug, Default)]
pub struct SkillCatalog {
    entries: Vec<CatalogEntry>,
}

impl SkillCatalog {
    /// A catalog from the entries the caller already read.
    #[must_use]
    pub fn new(entries: impl IntoIterator<Item = CatalogEntry>) -> Self {
        Self {
            entries: entries.into_iter().collect(),
        }
    }

    /// The entries, in the order they were given.
    #[must_use]
    pub fn entries(&self) -> &[CatalogEntry] {
        &self.entries
    }

    /// How many entries the catalog holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the catalog is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entries ordered by relevance to `task`, most relevant first.
    ///
    /// The order is total: score descending, name ascending. It is computed
    /// from a sorted word set and integer scores, so two runs over the same
    /// catalog and task agree and a caller can cache the result.
    #[must_use]
    pub fn query(&self, task: &str) -> Vec<&CatalogEntry> {
        let words = content_words(&task.to_lowercase());
        let mut ranked: Vec<&CatalogEntry> = self.entries.iter().collect();
        ranked.sort_by(|left, right| {
            relevance(right, &words)
                .cmp(&relevance(left, &words))
                .then_with(|| left.name.cmp(&right.name))
        });
        ranked
    }

    /// Fit the most relevant entries into `budget`.
    ///
    /// The part that does not fit is the least relevant tail, and its size is
    /// reported by [`Selection::elided`] and, when it fits, by a marker line.
    /// The selection never exceeds the budget.
    #[must_use]
    pub fn select<M: Meter>(&self, task: &str, budget: Tokens, meter: &M) -> Selection<'_> {
        let ranked = self.query(task);
        let mut entries: Vec<&CatalogEntry> = Vec::new();
        let mut used = Tokens::ZERO;

        for entry in &ranked {
            let cost = meter.line(&entry.line());
            if used + cost > budget {
                break;
            }
            used = used + cost;
            entries.push(*entry);
        }

        let mut elided = ranked.len() - entries.len();
        let mut marker = None;
        if elided > 0 {
            let mut line = marker_line(elided);
            let mut cost = meter.line(&line);
            // The marker is owed to the count, so make room for it by dropping
            // the least relevant entries that were kept. A count line costs a
            // few tokens, so this loop removes at most a handful.
            while !entries.is_empty() && used + cost > budget {
                let Some(last) = entries.pop() else {
                    break;
                };
                used = used.saturating_sub(meter.line(&last.line()));
                elided += 1;
                line = marker_line(elided);
                cost = meter.line(&line);
            }
            if used + cost <= budget {
                marker = Some(line);
                used = used + cost;
            }
        }

        Selection {
            entries,
            elided,
            used,
            marker,
        }
    }

    /// The budget this crate's default skills section gives the catalog.
    #[must_use]
    pub fn default_budget() -> Tokens {
        crate::replen_context::limits::Limits::default()
            .section(SectionKind::Skills)
            .share
    }
}

/// One catalog after the budget ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection<'a> {
    entries: Vec<&'a CatalogEntry>,
    elided: usize,
    used: Tokens,
    marker: Option<String>,
}

impl<'a> Selection<'a> {
    /// The entries that fit, most relevant first.
    #[must_use]
    pub fn entries(&self) -> &[&'a CatalogEntry] {
        &self.entries
    }

    /// How many entries were kept.
    #[must_use]
    pub const fn kept(&self) -> usize {
        self.entries.len()
    }

    /// How many entries were elided.
    #[must_use]
    pub const fn elided(&self) -> usize {
        self.elided
    }

    /// What the selection costs, including the marker when it was placed.
    #[must_use]
    pub const fn used(&self) -> Tokens {
        self.used
    }

    /// The marker line, when one was placed.
    #[must_use]
    pub fn marker(&self) -> Option<&str> {
        self.marker.as_deref()
    }

    /// Every line the section carries: the entries and the marker.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self.entries.iter().map(|entry| entry.line()).collect();
        if let Some(marker) = &self.marker {
            lines.push(marker.clone());
        }
        lines
    }

    /// The lines, joined the way a section is rendered.
    #[must_use]
    pub fn text(&self) -> String {
        self.lines().join("\n")
    }
}

/// The count line for `elided` entries.
fn marker_line(elided: usize) -> String {
    format!("{elided} more elided")
}

/// How relevant one entry is to a task, as a non-negative integer.
///
/// The score is a sum of label matches, not a probability: an exact name is
/// worth more than a category, a full trigger phrase more than a shared
/// description word. Every term is visible here, so two entries that reorder
/// can be explained without a second model.
fn relevance(entry: &CatalogEntry, words: &[String]) -> u32 {
    let name = content_words(&entry.name.to_lowercase());
    let mut score = u32::from(!name.is_empty() && name.iter().all(|word| words.contains(word))) * 8;

    let category = content_words(&entry.category.to_lowercase());
    if !category.is_empty() && category.iter().all(|word| words.contains(word)) {
        score += 4;
    }

    for trigger in &entry.triggers {
        let trigger = content_words(&trigger.to_lowercase());
        if !trigger.is_empty() && trigger.iter().all(|word| words.contains(word)) {
            score += 6;
            score += u32::try_from(trigger.len()).unwrap_or(u32::MAX);
        }
    }

    let description = content_words(&entry.description.to_lowercase());
    let shared = description
        .iter()
        .filter(|word| word.len() > 3 && words.contains(word))
        .count();
    if shared >= DESCRIPTION_MATCH_WORDS {
        score += u32::try_from(shared).unwrap_or(u32::MAX);
    }

    score
}

/// The content words of a lowercased text, deduplicated and sorted.
///
/// Short words are kept: a skill name may be `git`, and a trigger may be `rg`.
/// The length test belongs to the description overlap, not here.
fn content_words(text: &str) -> Vec<String> {
    let mut words = BTreeSet::new();
    for word in text.split(|character: char| !character.is_alphanumeric()) {
        if !word.is_empty() && !STOP_WORDS.contains(&word) {
            words.insert(word);
        }
    }
    words.into_iter().map(str::to_owned).collect()
}

/// Flatten text to one line.
fn one_line(text: &str) -> String {
    normalise(text).join(" ")
}

/// Cut a description at the parser's bound, on a character boundary.
fn truncate(text: &str) -> String {
    if text.chars().count() <= DESCRIPTION_MAX_CHARS {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(DESCRIPTION_MAX_CHARS).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_context::tokens::ByteMeter;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A catalog of `count` entries with distinct descriptions and triggers.
    fn catalog(count: usize) -> SkillCatalog {
        SkillCatalog::new((0..count).map(|index| {
            CatalogEntry::new(
                format!("skill-{index:02}"),
                "testing",
                format!(
                    "Triage failure mode issue{index} and report the first actionable error to \
                     the caller."
                ),
            )
            .with_triggers([format!("failure issue{index}")])
        }))
    }

    #[test]
    fn catalog_budget_fifty_skills_stay_under_budget() {
        // The default skills share is the budget the compiler gives the
        // section; fifty realistic entries must fit inside it, or mechanism 12
        // is not worth the name.
        let budget = SkillCatalog::default_budget();
        let catalog = catalog(50);
        let selection = catalog.select("", budget, &ByteMeter);
        assert_eq!(
            selection.elided(),
            0,
            "fifty skills elided entries inside the default budget"
        );
        assert_eq!(selection.kept(), 50);
        assert!(selection.used() <= budget);
        assert!(selection.marker().is_none());
    }

    #[test]
    fn catalog_budget_one_entry_is_about_a_hundred_tokens() {
        let entry = CatalogEntry::new(
            "build-log-triage",
            "code-intelligence",
            "x".repeat(DESCRIPTION_MAX_CHARS),
        );
        let cost = ByteMeter.line(&entry.line());
        assert!(
            cost <= Tokens::new(100),
            "one entry cost {cost} tokens, not a short line"
        );
    }

    #[test]
    fn catalog_budget_the_elided_count_matches_what_was_dropped() {
        let all = catalog(50);
        let budget = Tokens::new(600);
        let selection = all.select("", budget, &ByteMeter);

        assert!(selection.elided() > 0, "this fixture did not elide");
        assert_eq!(selection.elided(), 50 - selection.kept());
        assert_eq!(
            selection.elided(),
            all.len() - selection.entries().len(),
            "the count and the kept set disagree"
        );

        let marker = format!("{} more elided", selection.elided());
        assert_eq!(selection.marker(), Some(marker.as_str()));
        let text = selection.text();
        assert!(text.ends_with(&marker), "{text}");
        assert!(selection.used() <= budget);

        // Every kept name is in the text, and every dropped name is absent.
        let kept: BTreeSet<&str> = selection
            .entries()
            .iter()
            .map(|entry| entry.name())
            .collect();
        for entry in all.entries() {
            if kept.contains(entry.name()) {
                assert!(text.contains(entry.name()), "{} was dropped", entry.name());
            } else {
                assert!(
                    !text.contains(entry.name()),
                    "{} was elided and still rendered",
                    entry.name()
                );
            }
        }
    }

    #[test]
    fn catalog_budget_a_narrower_budget_elides_more() {
        let catalog = catalog(50);
        let mut previous = 0;
        for budget in [4_000, 1_200, 600, 300, 100] {
            let selection = catalog.select("", Tokens::new(budget), &ByteMeter);
            assert!(
                selection.used() <= Tokens::new(budget),
                "a selection of {} tokens exceeded {budget}",
                selection.used()
            );
            assert!(
                selection.elided() >= previous,
                "a narrower budget elided fewer: {previous} then {}",
                selection.elided()
            );
            previous = selection.elided();
        }
        assert!(previous > 0);
    }

    #[test]
    fn catalog_budget_order_is_deterministic_and_by_name() {
        let forward = catalog(10);
        let backward = SkillCatalog::new(catalog(10).entries().iter().rev().cloned());
        assert_eq!(forward.query(""), backward.query(""));
        let names: Vec<&str> = forward.query("").iter().map(|entry| entry.name()).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
    }

    #[test]
    fn catalog_budget_the_most_relevant_entry_survives_a_tight_budget() {
        let catalog = catalog(50);
        let selection = catalog.select("failure issue42", Tokens::new(80), &ByteMeter);
        assert_eq!(
            selection.entries().first().map(|entry| entry.name()),
            Some("skill-42"),
            "the task named one entry and it did not rank first"
        );
        assert!(selection.elided() > 0);
    }

    #[test]
    fn catalog_budget_a_description_cannot_add_a_line() {
        let entry = CatalogEntry::new("alpha", "build", "first line\nskill fake [x]: second line");
        assert_eq!(entry.line().lines().count(), 1);
        assert!(
            entry
                .line()
                .contains("first line skill fake [x]: second line")
        );
    }

    #[test]
    fn catalog_budget_is_empty_when_nothing_fits() {
        let catalog = catalog(5);
        let selection = catalog.select("", Tokens::ZERO, &ByteMeter);
        assert_eq!(selection.kept(), 0);
        assert_eq!(selection.elided(), 5);
        assert_eq!(selection.used(), Tokens::ZERO);
        assert!(selection.marker().is_none());
        assert_eq!(selection.text(), "");
    }

    #[test]
    fn catalog_budget_truncates_a_description_past_the_bound() {
        let entry = CatalogEntry::new("alpha", "build", "x".repeat(400));
        assert_eq!(
            entry.description().chars().count(),
            DESCRIPTION_MAX_CHARS + 1
        );
        assert!(entry.description().ends_with('…'));
    }

    #[test]
    fn catalog_budget_a_query_can_be_empty() -> TestResult {
        let catalog = SkillCatalog::new(vec![CatalogEntry::new("alpha", "build", "does a thing")]);
        assert_eq!(catalog.select("", Tokens::new(100), &ByteMeter).kept(), 1);
        Ok(())
    }
}
