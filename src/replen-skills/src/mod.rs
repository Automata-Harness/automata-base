//! The `SKILL.toml` catalog: discovery, parsing and validation.
//!
//! A skill is one directory with one file in it:
//!
//! ```text
//! <marker>/skills/<skill-name>/
//!   SKILL.toml          the whole declaration
//!   <module>.py         the Python the skill ships, if it ships any
//! ```
//!
//! `SKILL.toml` is the only skill format (ADR-0004). Nothing in this crate
//! reads a `SKILL.md`: there is no fallback path that looks for Markdown, no
//! second extension, and no file that is opened because it was next to the
//! manifest. The Markdown view an MCP client sees over SEP-2640 is *rendered*
//! from the parsed declaration ([`mcp_skills`]) and never stored, which is what
//! makes one typed source possible.
//!
//! ```no_run
//! use replen_base::replen_skills::{Catalog, Layers};
//!
//! let layers = Layers::for_workspace(std::path::Path::new("."));
//! let catalog = Catalog::load(&layers)?;
//! for skill in catalog.list() {
//!     println!("{}", skill.catalog_line());
//! }
//! # Ok::<(), replen_base::replen_skills::SkillError>(())
//! ```
//!
//! # The three layers
//!
//! Highest precedence first: the project's `skills` under the marker, the workspace's
//! `skills` under the marker, and the global `~/.config/replen/skills`. The first two are the
//! same relative path under two roots, which is why [`Layers`] takes the skills
//! directory of each rather than a single root.
//!
//! A name declared in two layers is a conflict unless the higher declaration
//! sets `override = true`. Nothing else resolves it: a workspace that silently
//! lost its version of a skill to the global one would be a workspace whose
//! instructions changed under it, and "the higher layer wins" would be a rule
//! an operator has to remember rather than a fact the file states.
//!
//! # What a declaration must satisfy
//!
//! The rules are in [`manifest`], one paragraph each, and every one of them is
//! a refusal rather than a warning. The short list: a name that is a slug and
//! matches its directory, a version, a one-sentence description, non-empty
//! instructions under [`INSTRUCTION_LINE_BOUND`] lines, tool entries that
//! resolve to a module inside the skill directory, permissions drawn from a
//! closed set of capabilities, MCP servers the declared permissions cover, and
//! dependencies that the catalog actually installs.
//!
//! # What a malformed skill does
//!
//! It is not installed, and it does not take the catalog with it. Every
//! refusal names the file and the key, is kept in [`Catalog::rejected`], and is
//! what `doctor` prints. A conflict between two layers is the exception: it
//! refuses the catalog, because neither file decides which one is installed.
//!
//! # Permissions are a declaration, not a grant
//!
//! `[permissions]` says what a skill needs. What it *gets* is the intersection
//! of that declaration with the calling agent's profile (ADR-0003, rule 1), so
//! a skill that declares `write:/` is a skill that gets nothing extra - and one
//! that declares a capability nobody has heard of is refused here rather than
//! silently granted nothing.
//!
//! # A declared server is a declaration too
//!
//! [`mcp`] reads `[[mcp]]`: the server, its transport, the environment it may
//! see **by name**, the broker key its credential is resolved from, and the
//! tools the skill intends. It is the same rule one level down: the tools a
//! skill gets are `declared ∩ listed ∩ profile`, and the environment is a list
//! of names rather than values, so a declaration is never a place a secret is
//! stored. A server that does not start is recorded in [`Degradations`] against
//! the one skill that declared it; the `doctor` line and the skill notice that
//! read that record belong to a child item, because `replen-cli` and `replen-tui` are
//! not this crate.
//!
//! # A candidate is not a skill
//!
//! [`session`] is the other half of this crate and it installs nothing. It
//! reads a session's event log, records what the session defined, and scores
//! those definitions so that distillation (S5.10) has something to distil. A
//! [`session::Candidate`] is a proposal with its provenance and its counts; it
//! is not a [`Skill`], it does not validate, and there is no function here that
//! turns one into the other. The only way into a [`Catalog`] is a `SKILL.toml`
//! that [`manifest::parse`] accepts, which is what makes "the model proposed
//! it" and "the harness installed it" two different facts.
//!
//! First activation of a learned skill is a human decision (SPEC.md section 4,
//! rung 5), so the highest rung this module reaches is a recommendation.
//!
//! # A captured example is evidence, not a file
//!
//! [`golden`] is the third half: a tool call a session captured is redacted - a
//! credential by the one filter, a user path by the module that owns paths -
//! and rendered as a test that replays the call and compares the shape of the
//! result. With no example the suite is [`golden::Provenance::Synthetic`] and
//! says so, in every result and in the manifest the authoring surface reports.

