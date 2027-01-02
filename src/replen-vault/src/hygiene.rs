//! Vault hygiene: the findings `replen doctor --vault` has no room for.
//!
//! # Why this is a report and not a refusal
//!
//! Every finding here is a fact about the vault, not about a file: a link that
//! lands nowhere, a note nobody links to, a claim the code moved out from
//! under. The note still parses and still says something, so refusing the
//! vault over one finding would hide every other note behind it, and the fix
//! is a human editing prose or code. The report answers all the questions
//! together and leaves the exit code to the caller.
//!
//! # The questions, and which mechanism answers each
//!
//! | Question | Answered by | Field |
//! |---|---|---|
//! | Which wikilinks land nowhere | [`crate::replen_vault::links::LinkGraph`] | [`VaultHygiene::broken_links`] |
//! | Which symbol claims nothing answers to | [`crate::replen_vault::symbols::SymbolMap`] | [`VaultHygiene::broken_claims`] |
//! | Which links the code moved out from under | [`crate::replen_vault::symbols::SymbolMap`] | [`VaultHygiene::stale_links`] |
//! | Which notes in a visibility folder declare no `visibility` | [`NoteIndex`] | [`VaultHygiene::missing_frontmatter`] |
//! | Which notes claim no code at all | [`crate::replen_vault::symbols::SymbolMap`] | [`VaultHygiene::notes_without_claim`] |
//! | Which catalog symbols no note claims | [`crate::replen_vault::symbols::SymbolMap`] | [`VaultHygiene::symbols_without_note`] |
//! | Which notes no other note links to | [`crate::replen_vault::links::LinkGraph`] | [`VaultHygiene::orphans`] |
//! | Which exemptions carry no review date | [`Exemption`] | [`VaultHygiene::undated_exemptions`] |
//!
//! A **broken link** and a **broken claim** are deliberately two fields. A
//! [`crate::replen_vault::links::BrokenLink`] is a wikilink that names no note; a
//! [`crate::replen_vault::symbols::DanglingClaim`] is a claim that names code and does not
//! resolve. One word for both would make a reader ask which kind a row is.
//!
//! A **stale link** is the third case, and it is neither of the other two: the
//! link still resolves, or it resolved once and its identity is gone. A
//! [`crate::replen_vault::symbols::SymbolLink`] carrying an
//! [`crate::replen_vault::symbols::IdentityChange`] is stale because the code moved while
//! the note stayed; a [`crate::replen_vault::symbols::DanglingClaim`] whose problem is
//! [`crate::replen_vault::symbols::SymbolProblem::Orphaned`] is stale because the identity
//! the note recorded no longer exists. Both mean "a human should look", and
//! neither is a missing note.
//!
//! # Orphans of two kinds
//!
//! [`VaultHygiene::orphans`] is the link graph's answer: no other note links
//! to this one, so a reader cannot reach it by following prose.
//! [`VaultHygiene::notes_without_claim`] is the symbol map's: the note claims
//! no code at all, so the code cannot reach it either. A note can be one and
//! not the other, which is why they are not merged.
//!
//! # An exemption is a dated promise
//!
//! An exemption says "this code need not be documented", and the tree's policy
//! (`docs/coverage.md`, `.replen/coverage.toml`) allows that only with a reason
//! and a review date. [`Exemption`] is the vault's reading of one: a path, a
//! kind, a reason and an optional date. An exemption whose date is absent,
//! empty or not a calendar date is a policy error, and it is reported here
//! rather than accepted, because an exemption without an expiry is a
//! permanent hole nobody agreed to.
//!
//! # What this module does not do
//!
//! It reads no file and opens no vault: it takes an index, a symbol map and
//! the exemptions as values, the way [`crate::replen_vault::links::LinkGraph`] takes the
//! notes. That keeps the report deterministic from its inputs and lets a test
//! state a vault exactly.

use std::fmt::Write as _;

use crate::replen_graph::SymbolRef;

use crate::replen_vault::index::NoteIndex;
use crate::replen_vault::links::BrokenLink;
use crate::replen_vault::note::NotePath;
use crate::replen_vault::symbols::{
    DanglingClaim, IdentityChange, SymbolLink, SymbolMap, SymbolProblem,
};

