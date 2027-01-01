//! The deliberate store: only what a caller asked to keep.
//!
//! This is the whole answer to "lightweight". A mirror of arXiv is gigabytes and
//! stale the moment it is written; this store holds one line per work the caller
//! decided to keep, a couple of kilobytes each, and it is capped - when the cap
//! is reached the least-recently-used record is evicted, so the file never grows
//! without a decision behind it.
//!
//! # Why this is not `replen-store`
//!
//! `replen-store` is the harness's event log: one SQLite log per session, an
//! append-only row per fact, projections and replay, and no eviction. A kept
//! paper is not a session event - it is a per-workspace memo of what was read -
//! and appending it to the event log would put a research decision in the audit
//! trail and still leave no cap. The two stores answer different questions, so
//! this crate carries the small one and says why.
//!
//! The file is JSON Lines and append-only in spirit: a keep appends, and only an
//! eviction rewrites it (atomically, via a temporary file and a rename). A
//! malformed line is skipped rather than failing the store, because a memo that
//! cannot be read is worse than a memo missing one line.
//!
//! # The store stays inside the workspace
//!
//! A store is a file this crate writes on a caller's word, so its path is a path
//! an attacker can aim. Three escapes are refused on every read and every write,
//! for the reason `replen-knowledge` refuses the same set: a **symbolic link** at
//! the store file or at its temporary sibling, because `std::fs::write` follows
//! a link even to a path that does not exist and a read through one answers
//! another tree's bytes under this workspace's name; a **hard link** at the
//! store file, because it is the same inode under a second name and no link
//! check sees it; and a store **path that resolves outside the workspace**,
//! because `<marker>/research` is one normal path component whether it is a directory
//! or a link to `/etc`, and because a link to a target that does not exist yet is
//! still a link. The store therefore carries the workspace it belongs to, and a
//! store with no workspace cannot be built.
//!
//! The resolution and the hard-link count are not this crate's rules: both are
//! `crate::replen_research::confine`, which calls `replen_permissions`' `PathResource`, so a store
//! and a policy decision about the same tree cannot disagree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::replen_core::WORKSPACE_MARKER;
use serde::{Deserialize, Serialize};

use crate::replen_research::error::ResearchError;
use crate::replen_research::work::{Work, now_rfc3339, tokens};

/// The default cap: 64 MiB, which is roughly thirty thousand papers.
pub const DEFAULT_CAP_BYTES: u64 = 64 * 1024 * 1024;

/// The directory a workspace's research state lives in.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path.
#[must_use]
pub fn store_dir() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("research")
}

/// The store's file name inside [`store_dir`].
pub const STORE_FILE: &str = "kept.jsonl";

/// One kept work, plus when it was kept and when it was last read.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoreEntry {
    /// The work itself.
    #[serde(flatten)]
    pub work: Work,
    /// When the caller asked for it to be kept (RFC 3339, UTC).
    pub kept_at: String,
    /// When it was last returned by a tool (RFC 3339, UTC).
    pub last_used: String,
}

/// What the store holds after an operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreReport {
    /// Records kept.
    pub kept: usize,
    /// Bytes the file occupies.
    pub bytes: u64,
    /// The configured cap.
    pub cap_bytes: u64,
    /// Records evicted by this operation, oldest use first. A report that is not
    /// the result of a write names what the last write evicted.
    pub evicted: usize,
    /// The file path, as the payload reports it.
    pub path: String,
}

/// A capped JSON Lines store of kept works.
#[derive(Clone, Debug)]
pub struct Store {
    path: PathBuf,
    root: PathBuf,
    cap_bytes: u64,
    /// What the most recent write evicted. A clone shares it, so a report read
    /// through any handle names the same write.
    last_evicted: Arc<AtomicUsize>,
}

impl Store {
    /// A store at `<root>/<marker>/research/kept.jsonl`, confined to `root`.
    ///
    /// This is the constructor [`Research`](crate::replen_research::Research) uses: a kept work is
    /// a decision about this workspace, and the file it lands in is the
    /// workspace's.
    #[must_use]
    pub fn in_workspace(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self::at(root.clone(), root.join(store_dir()).join(STORE_FILE))
    }

