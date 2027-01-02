//! Generated coverage cards, and the Bases file that reads them.
//!
//! # The problem this solves
//!
//! Coverage is derived from hashes and the lockfile, so it must never be
//! written into a source note: every compile would rewrite prose, every note
//! would become a merge conflict, and a status would outlive the fact it
//! describes. But a human reads the vault in Obsidian, and Obsidian needs a
//! property to sort on.
//!
//! So the derived state is projected into **generated cards**: one Markdown
//! note per module under [`cards_dir`], carrying the status, the counts, the
//! category, the visibility and the reviewed commit. A source note stays
//! byte-identical. The cards are not source; the header on every one of them
//! says so and names the command that refreshes them.
//!
//! # One card per module
//!
//! The module is the file a claim's symbols live in. A symbol claim whose
//! fingerprints are known contributes the module of every symbol it selects; a
//! file or path claim contributes each file it resolves; an orphaned or
//! unknown claim whose target is still parseable contributes the path the
//! target names, and one whose target names no path lands in the
//! [`UNRESOLVED_MODULE`] card rather than disappearing. Symbols no reviewed
//! claim names ([`CompileReport::uncovered`]) are counted in the card of the
//! file they live in.
//!
//! A piece of code with no note and no card is the one state a report must not
//! produce, because nothing would say the code exists. The reverse case is
//! deliberate in the compile projection: under [`Cards::generate`] a lockfile
//! row whose note no longer exists is not compiled, so it is not on a card; the
//! lockfile is where that history stays. [`Cards::from_lockfile`], the
//! projection `replen vault report` uses, reads the lockfile directly and has no
//! compile to decide with, so it does project such a row: the row's module is
//! derived from its own hashes or target and its counts are the last status the
//! compile wrote. The card's category and visibility fall back to
//! `uncategorised` and `unknown`, because the note that declared them is the
//! file that is gone.
//!
//! # The status is the worst one
//!
//! A card names its worst status, because a module with one orphaned claim is
//! not "mostly fresh". The order is total:
//!
//! | rank | status |
//! |---|---|
//! | 0 | `orphaned` |
//! | 1 | any `stale:*` |
//! | 2 | `uncovered` |
//! | 3 | `unknown` |
//! | 4 | `draft` |
//! | 5 | `fresh` |
//!
//! The rank is written to the card as `rank`, so a Bases view can sort
//! "worst first" without asking its expression language to know this table.
//!
//! # The reviewed commit
//!
//! A card carries the lexicographically greatest reviewed commit among its
//! claims, when any claim was reviewed. Commit ids carry no order the compiler
//! can read, so this is a canonical representative, not a claim about which
//! review happened last; the lockfile keeps every row and every commit.
//!
//! # Idempotence
//!
//! [`Cards::write`] compares bytes before writing: a second run over the same
//! report leaves every card, the Bases file and their modification times
//! untouched. Cards of modules that no longer exist are removed, but only when
//! the file **opens** with this generator's header - the frontmatter block
//! [`Card::render`] writes first - so a human note under the same folder is
//! not deleted merely because it quotes the marker in its prose. A symlink at
//! an expected generated path, or at any directory between it and the output
//! root, is refused rather than followed: a link is never the generator's own
//! file, and writing through one would land in its target. The default output
//! root itself is checked too: it is derived from the workspace root rather
//! than named by the caller, so a link at the marker, `vault` or `_meta` is
//! refused by [`default_output`].
//!
//! # The Bases file
//!
//! [`Cards::base`] is the live table: one view by status, one by category, one
//! by visibility and one worst first. It reads the generated cards and never a
//! source note, and it sorts on the numeric `rank` property rather than asking
//! a formula to reproduce the table above.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_vault::{Document, NotePath};

use crate::replen_coverage::claims::AiDeclarations;
use crate::replen_coverage::lock::{ClaimKind, LockEntry, Lockfile};
use crate::replen_coverage::resolve::{
    CompileReport, CompiledClaim, NoteDocument, StaleReason, Status, UnknownReason,
};

/// The folder the generated cards live in, repository-relative.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path.
#[must_use]
pub fn cards_dir() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("vault/_meta/coverage")
}

/// The Bases file that reads the cards, repository-relative.
#[must_use]
pub fn base_path() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("vault/_meta/coverage.base")
}

/// The command that regenerates every card and the Bases file.
pub const REFRESH: &str = "replen vault report";

/// The name every card names as its generator.
pub const GENERATOR: &str = "replen vault report";

/// The card that holds a claim no module could be derived for.
pub const UNRESOLVED_MODULE: &str = "unresolved";

/// How a status ranks, worst first.
///
/// Kept as one function because the card, the Bases sort and the tests must
/// agree; a second table would drift from this one.
#[must_use]
pub const fn rank(status: Status) -> u8 {
    match status {
        Status::Orphaned => 0,
        Status::Stale(_) => 1,
        Status::Uncovered => 2,
        Status::Unknown(_) => 3,
        Status::Draft => 4,
        Status::Fresh => 5,
    }
}

/// The worse of two statuses.
const fn worse(left: Status, right: Status) -> Status {
    if rank(right) < rank(left) {
        right
    } else {
        left
    }
}

/// How many claims of each status one module holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Counts {
    fresh: usize,
    stale: usize,
    orphaned: usize,
    unknown: usize,
    draft: usize,
    uncovered: usize,
}

impl Counts {
    /// Claims whose status is `fresh`.
    #[must_use]
    pub const fn fresh(&self) -> usize {
        self.fresh
    }

    /// Claims whose status is any `stale:*`.
    #[must_use]
    pub const fn stale(&self) -> usize {
        self.stale
    }

    /// Claims whose status is `orphaned`.
    #[must_use]
    pub const fn orphaned(&self) -> usize {
        self.orphaned
    }

    /// Claims whose status is `unknown`.
    #[must_use]
    pub const fn unknown(&self) -> usize {
        self.unknown
    }

    /// Claims whose status is `draft`.
    #[must_use]
    pub const fn draft(&self) -> usize {
        self.draft
    }

    /// Symbols no reviewed claim names.
    #[must_use]
    pub const fn uncovered(&self) -> usize {
        self.uncovered
    }

    /// Every claim the module holds, whatever its status.
    #[must_use]
    pub const fn claims(&self) -> usize {
        self.fresh + self.stale + self.orphaned + self.unknown + self.draft
    }

    /// Claims that count as coverage: fresh and every `stale:*`.
    #[must_use]
    pub const fn covered(&self) -> usize {
        self.fresh + self.stale
    }

