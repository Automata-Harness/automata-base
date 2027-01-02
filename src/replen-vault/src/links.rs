//! The link graph: what a note points at, what points back, and what lands
//! nowhere.
//!
//! # One resolver
//!
//! A wikilink is resolved once, here, and both the report and the index read
//! the answer. Before this module the resolver lived inside
//! [`crate::replen_vault::report`], which meant an index that wanted backlinks would have
//! grown a second copy of the same three lookups - and two copies of a rule
//! are two answers the day one of them is edited. [`Vault::report`] now asks
//! [`LinkGraph`], and so does [`crate::replen_vault::index::NoteIndex`].
//!
//! [`Vault::report`]: crate::replen_vault::Vault::report
//!
//! # What a target is resolved against, in this order
//!
//! 1. the target as a path from the vault root, with or without `.md`;
//! 2. the target as that path without its extension (`[[public/guide/intro]]`);
//! 3. the target as a note name, which is what `[[intro]]` means.
//!
//! Only step 3 can be ambiguous, and an ambiguous link is reported with its
//! candidates rather than resolved to the first match: picking one silently is
//! how a link starts meaning a different note after an unrelated file is added.
//!
//! An anchor - `#Heading` or `#^block` - is then checked against the note the
//! link resolved to, so `[[A#Nowhere]]` is broken even though `A` exists.
//!
//! # A broken link is a finding, not a refusal
//!
//! The note parses, it says something, and what it says points at a note that
//! is not there. That is a fact about the vault, not about the file, so it is
//! [`LinkGraph::broken`] rather than an error: refusing to load a vault over
//! one bad link would hide every other note behind it.
//!
//! # What a backlink and an orphan are
//!
//! A backlink is another note's link that lands on this one, with the line it
//! is on. A self-link - `[[#Local heading]]`, or a note naming itself - is not
//! a backlink: a note is not its own neighbour. An orphan is a note no other
//! note links to, which is the note nobody will find by reading.

use std::collections::BTreeMap;

use crate::replen_vault::note::{Note, NotePath};
use crate::replen_vault::parse::slug::slug;

/// Why a link does not land anywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkProblem {
    /// No note answers to the target.
    NoSuchNote,
    /// More than one note answers to the target.
    Ambiguous {
        /// The notes that answer to it, in path order.
        candidates: Vec<NotePath>,
    },
    /// The note is there and the heading is not.
    NoSuchHeading {
        /// The heading the link names.
        heading: String,
    },
    /// The note is there and the block id is not.
    NoSuchBlock {
        /// The block id the link names.
        block: String,
    },
}

impl core::fmt::Display for LinkProblem {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoSuchNote => formatter.write_str("no note answers to that name"),
            Self::Ambiguous { candidates } => {
                let names: Vec<&str> = candidates.iter().map(NotePath::as_str).collect();
                write!(formatter, "more than one note does: {}", names.join(", "))
            }
            Self::NoSuchHeading { heading } => {
                write!(formatter, "the note has no heading `{heading}`")
            }
            Self::NoSuchBlock { block } => {
                write!(formatter, "the note has no block id `^{block}`")
            }
        }
    }
}

/// A link that does not land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokenLink {
    /// The note the link is written in.
    pub note: NotePath,
    /// The line it is on, 1-based.
    pub line: usize,
    /// The link as it was written, `[[...]]` included.
    pub target: String,
    /// Why it does not land.
    pub problem: LinkProblem,
}

impl core::fmt::Display for BrokenLink {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            formatter,
            "{}:{}: {} {}",
            self.note, self.line, self.target, self.problem
        )
    }
}

/// A heading, with the anchor a link can name it by.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HeadingRef {
    /// The block's first line, 1-based.
    pub line: usize,
    /// How many `#` the heading has.
    pub level: u8,
    /// The text, trimmed and without a trailing block id.
    pub text: String,
    /// The anchor the heading answers to, unique within its note.
    pub anchor: String,
}

/// One wikilink, exactly as a note wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkSite {
    /// The line it is on, 1-based.
    pub line: usize,
    /// The link as written, `[[...]]` included.
    pub written: String,
    /// The target, without its anchor, alias or brackets. Empty for a local
    /// link (`[[#Heading]]`).
    pub target: String,
    /// The heading the link names, when it names one.
    pub heading: Option<String>,
    /// The block id the link names, when it names one.
    pub block: Option<String>,
}

impl LinkSite {
    /// Whether the link names a heading or a block in its own note.
    #[must_use]
    pub const fn is_local(&self) -> bool {
        self.target.is_empty()
    }
}

/// Where one link landed, or why it did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// The link as written.
    pub site: LinkSite,
    /// The note it lands on, when it lands.
    pub to: Option<NotePath>,
    /// Why it does not land, when it does not.
    pub problem: Option<LinkProblem>,
}