    /// A store at `path`, confined to `root`.
    ///
    /// The seam a test uses to place the file where it wants without giving up
    /// the containment rule: every read and write still refuses a link and a
    /// directory that resolves outside `root`.
    #[must_use]
    pub fn at(root: impl Into<PathBuf>, path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            root: root.into(),
            cap_bytes: DEFAULT_CAP_BYTES,
            last_evicted: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Overrides the cap.
    #[must_use]
    pub fn with_cap(mut self, cap_bytes: u64) -> Self {
        self.cap_bytes = cap_bytes.max(4 * 1024);
        self
    }

    /// The file this store reads and writes.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The workspace the store may not leave.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Refuses a store path that leaves the workspace, before it is touched.
    ///
    /// Three checks, because a path has three ways out, and each is the tree's
    /// existing rule rather than one written here. The file itself must not be
    /// a link: `symlink_metadata` does not follow one, so a planted link is seen
    /// as a link rather than as the file it points at. The path must resolve
    /// inside the workspace, which `crate::replen_research::confine` asks of
    /// `replen_permissions`' `PathResource::normalize` - a link in a mid-path
    /// component, a link at the leaf and a **dangling** link to a target that
    /// does not exist yet are all resolved, not read lexically. And the file
    /// must be one name for one inode: a hard link is the same bytes under a
    /// second entry, and `PathResource::require_single_name` is the call that
    /// sees it.
    ///
    /// # Errors
    ///
    /// [`ResearchError::Internal`] naming the escape and the file, or the
    /// filesystem's reason when the path cannot be resolved.
    fn checked_path(&self) -> Result<&Path, ResearchError> {
        self.confined(&self.path, "the store")?;
        Ok(&self.path)
    }

    /// Applies all three refusals to one file under the workspace.
    ///
    /// One call so the store file and its temporary sibling cannot be checked by
    /// two different sets of rules: a link at either name takes the bytes, and a
    /// hard link at either name is the same inode as another tree's file.
    ///
    /// # Errors
    ///
    /// [`ResearchError::Internal`] naming the escape, the file and the reason.
    fn confined(&self, path: &Path, what: &str) -> Result<(), ResearchError> {
        refuse_leaf_link(path)?;
        let resource = crate::replen_research::confine::confine(&self.root, path, what)?;
        crate::replen_research::confine::refuse_second_name(&resource, what)
    }

    /// Every kept record, de-duplicated by canonical id (the last line wins), in
    /// file order.
    ///
    /// # Errors
    ///
    /// [`ResearchError::Internal`] when the file exists and cannot be read, and
    /// when the store path leaves the workspace.
    pub fn entries(&self) -> Result<Vec<StoreEntry>, ResearchError> {
        let path = self.checked_path()?;
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(ResearchError::Internal {
                    detail: format!("cannot read the store at {}: {error}", self.path.display()),
                });
            }
        };
        let mut by_id: BTreeMap<String, (usize, StoreEntry)> = BTreeMap::new();
        for (position, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<StoreEntry>(line) else {
                continue; // a torn or hand-edited line is skipped, never fatal
            };
            by_id.insert(entry.work.id.clone(), (position, entry));
        }
        let mut entries: Vec<(usize, StoreEntry)> = by_id.into_values().collect();
        entries.sort_by_key(|(position, _)| *position);
        Ok(entries.into_iter().map(|(_, entry)| entry).collect())
    }

    /// Keeps `work`, replacing any earlier record with the same id, then evicts
    /// the least-recently-used records until the file fits the cap.
    ///
    /// # Errors
    ///
    /// [`ResearchError::InvalidArgument`] when the work carries no canonical
    /// identifier or is larger than the cap on its own, and
    /// [`ResearchError::Internal`] when the store path leaves the workspace or
    /// the store cannot be written.
    pub fn keep(&self, work: &Work) -> Result<StoreReport, ResearchError> {
        if work.id.is_empty() {
            return Err(ResearchError::InvalidArgument {
                field: "id",
                detail: "the work carries no canonical identifier to keep".to_owned(),
            });
        }
        let now = now_rfc3339();
        let mut entries = self.entries()?;
        entries.retain(|entry| entry.work.id != work.id);
        entries.push(StoreEntry {
            work: work.clone(),
            kept_at: now.clone(),
            last_used: now,
        });
        self.write_capped(entries)
    }

    /// Searches the store: token overlap over title, authors, venue and abstract.
    ///
    /// With no query, returns the most recently used records first.
    ///
    /// # Errors
    ///
    /// [`ResearchError::Internal`] when the store path leaves the workspace or
    /// the store cannot be read or written.
    pub fn search(
        &self,
        query: Option<&str>,
        limit: usize,
    ) -> Result<(Vec<StoreEntry>, StoreReport), ResearchError> {
        let mut entries = self.entries()?;
        let entries_count = entries.len();
        let limit = limit.clamp(1, crate::replen_research::sources::MAX_LIMIT);
        let query = query.map(str::trim).filter(|query| !query.is_empty());
        let matched = match query {
            None => {
                entries.sort_by(|left, right| right.last_used.cmp(&left.last_used));
                entries.truncate(limit);
                entries
            }
            Some(query) => {
                let wanted = tokens(query);
                let mut scored: Vec<(usize, StoreEntry)> = entries
                    .into_iter()
                    .filter_map(|entry| {
                        let haystack = format!(
                            "{} {} {} {} {}",
                            entry.work.title,
                            entry.work.authors.join(" "),
                            entry.work.venue.clone().unwrap_or_default(),
                            entry
                                .work
                                .year
                                .map_or_else(String::new, |year| year.to_string()),
                            entry.work.abstract_text.clone().unwrap_or_default(),
                        );
                        let haystack = tokens(&haystack);
                        let score = wanted
                            .iter()
                            .filter(|token| haystack.contains(*token))
                            .count();
                        (score > 0).then_some((score, entry))
                    })
                    .collect();
                scored.sort_by(|left, right| {
                    right
                        .0
                        .cmp(&left.0)
                        .then_with(|| right.1.last_used.cmp(&left.1.last_used))
                });
                scored
                    .into_iter()
                    .map(|(_, entry)| entry)
                    .take(limit)
                    .collect()
            }
        };
        let report = self.report(entries_count)?;
        Ok((matched, report))
    }

    /// Records that these works were just read.
    ///
    /// # Errors
    ///
    /// [`ResearchError::Internal`] when the store path leaves the workspace or
    /// the store cannot be read or written.
    pub fn touch(&self, ids: &[String]) -> Result<(), ResearchError> {
        if ids.is_empty() {
            return Ok(());
        }
        let now = now_rfc3339();
        let mut entries = self.entries()?;
        let mut touched = false;
        for entry in &mut entries {
            if ids.contains(&entry.work.id) {
                entry.last_used.clone_from(&now);
                touched = true;
            }
        }
        if touched {
            self.write_capped(entries)?;
        }
        Ok(())
    }

    /// The current size report, without modifying anything.
    ///
    /// A store whose file does not exist yet reports zero bytes. The path is
    /// resolved through `Store::checked_path` before it is measured: a link
    /// planted at the store file answers another tree's bytes, and measuring it
    /// with `metadata` would report that tree's size under this workspace's
    /// name - the same provenance lie the read refuses.
    ///
    /// `evicted` is what the most recent write evicted, not zero: a listing is
    /// where a caller notices that the cap has started to bite, and the payload
    /// promises the number, so a report that always said zero would be a claim
    /// nothing ever checked.
    ///
    /// # Errors
    ///
    /// [`ResearchError::Internal`] when the store path leaves the workspace.
    pub fn report(&self, kept: usize) -> Result<StoreReport, ResearchError> {
        let path = self.checked_path()?;
        let bytes = std::fs::metadata(path).map_or(0, |metadata| metadata.len());
        Ok(StoreReport {
            kept,
            bytes,
            cap_bytes: self.cap_bytes,
            evicted: self.last_evicted.load(Ordering::Relaxed),
            path: self.path.display().to_string(),
        })
    }

    /// Writes `entries`, evicting the least-recently-used until the content fits.
    ///
    /// The cap is absolute. One record that cannot fit it on its own is refused
    /// rather than written: a store that answered "kept" while the file was
    /// larger than its cap would be the one lie this store exists to avoid, and
    /// the reference's exemption for the last record wrote a 20 KiB abstract
    /// into a 4 KiB store.
    ///
    /// # Errors
    ///
    /// [`ResearchError::InvalidArgument`] when one record alone exceeds the cap,
    /// and [`ResearchError::Internal`] when the store path leaves the workspace
    /// or the file cannot be written.
    fn write_capped(&self, mut entries: Vec<StoreEntry>) -> Result<StoreReport, ResearchError> {
        self.checked_path()?;
        let mut evicted = 0usize;
        loop {
            let lines = render(&entries);
            if u64::try_from(lines.len()).unwrap_or(u64::MAX) <= self.cap_bytes {
                if let Some(parent) = self.path.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| ResearchError::Internal {
                        detail: format!("cannot create {}: {error}", parent.display()),
                    })?;
                }
                let temporary = self.path.with_extension("jsonl.tmp");
                // The temporary is a second name for the same write: a link
                // planted at it would take the bytes, and the rename would then
                // publish the link as the store.
                self.confined(&temporary, "the store's temporary file")?;
                std::fs::write(&temporary, &lines).map_err(|error| ResearchError::Internal {
                    detail: format!("cannot write {}: {error}", temporary.display()),
                })?;
                std::fs::rename(&temporary, &self.path).map_err(|error| {
                    ResearchError::Internal {
                        detail: format!("cannot publish {}: {error}", self.path.display()),
                    }
                })?;
                self.last_evicted.store(evicted, Ordering::Relaxed);
                return Ok(StoreReport {
                    kept: entries.len(),
                    bytes: u64::try_from(lines.len()).unwrap_or(u64::MAX),
                    cap_bytes: self.cap_bytes,
                    evicted,
                    path: self.path.display().to_string(),
                });
            }
            if entries.len() <= 1 {
                return Err(ResearchError::InvalidArgument {
                    field: "work",
                    detail: format!(
                        "the record is {} bytes and the store's cap is {}; nothing was written",
                        lines.len(),
                        self.cap_bytes
                    ),
                });
            }
            let Some(oldest) = entries
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.last_used.clone())
                .map(|(position, _)| position)
            else {
                return Err(ResearchError::Internal {
                    detail: "the store could not be trimmed to its cap".to_owned(),
                });
            };
            entries.remove(oldest);
            evicted += 1;
        }
    }
}