    /// Every claim plus every uncovered symbol.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.claims() + self.uncovered
    }

    /// Count one claim.
    const fn count(&mut self, status: Status) {
        match status {
            Status::Fresh => self.fresh += 1,
            Status::Stale(_) => self.stale += 1,
            Status::Orphaned => self.orphaned += 1,
            Status::Unknown(_) => self.unknown += 1,
            Status::Draft => self.draft += 1,
            Status::Uncovered => self.uncovered += 1,
        }
    }
}

/// One generated card: a module and the coverage facts the report projects.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Card {
    module: String,
    status: Status,
    category: String,
    visibility: String,
    counts: Counts,
    reviewed_commit: Option<String>,
}

impl Card {
    /// The module path, as the code catalog spells it.
    #[must_use]
    pub fn module(&self) -> &str {
        &self.module
    }

    /// The worst status of any claim or uncovered symbol in the module.
    #[must_use]
    pub const fn status(&self) -> Status {
        self.status
    }

    /// The rank of [`Card::status`], worst first.
    #[must_use]
    pub const fn rank(&self) -> u8 {
        rank(self.status)
    }

    /// The authored category the note declares, or `uncategorised`.
    #[must_use]
    pub fn category(&self) -> &str {
        &self.category
    }

    /// The authored visibility the note declares, or `unknown`.
    #[must_use]
    pub fn visibility(&self) -> &str {
        &self.visibility
    }

    /// The counts this card projects.
    #[must_use]
    pub const fn counts(&self) -> Counts {
        self.counts
    }

    /// The representative reviewed commit, when a claim was reviewed.
    #[must_use]
    pub fn reviewed_commit(&self) -> Option<&str> {
        self.reviewed_commit.as_deref()
    }

    /// The coarse status a canvas draws, mapping the claim-only states to the
    /// one colour a canvas has for "not covered".
    #[must_use]
    pub fn canvas_status(&self) -> crate::replen_graph::CoverageStatus {
        self.status
            .graph_status()
            .unwrap_or(crate::replen_graph::CoverageStatus::Unknown)
    }

    /// The card's Markdown, header included.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = String::new();
        text.push_str("---\n");
        text.push_str("generated: true\n");
        let _ = writeln!(text, "generator: {}", quote(GENERATOR));
        let _ = writeln!(text, "module: {}", quote(&self.module));
        let _ = writeln!(text, "status: {}", quote(self.status.as_str()));
        let _ = writeln!(text, "rank: {}", self.rank());
        let _ = writeln!(text, "category: {}", quote(&self.category));
        let _ = writeln!(text, "visibility: {}", quote(&self.visibility));
        let _ = writeln!(text, "claims: {}", self.counts.claims());
        let _ = writeln!(text, "covered: {}", self.counts.covered());
        let _ = writeln!(text, "fresh: {}", self.counts.fresh());
        let _ = writeln!(text, "stale: {}", self.counts.stale());
        let _ = writeln!(text, "orphaned: {}", self.counts.orphaned());
        let _ = writeln!(text, "unknown: {}", self.counts.unknown());
        let _ = writeln!(text, "draft: {}", self.counts.draft());
        let _ = writeln!(text, "uncovered: {}", self.counts.uncovered());
        let _ = writeln!(text, "total: {}", self.counts.total());
        if let Some(commit) = &self.reviewed_commit {
            let _ = writeln!(text, "reviewed_commit: {}", quote(commit));
        }
        text.push_str("---\n\n");
        let _ = writeln!(text, "# {}", self.module);
        text.push_str("\n> [!note] Generated card\n");
        text.push_str(
            "> This file is generated by `replen vault report` and is not a source\n\
             > note. Do not edit it: edit the note it projects, then refresh\n\
             > with `replen vault report`. The status is derived and is never\n\
             > written into a source note.\n\n",
        );
        text.push_str("| metric | count |\n|---|---|\n");
        let rows = [
            ("claims", self.counts.claims()),
            ("covered", self.counts.covered()),
            ("fresh", self.counts.fresh()),
            ("stale", self.counts.stale()),
            ("orphaned", self.counts.orphaned()),
            ("unknown", self.counts.unknown()),
            ("draft", self.counts.draft()),
            ("uncovered", self.counts.uncovered()),
            ("total", self.counts.total()),
        ];
        for (metric, count) in rows {
            let _ = writeln!(text, "| {metric} | {count} |");
        }
        text
    }

    /// The card's path under a repository root.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        cards_dir().join(card_name(&self.module))
    }
}

/// Every generated card for one compile.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Cards {
    cards: Vec<Card>,
}

impl Cards {
    /// Project `report` into one card per module.
    ///
    /// The projection is a pure function of its two inputs: the note sources
    /// supply the authored category and visibility, the compile supplies the
    /// derived status and the counts, and nothing reads a clock.
    #[must_use]
    pub fn generate(notes: &[NoteDocument], report: &CompileReport) -> Self {
        let mut modules: BTreeMap<String, Tally> = BTreeMap::new();
        for claim in report.claims() {
            for module in modules_of(claim) {
                let tally = modules.entry(module).or_default();
                tally.count(claim.status());
                if let Some(commit) = claim.reviewed_commit() {
                    tally.reviewed.insert(commit.to_owned());
                }
                if tally.note.is_none() {
                    tally.note = Some(claim.note().clone());
                }
            }
        }
        for uncovered in report.uncovered() {
            let tally = modules.entry(uncovered.file().to_owned()).or_default();
            tally.count(Status::Uncovered);
        }
        assemble(notes, modules)
    }

    /// Project the git-tracked lockfile into one card per module.
    ///
    /// This is the read a command line can make without a code catalog: the
    /// lockfile already carries the last status a compile wrote, the note, the
    /// target and the reviewed commit. The price is stated rather than hidden:
    /// an uncovered symbol is not in the lockfile, so its count is zero here;
    /// a claim whose target names no module lands in [`UNRESOLVED_MODULE`],
    /// exactly as in [`Cards::generate`].
    #[must_use]
    pub fn from_lockfile(notes: &[NoteDocument], lockfile: &Lockfile) -> Self {
        let mut modules: BTreeMap<String, Tally> = BTreeMap::new();
        for entry in lockfile.entries() {
            let Some(status) = status_of(entry.status()) else {
                continue;
            };
            let selected = modules_of_entry(entry);
            for module in selected {
                let tally = modules.entry(module).or_default();
                tally.count(status);
                if let Some(commit) = entry.reviewed_commit() {
                    tally.reviewed.insert(commit.to_owned());
                }
                if tally.note.is_none() {
                    tally.note = Some(entry.note().clone());
                }
            }
        }
        assemble(notes, modules)
    }