impl Outgoing {
    /// Whether this link lands.
    #[must_use]
    pub const fn lands(&self) -> bool {
        self.to.is_some()
    }
}

/// Another note's link that lands on this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backlink {
    /// The note the link is written in.
    pub note: NotePath,
    /// The line it is on, 1-based.
    pub line: usize,
    /// The link as written, `[[...]]` included.
    pub written: String,
}

/// What the resolver needs to know about one note.
///
/// A slice of these is the input, not a slice of [`Note`]: an incremental
/// update re-resolves the links from the rows the index already holds, without
/// reading a file, and a resolver that demanded parsed documents could not be
/// used for that.
#[derive(Debug, Clone, Copy)]
pub struct LinkNote<'a> {
    /// The note.
    pub path: &'a NotePath,
    /// Its headings, in document order.
    pub headings: &'a [HeadingRef],
    /// Its block ids, in document order.
    pub blocks: &'a [String],
    /// Its wikilinks, in document order.
    pub links: &'a [LinkSite],
}

/// Every link in a vault, resolved once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkGraph {
    outgoing: BTreeMap<NotePath, Vec<Outgoing>>,
    incoming: BTreeMap<NotePath, Vec<Backlink>>,
    broken: Vec<BrokenLink>,
    orphans: Vec<NotePath>,
}