/// Why a symbol link is stale.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum StaleReason {
    /// The link resolved, and the symbol's identity moved under it.
    IdentityChanged {
        /// The identity the note recorded.
        previous: SymbolRef,
        /// The identity the link resolves to now.
        current: SymbolRef,
    },
    /// The identity the note recorded is gone, with no safe relink.
    Orphaned {
        /// The identity the note recorded.
        anchored: SymbolRef,
    },
}

impl core::fmt::Display for StaleReason {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::IdentityChanged { previous, current } => {
                write!(formatter, "the symbol moved from {previous} to {current}")
            }
            Self::Orphaned { anchored } => {
                write!(formatter, "the identity it described is gone ({anchored})")
            }
        }
    }
}

/// A link from a note to code that moved, or that is gone.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StaleLink {
    note: NotePath,
    line: usize,
    target: String,
    reason: StaleReason,
}

impl StaleLink {
    /// The note the link is written in.
    #[must_use]
    pub const fn note(&self) -> &NotePath {
        &self.note
    }

    /// The line the link is written on, 1-based.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// The claim as the note wrote it.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// Why the link is stale.
    #[must_use]
    pub const fn reason(&self) -> &StaleReason {
        &self.reason
    }
}

impl core::fmt::Display for StaleLink {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            formatter,
            "{}:{} {}: {}",
            self.note, self.line, self.target, self.reason
        )
    }
}

/// One exemption, as the coverage policy declares it.
///
/// The date is optional here because the policy makes it mandatory, and this
/// type has to be able to hold the file that got it wrong: an exemption that
/// could only exist when dated could not be reported as undated.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Exemption {
    path: String,
    kind: String,
    reason: String,
    review_date: Option<String>,
}

impl Exemption {
    /// An exemption with no review date yet.
    ///
    /// It is legal as a value and a finding as a policy: the date is what
    /// [`VaultHygiene::undated_exemptions`] reports.
    #[must_use]
    pub fn new(
        path: impl Into<String>,
        kind: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            kind: kind.into(),
            reason: reason.into(),
            review_date: None,
        }
    }

    /// The same exemption, with the day a human must look again.
    #[must_use]
    pub fn dated(mut self, date: impl Into<String>) -> Self {
        self.review_date = Some(date.into());
        self
    }

    /// The exempted path or glob.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Why the code is exempt: `generated`, `vendored` or `test-only`.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// What makes the code exempt, in prose.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// The day a human must look again, as the policy declared it.
    #[must_use]
    pub fn review_date(&self) -> Option<&str> {
        self.review_date.as_deref()
    }

    /// Whether the review date is a calendar date.
    ///
    /// The shape is `YYYY-MM-DD`, and the day is checked against the month so
    /// `2027-02-30` is refused rather than sorted. Nothing here reads the
    /// host clock: whether the date has passed is a human's question, and the
    /// report says only whether a date exists.
    #[must_use]
    pub fn is_dated(&self) -> bool {
        self.review_date.as_deref().is_some_and(is_calendar_date)
    }
}

impl core::fmt::Display for Exemption {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{} ({}): {}", self.path, self.kind, self.reason)?;
        if let Some(date) = &self.review_date {
            write!(formatter, " - review by {date}")?;
        }
        Ok(())
    }
}

/// Whether `text` is a `YYYY-MM-DD` date that exists on a calendar.
fn is_calendar_date(text: &str) -> bool {
    let mut parts = text.split('-');
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return false;
    }
    if !year.bytes().all(|byte| byte.is_ascii_digit())
        || !month.bytes().all(|byte| byte.is_ascii_digit())
        || !day.bytes().all(|byte| byte.is_ascii_digit())
    {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        year.parse::<u32>(),
        month.parse::<u32>(),
        day.parse::<u32>(),
    ) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=last).contains(&day)
}

/// Every hygiene finding for one reading of a vault.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultHygiene {
    broken_links: Vec<BrokenLink>,
    broken_claims: Vec<DanglingClaim>,
    stale_links: Vec<StaleLink>,
    missing_frontmatter: Vec<NotePath>,
    notes_without_claim: Vec<NotePath>,
    symbols_without_note: Vec<SymbolRef>,
    orphans: Vec<NotePath>,
    undated_exemptions: Vec<Exemption>,
}