    /// The cards, in module order.
    #[must_use]
    pub fn cards(&self) -> &[Card] {
        &self.cards
    }

    /// The Bases file that reads the cards.
    ///
    /// It is constant: its filters name the generated folder and its views name
    /// properties every card carries, so a module that appears or disappears
    /// changes the table without changing this file.
    #[must_use]
    pub const fn base(&self) -> &'static str {
        BASE
    }

    /// Every card as `(repository-relative path, Markdown)`.
    #[must_use]
    pub fn texts(&self) -> Vec<(PathBuf, String)> {
        self.cards
            .iter()
            .map(|card| (card.path(), card.render()))
            .collect()
    }

    /// Every generated file as `(path under the output directory, text)`.
    ///
    /// The output directory is the vault's `_meta` folder: cards live under
    /// `coverage/` and the Bases file sits beside it. The relative paths are
    /// what the manifest hashes, so a rename here is a manifest change too.
    #[must_use]
    pub fn files(&self) -> Vec<(PathBuf, String)> {
        let mut files: Vec<(PathBuf, String)> = self
            .cards
            .iter()
            .map(|card| {
                (
                    Path::new("coverage").join(card_name(&card.module)),
                    card.render(),
                )
            })
            .collect();
        files.push((PathBuf::from("coverage.base"), BASE.to_owned()));
        files
    }

    /// Write the cards and the Bases file under `root`.
    ///
    /// `root` is the workspace root, so the generated files land under
    /// [`cards_dir`] and [`base_path`].
    ///
    /// # Errors
    ///
    /// Returns [`CardsError::Io`] when a directory cannot be created, a file
    /// cannot be read, written or removed, or the generated folder cannot be
    /// listed, and [`CardsError::Symlink`] when [`default_output`] meets a link
    /// between `root` and the generated folder, or a generated path below it
    /// is a link.
    pub fn write(&self, root: &Path) -> Result<WriteSummary, CardsError> {
        let base = default_output(root)?;
        self.write_in(&base)
    }

    /// Write the cards and the Bases file under the output directory `out`.
    ///
    /// `out` is the folder a caller names with `--out`: cards go under
    /// `out/coverage/` and the Bases file becomes `out/coverage.base`. A file
    /// whose bytes did not change is not written, so a second run changes no
    /// byte and no modification time. A generated card whose module is no
    /// longer in this report is removed; a file that does not open with this
    /// generator's header, and every symlink, is left alone.
    ///
    /// # Errors
    ///
    /// Returns [`CardsError::Io`] for the same reasons as [`Cards::write`],
    /// and [`CardsError::Symlink`] when a generated path or a directory above
    /// it is a link.
    pub fn write_to(&self, out: &Path) -> Result<WriteSummary, CardsError> {
        self.write_in(out)
    }

    /// Write under a directory that holds `coverage/` and `coverage.base`.
    fn write_in(&self, out: &Path) -> Result<WriteSummary, CardsError> {
        let mut summary = WriteSummary::default();
        let mut expected: BTreeSet<PathBuf> = BTreeSet::new();
        for (relative, text) in self.files() {
            let path = out.join(&relative);
            let is_base = relative == Path::new("coverage.base");
            let changed = write_if_changed(out, &path, &text)?;
            if is_base {
                summary.base_written = changed;
                continue;
            }
            expected.insert(path);
            if changed {
                summary.written += 1;
            } else {
                summary.unchanged += 1;
            }
        }
        summary.cards = self.cards.len();

        let cards_dir = out.join("coverage");
        let mut found = Vec::new();
        collect_markdown(&cards_dir, &mut found)?;
        for path in found {
            if expected.contains(&path) {
                continue;
            }
            // A link under the cards folder is not the generator's file, and
            // removing it would remove the link rather than the target but
            // reading it to decide would follow whatever it points at. Leave
            // every symlink alone; the file it names is not this report's.
            if is_symlink(&path)? {
                continue;
            }
            if is_generated(&path)? {
                std::fs::remove_file(&path).map_err(|source| CardsError::Io {
                    path: path.clone(),
                    source,
                })?;
                summary.removed += 1;
            }
        }
        Ok(summary)
    }
}

/// What one [`Cards::write`] did.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct WriteSummary {
    cards: usize,
    written: usize,
    unchanged: usize,
    removed: usize,
    base_written: bool,
}

impl WriteSummary {
    /// How many cards the report held.
    #[must_use]
    pub const fn cards(&self) -> usize {
        self.cards
    }

    /// How many card files were written.
    #[must_use]
    pub const fn written(&self) -> usize {
        self.written
    }

    /// How many card files already held the exact bytes.
    #[must_use]
    pub const fn unchanged(&self) -> usize {
        self.unchanged
    }

    /// How many stale generated cards were removed.
    #[must_use]
    pub const fn removed(&self) -> usize {
        self.removed
    }

    /// Whether the Bases file had to be written.
    #[must_use]
    pub const fn base_written(&self) -> bool {
        self.base_written
    }
}

/// What can stop a report from writing its generated files.
#[derive(Debug)]
pub enum CardsError {
    /// A generated path could not be read, written or removed.
    Io {
        /// The path the operation was about.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// A generated path, or a directory above it, is a symlink, which is never
    /// the generator's own file.
    Symlink {
        /// The link that was refused.
        path: PathBuf,
    },
}

impl std::fmt::Display for CardsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(formatter, "{}: {source}", path.display())
            }
            Self::Symlink { path } => {
                write!(
                    formatter,
                    "{}: refusing to write through a symlink",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for CardsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Symlink { .. } => None,
        }
    }
}

/// One module's accumulated facts while the cards are built.
#[derive(Default)]
struct Tally {
    counts: Counts,
    worst: Option<Status>,
    reviewed: BTreeSet<String>,
    note: Option<NotePath>,
}

impl Tally {
    /// Count one claim and keep the worst status, spelling included.
    fn count(&mut self, status: Status) {
        self.counts.count(status);
        self.worst = Some(self.worst.map_or(status, |current| worse(current, status)));
    }

    /// The worst status the tally saw.
    fn status(&self) -> Status {
        self.worst
            .unwrap_or(Status::Unknown(UnknownReason::MissingSource))
    }
}

/// The authored facts a note supplies, independent of its derived status.
struct NoteFacts {
    category: String,
    visibility: String,
}