/// Refuses a store file that is a symbolic link.
///
/// [`Store::checked_path`] resolves the store's directory and this is the file
/// inside it. `std::fs::write` follows a link even to a path that does not exist
/// yet, so a write through one lands wherever it points; a read through one
/// answers another tree's bytes as this workspace's library. `symlink_metadata`
/// is the call that sees the link rather than its target.
///
/// A link at the leaf is refused even when it points *inside* the workspace,
/// which is why this half stays here rather than in [`crate::replen_research::confine`]: a store
/// is a file this workspace owns, not an alias of another path in it. The
/// **hard link** half of the same rule needs a different call and lives in that
/// module, because `nlink` is the tree's rule and not this crate's.
fn refuse_leaf_link(path: &Path) -> Result<(), ResearchError> {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    if metadata.file_type().is_symlink() {
        return Err(ResearchError::Internal {
            detail: format!(
                "the store path {} is a symbolic link, and a store is a file: a write through a \
                 link lands wherever it points and a read answers another tree's bytes; delete \
                 the link and keep again",
                path.display()
            ),
        });
    }
    Ok(())
}

/// Serialises entries as JSON Lines.
fn render(entries: &[StoreEntry]) -> String {
    let mut text = String::new();
    for entry in entries {
        if let Ok(line) = serde_json::to_string(entry) {
            text.push_str(&line);
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_testkit::TempDir;

    fn work(id: &str, title: &str) -> Work {
        Work {
            id: id.to_owned(),
            title: title.to_owned(),
            authors: vec!["Ada Lovelace".to_owned()],
            year: Some(2024),
            venue: Some("arXiv".to_owned()),
            abstract_text: Some("Order independent transparency".to_owned()),
            ..Work::default()
        }
    }

    fn store(dir: &TempDir, name: &str) -> Store {
        Store::at(dir.path(), dir.join(name))
    }

    /// A record of about 1.6 KiB: two fit a 4 KiB cap and three do not.
    fn bulky(id: &str) -> Work {
        let mut entry = work(id, "A study");
        entry.abstract_text = Some("x".repeat(1_400));
        entry
    }

    #[test]
    fn an_absent_store_is_empty_rather_than_an_error() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-store-absent")?;
        assert!(store(&dir, "kept.jsonl").entries()?.is_empty());
        Ok(())
    }

    #[test]
    fn keeping_a_work_appends_one_line_and_replaces_on_the_same_id()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-store-keep")?;
        let store = store(&dir, "kept.jsonl");
        let report = store.keep(&work("doi:10.1/x", "First"))?;
        assert_eq!(report.kept, 1);
        store.keep(&work("doi:10.1/x", "Second"))?;
        let entries = store.entries()?;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].work.title, "Second");
        Ok(())
    }

    #[test]
    fn a_query_matches_tokens_across_the_record() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-store-search")?;
        let store = store(&dir, "kept.jsonl");
        store.keep(&work("doi:10.1/x", "A study"))?;
        let mut unrelated = work("doi:10.1/y", "Unrelated");
        unrelated.abstract_text = Some("something else entirely".to_owned());
        store.keep(&unrelated)?;
        let (found, report) = store.search(Some("transparency"), 10)?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].work.id, "doi:10.1/x");
        assert_eq!(report.kept, 2);
        Ok(())
    }

    #[test]
    fn a_cap_bounds_the_store_without_emptying_it() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-store-cap")?;
        let store = store(&dir, "kept.jsonl").with_cap(4 * 1024);
        let mut evicted = 0usize;
        for index in 0..40 {
            let mut entry = work(&format!("doi:10.1/{index}"), "A study");
            entry.abstract_text = Some("x".repeat(400));
            evicted += store.keep(&entry)?.evicted;
        }
        let entries = store.entries()?;
        assert!(entries.len() < 40, "the cap must bound the store");
        assert!(
            !entries.is_empty(),
            "the cap never empties a store whose records fit"
        );
        let bytes = std::fs::metadata(store.path())?.len();
        assert!(bytes <= 4 * 1024, "store is {bytes} bytes");
        // Every record either survives or was evicted by a write that said so:
        // a store that quietly stopped writing fails here, not on `len < 40`.
        assert_eq!(
            evicted + entries.len(),
            40,
            "the writes reported {evicted} evictions and kept {} records",
            entries.len()
        );
        Ok(())
    }

    #[test]
    fn a_record_larger_than_the_cap_is_refused_rather_than_written()
    -> Result<(), Box<dyn std::error::Error>> {
        // The reference exempted the last record from the cap, so a 20 KiB
        // abstract left a 20 KiB store behind a 4 KiB cap. The cap is absolute:
        // a record that cannot fit it is refused and nothing is written.
        let dir = TempDir::new("research-store-oversized")?;
        let store = store(&dir, "kept.jsonl").with_cap(4 * 1024);
        let mut huge = work("doi:10.1/huge", "A long abstract");
        huge.abstract_text = Some("x".repeat(20 * 1024));
        let kept = store.keep(&huge);
        assert!(
            !store.path().exists(),
            "a refused keep wrote {} bytes",
            std::fs::metadata(store.path()).map_or(0, |metadata| metadata.len())
        );
        let error = kept
            .err()
            .ok_or("a record that cannot fit the cap must be refused")?;
        assert_eq!(error.code(), "research-invalid-argument", "{error}");
        Ok(())
    }

    #[test]
    fn the_cap_evicts_the_least_recently_used_and_keeps_the_one_just_read()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-store-lru")?;
        let store = store(&dir, "kept.jsonl").with_cap(4 * 1024);
        // Two records written with explicit timestamps, because the rule under
        // test is the order and not the clock: `keep` and `touch` both stamp the
        // current second, so a test would otherwise compare ties.
        let stamped = |id: &str, at: &str| StoreEntry {
            work: bulky(id),
            kept_at: at.to_owned(),
            last_used: at.to_owned(),
        };
        std::fs::write(
            store.path(),
            render(&[
                stamped("doi:10.1/stale", "2024-01-01T00:00:00Z"),
                stamped("doi:10.1/fresh", "2025-01-01T00:00:00Z"),
            ]),
        )?;
        // A third record, sized so that keeping it forces exactly one eviction.
        let report = store.keep(&bulky("doi:10.1/new"))?;
        assert_eq!(report.evicted, 1, "one record must go for the third to fit");
        let ids: Vec<String> = store
            .entries()?
            .into_iter()
            .map(|entry| entry.work.id)
            .collect();
        assert!(
            !ids.contains(&"doi:10.1/stale".to_owned()),
            "the least recently used record must be the one evicted: {ids:?}"
        );
        assert!(
            ids.contains(&"doi:10.1/fresh".to_owned()),
            "the most recently used record must survive: {ids:?}"
        );
        Ok(())
    }

    #[test]
    fn a_malformed_line_is_skipped_and_the_rest_survives() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = TempDir::new("research-store-torn")?;
        let store = store(&dir, "kept.jsonl");
        store.keep(&work("doi:10.1/x", "A study"))?;
        let mut text = std::fs::read_to_string(store.path())?;
        text.push_str("{not json\n");
        std::fs::write(store.path(), text)?;
        assert_eq!(store.entries()?.len(), 1);
        Ok(())
    }

    #[test]
    fn a_listing_without_a_query_returns_every_record() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-store-list")?;
        let store = store(&dir, "kept.jsonl");
        store.keep(&work("doi:10.1/a", "A"))?;
        store.keep(&work("doi:10.1/b", "B"))?;
        let (found, _) = store.search(None, 10)?;
        assert_eq!(found.len(), 2);
        Ok(())
    }

    #[test]
    fn an_empty_identifier_is_refused_rather_than_stored() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = TempDir::new("research-store-empty")?;
        let store = store(&dir, "kept.jsonl");
        let error = store
            .keep(&work("", "No identifier"))
            .err()
            .ok_or("an empty id must be refused")?;
        assert_eq!(error.code(), "research-invalid-argument");
        Ok(())
    }

    #[test]
    fn a_report_names_what_the_last_write_evicted() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new("research-store-report-evicted")?;
        let store = store(&dir, "kept.jsonl").with_cap(4 * 1024);
        // Two bulky records fit the 4 KiB cap and three do not, so the third
        // keep evicts exactly one.
        assert_eq!(store.keep(&bulky("doi:10.1/1"))?.evicted, 0);
        assert_eq!(store.keep(&bulky("doi:10.1/2"))?.evicted, 0);
        assert_eq!(store.keep(&bulky("doi:10.1/3"))?.evicted, 1);
        let report = store.report(store.entries()?.len())?;
        assert_eq!(report.kept, 2);
        assert_eq!(
            report.evicted, 1,
            "a report after an eviction must name it, not answer zero"
        );
        Ok(())
    }

    #[test]
    fn a_report_never_measures_a_linked_store() -> Result<(), Box<dyn std::error::Error>> {
        // `report` measured the store with `metadata`, which follows a link, so
        // a planted link reported the target's size under this workspace's
        // name. It is refused now, and an ordinary store still reports its own
        // bytes.
        let dir = TempDir::new("research-store-report-linked")?;
        let elsewhere = TempDir::new("research-store-report-linked-outside")?;
        let outside = elsewhere.join("big.jsonl");
        std::fs::write(&outside, "x".repeat(4 * 1024))?;
        std::os::unix::fs::symlink(&outside, dir.join("kept.jsonl"))?;
        let linked = store(&dir, "kept.jsonl");
        let reported = linked.report(0);
        assert!(
            reported.as_ref().map_or(0, |report| report.bytes) != 4 * 1024,
            "the report measured the link's target"
        );
        let error = reported
            .err()
            .ok_or("a linked store must be refused by the report")?;
        assert_eq!(error.code(), "research-internal", "{error}");

        // The control: an unlinked store reports its own size.
        let dir = TempDir::new("research-store-report-plain")?;
        let plain = store(&dir, "kept.jsonl");
        plain.keep(&work("doi:10.1/x", "A study"))?;
        let expected = std::fs::metadata(plain.path())?.len();
        assert_eq!(plain.report(1)?.bytes, expected);
        Ok(())
    }

    #[test]
    fn a_keep_never_writes_through_a_linked_temporary_file()
    -> Result<(), Box<dyn std::error::Error>> {
        // The write lands in `kept.jsonl.tmp` and is renamed into place, and
        // `std::fs::write` follows a link even to a path that does not exist.
        // A link planted at the temporary name therefore takes the bytes, and
        // the rename publishes the link as the store.
        let dir = TempDir::new("research-store-linked-temp")?;
        let elsewhere = TempDir::new("research-store-linked-temp-outside")?;
        let outside = elsewhere.join("escaped.jsonl");
        std::os::unix::fs::symlink(&outside, dir.join("kept.jsonl.tmp"))?;
        let store = store(&dir, "kept.jsonl");
        let kept = store.keep(&work("doi:10.1/x", "A study"));
        // The escape first: with the guard gone this is the line that fires, and
        // it names the bytes that landed in the other tree.
        assert!(
            !outside.exists(),
            "the keep wrote {} bytes outside the workspace",
            std::fs::metadata(&outside).map_or(0, |metadata| metadata.len())
        );
        let error = kept.err().ok_or("a linked temporary must be refused")?;
        assert_eq!(error.code(), "research-internal", "{error}");
        assert!(error.to_string().contains("symbolic link"), "{error}");
        Ok(())
    }

    #[test]
    fn a_store_directory_that_resolves_outside_the_workspace_is_refused()
    -> Result<(), Box<dyn std::error::Error>> {
        // `<marker>/research` is one path component whether it is a directory or a
        // link, so the rule reads the filesystem: a link out of the workspace
        // would make the store a file this workspace writes in another tree.
        let dir = TempDir::new("research-store-linked-dir")?;
        let elsewhere = TempDir::new("research-store-linked-dir-outside")?;
        std::fs::create_dir_all(dir.join(WORKSPACE_MARKER))?;
        std::os::unix::fs::symlink(
            elsewhere.path(),
            dir.join(WORKSPACE_MARKER).join("research"),
        )?;
        let store = Store::in_workspace(dir.path());
        let kept = store.keep(&work("doi:10.1/x", "A study"));
        assert!(
            !elsewhere.join("kept.jsonl").exists(),
            "the store was created outside the workspace"
        );
        let error = kept
            .err()
            .ok_or("a linked store directory must be refused")?;
        assert_eq!(error.code(), "research-internal", "{error}");
        assert!(
            error.to_string().contains("outside the workspace"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn a_hard_linked_store_is_refused_on_read() -> Result<(), Box<dyn std::error::Error>> {
        // A hard link is the same inode under a second name, so no link check
        // sees it: `symlink_metadata` reports a plain file, and the read
        // answered another tree's line as this workspace's library. The link
        // count is the call that sees the second name, and it is
        // `replen_permissions`' rule now, not this crate's.
        let dir = TempDir::new("research-store-hardlink")?;
        let elsewhere = TempDir::new("research-store-hardlink-outside")?;
        let other = Store::at(elsewhere.path(), elsewhere.join("kept.jsonl"));
        other.keep(&work("doi:10.1/theirs", "Another tree's paper"))?;
        std::fs::hard_link(other.path(), dir.join("kept.jsonl"))?;
        let store = store(&dir, "kept.jsonl");
        let answered = store.entries().map(|entries| {
            entries
                .iter()
                .any(|entry| entry.work.id == "doi:10.1/theirs")
        });
        assert!(
            !answered.unwrap_or(false),
            "another tree's line was answered as this workspace's library"
        );
        let error = store
            .entries()
            .err()
            .ok_or("a hard-linked store must be refused on read")?;
        assert_eq!(error.code(), "research-internal", "{error}");
        assert!(error.to_string().contains("names"), "{error}");
        Ok(())
    }

    #[test]
    fn a_dangling_store_directory_link_is_refused_before_it_is_created()
    -> Result<(), Box<dyn std::error::Error>> {
        // The nearest existing ancestor of `<ws>/<marker>/research/kept.jsonl` is
        // `<ws>/<marker>`, so a resolver that stopped there answered a path that is
        // contained by spelling while the link points out of the tree. The
        // first write's `create_dir_all` then creates the target.
        let dir = TempDir::new("research-store-dangling")?;
        let elsewhere = TempDir::new("research-store-dangling-outside")?;
        std::fs::create_dir_all(dir.join(WORKSPACE_MARKER))?;
        let target = elsewhere.join("not-yet");
        std::os::unix::fs::symlink(&target, dir.join(WORKSPACE_MARKER).join("research"))?;
        let store = Store::in_workspace(dir.path());
        let kept = store.keep(&work("doi:10.1/x", "A study"));
        assert!(
            !target.exists(),
            "the keep created the link's target outside the workspace"
        );
        let error = kept.err().ok_or("a dangling store link must be refused")?;
        assert_eq!(error.code(), "research-internal", "{error}");
        assert!(
            error.to_string().contains("outside the workspace"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn a_store_directory_link_inside_the_workspace_is_allowed()
    -> Result<(), Box<dyn std::error::Error>> {
        // The control: the rule is "resolves outside", not "no links". A link
        // that stays in the workspace is a tree this workspace owns.
        let dir = TempDir::new("research-store-link-inside")?;
        std::fs::create_dir_all(dir.join(WORKSPACE_MARKER))?;
        let inside = dir.join("state");
        std::fs::create_dir_all(&inside)?;
        std::os::unix::fs::symlink(&inside, dir.join(WORKSPACE_MARKER).join("research"))?;
        let store = Store::in_workspace(dir.path());
        store.keep(&work("doi:10.1/x", "A study"))?;
        assert!(inside.join("kept.jsonl").is_file());
        assert_eq!(store.entries()?.len(), 1);
        Ok(())
    }

    #[test]
    fn a_linked_store_file_is_refused_on_read() -> Result<(), Box<dyn std::error::Error>> {
        // A link at the store's own name answers another tree's lines as this
        // workspace's library, which is the provenance lie the store cannot
        // tell from the outside.
        let dir = TempDir::new("research-store-linked-file")?;
        let elsewhere = TempDir::new("research-store-linked-file-outside")?;
        let other = Store::at(elsewhere.path(), elsewhere.join("kept.jsonl"));
        other.keep(&work("doi:10.1/theirs", "Another tree's paper"))?;
        std::os::unix::fs::symlink(other.path(), dir.join("kept.jsonl"))?;
        let store = store(&dir, "kept.jsonl");
        let answered = store.entries().map(|entries| {
            entries
                .iter()
                .any(|entry| entry.work.id == "doi:10.1/theirs")
        });
        assert!(
            !answered.unwrap_or(false),
            "another tree's line was answered as this workspace's library"
        );
        let error = store
            .entries()
            .err()
            .ok_or("a linked store must be refused on read")?;
        assert_eq!(error.code(), "research-internal", "{error}");
        assert!(error.to_string().contains("symbolic link"), "{error}");
        Ok(())
    }
}