impl LinkGraph {
    /// Resolve the links of `notes`.
    #[must_use]
    pub fn resolve(notes: &[LinkNote<'_>]) -> Self {
        let index = Index::new(notes);

        let mut outgoing: BTreeMap<NotePath, Vec<Outgoing>> = BTreeMap::new();
        let mut incoming: BTreeMap<NotePath, Vec<Backlink>> = BTreeMap::new();
        let mut broken: Vec<BrokenLink> = Vec::new();

        for (position, note) in notes.iter().enumerate() {
            let mut sites = Vec::with_capacity(note.links.len());
            for site in note.links {
                let landed = land(notes, &index, position, site);
                if let Some(problem) = &landed.problem {
                    broken.push(BrokenLink {
                        note: (*note.path).clone(),
                        line: site.line,
                        target: site.written.clone(),
                        problem: problem.clone(),
                    });
                }
                if let Some(to) = &landed.to
                    && to != note.path
                {
                    incoming.entry(to.clone()).or_default().push(Backlink {
                        note: (*note.path).clone(),
                        line: site.line,
                        written: site.written.clone(),
                    });
                }
                sites.push(landed);
            }
            outgoing.insert((*note.path).clone(), sites);
        }

        broken.sort_by(|left, right| {
            (left.note.as_str(), left.line).cmp(&(right.note.as_str(), right.line))
        });
        for backlinks in incoming.values_mut() {
            backlinks.sort_by(|left, right| {
                (left.note.as_str(), left.line).cmp(&(right.note.as_str(), right.line))
            });
        }

        let orphans = notes
            .iter()
            .filter(|note| !incoming.contains_key(note.path))
            .map(|note| (*note.path).clone())
            .collect();

        Self {
            outgoing,
            incoming,
            broken,
            orphans,
        }
    }

    /// Resolve the links of parsed notes.
    ///
    /// The adapter the report uses. It builds the same [`LinkNote`] rows the
    /// index holds, so a report and an index cannot disagree about a link.
    #[must_use]
    pub fn of_notes(notes: &[Note]) -> Self {
        let rows: Vec<HeadingRows> = notes.iter().map(HeadingRows::of).collect();
        let view: Vec<LinkNote<'_>> = rows
            .iter()
            .zip(notes)
            .map(|(row, note)| LinkNote {
                path: note.path(),
                headings: &row.headings,
                blocks: &row.blocks,
                links: &row.links,
            })
            .collect();
        Self::resolve(&view)
    }

    /// Every link of `note`, in document order.
    #[must_use]
    pub fn outgoing(&self, note: &NotePath) -> &[Outgoing] {
        self.outgoing.get(note).map_or(&[], Vec::as_slice)
    }

    /// Every other note's link that lands on `note`.
    #[must_use]
    pub fn backlinks(&self, note: &NotePath) -> &[Backlink] {
        self.incoming.get(note).map_or(&[], Vec::as_slice)
    }

    /// The links that do not land, in note and line order.
    #[must_use]
    pub fn broken(&self) -> &[BrokenLink] {
        &self.broken
    }

    /// The notes no other note links to, in path order.
    #[must_use]
    pub fn orphans(&self) -> &[NotePath] {
        &self.orphans
    }
}

/// The rows [`LinkGraph::of_notes`] resolves against, kept alive for the call.
struct HeadingRows {
    headings: Vec<HeadingRef>,
    blocks: Vec<String>,
    links: Vec<LinkSite>,
}

impl HeadingRows {
    fn of(note: &Note) -> Self {
        let document = note.document();
        let headings = document
            .headings()
            .into_iter()
            .map(|heading| HeadingRef {
                line: heading.line,
                level: heading.level,
                text: heading.text.clone(),
                anchor: heading.slug.clone(),
            })
            .collect();
        let blocks = document
            .block_ids()
            .into_iter()
            .map(|block| block.id.clone())
            .collect();
        let links = document
            .inlines()
            .into_iter()
            .filter_map(|site| {
                let link = site.link()?;
                Some(LinkSite {
                    line: site.line,
                    written: link.render(),
                    target: link.target().to_owned(),
                    heading: link.heading().map(str::to_owned),
                    block: link.block().map(str::to_owned),
                })
            })
            .collect();
        Self {
            headings,
            blocks,
            links,
        }
    }
}

/// Where one link landed, or why it did not.
fn land(notes: &[LinkNote<'_>], index: &Index<'_>, position: usize, site: &LinkSite) -> Outgoing {
    let target = if site.is_local() {
        position
    } else {
        match index.resolve(&site.target) {
            Resolution::Found(found) => found,
            Resolution::Missing => {
                return Outgoing {
                    site: site.clone(),
                    to: None,
                    problem: Some(LinkProblem::NoSuchNote),
                };
            }
            Resolution::Ambiguous(candidates) => {
                return Outgoing {
                    site: site.clone(),
                    to: None,
                    problem: Some(LinkProblem::Ambiguous {
                        candidates: candidates
                            .into_iter()
                            .filter_map(|candidate| notes.get(candidate))
                            .map(|note| (*note.path).clone())
                            .collect(),
                    }),
                };
            }
        }
    };

    let Some(note) = notes.get(target) else {
        return Outgoing {
            site: site.clone(),
            to: None,
            problem: Some(LinkProblem::NoSuchNote),
        };
    };

    if let Some(heading) = &site.heading {
        let wanted = slug(heading);
        let found = note
            .headings
            .iter()
            .any(|found| &found.text == heading || found.anchor == wanted);
        if !found {
            return Outgoing {
                site: site.clone(),
                to: None,
                problem: Some(LinkProblem::NoSuchHeading {
                    heading: heading.clone(),
                }),
            };
        }
    }

    if let Some(block) = &site.block
        && !note.blocks.iter().any(|found| found == block)
    {
        return Outgoing {
            site: site.clone(),
            to: None,
            problem: Some(LinkProblem::NoSuchBlock {
                block: block.clone(),
            }),
        };
    }

    Outgoing {
        site: site.clone(),
        to: Some((*note.path).clone()),
        problem: None,
    }
}

/// What a target resolved to.
enum Resolution {
    Found(usize),
    Missing,
    Ambiguous(Vec<usize>),
}

/// The three lookups a wikilink target is tried against.
struct Index<'a> {
    paths: BTreeMap<&'a str, usize>,
    stems: BTreeMap<&'a str, usize>,
    titles: BTreeMap<&'a str, Vec<usize>>,
}

impl<'a> Index<'a> {
    fn new(notes: &'a [LinkNote<'a>]) -> Self {
        let mut paths = BTreeMap::new();
        let mut stems = BTreeMap::new();
        let mut titles: BTreeMap<&'a str, Vec<usize>> = BTreeMap::new();

        for (position, note) in notes.iter().enumerate() {
            paths.insert(note.path.as_str(), position);
            stems.insert(note.path.stem(), position);
            titles.entry(note.path.title()).or_default().push(position);
        }

        Self {
            paths,
            stems,
            titles,
        }
    }

