//! The authoring surface: `scaffold`, `validate`, `promote` and `reject`.
//!
//! A skill is written the way it is installed: a draft is scaffolded, the
//! static checks are run against it, and only a clean draft is promoted into
//! the catalog. The four verbs exist so an author - often a model - gets a
//! typed answer at each step instead of a directory it has to guess about.
//!
//! # A draft is not a skill
//!
//! Discovery reads `<workspace>/<marker>/skills/<name>/SKILL.toml` and every
//! directory under it. A draft therefore cannot live there: a valid
//! `SKILL.toml` in a discovered directory *is* an installed skill, and the
//! requirement is that a draft is not listed. So the draft lives beside the
//! catalog, at
//!
//! ```text
//! <workspace>/<marker>/skill-drafts/
//!   ledger.toml         the lifecycle record for every draft
//!   <name>/
//!     SKILL.toml        the whole declaration, one file
//!     <module>.py       the tool the draft ships
//!     test_<module>.py  the test that must pass before promotion
//! ```
//!
//! and [`Author::promote`] renames the directory into
//! `<workspace>/<marker>/skills/<name>/`. Nothing else is written, and nothing is
//! installed: [`Author`] has no session and no kernel, so a promotion is
//! visible at the next kernel start and never mid-session (`docs/skills.md`,
//! "The Python overlay").
//!
//! The ledger at `skill-drafts/ledger.toml` under the marker records the state. It is not a
//! second manifest: it holds no declaration, no field a skill reads, and the
//! parser never opens it. It exists because a rejection has to outlive the
//! process that made it: a rejected draft cannot promote until
//! [`Author::scaffold`] replaces it with a new one, and a promote records where
//! the skill went.
//!
//! # One format
//!
//! The draft's declaration is a `SKILL.toml`, parsed by [`crate::replen_skills::manifest`] at
//! scaffold time: a generated draft whose manifest the parser would refuse is
//! removed and reported, so "a valid `SKILL.toml`" is checked by the parser
//! rather than promised by this module. There is no `SKILL.md` and no second
//! extension. The instruction page is the `instructions` field, loaded whole
//! when the skill activates; a separate page file would be a second source of
//! the same prose and would drift from it.
//!
//! # The static checks
//!
//! [`Author::validate`] reports every finding it can find, each with a path and
//! a line, and never stops at the first:
//!
//! - the description says *when* to use the skill. No machine reads English,
//!   so the rule is a stated heuristic: the sentence must name a situation with
//!   one of the words `when`, `whenever`, `before`, `after`, `if`, `while`,
//!   `during`, `once` or `unless`. A description that only says what the skill
//!   does has none of them, and is the description S5.8 rewrote out of the
//!   baseline;
//! - every `[tools.<name>]` entry resolves to a function in the module it
//!   names, and that function accepts the one `arguments` object the worker
//!   passes. The manifest has no parameter schema of its own; the callable's
//!   signature is the schema, which is why the worker calls it with exactly one
//!   positional argument;
//! - a test file carries no credential-shaped value and no absolute path into a
//!   person's home. The check is deliberately concrete - a known token prefix,
//!   a private-key header, a credential-named assignment, `/home/`, `/Users/`,
//!   `/root/`, `~/`, `$HOME/`, `C:\Users\` - because a generic entropy scan
//!   flags a content hash as a secret;
//! - the `[skill]` keys the catalog requires are all declared, and `auto`
//!   declares a trigger. The parser answers the rest; its first refusal is
//!   added as one `manifest` finding unless this module already reported that
//!   key, so a broken key the parser sees is not lost.
//!
//! Findings are sorted by path and line, so two runs over the same tree report
//! the same order.

use core::fmt;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use toml::{Table, Value};
use tree_sitter::{Node, Parser};

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_skills::catalog::{Catalog, Layers, skills_dir};
use crate::replen_skills::cleanroom::{self, RoomSpec};
use crate::replen_skills::error::SkillError;
use crate::replen_skills::manifest::{self, MANIFEST};
use crate::replen_skills::overlay::Fingerprint;
use crate::replen_skills::schema::{
    DESCRIPTION_MAX_CHARS, Entry, Layer, Skill, SkillName, SkillNameError,
};

/// The directory drafts live in, relative to the workspace root.
///
/// It is beside [`skills_dir`], not inside it: discovery reads every directory
/// under the catalog, so a draft inside the catalog would be an installed
/// skill. A function rather than a constant because a `const` cannot
/// concatenate [`WORKSPACE_MARKER`] with the rest of the path.
#[must_use]
pub fn drafts_dir() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("skill-drafts")
}

/// The ledger file inside [`drafts_dir`].
const LEDGER: &str = "ledger.toml";

/// The one page a scaffolded skill starts with.
///
/// It is the `instructions` field, not a separate file: the parser loads it
/// whole when the skill activates, and a second copy on disk would be prose
/// that can disagree with the one that runs.
const PAGE: &str = "\
Start with the situation a caller is in, not with the name of the tool. Name the
trap: the wrong version a competent person would write, and the file, test or
gate step in this tree that proves the right one. Keep this page under 500
lines: it is loaded whole when the skill activates, and a skill nobody finishes
is a skill nobody applies.";

/// The `[skill]` keys the catalog requires of every declaration.
const REQUIRED_SKILL_KEYS: [&str; 7] = [
    "name",
    "version",
    "description",
    "category",
    "visibility",
    "activation",
    "instructions",
];

/// The words that make a description name a situation.
const SITUATIONS: [&str; 9] = [
    "when", "whenever", "before", "after", "if", "while", "during", "once", "unless",
];

/// The prefixes that mark a token as a credential rather than a fixture.
const SECRET_PREFIXES: [&str; 12] = [
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
    "eyJ",
];

/// The names whose assignment is a credential even without a known prefix.
const CREDENTIAL_NAMES: [&str; 10] = [
    "token",
    "secret",
    "password",
    "passwd",
    "api_key",
    "apikey",
    "access_key",
    "private_key",
    "client_secret",
    "auth_token",
];