#![deny(missing_docs)]

pub mod activate;
pub mod author;
pub mod catalog;
pub mod cleanroom;
pub mod coverage;
pub mod distill;
pub mod distill_synthesis;
pub mod error;
pub mod golden;
pub mod graph;
pub mod lifecycle;
pub mod manifest;
pub mod mcp;
pub mod mcp_skills;
pub mod overlay;
pub mod python;
pub mod schema;
pub mod session;
mod session_score;
mod session_source;
pub mod trust;
pub mod worker;

pub use activate::{
    ACTIVATE_VERB, ASSETS_DIR, ActivationError, Activations, CatalogView, LevelOne, REFERENCES_DIR,
    Resource, ResourceError, ResourceKind, Task, Trigger, TriggerMatch, resources,
};
pub use author::{
    Attestation, Author, AuthorError, Draft, DraftState, Finding, Promotion, Record, Rejection,
    Report, Rule, drafts_dir,
};
pub use catalog::{Catalog, Layers, global_skills_dir, global_skills_dir_in, skills_dir};
pub use cleanroom::{
    CleanRoomError, Linter, RoomReport, RoomResult, RoomSpec, TestOutcome, TestRefusal, TestStatus,
    run, run_with,
};
pub use coverage::{
    ClassRow, ClassRule, ClassRules, Coverage, CoverageError, CoverageTarget, Evidence, FORMAT,
    GAP_LIMIT, GENERATOR, JSON, MARKDOWN, MIN_SESSIONS, Orphan, Row, SkillVerdict, Status, TRACES,
    TRACES_FORMAT, Trace, Traces, VerdictReason,
};
pub use distill::{
    Assessment, CandidateNode, DistillError, DistillPolicy, DistillReport, DistillWeights,
    MinerContext, Rejected, RejectionCode, RejectionRecord, Rejections, SKILL_CANDIDATE,
    SessionNotice, Signal, TestState, assess, magic_literals, mine,
};
pub use distill_synthesis::{
    CapturedExample, DraftPackage, Fixture, Generalization, Synthesis, SynthesisError,
    SynthesisOutcome, SynthesisVerdict, Verdict as CleanRoomVerdict, run_clean_room, synthesize,
    test_state, tested,
};
pub use error::{CODE, DEPENDENCIES_KEY, SkillError};
pub use golden::{
    Example, Golden, GoldenError, HOME, Labelled, Manifest as TestManifest, Provenance, Suite,
    SuiteTest,
};
pub use graph::{Edge, EdgeKind, Node, NodeId, NodeKind, SkillGraph};
pub use lifecycle::{
    Approval, Cause, Deprecation, Export, History, JOURNAL, JOURNAL_FORMAT, Lifecycle,
    LifecycleError, MILLIS_PER_DAY, PromotionPolicy, PromotionRequest, Stage, TRUST_DIR, Target,
    Transition, Untrusted, UnusedFor, Verdict, lifecycle_dir,
};
pub use manifest::{MANIFEST, parse};
pub use mcp::{
    Capability, Declaration, Degradation, Degradations, NoOpinion, Reach, Refusal, ToolGrant,
    ToolProfile, is_broker_key,
};
pub use mcp_skills::{
    Adapter, Capabilities, Content, Document, Listing, SKILL_FILE, SKILL_URI, SepError, SkillFile,
};
pub use overlay::{
    BoundSkill, BoundTool, Fingerprint, Notice, NoticeKind, OverlayError, OverlaySpec, Overlays,
    PinnedOverlays, PreparedOverlays, Restore, State, Trust, default_pin_root,
};
pub use python::{NamespaceError, RUNTIME_NAMESPACES, ReservedNamespaces, ToolName, ToolNameError};
pub use schema::{
    Access, Activation, CassetteProof, DESCRIPTION_MAX_CHARS, Entry, Grant, INSTRUCTION_LINE_BOUND,
    Layer, NAME_MAX_CHARS, NetworkAccess, Permissions, Python, PythonPurity, Skill, SkillName,
    SkillNameError, SubprocessAccess, Tool, Transport, UiGrant, Visibility, is_dotted_identifier,
    is_identifier,
};
pub use session::{
    Callable, Candidate, Cell, Cost, Definitions, Effect, Facts, Judgement, Outcome, Policy,
    Reason, Recommendation, Repeat, Risk, Subject, Weights,
};
pub use trust::{CleanRoom, MATERIAL_FORMAT, PermissionManifest, Signature, TrustMaterial};
pub use worker::{
    BlockedImport, EffectivePermissions, HostPermission, Narrowing, Permission, PermissionError,
    PermissionSet, Purity, PurityError, classify,
};