    fn resolve(&self, target: &str) -> Resolution {
        if let Some(&position) = self.paths.get(target) {
            return Resolution::Found(position);
        }
        if let Some(&position) = self.stems.get(target) {
            return Resolution::Found(position);
        }
        match self.titles.get(target) {
            None => Resolution::Missing,
            Some(found) if found.len() == 1 => Resolution::Found(found[0]),
            Some(found) => Resolution::Ambiguous(found.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_vault::parse::Document;

    /// A note's rows, built the way the index builds them.
    struct Row {
        path: NotePath,
        headings: Vec<HeadingRef>,
        blocks: Vec<String>,
        links: Vec<LinkSite>,
    }

    fn row(path: &str, source: &str) -> Result<Row, Box<dyn std::error::Error>> {
        let document = Document::parse(source)?;
        Ok(Row {
            path: NotePath::parse(path)?,
            headings: document
                .headings()
                .into_iter()
                .map(|heading| HeadingRef {
                    line: heading.line,
                    level: heading.level,
                    text: heading.text.clone(),
                    anchor: heading.slug.clone(),
                })
                .collect(),
            blocks: document
                .block_ids()
                .into_iter()
                .map(|block| block.id.clone())
                .collect(),
            links: document
                .inlines()
                .into_iter()
                .filter_map(|site| {
                    let link = site.link()?;
                    Some(LinkSite {
                        line: site.line,
                        written: link.render(),
                        target: link.target().to_owned(),
                        heading: link.heading().map(str::to_owned),
                        block: link.block().map(str::to_owned),
                    })
                })
                .collect(),
        })
    }

    fn graph(rows: &[Row]) -> LinkGraph {
        let view: Vec<LinkNote<'_>> = rows
            .iter()
            .map(|row| LinkNote {
                path: &row.path,
                headings: &row.headings,
                blocks: &row.blocks,
                links: &row.links,
            })
            .collect();
        LinkGraph::resolve(&view)
    }

    #[test]
    fn a_link_lands_by_path_stem_or_title() -> Result<(), Box<dyn std::error::Error>> {
        let rows = vec![
            row(
                "public/a.md",
                "[[public/guide/intro]] [[public/guide/intro.md]] [[intro]]",
            )?,
            row("public/guide/intro.md", "# Intro\n")?,
        ];
        let links = graph(&rows);
        let a = &rows[0].path;
        let target = &rows[1].path;
        assert_eq!(links.outgoing(a).len(), 3);
        for landed in links.outgoing(a) {
            assert_eq!(landed.to.as_ref(), Some(target));
        }
        assert_eq!(links.broken().len(), 0);
        Ok(())
    }

    #[test]
    fn an_ambiguous_target_is_reported_with_its_candidates()
    -> Result<(), Box<dyn std::error::Error>> {
        let rows = vec![
            row("public/a.md", "[[intro]]")?,
            row("public/one/intro.md", "")?,
            row("public/two/intro.md", "")?,
        ];
        let links = graph(&rows);
        let broken = links.broken();
        assert_eq!(broken.len(), 1);
        match &broken[0].problem {
            LinkProblem::Ambiguous { candidates } => {
                assert_eq!(candidates.len(), 2);
                assert_eq!(candidates[0].as_str(), "public/one/intro.md");
            }
            other => return Err(format!("unexpected: {other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn a_heading_or_a_block_that_is_not_there_is_broken() -> Result<(), Box<dyn std::error::Error>>
    {
        let rows = vec![
            row(
                "public/a.md",
                "[[b#Nowhere]] [[b#^gone]] [[b#Here]] [[b#^here]]",
            )?,
            row("public/b.md", "# Here\n\ntext ^here\n")?,
        ];
        let links = graph(&rows);
        let problems: Vec<&LinkProblem> = links.broken().iter().map(|link| &link.problem).collect();
        assert_eq!(
            problems,
            vec![
                &LinkProblem::NoSuchHeading {
                    heading: String::from("Nowhere")
                },
                &LinkProblem::NoSuchBlock {
                    block: String::from("gone")
                },
            ]
        );
        Ok(())
    }

    #[test]
    fn a_local_link_lands_on_its_own_note() -> Result<(), Box<dyn std::error::Error>> {
        let rows = vec![row(
            "public/a.md",
            "[[#Local heading]]\n\n## Local heading\n",
        )?];
        let links = graph(&rows);
        assert_eq!(links.broken().len(), 0);
        assert_eq!(
            links.outgoing(&rows[0].path)[0].to.as_ref(),
            Some(&rows[0].path)
        );
        // A note naming itself is not its own neighbour.
        assert_eq!(links.backlinks(&rows[0].path).len(), 0);
        assert_eq!(links.orphans(), &[rows[0].path.clone()]);
        Ok(())
    }

    #[test]
    fn backlinks_orphans_and_broken_links_are_three_answers()
    -> Result<(), Box<dyn std::error::Error>> {
        let rows = vec![
            row("public/a.md", "[[b]] [[Missing]]")?,
            row("public/b.md", "no links here")?,
            row("public/c.md", "nobody links to me")?,
        ];
        let links = graph(&rows);
        assert_eq!(links.backlinks(&rows[1].path).len(), 1);
        assert_eq!(
            links.backlinks(&rows[1].path)[0].note.as_str(),
            "public/a.md"
        );
        assert_eq!(
            links.orphans(),
            &[rows[0].path.clone(), rows[2].path.clone()],
            "a and c have no incoming link"
        );
        assert_eq!(links.broken().len(), 1);
        assert_eq!(links.broken()[0].target, "[[Missing]]");
        Ok(())
    }
}