impl VaultHygiene {
    /// Answer every hygiene question from `index`, `symbols` and `exemptions`.
    ///
    /// `symbols` should be the map built from the same notes the `index` holds
    /// (the crate's usual construction is [`crate::replen_vault::symbols::SymbolNote::from`]
    /// over each [`crate::replen_vault::index::IndexedNote`]); a map over other notes answers
    /// about those notes, and this report does not check the two agree.
    #[must_use]
    pub fn inspect(index: &NoteIndex, symbols: &SymbolMap, exemptions: &[Exemption]) -> Self {
        let mut stale_links: Vec<StaleLink> =
            symbols.links().iter().filter_map(stale_from_link).collect();
        let mut broken_claims: Vec<DanglingClaim> = Vec::new();
        for claim in symbols.dangling_claims() {
            match claim.problem() {
                SymbolProblem::Orphaned { anchored, .. } => stale_links.push(StaleLink {
                    note: claim.note().clone(),
                    line: claim.line(),
                    target: claim.target().to_owned(),
                    reason: StaleReason::Orphaned {
                        anchored: anchored.clone(),
                    },
                }),
                _ => broken_claims.push(claim.clone()),
            }
        }

        let missing_frontmatter = index
            .notes()
            .iter()
            .filter(|note| note.folder_visibility().is_some() && note.visibility().is_none())
            .map(|note| note.path().clone())
            .collect();

        let undated_exemptions = exemptions
            .iter()
            .filter(|exemption| !exemption.is_dated())
            .cloned()
            .collect();

        Self {
            broken_links: index.broken_links().to_vec(),
            broken_claims,
            stale_links,
            missing_frontmatter,
            notes_without_claim: symbols.orphan_notes().to_vec(),
            symbols_without_note: symbols.unmapped_symbols().to_vec(),
            orphans: index.orphans().to_vec(),
            undated_exemptions,
        }
    }

    /// The wikilinks that land nowhere, in note and line order.
    #[must_use]
    pub fn broken_links(&self) -> &[BrokenLink] {
        &self.broken_links
    }

    /// The symbol claims nothing answers to, in note and line order.
    #[must_use]
    pub fn broken_claims(&self) -> &[DanglingClaim] {
        &self.broken_claims
    }

    /// The links the code moved out from under, in note and line order.
    #[must_use]
    pub fn stale_links(&self) -> &[StaleLink] {
        &self.stale_links
    }

    /// The notes in a visibility folder that declare no `visibility`.
    #[must_use]
    pub fn missing_frontmatter(&self) -> &[NotePath] {
        &self.missing_frontmatter
    }

    /// The notes that claim no code at all.
    #[must_use]
    pub fn notes_without_claim(&self) -> &[NotePath] {
        &self.notes_without_claim
    }

    /// The catalog symbols no note claims, in identity order.
    #[must_use]
    pub fn symbols_without_note(&self) -> &[SymbolRef] {
        &self.symbols_without_note
    }

    /// The notes no other note links to, in path order.
    #[must_use]
    pub fn orphans(&self) -> &[NotePath] {
        &self.orphans
    }

    /// The exemptions whose review date is absent or not a calendar date.
    #[must_use]
    pub fn undated_exemptions(&self) -> &[Exemption] {
        &self.undated_exemptions
    }