impl NoteFacts {
    /// Read the note's top-level category and visibility, falling back to the
    /// `ai:` block and then to a word that says the note declared neither.
    fn of(note: &NoteDocument) -> Self {
        let document = Document::parse(note.source()).ok();
        let declarations = AiDeclarations::parse(note.path(), note.source()).ok();
        let scalar = |key: &str| {
            document
                .as_ref()
                .and_then(Document::frontmatter)
                .and_then(|frontmatter| frontmatter.scalar(key))
        };
        let category = scalar("category")
            .or_else(|| declarations.as_ref().and_then(AiDeclarations::category))
            .map_or_else(|| String::from("uncategorised"), str::to_owned);
        let visibility = scalar("visibility")
            .or_else(|| declarations.as_ref().and_then(AiDeclarations::visibility))
            .map_or_else(|| String::from("unknown"), str::to_owned);
        Self {
            category,
            visibility,
        }
    }
}

/// The content hash a generated-file manifest records.
///
/// BLAKE3, the hash the lockfile and the index already use, so the manifest
/// does not introduce a second way to spell a content address.
#[must_use]
pub fn content_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Turn the accumulated modules into cards, reading the authored facts.
fn assemble(notes: &[NoteDocument], modules: BTreeMap<String, Tally>) -> Cards {
    let facts: BTreeMap<&str, NoteFacts> = notes
        .iter()
        .map(|note| (note.path().as_str(), NoteFacts::of(note)))
        .collect();
    let cards = modules
        .into_iter()
        .map(|(module, tally)| {
            let (category, visibility) = tally.note.as_ref().map_or_else(
                || (String::from("uncategorised"), String::from("unknown")),
                |note| {
                    let facts = facts.get(note.as_str());
                    (
                        facts.map_or_else(
                            || String::from("uncategorised"),
                            |facts| facts.category.clone(),
                        ),
                        facts.map_or_else(
                            || String::from("unknown"),
                            |facts| facts.visibility.clone(),
                        ),
                    )
                },
            );
            Card {
                module,
                status: tally.status(),
                category,
                visibility,
                counts: tally.counts,
                reviewed_commit: tally.reviewed.into_iter().next_back(),
            }
        })
        .collect();
    Cards { cards }
}

/// The status a lockfile row spells, when it is one the compiler writes.
fn status_of(text: &str) -> Option<Status> {
    Some(match text {
        "fresh" => Status::Fresh,
        "stale:signature" => Status::Stale(StaleReason::Signature),
        "stale:body" => Status::Stale(StaleReason::Body),
        "stale:snippet" => Status::Stale(StaleReason::Snippet),
        "stale:dependency" => Status::Stale(StaleReason::Dependency),
        "orphaned" => Status::Orphaned,
        "unknown" => Status::Unknown(UnknownReason::MissingSource),
        "draft" => Status::Draft,
        _ => return None,
    })
}

/// The modules one lockfile row names.
fn modules_of_entry(entry: &LockEntry) -> BTreeSet<String> {
    let mut modules = BTreeSet::new();
    if let Some(hashes) = entry.hashes() {
        for symbol in hashes.nodes().keys() {
            if let Some((path, _)) = symbol.key().split_once('#') {
                modules.insert(path.to_owned());
            }
        }
    }
    if modules.is_empty() {
        modules.insert(
            target_module(entry.kind(), entry.target())
                .unwrap_or_else(|| String::from(UNRESOLVED_MODULE)),
        );
    }
    modules
}

/// The modules one claim names.
fn modules_of(claim: &CompiledClaim) -> BTreeSet<String> {
    let mut modules = BTreeSet::new();
    if let Some(fingerprint) = claim.fingerprint() {
        for symbol in fingerprint.nodes().keys() {
            if let Some((path, _)) = symbol.key().split_once('#') {
                modules.insert(path.to_owned());
            }
        }
    }
    if modules.is_empty() {
        modules.insert(
            target_module(claim.kind(), claim.target())
                .unwrap_or_else(|| String::from(UNRESOLVED_MODULE)),
        );
    }
    modules
}

/// The module a claim's target text names, when it names one it can parse.
fn target_module(kind: ClaimKind, target: &str) -> Option<String> {
    match kind {
        ClaimKind::Symbol => {
            let key = match target.split_once("::") {
                Some((head, rest)) if !head.contains('/') && !head.contains('#') => rest,
                _ => target,
            };
            let path = key.split_once('#').map_or(key, |(path, _)| path);
            path.contains('/').then(|| path.to_owned())
        }
        ClaimKind::File => (!target.is_empty()).then(|| target.to_owned()),
        ClaimKind::Path => {
            let prefix = target.split(['*', '?', '[']).next().unwrap_or(target);
            let prefix = prefix.trim_end_matches('/');
            (!prefix.is_empty()).then(|| prefix.to_owned())
        }
        ClaimKind::Query => None,
    }
}

/// A safe card filename for a module: nested by path, with `..` neutralised.
fn card_name(module: &str) -> PathBuf {
    let mut path = PathBuf::new();
    for component in module.replace('\\', "/").split('/') {
        let component = match component {
            "" | "." | ".." => "_",
            other => other,
        };
        path.push(component);
    }
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .map_or_else(|| String::from("_"), str::to_owned);
    path.set_file_name(format!("{name}.md"));
    path
}

/// A quoted YAML scalar.
fn quote(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Whether `path` is a symlink, without following it.
fn is_symlink(path: &Path) -> Result<bool, CardsError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.file_type().is_symlink()),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(CardsError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// The default output directory under a workspace root, refused when a
/// symlink sits on the way to it.
///
/// [`Cards::write`] derives `vault/_meta` under the marker from the workspace root, and so
/// does `replen vault report` when `--out` is not given. That path is not the
/// caller's choice: a link at the marker, `vault` or `_meta` would redirect the
/// whole generated set into the vault's source notes, which is the one place a
/// report must never write. Every component from the workspace root down to
/// and including the output directory is checked with `symlink_metadata`, so a
/// link is seen rather than followed.
///
/// # Errors
///
/// Returns [`CardsError::Symlink`] naming the first link between `root` and
/// the output directory, and [`CardsError::Io`] when a component cannot be
/// inspected.
pub fn default_output(root: &Path) -> Result<PathBuf, CardsError> {
    let cards = cards_dir();
    let relative = cards.parent().unwrap_or(&cards);
    if let Some(link) = symlinks_below(root, relative)? {
        return Err(CardsError::Symlink { path: link });
    }
    Ok(root.join(relative))
}

/// The first component of `relative` below `root` that is a symlink, when one
/// exists.
///
/// The walk uses `symlink_metadata` so a link is seen rather than followed: a
/// link at `coverage/` would otherwise redirect every write beneath it and the
/// final path would look like an ordinary file. The root itself is not checked
/// here: a path the caller named with `--out` is the caller's choice, and the
/// default output directory has already been checked by [`default_output`].
fn symlinks_below(root: &Path, relative: &Path) -> Result<Option<PathBuf>, CardsError> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Ok(Some(current));
            }
            Ok(_) => {}
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(CardsError::Io {
                    path: current,
                    source,
                });
            }
        }
    }
    Ok(None)
}