/// The absolute paths that belong to a person rather than to a fixture.
const USER_PATH_MARKERS: [(&str, &str); 7] = [
    ("/home/", "an absolute path under `/home/`"),
    ("/Users/", "an absolute path under `/Users/`"),
    ("/root/", "an absolute path under `/root/`"),
    ("~/", "a path under `~`"),
    ("$HOME/", "a path under `$HOME`"),
    (r"C:\Users\", r"an absolute path under `C:\Users\`"),
    ("C:/Users/", "an absolute path under `C:/Users/`"),
];

/// The authoring surface for one workspace.
///
/// `root` is the workspace root: the catalog is `root/<marker>/skills` and the
/// drafts are `root/<marker>/skill-drafts`. `layers` is what "the catalog already
/// holds" means for this author, which is why [`Author::new`] takes it: a test
/// names exactly the directory it wrote, and [`Author::for_workspace`] is the
/// production constructor that also reads the global layer.
#[derive(Debug, Clone)]
pub struct Author {
    root: PathBuf,
    layers: Layers,
    session: Option<String>,
}

impl Author {
    /// The production author for a workspace root.
    ///
    /// It reads `<root>/<marker>/skills`, the global layer, and writes
    /// `<root>/<marker>/skill-drafts`.
    #[must_use]
    pub fn for_workspace(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let layers = Layers::for_workspace(&root);
        Self {
            root,
            layers,
            session: None,
        }
    }

    /// An author whose "catalog already holds" question is answered by
    /// `layers`.
    ///
    /// It still writes under `root`, so a caller that points `layers`
    /// somewhere else is stating that some other tree decides the name - which
    /// is exactly what a test wants and a daemon does not.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, layers: Layers) -> Self {
        Self {
            root: root.into(),
            layers,
            session: None,
        }
    }

    /// The session asking this author to act, when there is one.
    ///
    /// The clean room exists to prove a skill without the session that wrote
    /// it, so the session is an identity the writer and promoter compare. A
    /// caller with no session is an operator outside a session, and every
    /// comparison against a missing name is false.
    #[must_use]
    pub fn with_session(mut self, session: impl Into<String>) -> Self {
        self.session = Some(session.into());
        self
    }

    /// The session this author acts for, when there is one.
    #[must_use]
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    /// The workspace root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The catalog's directory, `<root>/<marker>/skills`.
    #[must_use]
    pub fn skills_root(&self) -> PathBuf {
        self.root.join(skills_dir())
    }

    /// The drafts' directory, `<root>/<marker>/skill-drafts`.
    #[must_use]
    pub fn drafts_root(&self) -> PathBuf {
        self.root.join(drafts_dir())
    }

    /// Create a draft that is not yet a skill.
    ///
    /// The draft is a directory with a valid `SKILL.toml`, one page of
    /// instructions inside it, a pure Python module and a test. It is
    /// deliberately outside the catalog, so nothing lists it until
    /// [`Author::promote`].
    ///
    /// # Errors
    ///
    /// - [`AuthorError::NameInvalid`] when `name` is not lowercase kebab-case;
    /// - [`AuthorError::DescriptionWithoutWhen`] when `description` names no
    ///   situation;
    /// - [`AuthorError::DescriptionInvalid`] when it is not one line, one
    ///   sentence under [`DESCRIPTION_MAX_CHARS`] and ending in `.`, `?` or
    ///   `!`;
    /// - [`AuthorError::NameTaken`] when the catalog already holds the name;
    /// - [`AuthorError::DraftExists`] when an unfinished draft of that name is
    ///   present, and [`AuthorError::Write`] when the tree cannot be written.
    ///
    /// A rejected draft does not block a new one: scaffold removes it and
    /// starts again, which is what "a later promote needs a new draft" means.
    pub fn scaffold(&self, name: &str, description: &str) -> Result<Draft, AuthorError> {
        let name = SkillName::parse(name).map_err(|reason| AuthorError::NameInvalid {
            name: name.to_owned(),
            reason,
        })?;
        if !says_when(description) {
            return Err(AuthorError::DescriptionWithoutWhen {
                description: description.to_owned(),
            });
        }
        if let Some(reason) = description_defect(description) {
            return Err(AuthorError::DescriptionInvalid {
                description: description.to_owned(),
                reason,
            });
        }
        self.refuse_taken(&name)?;

        let directory = self.drafts_root().join(name.as_str());
        if directory.exists() {
            match self.record(name.as_str())?.map(|record| record.state()) {
                Some(DraftState::Rejected) => {
                    fs::remove_dir_all(&directory).map_err(|source| AuthorError::Write {
                        path: directory.clone(),
                        source,
                    })?;
                    // The attestation named the rejected bytes; a new draft
                    // cannot inherit a proof of the old one.
                    self.remove_attestation(&name)?;
                }
                Some(DraftState::Draft | DraftState::Promoted) | None => {
                    return Err(AuthorError::DraftExists {
                        name: name.to_string(),
                        path: directory,
                    });
                }
            }
        }

        fs::create_dir_all(&directory).map_err(|source| AuthorError::Write {
            path: directory.clone(),
            source,
        })?;

        let module = module_name(&name);
        let manifest = directory.join(MANIFEST);
        let files = [
            (
                manifest.clone(),
                render_manifest(&name, description, &module),
            ),
            (directory.join(format!("{module}.py")), render_module(&name)),
            (
                directory.join(format!("test_{module}.py")),
                render_test(&module),
            ),
        ];
        for (path, text) in files {
            if let Err(source) = fs::write(&path, text) {
                return Err(abandon(&directory, AuthorError::Write { path, source }));
            }
        }

        // The parser is the contract. A generated manifest it refuses is a
        // scaffold bug, and the draft is removed rather than left behind for
        // `validate` to complain about.
        if let Err(error) = manifest::parse(&manifest, Layer::Workspace) {
            let cause = match error {
                SkillError::Invalid { key, reason, .. } if key == "skill.description" => {
                    AuthorError::DescriptionInvalid {
                        description: description.to_owned(),
                        reason,
                    }
                }
                other => AuthorError::Manifest {
                    path: manifest,
                    source: other,
                },
            };
            return Err(abandon(&directory, cause));
        }

        if let Err(error) = self.write_record(&name, DraftState::Draft, None, None) {
            return Err(abandon(&directory, error));
        }
        Ok(Draft::new(name, directory))
    }

    /// One draft, by name.
    ///
    /// # Errors
    ///
    /// [`AuthorError::NameInvalid`] for a name that is not a slug, and
    /// [`AuthorError::NoDraft`] when no draft directory exists.
    pub fn draft(&self, name: &str) -> Result<Draft, AuthorError> {
        let name = SkillName::parse(name).map_err(|reason| AuthorError::NameInvalid {
            name: name.to_owned(),
            reason,
        })?;
        self.draft_named(&name)
    }

    /// Run the static checks over a draft and report every finding.
    ///
    /// A rejected draft may still be validated: the report is what the next
    /// scaffold would need to fix, and hiding it because the draft is rejected
    /// would leave the author with only the rejection reason.
    ///
    /// # Errors
    ///
    /// [`AuthorError::NameInvalid`] for a name that is not a slug,
    /// [`AuthorError::NoDraft`] when no draft directory exists, and
    /// [`AuthorError::Read`] when a file that exists cannot be read.
    pub fn validate(&self, name: &str) -> Result<Report, AuthorError> {
        let draft = self.draft(name)?;
        let findings = check(&draft)?;
        Ok(Report {
            name: draft.name().clone(),
            findings,
        })
    }

    /// Promote a draft into the catalog.
    ///
    /// The draft is validated first; a rejected draft refuses before the
    /// validation, because its files may have been cleaned up and the reason
    /// is the answer. The promotion is recorded before a clean draft is
    /// renamed into `<root>/<marker>/skills/<name>/`, which is the only moment the
    /// catalog can see it: a ledger that cannot be written leaves the catalog
    /// unchanged and the draft a draft, and a rename that cannot land restores
    /// the record it replaced. Nothing touches a running session: the catalog
    /// is read at kernel start, so the new skill is visible at the next start.
    ///
    /// # Errors
    ///
    /// [`AuthorError::NoDraft`] when there is nothing to promote,
    /// [`AuthorError::Rejected`] when the draft was rejected,
    /// [`AuthorError::Invalid`] carrying every finding when it is not clean,
    /// [`AuthorError::NameTaken`] when the destination already exists,
    /// [`AuthorError::Write`] when the rename or the record cannot be written,
    /// and [`AuthorError::Cleanup`] when a failed rename cannot restore the
    /// ledger.
    pub fn promote(&self, name: &str) -> Result<Promotion, AuthorError> {
        let name = SkillName::parse(name).map_err(|reason| AuthorError::NameInvalid {
            name: name.to_owned(),
            reason,
        })?;

        if let Some(record) = self.record(name.as_str())? {
            match record.state() {
                DraftState::Rejected => {
                    return Err(AuthorError::Rejected {
                        name: name.to_string(),
                        reason: record.reason().unwrap_or_default().to_owned(),
                    });
                }
                DraftState::Promoted => {
                    return Err(AuthorError::NoDraft {
                        name: name.to_string(),
                        path: self.drafts_root().join(name.as_str()),
                    });
                }
                DraftState::Draft => {}
            }
        }

        let draft = self.draft_named(&name)?;
        let findings = check(&draft)?;
        if !findings.is_empty() {
            return Err(AuthorError::Invalid {
                name: name.to_string(),
                findings,
            });
        }
        self.require_cleanroom(&name, &draft)?;

        // The catalog may have gained the name between scaffold and promote,
        // and a workspace declaration without `override = true` would refuse
        // the whole catalog once this directory landed.
        self.refuse_taken(&name)?;
        let to = self.skills_root().join(name.as_str());
        fs::create_dir_all(self.skills_root()).map_err(|source| AuthorError::Write {
            path: self.skills_root(),
            source,
        })?;
        let from = draft.directory().to_path_buf();

        // The record is written before the directory moves. The reverse order
        // leaves an installed skill the ledger still calls a draft when the
        // ledger write fails, and no later verb repairs that; this order leaves
        // the catalog untouched when the record cannot be written.
        let ledger = self.read_ledger()?;
        self.write_record(&name, DraftState::Promoted, None, Some(&to))?;
        if let Err(source) = fs::rename(&from, &to) {
            let cause = AuthorError::Write { path: from, source };
            // The rename failed, so the catalog did not gain the skill. The
            // record must not claim otherwise.
            return Err(match self.write_ledger(&ledger) {
                Ok(()) => cause,
                Err(undo) => AuthorError::Cleanup {
                    path: self.ledger_path(),
                    reason: format!(
                        "{cause}; and the promotion record could not be undone: {undo}"
                    ),
                },
            });
        }
        Ok(Promotion { name, from, to })
    }

    /// Run the draft's tests in a clean room, where they replay its cassette,
    /// and record the pass.
    ///
    /// The room is the caller's: `spec` must name a root that does not exist,
    /// which the room removes when it is done. The draft's declaration must
    /// carry `[cleanroom] cassette = "..."`; a skill that drives an
    /// application declares one, and a skill that does not declare a cassette
    /// has nothing to prove. The cassette itself is not passed to the room
    /// separately: the room copies the draft whole, and the draft's own tests
    /// replay the cassette from that copy.
    ///
    /// The proof is refused when the session asking for it is the session that
    /// scaffolded the draft. That is the S5.5 rule in one comparison: a room
    /// that still has the writer in the room is not a clean room.
    ///
    /// The pass is bound to the draft's bytes. A file changed after the run
    /// makes the recorded digest stale, and a stale digest cannot promote.
    ///
    /// # Errors
    ///
    /// The draft's name is invalid, there is no draft, the draft declares no
    /// cassette, the writer session is the one asking, the room refuses, the
    /// room is not clean, or the attestation cannot be written.
    pub fn attest(&self, name: &str, spec: &RoomSpec) -> Result<Attestation, AuthorError> {
        let name = SkillName::parse(name).map_err(|reason| AuthorError::NameInvalid {
            name: name.to_owned(),
            reason,
        })?;
        let draft = self.draft_named(&name)?;
        let declared = Self::parse_draft(&draft)?;
        // The room is given the declaration, not the cassette: the draft's
        // tests replay the cassette from the copy the room stages.
        if declared.cleanroom().is_none() {
            return Err(AuthorError::NoCassette {
                name: name.to_string(),
            });
        }
        if let Some(author) = self
            .record(name.as_str())?
            .and_then(|record| record.author().map(std::borrow::ToOwned::to_owned))
            && self.session.as_deref() == Some(author.as_str())
        {
            return Err(AuthorError::CleanroomSameSession {
                name: name.to_string(),
                session: author,
            });
        }
        let report =
            cleanroom::run_with(&declared, spec).map_err(|source| AuthorError::Cleanroom {
                name: name.to_string(),
                reason: source.to_string(),
            })?;
        if !report.is_clean() {
            let results = report
                .results()
                .filter(|result| !result.is_passed())
                .map(|result| format!("{}: {}", result.name(), result.message()))
                .collect();
            return Err(AuthorError::CleanroomFailed {
                name: name.to_string(),
                results,
            });
        }
        let digest = Fingerprint::of_directory(draft.directory())
            .map_err(|source| AuthorError::Cleanroom {
                name: name.to_string(),
                reason: source.to_string(),
            })?
            .as_str()
            .to_owned();
        let attestation = Attestation {
            digest,
            session: self.session.clone(),
            tests: report.tests().len(),
        };
        self.write_attestation(&name, &attestation)?;
        Ok(attestation)
    }

    /// The clean-room pass recorded for `name`, when there is one.
    ///
    /// # Errors
    ///
    /// The name is invalid, or the attestation file is unreadable.
    pub fn attestation(&self, name: &str) -> Result<Option<Attestation>, AuthorError> {
        let name = SkillName::parse(name).map_err(|reason| AuthorError::NameInvalid {
            name: name.to_owned(),
            reason,
        })?;
        self.read_attestation(&name)
    }

    /// Refuse a promotion the clean-room rule does not cover.
    fn require_cleanroom(&self, name: &SkillName, draft: &Draft) -> Result<(), AuthorError> {
        let declared = Self::parse_draft(draft)?;
        if declared.cleanroom().is_none() {
            return Ok(());
        }
        let record = self.record(name.as_str())?;
        let author = record.as_ref().and_then(Record::author);
        if let (Some(current), Some(author)) = (self.session.as_deref(), author)
            && current == author
        {
            return Err(AuthorError::AuthorSessionLive {
                name: name.to_string(),
                session: author.to_owned(),
            });
        }
        let Some(attestation) = self.read_attestation(name)? else {
            return Err(AuthorError::CleanroomMissing {
                name: name.to_string(),
            });
        };
        if let (Some(prover), Some(author)) = (attestation.session.as_deref(), author)
            && prover == author
        {
            return Err(AuthorError::CleanroomSameSession {
                name: name.to_string(),
                session: author.to_owned(),
            });
        }
        let digest = Fingerprint::of_directory(draft.directory()).map_err(|source| {
            AuthorError::Cleanroom {
                name: name.to_string(),
                reason: source.to_string(),
            }
        })?;
        if attestation.digest != digest.as_str() {
            return Err(AuthorError::CleanroomStale {
                name: name.to_string(),
            });
        }
        Ok(())
    }

    /// Parse the draft's declaration as the catalog will read it.
    fn parse_draft(draft: &Draft) -> Result<Skill, AuthorError> {
        manifest::parse(draft.manifest(), Layer::Workspace).map_err(|source| {
            AuthorError::Manifest {
                path: draft.manifest().to_path_buf(),
                source,
            }
        })
    }

    /// The attestation's path for `name`.
    fn attestation_path(&self, name: &SkillName) -> PathBuf {
        self.drafts_root()
            .join(format!("{}.cleanroom.toml", name.as_str()))
    }

    /// Read the attestation, or `None` when the draft has none.
    fn read_attestation(&self, name: &SkillName) -> Result<Option<Attestation>, AuthorError> {
        let path = self.attestation_path(name);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(AuthorError::Read { path, source }),
        };
        let table = text
            .parse::<Table>()
            .map_err(|error| AuthorError::Attestation {
                path: path.clone(),
                message: error.to_string(),
            })?;
        let digest = table
            .get("digest")
            .and_then(Value::as_str)
            .ok_or_else(|| AuthorError::Attestation {
                path: path.clone(),
                message: "it has no `digest` string".to_owned(),
            })?
            .to_owned();
        let session = table
            .get("session")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let tests = table
            .get("tests")
            .and_then(Value::as_integer)
            .and_then(|count| usize::try_from(count).ok())
            .unwrap_or(0);
        Ok(Some(Attestation {
            digest,
            session,
            tests,
        }))
    }

    /// Write the attestation through a temporary file.
    fn write_attestation(
        &self,
        name: &SkillName,
        attestation: &Attestation,
    ) -> Result<(), AuthorError> {
        let path = self.attestation_path(name);
        let mut table = Table::new();
        table.insert(
            "digest".to_owned(),
            Value::String(attestation.digest.clone()),
        );
        if let Some(session) = &attestation.session {
            table.insert("session".to_owned(), Value::String(session.clone()));
        }
        table.insert(
            "tests".to_owned(),
            Value::Integer(i64::try_from(attestation.tests).unwrap_or(i64::MAX)),
        );
        let text = toml::to_string(&table).map_err(|error| AuthorError::Attestation {
            path: path.clone(),
            message: error.to_string(),
        })?;
        fs::create_dir_all(self.drafts_root()).map_err(|source| AuthorError::Write {
            path: self.drafts_root(),
            source,
        })?;
        let temporary = self
            .drafts_root()
            .join(format!("{}.cleanroom.toml.tmp", name.as_str()));
        fs::write(&temporary, text).map_err(|source| AuthorError::Write {
            path: temporary.clone(),
            source,
        })?;
        fs::rename(&temporary, &path).map_err(|source| AuthorError::Write { path, source })
    }

    /// Remove an attestation, ignoring the ordinary absence.
    fn remove_attestation(&self, name: &SkillName) -> Result<(), AuthorError> {
        let path = self.attestation_path(name);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(AuthorError::Write { path, source }),
        }
    }

    /// Record a rejection and leave the draft where it is.
    ///
    /// A rejected draft is still unlisted, because it was never in the
    /// catalog. The reason is durable in the ledger, and
    /// [`Author::promote`] refuses it until [`Author::scaffold`] replaces it.
    ///
    /// # Errors
    ///
    /// [`AuthorError::NameInvalid`] for a name that is not a slug,
    /// [`AuthorError::EmptyReason`] for a rejection nobody can act on,
    /// [`AuthorError::NoDraft`] when there is no draft, and
    /// [`AuthorError::Write`] when the ledger cannot be written.
    pub fn reject(&self, name: &str, reason: &str) -> Result<Rejection, AuthorError> {
        let name = SkillName::parse(name).map_err(|reason| AuthorError::NameInvalid {
            name: name.to_owned(),
            reason,
        })?;
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(AuthorError::EmptyReason);
        }
        let draft = self.draft_named(&name)?;
        self.write_record(&name, DraftState::Rejected, Some(reason), None)?;
        Ok(Rejection {
            name,
            reason: reason.to_owned(),
            directory: draft.directory().to_path_buf(),
        })
    }

    /// The lifecycle record for a name, when the ledger has one.
    ///
    /// # Errors
    ///
    /// [`AuthorError::NameInvalid`] for a name that is not a slug,
    /// [`AuthorError::Read`] when the ledger cannot be read, and
    /// [`AuthorError::Ledger`] when it is not valid TOML or names a state this
    /// module does not know.
    pub fn record(&self, name: &str) -> Result<Option<Record>, AuthorError> {
        let name = SkillName::parse(name).map_err(|reason| AuthorError::NameInvalid {
            name: name.to_owned(),
            reason,
        })?;
        let ledger = self.read_ledger()?;
        let Some(Value::Table(entry)) = ledger.get(name.as_str()) else {
            return Ok(None);
        };
        let path = self.ledger_path();
        let state = entry
            .get("state")
            .and_then(Value::as_str)
            .and_then(DraftState::parse)
            .ok_or_else(|| AuthorError::Ledger {
                path: path.clone(),
                message: format!("`{name}` has no `state` the authoring surface knows"),
            })?;
        let reason = entry
            .get("reason")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let recorded = entry.get("path").and_then(Value::as_str).map(PathBuf::from);
        let author = entry
            .get("author")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(Some(Record {
            state,
            reason,
            path: recorded,
            author,
        }))
    }

    /// The draft named `name`, or [`AuthorError::NoDraft`].
    fn draft_named(&self, name: &SkillName) -> Result<Draft, AuthorError> {
        let directory = self.drafts_root().join(name.as_str());
        if directory.is_dir() {
            Ok(Draft::new(name.clone(), directory))
        } else {
            Err(AuthorError::NoDraft {
                name: name.to_string(),
                path: directory,
            })
        }
    }

    /// Refuse a name the catalog already holds.
    fn refuse_taken(&self, name: &SkillName) -> Result<(), AuthorError> {
        let directory = self.skills_root().join(name.as_str());
        if directory.exists() {
            return Err(AuthorError::NameTaken {
                name: name.to_string(),
                path: directory,
            });
        }
        let catalog =
            Catalog::load(&self.layers).map_err(|source| AuthorError::Catalog { source })?;
        if let Some(skill) = catalog.show(name.as_str()) {
            return Err(AuthorError::NameTaken {
                name: name.to_string(),
                path: skill.path().to_path_buf(),
            });
        }
        Ok(())
    }

    /// The ledger's path.
    fn ledger_path(&self) -> PathBuf {
        self.drafts_root().join(LEDGER)
    }

    /// Read the ledger, or an empty table when it does not exist yet.
    fn read_ledger(&self) -> Result<Table, AuthorError> {
        let path = self.ledger_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Table::new()),
            Err(source) => return Err(AuthorError::Read { path, source }),
        };
        text.parse::<Table>().map_err(|error| AuthorError::Ledger {
            path,
            message: error.to_string(),
        })
    }

    /// Write one lifecycle entry, keeping the other names' records.
    fn write_record(
        &self,
        name: &SkillName,
        state: DraftState,
        reason: Option<&str>,
        path: Option<&Path>,
    ) -> Result<(), AuthorError> {
        let mut ledger = self.read_ledger()?;
        let mut entry = Table::new();
        entry.insert("state".to_owned(), Value::String(state.as_str().to_owned()));
        if let Some(reason) = reason {
            entry.insert("reason".to_owned(), Value::String(reason.to_owned()));
        }
        if let Some(path) = path {
            let recorded = path.strip_prefix(&self.root).unwrap_or(path);
            entry.insert(
                "path".to_owned(),
                Value::String(recorded.display().to_string()),
            );
        }
        // The author is written once and preserved across a rejection and a
        // promotion: it is the fact the clean-room rule compares against, and a
        // later transition that erased it would turn the rule off.
        let author = ledger
            .get(name.as_str())
            .and_then(Value::as_table)
            .and_then(|entry| entry.get("author"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| self.session.clone());
        if let Some(author) = author {
            entry.insert("author".to_owned(), Value::String(author));
        }
        ledger.insert(name.as_str().to_owned(), Value::Table(entry));
        self.write_ledger(&ledger)
    }

    /// Write the whole ledger through a temporary file.
    fn write_ledger(&self, ledger: &Table) -> Result<(), AuthorError> {
        let path = self.ledger_path();
        fs::create_dir_all(self.drafts_root()).map_err(|source| AuthorError::Write {
            path: self.drafts_root(),
            source,
        })?;
        let text = toml::to_string(ledger).map_err(|error| AuthorError::Ledger {
            path: path.clone(),
            message: error.to_string(),
        })?;
        let temporary = self.drafts_root().join(format!("{LEDGER}.tmp"));
        fs::write(&temporary, text).map_err(|source| AuthorError::Write {
            path: temporary.clone(),
            source,
        })?;
        fs::rename(&temporary, &path).map_err(|source| AuthorError::Write { path, source })
    }
}

/// A draft: a directory that is not a skill yet.
#[derive(Debug, Clone)]
pub struct Draft {
    name: SkillName,
    directory: PathBuf,
    manifest: PathBuf,
}

impl Draft {
    fn new(name: SkillName, directory: PathBuf) -> Self {
        let manifest = directory.join(MANIFEST);
        Self {
            name,
            directory,
            manifest,
        }
    }

    /// The draft's name.
    #[must_use]
    pub const fn name(&self) -> &SkillName {
        &self.name
    }

    /// The draft's directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The `SKILL.toml` inside it.
    #[must_use]
    pub fn manifest(&self) -> &Path {
        &self.manifest
    }
}

/// A promotion: where the draft was and where the catalog now reads it.
#[derive(Debug, Clone)]
pub struct Promotion {
    name: SkillName,
    from: PathBuf,
    to: PathBuf,
}

impl Promotion {
    /// The skill's name.
    #[must_use]
    pub const fn name(&self) -> &SkillName {
        &self.name
    }

    /// The draft directory that was moved.
    #[must_use]
    pub fn from(&self) -> &Path {
        &self.from
    }

    /// The catalog directory that now holds it.
    #[must_use]
    pub fn to(&self) -> &Path {
        &self.to
    }
}

/// A clean-room pass recorded for a draft.
///
/// The digest binds the pass to the bytes the room ran: the skill directory's
/// content fingerprint. The session names the caller that asked for the proof,
/// which is what lets promotion refuse a proof produced by the writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attestation {
    digest: String,
    session: Option<String>,
    tests: usize,
}

impl Attestation {
    /// The fingerprint of the draft the room ran.
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// The session that asked the room, when there was one.
    #[must_use]
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    /// How many clean-room tests passed.
    #[must_use]
    pub const fn tests(&self) -> usize {
        self.tests
    }
}

/// A recorded rejection.
#[derive(Debug, Clone)]
pub struct Rejection {
    name: SkillName,
    reason: String,
    directory: PathBuf,
}

impl Rejection {
    /// The draft's name.
    #[must_use]
    pub const fn name(&self) -> &SkillName {
        &self.name
    }

    /// The reason, as it was recorded.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// The draft that was left in place.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

/// Where a name is in the draft lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftState {
    /// Scaffolded and not yet promoted or rejected.
    Draft,
    /// Rejected, with a reason, and not promotable.
    Rejected,
    /// Moved into the catalog.
    Promoted,
}

impl DraftState {
    /// The word the ledger stores.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Rejected => "rejected",
            Self::Promoted => "promoted",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "draft" => Some(Self::Draft),
            "rejected" => Some(Self::Rejected),
            "promoted" => Some(Self::Promoted),
            _ => None,
        }
    }
}

/// One lifecycle entry from the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    state: DraftState,
    reason: Option<String>,
    path: Option<PathBuf>,
    author: Option<String>,
}

impl Record {
    /// The recorded state.
    #[must_use]
    pub const fn state(&self) -> DraftState {
        self.state
    }

    /// The rejection reason, when there is one.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// The catalog path of a promoted skill, relative to the workspace root.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The session that scaffolded the draft, when one did.
    #[must_use]
    pub fn author(&self) -> Option<&str> {
        self.author.as_deref()
    }
}

/// What one static check is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    /// The parser refused a key this module did not already report.
    Manifest,
    /// A field the catalog requires is missing.
    Required,
    /// The description does not say when to use the skill.
    Description,
    /// A tool's callable does not match the one-object call.
    Signature,
    /// A test carries a credential-shaped value.
    Secret,
    /// A test carries an absolute path into someone's home.
    UserPath,
    /// The draft has no test, or it cannot be read.
    Test,
    /// A Python module cannot be read or parsed.
    Python,
}

impl Rule {
    /// The word the report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manifest => "manifest",
            Self::Required => "required",
            Self::Description => "description",
            Self::Signature => "signature",
            Self::Secret => "secret",
            Self::UserPath => "user-path",
            Self::Test => "test",
            Self::Python => "python",
        }
    }
}

/// One finding: what is wrong, in which file, on which line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    path: PathBuf,
    line: usize,
    rule: Rule,
    message: String,
}

impl Finding {
    fn new(path: impl Into<PathBuf>, line: usize, rule: Rule, message: String) -> Self {
        Self {
            path: path.into(),
            line,
            rule,
            message,
        }
    }

    /// The file the finding is about.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The 1-based line, or the enclosing table's line when the key is absent.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }

    /// What the finding is about.
    #[must_use]
    pub const fn rule(&self) -> Rule {
        self.rule
    }

    /// What to change.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.path.display(), self.line, self.message)
    }
}

/// Every finding `validate` produced for one draft.
#[derive(Debug, Clone)]
pub struct Report {
    name: SkillName,
    findings: Vec<Finding>,
}

impl Report {
    /// The draft's name.
    #[must_use]
    pub const fn name(&self) -> &SkillName {
        &self.name
    }

    /// The findings, sorted by path and line.
    #[must_use]
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// Whether the draft may be promoted.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.findings.is_empty()
    }
}

/// Why an authoring verb refused.
#[derive(Debug)]
pub enum AuthorError {
    /// The name is not lowercase kebab-case.
    NameInvalid {
        /// The name as written.
        name: String,
        /// What the slug rule saw.
        reason: SkillNameError,
    },
    /// The catalog already holds the name.
    NameTaken {
        /// The name.
        name: String,
        /// The declaration that holds it.
        path: PathBuf,
    },
    /// An unfinished draft already uses the name.
    DraftExists {
        /// The name.
        name: String,
        /// The draft directory.
        path: PathBuf,
    },
    /// The description names no situation in which to use the skill.
    DescriptionWithoutWhen {
        /// The description as written.
        description: String,
    },
    /// The description is not a catalog description.
    DescriptionInvalid {
        /// The description as written.
        description: String,
        /// What the one-line, one-sentence rule saw.
        reason: String,
    },
    /// A rejection was given with no reason.
    EmptyReason,
    /// No draft of that name exists.
    NoDraft {
        /// The name.
        name: String,
        /// The directory that was looked for.
        path: PathBuf,
    },
    /// The draft was rejected and cannot promote.
    Rejected {
        /// The name.
        name: String,
        /// The recorded reason.
        reason: String,
    },
    /// The draft has static findings and cannot promote.
    Invalid {
        /// The name.
        name: String,
        /// Every finding, in the order `validate` reports them.
        findings: Vec<Finding>,
    },
    /// The catalog could not be read to answer whether the name is free.
    Catalog {
        /// The catalog's refusal.
        source: SkillError,
    },
    /// The ledger is not valid TOML, or names an unknown state.
    Ledger {
        /// The ledger.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// A file could not be read.
    Read {
        /// The file.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
    /// A file or directory could not be written.
    Write {
        /// The path.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
    /// A failure's cleanup could not be completed.
    Cleanup {
        /// The path that remains.
        path: PathBuf,
        /// The failure that needed the cleanup, and the cleanup's own failure.
        reason: String,
    },
    /// The generated manifest was refused by the parser.
    Manifest {
        /// The manifest.
        path: PathBuf,
        /// The parser's refusal.
        source: SkillError,
    },
    /// The draft declares no cassette, so there is no flow to prove.
    NoCassette {
        /// The name.
        name: String,
    },
    /// A clean-room pass is required and none was recorded.
    CleanroomMissing {
        /// The name.
        name: String,
    },
    /// The recorded pass is for bytes the draft no longer has.
    CleanroomStale {
        /// The name.
        name: String,
    },
    /// The room was asked to prove a draft in the session that wrote it.
    CleanroomSameSession {
        /// The name.
        name: String,
        /// The session that both wrote and asked.
        session: String,
    },
    /// The draft is being promoted while the session that wrote it is live.
    AuthorSessionLive {
        /// The name.
        name: String,
        /// The live session.
        session: String,
    },
    /// The clean room refused to run.
    Cleanroom {
        /// The name.
        name: String,
        /// The room's refusal.
        reason: String,
    },
    /// The clean room ran and a result did not pass.
    CleanroomFailed {
        /// The name.
        name: String,
        /// Every non-passing result, by name and message.
        results: Vec<String>,
    },
    /// The attestation file is not readable or not the shape it must be.
    Attestation {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// A proposal named no observation, and a proposal without one is refused.
    NoObservation,
    /// The proposal's kind is not a row of the table.
    UnknownProposalKind {
        /// The word as the draft wrote it.
        kind: String,
    },
    /// The proposal's name is not lowercase kebab-case.
    ProposalName {
        /// The name as written.
        name: String,
        /// What the slug rule saw.
        reason: SkillNameError,
    },
    /// The target is not the shape its kind changes.
    ProposalTarget {
        /// The kind.
        kind: String,
        /// The target as written.
        target: String,
        /// Why it is refused.
        reason: String,
    },
    /// A proposal's summary, rationale or body is empty.
    ProposalEmpty,
    /// A proposal's body is past the bound.
    ProposalTooLarge {
        /// How many bytes it carried.
        bytes: usize,
    },
    /// A proposal of that kind and name is already waiting.
    ProposalExists {
        /// The directory that already holds it.
        path: PathBuf,
    },
    /// A finish report, registry or draft document is not the shape it must be.
    Document {
        /// Which document.
        what: String,
        /// What is wrong with it.
        message: String,
    },
}

impl AuthorError {
    /// The stable, machine-readable code, from the set in `docs/errors.md`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NoDraft { .. } => "path.not_found",
            Self::Rejected { .. }
            | Self::CleanroomMissing { .. }
            | Self::CleanroomStale { .. }
            | Self::CleanroomSameSession { .. }
            | Self::AuthorSessionLive { .. }
            | Self::CleanroomFailed { .. } => "state.invalid_transition",
            Self::Catalog { source } => source.code(),
            Self::Read { .. }
            | Self::Write { .. }
            | Self::Cleanup { .. }
            | Self::Ledger { .. }
            | Self::Attestation { .. } => "internal.unexpected",
            Self::NameInvalid { .. }
            | Self::NameTaken { .. }
            | Self::DraftExists { .. }
            | Self::DescriptionWithoutWhen { .. }
            | Self::DescriptionInvalid { .. }
            | Self::EmptyReason
            | Self::Invalid { .. }
            | Self::Manifest { .. }
            | Self::NoCassette { .. }
            | Self::NoObservation
            | Self::UnknownProposalKind { .. }
            | Self::ProposalName { .. }
            | Self::ProposalTarget { .. }
            | Self::ProposalEmpty
            | Self::ProposalTooLarge { .. }
            | Self::ProposalExists { .. }
            | Self::Document { .. } => "schema.invalid",
            Self::Cleanroom { .. } => "gate.failed",
        }
    }

    /// The error class, as `docs/errors.md` defines it.
    #[must_use]
    pub const fn class(&self) -> &'static str {
        match self {
            Self::Read { .. }
            | Self::Write { .. }
            | Self::Cleanup { .. }
            | Self::Ledger { .. }
            | Self::Attestation { .. } => "needs-human",
            _ => "terminal",
        }
    }

    /// The findings of an [`AuthorError::Invalid`], or an empty slice.
    #[must_use]
    pub fn findings(&self) -> &[Finding] {
        match self {
            Self::Invalid { findings, .. } => findings,
            _ => &[],
        }
    }
}

impl fmt::Display for AuthorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Attestation { .. }
            | Self::AuthorSessionLive { .. }
            | Self::Cleanroom { .. }
            | Self::CleanroomFailed { .. }
            | Self::CleanroomMissing { .. }
            | Self::CleanroomSameSession { .. }
            | Self::CleanroomStale { .. }
            | Self::NoCassette { .. } => self.fmt_cleanroom(f),
            Self::Document { .. }
            | Self::NoObservation
            | Self::ProposalEmpty
            | Self::ProposalExists { .. }
            | Self::ProposalName { .. }
            | Self::ProposalTarget { .. }
            | Self::ProposalTooLarge { .. }
            | Self::UnknownProposalKind { .. } => self.fmt_proposal(f),
            Self::Catalog { .. }
            | Self::Cleanup { .. }
            | Self::DescriptionInvalid { .. }
            | Self::DescriptionWithoutWhen { .. }
            | Self::DraftExists { .. }
            | Self::EmptyReason
            | Self::Invalid { .. }
            | Self::Ledger { .. }
            | Self::Manifest { .. }
            | Self::NameInvalid { .. }
            | Self::NameTaken { .. }
            | Self::NoDraft { .. }
            | Self::Read { .. }
            | Self::Rejected { .. }
            | Self::Write { .. } => self.fmt_rest(f),
        }
    }
}

impl AuthorError {
    /// The clean-room and attestation refusals.
    fn fmt_cleanroom(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCassette { name } => write!(
                f,
                "draft `{name}` declares no `[cleanroom] cassette`, so there is no cassette flow to prove; a skill that injects input declares the cassette it is proven against"
            ),
            Self::CleanroomMissing { name } => write!(
                f,
                "draft `{name}` has no clean-room attestation; run `attest` against its cassette before promoting it"
            ),
            Self::CleanroomStale { name } => write!(
                f,
                "draft `{name}` changed after its clean-room pass; the recorded digest no longer matches its bytes"
            ),
            Self::CleanroomSameSession { name, session } => write!(
                f,
                "draft `{name}` was written in session `{session}`; a clean-room pass must be asked for by a different session, or none"
            ),
            Self::AuthorSessionLive { name, session } => write!(
                f,
                "draft `{name}` cannot promote while the session that wrote it (`{session}`) is live; promote it from a session that did not write it"
            ),
            Self::Cleanroom { name, reason } => write!(
                f,
                "the clean room for draft `{name}` refused to run: {reason}"
            ),
            Self::CleanroomFailed { name, results } => write!(
                f,
                "draft `{name}` is not clean against its cassette: {}",
                if results.is_empty() {
                    "the room reported no passing tests".to_owned()
                } else {
                    results.join("; ")
                }
            ),
            Self::Attestation { path, message } => write!(
                f,
                "{}: the clean-room attestation is unreadable: {message}",
                path.display()
            ),
            _ => Ok(()),
        }
    }

    /// The proposal refusals.
    fn fmt_proposal(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoObservation => write!(
                f,
                "a proposal with no observation behind it is refused; name the observation it acts on, or propose nothing"
            ),
            Self::UnknownProposalKind { kind } => write!(
                f,
                "`{kind}` is not a proposal kind; the three are skill, prompt and workflow"
            ),
            Self::ProposalName { name, reason } => write!(
                f,
                "proposal name `{name}` is not a lowercase kebab-case slug: {reason}"
            ),
            Self::ProposalTarget {
                kind,
                target,
                reason,
            } => write!(
                f,
                "the {kind} proposal's target `{target}` is refused: {reason}"
            ),
            Self::ProposalEmpty => write!(f, "a proposal needs a summary, a rationale and a body"),
            Self::ProposalTooLarge { bytes } => write!(
                f,
                "a proposal body of {bytes} bytes is past the {MAX_PROPOSAL_BYTES}-byte bound"
            ),
            Self::ProposalExists { path } => write!(
                f,
                "a proposal already waits at {}; a new one needs a new name, because a draft that is silently replaced is a draft nobody can review",
                path.display()
            ),
            Self::Document { what, message } => {
                write!(f, "the {what} is not a valid finish document: {message}")
            }
            _ => Ok(()),
        }
    }

    /// The scaffold, draft and promotion refusals.
    fn fmt_rest(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameInvalid { name, reason } => write!(
                f,
                "skill name `{name}` is not a lowercase kebab-case slug: {reason}"
            ),
            Self::NameTaken { name, path } => write!(
                f,
                "skill `{name}` is already declared at {}; a draft may not take a name the catalog holds",
                path.display()
            ),
            Self::DraftExists { name, path } => write!(
                f,
                "a draft named `{name}` already exists at {}; reject it or finish it before scaffolding again",
                path.display()
            ),
            Self::DescriptionWithoutWhen { description } => write!(
                f,
                "the description `{description}` does not say when to use the skill; name the situation, as in `Use when a build fails, so ...`"
            ),
            Self::DescriptionInvalid {
                description,
                reason,
            } => write!(
                f,
                "the description `{description}` is not a catalog description: {reason}"
            ),
            Self::EmptyReason => f.write_str(
                "a rejection needs a reason; an empty one leaves the next author with nothing to act on",
            ),
            Self::NoDraft { name, path } => write!(
                f,
                "no draft named `{name}` is at {}; `scaffold` creates one",
                path.display()
            ),
            Self::Rejected { name, reason } => write!(
                f,
                "draft `{name}` was rejected: {reason}; scaffold a new draft before promoting"
            ),
            Self::Invalid { name, findings } => write!(
                f,
                "draft `{name}` has {} findings and cannot promote; the first is {}",
                findings.len(),
                findings
                    .first()
                    .map_or_else(|| "unknown".to_owned(), ToString::to_string)
            ),
            Self::Catalog { source } => {
                write!(
                    f,
                    "the catalog could not be read to check the name: {source}"
                )
            }
            Self::Ledger { path, message } => write!(
                f,
                "{}: the authoring ledger is unreadable: {message}",
                path.display()
            ),
            Self::Read { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::Write { path, source } => write!(f, "cannot write {}: {source}", path.display()),
            Self::Cleanup { path, reason } => write!(
                f,
                "cannot clean up {} after a failure: {reason}",
                path.display()
            ),
            Self::Manifest { path, source } => write!(
                f,
                "{}: the generated manifest was refused: {source}",
                path.display()
            ),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for AuthorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Catalog { source } | Self::Manifest { source, .. } => Some(source),
            Self::Read { source, .. } | Self::Write { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// A source file and the lines the findings point at.
struct Source<'a> {
    path: &'a Path,
    lines: Vec<&'a str>,
}

impl<'a> Source<'a> {
    fn new(path: &'a Path, text: &'a str) -> Self {
        Self {
            path,
            lines: text.lines().collect(),
        }
    }

    const fn path(&self) -> &Path {
        self.path
    }

    /// The line of `table.key`, or the table's header when the key is absent.
    ///
    /// A key with an array index (`permissions.filesystem[0]`) is located by
    /// its own `filesystem` assignment; a repeated table (`mcp[0]`) by the
    /// first `[[mcp]]` header. A key this index cannot find points at line 1,
    /// which is the honest answer for a missing declaration: the file starts
    /// there.
    fn line_of_key(&self, key: &str) -> usize {
        let (table, field) = key
            .rsplit_once('.')
            .map_or(("", key), |(table, field)| (table, field));
        let table = table.split('[').next().unwrap_or(table);
        let field = field.split('[').next().unwrap_or(field);

        let mut current = "";
        let mut header = 1;
        for (index, line) in self.lines.iter().enumerate() {
            let trimmed = line.trim();
            if let Some(name) = table_name(trimmed) {
                current = name;
                if name == table {
                    header = index + 1;
                    if field.is_empty() {
                        return header;
                    }
                }
                continue;
            }
            if current == table && assignment_key(trimmed).is_some_and(|name| name == field) {
                return index + 1;
            }
            // A dotted key written outside a table: `skill.description = ...`.
            if current.is_empty() && assignment_key(trimmed).is_some_and(|name| name == key) {
                return index + 1;
            }
        }
        header
    }
}

/// The name inside a `[table]` or `[[table]]` header.
fn table_name(line: &str) -> Option<&str> {
    let inner = line.strip_prefix('[')?.strip_suffix(']')?;
    let inner = inner.strip_prefix('[').unwrap_or(inner);
    let inner = inner.strip_suffix(']').unwrap_or(inner);
    Some(inner.trim())
}

/// The key on the left of an assignment line.
fn assignment_key(line: &str) -> Option<&str> {
    let (key, _) = line.split_once('=')?;
    let key = key.trim();
    if key.is_empty() || key.starts_with('#') {
        return None;
    }
    let key = key
        .strip_prefix('"')
        .and_then(|key| key.strip_suffix('"'))
        .unwrap_or(key);
    Some(key)
}

/// The 1-based line a TOML parser's byte span starts on.
fn line_from_span(text: &str, span: Option<std::ops::Range<usize>>) -> usize {
    let Some(span) = span else {
        return 1;
    };
    text.get(..span.start).map_or(1, |prefix| {
        prefix.bytes().filter(|byte| *byte == b'\n').count() + 1
    })
}

/// Whether a description names a situation.
fn says_when(description: &str) -> bool {
    description
        .split(|character: char| !character.is_ascii_alphabetic())
        .any(|word| {
            let word = word.to_ascii_lowercase();
            SITUATIONS.contains(&word.as_str())
        })
}

/// What keeps a description out of the catalog, if anything.
///
/// This mirrors the manifest's own rule because a scaffold must not write a
/// file the parser would refuse; it is a pre-check so the failure is a typed
/// description refusal rather than a half-written draft.
fn description_defect(description: &str) -> Option<String> {
    if description.trim().is_empty() {
        return Some("it is empty".to_owned());
    }
    if description.contains('\n') || description.contains('\r') {
        return Some("it is not one line; the catalog shows one line per skill".to_owned());
    }
    if description
        .chars()
        .any(|character| character.is_control() && character != '\t')
    {
        return Some(
            "it contains a control character; a description is one line of text".to_owned(),
        );
    }
    let count = description.chars().count();
    if count > DESCRIPTION_MAX_CHARS {
        return Some(format!(
            "it is {count} characters; the bound is {DESCRIPTION_MAX_CHARS}, which is the catalog \
             budget"
        ));
    }
    let characters: Vec<char> = description.chars().collect();
    let Some(last) = characters.last().copied() else {
        return Some("it is empty".to_owned());
    };
    if !matches!(last, '.' | '?' | '!') {
        return Some(format!(
            "it does not end with `.`, `?` or `!`; it ends with `{last}`"
        ));
    }
    if characters
        .windows(2)
        .any(|pair| matches!(pair[0], '.' | '?' | '!') && pair[1] == ' ')
    {
        return Some(
            "it is more than one sentence; the description is the whole catalog entry".to_owned(),
        );
    }
    None
}

/// Escape the characters a TOML basic string gives a meaning.
fn toml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\t' => escaped.push_str("\\t"),
            '\r' => escaped.push_str("\\r"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// The module name a skill's Python lives under.
fn module_name(name: &SkillName) -> String {
    name.as_str().replace('-', "_")
}

/// The `SKILL.toml` a scaffold writes.
fn render_manifest(name: &SkillName, description: &str, module: &str) -> String {
    format!(
        "[skill]\n\
         name = \"{name}\"\n\
         version = \"0.1.0\"\n\
         description = \"{}\"\n\
         category = \"draft\"\n\
         visibility = \"internal\"\n\
         activation = \"manual\"\n\
         instructions = \"\"\"\n\
         {PAGE}\n\
         \"\"\"\n\
         \n\
         [python]\n\
         module = \"{module}\"\n\
         pure = true\n\
         \n\
         [tools.run]\n\
         entry = \"{module}:run\"\n\
         description = \"Run {name} on one arguments object.\"\n",
        toml_escape(description)
    )
}

/// The pure module a scaffold writes.
fn render_module(name: &SkillName) -> String {
    format!(
        "\"\"\"The tool module for {name}. This is a draft: implement `run` and prove it.\"\"\"\n\
         \n\
         from __future__ import annotations\n\
         \n\
         \n\
         def run(args: dict[str, object]) -> dict[str, object]:\n\
         \x20   \"\"\"Return a placeholder result until the author writes the real tool.\"\"\"\n\
         \x20   return dict(args)\n"
    )
}

/// The test a scaffold writes.
fn render_test(module: &str) -> String {
    format!(
        "\"\"\"The draft's test. It must pass in the clean room before the draft promotes.\"\"\"\n\
         \n\
         from {module} import run\n\
         \n\
         \n\
         def test_run_returns_the_arguments() -> None:\n\
         \x20   \"\"\"A tool call is JSON in, JSON out.\"\"\"\n\
         \x20   assert run({{\"path\": \"src/lib.rs\"}}) == {{\"path\": \"src/lib.rs\"}}\n"
    )
}

/// Abandon a partial scaffold, reporting a cleanup that fails.
fn abandon(directory: &Path, cause: AuthorError) -> AuthorError {
    match fs::remove_dir_all(directory) {
        Ok(()) => cause,
        Err(error) => AuthorError::Cleanup {
            path: directory.to_path_buf(),
            reason: format!("{cause}; and the partial draft could not be removed: {error}"),
        },
    }
}

/// Every static finding for one draft, sorted by path and line.
fn check(draft: &Draft) -> Result<Vec<Finding>, AuthorError> {
    let mut findings = Vec::new();
    let manifest = draft.manifest();
    let text = match fs::read_to_string(manifest) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            findings.push(Finding::new(
                manifest.to_path_buf(),
                1,
                Rule::Required,
                "the draft has no `SKILL.toml`; a draft without a manifest is not a skill"
                    .to_owned(),
            ));
            check_tests(draft, &mut findings)?;
            sort_findings(&mut findings);
            return Ok(findings);
        }
        Err(source) => {
            return Err(AuthorError::Read {
                path: manifest.to_path_buf(),
                source,
            });
        }
    };
    let source = Source::new(manifest, &text);
    let table = match text.parse::<Table>() {
        Ok(table) => table,
        Err(error) => {
            findings.push(Finding::new(
                manifest.to_path_buf(),
                line_from_span(&text, error.span()),
                Rule::Manifest,
                format!("it is not valid TOML: {}", error.message()),
            ));
            sort_findings(&mut findings);
            return Ok(findings);
        }
    };

    let mut covered = BTreeSet::new();
    let skill = match table.get("skill") {
        Some(Value::Table(skill)) => Some(skill),
        Some(other) => {
            findings.push(Finding::new(
                manifest.to_path_buf(),
                source.line_of_key("skill"),
                Rule::Required,
                format!(
                    "`[skill]` is {}; a declaration starts with `[skill]`",
                    describe(other)
                ),
            ));
            covered.insert("skill".to_owned());
            None
        }
        None => {
            findings.push(Finding::new(
                manifest.to_path_buf(),
                1,
                Rule::Required,
                "`[skill]` is required; a declaration starts with `[skill]`".to_owned(),
            ));
            covered.insert("skill".to_owned());
            None
        }
    };
    if let Some(skill) = skill {
        check_required(&source, skill, draft.name(), &mut findings, &mut covered);
        check_description(&source, skill, &mut findings, &mut covered);
    }
    check_tools(
        &source,
        &table,
        draft.directory(),
        &mut findings,
        &mut covered,
    );
    check_tests(draft, &mut findings)?;

    if let Err(error) = manifest::parse(manifest, Layer::Workspace) {
        let key = error.key();
        if key.is_none_or(|key| !covered.contains(key)) {
            let line = key.map_or(1, |key| source.line_of_key(key));
            let message = match &error {
                SkillError::Invalid { key, reason, .. } => format!("`{key}`: {reason}"),
                other => other.to_string(),
            };
            findings.push(Finding::new(
                manifest.to_path_buf(),
                line,
                Rule::Manifest,
                message,
            ));
        }
    }

    sort_findings(&mut findings);
    Ok(findings)
}

/// The `[skill]` keys the catalog requires.
fn check_required(
    source: &Source,
    skill: &Table,
    name: &SkillName,
    findings: &mut Vec<Finding>,
    covered: &mut BTreeSet<String>,
) {
    for key in REQUIRED_SKILL_KEYS {
        if skill.contains_key(key) {
            continue;
        }
        let path = format!("skill.{key}");
        findings.push(Finding::new(
            source.path().to_path_buf(),
            source.line_of_key(&path),
            Rule::Required,
            format!("`{path}` is required; the catalog reads it for every installed skill"),
        ));
        covered.insert(path);
    }

    if let Some(Value::String(declared)) = skill.get("name")
        && declared != name.as_str()
    {
        findings.push(Finding::new(
            source.path().to_path_buf(),
            source.line_of_key("skill.name"),
            Rule::Required,
            format!(
                "`skill.name` is `{declared}` but the directory is `{name}`; a skill is named by \
                 its directory, so discovery and the declaration cannot disagree"
            ),
        ));
        covered.insert("skill.name".to_owned());
    }

    if skill.get("activation").and_then(Value::as_str) == Some("auto") {
        let triggers = skill.get("triggers").and_then(Value::as_array);
        if triggers.is_none_or(Vec::is_empty) {
            findings.push(Finding::new(
                source.path().to_path_buf(),
                source.line_of_key("skill.triggers"),
                Rule::Required,
                "an `auto` skill needs at least one trigger; a skill nothing can activate is dead \
                 weight in the catalog"
                    .to_owned(),
            ));
            covered.insert("skill.triggers".to_owned());
        }
    }
}

/// The description's "when", and its shape, as findings.
fn check_description(
    source: &Source,
    skill: &Table,
    findings: &mut Vec<Finding>,
    covered: &mut BTreeSet<String>,
) {
    let Some(Value::String(description)) = skill.get("description") else {
        return;
    };
    if let Some(reason) = description_defect(description) {
        findings.push(Finding::new(
            source.path().to_path_buf(),
            source.line_of_key("skill.description"),
            Rule::Description,
            format!("`skill.description` is not a catalog description: {reason}"),
        ));
        covered.insert("skill.description".to_owned());
    } else if !says_when(description) {
        findings.push(Finding::new(
            source.path().to_path_buf(),
            source.line_of_key("skill.description"),
            Rule::Description,
            "`skill.description` does not say when to use the skill; name the situation, as in \
             `Use when a build fails, so ...`"
                .to_owned(),
        ));
        covered.insert("skill.description".to_owned());
    }
}

/// Every tool's entry and callable.
fn check_tools(
    source: &Source,
    table: &Table,
    directory: &Path,
    findings: &mut Vec<Finding>,
    covered: &mut BTreeSet<String>,
) {
    let Some(Value::Table(tools)) = table.get("tools") else {
        return;
    };
    for (tool, value) in tools {
        let Some(declaration) = value.as_table() else {
            continue;
        };
        let Some(Value::String(entry_text)) = declaration.get("entry") else {
            continue;
        };
        let key = format!("tools.{tool}.entry");
        let line = source.line_of_key(&key);
        let entry = match Entry::parse(entry_text) {
            Ok(entry) => entry,
            Err(reason) => {
                findings.push(Finding::new(
                    source.path().to_path_buf(),
                    line,
                    Rule::Signature,
                    format!("`{key}`: {reason}"),
                ));
                covered.insert(key);
                continue;
            }
        };
        let Some(module) = module_file(directory, entry.module()) else {
            findings.push(Finding::new(
                source.path().to_path_buf(),
                line,
                Rule::Signature,
                format!(
                    "`{key}` names `{}`, which does not resolve to a `.py` file inside {}; a skill \
                     ships the module it calls",
                    entry.module(),
                    directory.display()
                ),
            ));
            covered.insert(key);
            continue;
        };
        match python_function(&module, entry.attribute()) {
            Ok(Some(signature)) if !signature.accepts_object() => {
                findings.push(Finding::new(
                    module,
                    signature.line,
                    Rule::Signature,
                    format!(
                        "`{key}` passes one `arguments` object, but `def {}({})` does not accept \
                         it; the worker calls the function with exactly one positional argument",
                        entry.attribute(),
                        signature.text
                    ),
                ));
            }
            Ok(Some(_)) => {}
            Ok(None) => {
                findings.push(Finding::new(
                    source.path().to_path_buf(),
                    line,
                    Rule::Signature,
                    format!(
                        "`{key}` names `{}`, but `{}` defines no function by that name",
                        entry.attribute(),
                        entry.module()
                    ),
                ));
                covered.insert(key);
            }
            Err(message) => {
                findings.push(Finding::new(module, 1, Rule::Python, message));
            }
        }
    }
}

/// Every test file's credentials and user paths.
fn check_tests(draft: &Draft, findings: &mut Vec<Finding>) -> Result<(), AuthorError> {
    let files = test_files(draft.directory())?;
    if files.is_empty() {
        findings.push(Finding::new(
            draft.directory().to_path_buf(),
            1,
            Rule::Test,
            "the draft has no test file; a skill is proven by a test that runs without the session"
                .to_owned(),
        ));
        return Ok(());
    }
    for file in files {
        let text = fs::read_to_string(&file).map_err(|source| AuthorError::Read {
            path: file.clone(),
            source,
        })?;
        for (index, line) in text.lines().enumerate() {
            if let Some(what) = secret_on(line) {
                findings.push(Finding::new(
                    file.clone(),
                    index + 1,
                    Rule::Secret,
                    format!(
                        "the test carries {what}; a test must not contain a real credential, and \
                         the value is not repeated here"
                    ),
                ));
            }
            if let Some(what) = user_path_on(line) {
                findings.push(Finding::new(
                    file.clone(),
                    index + 1,
                    Rule::UserPath,
                    format!(
                        "the test carries {what}; a test names a relative path or a fixture, not a \
                         person's home"
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Sort findings by path, then line, then rule.
fn sort_findings(findings: &mut [Finding]) {
    findings.sort_by(|left, right| {
        (&left.path, left.line, left.rule).cmp(&(&right.path, right.line, right.rule))
    });
}

/// The name of a TOML value, for a type refusal.
const fn describe(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "a string",
        Value::Integer(_) => "an integer",
        Value::Float(_) => "a float",
        Value::Boolean(_) => "a boolean",
        Value::Datetime(_) => "a datetime",
        Value::Array(_) => "an array",
        Value::Table(_) => "a table",
    }
}

/// Every test file in a draft, by the names the clean room will run.
///
/// A file is a test when pytest collects it: its name starts with `test_` or
/// ends with `_test`, or it sits anywhere under a `tests/` directory. The clean
/// room runs this function rather than keeping a second copy of the rule. The
/// module the draft ships is not a test, so it is not scanned for credentials:
/// a tool has no reason to hold one either, but the item's rule is about tests
/// and a wider rule would refuse a fixture the test legitimately needs.
pub(crate) fn test_files(directory: &Path) -> Result<Vec<PathBuf>, AuthorError> {
    let mut files = Vec::new();
    collect_tests(directory, TestScope::Outside, &mut files)?;
    files.sort();
    Ok(files)
}

#[derive(Clone, Copy)]
enum TestScope {
    Inside,
    Outside,
}

fn collect_tests(
    directory: &Path,
    scope: TestScope,
    files: &mut Vec<PathBuf>,
) -> Result<(), AuthorError> {
    let in_tests = matches!(scope, TestScope::Inside);
    let entries = fs::read_dir(directory).map_err(|source| AuthorError::Read {
        path: directory.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| AuthorError::Read {
            path: directory.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|source| AuthorError::Read {
            path: path.clone(),
            source,
        })?;
        if file_type.is_dir() {
            if entry.file_name() == "__pycache__" {
                continue;
            }
            let named_tests = entry.file_name() == "tests";
            let child = if in_tests || named_tests {
                TestScope::Inside
            } else {
                TestScope::Outside
            };
            collect_tests(&path, child, files)?;
        } else if file_type.is_file() && path.extension().is_some_and(|extension| extension == "py")
        {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if in_tests || is_test_name(&name) {
                files.push(path);
            }
        }
    }
    Ok(())
}

/// Whether pytest collects a `.py` file with this name.
///
/// pytest's default `python_files` is `test_*.py *_test.py`; a `tests/`
/// directory is handled by [`collect_tests`] rather than here.
fn is_test_name(name: &str) -> bool {
    let stem = name.strip_suffix(".py").unwrap_or(name);
    stem.starts_with("test_") || stem.ends_with("_test")
}

/// A tool callable's parameter list, and the line its `def` is on.
struct Signature {
    text: String,
    line: usize,
    positional: usize,
    required: usize,
    keyword_required: usize,
    varargs: bool,
}

impl Signature {
    /// Whether the function accepts one positional `arguments` object.
    const fn accepts_object(&self) -> bool {
        (self.varargs || (self.positional >= 1 && self.required <= 1)) && self.keyword_required == 0
    }
}

/// The function `attribute` in `path`, when it is defined there.
fn python_function(path: &Path, attribute: &str) -> Result<Option<Signature>, String> {
    let source =
        fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .map_err(|error| format!("the Python parser cannot start: {error}"))?;
    let tree = parser
        .parse(&source, None)
        .ok_or_else(|| "the Python parser returned no tree".to_owned())?;
    if tree.root_node().has_error() {
        return Err("it does not parse as Python, so no signature can be read".to_owned());
    }

    let root = tree.root_node();
    let mut walk = root.walk();
    for child in root.named_children(&mut walk) {
        if child.kind() != "function_definition" {
            continue;
        }
        let Some(name) = child
            .child_by_field_name("name")
            .and_then(|node| node.utf8_text(&source).ok())
        else {
            continue;
        };
        if name != attribute {
            continue;
        }
        let parameters = child.child_by_field_name("parameters");
        let text = parameters.map_or_else(
            || "()".to_owned(),
            |node| one_line(node.utf8_text(&source).unwrap_or_default()),
        );
        let (positional, required, keyword_required, varargs) = counts(parameters);
        return Ok(Some(Signature {
            text,
            line: child.start_position().row + 1,
            positional,
            required,
            keyword_required,
            varargs,
        }));
    }
    Ok(None)
}

/// How many positional, required and keyword-only parameters a list has.
fn counts(parameters: Option<Node>) -> (usize, usize, usize, bool) {
    let Some(parameters) = parameters else {
        return (0, 0, 0, false);
    };
    let mut positional = 0;
    let mut required = 0;
    let mut keyword_required = 0;
    let mut keyword_only = false;
    let mut varargs = false;
    let mut walk = parameters.walk();
    for child in parameters.named_children(&mut walk) {
        match child.kind() {
            "keyword_separator" => keyword_only = true,
            "list_splat_pattern" => varargs = true,
            "identifier" | "typed_parameter" => {
                if keyword_only {
                    keyword_required += 1;
                } else {
                    positional += 1;
                    required += 1;
                }
            }
            "default_parameter" | "typed_default_parameter" if !keyword_only => positional += 1,
            _ => {}
        }
    }
    (positional, required, keyword_required, varargs)
}

/// Collapse a run of whitespace, so a signature is one line.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The file a dotted module names inside `directory`, if it is inside at all.
fn module_file(directory: &Path, module: &str) -> Option<PathBuf> {
    let mut candidate = directory.to_path_buf();
    for segment in module.split('.') {
        candidate.push(segment);
    }
    candidate.set_extension("py");
    let root = fs::canonicalize(directory).ok()?;
    let resolved = fs::canonicalize(&candidate).ok()?;
    (resolved.starts_with(&root) && resolved.is_file()).then_some(resolved)
}

/// The credential a test line carries, when it carries one.
///
/// The message names the *kind*, never the value: a finding that quotes a
/// secret writes the secret into a log, which is the leak the check exists to
/// stop.
fn secret_on(line: &str) -> Option<&'static str> {
    if line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
        return Some("a private-key block");
    }
    for token in line.split(|character: char| {
        !(character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.'))
    }) {
        if SECRET_PREFIXES
            .iter()
            .any(|prefix| token.len() >= prefix.len() + 12 && token.starts_with(prefix))
        {
            return Some("a value with a known credential prefix");
        }
        if (token.starts_with("AKIA") || token.starts_with("ASIA"))
            && token.len() == 20
            && token
                .chars()
                .all(|character| character.is_ascii_uppercase() || character.is_ascii_digit())
        {
            return Some("an AWS access key");
        }
        if token.starts_with("AIza") && token.len() >= 35 {
            return Some("a Google API key");
        }
    }
    if line
        .split_whitespace()
        .any(|token| token.contains("ya29.") && token.len() >= 24)
    {
        return Some("a Google OAuth token");
    }
    credential_assignment(line)
}

/// A credential-named variable assigned a long literal, when one is present.
fn credential_assignment(line: &str) -> Option<&'static str> {
    let (left, right) = line.split_once('=')?;
    let name = left
        .trim()
        .rsplit(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !CREDENTIAL_NAMES.contains(&name.as_str()) {
        return None;
    }
    let value = quoted_value(right)?;
    if value.len() < 6 || is_placeholder(value) {
        return None;
    }
    Some("a value assigned to a credential-named variable")
}

/// The contents of the first quoted literal in `text`.
fn quoted_value(text: &str) -> Option<&str> {
    let text = text.trim();
    let quote = text
        .chars()
        .next()
        .filter(|character| *character == '"' || *character == '\'')?;
    let rest = text.strip_prefix(quote)?;
    let end = rest.find(quote)?;
    Some(&rest[..end])
}

/// Whether a value is a fixture rather than a credential.
fn is_placeholder(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    value.starts_with('<')
        || value
            .chars()
            .all(|character| matches!(character, '*' | 'x' | 'X' | '.'))
        || [
            "example",
            "placeholder",
            "changeme",
            "redacted",
            "dummy",
            "fake",
            "your-",
            "test-",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
}

/// The absolute user path a test line carries, when it carries one.
fn user_path_on(line: &str) -> Option<&'static str> {
    USER_PATH_MARKERS
        .iter()
        .find(|(marker, _)| line.contains(marker))
        .map(|(_, what)| *what)
}

// ===== The finish proposal: a report earns a proposed diff, never a promotion =====

/// The directory inside [`drafts_dir`] where a proposed diff waits.
///
/// It is one level inside the drafts area so a proposal is never a skill:
/// discovery reads `skills/` under the marker, and the authoring ledger reads
/// `skill-drafts/<name>/` under the marker. A proposal is neither until the separate
/// evaluation and promotion steps read it.
pub const PROPOSALS_DIR: &str = "proposed";

/// The schema the finish report document declares.
pub const REPORT_SCHEMA: &str = "replen.finish-report/1";

/// The schema the draft document declares.
pub const DRAFT_SCHEMA: &str = "replen.finish-draft/1";

/// The schema a written proposal declares.
pub const PROPOSAL_SCHEMA: &str = "replen.finish-proposal/1";

/// How many calls make one command an overuse candidate.
pub const OVERUSE_MIN_CALLS: u64 = 3;

/// How many failures sharing one typed code are worth an observation.
pub const REPEATED_FAILURE_MIN: u64 = 3;

/// The percentage of its own ceiling a context section must use in every
/// request to have "eaten its share".
pub const CONTEXT_SATURATION_PERCENT: u64 = 75;

/// The most observations one finish report carries.
pub const MAX_OBSERVATIONS: usize = 64;

/// The most bytes one proposal body may carry.
pub const MAX_PROPOSAL_BYTES: usize = 64 * 1024;

/// The prompt a finish turn sends, before its report is rendered into it.
///
/// It is a constant rather than a file under `prompts/` for a reason a
/// reviewer can check: every `prompts/*.md` file is a role prompt pinned to a
/// row in `crates/replen-roles/src/prompt.rs` by `scripts/gates/prompts.py`, so a
/// new file there without its role, version, fingerprint and budget is a red
/// offline gate. This template names no role and is read by
/// [`render_finish_prompt`] only.
pub const FINISH_PROMPT: &str = r"You are ending a session. The report below is folded from the session's own
event log - calls, failures, context share and the verdicts the session
recorded - and every observation after it was derived from one of those
numbers. A number with no event behind it is not in the report.

The report is a vector, not a score: there is no total, and you should not
invent one.

{{REPORT}}

# Observations worth acting on

{{OBSERVATIONS}}

{{PREFERENCE}}

A session with no observation gets no proposal. It behaved, and a change
invented to fill the space is a regression with a rationale. Do not propose a
change unless it acts on an observation above and names it.

# The proposal

Answer with one typed proposal: a skill draft, a prompt revision, or a
workflow change. A proposal with no observation behind it is refused, and an
unknown kind is refused by name. You cannot promote. The proposal waits under
`skill-drafts/proposed/` under the marker and is tested against held-out tasks before the
authoring verbs can promote it, with the prompt's version and fingerprint
bumped by that step and not this one.
";

/// One named command and how often the session called it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandUse {
    /// The command's name, as the session's rows spell it.
    pub name: String,
    /// How many times it was called.
    pub calls: u64,
}

/// One failure the log recorded, in log order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedFailure {
    /// The command the failure is attributed to.
    pub command: String,
    /// The typed code the row carries, verbatim.
    pub code: String,
    /// The position of the row, so a reader can find it.
    pub seq: u64,
}

/// One context section's share over a session's requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionShare {
    /// The section's name, from the compiler's kind.
    pub section: String,
    /// The bytes the section kept, summed over the requests that carried it.
    pub used: u64,
    /// The ceiling the section was given, summed the same way.
    pub share: u64,
    /// How many requests carried the section.
    pub requests: u64,
}

/// One outcome verdict, with the model's claim and the harness's check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportedVerdict {
    /// The outcome's name.
    pub label: String,
    /// What the model claimed.
    pub claim: bool,
    /// What the harness's own check found.
    pub check: bool,
    /// What was checked, as `kind:detail`.
    pub evidence: String,
}

/// A session-end pairwise preference between two approaches taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairwisePreference {
    /// The first approach.
    pub left: String,
    /// The second approach.
    pub right: String,
    /// Which of the two needed fewer calls.
    pub chosen: String,
}

/// The session report a finish turn reads: the H9.2 projection and the H9.2e
/// judgments, as plain data.
///
/// The fold that produces it is `replen-telemetry`'s, not this crate's: this type
/// is the wire shape between the projection and the finish engine, so the
/// engine can be tested from a constructed session and the command that builds
/// it can be the one crate that owns the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionReport {
    /// The session the report folds.
    pub session: String,
    /// How many model requests the session made.
    pub requests: u64,
    /// The named commands and their call counts.
    pub commands: Vec<CommandUse>,
    /// Every failure row, in log order.
    pub failures: Vec<RecordedFailure>,
    /// One entry per metered context section.
    pub sections: Vec<SectionShare>,
    /// The outcome verdicts the session recorded.
    pub verdicts: Vec<ReportedVerdict>,
    /// The session-end pairwise preference, when one was recorded.
    pub preference: Option<PairwisePreference>,
}

impl SessionReport {
    /// An empty report for `session`: zero requests, no rows.
    #[must_use]
    pub fn new(session: impl Into<String>) -> Self {
        Self {
            session: session.into(),
            requests: 0,
            commands: Vec::new(),
            failures: Vec::new(),
            sections: Vec::new(),
            verdicts: Vec::new(),
            preference: None,
        }
    }

    /// The report as the versioned document the finish command writes.
    ///
    /// # Errors
    ///
    /// [`AuthorError::Document`] when the table cannot be rendered.
    pub fn to_toml(&self) -> Result<String, AuthorError> {
        let mut root = Table::new();
        root.insert("schema".to_owned(), Value::String(REPORT_SCHEMA.to_owned()));
        root.insert("session".to_owned(), Value::String(self.session.clone()));
        root.insert(
            "requests".to_owned(),
            Value::Integer(i64::try_from(self.requests).unwrap_or(i64::MAX)),
        );
        root.insert(
            "command".to_owned(),
            Value::Array(
                self.commands
                    .iter()
                    .map(|command| {
                        let mut row = Table::new();
                        row.insert("name".to_owned(), Value::String(command.name.clone()));
                        row.insert(
                            "calls".to_owned(),
                            Value::Integer(i64::try_from(command.calls).unwrap_or(i64::MAX)),
                        );
                        Value::Table(row)
                    })
                    .collect(),
            ),
        );
        root.insert(
            "failure".to_owned(),
            Value::Array(
                self.failures
                    .iter()
                    .map(|failure| {
                        let mut row = Table::new();
                        row.insert("command".to_owned(), Value::String(failure.command.clone()));
                        row.insert("code".to_owned(), Value::String(failure.code.clone()));
                        row.insert(
                            "seq".to_owned(),
                            Value::Integer(i64::try_from(failure.seq).unwrap_or(i64::MAX)),
                        );
                        Value::Table(row)
                    })
                    .collect(),
            ),
        );
        root.insert(
            "section".to_owned(),
            Value::Array(
                self.sections
                    .iter()
                    .map(|section| {
                        let mut row = Table::new();
                        row.insert("section".to_owned(), Value::String(section.section.clone()));
                        for (key, value) in [
                            ("used", section.used),
                            ("share", section.share),
                            ("requests", section.requests),
                        ] {
                            row.insert(
                                key.to_owned(),
                                Value::Integer(i64::try_from(value).unwrap_or(i64::MAX)),
                            );
                        }
                        Value::Table(row)
                    })
                    .collect(),
            ),
        );
        root.insert(
            "verdict".to_owned(),
            Value::Array(
                self.verdicts
                    .iter()
                    .map(ReportedVerdict::to_value)
                    .collect(),
            ),
        );
        // The report names the disagreements explicitly as well as carrying
        // every verdict: the datum the reader acts on must not be a filter the
        // reader has to perform.
        root.insert(
            "disagreement".to_owned(),
            Value::Array(
                self.verdicts
                    .iter()
                    .filter(|verdict| verdict.claim != verdict.check)
                    .map(ReportedVerdict::to_value)
                    .collect(),
            ),
        );
        if let Some(preference) = &self.preference {
            root.insert("preference".to_owned(), Value::Table(preference.to_table()));
        }
        toml::to_string(&root).map_err(|error| AuthorError::Document {
            what: String::from("finish report"),
            message: error.to_string(),
        })
    }

    /// Read the document [`SessionReport::to_toml`] writes.
    ///
    /// # Errors
    ///
    /// [`AuthorError::Document`] when the text is not TOML, names another
    /// schema, or a row is missing a field.
    pub fn from_toml(text: &str) -> Result<Self, AuthorError> {
        let table = document(text, "finish report")?;
        let schema = required_string(&table, "schema", "finish report")?;
        if schema != REPORT_SCHEMA {
            return Err(AuthorError::Document {
                what: String::from("finish report"),
                message: format!("schema `{schema}` is not `{REPORT_SCHEMA}`"),
            });
        }
        let mut report = Self {
            session: required_string(&table, "session", "finish report")?,
            requests: required_count(&table, "requests", "finish report")?,
            commands: Vec::new(),
            failures: Vec::new(),
            sections: Vec::new(),
            verdicts: Vec::new(),
            preference: None,
        };
        for row in rows(&table, "command", "finish report")? {
            report.commands.push(CommandUse {
                name: required_string(row, "name", "finish report command")?,
                calls: required_count(row, "calls", "finish report command")?,
            });
        }
        for row in rows(&table, "failure", "finish report")? {
            report.failures.push(RecordedFailure {
                command: required_string(row, "command", "finish report failure")?,
                code: required_string(row, "code", "finish report failure")?,
                seq: required_count(row, "seq", "finish report failure")?,
            });
        }
        for row in rows(&table, "section", "finish report")? {
            report.sections.push(SectionShare {
                section: required_string(row, "section", "finish report section")?,
                used: required_count(row, "used", "finish report section")?,
                share: required_count(row, "share", "finish report section")?,
                requests: required_count(row, "requests", "finish report section")?,
            });
        }
        for row in rows(&table, "verdict", "finish report")? {
            report.verdicts.push(ReportedVerdict {
                label: required_string(row, "label", "finish report verdict")?,
                claim: required_bool(row, "claim", "finish report verdict")?,
                check: required_bool(row, "check", "finish report verdict")?,
                evidence: required_string(row, "evidence", "finish report verdict")?,
            });
        }
        if let Some(preference) = table.get("preference") {
            let preference = preference.as_table().ok_or_else(|| AuthorError::Document {
                what: String::from("finish report"),
                message: String::from("`preference` is not a table"),
            })?;
            report.preference = Some(PairwisePreference {
                left: required_string(preference, "left", "finish report preference")?,
                right: required_string(preference, "right", "finish report preference")?,
                chosen: required_string(preference, "chosen", "finish report preference")?,
            });
        }
        Ok(report)
    }

    /// The call count of `name`, when the report has a row for it.
    #[must_use]
    pub fn calls(&self, name: &str) -> Option<u64> {
        self.commands
            .iter()
            .find(|command| command.name == name)
            .map(|command| command.calls)
    }
}

impl ReportedVerdict {
    /// The verdict as one report row.
    fn to_value(&self) -> Value {
        let mut row = Table::new();
        row.insert("label".to_owned(), Value::String(self.label.clone()));
        row.insert("claim".to_owned(), Value::Boolean(self.claim));
        row.insert("check".to_owned(), Value::Boolean(self.check));
        row.insert("evidence".to_owned(), Value::String(self.evidence.clone()));
        Value::Table(row)
    }
}

impl PairwisePreference {
    /// The preference as one report table.
    fn to_table(&self) -> Table {
        let mut row = Table::new();
        row.insert("left".to_owned(), Value::String(self.left.clone()));
        row.insert("right".to_owned(), Value::String(self.right.clone()));
        row.insert("chosen".to_owned(), Value::String(self.chosen.clone()));
        row
    }
}

/// One equivalence the registry declares: two capabilities answer one question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Equivalence {
    /// The command the session used.
    pub command: String,
    /// The capability the registry declares answers the same question.
    pub alternative: String,
}

/// The capability registry's declarations, as the finish engine reads them.
///
/// **No equivalence lives here.** The registry is a value a caller hands in,
/// and [`FinishRegistry::alternative`] answers only what the registry declared
/// and only when the alternative is itself a registered capability. An empty
/// registry is the honest current answer: the report prints the raw
/// distribution and draws no conclusion from it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinishRegistry {
    capabilities: Vec<String>,
    equivalences: Vec<Equivalence>,
}

impl FinishRegistry {
    /// A registry of `capabilities` with `equivalences` declared between them.
    #[must_use]
    pub fn new(
        capabilities: impl IntoIterator<Item = String>,
        equivalences: impl IntoIterator<Item = Equivalence>,
    ) -> Self {
        Self {
            capabilities: capabilities.into_iter().collect(),
            equivalences: equivalences.into_iter().collect(),
        }
    }

    /// Every capability the registry lists.
    #[must_use]
    pub fn capabilities(&self) -> &[String] {
        &self.capabilities
    }

    /// Every equivalence the registry declares.
    #[must_use]
    pub fn equivalences(&self) -> &[Equivalence] {
        &self.equivalences
    }

    /// Whether the registry lists `capability` at all.
    #[must_use]
    pub fn declares(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|listed| listed == capability)
    }

    /// The declared alternative for `command`, when the registry answers one.
    ///
    /// `None` is the answer for three different facts - no equivalence row, an
    /// alternative the registry does not list, and an equivalence a command
    /// declares for itself - and all three mean the same thing to the engine:
    /// the registry has not said two capabilities answer one question, so no
    /// observation is derived.
    #[must_use]
    pub fn alternative(&self, command: &str) -> Option<&str> {
        self.equivalences
            .iter()
            .find(|row| row.command == command)
            .map(|row| row.alternative.as_str())
            .filter(|alternative| *alternative != command && self.declares(alternative))
    }

    /// The registry as the versioned document a finish command may read.
    #[must_use]
    pub fn to_toml(&self) -> String {
        let mut root = Table::new();
        root.insert(
            "capability".to_owned(),
            Value::Array(
                self.capabilities
                    .iter()
                    .map(|name| {
                        let mut row = Table::new();
                        row.insert("name".to_owned(), Value::String(name.clone()));
                        Value::Table(row)
                    })
                    .collect(),
            ),
        );
        root.insert(
            "equivalence".to_owned(),
            Value::Array(
                self.equivalences
                    .iter()
                    .map(|row| {
                        let mut table = Table::new();
                        table.insert("command".to_owned(), Value::String(row.command.clone()));
                        table.insert(
                            "alternative".to_owned(),
                            Value::String(row.alternative.clone()),
                        );
                        Value::Table(table)
                    })
                    .collect(),
            ),
        );
        toml::to_string(&root).unwrap_or_default()
    }

    /// Read a registry document. A missing or empty document is an empty
    /// registry, never an error: "no declarations" is the honest default.
    ///
    /// # Errors
    ///
    /// [`AuthorError::Document`] when the text is not TOML or a row is missing
    /// a field.
    pub fn from_toml(text: &str) -> Result<Self, AuthorError> {
        let table = document(text, "finish registry")?;
        let mut registry = Self::default();
        for row in rows(&table, "capability", "finish registry")? {
            registry
                .capabilities
                .push(required_string(row, "name", "finish registry capability")?);
        }
        for row in rows(&table, "equivalence", "finish registry")? {
            registry.equivalences.push(Equivalence {
                command: required_string(row, "command", "finish registry equivalence")?,
                alternative: required_string(row, "alternative", "finish registry equivalence")?,
            });
        }
        Ok(registry)
    }
}

/// One observation the finish prompt names, each derived from a named datum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Observation {
    /// A command called many times while the registry declares another
    /// capability answers the same question and that capability was not used.
    Overused {
        /// The command that was called.
        command: String,
        /// How many times it was called.
        calls: u64,
        /// The declared alternative.
        alternative: String,
    },
    /// One typed failure code, repeated.
    RepeatedFailure {
        /// The command the failures are attributed to.
        command: String,
        /// The typed code.
        code: String,
        /// How many times it was seen.
        count: u64,
    },
    /// A context section that used its whole ceiling in every request.
    ContextSection {
        /// The section's name.
        section: String,
        /// The bytes used, summed.
        used: u64,
        /// The ceiling given, summed.
        share: u64,
        /// How many requests carried it.
        requests: u64,
    },
    /// A verdict whose claim and check disagree: the model's blind spot.
    Disagreement {
        /// The outcome's name.
        label: String,
        /// What the model claimed.
        claim: bool,
        /// What the harness found.
        check: bool,
        /// What was checked.
        evidence: String,
    },
}

impl Observation {
    /// The observation's short name, for a manifest and a test.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Overused { .. } => "overused",
            Self::RepeatedFailure { .. } => "repeated_failure",
            Self::ContextSection { .. } => "context_section",
            Self::Disagreement { .. } => "disagreement",
        }
    }

    /// The observation as one line of the prompt.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::Overused {
                command,
                calls,
                alternative,
            } => format!(
                "`{command}` was called {calls} times while the registry declares `{alternative}` \
                 answers the same question; `{alternative}` was not called."
            ),
            Self::RepeatedFailure {
                command,
                code,
                count,
            } => format!(
                "`{command}` failed {count} times with the typed code `{code}`; the code names \
                 the rule to fix."
            ),
            Self::ContextSection {
                section,
                used,
                share,
                requests,
            } => format!(
                "the `{section}` context section kept {used} of its {share}-byte ceiling in all \
                 {requests} requests; it ate its share every turn."
            ),
            Self::Disagreement {
                label,
                claim,
                check,
                evidence,
            } => format!(
                "verdict `{label}` claims {claim} where the harness's check found {check} \
                 (`{evidence}`); the model believed one outcome and the check found another."
            ),
        }
    }
}

/// Derive the observations a report supports, in a stable order.
///
/// Each arm reads one named datum and nothing else:
///
/// - [`Observation::Overused`] needs an equivalence **the registry declared**
///   and an alternative that is a registered capability with no calls; with no
///   declaration the distribution stays raw and no conclusion is drawn;
/// - [`Observation::RepeatedFailure`] needs the same typed code three times;
/// - [`Observation::ContextSection`] needs a section present in every request
///   that used at least [`CONTEXT_SATURATION_PERCENT`] of its ceiling;
/// - [`Observation::Disagreement`] is every verdict whose claim and check
///   differ.
#[must_use]
pub fn observe(report: &SessionReport, registry: &FinishRegistry) -> Vec<Observation> {
    let mut found: Vec<Observation> = Vec::new();

    for command in &report.commands {
        if command.calls < OVERUSE_MIN_CALLS {
            continue;
        }
        let Some(alternative) = registry.alternative(&command.name) else {
            continue;
        };
        if report.calls(alternative).is_some_and(|calls| calls > 0) {
            continue;
        }
        found.push(Observation::Overused {
            command: command.name.clone(),
            calls: command.calls,
            alternative: alternative.to_owned(),
        });
    }

    let mut counted: Vec<(String, String, u64)> = Vec::new();
    for failure in &report.failures {
        if failure.code.is_empty() {
            continue;
        }
        match counted
            .iter_mut()
            .find(|(command, code, _)| command == &failure.command && code == &failure.code)
        {
            Some((_, _, count)) => *count = count.saturating_add(1),
            None => counted.push((failure.command.clone(), failure.code.clone(), 1)),
        }
    }
    found.extend(counted.into_iter().filter_map(|(command, code, count)| {
        (count >= REPEATED_FAILURE_MIN).then_some(Observation::RepeatedFailure {
            command,
            code,
            count,
        })
    }));

    for section in &report.sections {
        if report.requests == 0
            || section.requests != report.requests
            || section.share == 0
            || u128::from(section.used) * 100
                < u128::from(section.share) * u128::from(CONTEXT_SATURATION_PERCENT)
        {
            continue;
        }
        found.push(Observation::ContextSection {
            section: section.section.clone(),
            used: section.used,
            share: section.share,
            requests: section.requests,
        });
    }

    found.extend(
        report
            .verdicts
            .iter()
            .filter(|verdict| verdict.claim != verdict.check)
            .map(|verdict| Observation::Disagreement {
                label: verdict.label.clone(),
                claim: verdict.claim,
                check: verdict.check,
                evidence: verdict.evidence.clone(),
            }),
    );

    found.truncate(MAX_OBSERVATIONS);
    found
}

/// The report as the prompt's body: the raw distribution first, then the
/// judgments, and the registry's own statement about what it declares.
#[must_use]
pub fn render_report(report: &SessionReport, registry: &FinishRegistry) -> String {
    let mut out = format!(
        "session {}: {} model request(s)\n\ncommands (raw distribution):\n",
        report.session, report.requests
    );
    if report.commands.is_empty() {
        out.push_str("  none recorded\n");
    }
    for command in &report.commands {
        let _ = writeln!(out, "  {} {}", command.name, command.calls);
    }
    let _ = writeln!(out, "\nfailures: {}", report.failures.len());
    let mut codes: Vec<(&str, &str)> = Vec::new();
    for failure in &report.failures {
        let row = (failure.command.as_str(), failure.code.as_str());
        if !codes.contains(&row) {
            codes.push(row);
        }
    }
    for (command, code) in codes {
        let count = report
            .failures
            .iter()
            .filter(|failure| failure.command == command && failure.code == code)
            .count();
        let _ = writeln!(out, "  {command} {code} {count}");
    }
    let _ = writeln!(out, "\ncontext sections: {}", report.sections.len());
    for section in &report.sections {
        let _ = writeln!(
            out,
            "  {} used {} of {}, in {}",
            section.section, section.used, section.share, section.requests
        );
    }
    let _ = writeln!(out, "\nverdicts: {}", report.verdicts.len());
    for verdict in &report.verdicts {
        let _ = writeln!(
            out,
            "  {} claim {} check {} ({})",
            verdict.label, verdict.claim, verdict.check, verdict.evidence
        );
    }
    out.push('\n');
    if registry.equivalences().is_empty() {
        out.push_str(
            "The registry declares no capability equivalence. The distribution above is raw and \
             this report draws no conclusion from it.\n",
        );
    } else {
        out.push_str("The registry's declared equivalences:\n");
        for row in registry.equivalences() {
            let _ = writeln!(out, "  {} <-> {} (declared)", row.command, row.alternative);
        }
    }
    out
}

/// Render the finish prompt over a report.
///
/// The raw distribution is always present; an observation line appears only
/// when [`observe`] derived one, so a clean session's prompt names no change.
#[must_use]
pub fn render_finish_prompt(
    report: &SessionReport,
    registry: &FinishRegistry,
    observations: &[Observation],
) -> String {
    let mut named = String::new();
    if observations.is_empty() {
        named.push_str(
            "none. No observation was derived from this session. Propose nothing: this is a \
             report, and a change with no observation behind it is refused.\n",
        );
    } else {
        for (index, observation) in observations.iter().enumerate() {
            let _ = writeln!(named, "{}. {}", index + 1, observation.render());
        }
    }
    let preference = report.preference.as_ref().map_or_else(
        || String::from("No session-end pairwise preference was recorded.\n"),
        |preference| {
            format!(
                "The session-end preference: `{}` or `{}`, and `{}` needed fewer calls.\n",
                preference.left, preference.right, preference.chosen
            )
        },
    );
    FINISH_PROMPT
        .replace("{{REPORT}}", &render_report(report, registry))
        .replace("{{OBSERVATIONS}}", &named)
        .replace("{{PREFERENCE}}", &preference)
}

/// The three things a session may propose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProposalKind {
    /// A skill draft.
    Skill,
    /// A prompt revision.
    Prompt,
    /// A workflow change.
    Workflow,
}

impl ProposalKind {
    /// Every kind, in the order the table lists them.
    pub const ALL: [Self; 3] = [Self::Skill, Self::Prompt, Self::Workflow];

    /// The word the draft's `kind` field carries and its directory uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Prompt => "prompt",
            Self::Workflow => "workflow",
        }
    }

    /// The kind `name` spells, if any.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    /// The kind `name` spells, or a refusal that names the word.
    ///
    /// # Errors
    ///
    /// [`AuthorError::UnknownProposalKind`] when no kind is spelled `name`.
    pub fn parse_or_refuse(name: &str) -> Result<Self, AuthorError> {
        Self::parse(name).ok_or_else(|| AuthorError::UnknownProposalKind {
            kind: name.to_owned(),
        })
    }
}

impl fmt::Display for ProposalKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The model's structured answer to a finish prompt, before validation.
///
/// It is separate from [`Proposal`] so that the kind is still a string here:
/// that is what lets the engine refuse an unknown kind by name instead of
/// failing to parse the document at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftInput {
    /// The proposal kind: `skill`, `prompt` or `workflow`.
    pub kind: String,
    /// The proposal's kebab-case name.
    pub name: String,
    /// The file or skill the proposal changes.
    pub target: String,
    /// One line saying what the proposal does.
    pub summary: String,
    /// Why the proposal is right, one paragraph.
    pub rationale: String,
    /// The proposed text: a skill's instructions, a prompt's revision, or a
    /// workflow's change.
    pub body: String,
}

impl DraftInput {
    /// The draft as the versioned document a finish command reads.
    ///
    /// # Errors
    ///
    /// [`AuthorError::Document`] when the table cannot be rendered.
    pub fn to_toml(&self) -> Result<String, AuthorError> {
        let mut root = Table::new();
        root.insert("schema".to_owned(), Value::String(DRAFT_SCHEMA.to_owned()));
        for (key, value) in [
            ("kind", &self.kind),
            ("name", &self.name),
            ("target", &self.target),
            ("summary", &self.summary),
            ("rationale", &self.rationale),
            ("body", &self.body),
        ] {
            root.insert(key.to_owned(), Value::String(value.clone()));
        }
        toml::to_string(&root).map_err(|error| AuthorError::Document {
            what: String::from("finish draft"),
            message: error.to_string(),
        })
    }

    /// Read the document [`DraftInput::to_toml`] writes.
    ///
    /// # Errors
    ///
    /// [`AuthorError::Document`] when the text is not TOML, names another
    /// schema, or a field is missing.
    pub fn from_toml(text: &str) -> Result<Self, AuthorError> {
        let table = document(text, "finish draft")?;
        let schema = required_string(&table, "schema", "finish draft")?;
        if schema != DRAFT_SCHEMA {
            return Err(AuthorError::Document {
                what: String::from("finish draft"),
                message: format!("schema `{schema}` is not `{DRAFT_SCHEMA}`"),
            });
        }
        Ok(Self {
            kind: required_string(&table, "kind", "finish draft")?,
            name: required_string(&table, "name", "finish draft")?,
            target: required_string(&table, "target", "finish draft")?,
            summary: required_string(&table, "summary", "finish draft")?,
            rationale: required_string(&table, "rationale", "finish draft")?,
            body: required_string(&table, "body", "finish draft")?,
        })
    }
}

/// A validated proposal: its kind, its target and the observations behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    kind: ProposalKind,
    name: String,
    target: String,
    summary: String,
    rationale: String,
    body: String,
    evidence: Vec<Observation>,
}

impl Proposal {
    /// Validate a proposal before it is written.
    ///
    /// # Errors
    ///
    /// [`AuthorError::NoObservation`] when no observation is named,
    /// [`AuthorError::ProposalName`] for a name that is not a slug,
    /// [`AuthorError::ProposalEmpty`] for an empty summary, rationale or body,
    /// and [`AuthorError::ProposalTooLarge`] past [`MAX_PROPOSAL_BYTES`].
    pub fn new(
        kind: ProposalKind,
        name: &str,
        target: &str,
        summary: &str,
        rationale: &str,
        body: &str,
        evidence: Vec<Observation>,
    ) -> Result<Self, AuthorError> {
        if evidence.is_empty() {
            return Err(AuthorError::NoObservation);
        }
        let parsed = SkillName::parse(name).map_err(|reason| AuthorError::ProposalName {
            name: name.to_owned(),
            reason,
        })?;
        if summary.trim().is_empty() || rationale.trim().is_empty() || body.trim().is_empty() {
            return Err(AuthorError::ProposalEmpty);
        }
        if body.len() > MAX_PROPOSAL_BYTES {
            return Err(AuthorError::ProposalTooLarge { bytes: body.len() });
        }
        Ok(Self {
            kind,
            name: parsed.to_string(),
            target: target.to_owned(),
            summary: summary.to_owned(),
            rationale: rationale.to_owned(),
            body: body.to_owned(),
            evidence,
        })
    }

    /// The kind.
    #[must_use]
    pub const fn kind(&self) -> ProposalKind {
        self.kind
    }

    /// The kebab-case name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The target the proposal changes.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// One line saying what it does.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// Why it is right.
    #[must_use]
    pub fn rationale(&self) -> &str {
        &self.rationale
    }

    /// The proposed text.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }

    /// The observations it acts on.
    #[must_use]
    pub fn evidence(&self) -> &[Observation] {
        &self.evidence
    }
}

/// A proposal that was written into the drafts area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposed {
    kind: ProposalKind,
    name: String,
    target: String,
    before: String,
    before_version: Option<u32>,
    directory: PathBuf,
    manifest: PathBuf,
    body: PathBuf,
}

impl Proposed {
    /// The kind.
    #[must_use]
    pub const fn kind(&self) -> ProposalKind {
        self.kind
    }

    /// The draft's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The target the proposal changes.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The digest of the target before the proposal, or `absent`.
    #[must_use]
    pub fn before(&self) -> &str {
        &self.before
    }

    /// The target prompt's declared version, for a prompt revision.
    #[must_use]
    pub const fn before_version(&self) -> Option<u32> {
        self.before_version
    }

    /// The directory the proposal waits in.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Its `proposal.toml`.
    #[must_use]
    pub fn manifest(&self) -> &Path {
        &self.manifest
    }

    /// The file holding the proposed text.
    #[must_use]
    pub fn body_path(&self) -> &Path {
        &self.body
    }
}

/// What one finish turn produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinishOutcome {
    /// The observations the report supports.
    pub observations: Vec<Observation>,
    /// The prompt the model is sent, with the report rendered into it.
    pub prompt: String,
    /// The draft that was written, when the model proposed one.
    pub proposal: Option<Proposed>,
}

impl Author {
    /// Write a proposed diff into the drafts area. Never promote it.
    ///
    /// A **skill** proposal is a real draft at `skill-drafts/<name>/` under the marker:
    /// [`Author::scaffold`] writes the declaration, module and test, the
    /// proposal's body replaces the generated `instructions` page, and
    /// `reject`, `validate` and `promote` resolve the same path through the
    /// ledger. Its `proposal.toml` and `body.txt` sit beside `SKILL.toml`.
    ///
    /// A **prompt** revision or **workflow** change waits at
    /// `<root>/<marker>/skill-drafts/proposed/<kind>/<name>/` as a `proposal.toml`
    /// and a `body.txt`: no authoring verb promotes either, and `H9.2h`'s
    /// evaluation applies the change and bumps a prompt's version.
    ///
    /// The record captures the target's digest before the change (and, for a
    /// prompt, the version the file declares), so the proposal is reversible
    /// and the promotion step has the version it must bump rather than one it
    /// infers.
    ///
    /// This method has no promotion path: it does not call [`Author::promote`],
    /// does not write `skills/` under the marker and does not edit the target. A skill whose
    /// instructions the parser refuses is rejected in the ledger; an
    /// evaluation's numbers live in its own report, not in this record.
    ///
    /// # Errors
    ///
    /// [`AuthorError::NoObservation`] when the proposal names none,
    /// [`AuthorError::ProposalExists`] when a proposal of that kind and name is
    /// already waiting, [`AuthorError::ProposalTarget`] when the kind's target
    /// is not the shape that kind changes, and the write errors every authoring
    /// verb shares.
    pub fn propose(&self, proposal: &Proposal) -> Result<Proposed, AuthorError> {
        let (before, before_version) = self.proposal_before(proposal)?;
        if proposal.kind == ProposalKind::Skill {
            return self.propose_skill(proposal, &before, before_version);
        }
        self.propose_document(proposal, &before, before_version)
    }

    /// Write a prompt revision or a workflow change as a proposal document.
    ///
    /// It waits under `skill-drafts/proposed/<kind>/<name>/` under the marker, because no
    /// authoring verb promotes either: `H9.2h`'s evaluation applies the change
    /// and bumps a prompt's version and fingerprint. The skill kind does not
    /// come through here (see [`Author::propose_skill`]).
    fn propose_document(
        &self,
        proposal: &Proposal,
        before: &str,
        before_version: Option<u32>,
    ) -> Result<Proposed, AuthorError> {
        let directory = self
            .drafts_root()
            .join(PROPOSALS_DIR)
            .join(proposal.kind.as_str())
            .join(&proposal.name);
        if directory.exists() {
            return Err(AuthorError::ProposalExists { path: directory });
        }
        fs::create_dir_all(&directory).map_err(|source| AuthorError::Write {
            path: directory.clone(),
            source,
        })?;
        let (manifest, body) =
            Self::write_proposal_record(&directory, proposal, before, before_version)?;
        Ok(Proposed {
            kind: proposal.kind,
            name: proposal.name.clone(),
            target: proposal.target.clone(),
            before: before.to_owned(),
            before_version,
            directory,
            manifest,
            body,
        })
    }

    /// Write a skill proposal as a real draft the authoring verbs can find.
    ///
    /// `scaffold` creates `skill-drafts/<name>/` under the marker with a valid `SKILL.toml`,
    /// a module and a test, and records it in the ledger as `Draft`; the
    /// proposal's body replaces the generated `instructions` page. `reject`,
    /// `validate` and `promote` resolve that path through `draft_named`, so a
    /// proposed skill is not a second kind of file the verbs cannot see. The
    /// proposal's `proposal.toml` and `body.txt` travel inside the draft and
    /// record the observations; the draft's own declaration is the change.
    ///
    /// The summary doubles as the scaffold's description, which is why a skill
    /// proposal's summary must name the situation it is for.
    fn propose_skill(
        &self,
        proposal: &Proposal,
        before: &str,
        before_version: Option<u32>,
    ) -> Result<Proposed, AuthorError> {
        let draft = self.scaffold(&proposal.name, &proposal.summary)?;
        let directory = draft.directory().to_path_buf();
        let manifest = draft.manifest().to_path_buf();
        let current = match fs::read_to_string(&manifest) {
            Ok(text) => text,
            Err(source) => {
                return Err(AuthorError::Read {
                    path: manifest,
                    source,
                });
            }
        };
        let mut table = current
            .parse::<Table>()
            .map_err(|error| AuthorError::Document {
                what: String::from("skill draft"),
                message: error.to_string(),
            })?;
        let Some(skill) = table.get_mut("skill").and_then(Value::as_table_mut) else {
            return Err(AuthorError::ProposalTarget {
                kind: String::from("skill"),
                target: proposal.target.clone(),
                reason: String::from("the scaffolded manifest has no `[skill]` table"),
            });
        };
        skill.insert(
            "instructions".to_owned(),
            Value::String(proposal.body.clone()),
        );
        let text = toml::to_string(&table).map_err(|error| AuthorError::Document {
            what: String::from("skill draft"),
            message: error.to_string(),
        })?;
        fs::write(&manifest, text).map_err(|source| AuthorError::Write {
            path: manifest.clone(),
            source,
        })?;
        // The parser is the contract: an instructions page it refuses is not a
        // draft the verbs can promote. The rejection is recorded before the
        // parser's error is returned, and a ledger write that fails is
        // propagated: a swallowed write would leave the refused draft in
        // `Draft`, which is the opposite of the claim this arm makes.
        if let Err(error) = manifest::parse(&manifest, Layer::Workspace) {
            self.reject(
                &proposal.name,
                "the proposal's instructions were refused by the manifest parser",
            )?;
            return Err(AuthorError::Manifest {
                path: manifest,
                source: error,
            });
        }
        let (record, body) =
            Self::write_proposal_record(&directory, proposal, before, before_version)?;
        Ok(Proposed {
            kind: proposal.kind,
            name: proposal.name.clone(),
            target: proposal.target.clone(),
            before: before.to_owned(),
            before_version,
            directory,
            manifest: record,
            body,
        })
    }

    /// Write the proposal record and its body into `directory`.
    fn write_proposal_record(
        directory: &Path,
        proposal: &Proposal,
        before: &str,
        before_version: Option<u32>,
    ) -> Result<(PathBuf, PathBuf), AuthorError> {
        let body = directory.join("body.txt");
        fs::write(&body, &proposal.body).map_err(|source| AuthorError::Write {
            path: body.clone(),
            source,
        })?;
        let mut table = Table::new();
        table.insert(
            "schema".to_owned(),
            Value::String(PROPOSAL_SCHEMA.to_owned()),
        );
        // The state is written, not implied: a draft that failed its
        // evaluation stays a draft. The numbers that refused it live in the
        // evaluation's own report (`H9.2h`), not in this manifest.
        table.insert("state".to_owned(), Value::String(String::from("draft")));
        for (key, value) in [
            ("kind", proposal.kind.as_str()),
            ("name", proposal.name.as_str()),
            ("target", proposal.target.as_str()),
            ("summary", proposal.summary.as_str()),
            ("rationale", proposal.rationale.as_str()),
            ("before", before),
        ] {
            table.insert(key.to_owned(), Value::String(value.to_owned()));
        }
        if let Some(version) = before_version {
            table.insert(
                "before_version".to_owned(),
                Value::Integer(i64::from(version)),
            );
        }
        table.insert("body".to_owned(), Value::String(String::from("body.txt")));
        table.insert(
            "body_digest".to_owned(),
            Value::String(blake3::hash(proposal.body.as_bytes()).to_hex().to_string()),
        );
        table.insert(
            "observations".to_owned(),
            Value::Array(
                proposal
                    .evidence
                    .iter()
                    .map(|observation| {
                        let mut row = Table::new();
                        row.insert(
                            "kind".to_owned(),
                            Value::String(observation.name().to_owned()),
                        );
                        row.insert("detail".to_owned(), Value::String(observation.render()));
                        Value::Table(row)
                    })
                    .collect(),
            ),
        );
        let manifest = directory.join("proposal.toml");
        let text = toml::to_string(&table).map_err(|error| AuthorError::Document {
            what: String::from("finish proposal"),
            message: error.to_string(),
        })?;
        fs::write(&manifest, text).map_err(|source| AuthorError::Write {
            path: manifest.clone(),
            source,
        })?;
        Ok((manifest, body))
    }
    /// The target's digest and, for a prompt, the version it declares.
    ///
    /// The validation the kind imposes is here for both callers: a prompt
    /// target must be one of the five pinned role prompts and must exist; a
    /// skill target must be the proposal's own name and the name must be free;
    /// a workflow target must be a relative path inside the workspace.
    fn proposal_before(&self, proposal: &Proposal) -> Result<(String, Option<u32>), AuthorError> {
        match proposal.kind {
            ProposalKind::Prompt => {
                let (version, bytes) = prompt_target(&self.root, &proposal.target)?;
                Ok((digest_bytes(&bytes), Some(version)))
            }
            ProposalKind::Skill => {
                if proposal.target != proposal.name {
                    return Err(AuthorError::ProposalTarget {
                        kind: String::from("skill"),
                        target: proposal.target.clone(),
                        reason: String::from(
                            "a skill proposal's target is its own name, so the draft and the \
                             skill cannot disagree",
                        ),
                    });
                }
                let name = SkillName::parse(&proposal.name).map_err(|reason| {
                    AuthorError::ProposalName {
                        name: proposal.name.clone(),
                        reason,
                    }
                })?;
                self.refuse_taken(&name)?;
                Ok((String::from("absent"), None))
            }
            ProposalKind::Workflow => {
                let path = workflow_path(&self.root, &proposal.target)?;
                let before = match fs::read(&path) {
                    Ok(bytes) => digest_bytes(&bytes),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => String::from("absent"),
                    Err(source) => return Err(AuthorError::Read { path, source }),
                };
                Ok((before, None))
            }
        }
    }
}

/// Run one finish turn: derive, render, and write the proposal if one was given.
///
/// The report and the prompt are always produced. A draft on a session with no
/// observation is refused with [`AuthorError::NoObservation`] by
/// [`Proposal::new`], **before** [`Author::propose`] can create a draft
/// directory: a well-behaved session produces a report and no diff, and there
/// is nothing for a proposal to act on.
///
/// # Errors
///
/// [`AuthorError::NoObservation`] for a draft with no observation,
/// [`AuthorError::UnknownProposalKind`] for a kind no table row spells, and
/// every refusal [`Author::propose`] makes.
pub fn finish(
    author: &Author,
    report: &SessionReport,
    registry: &FinishRegistry,
    draft: Option<&DraftInput>,
) -> Result<FinishOutcome, AuthorError> {
    let observations = observe(report, registry);
    let prompt = render_finish_prompt(report, registry, &observations);
    let Some(draft) = draft else {
        return Ok(FinishOutcome {
            observations,
            prompt,
            proposal: None,
        });
    };
    let kind = ProposalKind::parse_or_refuse(&draft.kind)?;
    let proposal = Proposal::new(
        kind,
        &draft.name,
        &draft.target,
        &draft.summary,
        &draft.rationale,
        &draft.body,
        observations.clone(),
    )?;
    let proposed = author.propose(&proposal)?;
    Ok(FinishOutcome {
        observations,
        prompt,
        proposal: Some(proposed),
    })
}

/// The five files a prompt revision may target, by stem.
const PROMPT_FILES: [&str; 5] = ["implementer", "reviewer", "plan", "orchestrator", "mentor"];

/// Read a prompt target: its declared version and its bytes.
fn prompt_target(root: &Path, target: &str) -> Result<(u32, Vec<u8>), AuthorError> {
    let Some(stem) = target
        .strip_prefix("prompts/")
        .and_then(|rest| rest.strip_suffix(".md"))
    else {
        return Err(AuthorError::ProposalTarget {
            kind: String::from("prompt"),
            target: target.to_owned(),
            reason: String::from("a prompt revision targets `prompts/<role>.md`"),
        });
    };
    if !PROMPT_FILES.contains(&stem) {
        return Err(AuthorError::ProposalTarget {
            kind: String::from("prompt"),
            target: target.to_owned(),
            reason: format!(
                "`{stem}` is not a role prompt; the five are {}",
                PROMPT_FILES.join(", ")
            ),
        });
    }
    let path = root.join(target);
    let bytes = fs::read(&path).map_err(|source| AuthorError::Read {
        path: path.clone(),
        source,
    })?;
    let text = std::str::from_utf8(&bytes).map_err(|error| AuthorError::ProposalTarget {
        kind: String::from("prompt"),
        target: target.to_owned(),
        reason: format!("the file is not UTF-8: {error}"),
    })?;
    let first = text.lines().next().unwrap_or_default();
    let version = first
        .strip_prefix("<!-- replen-prompt ")
        .and_then(|rest| rest.strip_suffix(" -->"))
        .and_then(|inner| {
            inner
                .split_whitespace()
                .find_map(|token| token.strip_prefix("version="))
        })
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|version| *version > 0)
        .ok_or_else(|| AuthorError::ProposalTarget {
            kind: String::from("prompt"),
            target: target.to_owned(),
            reason: String::from("the file has no positive `version=` in its header"),
        })?;
    Ok((version, bytes))
}

/// Resolve a workflow target: a relative path inside the workspace.
fn workflow_path(root: &Path, target: &str) -> Result<PathBuf, AuthorError> {
    let relative = Path::new(target);
    let safe = !target.trim().is_empty()
        && !relative.is_absolute()
        && !relative
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
        && !target.starts_with(".git/")
        && !target.starts_with(format!("{WORKSPACE_MARKER}/sessions/").as_str());
    if !safe {
        return Err(AuthorError::ProposalTarget {
            kind: String::from("workflow"),
            target: target.to_owned(),
            reason: String::from(
                "a workflow target is a workspace-relative path with no `..` and not a session \
                 or git path",
            ),
        });
    }
    Ok(root.join(relative))
}

/// The blake3 digest of a file's bytes, prefixed with the algorithm's name.
fn digest_bytes(bytes: &[u8]) -> String {
    format!("blake3:{}", blake3::hash(bytes).to_hex())
}

/// Parse a TOML document, naming the document in the refusal.
fn document(text: &str, what: &str) -> Result<Table, AuthorError> {
    text.parse::<Table>()
        .map_err(|error| AuthorError::Document {
            what: what.to_owned(),
            message: error.to_string(),
        })
}

/// One required string field.
fn required_string(table: &Table, key: &str, what: &str) -> Result<String, AuthorError> {
    table
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| AuthorError::Document {
            what: what.to_owned(),
            message: format!("`{key}` is missing or not a string"),
        })
}

/// One required non-negative integer field.
fn required_count(table: &Table, key: &str, what: &str) -> Result<u64, AuthorError> {
    table
        .get(key)
        .and_then(Value::as_integer)
        .and_then(|value| u64::try_from(value).ok())
        .ok_or_else(|| AuthorError::Document {
            what: what.to_owned(),
            message: format!("`{key}` is missing or not a non-negative integer"),
        })
}

/// One required boolean field.
fn required_bool(table: &Table, key: &str, what: &str) -> Result<bool, AuthorError> {
    table
        .get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| AuthorError::Document {
            what: what.to_owned(),
            message: format!("`{key}` is missing or not a boolean"),
        })
}

/// The array-of-tables named `key`, or an empty list when it is absent.
fn rows<'a>(table: &'a Table, key: &str, what: &str) -> Result<Vec<&'a Table>, AuthorError> {
    match table.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(rows)) => rows
            .iter()
            .map(|row| {
                row.as_table().ok_or_else(|| AuthorError::Document {
                    what: what.to_owned(),
                    message: format!("`{key}` holds an entry that is not a table"),
                })
            })
            .collect(),
        Some(_) => Err(AuthorError::Document {
            what: what.to_owned(),
            message: format!("`{key}` is not an array of tables"),
        }),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A description that passes the "when" rule.
    const DESCRIPTION: &str = "Use when a build fails, so the log is triaged before it is read.";

    /// A fresh directory for one test, removed when the test ends.
    fn temp_dir(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(directory) => directory,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        }
    }

    /// The author a fixture root describes. `Layers::new` reads no environment
    /// variable, so the test sees exactly the catalog it wrote.
    fn author(root: &Path) -> Author {
        Author::new(root, Layers::new().with_workspace(root.join(skills_dir())))
    }

    /// A manifest the catalog accepts, for a skill the test writes by hand.
    fn manifest(name: &str) -> String {
        format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"{DESCRIPTION}\"\n\
             category = \"build\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Report the first actionable error.\n\
             \"\"\"\n"
        )
    }

    /// Write `<root>/<name>/SKILL.toml`.
    fn write_skill(root: &Path, name: &str, body: &str) -> TestResult {
        let directory = root.join(name);
        std::fs::create_dir_all(&directory)?;
        std::fs::write(directory.join(MANIFEST), body)?;
        Ok(())
    }

    /// Replace one exact string in a file the scaffold wrote.
    fn edit(path: &Path, from: &str, to: &str) -> TestResult {
        let text = std::fs::read_to_string(path)?;
        if !text.contains(from) {
            return Err(format!(
                "the fixture file {} does not contain `{from}`",
                path.display()
            )
            .into());
        }
        std::fs::write(path, text.replace(from, to))?;
        Ok(())
    }

    /// The 1-based line that contains `needle`.
    fn line_of(path: &Path, needle: &str) -> Result<usize, Box<dyn std::error::Error>> {
        let text = std::fs::read_to_string(path)?;
        text.lines()
            .position(|line| line.contains(needle))
            .map(|index| index + 1)
            .ok_or_else(|| format!("{} has no line containing `{needle}`", path.display()).into())
    }

    #[test]
    fn author_scaffold_refuses_a_name_that_is_not_kebab_case() -> TestResult {
        let directory = temp_dir("author-name");
        let author = author(&directory);
        let error = match author.scaffold("Build_Triage", DESCRIPTION) {
            Ok(draft) => {
                return Err(format!(
                    "`Build_Triage` was accepted as {}",
                    draft.directory().display()
                )
                .into());
            }
            Err(error) => error,
        };
        assert!(matches!(&error, AuthorError::NameInvalid { .. }), "{error}");
        assert_eq!(error.code(), "schema.invalid");
        assert!(
            !author.drafts_root().exists(),
            "a refused scaffold writes no draft"
        );
        Ok(())
    }

    #[test]
    fn author_scaffold_refuses_a_name_the_catalog_holds() -> TestResult {
        let directory = temp_dir("author-taken");
        let author = author(&directory);
        write_skill(&author.skills_root(), "taken", &manifest("taken"))?;

        let error = match author.scaffold("taken", DESCRIPTION) {
            Ok(draft) => {
                return Err(format!("the held name became {}", draft.directory().display()).into());
            }
            Err(error) => error,
        };
        assert!(matches!(&error, AuthorError::NameTaken { .. }), "{error}");
        assert!(error.to_string().contains("taken"), "{error}");
        Ok(())
    }

    #[test]
    fn author_scaffold_refuses_a_description_that_does_not_say_when() -> TestResult {
        let directory = temp_dir("author-description");
        let author = author(&directory);
        let error = match author.scaffold("build-triage", "Triage the build log.") {
            Ok(draft) => {
                return Err(format!(
                    "a description that says only what must be refused: {}",
                    draft.directory().display()
                )
                .into());
            }
            Err(error) => error,
        };
        assert!(
            matches!(&error, AuthorError::DescriptionWithoutWhen { .. }),
            "{error}"
        );
        assert!(!author.drafts_root().join("build-triage").exists());
        Ok(())
    }

    #[test]
    fn author_scaffold_refuses_a_description_with_a_control_character() -> TestResult {
        let directory = temp_dir("author-control");
        let author = author(&directory);
        let description = "Use when a build fails\u{1}, so the log is triaged.";
        let error = match author.scaffold("build-triage", description) {
            Ok(draft) => {
                return Err(format!(
                    "a description with a control character was accepted as {}",
                    draft.directory().display()
                )
                .into());
            }
            Err(error) => error,
        };
        assert!(
            matches!(&error, AuthorError::DescriptionInvalid { .. }),
            "{error}"
        );
        assert_eq!(error.code(), "schema.invalid");
        assert!(error.to_string().contains("control character"), "{error}");
        assert!(
            !author.drafts_root().join("build-triage").exists(),
            "a refused description writes no draft"
        );
        assert!(
            author.record("build-triage")?.is_none(),
            "a refused description records nothing"
        );
        Ok(())
    }

    #[test]
    fn author_scaffold_escapes_a_quoted_description() -> TestResult {
        let directory = temp_dir("author-quote");
        let author = author(&directory);
        let description = "Use when a \"quoted\" build fails, so the log is triaged.";
        let draft = author.scaffold("quoted", description)?;
        let skill = manifest::parse(draft.manifest(), Layer::Workspace)?;
        assert_eq!(skill.description(), description);
        Ok(())
    }

    #[test]
    fn author_scaffold_writes_a_draft_the_parser_accepts() -> TestResult {
        let directory = temp_dir("author-scaffold");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;

        assert_eq!(draft.name().as_str(), "build-triage");
        assert!(draft.directory().starts_with(author.drafts_root()));
        assert!(draft.manifest().is_file());
        assert!(draft.directory().join("build_triage.py").is_file());
        assert!(draft.directory().join("test_build_triage.py").is_file());

        let skill = manifest::parse(draft.manifest(), Layer::Workspace)?;
        assert_eq!(skill.name().as_str(), "build-triage");
        assert_eq!(skill.description(), DESCRIPTION);
        assert!(
            skill
                .python()
                .is_some_and(crate::replen_skills::schema::Python::pure)
        );
        assert_eq!(skill.tools().len(), 1);

        assert_eq!(
            author.record("build-triage")?.map(|record| record.state()),
            Some(DraftState::Draft)
        );

        // A draft is not a skill: discovery sees nothing and refuses nothing.
        let layers = Layers::new().with_workspace(author.skills_root());
        let catalog = Catalog::load(&layers)?;
        assert!(catalog.show("build-triage").is_none());
        assert!(catalog.rejected().is_empty());
        Ok(())
    }

    #[test]
    fn author_scaffold_refuses_an_unfinished_draft() -> TestResult {
        let directory = temp_dir("author-existing");
        let author = author(&directory);
        let first = author.scaffold("build-triage", DESCRIPTION)?;

        let Err(error) = author.scaffold("build-triage", DESCRIPTION) else {
            return Err("a second scaffold must not overwrite the first".into());
        };
        assert!(matches!(&error, AuthorError::DraftExists { .. }), "{error}");
        assert!(first.manifest().is_file(), "the first draft survived");
        Ok(())
    }

    #[test]
    fn author_validate_reports_the_description_and_its_line() -> TestResult {
        let directory = temp_dir("author-validate-description");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        edit(
            draft.manifest(),
            &format!("description = \"{DESCRIPTION}\""),
            "description = \"Triage the build log.\"",
        )?;

        let report = author.validate("build-triage")?;
        let finding = report
            .findings()
            .iter()
            .find(|finding| finding.rule() == Rule::Description)
            .ok_or("the description must be a finding")?;
        assert_eq!(finding.path(), draft.manifest());
        assert_eq!(finding.line(), line_of(draft.manifest(), "description =")?);
        assert!(finding.message().contains("when"), "{finding}");
        Ok(())
    }

    #[test]
    fn author_validate_reports_a_tool_schema_mismatch() -> TestResult {
        let directory = temp_dir("author-validate-signature");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        let module = draft.directory().join("build_triage.py");
        edit(
            &module,
            "def run(args: dict[str, object]) -> dict[str, object]:",
            "def run(args: dict[str, object], extra: object) -> dict[str, object]:",
        )?;

        let report = author.validate("build-triage")?;
        let finding = report
            .findings()
            .iter()
            .find(|finding| finding.rule() == Rule::Signature)
            .ok_or("the signature mismatch must be a finding")?;
        assert_eq!(finding.path(), module.as_path());
        assert_eq!(finding.line(), line_of(&module, "def run")?);
        assert!(
            finding.message().contains("one positional argument"),
            "{finding}"
        );

        // The entry can also name an attribute the module does not define.
        edit(
            draft.manifest(),
            "entry = \"build_triage:run\"",
            "entry = \"build_triage:missing\"",
        )?;
        let report = author.validate("build-triage")?;
        let finding = report
            .findings()
            .iter()
            .find(|finding| finding.rule() == Rule::Signature)
            .ok_or("the missing attribute must be a finding")?;
        assert_eq!(finding.path(), draft.manifest());
        assert_eq!(finding.line(), line_of(draft.manifest(), "entry =")?);
        assert!(finding.message().contains("missing"), "{finding}");
        Ok(())
    }

    #[test]
    fn author_validate_reports_a_real_secret_and_a_user_path() -> TestResult {
        let directory = temp_dir("author-validate-secret");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        let test = draft.directory().join("test_build_triage.py");
        let mut body = std::fs::read_to_string(&test)?;
        body.push_str("\nTOKEN = \"ghp_");
        body.push_str(&"a".repeat(36));
        body.push_str("\"\nPASSWORD = \"hunter2\"\nHOME = \"/home/alice/work\"\n");
        std::fs::write(&test, body)?;

        let report = author.validate("build-triage")?;
        let secrets: Vec<&Finding> = report
            .findings()
            .iter()
            .filter(|finding| finding.rule() == Rule::Secret)
            .collect();
        assert_eq!(secrets.len(), 2, "{secrets:?}");
        assert!(secrets.iter().all(|finding| finding.path() == test));
        assert_eq!(secrets[0].line(), line_of(&test, "TOKEN")?);
        assert_eq!(secrets[1].line(), line_of(&test, "PASSWORD")?);
        assert!(
            secrets.iter().all(|finding| {
                !finding.message().contains("ghp_") && !finding.message().contains("hunter2")
            }),
            "the finding must not echo the secret: {secrets:?}"
        );

        let path = report
            .findings()
            .iter()
            .find(|finding| finding.rule() == Rule::UserPath)
            .ok_or("the user path must be a finding")?;
        assert_eq!(path.path(), test.as_path());
        assert_eq!(path.line(), line_of(&test, "HOME")?);
        assert!(
            !path.message().contains("alice"),
            "the finding must not echo the path: {path}"
        );
        Ok(())
    }

    #[test]
    fn author_validate_reports_a_secret_in_a_suffixed_test_file() -> TestResult {
        let directory = temp_dir("author-test-suffix");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        let test = draft.directory().join("foo_test.py");
        let mut body = String::from("TOKEN = \"ghp_");
        body.push_str(&"c".repeat(36));
        body.push_str("\"\n");
        std::fs::write(&test, body)?;

        let report = author.validate("build-triage")?;
        let finding = report
            .findings()
            .iter()
            .find(|finding| finding.rule() == Rule::Secret)
            .ok_or("a secret in `foo_test.py` must be a finding")?;
        assert_eq!(finding.path(), test.as_path());
        assert_eq!(finding.line(), line_of(&test, "TOKEN")?);
        assert!(
            !finding.message().contains("ghp_"),
            "the finding must not echo the secret: {finding}"
        );
        Ok(())
    }

    #[test]
    fn author_validate_reports_every_finding() -> TestResult {
        let directory = temp_dir("author-validate-every");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        let module = draft.directory().join("build_triage.py");
        let test = draft.directory().join("test_build_triage.py");

        edit(
            draft.manifest(),
            &format!("description = \"{DESCRIPTION}\""),
            "description = \"Triage the build log.\"",
        )?;
        edit(draft.manifest(), "category = \"draft\"\n", "")?;
        edit(
            &module,
            "def run(args: dict[str, object]) -> dict[str, object]:",
            "def run(args: dict[str, object], extra: object) -> dict[str, object]:",
        )?;
        let mut body = std::fs::read_to_string(&test)?;
        body.push_str("\nTOKEN = \"sk-");
        body.push_str(&"b".repeat(36));
        body.push_str("\"\nROOT = \"/Users/alice/project\"\n");
        std::fs::write(&test, body)?;

        let report = author.validate("build-triage")?;
        let rules: BTreeSet<Rule> = report.findings().iter().map(Finding::rule).collect();
        for rule in [
            Rule::Description,
            Rule::Required,
            Rule::Signature,
            Rule::Secret,
            Rule::UserPath,
        ] {
            assert!(
                rules.contains(&rule),
                "expected a {rule:?} finding in {rules:?}"
            );
        }
        assert!(
            report.findings().len() >= 5,
            "every finding must be returned, not only the first: {:?}",
            report.findings()
        );
        assert!(
            report
                .findings()
                .iter()
                .all(|finding| finding.line() > 0 && !finding.path().as_os_str().is_empty())
        );
        Ok(())
    }

    #[test]
    fn author_validate_reports_every_missing_field() -> TestResult {
        let directory = temp_dir("author-validate-required");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        edit(draft.manifest(), "version = \"0.1.0\"\n", "")?;
        edit(draft.manifest(), "category = \"draft\"\n", "")?;
        edit(draft.manifest(), "visibility = \"internal\"\n", "")?;

        let report = author.validate("build-triage")?;
        let messages: Vec<&str> = report
            .findings()
            .iter()
            .filter(|finding| finding.rule() == Rule::Required)
            .map(Finding::message)
            .collect();
        for key in ["skill.version", "skill.category", "skill.visibility"] {
            assert!(
                messages.iter().any(|message| message.contains(key)),
                "{key} is not in {messages:?}"
            );
        }
        assert!(report.findings().iter().all(|finding| {
            finding.rule() != Rule::Required || finding.path() == draft.manifest()
        }));
        Ok(())
    }

    #[test]
    fn author_validate_reports_a_missing_test_file() -> TestResult {
        let directory = temp_dir("author-validate-test");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        std::fs::remove_file(draft.directory().join("test_build_triage.py"))?;

        let report = author.validate("build-triage")?;
        let finding = report
            .findings()
            .iter()
            .find(|finding| finding.rule() == Rule::Test)
            .ok_or("the missing test must be a finding")?;
        assert_eq!(finding.path(), draft.directory());
        Ok(())
    }

    #[test]
    fn author_validate_reports_a_syntax_error_with_a_line() -> TestResult {
        let directory = temp_dir("author-validate-syntax");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        std::fs::write(draft.manifest(), "[skill\nname = \"build-triage\"\n")?;

        let report = author.validate("build-triage")?;
        assert_eq!(report.findings().len(), 1, "{:?}", report.findings());
        let finding = &report.findings()[0];
        assert_eq!(finding.rule(), Rule::Manifest);
        assert_eq!(finding.path(), draft.manifest());
        assert!(finding.line() >= 1);
        Ok(())
    }

    #[test]
    fn author_promote_moves_a_clean_draft_into_the_catalog() -> TestResult {
        let directory = temp_dir("author-promote");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        let from = draft.directory().to_path_buf();

        let promotion = author.promote("build-triage")?;
        assert_eq!(promotion.from(), from.as_path());
        assert_eq!(
            promotion.to(),
            author.skills_root().join("build-triage").as_path()
        );
        assert!(!from.exists(), "the draft directory was moved");
        assert!(promotion.to().join(MANIFEST).is_file());

        let layers = Layers::new().with_workspace(author.skills_root());
        let catalog = Catalog::load(&layers)?;
        assert!(catalog.show("build-triage").is_some());
        assert!(catalog.rejected().is_empty());

        let record = author
            .record("build-triage")?
            .ok_or("the promotion must be recorded")?;
        assert_eq!(record.state(), DraftState::Promoted);
        assert_eq!(
            record.path(),
            Some(Path::new(&format!(
                "{WORKSPACE_MARKER}/skills/build-triage"
            )))
        );

        let Err(error) = author.promote("build-triage") else {
            return Err("a promoted draft must not promote twice".into());
        };
        assert!(matches!(&error, AuthorError::NoDraft { .. }), "{error}");
        Ok(())
    }

    #[test]
    fn author_promote_refuses_a_draft_with_findings() -> TestResult {
        let directory = temp_dir("author-promote-findings");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        edit(
            &draft.directory().join("build_triage.py"),
            "def run(args: dict[str, object]) -> dict[str, object]:",
            "def run(args: dict[str, object], extra: object) -> dict[str, object]:",
        )?;

        let Err(error) = author.promote("build-triage") else {
            return Err("a draft with findings must not promote".into());
        };
        assert!(matches!(&error, AuthorError::Invalid { .. }), "{error}");
        assert!(
            error
                .findings()
                .iter()
                .any(|finding| finding.rule() == Rule::Signature),
            "{error}"
        );
        assert!(
            draft.directory().is_dir(),
            "the refused draft stays where it was"
        );

        let layers = Layers::new().with_workspace(author.skills_root());
        let catalog = Catalog::load(&layers)?;
        assert!(catalog.show("build-triage").is_none());
        Ok(())
    }

    #[test]
    fn author_promote_refuses_a_name_the_catalog_gained_after_scaffold() -> TestResult {
        let directory = temp_dir("author-promote-taken");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;

        // The catalog gains the name between scaffold and promote. A workspace
        // declaration without `override` would refuse the whole catalog once
        // the draft landed beside it, so promote asks again.
        write_skill(
            &author.skills_root(),
            "build-triage",
            &manifest("build-triage"),
        )?;

        let Err(error) = author.promote("build-triage") else {
            return Err("a name the catalog gained after scaffold must not promote".into());
        };
        assert!(matches!(&error, AuthorError::NameTaken { .. }), "{error}");
        assert!(
            draft.directory().is_dir(),
            "the refused draft stays a draft"
        );
        assert_eq!(
            author.record("build-triage")?.map(|record| record.state()),
            Some(DraftState::Draft)
        );
        Ok(())
    }

    #[test]
    fn author_promote_refuses_a_ledger_it_cannot_write() -> TestResult {
        let directory = temp_dir("author-promote-ledger");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        let from = draft.directory().to_path_buf();

        // The record is staged at `ledger.toml.tmp` before it replaces the
        // ledger. A directory there refuses that write, and nothing else: the
        // drafts root and the catalog are writable, so the rename would have
        // succeeded. Only the record can refuse this promote, which is the
        // ordering the fix exists to guarantee.
        let staged = author.drafts_root().join("ledger.toml.tmp");
        std::fs::create_dir(&staged)?;

        let Err(error) = author.promote("build-triage") else {
            return Err("a draft promoted with a ledger that cannot be written".into());
        };
        let AuthorError::Write { path, .. } = &error else {
            return Err(format!("the refusal was not a write: {error}").into());
        };
        assert_eq!(
            path, &staged,
            "the error must name the ledger's staging path"
        );
        assert!(
            error.to_string().contains("ledger.toml"),
            "the error must name the ledger: {error}"
        );

        // The catalog is unchanged...
        assert!(!author.skills_root().join("build-triage").exists());
        let layers = Layers::new().with_workspace(author.skills_root());
        let catalog = Catalog::load(&layers)?;
        assert!(catalog.show("build-triage").is_none());

        // ...and the draft is still a draft, where it was.
        assert!(from.is_dir(), "the refused draft stays where it was");
        let record = author
            .record("build-triage")?
            .ok_or("the scaffold record must still be there")?;
        assert_eq!(record.state(), DraftState::Draft);
        assert_eq!(record.path(), None);
        Ok(())
    }

    #[test]
    fn author_promote_restores_the_record_when_the_rename_fails() -> TestResult {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = temp_dir("author-promote-rollback");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        let from = draft.directory().to_path_buf();

        // The ledger is writable; the catalog's directory is not. The record
        // is written, the rename fails, and the rollback must put the draft
        // record back: a ledger that kept `promoted` would refuse the retry
        // and claim a skill the catalog does not hold.
        std::fs::create_dir_all(author.skills_root())?;
        std::fs::set_permissions(author.skills_root(), std::fs::Permissions::from_mode(0o555))?;
        let refused = author.promote("build-triage");
        std::fs::set_permissions(author.skills_root(), std::fs::Permissions::from_mode(0o755))?;

        let error = match refused {
            Ok(promotion) => {
                return Err(format!(
                    "a draft promoted into a read-only catalog: {}",
                    promotion.to().display()
                )
                .into());
            }
            Err(error) => error,
        };
        let AuthorError::Write { path, .. } = &error else {
            return Err(format!("the rename failure was not a write: {error}").into());
        };
        assert_eq!(path, &from, "the error must name the draft's directory");

        // The catalog did not gain the skill, the draft is still a draft at
        // its original path, and the ledger no longer names a catalog path.
        assert!(!author.skills_root().join("build-triage").exists());
        let layers = Layers::new().with_workspace(author.skills_root());
        let catalog = Catalog::load(&layers)?;
        assert!(catalog.show("build-triage").is_none());
        assert!(from.is_dir(), "the draft was not moved");
        let ledger = std::fs::read_to_string(author.drafts_root().join("ledger.toml"))?;
        assert!(
            !ledger.contains("promoted"),
            "the rolled-back ledger still names a promotion: {ledger}"
        );
        let record = author
            .record("build-triage")?
            .ok_or("the scaffold record must still be there")?;
        assert_eq!(record.state(), DraftState::Draft);
        assert_eq!(record.path(), None);

        // With the catalog writable again, the same draft promotes.
        author.promote("build-triage")?;
        assert_eq!(
            author.record("build-triage")?.map(|record| record.state()),
            Some(DraftState::Promoted)
        );
        Ok(())
    }

    #[test]
    fn author_reject_records_the_reason_and_blocks_promotion() -> TestResult {
        let directory = temp_dir("author-reject");
        let author = author(&directory);
        let draft = author.scaffold("build-triage", DESCRIPTION)?;

        let rejection = author.reject("build-triage", "the trap is not named yet")?;
        assert_eq!(rejection.reason(), "the trap is not named yet");
        let record = author
            .record("build-triage")?
            .ok_or("the rejection must be recorded")?;
        assert_eq!(record.state(), DraftState::Rejected);
        assert_eq!(record.reason(), Some("the trap is not named yet"));

        let layers = Layers::new().with_workspace(author.skills_root());
        let catalog = Catalog::load(&layers)?;
        assert!(catalog.show("build-triage").is_none());

        let Err(empty) = author.reject("build-triage", "   ") else {
            return Err("an empty reason must be refused".into());
        };
        assert!(matches!(&empty, AuthorError::EmptyReason), "{empty}");

        let Err(error) = author.promote("build-triage") else {
            return Err("a rejected draft must not promote".into());
        };
        assert!(matches!(&error, AuthorError::Rejected { .. }), "{error}");
        assert!(
            error.to_string().contains("the trap is not named yet"),
            "{error}"
        );

        // A new draft is what a later promote needs; it replaces the rejected
        // one and starts from the draft state again.
        let fresh = author.scaffold("build-triage", DESCRIPTION)?;
        assert_eq!(
            author.record("build-triage")?.map(|record| record.state()),
            Some(DraftState::Draft)
        );
        author.promote("build-triage")?;
        assert!(!fresh.manifest().exists(), "the fresh draft was moved");
        assert!(
            author
                .skills_root()
                .join("build-triage")
                .join(MANIFEST)
                .is_file()
        );
        assert!(!draft.directory().is_dir());
        Ok(())
    }

    #[test]
    fn author_a_promote_is_visible_only_to_the_next_catalog_load() -> TestResult {
        let directory = temp_dir("author-next-load");
        let author = author(&directory);
        let layers = Layers::new().with_workspace(author.skills_root());
        let before = Catalog::load(&layers)?;

        let draft = author.scaffold("build-triage", DESCRIPTION)?;
        assert!(
            !draft.directory().starts_with(author.skills_root()),
            "a draft lives beside the catalog, not in it"
        );
        let loaded_before_promote = Catalog::load(&layers)?;
        assert!(loaded_before_promote.show("build-triage").is_none());

        author.promote("build-triage")?;

        // A catalog loaded before the promote is a snapshot: nothing is
        // installed into a running session.
        assert!(loaded_before_promote.show("build-triage").is_none());
        assert!(before.show("build-triage").is_none());

        // The next load is the next kernel start.
        let after = Catalog::load(&layers)?;
        assert!(after.show("build-triage").is_some());
        Ok(())
    }

    /// A report with one observation of the given kind.
    fn observed(kind: &str) -> SessionReport {
        let mut report = SessionReport::new("sess_0000000000000000000000000a");
        report.requests = 4;
        match kind {
            "overused" => report.commands.push(CommandUse {
                name: String::from("repl"),
                calls: 7,
            }),
            "failure" => {
                for seq in 1..=3 {
                    report.failures.push(RecordedFailure {
                        command: String::from("cell_statement"),
                        code: String::from("sandbox.denied"),
                        seq,
                    });
                }
            }
            "context" => report.sections.push(SectionShare {
                section: String::from("skills"),
                used: 900,
                share: 1000,
                requests: 4,
            }),
            _ => report.verdicts.push(ReportedVerdict {
                label: String::from("the gate is green"),
                claim: true,
                check: false,
                evidence: String::from("exit:1"),
            }),
        }
        report
    }

    /// The registry that declares `repl` and `ai.proc.bash` equivalent.
    fn equivalent() -> FinishRegistry {
        FinishRegistry::new(
            vec![String::from("repl"), String::from("ai.proc.bash")],
            vec![Equivalence {
                command: String::from("repl"),
                alternative: String::from("ai.proc.bash"),
            }],
        )
    }

    /// A draft input a model might answer with.
    fn draft(kind: &str, name: &str, target: &str) -> DraftInput {
        DraftInput {
            kind: kind.to_owned(),
            name: name.to_owned(),
            target: target.to_owned(),
            summary: String::from("Use when the report names a repeated failure."),
            rationale: String::from("the report names the datum"),
            body: String::from("the proposed text"),
        }
    }

    /// A fixture root with one pinned prompt for a prompt-revision target.
    fn prompt_root(name: &str) -> TempDir {
        let directory = temp_dir(name);
        let prompts = directory.join("prompts");
        assert!(fs::create_dir_all(&prompts).is_ok());
        assert!(
            fs::write(
                prompts.join("reviewer.md"),
                "<!-- replen-prompt role=reviewer version=3 -->\n\nreview the frozen commit.\n"
            )
            .is_ok()
        );
        directory
    }

    #[test]
    fn author_finish_report_round_trips_through_toml() -> TestResult {
        let mut report = observed("context");
        report.failures.push(RecordedFailure {
            command: String::from("cell_statement"),
            code: String::from("kernel.timeout"),
            seq: 9,
        });
        report.preference = Some(PairwisePreference {
            left: String::from("grep then read"),
            right: String::from("one ai.fs search"),
            chosen: String::from("grep then read"),
        });
        report.verdicts.push(ReportedVerdict {
            label: String::from("the gate is green"),
            claim: true,
            check: false,
            evidence: String::from("exit:1"),
        });
        let text = report.to_toml()?;
        assert!(text.contains("[[disagreement]]"), "{text}");
        assert_eq!(SessionReport::from_toml(&text)?, report);
        Ok(())
    }

    #[test]
    fn author_finish_registry_round_trips_through_toml() -> TestResult {
        let registry = equivalent();
        assert_eq!(FinishRegistry::from_toml(&registry.to_toml())?, registry);
        // A document with no declaration is an empty registry, not an error.
        assert_eq!(FinishRegistry::from_toml("")?, FinishRegistry::default());
        Ok(())
    }

    #[test]
    fn author_finish_draft_round_trips_through_toml() -> TestResult {
        let draft = draft("prompt", "narrower-reviewer", "prompts/reviewer.md");
        assert_eq!(DraftInput::from_toml(&draft.to_toml()?)?, draft);
        Ok(())
    }

    #[test]
    fn author_observe_derives_each_of_the_four_kinds() -> TestResult {
        let registry = equivalent();
        for (kind, expected) in [
            ("overused", "overused"),
            ("failure", "repeated_failure"),
            ("context", "context_section"),
            ("disagreement", "disagreement"),
        ] {
            let observations = observe(&observed(kind), &registry);
            assert!(
                observations
                    .iter()
                    .any(|observation| observation.name() == expected),
                "{kind}: {observations:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn author_observe_invents_no_equivalence_without_a_declaration() {
        let report = observed("overused");
        // The registry lists both capabilities but declares no equivalence: an
        // equivalence table in the engine would still report the overuse here.
        let registry = FinishRegistry::new(
            vec![String::from("repl"), String::from("ai.proc.bash")],
            Vec::new(),
        );
        assert_eq!(observe(&report, &registry), Vec::new());
        let prompt = render_finish_prompt(&report, &registry, &[]);
        assert!(prompt.contains("repl 7"), "{prompt}");
        assert!(!prompt.contains("answers the same question"), "{prompt}");
        assert!(
            prompt.contains("declares no capability equivalence"),
            "{prompt}"
        );
    }

    #[test]
    fn author_observe_reports_overuse_only_for_the_declared_alternative() {
        let registry = equivalent();
        assert_eq!(
            observe(&observed("overused"), &registry),
            vec![Observation::Overused {
                command: String::from("repl"),
                calls: 7,
                alternative: String::from("ai.proc.bash"),
            }]
        );
        // An alternative the registry does not list is not an equivalence.
        let unlisted = FinishRegistry::new(
            vec![String::from("repl")],
            vec![Equivalence {
                command: String::from("repl"),
                alternative: String::from("ai.proc.bash"),
            }],
        );
        assert_eq!(observe(&observed("overused"), &unlisted), Vec::new());
        // The alternative was itself used, so the registry's equivalence does
        // not say the session ignored it.
        let mut both = observed("overused");
        both.commands.push(CommandUse {
            name: String::from("ai.proc.bash"),
            calls: 2,
        });
        assert_eq!(observe(&both, &registry), Vec::new());
    }

    #[test]
    fn author_finish_refuses_a_proposal_with_no_observation() -> TestResult {
        let directory = temp_dir("author-finish-no-observation");
        let author = author(&directory);
        let clean = SessionReport::new("sess_0000000000000000000000000a");
        let error = match finish(
            &author,
            &clean,
            &FinishRegistry::default(),
            Some(&draft(
                "workflow",
                "tidy",
                &format!("{WORKSPACE_MARKER}/workflows/tidy.toml"),
            )),
        ) {
            Ok(outcome) => panic!("a clean session must refuse a proposal: {outcome:?}"),
            Err(error) => error,
        };
        assert!(matches!(error, AuthorError::NoObservation), "{error:?}");
        assert!(
            !author.drafts_root().join(PROPOSALS_DIR).exists(),
            "the refusal must come before a draft directory exists"
        );
        // Without a draft the same clean report is a report and no diff.
        let outcome = finish(&author, &clean, &FinishRegistry::default(), None)?;
        assert!(outcome.proposal.is_none());
        assert_eq!(outcome.observations, Vec::new());
        Ok(())
    }

    #[test]
    fn author_finish_refuses_an_unknown_proposal_kind_by_name() -> TestResult {
        let directory = temp_dir("author-finish-unknown-kind");
        let author = author(&directory);
        let error = match finish(
            &author,
            &observed("disagreement"),
            &FinishRegistry::default(),
            Some(&draft("gate", "edit-the-gate", "scripts/gates/offline.sh")),
        ) {
            Ok(outcome) => panic!("an unknown kind must be refused: {outcome:?}"),
            Err(error) => error,
        };
        match error {
            AuthorError::UnknownProposalKind { kind } => assert_eq!(kind, "gate"),
            other => panic!("the refusal must name the kind: {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn author_finish_writes_each_kind_into_the_drafts_area() -> TestResult {
        let directory = prompt_root("author-finish-three-kinds");
        let author = author(&directory);
        let workflow_target = format!("{WORKSPACE_MARKER}/workflows/tidy.toml");
        for (kind, name, target) in [
            ("skill", "build-triage", "build-triage"),
            ("prompt", "narrower-reviewer", "prompts/reviewer.md"),
            ("workflow", "tidy", workflow_target.as_str()),
        ] {
            let outcome = finish(
                &author,
                &observed("disagreement"),
                &FinishRegistry::default(),
                Some(&draft(kind, name, target)),
            )?;
            let proposal = outcome
                .proposal
                .ok_or_else(|| format!("the {kind} proposal must be written"))?;
            if kind == "skill" {
                // A skill proposal is the draft the authoring verbs resolve.
                assert_eq!(proposal.directory(), author.drafts_root().join(name));
            } else {
                assert!(
                    proposal
                        .manifest()
                        .starts_with(author.drafts_root().join(PROPOSALS_DIR).join(kind))
                );
            }
            assert!(proposal.manifest().is_file());
            assert!(proposal.body_path().is_file());
        }
        Ok(())
    }

    #[test]
    fn author_finish_refuses_a_prompt_target_outside_the_five() -> TestResult {
        let directory = temp_dir("author-finish-prompt-whitelist");
        let prompts = directory.join("prompts");
        assert!(fs::create_dir_all(&prompts).is_ok());
        assert!(
            fs::write(
                prompts.join("anything.md"),
                "<!-- replen-prompt role=anything version=1 -->\n\nnot a role prompt.\n"
            )
            .is_ok()
        );
        let author = author(&directory);
        let error = match finish(
            &author,
            &observed("disagreement"),
            &FinishRegistry::default(),
            Some(&draft("prompt", "narrower", "prompts/anything.md")),
        ) {
            Ok(outcome) => panic!("a non-role prompt must be refused: {outcome:?}"),
            Err(error) => error,
        };
        assert!(
            matches!(
                error,
                AuthorError::ProposalTarget {
                    kind: _,
                    target: _,
                    reason: _
                }
            ),
            "{error:?}"
        );
        Ok(())
    }

    #[test]
    fn author_finish_refuses_an_unsafe_workflow_target() -> TestResult {
        let directory = temp_dir("author-finish-workflow-targets");
        let author = author(&directory);
        for target in [
            String::from("../x"),
            String::from("/abs"),
            String::from(".git/x"),
            format!("{WORKSPACE_MARKER}/sessions/x"),
        ] {
            let error = match finish(
                &author,
                &observed("disagreement"),
                &FinishRegistry::default(),
                Some(&draft("workflow", "tidy", &target)),
            ) {
                Ok(outcome) => panic!("`{target}` must be refused: {outcome:?}"),
                Err(error) => error,
            };
            assert!(
                matches!(
                    error,
                    AuthorError::ProposalTarget {
                        kind: _,
                        target: _,
                        reason: _
                    }
                ),
                "`{target}`: {error:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn author_finish_refuses_an_oversized_body() -> TestResult {
        let directory = temp_dir("author-finish-oversized");
        let author = author(&directory);
        let mut input = draft(
            "workflow",
            "tidy",
            &format!("{WORKSPACE_MARKER}/workflows/tidy.toml"),
        );
        input.body = "x".repeat(MAX_PROPOSAL_BYTES.saturating_add(1));
        let error = match finish(
            &author,
            &observed("disagreement"),
            &FinishRegistry::default(),
            Some(&input),
        ) {
            Ok(outcome) => panic!("an oversized body must be refused: {outcome:?}"),
            Err(error) => error,
        };
        assert!(
            matches!(error, AuthorError::ProposalTooLarge { .. }),
            "{error:?}"
        );
        Ok(())
    }

    #[test]
    fn author_observe_truncates_at_the_bound() {
        let mut report = SessionReport::new("sess_0000000000000000000000000a");
        report.requests = 1;
        for index in 0..70 {
            report.verdicts.push(ReportedVerdict {
                label: format!("verdict-{index}"),
                claim: true,
                check: false,
                evidence: String::from("exit:1"),
            });
        }
        let observations = observe(&report, &FinishRegistry::default());
        assert_eq!(observations.len(), MAX_OBSERVATIONS);
        // The bound keeps the first observations in log order.
        assert!(observations[0].render().contains("verdict-0"));
    }

    #[test]
    fn author_finish_skill_proposal_is_a_draft_the_verbs_find() -> TestResult {
        let directory = temp_dir("author-finish-skill-draft");
        let author = author(&directory);
        let outcome = finish(
            &author,
            &observed("disagreement"),
            &FinishRegistry::default(),
            Some(&draft("skill", "build-triage", "build-triage")),
        )?;
        let proposal = outcome
            .proposal
            .ok_or("the skill proposal must be written")?;
        assert_eq!(
            proposal.directory(),
            author.drafts_root().join("build-triage")
        );
        // The ledger resolves the written proposal as the draft every
        // authoring verb uses, and `reject` records it.
        let draft = author.draft("build-triage")?;
        assert_eq!(draft.directory(), proposal.directory());
        let rejection = author.reject("build-triage", "the evaluation refused it")?;
        assert_eq!(rejection.directory(), proposal.directory());
        Ok(())
    }

    #[test]
    fn author_finish_rejects_a_skill_body_the_parser_refuses() -> TestResult {
        let directory = temp_dir("author-finish-refused-instructions");
        let author = author(&directory);
        let mut input = draft("skill", "build-triage", "build-triage");
        // `INSTRUCTION_LINE_BOUND` is 500 and the parser refuses at or over
        // it. Five hundred one-word lines stay far under `MAX_PROPOSAL_BYTES`,
        // so the only refusal in play is the parser's.
        input.body = "line\n".repeat(500);
        let error = match finish(
            &author,
            &observed("disagreement"),
            &FinishRegistry::default(),
            Some(&input),
        ) {
            Ok(outcome) => panic!("instructions at the bound must be refused: {outcome:?}"),
            Err(error) => error,
        };
        assert!(matches!(error, AuthorError::Manifest { .. }), "{error:?}");
        // The refusal is recorded: a draft left in `Draft` looks promotable,
        // and `promote` would run over instructions the parser refused.
        let record = author
            .record("build-triage")?
            .ok_or("the scaffolded draft must have a ledger record")?;
        assert_eq!(record.state(), DraftState::Rejected);
        assert_eq!(
            record.reason(),
            Some("the proposal's instructions were refused by the manifest parser")
        );
        assert!(
            matches!(
                author.promote("build-triage"),
                Err(AuthorError::Rejected { .. })
            ),
            "a refused body must leave the draft unpromotable"
        );
        Ok(())
    }
    #[test]
    fn author_finish_records_the_prompt_version_and_before_digest() -> TestResult {
        let directory = prompt_root("author-finish-prompt-version");
        let author = author(&directory);
        let before = fs::read(directory.join("prompts/reviewer.md"))?;
        let outcome = finish(
            &author,
            &observed("disagreement"),
            &FinishRegistry::default(),
            Some(&draft("prompt", "narrower-reviewer", "prompts/reviewer.md")),
        )?;
        let proposal = outcome
            .proposal
            .ok_or("the prompt proposal must be written")?;
        assert_eq!(proposal.before_version(), Some(3));
        assert_eq!(
            proposal.before(),
            format!("blake3:{}", blake3::hash(&before).to_hex())
        );
        // The draft records the version the promotion step must bump.
        let manifest = fs::read_to_string(proposal.manifest())?;
        assert!(manifest.contains("before_version = 3"), "{manifest}");
        assert!(manifest.contains(r#"state = "draft""#), "{manifest}");
        Ok(())
    }

    #[test]
    fn author_finish_never_promotes_the_proposal() -> TestResult {
        let directory = prompt_root("author-finish-never-promotes");
        let author = author(&directory);
        let before = fs::read(directory.join("prompts/reviewer.md"))?;
        let outcome = finish(
            &author,
            &observed("disagreement"),
            &FinishRegistry::default(),
            Some(&draft("prompt", "narrower-reviewer", "prompts/reviewer.md")),
        )?;
        assert!(outcome.proposal.is_some());
        // `/finish` wrote a draft; it did not edit the prompt, install a
        // skill, or move anything into the catalog.
        assert_eq!(fs::read(directory.join("prompts/reviewer.md"))?, before);
        assert!(!author.skills_root().exists());
        assert!(!author.drafts_root().join("narrower-reviewer").exists());
        Ok(())
    }

    #[test]
    fn author_finish_refuses_a_second_proposal_of_the_same_name() -> TestResult {
        let directory = temp_dir("author-finish-second-proposal");
        let author = author(&directory);
        let input = draft(
            "workflow",
            "tidy",
            &format!("{WORKSPACE_MARKER}/workflows/tidy.toml"),
        );
        finish(
            &author,
            &observed("disagreement"),
            &FinishRegistry::default(),
            Some(&input),
        )?;
        let error = match finish(
            &author,
            &observed("disagreement"),
            &FinishRegistry::default(),
            Some(&input),
        ) {
            Ok(outcome) => panic!("a second proposal must not replace the first: {outcome:?}"),
            Err(error) => error,
        };
        assert!(
            matches!(error, AuthorError::ProposalExists { .. }),
            "{error:?}"
        );
        Ok(())
    }

    #[test]
    fn author_finish_prompt_names_a_derived_observation_and_its_datum() -> TestResult {
        let registry = equivalent();
        let report = observed("failure");
        let observations = observe(&report, &registry);
        let prompt = render_finish_prompt(&report, &registry, &observations);
        assert!(prompt.contains("failed 3 times"), "{prompt}");
        assert!(prompt.contains("sandbox.denied"), "{prompt}");
        assert!(!prompt.contains("{{REPORT}}"), "{prompt}");
        assert!(!prompt.contains("{{OBSERVATIONS}}"), "{prompt}");
        assert!(!prompt.contains("{{PREFERENCE}}"), "{prompt}");
        Ok(())
    }
}