    /// Whether there is nothing to fix.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.broken_links.is_empty()
            && self.broken_claims.is_empty()
            && self.stale_links.is_empty()
            && self.missing_frontmatter.is_empty()
            && self.notes_without_claim.is_empty()
            && self.symbols_without_note.is_empty()
            && self.orphans.is_empty()
            && self.undated_exemptions.is_empty()
    }

    /// The report as plain text.
    ///
    /// A clean section prints `0` rather than disappearing, so a reader can
    /// tell "nothing found" from "not asked": the two have different fixes
    /// when a report looks unexpectedly short.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "broken links: {}", self.broken_links.len());
        for link in &self.broken_links {
            let _ = writeln!(out, "  {link}");
        }
        let _ = writeln!(out, "broken claims: {}", self.broken_claims.len());
        for claim in &self.broken_claims {
            let _ = writeln!(out, "  {claim}");
        }
        let _ = writeln!(out, "stale links: {}", self.stale_links.len());
        for link in &self.stale_links {
            let _ = writeln!(out, "  {link}");
        }
        let _ = writeln!(
            out,
            "missing frontmatter: {}",
            self.missing_frontmatter.len()
        );
        for note in &self.missing_frontmatter {
            let _ = writeln!(out, "  {note}");
        }
        let _ = writeln!(
            out,
            "notes with no claim: {}",
            self.notes_without_claim.len()
        );
        for note in &self.notes_without_claim {
            let _ = writeln!(out, "  {note}");
        }
        let _ = writeln!(
            out,
            "symbols with no note: {}",
            self.symbols_without_note.len()
        );
        for symbol in &self.symbols_without_note {
            let _ = writeln!(out, "  {symbol}");
        }
        let _ = writeln!(out, "orphans: {}", self.orphans.len());
        for note in &self.orphans {
            let _ = writeln!(out, "  {note}");
        }
        let _ = writeln!(
            out,
            "exemptions without a date: {}",
            self.undated_exemptions.len()
        );
        for exemption in &self.undated_exemptions {
            let _ = writeln!(out, "  {exemption}");
        }
        out
    }
}

/// The stale link a resolved symbol link leaves, when its identity moved.
fn stale_from_link(link: &SymbolLink) -> Option<StaleLink> {
    let change: &IdentityChange = link.identity_changed()?;
    Some(StaleLink {
        note: link.note().clone(),
        line: link.line(),
        target: link.target().to_owned(),
        reason: StaleReason::IdentityChanged {
            previous: change.previous().clone(),
            current: change.current().clone(),
        },
    })
}

#[cfg(test)]
mod tests {
    use crate::replen_graph::{ProjectKey, Range, SymbolRef};
    use crate::replen_testkit::TempDir;

    use super::*;
    use crate::replen_vault::index::{NoteIndex, Vocabulary};
    use crate::replen_vault::layout::Vault;
    use crate::replen_vault::note::Note;
    use crate::replen_vault::symbols::{CodeSymbol, SymbolMap, SymbolNote};

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    /// A workspace with a vault, the notes written, and the directory kept
    /// alive by the caller.
    fn workspace(label: &str, notes: &[(&str, &str)]) -> Fallible<(TempDir, Vault)> {
        let dir = TempDir::new(label)?;
        let vault = Vault::init(&dir.join("workspace"))?;
        for (path, source) in notes {
            write_note(&vault, &NotePath::parse(path)?, source)?;
        }
        Ok((dir, vault))
    }