/// The first component of `path` below `root` that is a symlink, when one
/// exists.
fn symlinked_component(root: &Path, path: &Path) -> Result<Option<PathBuf>, CardsError> {
    let Ok(relative) = path.strip_prefix(root) else {
        // Every caller builds the path under the root. A stray path is
        // refused rather than written without the check.
        return Ok(Some(path.to_path_buf()));
    };
    symlinks_below(root, relative)
}

/// Write `text` when it differs from the file's current bytes.
///
/// A symlink at `path`, or at any component of it below `root`, is refused
/// before it is read or written. The path is the one the generator itself
/// owns, so a link there is not the generator's file; following it would
/// overwrite whatever it points at, and a source note is the target worth
/// caring about. A link at a parent such as `coverage/` redirects every write
/// beneath it, so the final path's own check would not see it.
///
/// A hard link is not detected: it is a second name for the file rather than a
/// path the repository can carry, so overwriting through it changes the other
/// name's bytes as a local write. The guard protects the vault from a
/// committable redirect, not from every alias on the disk.
fn write_if_changed(root: &Path, path: &Path, text: &str) -> Result<bool, CardsError> {
    if let Some(link) = symlinked_component(root, path)? {
        return Err(CardsError::Symlink { path: link });
    }
    match std::fs::read(path) {
        Ok(existing) if existing == text.as_bytes() => return Ok(false),
        Ok(_) => {}
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(CardsError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| CardsError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    std::fs::write(path, text).map_err(|source| CardsError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(true)
}

/// Collect every `.md` file under `dir`, recursively.
fn collect_markdown(dir: &Path, found: &mut Vec<PathBuf>) -> Result<(), CardsError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(CardsError::Io {
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    for entry in entries {
        let entry = entry.map_err(|source| CardsError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|source| CardsError::Io {
            path: path.clone(),
            source,
        })?;
        if kind.is_dir() {
            collect_markdown(&path, found)?;
        } else if kind.is_file() && path.extension().is_some_and(|extension| extension == "md") {
            found.push(path);
        }
    }
    Ok(())
}

/// The header a generated card opens with: the three lines [`Card::render`]
/// writes before any fact. The check is a prefix rather than a search because
/// a note that merely quotes the marker is still a note.
fn header() -> String {
    format!("---\ngenerated: true\ngenerator: {}\n", quote(GENERATOR))
}

/// Whether a file opens with this generator's header.
fn is_generated(path: &Path) -> Result<bool, CardsError> {
    let text = std::fs::read_to_string(path).map_err(|source| CardsError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(text.starts_with(&header()))
}

/// The Bases file. See [`Cards::base`].
const BASE: &str = "\
# Generated by `replen vault report`; do not edit.
# Refresh with `replen vault report`.
filters:
  and:
    - 'file.inFolder(\"_meta/coverage\")'
properties:
  status:
    displayName: Status
  category:
    displayName: Category
  visibility:
    displayName: Visibility
  covered:
    displayName: Covered
  total:
    displayName: Total
  reviewed_commit:
    displayName: Reviewed commit
  rank:
    displayName: Worst rank
views:
  - type: table
    name: By status
    order:
      - status
      - file.name
      - category
      - visibility
      - covered
      - total
      - reviewed_commit
    sort:
      - property: status
        direction: ASC
      - property: file.name
        direction: ASC
  - type: table
    name: By category
    order:
      - category
      - status
      - file.name
      - visibility
      - covered
      - total
    sort:
      - property: category
        direction: ASC
      - property: rank
        direction: ASC
      - property: file.name
        direction: ASC
  - type: table
    name: By visibility
    order:
      - visibility
      - status
      - file.name
      - category
      - covered
      - total
    sort:
      - property: visibility
        direction: ASC
      - property: rank
        direction: ASC
      - property: file.name
        direction: ASC
  - type: table
    name: Worst first
    order:
      - rank
      - status
      - file.name
      - category
      - visibility
      - covered
      - total
      - reviewed_commit
    sort:
      - property: rank
        direction: ASC
      - property: file.name
        direction: ASC
";

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    use crate::replen_graph::{ProjectKey, Range, SymbolRef};
    use crate::replen_vault::{CodeSymbol, NotePath, Vocabulary};

    use super::*;
    use crate::replen_coverage::lock::Lockfile;
    use crate::replen_coverage::resolve::{Compiler, MemorySources, StaleReason};

    const KERNEL_SOURCE: &str = "crates/kernel/src/lib.rs";
    const OTHER_SOURCE: &str = "crates/other/src/lib.rs";

    fn fixture_notes() -> Result<Vec<NoteDocument>, Box<dyn Error>> {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"))
            .join("../../fixtures/coverage/cards");
        let mut notes = Vec::new();
        for name in ["kernel.md", "other.md"] {
            let text = std::fs::read_to_string(root.join(name))?;
            notes.push(NoteDocument::new(NotePath::parse(name)?, text));
        }
        Ok(notes)
    }

    #[derive(Clone, Copy)]
    enum ExtraSymbols {
        Include,
        Exclude,
    }

    fn symbols(extra: ExtraSymbols) -> Result<Vec<CodeSymbol>, Box<dyn Error>> {
        let project = ProjectKey::parse("kernel")?;
        let mut symbols = Vec::new();
        for (path, name, line, end) in [
            (KERNEL_SOURCE, "open", 0, 16),
            (KERNEL_SOURCE, "close", 1, 17),
            (OTHER_SOURCE, "run", 0, 15),
        ] {
            let id = SymbolRef::new(&project, format!("{path}#{name}"))?;
            symbols.push(CodeSymbol::new(
                id,
                name,
                path,
                Range::new(line, 0, line, end)?,
            )?);
        }
        if matches!(extra, ExtraSymbols::Include) {
            let id = SymbolRef::new(&project, format!("{KERNEL_SOURCE}#extra"))?;
            symbols.push(CodeSymbol::new(
                id,
                "extra",
                KERNEL_SOURCE,
                Range::new(1, 0, 1, 17)?,
            )?);
        }
        Ok(symbols)
    }

    fn sources(kernel_body: &str) -> MemorySources {
        let mut sources = MemorySources::new();
        sources.insert(KERNEL_SOURCE, kernel_body.to_owned());
        sources.insert(OTHER_SOURCE, "pub fn run() {}\n".to_owned());
        sources
    }

    fn compiler_for(
        catalog: Vec<CodeSymbol>,
        sources: MemorySources,
    ) -> Result<Compiler, Box<dyn Error>> {
        Ok(Compiler::new(catalog, Box::new(sources))
            .with_vocabulary(Vocabulary::new().with_projects(["kernel"])))
    }

    fn reviewed_lock(
        notes: &[NoteDocument],
        compiler: &Compiler,
        targets: &[&str],
    ) -> Result<Lockfile, Box<dyn Error>> {
        let mut lock = Lockfile::new();
        let first = compiler.compile(notes, &Lockfile::new());
        for target in targets {
            let claim = first
                .claims()
                .iter()
                .find(|claim| claim.target() == *target)
                .ok_or_else(|| format!("the fixture declares no claim {target}"))?;
            let note = notes
                .iter()
                .find(|note| note.path() == claim.note())
                .ok_or("the claim's note is not in the fixture")?;
            let reviewed = compiler.review(note, claim.id(), "8f1c2a4")?;
            lock.mark_reviewed(&reviewed);
        }
        Ok(lock)
    }

    fn card<'a>(cards: &'a Cards, module: &str) -> Result<&'a Card, Box<dyn Error>> {
        cards
            .cards()
            .iter()
            .find(|card| card.module() == module)
            .ok_or_else(|| format!("no card for {module}").into())
    }

    #[test]
    fn cards_one_card_per_module() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &report);
        let modules: Vec<&str> = cards.cards().iter().map(Card::module).collect();
        assert_eq!(modules, vec![KERNEL_SOURCE, OTHER_SOURCE]);
        assert_eq!(card(&cards, KERNEL_SOURCE)?.counts().claims(), 2);
        assert_eq!(card(&cards, OTHER_SOURCE)?.counts().claims(), 1);
        Ok(())
    }

    #[test]
    fn cards_from_lockfile_project_without_a_code_catalog() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let id = "0".repeat(64);
        let json = format!(
            r#"{{"version":2,"claims":[{{"id":"{id}","note":"kernel.md","kind":"symbol","target":"kernel::crates/kernel/src/lib.rs#open","status":"draft","reviewed_commit":null,"hashes":null}}]}}"#
        );
        let lock = Lockfile::parse(&json)?;
        let cards = Cards::from_lockfile(&notes, &lock);
        let kernel = card(&cards, KERNEL_SOURCE)?;
        assert_eq!(kernel.status(), Status::Draft);
        assert_eq!(kernel.counts().claims(), 1);
        assert_eq!(kernel.category(), "kernel");
        assert_eq!(kernel.visibility(), "internal");

        let files = cards.files();
        assert!(
            files
                .iter()
                .any(|(path, _)| path == Path::new("coverage.base"))
        );
        assert!(
            files
                .iter()
                .any(|(path, _)| { path == Path::new("coverage/crates/kernel/src/lib.rs.md") })
        );
        assert_eq!(content_hash(b"same"), content_hash(b"same"));
        assert_ne!(content_hash(b"same"), content_hash(b"other"));
        Ok(())
    }

    #[test]
    fn cards_from_lockfile_projects_a_row_whose_note_is_gone() -> Result<(), Box<dyn Error>> {
        // The lockfile is where a claim outlives its note. The projection the
        // command line uses reads it directly, so the row still lands on a
        // card; the authored category and visibility fall back because the
        // file that declared them is the one that is gone.
        let notes = fixture_notes()?;
        let id = "1".repeat(64);
        let json = format!(
            r#"{{"version":2,"claims":[{{"id":"{id}","note":"gone.md","kind":"symbol","target":"kernel::crates/kernel/src/lib.rs#open","status":"draft","reviewed_commit":null,"hashes":null}}]}}"#
        );
        let lock = Lockfile::parse(&json)?;
        assert!(
            notes.iter().all(|note| note.path().as_str() != "gone.md"),
            "the fixture must not contain the absent note"
        );

        let cards = Cards::from_lockfile(&notes, &lock);
        let kernel = card(&cards, KERNEL_SOURCE)?;
        assert_eq!(kernel.status(), Status::Draft);
        assert_eq!(kernel.counts().claims(), 1);
        assert_eq!(kernel.category(), "uncategorised");
        assert_eq!(kernel.visibility(), "unknown");
        Ok(())
    }

    #[test]
    fn cards_count_uncovered_and_pick_the_worst_status() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let lock = reviewed_lock(&notes, &compiler, &["kernel::open", "kernel::close"])?;

        let fresh = compiler.compile(&notes, &lock);
        let cards = Cards::generate(&notes, &fresh);
        assert_eq!(card(&cards, KERNEL_SOURCE)?.counts().fresh(), 2);
        assert_eq!(card(&cards, KERNEL_SOURCE)?.status(), Status::Fresh);

        let moved = sources("pub fn open() { changed(); }\npub fn close() {}\n");
        let compiler = compiler_for(symbols(ExtraSymbols::Include)?, moved)?;
        let stale = compiler.compile(&notes, &lock);
        let cards = Cards::generate(&notes, &stale);
        let kernel = card(&cards, KERNEL_SOURCE)?;
        assert_eq!(kernel.status().as_str(), "stale:body");
        assert_eq!(kernel.counts().stale(), 1);
        assert_eq!(kernel.counts().fresh(), 1);
        assert_eq!(kernel.counts().uncovered(), 1);
        assert_eq!(kernel.counts().total(), 3);
        assert_eq!(kernel.rank(), rank(Status::Stale(StaleReason::Body)));
        Ok(())
    }

    #[test]
    fn cards_carry_the_authored_category_and_visibility() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &report);
        let kernel = card(&cards, KERNEL_SOURCE)?;
        assert_eq!(kernel.category(), "kernel");
        assert_eq!(kernel.visibility(), "internal");
        let other = card(&cards, OTHER_SOURCE)?;
        assert_eq!(other.category(), "protocol");
        assert_eq!(other.visibility(), "public");
        Ok(())
    }

    #[test]
    fn cards_write_the_covered_count_their_base_views_read() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let lock = reviewed_lock(&notes, &compiler, &["kernel::open", "kernel::close"])?;
        let report = compiler.compile(&notes, &lock);
        let cards = Cards::generate(&notes, &report);
        let reviewed = card(&cards, KERNEL_SOURCE)?.render();
        assert!(reviewed.contains("\ncovered: 2\n"), "{reviewed}");
        // The frontmatter key alone is not enough: the Bases table reads the
        // rendered row, so pin the row a reader sees rather than the key.
        assert!(reviewed.contains("| covered | 2 |"), "{reviewed}");

        // An unreviewed card covers nothing and still carries the key, so the
        // Bases view has a number in every row rather than an empty cell.
        let draft = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &draft);
        let drafted = card(&cards, KERNEL_SOURCE)?.render();
        assert!(drafted.contains("\ncovered: 0\n"), "{drafted}");
        assert!(drafted.contains("| covered | 0 |"), "{drafted}");
        Ok(())
    }

    #[test]
    fn cards_header_says_generated_and_how_to_refresh() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &report);
        assert!(cards.texts().len() >= 2);
        for (_, text) in cards.texts() {
            assert!(text.contains("generated: true"), "{text}");
            assert!(text.contains("replen vault report"), "{text}");
            assert!(text.contains("refresh"), "{text}");
        }
        let base = cards.base();
        assert!(
            base.starts_with("# Generated by `replen vault report`"),
            "{base}"
        );
        assert!(
            base.contains("# Refresh with `replen vault report`"),
            "{base}"
        );
        Ok(())
    }

    #[test]
    fn cards_base_file_has_the_four_views() -> Result<(), Box<dyn Error>> {
        let base = Cards::default().base();
        for view in ["By status", "By category", "By visibility", "Worst first"] {
            assert!(base.contains(&format!("name: {view}")), "{base}");
        }
        assert!(base.contains("file.inFolder(\"_meta/coverage\")"), "{base}");
        assert!(base.contains("property: rank"), "{base}");
        Ok(())
    }

    #[test]
    fn cards_derived_status_is_never_written_into_a_source_note() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &report);
        let root = TempRoot::new("source-untouched")?;
        let note = notes
            .iter()
            .find(|note| note.path().as_str() == "kernel.md")
            .ok_or("the fixture has no kernel note")?;
        let source = root.join(WORKSPACE_MARKER).join("vault/internal/kernel.md");
        write_file(&source, note.source())?;
        let before = std::fs::read(&source)?;
        let vault_before = snapshot(&root.join(WORKSPACE_MARKER).join("vault"))?;

        cards.write(&root.path)?;

        let after = std::fs::read(&source)?;
        assert_eq!(before, after, "the report rewrote a source note");
        let text = String::from_utf8(after)?;
        assert!(!text.contains("status:"), "{text}");
        assert!(!text.contains("generated: true"), "{text}");
        // The write only touches `_meta/coverage/**` and `_meta/coverage.base`.
        // Comparing the whole vault catches a writer that drifted onto a note
        // path, and naming the generated set from the cards rather than from
        // `cards_dir()` catches a writer that moved the folder it writes into.
        let vault_after = snapshot(&root.join(WORKSPACE_MARKER).join("vault"))?;
        for (path, bytes) in &vault_before {
            assert_eq!(
                Some(bytes),
                vault_after.get(path),
                "the report changed the vault file {}",
                path.display()
            );
        }
        let generated: BTreeSet<PathBuf> = cards
            .files()
            .iter()
            .map(|(relative, _)| {
                root.join(WORKSPACE_MARKER)
                    .join("vault/_meta")
                    .join(relative)
            })
            .collect();
        for path in vault_after.keys() {
            if vault_before.contains_key(path) {
                continue;
            }
            assert!(
                generated.contains(path),
                "the report wrote {} outside its generated folder",
                path.display()
            );
        }
        Ok(())
    }

    #[test]
    fn cards_are_idempotent() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &report);
        let root = TempRoot::new("idempotent")?;

        let first = cards.write(&root.path)?;
        assert_eq!(first.written(), 2);
        assert!(first.base_written());
        let before = snapshot(&root.path)?;

        let second = cards.write(&root.path)?;
        assert_eq!(second.written(), 0);
        assert_eq!(second.unchanged(), 2);
        assert!(!second.base_written());
        let after = snapshot(&root.path)?;
        assert_eq!(before, after, "a second report changed a byte or a time");
        Ok(())
    }

    #[test]
    fn cards_remove_a_generated_card_whose_module_is_gone() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let root = TempRoot::new("prune")?;
        Cards::generate(&notes, &report).write(&root.path)?;
        let kernel_card = root
            .path
            .join(cards_dir())
            .join(format!("{KERNEL_SOURCE}.md"));
        assert!(kernel_card.exists());

        let other = notes
            .iter()
            .find(|note| note.path().as_str() == "other.md")
            .ok_or("the fixture has no other note")?;
        let only_other = std::slice::from_ref(other);
        let mut catalog = symbols(ExtraSymbols::Exclude)?;
        catalog.retain(|symbol| symbol.file() == OTHER_SOURCE);
        let compiler = compiler_for(catalog, sources(""))?;
        let report = compiler.compile(only_other, &Lockfile::new());
        let summary = Cards::generate(only_other, &report).write(&root.path)?;

        assert!(summary.removed() >= 1);
        assert!(!kernel_card.exists(), "the stale card survived");
        assert!(
            root.path
                .join(cards_dir())
                .join(format!("{OTHER_SOURCE}.md"))
                .exists(),
            "the live card was removed"
        );
        Ok(())
    }

    #[test]
    fn cards_prune_leaves_a_hand_written_note_alone() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &report);
        let root = TempRoot::new("prune-human")?;
        cards.write(&root.path)?;

        // A human wrote this, in the folder the cards share. It carries no
        // generator header, so the prune must read it as source and leave it.
        let human = root.path.join(cards_dir()).join("human.md");
        write_file(&human, "---\ntitle: Mine\n---\n\n# Mine\n")?;

        // A human index note that *quotes* both markers is still a note. The
        // old check searched the first 256 characters for two substrings, so
        // this prose read as generated and the next write deleted it.
        let quoted = root.path.join(cards_dir()).join("index.md");
        let quoted_text = "---\ntitle: Coverage index\n---\n\n\
             Every card here says `generated: true`; run `replen vault report` to refresh.\n";
        write_file(&quoted, quoted_text)?;

        let summary = cards.write(&root.path)?;

        assert_eq!(
            summary.removed(),
            0,
            "the report removed a hand-written note"
        );
        assert!(human.exists(), "the report deleted a hand-written note");
        assert_eq!(
            std::fs::read_to_string(&human)?,
            "---\ntitle: Mine\n---\n\n# Mine\n",
            "the report rewrote a hand-written note"
        );
        assert!(
            quoted.exists(),
            "the report deleted a hand-written index note that quotes the marker"
        );
        assert_eq!(
            std::fs::read_to_string(&quoted)?,
            quoted_text,
            "the report rewrote a hand-written index note that quotes the marker"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cards_do_not_follow_a_symlink_out_of_the_cards_folder() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &report);
        let root = TempRoot::new("symlink")?;
        cards.write(&root.path)?;

        let outside = root.join("outside");
        std::fs::create_dir_all(&outside)?;
        let keep = outside.join("keep.md");
        write_file(
            &keep,
            "---\ngenerated: true\ngenerator: replen vault report\n---\n",
        )?;
        std::os::unix::fs::symlink(&outside, root.path.join(cards_dir()).join("link"))?;

        cards.write(&root.path)?;

        assert!(
            keep.exists(),
            "the report followed a symlink out of its folder"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cards_refuse_a_symlink_at_an_expected_card_path() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &report);
        let root = TempRoot::new("symlink-card")?;

        // The attack: the expected card path is a link into a source note, so
        // a writer that reads and writes the path follows the link and writes
        // card frontmatter (`status: "draft"`) into the note.
        let source_text = "---\ntitle: The kernel store\nvisibility: internal\n\
             category: kernel\n---\n\n# The kernel store\n\nThe authored note.\n";
        let source = root.join(WORKSPACE_MARKER).join("vault/internal/kernel.md");
        write_file(&source, source_text)?;
        let card_path = root
            .path
            .join(cards_dir())
            .join(format!("{KERNEL_SOURCE}.md"));
        if let Some(parent) = card_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::os::unix::fs::symlink(&source, &card_path)?;

        let result = cards.write(&root.path);

        assert!(
            result.is_err(),
            "the report wrote through a symlink at a card path"
        );
        assert_eq!(
            std::fs::read_to_string(&source)?,
            source_text,
            "the report overwrote a source note through a symlink"
        );
        assert!(
            card_path.symlink_metadata()?.file_type().is_symlink(),
            "the report replaced the planted symlink"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cards_refuse_a_symlink_at_the_cards_folder() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &report);
        let root = TempRoot::new("symlink-dir")?;

        // The attack: the whole `coverage/` folder is a link into the source
        // notes, so every card is written through it and the final path looks
        // like an ordinary file to a check that only inspects that path.
        let source_text = "---\ntitle: The kernel store\nvisibility: internal\n\
             category: kernel\n---\n\n# The kernel store\n\nThe authored note.\n";
        let source = root.join(WORKSPACE_MARKER).join("vault/internal/kernel.md");
        write_file(&source, source_text)?;
        let cards_dir = root.path.join(cards_dir());
        if let Some(parent) = cards_dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::os::unix::fs::symlink(
            root.join(WORKSPACE_MARKER).join("vault/internal"),
            &cards_dir,
        )?;

        let result = cards.write(&root.path);

        assert!(
            result.is_err(),
            "the report wrote through a symlinked cards folder"
        );
        assert_eq!(
            std::fs::read_to_string(&source)?,
            source_text,
            "the report overwrote a source note through a symlinked cards folder"
        );
        assert!(
            !root
                .join(WORKSPACE_MARKER)
                .join("vault/internal/crates")
                .exists(),
            "the report wrote cards into the source folder the link names"
        );
        assert!(
            cards_dir.symlink_metadata()?.file_type().is_symlink(),
            "the report replaced the planted symlink"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cards_refuse_a_symlink_at_the_default_output_root() -> Result<(), Box<dyn Error>> {
        let notes = fixture_notes()?;
        let compiler = compiler_for(
            symbols(ExtraSymbols::Exclude)?,
            sources("pub fn open() {}\npub fn close() {}\n"),
        )?;
        let report = compiler.compile(&notes, &Lockfile::new());
        let cards = Cards::generate(&notes, &report);
        let root = TempRoot::new("symlink-root")?;

        // The attack, one level above the cards folder: `vault/_meta` under the marker is
        // derived from the workspace root rather than named by a caller, so a
        // link there sends every card into the source notes. The note sits at
        // the exact path the kernel card would take through the link.
        let source_text = "---\ntitle: The kernel store\nvisibility: internal\n\
             category: kernel\n---\n\n# The kernel store\n\nThe authored note.\n";
        let source = root
            .join(WORKSPACE_MARKER)
            .join("vault/internal/coverage")
            .join(format!("{KERNEL_SOURCE}.md"));
        write_file(&source, source_text)?;
        let meta = root.join(WORKSPACE_MARKER).join("vault/_meta");
        if let Some(parent) = meta.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::os::unix::fs::symlink(root.join(WORKSPACE_MARKER).join("vault/internal"), &meta)?;

        let result = cards.write(&root.path);

        assert!(
            result.is_err(),
            "the report wrote through a symlinked default output root"
        );
        assert_eq!(
            std::fs::read_to_string(&source)?,
            source_text,
            "the report overwrote a source note through a symlinked `_meta`"
        );
        assert!(
            !root
                .join(WORKSPACE_MARKER)
                .join("vault/internal/coverage.base")
                .exists(),
            "the report wrote the Bases file into the source folder the link names"
        );
        assert!(
            meta.symlink_metadata()?.file_type().is_symlink(),
            "the report replaced the planted symlink"
        );
        Ok(())
    }

    /// A directory under the testkit root, removed when the test ends.
    struct TempRoot {
        path: PathBuf,
    }

    impl TempRoot {
        fn new(label: &str) -> Result<Self, Box<dyn Error>> {
            let base = crate::replen_testkit::tempdir::root()?;
            let path = base.join(format!("replen-coverage-report-{label}"));
            if path.exists() {
                std::fs::remove_dir_all(&path)?;
            }
            std::fs::create_dir_all(&path)?;
            Ok(Self { path })
        }

        fn join(&self, path: &str) -> PathBuf {
            self.path.join(path)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.path)
                && !std::thread::panicking()
            {
                panic!(
                    "cannot remove the fixture at {}: {error}",
                    self.path.display()
                );
            }
        }
    }

    fn write_file(path: &Path, text: &str) -> Result<(), Box<dyn Error>> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, text)?;
        Ok(())
    }

    /// Every file under a root: its bytes and its modification time.
    type Snapshot = BTreeMap<PathBuf, (Vec<u8>, SystemTime)>;

    fn snapshot(root: &Path) -> Result<Snapshot, Box<dyn Error>> {
        fn visit(dir: &Path, out: &mut Snapshot) -> Result<(), Box<dyn Error>> {
            for entry in std::fs::read_dir(dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    visit(&path, out)?;
                } else {
                    out.insert(
                        path.clone(),
                        (std::fs::read(&path)?, std::fs::metadata(&path)?.modified()?),
                    );
                }
            }
            Ok(())
        }
        let mut out = BTreeMap::new();
        visit(root, &mut out)?;
        Ok(out)
    }
}