    /// Write one fixture note through the crate's raw writer.
    ///
    /// `Note::write_raw` is a named write path (`tests/no_write_back.rs`), so a
    /// unit test that writes a fixture adds no second one.
    fn write_note(vault: &Vault, path: &NotePath, source: &str) -> Fallible<()> {
        let target = vault.path_of(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Note::parse(path.clone(), source.to_owned())?.write_raw(&target)?;
        Ok(())
    }

    /// The index of `vault`, with the two projects the fixtures claim.
    fn index_of(vault: &Vault) -> Fallible<NoteIndex> {
        Ok(NoteIndex::build_in(
            vault,
            &Vocabulary::new().with_projects(["alpha", "beta"]),
        )?)
    }

    /// The symbol map over every note the index holds.
    fn symbol_map(
        index: &NoteIndex,
        symbols: &[CodeSymbol],
        anchors: &[crate::replen_vault::symbols::SymbolAnchor],
    ) -> SymbolMap {
        let notes: Vec<SymbolNote> = index.notes().iter().map(SymbolNote::from).collect();
        SymbolMap::build(&notes, symbols, anchors)
    }

    /// A catalog symbol.
    fn code_symbol(
        project: &str,
        key: &str,
        human: &str,
        file: &str,
        signature: Option<&str>,
    ) -> Fallible<CodeSymbol> {
        let project = ProjectKey::parse(project)?;
        let mut symbol = CodeSymbol::new(
            SymbolRef::new(&project, key)?,
            human,
            file,
            Range::point(4, 0),
        )?;
        if let Some(signature) = signature {
            symbol = symbol.signed(signature)?;
        }
        Ok(symbol)
    }

    #[test]
    fn hygiene_reports_every_question_it_answers() -> Fallible<()> {
        let notes = [
            (
                "public/a.md",
                "---\ntitle: A\nvisibility: public\nclaims:\n  - alpha::Thing::run\n---\n\nSee [[missing]].\n",
            ),
            (
                "public/b.md",
                "---\ntitle: B\nvisibility: public\n---\n\nNo claims here.\n",
            ),
            ("internal/c.md", "Unfiled prose; no frontmatter.\n"),
        ];
        let (_dir, vault) = workspace("hygiene-all", &notes)?;
        let index = index_of(&vault)?;
        let claimed = code_symbol("alpha", "a#Thing::run", "Thing::run", "src/a.rs", None)?;
        let unclaimed = code_symbol("alpha", "a#Thing::other", "Thing::other", "src/a.rs", None)?;
        let map = symbol_map(&index, &[claimed, unclaimed.clone()], &[]);
        let exemptions = [
            Exemption::new("target/**", "generated", "build output"),
            Exemption::new("fixtures/**", "test-only", "test inputs").dated("2027-06-30"),
        ];

        let report = VaultHygiene::inspect(&index, &map, &exemptions);
        assert_eq!(report.broken_links().len(), 1);
        assert_eq!(report.broken_links()[0].target, "[[missing]]");
        assert_eq!(report.broken_claims(), []);
        assert_eq!(report.stale_links(), []);
        assert_eq!(
            report.missing_frontmatter(),
            [NotePath::parse("internal/c.md")?]
        );
        assert_eq!(
            report.notes_without_claim(),
            [
                NotePath::parse("internal/c.md")?,
                NotePath::parse("public/b.md")?
            ]
        );
        assert_eq!(
            report.symbols_without_note(),
            [unclaimed.id().clone()],
            "the catalog symbol no note claims is reported"
        );
        assert_eq!(
            report.orphans(),
            [
                NotePath::parse("internal/c.md")?,
                NotePath::parse("public/a.md")?,
                NotePath::parse("public/b.md")?
            ]
        );
        assert_eq!(report.undated_exemptions().len(), 1);
        assert_eq!(report.undated_exemptions()[0].path(), "target/**");
        assert!(!report.is_clean());
        Ok(())
    }

    #[test]
    fn hygiene_reports_a_link_the_code_moved_out_from_under() -> Fallible<()> {
        let notes = [(
            "public/a.md",
            "---\ntitle: A\nvisibility: public\nclaims:\n  - alpha::Thing::run\n---\n\nProse.\n",
        )];
        let (_dir, vault) = workspace("hygiene-stale", &notes)?;
        let index = index_of(&vault)?;
        let before = code_symbol(
            "alpha",
            "a#Thing::run",
            "Thing::run",
            "src/a.rs",
            Some("fn run(&self) -> u8"),
        )?;
        let first = symbol_map(&index, std::slice::from_ref(&before), &[]);

        // The container was renamed: same signature and short name, new
        // identity. The link survives and records the movement.
        let after = code_symbol(
            "alpha",
            "a#Other::run",
            "Other::run",
            "src/a.rs",
            Some("fn run(&self) -> u8"),
        )?;
        let second = symbol_map(&index, std::slice::from_ref(&after), first.anchors());
        let report = VaultHygiene::inspect(&index, &second, &[]);
        assert_eq!(report.stale_links().len(), 1, "one link moved");
        assert_eq!(report.stale_links()[0].note().as_str(), "public/a.md");
        assert_eq!(report.stale_links()[0].target(), "alpha::Thing::run");
        assert_eq!(
            report.stale_links()[0].reason(),
            &StaleReason::IdentityChanged {
                previous: before.id().clone(),
                current: after.id().clone(),
            }
        );
        assert_eq!(report.broken_claims(), []);

        // The symbol is gone entirely and the anchor remembers it.
        let gone = symbol_map(&index, &[], first.anchors());
        let report = VaultHygiene::inspect(&index, &gone, &[]);
        assert_eq!(report.stale_links().len(), 1, "one orphaned link");
        assert_eq!(
            report.stale_links()[0].reason(),
            &StaleReason::Orphaned {
                anchored: before.id().clone(),
            }
        );
        assert_eq!(report.broken_claims(), []);
        Ok(())
    }

    #[test]
    fn hygiene_reports_a_claim_nothing_answers_to() -> Fallible<()> {
        let notes = [(
            "public/a.md",
            "---\ntitle: A\nvisibility: public\nclaims:\n  - alpha::Missing::run\n---\n\nProse.\n",
        )];
        let (_dir, vault) = workspace("hygiene-broken-claim", &notes)?;
        let index = index_of(&vault)?;
        let map = symbol_map(&index, &[], &[]);
        let report = VaultHygiene::inspect(&index, &map, &[]);
        assert_eq!(report.broken_claims().len(), 1);
        assert_eq!(report.broken_claims()[0].target(), "alpha::Missing::run");
        assert!(
            report.stale_links().is_empty(),
            "a claim that never resolved is not stale"
        );
        assert!(
            report.broken_claims()[0]
                .to_string()
                .contains("alpha::Missing::run"),
            "the finding names the claim"
        );
        Ok(())
    }

    #[test]
    fn hygiene_refuses_an_exemption_without_a_calendar_date() -> Fallible<()> {
        let (_dir, vault) = workspace("hygiene-exemptions", &[])?;
        let index = index_of(&vault)?;
        let map = symbol_map(&index, &[], &[]);
        let exemptions = [
            Exemption::new("target/**", "generated", "build output"),
            Exemption::new("fixtures/**", "test-only", "inputs").dated(""),
            Exemption::new("vendor/**", "vendored", "third party").dated("2027-02-30"),
            Exemption::new("benches/**", "test-only", "benchmarks").dated("2027-6-30"),
            Exemption::new("crates/*/tests/**", "test-only", "tests").dated("2027-06-30"),
            Exemption::new("docs/**", "generated", "generated pages").dated("2028-02-29"),
        ];
        let report = VaultHygiene::inspect(&index, &map, &exemptions);
        assert_eq!(
            report.undated_exemptions().len(),
            4,
            "absent, empty, a day that does not exist and a two-digit month"
        );
        assert!(
            report
                .undated_exemptions()
                .iter()
                .all(|exemption| !exemption.is_dated())
        );
        assert!(exemptions[4].is_dated());
        assert!(exemptions[5].is_dated(), "2028 is a leap year");
        assert!(!exemptions[3].is_dated(), "a month is two digits");
        Ok(())
    }

    #[test]
    fn hygiene_is_clean_when_nothing_is_wrong() -> Fallible<()> {
        let notes = [
            (
                "public/a.md",
                "---\ntitle: A\nvisibility: public\nclaims:\n  - alpha::A::run\n---\n\nSee [[b]].\n",
            ),
            (
                "public/b.md",
                "---\ntitle: B\nvisibility: public\nclaims:\n  - alpha::B::run\n---\n\nSee [[a]].\n",
            ),
        ];
        let (_dir, vault) = workspace("hygiene-clean", &notes)?;
        let index = index_of(&vault)?;
        let a = code_symbol("alpha", "a#A::run", "A::run", "src/a.rs", None)?;
        let b = code_symbol("alpha", "b#B::run", "B::run", "src/b.rs", None)?;
        let map = symbol_map(&index, &[a, b], &[]);
        let exemptions = [Exemption::new("target/**", "generated", "output").dated("2027-06-30")];
        let report = VaultHygiene::inspect(&index, &map, &exemptions);
        assert!(
            report.is_clean(),
            "the clean control must be clean:\n{}",
            report.render()
        );
        Ok(())
    }

    #[test]
    fn hygiene_render_names_every_section() -> Fallible<()> {
        let (_dir, vault) = workspace("hygiene-render", &[])?;
        let index = index_of(&vault)?;
        let map = symbol_map(&index, &[], &[]);
        let report = VaultHygiene::inspect(&index, &map, &[]);
        let rendered = report.render();
        for section in [
            "broken links:",
            "broken claims:",
            "stale links:",
            "missing frontmatter:",
            "notes with no claim:",
            "symbols with no note:",
            "orphans:",
            "exemptions without a date:",
        ] {
            assert!(
                rendered.contains(section),
                "the report does not name `{section}`:\n{rendered}"
            );
        }
        assert!(report.is_clean(), "an empty vault has no findings");
        Ok(())
    }
}
