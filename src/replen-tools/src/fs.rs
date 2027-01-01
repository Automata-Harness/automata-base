//! `ai.fs`: the filesystem a cell may reach, and the rules that keep it inside.
//!
//! A cell that can call `ai.fs.read` can reach the filesystem, so this module
//! is where two of the harness's boundaries stop being prose.
//!
//! # Containment, and the third answer
//!
//! Every capability goes through [`Workspace::authorize`], and that function
//! does two things in one order that matters: it resolves the path the caller
//! named, and only then does it ask the broker. The resolution is
//! [`crate::replen_permissions::PathResource::normalize`] - the crate's own, not a second
//! copy - which follows every symlink including a dangling one and refuses a
//! path that lands outside the root.
//!
//! [`Workspace::containment`] classifies that resolution into three answers,
//! the same three [`crate::replen_permissions::Containment`] uses for a pair of rules:
//!
//! | Answer | Here | What a capability does |
//! |---|---|---|
//! | [`Containment::Yes`] | the path resolved, and it is the root or under it | acts, on the resolved path |
//! | [`Containment::No`] | the path resolved somewhere else, and the name it measured is the witness | refuses with `path.outside_workspace` |
//! | [`Containment::Unknown`] | the path did not resolve at all - a symlink cycle, an unreadable link, an empty or NUL-bearing name | refuses with `path.invalid` |
//!
//! `Unknown` is a refusal here, and it is worth saying why it is not a tie the
//! way it is in rule resolution. There, `Unknown` costs precision: a rule that
//! cannot be ordered falls to the meet, so the pair is decided *more strictly*
//! than either rule alone would have. Here the value is not ordering two rules,
//! it is deciding whether one path may be touched, and the only answer that
//! permits the syscall is a proof. An unresolved path is exactly the case a
//! lexical prefix check gets wrong - `evil -> /outside/newfile` reads as
//! `workspace/evil` by spelling and is `/outside/newfile` by behaviour - so
//! "could not prove it is inside" is treated as "outside". The two rules are
//! the same rule seen from both sides: a claim that grants power needs a proof,
//! and `Unknown` grants none.
//!
//! Resolution follows every symlink, so a link's target is decided by the rule
//! its target's name matches. A **hardlink** is not a link the resolver
//! follows: it is a second directory entry for one inode, and
//! `public/hard.txt` resolves to `public/hard.txt` while its bytes are
//! `secret.txt`'s. Every `fs.read`, `fs.write` and `fs.edit` therefore also
//! calls [`crate::replen_permissions::PathResource::require_single_name`] after the rule
//! allowed the name, and a regular file with another name is refused with
//! `path.invalid`, the path and the link count. A write and an edit are refused
//! because both rewrite the shared inode in place; the refusal comes before the
//! bytes are opened, so an edit's diff cannot quote them either. `fs.stat` and
//! `search` ask `fs.read` for the path they are about to read, so they inherit
//! the check; `fs.remove` acts on a name and is not a read or a write, so it
//! can still unlink the extra name and leave the denied file alone.
//!
//! # Nothing here returns a whole file
//!
//! [`read`](Workspace::read) is bounded by
//! [`TAIL_CAP_BYTES`], the same cap
//! `crate::replen_kernel::artifact` reads a digest tail with, and refuses a `limit` above
//! it rather than clamping: a caller that asked for a megabyte should be told
//! the cap, not handed four kilobytes and left to notice. A large file comes
//! back as a slice, its whole length, and `truncated: true`, so "there is more"
//! is a number the caller pages with. Every list-shaped result is bounded the
//! same way, by [`RESULT_BUDGET_CHARS`] rather than by a count alone, because
//! the frame cap is measured in characters.
//!
//! [`edit`](Workspace::edit) reads the whole file, and that is not the thing
//! this rule forbids: it does not *return* it. The file it will edit is capped
//! at [`MAX_EDIT_BYTES`] so the read is bounded too, and what comes back is the
//! diff.
//!
//! # A skill's level-3 resources
//!
//! A skill discloses the files under its `references/` and `assets/`
//! directories at level 3, and the prompt names each one as
//! `skill:<name>/references/guide.md` or `skill:<name>/assets/template.txt`.
//! [`Workspace::with_skill_root`] registers an installed skill's directory;
//! [`read`](Workspace::read), [`list`](Workspace::list) and
//! [`stat`](Workspace::stat) resolve a `skill:` spec against that root, never
//! against the workspace root, so a globally installed skill - which lies
//! outside the workspace - is readable without widening the workspace. Only the
//! two directories are reachable, and only for a read: every mutating action
//! refuses a `skill:` spec, and a path that resolves outside `references/` or
//! `assets/` is `path.invalid`. The broker is asked for the same `fs.read` (or
//! `fs.list`) with the path relative to the skill directory, so a policy denial
//! still refuses the call and a skill's declared permissions are not a grant.
//! This is the only read path: activation names the paths and never copies a
//! byte.
//!
//! # Why every capability here is `Nondeterministic`
//!
//! [`Determinism`] asks one question: does a second call with the same
//! arguments return the same result? For a filesystem call the answer is "only
//! if the tree did not change", and the arguments do not name the tree.
//! `CapabilityRegistry` memoizes a deterministic capability by its arguments
//! forever, so declaring `fs.read` deterministic would make the sequence
//! *read, edit, read* return the bytes from before the edit - the model would
//! verify its own edit against stale data, which is the worst possible place to
//! be wrong. Every capability in this module therefore declares
//! `Nondeterministic`, and a test drives that consequence through a real
//! [`Bridge`]: read, edit, read, and the second read sees the new bytes.
//!
//! What *is* deterministic is the part a function can own: the order of a
//! result set over a fixed tree. [`list`](Workspace::list) sorts by name and
//! `search` sorts by path, line and column, so the same query over the same
//! tree returns the same sequence twice. That is asserted by running it twice.
//!
//! # Line endings
//!
//! [`write`](Workspace::write) writes the text it is given, byte for byte.
//! [`edit`](Workspace::edit) and [`multi_edit`](Workspace::multi_edit) detect
//! the file's line ending first and translate the caller's `\n` in `find` and
//! `replace` into it, so an edit of a CRLF file leaves every other terminator
//! CRLF. A test writes a CRLF fixture, edits it with LF arguments, and asserts
//! the bytes on disk are still CRLF.
//!
//! # What this is not
//!
//! It is not a containment boundary on its own. The check is a decision at one
//! instant, on the path as it resolves then; landlock is what holds at write
//! time, and `docs/permissions.md` says so in its last section. This module's
//! job is to be the layer that asks, and to refuse when it cannot prove.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use crate::replen_bridge::{
    Bridge, CapabilitySchema, DeclareError, ErrorClass, ErrorCode, ErrorEnvelope, NativeHandler,
    SchemaError, ValueKind,
};
use crate::replen_kernel::artifact::TAIL_CAP_BYTES;
use crate::replen_kernel::capability::{CallContext, Determinism};
use crate::replen_permissions::{
    Action, Broker, Decision, PathResource, PermissionError, Policy, Request, Resource,
};
use serde_json::{Value, json};

use crate::replen_tools::fmt::{FORMATTERS, Formatter};
use crate::replen_tools::format::WRITE_FORMAT_TIMEOUT_MS;
use crate::replen_tools::proc::JobCancels;

/// The most characters one capability result may occupy once encoded.
///
/// `crate::replen_kernel::protocol::RESULT_INLINE_CAP_CHARS` is the frame's own cap and
/// `Bridge::call` refuses a value past it. This is half of it: a result that
/// fills the frame leaves nothing for the envelope around it, and a refusal the
/// model can read is worth more than the last few matches. Every list-shaped
/// result stops here and says `truncated: true`.
pub const RESULT_BUDGET_CHARS: usize = 8_192;

/// The largest file [`Workspace::edit`] will open.
///
/// Eight MiB is above every hand-written source file and below the generated
/// artefacts whose edit would be a rewrite. A bigger file is refused by name
/// rather than loaded, because the read that an edit needs is the one place
/// this module touches a whole file.
pub const MAX_EDIT_BYTES: u64 = 8 * 1024 * 1024;

/// How many lines of a diff one edit reports, before it clips.
pub const DIFF_LINES: usize = 40;

/// How many characters of one matched line a search result carries.
pub const LINE_CLIP_CHARS: usize = 200;

/// The prefix that names one of a skill's level-3 resources.
///
/// `skill:<name>/references/guide.md` is resolved against the installed skill
/// `<name>`'s own directory, not the workspace root, so a global skill outside
/// the workspace is readable. Only the `references/` and `assets/` subtrees
/// are reachable, and only through [`Workspace::read`], [`Workspace::list`]
/// and [`Workspace::stat`]; every other action refuses the spec. See
/// [`Workspace::with_skill_root`].
pub const SKILL_SCHEME: &str = "skill:";

/// The directories a skill discloses at level 3.
const SKILL_READ_DIRS: [&str; 2] = ["references", "assets"];

/// The path a prompt names for one skill resource.
///
/// The daemon and `ai.fs` must agree on this spelling; this function is the
/// one place it is built, and [`Workspace::read`] parses the same scheme.
#[must_use]
pub fn skill_spec(name: &str, relative: &Path) -> String {
    format!(
        "{SKILL_SCHEME}{name}/{}",
        relative.to_string_lossy().replace('\\', "/")
    )
}

/// What a containment check proved about one path.
///
/// The three answers mirror [`crate::replen_permissions::Containment`], and the module
/// documentation says what each one does to a call. `Yes` carries the resolved
/// path on purpose: the value the check proved and the value the syscall uses
/// have to be the same value, or there are two resolutions and a window between
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Containment {
    /// Proven inside: the canonical path and its spelling relative to the root.
    Yes {
        /// The resolved path, which is the root or under it.
        path: PathResource,
    },
    /// Proven outside, and the path that proves it.
    ///
    /// `witness` is the path the resolver measured, which is the exhibit that
    /// the name did not land inside. For a caller's `..` it is the spec that
    /// climbs; for a name that resolves elsewhere it is the joined path the
    /// permission crate reports, and deliberately *not* where a symlink pointed:
    /// that crate does not return a link's target, and computing one here would
    /// be a second resolution of the same name - the thing this module refuses
    /// to have.
    ///
    /// `#[non_exhaustive]` for the reason [`crate::replen_permissions::Containment::No`]
    /// is: a disproof is a proof, and a dependent crate may read one but not
    /// manufacture one.
    #[non_exhaustive]
    No {
        /// The path the resolver measured.
        witness: String,
    },
    /// Neither proven: the path could not be resolved, so containment cannot be
    /// claimed and the call is refused.
    Unknown {
        /// Why it could not be resolved.
        reason: String,
    },
}

impl Containment {
    /// Whether containment is proven.
    #[must_use]
    pub const fn is_yes(&self) -> bool {
        matches!(self, Self::Yes { .. })
    }

    /// Whether the path is proven to be outside.
    #[must_use]
    pub const fn is_no(&self) -> bool {
        matches!(self, Self::No { .. })
    }

    /// The path that disproves containment, when there is one.
    #[must_use]
    pub fn witness(&self) -> Option<&str> {
        match self {
            Self::No { witness } => Some(witness),
            Self::Yes { .. } | Self::Unknown { .. } => None,
        }
    }

    /// The word a refusal uses.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Yes { .. } => "yes",
            Self::No { .. } => "no",
            Self::Unknown { .. } => "unknown",
        }
    }
}

impl std::fmt::Display for Containment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::No { witness } => write!(f, "no (witness `{witness}`)"),
            Self::Unknown { reason } => write!(f, "unknown ({reason})"),
            Self::Yes { .. } => f.write_str("yes"),
        }
    }
}

/// Why a capability refused a call.
///
/// One type for every refusal a capability in this crate produces, carrying a
/// code from the closed set `docs/errors.md` declares, one sentence, and the
/// structured detail a model branches on after the code. It becomes an
/// [`ErrorEnvelope`] at the boundary.
///
/// The code is [`ErrorCode`] and there is no `class` field: the class is
/// `code.class()`, so `retryable` - which is the class - cannot disagree with the
/// code it came from. A refusal that stored its own class was a refusal that could
/// claim to be retryable while carrying a terminal code, and that is the bug this
/// item exists to make impossible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    code: ErrorCode,
    message: String,
    details: Value,
}

impl Refusal {
    /// The policy refused the action.
    #[must_use]
    pub fn denied(action: &str, resource: &str, why: &str) -> Self {
        Self {
            code: ErrorCode::PermissionDenied,
            message: format!("{action} {resource} denied: {why}"),
            details: json!({"action": action, "resource": resource, "reason": why}),
        }
    }

    /// The decision was `ask` and no answer arrived before the timeout.
    #[must_use]
    pub fn ask_timeout(action: &str, resource: &str) -> Self {
        Self {
            code: ErrorCode::PermissionAskTimeout,
            message: format!(
                "{action} {resource} needs a human answer and none arrived before the timeout; \
                 request a grant or call something the policy allows"
            ),
            details: json!({"action": action, "resource": resource}),
        }
    }

    /// The path resolved outside the workspace root.
    #[must_use]
    pub fn outside(resource: &str, roots: &[&Path], measured: &str) -> Self {
        let allowed: Vec<String> = roots
            .iter()
            .map(|root| root.display().to_string())
            .collect();
        Self {
            code: ErrorCode::PathOutsideWorkspace,
            message: format!(
                "{resource} resolves outside the workspace root {} ({measured}); \
                 allowed roots are {}",
                roots
                    .first()
                    .map_or_else(|| "<none>".to_owned(), |root| root.display().to_string()),
                allowed.join(", ")
            ),
            details: json!({
                "resource": resource,
                "allowed_roots": allowed,
                "measured": measured,
            }),
        }
    }

    /// The path is inside a read-only harness root.
    #[must_use]
    pub fn read_only(resource: &str, path: &Path, roots: &[&Path]) -> Self {
        let writable: Vec<String> = roots
            .iter()
            .map(|root| root.display().to_string())
            .collect();
        Self {
            code: ErrorCode::PermissionDenied,
            message: format!(
                "{resource} is inside the read-only harness area {}; writable roots are {}",
                path.display(),
                writable.join(", ")
            ),
            details: json!({
                "resource": resource,
                "path": path.display().to_string(),
                "writable_roots": writable,
            }),
        }
    }

    /// The path is malformed, or could not be resolved, so it is refused.
    #[must_use]
    pub fn invalid(resource: &str, why: &str) -> Self {
        Self {
            code: ErrorCode::PathInvalid,
            message: format!("{resource} is refused: {why}"),
            details: json!({"resource": resource, "reason": why}),
        }
    }

    /// The path is a regular file that another name reaches.
    ///
    /// A hardlink is a second directory entry for one inode, and the resolved
    /// path of the name a caller used is that name. A rule therefore decides
    /// one name while the read or the write reaches bytes the other name may
    /// be denied under. The code is `path.invalid` because the request is
    /// refused as a resource, not denied by a rule: `docs/errors.md` gives that
    /// code the action "refuse the request; do not normalise it silently", and
    /// there is no rule or scope for `permission.denied` to name. The path and
    /// the link count are quoted so a caller can see what to remove.
    #[must_use]
    pub fn hardlinked(resource: &str, links: u64) -> Self {
        Self {
            code: ErrorCode::PathInvalid,
            message: format!(
                "{resource} is refused: the file has {links} names, and a hardlink is a second \
                 name for the same bytes; a rule matches one name and cannot see the others, so \
                 remove the extra link or use a single-named copy"
            ),
            details: json!({"resource": resource, "links": links}),
        }
    }

    /// Whether this refusal is the single-name rule.
    ///
    /// A containment failure and a hardlinked name both carry `path.invalid`,
    /// so a caller that counts them needs the one detail that tells them apart:
    /// the link count is present only when [`Refusal::hardlinked`] built the
    /// refusal. `search` uses this to count a hardlink as denied, because the
    /// name is inside the tree and the inode has another name; calling it an
    /// escaped path would name the wrong reason.
    #[must_use]
    pub fn is_hardlinked_name(&self) -> bool {
        self.code == ErrorCode::PathInvalid && self.details.get("links").is_some()
    }

    /// The path is not there.
    #[must_use]
    pub fn not_found(resource: &str) -> Self {
        Self {
            code: ErrorCode::PathNotFound,
            message: format!("{resource} does not exist under the workspace root"),
            details: json!({"resource": resource}),
        }
    }

    /// A `skill:` spec names no installed skill.
    ///
    /// `path.not_found` because the root that was searched is the installed
    /// catalog, and the skill is the resource the caller named. The message
    /// quotes the skill rather than the workspace, which is the difference
    /// between "this name is not installed" and "this workspace has no such
    /// file".
    #[must_use]
    pub fn unknown_skill(resource: &str, name: &str) -> Self {
        Self {
            code: ErrorCode::PathNotFound,
            message: format!("{resource} names no installed skill `{name}`"),
            details: json!({"resource": resource, "skill": name}),
        }
    }

    /// An argument the schema cannot express is wrong.
    #[must_use]
    pub fn argument(parameter: &str, why: &str) -> Self {
        Self {
            code: ErrorCode::ToolInvalidArgument,
            message: format!("`{parameter}` is refused: {why}"),
            details: json!({"parameter": parameter, "reason": why}),
        }
    }

    /// The capability ran and failed.
    #[must_use]
    pub fn failed(message: impl Into<String>, details: Value) -> Self {
        Self {
            code: ErrorCode::ToolFailed,
            message: message.into(),
            details,
        }
    }

    /// The call was cancelled, and the cancellation is the terminal state.
    ///
    /// `on_cancel` classifies on this code, so a kill path that reported
    /// `tool.failed` would be queued or ignored as an error instead of being
    /// recorded as the cancellation it was. The details name the job and, when
    /// the caller knows, why it stopped.
    #[must_use]
    pub fn cancelled(message: impl Into<String>, details: Value) -> Self {
        Self {
            code: ErrorCode::ToolCancelled,
            message: message.into(),
            details,
        }
    }

    /// The caller named a job this host does not have.
    #[must_use]
    pub fn unknown_job(job: &str) -> Self {
        Self {
            code: ErrorCode::ToolUnknown,
            message: format!("`{job}` is not a job this host is running"),
            details: json!({"job": job}),
        }
    }

    /// The call outlived the cell's deadline.
    #[must_use]
    pub fn timeout(resource: &str) -> Self {
        Self {
            code: ErrorCode::KernelTimeout,
            message: format!("the call did not finish within the cell's deadline at {resource}"),
            details: json!({"resource": resource}),
        }
    }

    /// A refusal the permission crate produced.
    ///
    /// The code comes from that crate's own table rather than a second copy of it
    /// here, and it is looked up in the closed set rather than trusted: a code
    /// that is not a row of `docs/errors.md` becomes `internal.unexpected`, which
    /// is the document's first rule and not a guess this module makes quietly.
    #[must_use]
    pub fn from_permission(error: &PermissionError) -> Self {
        let spelling = error.code();
        let code = ErrorCode::parse(spelling).unwrap_or(ErrorCode::InternalUnexpected);
        Self {
            code,
            message: error.to_string(),
            details: json!({"code": spelling}),
        }
    }

    /// A git operation the harness refuses by name.
    ///
    /// `docs/errors.md` has `git.refused` for exactly this: an operation the
    /// policy - or the refusal table, which no policy may widen - does not
    /// allow. The operation is named so a caller knows which flag to remove
    /// rather than which rule to argue with.
    #[must_use]
    pub fn git_refused(operation: &str, why: &str) -> Self {
        Self {
            code: ErrorCode::GitRefused,
            message: format!("`{operation}` is refused: {why}"),
            details: json!({"operation": operation, "reason": why}),
        }
    }

    /// The stable code from `docs/errors.md`.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        self.code
    }

    /// The class the code carries.
    #[must_use]
    pub const fn class(&self) -> ErrorClass {
        self.code.class()
    }

    /// One sentence: what failed, why, what to do next.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The structured detail.
    #[must_use]
    pub const fn details(&self) -> &Value {
        &self.details
    }

    /// The envelope the bridge carries.
    ///
    /// A capability cannot name the call it is answering: `NativeHandler`'s
    /// context carries the cell, not the call id, and the id belongs to the
    /// `call` frame the supervisor is holding. So the envelope leaves this
    /// crate with no correlation id, and `Kernel::answer` writes it from that
    /// frame before the `return` is validated. See [`declare`].
    ///
    /// There is deliberately no parameter for it. A caller-supplied id would
    /// be a second source for one fact, and the supervisor would have to
    /// distrust it anyway.
    #[must_use]
    pub fn envelope(&self) -> ErrorEnvelope {
        ErrorEnvelope::new(self.code, self.message.clone(), self.details.clone(), "")
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Refusal {}

/// How a file's lines are terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    /// `\n`.
    Lf,
    /// `\r\n`.
    Crlf,
}

impl LineEnding {
    /// The ending of `text`: CRLF when its first terminator is one.
    ///
    /// A file with no terminator at all is LF, which is the answer that leaves
    /// it alone: an edit of a one-line file must not invent a terminator.
    #[must_use]
    pub fn detect(text: &str) -> Self {
        match text.find('\n') {
            Some(index) if index > 0 && text.as_bytes()[index - 1] == b'\r' => Self::Crlf,
            _ => Self::Lf,
        }
    }

    /// `text` with every bare `\n` rewritten as this ending.
    ///
    /// The caller writes a search string in Python, where a newline is `\n`. A
    /// CRLF file stores `\r\n`, so an unadapted search would not match and an
    /// unadapted replacement would plant LF terminators in a CRLF file. This is
    /// the one conversion, and it is applied to both halves of an edit.
    #[must_use]
    pub fn adapt(self, text: &str) -> String {
        match self {
            Self::Lf => text.to_owned(),
            Self::Crlf => {
                let mut out = String::with_capacity(text.len() + text.matches('\n').count());
                let mut previous = '\0';
                for character in text.chars() {
                    if character == '\n' && previous != '\r' {
                        out.push('\r');
                    }
                    out.push(character);
                    previous = character;
                }
                out
            }
        }
    }

    /// The terminator itself.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
        }
    }
}

/// How a slice of a file is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// UTF-8, strictly: bytes that are not UTF-8 are a refusal.
    Utf8,
    /// UTF-8 with invalid sequences replaced, which is what a binary file needs.
    Utf8Lossy,
}

impl Encoding {
    /// The encoding a caller named, or the default.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `tool.invalid_argument` when `name` is not one of
    /// `utf-8` or `utf-8-lossy`.
    pub fn parse(name: Option<&str>) -> Result<Self, Refusal> {
        match name {
            None | Some("utf-8") => Ok(Self::Utf8),
            Some("utf-8-lossy") => Ok(Self::Utf8Lossy),
            Some(other) => Err(Refusal::argument(
                "encoding",
                &format!("`{other}` is not an encoding; the choices are utf-8, utf-8-lossy"),
            )),
        }
    }

    /// The name a result reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf8Lossy => "utf-8-lossy",
        }
    }

    /// Decode `bytes`, dropping a partial character at the front of the slice.
    ///
    /// A slice that begins mid-character would begin with UTF-8 continuation
    /// bytes; those are dropped rather than decoded, because a read at an
    /// arbitrary offset of a valid file must not be refused for the offset the
    /// caller chose. The rest is decoded, strictly or lossily.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `tool.failed` when `self` is [`Encoding::Utf8`] and the
    /// slice after the dropped continuation bytes is not valid UTF-8. The
    /// lossy encoding never refuses.
    pub fn decode(self, bytes: &[u8], resource: &str) -> Result<String, Refusal> {
        let start = bytes
            .iter()
            .position(|byte| byte & 0xC0 != 0x80)
            .unwrap_or(bytes.len());
        let slice = &bytes[start..];
        match self {
            Self::Utf8Lossy => Ok(String::from_utf8_lossy(slice).into_owned()),
            Self::Utf8 => String::from_utf8(slice.to_vec()).map_err(|error| {
                Refusal::failed(
                    format!(
                        "{resource} is not UTF-8 at this offset; \
                         call again with encoding='utf-8-lossy' to read it lossily"
                    ),
                    json!({"resource": resource, "detail": error.utf8_error().to_string()}),
                )
            }),
        }
    }
}

/// The session temp the process was handed, when it exists.
fn session_temp_from_env() -> Option<PathBuf> {
    let path = std::env::var_os("REPLEN_SESSION_TMP")?;
    let path = PathBuf::from(path);
    fs::canonicalize(&path).ok().filter(|path| path.is_dir())
}

/// Harness-owned directories a read may reach but a write may not.
fn default_read_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push = |path: PathBuf| {
        if let Ok(path) = fs::canonicalize(path)
            && (path.is_file() || path.is_dir())
            && !roots.contains(&path)
        {
            roots.push(path);
        }
    };
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let global = std::env::var_os("REPLEN_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".replen")));
    if let Some(global) = global {
        for name in ["config.toml", "permissions.toml", "trust.toml"] {
            push(global.join(name));
        }
        for name in ["skills", "repl-tools", "plugins", "addons"] {
            push(global.join(name));
        }
    }
    if let Some(config) = std::env::var_os("XDG_CONFIG_HOME") {
        push(PathBuf::from(config).join("replen"));
    } else if let Some(home) = &home {
        push(home.join(".config").join("replen"));
    }
    if let Some(assets) = std::env::var_os("REPLEN_ASSET_ROOT") {
        push(PathBuf::from(assets));
    }
    if let Some(runtime) = std::env::var_os("REPLEN_PYTHON_PATH") {
        push(PathBuf::from(runtime));
    }
    if let Ok(executable) = std::env::current_exe()
        && let Some(prefix) = executable.parent().and_then(Path::parent)
    {
        push(prefix.join("lib").join("replen"));
    }
    roots
}

/// Whether a write may create a missing file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CreatePolicy {
    /// Create the file and missing parents.
    Create,
    /// The file must already exist.
    MustExist,
}

/// Whether a removal descends into a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Recursion {
    /// Remove only a file or empty directory.
    Single,
    /// Remove a directory tree recursively.
    Recursive,
}

/// A workspace root, the broker that answers for it, and the roots a capability
/// may reach.
///
/// The broker is a pure function and reads no clock, so the instant is a field
/// here rather than a call inside a capability. The workspace and the session
/// temp are writable; harness assets and user preferences are read-only.
#[derive(Debug, Clone)]
pub struct Workspace {
    broker: Broker,
    root: PathBuf,
    at_ms: u64,
    formatters: &'static [Formatter],
    format_timeout: Duration,
    /// Where the write path's language-server check asks (X7.7b). Shared by
    /// default: the process-wide client for this root, which is the instance
    /// the daemon declares for `ai.lsp`.
    lsp: LspAttachment,
    /// The live proc jobs this workspace started, so a later cell can kill one
    /// by the call id it was registered under.
    cancels: Arc<JobCancels>,
    /// The `skill:<name>/...` read roots, keyed by skill name and resolved once
    /// in [`Workspace::with_skill_root`].
    skill_roots: BTreeMap<String, PathBuf>,
    /// The `[network] allow` entries the HTTP capability's client may reach.
    network_allow: Vec<String>,
    /// The per-session temporary directory, writable like the workspace.
    session_tmp: Option<PathBuf>,
    /// Read-only harness-owned roots: installed assets and user preferences.
    read_roots: Vec<PathBuf>,
}

/// Where a workspace's language-server client comes from.
///
/// Three answers, and each is a different thing to be told. [`Shared`] is the
/// default and costs nothing until a write asks: opening the cache starts no
/// server, and the first question starts one session for the whole process.
/// [`Attached`] is how a test scripts the answers. [`Detached`] is a caller
/// saying it does not want the check - and a write then says so, because a
/// silent "clean" is the one answer a model must never be given for free.
///
/// [`Shared`]: LspAttachment::Shared
/// [`Attached`]: LspAttachment::Attached
/// [`Detached`]: LspAttachment::Detached
#[derive(Debug, Clone)]
enum LspAttachment {
    /// [`crate::replen_lsp::Lsp::shared`] for this workspace's root.
    Shared,
    /// A client the caller supplied.
    Attached(Arc<crate::replen_lsp::Lsp>),
    /// No client: a write reports `unavailable`, never a silent pass.
    Detached,
}

impl Workspace {
    /// A workspace rooted at `root`, with no policy.
    ///
    /// The root is resolved once, by the broker, and every later comparison
    /// uses that value: a root re-derived at use time can be rebound by a
    /// symlink planted after construction. A relative root, a missing root and
    /// a root that is not a directory are refused here rather than at the first
    /// call.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `root` cannot be the broker's root: a relative path or
    /// one the resolver refuses (`path.invalid`), or a path that does not exist
    /// or is not a directory (`path.not_found`).
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, Refusal> {
        let broker = Broker::new(root).map_err(|error| Refusal::from_permission(&error))?;
        let root = broker.root().to_path_buf();
        Ok(Self {
            broker,
            root,
            at_ms: 0,
            formatters: FORMATTERS,
            format_timeout: Duration::from_millis(WRITE_FORMAT_TIMEOUT_MS),
            lsp: LspAttachment::Shared,
            cancels: Arc::new(JobCancels::new()),
            skill_roots: BTreeMap::new(),
            network_allow: Vec::new(),
            session_tmp: session_temp_from_env(),
            read_roots: default_read_roots(),
        })
    }

    /// Use `lsp` as the client the write path asks.
    ///
    /// The default is [`crate::replen_lsp::Lsp::shared`] for this root - the instance the
    /// daemon declares for `ai.lsp` - so one session serves both surfaces and a
    /// diagnostic cannot start a server the idle reaper just stopped. This seam
    /// exists so a test can script the answers without a real server, exactly
    /// as [`with_formatters`](Self::with_formatters) does for the formatter.
    #[must_use]
    pub fn with_lsp(mut self, lsp: Arc<crate::replen_lsp::Lsp>) -> Self {
        self.lsp = LspAttachment::Attached(lsp);
        self
    }

    /// Stop asking the language server on a write.
    ///
    /// A write then reports `diagnostics: unavailable` with `lsp-no-client` and
    /// its reason: a caller that detached the client gets the typed skip, not a
    /// clean file it never asked about.
    #[must_use]
    pub fn without_lsp(mut self) -> Self {
        self.lsp = LspAttachment::Detached;
        self
    }

    /// The client the write path asks, when there is one.
    ///
    /// The default attachment resolves to the process-wide cache entry for this
    /// root. A cache that cannot be opened - a root that no longer resolves - is
    /// `None`, which the write path reports as `unavailable` rather than
    /// pretending the file is clean.
    #[must_use]
    pub fn lsp(&self) -> Option<Arc<crate::replen_lsp::Lsp>> {
        match &self.lsp {
            LspAttachment::Shared => crate::replen_lsp::Lsp::shared(&self.root).ok(),
            LspAttachment::Attached(lsp) => Some(Arc::clone(lsp)),
            LspAttachment::Detached => None,
        }
    }

    /// The live proc jobs this workspace started.
    ///
    /// One map per workspace, shared by every clone the daemon hands a handler.
    /// The `proc.cancel` capability and the `proc.bash` handler are two readers
    /// of the same index, so "kill the job I started" cannot be a second
    /// registry with a different lifetime.
    #[must_use]
    pub fn cancels(&self) -> Arc<JobCancels> {
        Arc::clone(&self.cancels)
    }

    /// Use `formatters` as the table this workspace reads.
    ///
    /// The default is [`FORMATTERS`], the one table R2.6
    /// owns, so `fmt.apply` and the write path read one table through one
    /// lookup. This seam exists so a test can prove what either caller does
    /// with a formatter that fails, times out or truncates without installing
    /// one; it is deliberately a table and not a per-call hook, so no caller can
    /// pick a different program for one write.
    #[must_use]
    pub const fn with_formatters(mut self, formatters: &'static [Formatter]) -> Self {
        self.formatters = formatters;
        self
    }

    /// Bound how long the write path lets a formatter run.
    ///
    /// The default is [`WRITE_FORMAT_TIMEOUT_MS`]. A formatter is a program on
    /// the turn's critical path, so it gets the same default deadline
    /// `ai.proc.run` gives a command; a test lowers it rather than sleeping.
    #[must_use]
    pub const fn with_format_timeout(mut self, timeout: Duration) -> Self {
        self.format_timeout = timeout;
        self
    }

    /// The formatter table in force for this workspace.
    #[must_use]
    pub const fn formatters(&self) -> &'static [Formatter] {
        self.formatters
    }

    /// How long a formatter may run on the write path.
    #[must_use]
    pub const fn format_timeout(&self) -> Duration {
        self.format_timeout
    }

    /// Put a scope's policy in force.
    #[must_use]
    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.broker = self.broker.clone().with_policy(policy);
        self
    }

    /// Evaluate policies from a dynamic source on every decision.
    ///
    /// The daemon's generation manager uses this so a capability handler that
    /// holds one Workspace sees the current generation's permission rules on
    /// the next call, without rebuilding the run's bridge.
    #[must_use]
    pub fn with_dynamic_policies(
        mut self,
        source: Arc<dyn Fn() -> Vec<Policy> + Send + Sync>,
    ) -> Self {
        self.broker = self.broker.with_dynamic_policies(source);
        self
    }

    /// Set the `[network] allow` entries the HTTP capability's client may reach.
    #[must_use]
    pub fn with_network_allow<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.network_allow = entries.into_iter().map(Into::into).collect();
        self
    }

    /// The `[network] allow` entries this workspace carries.
    #[must_use]
    pub fn network_allow(&self) -> &[String] {
        &self.network_allow
    }

    /// Make `path` the session's writable temporary root.
    ///
    /// The path must already exist and be a directory; it is resolved once.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `path.invalid` when the path cannot be resolved or is
    /// not a directory.
    pub fn with_session_temp(mut self, path: impl Into<PathBuf>) -> Result<Self, Refusal> {
        let path = path.into();
        let resolved = fs::canonicalize(&path).map_err(|error| {
            Refusal::invalid(
                &path.display().to_string(),
                &format!("the session temp does not resolve: {error}"),
            )
        })?;
        if !resolved.is_dir() {
            return Err(Refusal::invalid(
                &resolved.display().to_string(),
                "the session temp is not a directory",
            ));
        }
        self.session_tmp = Some(resolved);
        Ok(self)
    }

    /// Add a harness-owned read-only root.
    ///
    /// Reads resolve against it; writes are refused. The path must exist and be
    /// a file or a directory, and it is resolved once. A file root makes exactly
    /// that file readable, which is how preferences are exposed without exposing
    /// the credentials file beside them.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `path.invalid` when the path cannot be resolved or is
    /// neither a file nor a directory.
    pub fn with_read_root(mut self, path: impl Into<PathBuf>) -> Result<Self, Refusal> {
        let path = path.into();
        let resolved = fs::canonicalize(&path).map_err(|error| {
            Refusal::invalid(
                &path.display().to_string(),
                &format!("the read root does not resolve: {error}"),
            )
        })?;
        if !resolved.is_file() && !resolved.is_dir() {
            return Err(Refusal::invalid(
                &resolved.display().to_string(),
                "the read root is not a file or directory",
            ));
        }
        if !self.read_roots.contains(&resolved) {
            self.read_roots.push(resolved);
        }
        Ok(self)
    }

    /// The writable roots: the workspace and the session temp.
    #[must_use]
    pub fn writable_roots(&self) -> Vec<&Path> {
        let mut roots = vec![self.root.as_path()];
        if let Some(temp) = &self.session_tmp {
            roots.push(temp.as_path());
        }
        roots
    }

    /// The read-only harness roots.
    #[must_use]
    pub fn read_roots(&self) -> &[PathBuf] {
        &self.read_roots
    }

    /// Register one installed skill's level-3 read root.
    ///
    /// A spec `skill:<name>/references/guide.md` is resolved against
    /// `directory`, not against the workspace root, so a globally installed
    /// skill outside the workspace is readable through the same `fs.read`. Only
    /// the `references/` and `assets/` subtrees are reachable, and only for a
    /// read; see the module documentation. The root is resolved here, once, for
    /// the same reason [`Workspace::open`] resolves the workspace root: a root
    /// re-derived at use time can be rebound by a symlink planted after
    /// construction.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `path.invalid` when `name` is empty or carries `/`, `:`
    /// or a NUL, or when `directory` does not resolve to a directory.
    pub fn with_skill_root(
        mut self,
        name: impl Into<String>,
        directory: impl Into<PathBuf>,
    ) -> Result<Self, Refusal> {
        let name = name.into();
        if name.is_empty() || name.contains('/') || name.contains(':') || name.contains('\0') {
            return Err(Refusal::invalid(
                &format!("skill root `{name}`"),
                "the name is empty or carries `/`, `:` or a NUL",
            ));
        }
        let directory = directory.into();
        let resolved = fs::canonicalize(&directory).map_err(|error| {
            Refusal::invalid(
                &directory.display().to_string(),
                &format!("the skill root does not resolve: {error}"),
            )
        })?;
        if !resolved.is_dir() {
            return Err(Refusal::invalid(
                &resolved.display().to_string(),
                "the skill root is not a directory",
            ));
        }
        self.skill_roots.insert(name, resolved);
        Ok(self)
    }

    /// Say at which instant decisions are made.
    #[must_use]
    pub const fn with_instant(mut self, at_ms: u64) -> Self {
        self.at_ms = at_ms;
        self
    }

    /// The canonical workspace root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The broker every call asks.
    #[must_use]
    pub const fn broker(&self) -> &Broker {
        &self.broker
    }

    /// The instant decisions are made at.
    ///
    /// A surface built from this workspace passes it to its gate, so a grant
    /// with a lifetime is judged at this instant rather than at the epoch.
    #[must_use]
    pub const fn at_ms(&self) -> u64 {
        self.at_ms
    }

    /// Classify `spec` against the root, without asking the policy.
    ///
    /// One implementation of resolution - the permission crate's - read three
    /// ways. Nothing here re-derives a path, so the check and the syscall cannot
    /// disagree about what a name means.
    #[must_use]
    pub fn containment(&self, spec: &str) -> Containment {
        let all_roots: Vec<&Path> = self
            .writable_roots()
            .into_iter()
            .chain(self.read_roots.iter().map(PathBuf::as_path))
            .collect();
        if !Path::new(spec).is_absolute() {
            match PathResource::normalize(spec, &self.root) {
                Ok(path) => return Containment::Yes { path },
                Err(PermissionError::ParentEscape { path }) => {
                    return Containment::No { witness: path };
                }
                Err(PermissionError::EscapesRoot { path, .. }) => {
                    // A link inside the workspace can point at a read-only
                    // harness root. The resolved target decides; the spelling
                    // does not.
                    if let Some(found) = Self::containment_in(&path.to_string_lossy(), &all_roots) {
                        return found;
                    }
                    return Containment::No {
                        witness: path.display().to_string(),
                    };
                }
                Err(error) => {
                    return Containment::Unknown {
                        reason: error.to_string(),
                    };
                }
            }
        }
        Self::containment_in(spec, &all_roots).unwrap_or_else(|| Containment::No {
            witness: spec.to_owned(),
        })
    }

    /// Whether `path` is inside a session's captured provider bodies.
    ///
    /// The bodies are the harness's audit trail, not a cell resource: a cell
    /// that can read them can read another session's too. The session `tmp`,
    /// the workspace and the read-only harness roots stay readable; only the
    /// `sessions/<id>/http` subtree is denied. The check runs on the resolved
    /// path, so a link that spells something else and lands here is refused as
    /// well.
    fn is_session_http(&self, path: &Path) -> bool {
        let sessions = self.root.join(".replen").join("sessions");
        let Ok(relative) = path.strip_prefix(&sessions) else {
            return false;
        };
        let mut parts = relative.components();
        let Some(_session) = parts.next() else {
            return false;
        };
        parts.next().is_some_and(|part| part.as_os_str() == "http")
    }

    /// Try one absolute path against a set of roots.
    fn containment_in(spec: &str, roots: &[&Path]) -> Option<Containment> {
        let mut result = Containment::No {
            witness: spec.to_owned(),
        };
        for root in roots {
            match PathResource::normalize(spec, root) {
                Ok(path) => return Some(Containment::Yes { path }),
                Err(PermissionError::ParentEscape { path }) => {
                    result = Containment::No { witness: path };
                }
                Err(PermissionError::EscapesRoot { path, .. }) => {
                    result = Containment::No {
                        witness: path.display().to_string(),
                    };
                }
                Err(error) => {
                    if matches!(result, Containment::No { .. }) {
                        result = Containment::Unknown {
                            reason: error.to_string(),
                        };
                    }
                }
            }
        }
        Some(result)
    }

    /// Resolve `spec`, prove it is inside the root, and ask the broker.
    ///
    /// The order is the point. Containment first, because a path that leaves the
    /// workspace is not a question a policy may answer - `docs/permissions.md`
    /// says containment "refuses the resource outright, so the question never
    /// reaches a default". Then the policy, on the very resource the check
    /// proved, so there is one resolution and not two.
    ///
    /// For [`Action::FsRead`], [`Action::FsWrite`] and [`Action::FsEdit`]
    /// there is one more check, after the rule: the resource must be a regular
    /// file with **one** name. A hardlink is a second directory entry for the
    /// same inode and resolution cannot see it, so a `public/` allow would read
    /// the bytes an `internal/` deny covers - and `fs.write` and `fs.edit`
    /// rewrite that inode in place, so the alias would change them. The check is
    /// after the rule on purpose: a name the policy denies reports the policy,
    /// and the link fact only refuses an operation the policy allowed.
    /// [`Action::FsDelete`] and [`Action::FsMove`] are not checked: they change
    /// a directory entry, not the inode's bytes, and `fs.remove` is how the
    /// extra link is removed. `fs.stat` and `search` ask `fs.read` for the path
    /// they are about to read, so they get the same answer without a second
    /// rule.
    ///
    /// A spec beginning `skill:` is **not** resolved here: skill roots are not
    /// workspace-relative, so they are reached through
    /// [`Workspace::read`](Workspace::read) and
    /// [`Workspace::list`](Workspace::list), which parse the scheme before
    /// calling this function. Every other caller gets a typed `path.invalid`
    /// instead of a workspace path that happens to begin with the same text.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `path.outside_workspace` when containment proves the
    /// path outside, `path.invalid` when the path cannot be resolved, is a
    /// `skill:` spec, or a read/write/edit resource has more than one name,
    /// `tool.invalid_argument` when the action and resource do not pair, and
    /// `permission.denied` or `permission.ask_timeout` when the broker refuses
    /// the question.
    pub fn authorize(&self, action: Action, spec: &str) -> Result<PathResource, Refusal> {
        if spec.starts_with(SKILL_SCHEME) {
            return Err(Refusal::invalid(
                spec,
                "a skill's resources are read-only; `fs.read`, `fs.list` and `fs.stat` are \
                 the actions that reach them",
            ));
        }
        let path = match self.containment(spec) {
            Containment::Yes { path } => {
                if self.is_session_http(path.absolute()) {
                    return Err(Refusal::denied(
                        action.as_str(),
                        spec,
                        "a session's captured request bodies are not a cell resource",
                    ));
                }
                path
            }
            Containment::No { witness } => {
                let writable = self.writable_roots();
                let roots: Vec<&Path> = writable
                    .iter()
                    .copied()
                    .chain(self.read_roots.iter().map(PathBuf::as_path))
                    .collect();
                return Err(Refusal::outside(spec, &roots, &witness));
            }
            Containment::Unknown { reason } => return Err(Refusal::invalid(spec, &reason)),
        };
        if matches!(
            action,
            Action::FsWrite | Action::FsEdit | Action::FsDelete | Action::FsMove
        ) && !self
            .writable_roots()
            .iter()
            .any(|root| path.absolute().starts_with(root))
        {
            return Err(Refusal::read_only(
                spec,
                path.absolute(),
                &self.writable_roots(),
            ));
        }
        let resource = Resource::Path(path.clone());
        let request =
            Request::new(action, resource).map_err(|error| Refusal::from_permission(&error))?;
        self.settle(&request, action, path.relative())?;
        if matches!(action, Action::FsRead | Action::FsWrite | Action::FsEdit)
            && let Err(error) = path.require_single_name()
        {
            return Err(match error {
                PermissionError::Hardlinked { links, .. } => {
                    Refusal::hardlinked(path.relative(), links)
                }
                other => Refusal::from_permission(&other),
            });
        }
        Ok(path)
    }

    /// Ask the broker about a non-path action before the capability acts.
    ///
    /// Model calls and outbound network requests use this single choke point so
    /// permission decisions, interactive asks and refusals are the same code
    /// path as filesystem capabilities. An `ask` with no attached client
    /// settles to a refusal rather than a silent allow.
    ///
    /// # Errors
    ///
    /// Returns the broker refusal (`permission.denied`, `permission.ask_timeout`
    /// or `tool.invalid_argument` for a malformed resource).
    pub fn authorize_action(&self, action: Action, spec: &str) -> Result<(), Refusal> {
        let resource = Resource::parse(action, spec, &self.root)
            .map_err(|error| Refusal::from_permission(&error))?;
        let request =
            Request::new(action, resource).map_err(|error| Refusal::from_permission(&error))?;
        self.settle(&request, action, spec)
    }

    /// Resolve a read-class spec, which may name a skill resource.
    ///
    /// `fs.read`, `fs.list` and `fs.stat` are the three capabilities that ask
    /// this; every other action goes through [`Workspace::authorize`], where a
    /// `skill:` spec is refused. The scheme is parsed here so a skill resource
    /// has one resolution and one place that proves it stays under
    /// `references/` or `assets/`.
    fn read_path(&self, action: Action, spec: &str) -> Result<PathResource, Refusal> {
        spec.strip_prefix(SKILL_SCHEME).map_or_else(
            || self.authorize(action, spec),
            |named| self.skill_path(action, spec, named),
        )
    }

    /// Resolve one `skill:<name>/<relative>` spec against its skill root.
    ///
    /// `named` is the spec after [`SKILL_SCHEME`]. The name selects the root
    /// `with_skill_root` registered; the rest is resolved with the permission
    /// crate's normalizer against that root. The broker is then asked for
    /// `action` on the path relative to the skill directory, so a policy rule
    /// still decides it and the skill's declaration is not a grant. Finally the
    /// resolved path must be under `references/` or `assets/`, and a read must
    /// name a non-empty component after the kind directory: the bare name is
    /// not a file, and a root file that happens to be called `references` must
    /// not be read as if it were the directory. Both checks are on the resolved
    /// path, so a symlink cannot rename its way into the skill's `SKILL.toml`.
    fn skill_path(&self, action: Action, spec: &str, named: &str) -> Result<PathResource, Refusal> {
        if !matches!(action, Action::FsRead | Action::FsList) {
            return Err(Refusal::invalid(
                spec,
                "a skill's resources are read-only; `fs.read` is the one path that reads them",
            ));
        }
        let Some((name, relative)) = named.split_once('/') else {
            return Err(Self::malformed_skill_spec(spec));
        };
        if name.is_empty() {
            return Err(Self::malformed_skill_spec(spec));
        }
        let root = self
            .skill_roots
            .get(name)
            .ok_or_else(|| Refusal::unknown_skill(spec, name))?;
        let path = PathResource::normalize(relative, root).map_err(|error| match error {
            // `normalize` names the workspace root in this refusal, and the root
            // here is the skill's; the message has to name the right boundary.
            PermissionError::EscapesRoot { .. } => Refusal::invalid(
                spec,
                "it resolves outside the skill's `references/` and `assets/` directories",
            ),
            other => Refusal::from_permission(&other),
        })?;
        let mut parts = path.relative().split('/');
        let kind = parts.next().unwrap_or_default();
        if !SKILL_READ_DIRS.contains(&kind) {
            return Err(Refusal::invalid(
                spec,
                "only a skill's `references/` and `assets/` files are disclosed; the rest of \
                 the skill is not readable",
            ));
        }
        // A read names a *file* under the kind directory. The bare name is
        // refused: a skill root may hold a regular file called `references`,
        // and `path.relative()` would be exactly that one component for both
        // the file and the directory, so a first-component check alone would
        // read the file as if it were the directory's contents.
        if action == Action::FsRead && parts.next().is_none_or(str::is_empty) {
            return Err(Refusal::invalid(
                spec,
                "a skill resource names a file under `references/` or `assets/`, not the \
                 directory itself",
            ));
        }
        let request = Request::new(action, Resource::Path(path.clone()))
            .map_err(|error| Refusal::from_permission(&error))?;
        self.settle(&request, action, spec)?;
        if action == Action::FsRead
            && let Err(error) = path.require_single_name()
        {
            return Err(match error {
                PermissionError::Hardlinked { links, .. } => Refusal::hardlinked(spec, links),
                other => Refusal::from_permission(&other),
            });
        }
        Ok(path)
    }

    /// The refusal for a `skill:` spec that does not name `<name>/<relative>`.
    fn malformed_skill_spec(spec: &str) -> Refusal {
        Refusal::invalid(
            spec,
            "a skill resource is `skill:<name>/references/<file>` or \
             `skill:<name>/assets/<file>`",
        )
    }

    /// Ask the broker about a request and turn a denial into a capability refusal.
    pub(crate) fn settle(
        &self,
        request: &Request,
        action: Action,
        resource: &str,
    ) -> Result<(), Refusal> {
        let explanation = self.broker.decide(request);
        match explanation.decision() {
            Decision::Allow => Ok(()),
            Decision::Deny => {
                let scope = explanation.winner().map_or("class default", |candidate| {
                    candidate.rule().scope().as_str()
                });
                let why = explanation
                    .refusal()
                    .map_or_else(|| format!("denied by {scope}"), str::to_owned);
                Err(Refusal::denied(action.as_str(), resource, &why))
            }
        }
    }

    /// Read a bounded slice of a file.
    ///
    /// `offset` is a byte offset, `limit` is capped by [`TAIL_CAP_BYTES`] and
    /// refused above it. The result carries the slice, the file's whole length,
    /// whether there is more, and the hash of the bytes returned.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by [`Workspace::authorize`] for
    /// `fs.read`, or by the skill-root rule when it names a skill resource;
    /// `tool.invalid_argument` when `limit` is above
    /// [`TAIL_CAP_BYTES`]; `path.invalid` when it is a directory;
    /// `path.not_found` or `tool.failed` when it cannot be opened, seeked or
    /// read; and `tool.failed` when a strict decode finds bytes that are not
    /// UTF-8.
    pub fn read(
        &self,
        path: &str,
        offset: u64,
        limit: Option<usize>,
        encoding: Encoding,
    ) -> Result<Value, Refusal> {
        let resolved = self.read_path(Action::FsRead, path)?;
        let limit = limit.unwrap_or(TAIL_CAP_BYTES);
        if limit > TAIL_CAP_BYTES {
            return Err(Refusal::argument(
                "limit",
                &format!(
                    "{limit} bytes is past the {TAIL_CAP_BYTES}-byte slice cap; \
                     read again at another offset for more"
                ),
            ));
        }
        let absolute = resolved.absolute();
        let metadata = fs::metadata(absolute).map_err(|error| Self::io(path, &error))?;
        if metadata.is_dir() {
            return Err(Refusal::invalid(
                path,
                "it is a directory; use fs.list to enumerate it",
            ));
        }
        let mut handle = fs::File::open(absolute).map_err(|error| Self::io(path, &error))?;
        handle
            .seek(SeekFrom::Start(offset))
            .map_err(|error| Self::io(path, &error))?;
        let mut buffer = Vec::with_capacity(limit);
        handle
            .take(limit as u64)
            .read_to_end(&mut buffer)
            .map_err(|error| Self::io(path, &error))?;
        let text = encoding.decode(&buffer, path)?;
        let bytes = metadata.len();
        let end = offset.saturating_add(buffer.len() as u64);
        Ok(json!({
            "path": resolved.relative(),
            "offset": offset,
            "length": buffer.len(),
            "bytes": bytes,
            "truncated": end < bytes,
            "encoding": encoding.as_str(),
            "hash": hash(&buffer),
            "text": text,
        }))
    }

    /// Write a file, creating it unless `create` says not to.
    ///
    /// The text is written byte for byte: no line-ending translation, no
    /// trailing newline added or removed. A caller that wants CRLF writes CRLF.
    /// The project's formatter then runs on the file, so the bytes this call
    /// leaves may be the formatter's rather than the text's;
    /// [`after_write`](crate::replen_tools::format::after_write) says whether it ran and what
    /// it changed.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by [`Workspace::authorize`] for
    /// `fs.write`; `path.not_found` when the file is missing and `create` is
    /// false; `path.invalid` when it is a directory; and `path.not_found` or
    /// `tool.failed` when the write fails. A formatter that refuses or fails is
    /// a `formatted: false` result, not a refusal.
    pub fn write(&self, path: &str, text: &str, create: CreatePolicy) -> Result<Value, Refusal> {
        let create = matches!(create, CreatePolicy::Create);
        let resolved = self.authorize(Action::FsWrite, path)?;
        let absolute = resolved.absolute();
        let existed = absolute.exists();
        if !existed && !create {
            return Err(Refusal::not_found(path));
        }
        if existed && absolute.is_dir() {
            return Err(Refusal::invalid(
                path,
                "it is a directory; fs.write writes files",
            ));
        }
        if !existed
            && create
            && let Some(parent) = absolute.parent()
            && !parent.exists()
        {
            fs::create_dir_all(parent).map_err(|error| Self::io(path, &error))?;
        }
        fs::write(absolute, text.as_bytes()).map_err(|error| Self::io(path, &error))?;
        let format = crate::replen_tools::format::after_write(self, path, None, text.as_bytes());
        let mut result = json!({
            "path": resolved.relative(),
            "bytes": text.len(),
            "created": !existed,
            "hash": hash(text.as_bytes()),
        });
        format.merge_into(&mut result);
        // After the formatter, so the positions the server answers are the ones
        // the model will read (R2.5c moved the lines). X7.7b.
        if let Some(diagnostics) =
            crate::replen_tools::diagnose::after_write(self, path, format.language.as_deref())
        {
            diagnostics.merge_into(&mut result);
        }
        Ok(result)
    }

    /// Replace one occurrence of `find` with `replace`, and report the diff.
    ///
    /// `find` must occur exactly once unless `occurrence` names which one to
    /// take, because an edit that silently picked one of two sites would be an
    /// edit the caller cannot predict. The file's line ending is detected first
    /// and both halves of the replacement are translated into it.
    ///
    /// After the edited bytes are on disk the project's formatter runs, so the
    /// file this call leaves may be the formatter's; the result's `formatted`,
    /// `reason` and `diff` members say what happened.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by [`Workspace::authorize`] for
    /// `fs.edit`; `path.invalid` when it is a directory, `tool.failed` when it
    /// is above [`MAX_EDIT_BYTES`] or is not UTF-8, and `path.not_found` or
    /// `tool.failed` when it cannot be read or written; `tool.invalid_argument`
    /// when `find` is empty or `occurrence` is out of range; and `tool.failed`
    /// when `find` matches nothing or matches more than once without an
    /// `occurrence`.
    pub fn edit(
        &self,
        path: &str,
        find: &str,
        replace: &str,
        occurrence: Option<u64>,
    ) -> Result<Value, Refusal> {
        let resolved = self.authorize(Action::FsEdit, path)?;
        let text = Self::editable_text(path, resolved.absolute())?;
        let ending = LineEnding::detect(&text);
        let find = ending.adapt(find);
        let replace = ending.adapt(replace);
        if find.is_empty() {
            return Err(Refusal::argument("find", "it is empty"));
        }
        let matches: Vec<usize> = text.match_indices(&find).map(|(at, _)| at).collect();
        let count = matches.len();
        if count == 0 {
            return Err(Refusal::failed(
                format!("`find` does not occur in {path}; nothing was changed"),
                json!({"resource": path}),
            ));
        }
        let at = match occurrence {
            None if count > 1 => {
                return Err(Refusal::failed(
                    format!("`find` occurs {count} times in {path}; pass occurrence=N to pick one"),
                    json!({"resource": path, "occurrences": count}),
                ));
            }
            None => matches[0],
            Some(which) if which == 0 || which > count as u64 => {
                return Err(Refusal::argument(
                    "occurrence",
                    &format!("{which} is out of range; `find` occurs {count} times"),
                ));
            }
            Some(which) => {
                let index = usize::try_from(which - 1).map_err(|_| {
                    Refusal::argument(
                        "occurrence",
                        &format!("{which} is out of range; `find` occurs {count} times"),
                    )
                })?;
                matches[index]
            }
        };
        let mut updated = String::with_capacity(text.len() + replace.len());
        updated.push_str(&text[..at]);
        updated.push_str(&replace);
        updated.push_str(&text[at + find.len()..]);
        fs::write(resolved.absolute(), updated.as_bytes())
            .map_err(|error| Self::io(path, &error))?;
        let format = crate::replen_tools::format::after_write(self, path, None, updated.as_bytes());
        let mut diff = diff_of(path, &text, &find, &replace, at, ending);
        format.merge_into(&mut diff);
        if let Some(diagnostics) =
            crate::replen_tools::diagnose::after_write(self, path, format.language.as_deref())
        {
            diagnostics.merge_into(&mut diff);
        }
        Ok(diff)
    }

    /// Apply several replacements to one file, all or nothing.
    ///
    /// Every edit is applied to the text in memory and every one must match
    /// exactly once; the write lands once, at the end, so an edit that fails
    /// leaves the file untouched rather than half-edited. The project's
    /// formatter may then rewrite the file, so the bytes this call leaves may
    /// be the formatter's; the result's `formatted`, `reason` and `diff`
    /// members say what happened.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by [`Workspace::authorize`] for
    /// `fs.edit`; `path.invalid` when it is a directory, `tool.failed` when it
    /// is above [`MAX_EDIT_BYTES`] or is not UTF-8, and `path.not_found` or
    /// `tool.failed` when it cannot be read or written;
    /// `tool.invalid_argument` when an edit has no string `find`/`replace` or
    /// an empty `find`; and `tool.failed` when an edit's `find` does not occur
    /// exactly once.
    pub fn multi_edit(&self, path: &str, edits: &[Value]) -> Result<Value, Refusal> {
        let resolved = self.authorize(Action::FsEdit, path)?;
        let text = Self::editable_text(path, resolved.absolute())?;
        let ending = LineEnding::detect(&text);
        let mut working = text;
        let mut diffs = Vec::with_capacity(edits.len());
        for (index, edit) in edits.iter().enumerate() {
            let find = edit.get("find").and_then(Value::as_str).ok_or_else(|| {
                Refusal::argument("edits", &format!("edit {index} has no string `find`"))
            })?;
            let replace = edit.get("replace").and_then(Value::as_str).ok_or_else(|| {
                Refusal::argument("edits", &format!("edit {index} has no string `replace`"))
            })?;
            let find = ending.adapt(find);
            let replace = ending.adapt(replace);
            if find.is_empty() {
                return Err(Refusal::argument(
                    "edits",
                    &format!("edit {index} has an empty `find`"),
                ));
            }
            let mut found = working.match_indices(&find);
            let Some((at, _)) = found.next() else {
                return Err(Refusal::failed(
                    format!("edit {index}: `find` does not occur in {path}; nothing was changed"),
                    json!({"resource": path, "edit": index}),
                ));
            };
            if found.next().is_some() {
                return Err(Refusal::failed(
                    format!(
                        "edit {index}: `find` occurs more than once in {path}; \
                         nothing was changed"
                    ),
                    json!({"resource": path, "edit": index}),
                ));
            }
            let mut next = String::with_capacity(working.len() + replace.len());
            next.push_str(&working[..at]);
            next.push_str(&replace);
            next.push_str(&working[at + find.len()..]);
            diffs.push(diff_of(path, &working, &find, &replace, at, ending));
            working = next;
        }
        fs::write(resolved.absolute(), working.as_bytes())
            .map_err(|error| Self::io(path, &error))?;
        let format = crate::replen_tools::format::after_write(self, path, None, working.as_bytes());
        let mut result = json!({
            "path": path,
            "edits": diffs.len(),
            "bytes": working.len(),
            "hash": hash(working.as_bytes()),
            "diffs": diffs,
        });
        format.merge_into(&mut result);
        if let Some(diagnostics) =
            crate::replen_tools::diagnose::after_write(self, path, format.language.as_deref())
        {
            diagnostics.merge_into(&mut result);
        }
        Ok(result)
    }

    /// List one directory, sorted by name.
    ///
    /// Sorted because `read_dir` is not: the order a filesystem hands entries
    /// back in is the order it happens to store them, so a caller that compared
    /// two listings would see a difference that is not one.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by [`Workspace::authorize`] for
    /// `fs.list`, or by the skill-root rule when it names a skill directory;
    /// `path.invalid` when it is not a directory; `path.not_found`
    /// when the directory or an entry disappears between the check and the
    /// read (`Self::io` maps `io::ErrorKind::NotFound` to that code); and
    /// `tool.failed` for any other directory or entry read failure.
    pub fn list(&self, path: &str, max_entries: Option<usize>) -> Result<Value, Refusal> {
        let resolved = self.read_path(Action::FsList, path)?;
        let absolute = resolved.absolute();
        let metadata = fs::metadata(absolute).map_err(|error| Self::io(path, &error))?;
        if !metadata.is_dir() {
            return Err(Refusal::invalid(
                path,
                "it is not a directory; use fs.read for a file",
            ));
        }
        let limit = max_entries.unwrap_or(1_000).clamp(1, 10_000);
        let entries = fs::read_dir(absolute).map_err(|error| Self::io(path, &error))?;
        let mut listed: Vec<(String, &'static str, u64)> = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| Self::io(path, &error))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let file_type = entry.file_type().map_err(|error| Self::io(path, &error))?;
            let kind = if file_type.is_symlink() {
                "symlink"
            } else if file_type.is_dir() {
                "directory"
            } else {
                "file"
            };
            let bytes = entry.metadata().map_or(0, |metadata| metadata.len());
            listed.push((name, kind, bytes));
        }
        listed.sort_by(|left, right| left.0.cmp(&right.0));
        let mut budget = Budget::new();
        let mut entries_out = Vec::new();
        let mut truncated = false;
        for (name, kind, bytes) in listed {
            if entries_out.len() >= limit {
                truncated = true;
                break;
            }
            let entry = json!({"name": name, "kind": kind, "bytes": bytes});
            if !budget.admit(&entry) {
                truncated = true;
                break;
            }
            entries_out.push(entry);
        }
        Ok(json!({
            "path": resolved.relative(),
            "count": entries_out.len(),
            "truncated": truncated,
            "entries": entries_out,
        }))
    }

    /// Describe one path without reading it.
    ///
    /// The path is resolved before it is measured, so a name that is a symlink
    /// is described by its target: `kind` is `file` or `directory` and never
    /// `symlink`, because by the time this looks there is no link left. That is
    /// the same rule every other capability follows, and it is why a `stat` of
    /// a link out of the workspace is refused rather than answered.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when `path` is refused by [`Workspace::authorize`] for
    /// `fs.read`, or by the skill-root rule when it names a skill resource;
    /// `path.not_found` or `tool.failed` when its metadata cannot be
    /// read.
    pub fn stat(&self, path: &str) -> Result<Value, Refusal> {
        let resolved = self.read_path(Action::FsRead, path)?;
        let absolute = resolved.absolute();
        let metadata = fs::metadata(absolute).map_err(|error| Self::io(path, &error))?;
        let kind = if metadata.is_dir() {
            "directory"
        } else {
            "file"
        };
        let modified_ms = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX));
        Ok(json!({
            "path": resolved.relative(),
            "kind": kind,
            "bytes": metadata.len(),
            "readonly": metadata.permissions().readonly(),
            "modified_ms": modified_ms,
        }))
    }

    /// Remove a file, or a directory when `recursive` says so.
    ///
    /// # The one capability that does not act on a fully resolved path
    ///
    /// Every other capability here resolves the whole path and acts on what it
    /// resolved, which is what makes containment a proof. `remove` resolves the
    /// **parent** and unlinks the **leaf**, and the asymmetry is deliberate.
    ///
    /// Resolving the whole path first would make `remove("link")`, where
    /// `link -> important.txt`, delete `important.txt` and leave a dangling
    /// link: the caller named a name and lost a file it never mentioned. That
    /// is the behaviour `rm` does not have and nobody expects. Unlinking the
    /// leaf is what the call means, and it is also the only way to remove a link
    /// that points outside the workspace - the containment check would otherwise
    /// refuse the one operation that makes the escape go away.
    ///
    /// Resolving the parent is what keeps the property. A symlinked *directory*
    /// in the path is the real escape - `linkdir -> /etc` and then
    /// `linkdir/passwd` - and it is caught, because the parent `linkdir`
    /// resolves to `/etc`, which is outside the root, and the call is refused
    /// before anything is unlinked. So the parent is canonical and contained,
    /// and the leaf is a name in a directory that was proved to be ours.
    ///
    /// # The policy question, asked twice
    ///
    /// `fs.delete` is asked about the **parent directory** on every call, and
    /// about the leaf as well when the leaf is not a symlink. The parent
    /// question is not skippable: it is the same call that resolves the parent
    /// and proves it inside, so dropping it for a regular leaf would remove the
    /// containment proof along with the question.
    ///
    /// The consequence is that a `Deny` on the parent refuses a leaf its own
    /// rule allows. That is the intended reading of a deny - it vetoes the
    /// subtree, and a caller that means "delete this file but not the directory
    /// around it" has no such rule to write - and it is stated here rather than
    /// left to be inferred, because a policy answering twice about one call is
    /// exactly the kind of thing that looks like a bug when it is discovered by
    /// reading a refusal.
    ///
    /// When the leaf *is* a symlink, the parent is the only resource asked
    /// about, because the link's target is not a resource this call touches:
    /// the only thing mutated is one entry in that directory.
    ///
    /// The workspace root itself is always refused: a tool that can remove the
    /// root can remove everything, and no policy should be able to answer that
    /// by accident.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `path.invalid` when `path` names no leaf, is the
    /// workspace root, or cannot be resolved; when the parent or (for a regular
    /// leaf) the leaf is refused by [`Workspace::authorize`] for `fs.delete`
    /// (`path.*`, `permission.*`); `path.not_found` or `tool.failed` when the
    /// leaf cannot be inspected or removed; and `tool.failed` when a directory
    /// is named without `recursive`.
    pub fn remove(&self, path: &str, recursive: Recursion) -> Result<Value, Refusal> {
        let recursive = matches!(recursive, Recursion::Recursive);
        let written = Path::new(path);
        let leaf = written
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty() && *name != "." && *name != "..")
            .ok_or_else(|| {
                Refusal::invalid(
                    path,
                    "it does not name a file or a directory; `remove` takes a name to unlink",
                )
            })?;
        let parent_spec = match written.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_string_lossy().into_owned(),
            _ => ".".to_owned(),
        };
        // The parent, resolved and proved inside. This is the check that stops
        // `linkdir/passwd`.
        let parent = self.authorize(Action::FsDelete, &parent_spec)?;
        let absolute = parent.absolute().join(leaf);
        if absolute == self.root {
            return Err(Refusal::invalid(
                path,
                "it is the workspace root, which this capability does not remove",
            ));
        }
        // The leaf, deliberately not followed. `symlink_metadata` is the one
        // call that answers "what is this name" rather than "what is behind it".
        let metadata = fs::symlink_metadata(&absolute).map_err(|error| Self::io(path, &error))?;
        let file_type = metadata.file_type();
        let relative = if parent.relative().is_empty() {
            leaf.to_owned()
        } else {
            format!("{}/{}", parent.relative(), leaf)
        };
        if file_type.is_symlink() {
            // The target is not touched, so the policy is asked about the
            // directory whose entry goes.
            fs::remove_file(&absolute).map_err(|error| Self::io(path, &error))?;
            return Ok(json!({
                "path": relative,
                "removed": true,
                "unlinked": true,
                "bytes": metadata.len(),
            }));
        }
        // Not a link, so the ordinary rule applies: the resource is the resolved
        // path, and the broker answers about it.
        let resolved = self.authorize(Action::FsDelete, path)?;
        let bytes = if file_type.is_dir() {
            if !recursive {
                return Err(Refusal::failed(
                    format!("{path} is a directory; pass recursive=True to remove it"),
                    json!({"resource": path}),
                ));
            }
            let freed = bytes_in(&absolute).map_err(|error| Self::io(path, &error))?;
            fs::remove_dir_all(&absolute).map_err(|error| Self::io(path, &error))?;
            freed
        } else {
            fs::remove_file(&absolute).map_err(|error| Self::io(path, &error))?;
            metadata.len()
        };
        Ok(json!({
            "path": resolved.relative(),
            "removed": true,
            "unlinked": false,
            "bytes": bytes,
        }))
    }

    /// The file's text, for an edit, refusing one that is too large or not text.
    fn editable_text(path: &str, absolute: &Path) -> Result<String, Refusal> {
        let metadata = fs::metadata(absolute).map_err(|error| Self::io(path, &error))?;
        if metadata.is_dir() {
            return Err(Refusal::invalid(
                path,
                "it is a directory; fs.edit edits files",
            ));
        }
        if metadata.len() > MAX_EDIT_BYTES {
            return Err(Refusal::failed(
                format!(
                    "{path} holds {} bytes, past the {MAX_EDIT_BYTES}-byte edit cap; \
                     rewrite it with fs.write instead",
                    metadata.len()
                ),
                json!({"resource": path, "bytes": metadata.len(), "cap": MAX_EDIT_BYTES}),
            ));
        }
        let bytes = fs::read(absolute).map_err(|error| Self::io(path, &error))?;
        String::from_utf8(bytes).map_err(|error| {
            Refusal::failed(
                format!("{path} is not UTF-8, so it cannot be edited as text"),
                json!({"resource": path, "detail": error.utf8_error().to_string()}),
            )
        })
    }

    /// `path` spelled relative to the root, with `/` separators.
    ///
    /// Used by `search`, which gets paths from a walk rather than from a caller
    /// and needs the spelling a policy matches on and a result reports.
    pub(crate) fn relative(&self, path: &Path) -> String {
        let relative = path.strip_prefix(&self.root).unwrap_or(path);
        relative.to_string_lossy().replace('\\', "/")
    }

    /// The refusal for a filesystem call that failed.
    fn io(path: &str, error: &std::io::Error) -> Refusal {
        if error.kind() == std::io::ErrorKind::NotFound {
            return Refusal::not_found(path);
        }
        Refusal::failed(
            format!("{path} failed: {}", error.kind()),
            json!({"resource": path, "kind": format!("{:?}", error.kind())}),
        )
    }
}

/// A running estimate of how many characters a result holds.
///
/// The frame cap is measured in characters once encoded, so a count of entries
/// is not a bound on it: a hundred long paths fill the frame where a thousand
/// short names do not. One budget, admitted entry by entry, is what makes
/// [`RESULT_BUDGET_CHARS`] a property instead of an intention.
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    used: usize,
    cap: usize,
}

impl Budget {
    /// An empty budget at [`RESULT_BUDGET_CHARS`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            used: 0,
            cap: RESULT_BUDGET_CHARS,
        }
    }

    /// How many characters are already spent.
    #[must_use]
    pub const fn used(&self) -> usize {
        self.used
    }

    /// Admit one entry if it fits, and say whether it did.
    pub fn admit(&mut self, entry: &Value) -> bool {
        let cost = serde_json::to_string(entry).map_or(self.cap, |text| text.chars().count());
        if self.used.saturating_add(cost) > self.cap {
            return false;
        }
        self.used += cost;
        true
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self::new()
    }
}

/// The hex blake3 hash of `bytes`.
///
/// `blake3` is the tree's content hash - `replen-index` skips an unchanged file by
/// comparing one - so a result's `hash` is comparable with the rest of the
/// harness rather than a second spelling of the same idea.
#[must_use]
pub fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// How many bytes a directory holds, without following a symlink.
fn bytes_in(directory: &Path) -> std::io::Result<u64> {
    let mut total = 0u64;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            total = total.saturating_add(bytes_in(&entry.path())?);
        } else {
            total = total.saturating_add(entry.metadata()?.len());
        }
    }
    Ok(total)
}

/// The diff one replacement produced.
///
/// The changed region is known exactly, because this module performed the
/// replacement rather than comparing two texts: `at` is where `find` began, so
/// the line and the column are counted from it and the removed and added lines
/// are the two strings' own lines. A general diff algorithm over two
/// forty-thousand-line texts would be slower and would say less.
fn diff_of(
    path: &str,
    text: &str,
    find: &str,
    replace: &str,
    at: usize,
    ending: LineEnding,
) -> Value {
    let before = &text[..at];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |index| index + 1);
    let column = at - line_start + 1;
    let removed: Vec<&str> = find.split(ending.as_str()).collect();
    let added: Vec<&str> = replace.split(ending.as_str()).collect();
    let clip = |lines: &[&str]| -> (Vec<String>, bool) {
        let clipped = lines.len() > DIFF_LINES;
        (
            lines
                .iter()
                .take(DIFF_LINES)
                .map(|line| (*line).to_owned())
                .collect(),
            clipped,
        )
    };
    let (removed_lines, removed_clipped) = clip(&removed);
    let (added_lines, added_clipped) = clip(&added);
    json!({
        "path": path,
        "line": line,
        "column": column,
        "removed_count": removed.len(),
        "added_count": added.len(),
        "removed": removed_lines,
        "added": added_lines,
        "clipped": removed_clipped || added_clipped,
    })
}

// ------------------------------------------------------------------ schemas

/// The sentence every write-shaped schema ends with: what the `diagnostics`
/// member says (X7.7b).
///
/// One constant rather than three copies, because `fs.write`, `fs.edit` and
/// `fs.multi_edit` all answer through the same check and a model reading any of
/// them must be told the same three states. The absence is the member's fourth
/// answer, and it is the one a model would otherwise read as "clean".
const DIAGNOSTICS_SENTENCE: &str = "The result also carries `diagnostics` - \
     `settled` with the server's own items and a count of errors elsewhere, \
     `pending` with the bound it waited when the server did not settle in it, \
     `unavailable` with the code and reason when no server serves the language \
     - and when that member is absent the file has no language this build can \
     name, so nothing was asked, which is not the same as clean.";

const MODULE_PROMPT: &str = r#"### ai.fs
Namespace: ai.fs
Available tools: read, write, edit, multi_edit, list, stat, remove

Purpose:
  Filesystem access inside the workspace, the session temp and read-only harness resources.

When to use / when not to use:
  Use read/stat/list to inspect, edit/multi_edit/write to change, remove to delete. Do not use write for a small change to an existing file; use edit or multi_edit. Not for git history: use ai.git. Not for running commands: use ai.proc.

How to use:
  Paths are relative to the workspace root; an absolute path inside the session temp or a harness read root is also accepted. read returns at most 4096 bytes per
  call; pass offset and limit to page, and encoding utf-8 (default) or
  utf-8-lossy. edit replaces one match of find; pass occurrence (1-based) when
  find matches more than once, and use multi_edit with edits=[{find, replace}]
  when several changes must land together. Line endings are detected and \n is
  translated to them by edit/multi_edit; write writes verbatim. Formatter
  results (formatted, reason, diff, lines, diagnostics) follow the write path.
  list is sorted by name; stat reports kind, bytes, readonly and modified_ms.
  Skill resources use skill:<name>/references/... or skill:<name>/assets/....
  Example: page = ai.fs.read(path="notes.md", offset=0, limit=4096)

Good practices:
- Read or stat a file before editing it, and check truncated on a large read.
- Use edit or multi_edit for existing files; write for new files or full replacement.
- Keep paths workspace-relative and inside the scope you are allowed to write.
- Read refusal codes rather than retrying blindly; inspect diagnostics when present.

Bad practices:
- Do not rewrite a file with write for a one-line change.
- Do not call edit when find matches zero or multiple times without occurrence.
- Do not assume a read returned the whole file or that an absent diagnostics means clean.
- Do not pass positional arguments; all capabilities take keyword arguments.

Limits and refusals:
- read limit above 4096 is refused; edits are capped at 8 MiB; list stops at
  max_entries (default 1000) or the frame budget and sets truncated.
- Paths outside every allowed root are path.outside_workspace; unknown or malformed
  paths are path.not_found/path.invalid; mismatched arguments are
  tool.invalid_argument. write and remove require a writable root; a read-only harness root
  is refused. Removing a directory needs recursive=True and the workspace
  root is always refused; a symlink is unlinked, not its target."#;

/// The `fs` schemas, in name order.
///
/// One declaration per capability: the descriptor the registry enforces, the
/// argument check a call runs, and the stub a model completes against all come
/// from these, so there is no second description to drift.
///
/// # Errors
///
/// [`SchemaError`] when one capability's name or parameter declaration is not a
/// shape the bridge accepts: see the `*_schema` functions.
pub fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    Ok(vec![
        read_schema()?,
        write_schema()?,
        edit_schema()?,
        multi_edit_schema()?,
        list_schema()?,
        stat_schema()?,
        remove_schema()?,
    ])
}

/// `fs.read`: a bounded slice of one file.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn read_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "fs.read",
        Determinism::Nondeterministic,
        "Read a bounded slice of a file, with its whole length and whether more remains.",
    )?
    .described(
        "At most 4096 bytes come back per call: the frame a result travels in is \
         bounded, and a file that does not fit is a file a cell reads in slices. \
         Pass `offset` to page and `limit` to ask for less; a `limit` above 4096 is \
         refused rather than clamped, so a caller is told the cap instead of \
         silently receiving less than it asked for.\n\
         \n\
         `encoding` is `utf-8` (the default, strict: bytes that are not UTF-8 are a \
         refusal) or `utf-8-lossy` (invalid bytes become U+FFFD, which is what a \
         binary file needs).\n\
         \n\
         The result is `{path, offset, length, bytes, truncated, encoding, hash, \
         text}`: `bytes` is the whole file, `length` is the slice, and `truncated` is \
         true when the file holds more than the slice. `hash` is the blake3 of the \
         bytes returned, so two reads can be compared without carrying them.\n\
         \n\
         A path outside the workspace, session temp and harness read roots is refused with `path.outside_workspace`; \
         one that cannot be resolved is refused with `path.invalid`.\n\
         \n\
         A skill's level-3 file is named `skill:<name>/references/<file>` or \
         `skill:<name>/assets/<file>`, exactly as the activation prompt lists it. \
         The spec is resolved against the installed skill's own root, not the \
         workspace root, so a global skill outside the workspace is readable; \
         only those two directories are disclosed, and the read is decided by the \
         same `fs.read` policy. An unknown skill is `path.not_found`; another \
         path in the skill, or one that resolves outside the two directories, is \
         `path.invalid`. Writing a `skill:` path is refused: those files are \
         read-only.",
    )
    .parameter(
        "path",
        ValueKind::String,
        "The file, relative to the workspace root, an absolute path inside the session temp or a harness read root, or a `skill:<name>/...` resource.",
    )?
    .optional_parameter(
        "offset",
        ValueKind::Integer,
        "The byte offset to start at; 0 by default.",
    )?
    .optional_parameter(
        "limit",
        ValueKind::Integer,
        "How many bytes to read; at most 4096.",
    )?
    .optional_parameter(
        "encoding",
        ValueKind::String,
        "`utf-8` (default) or `utf-8-lossy`.",
    )?
    .returns(
        "dict",
        "The slice, the file's length, and the slice's hash.",
    ))
}

/// `fs.write`: one file, verbatim.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn write_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "fs.write",
        Determinism::Nondeterministic,
        "Write a file, creating it unless told not to, and report its hash.",
    )?
    .described(&format!(
        "{}\n\n{DIAGNOSTICS_SENTENCE}",
        "The text is written byte for byte: no line-ending translation and no \
         trailing newline added or removed. A caller that wants CRLF writes CRLF; \
         `fs.edit` is the call that preserves a file's existing endings.\n\
         \n\
         `create` defaults to true and creates missing parent directories. With \
         `create=False` a missing file is `path.not_found` rather than a new one, \
         which is how a caller says `modify this file and never make it`.\n\
         \n\
         The result is `{path, bytes, created, hash, formatted}`, plus what the \
         formatter did. The whole text is written in one call, so a caller that \
         has more than a frame carries writes it with `fs.edit` or in several \
         calls rather than by passing a megabyte of `text`.\n\
         \n\
         After the bytes are on disk, the project's formatter for the file's \
         language runs. `formatted` is true only when it ran to completion and \
         its output kept every name the write contains; then `changed`, \
         `language`, `program` and `diff` describe the pass, with `lines` \
         (present when the count moved) carrying the before and after counts, so \
         a remembered line number is not used after the formatter shifted it. \
         When it did not, `reason` says why (no formatter, the program refused, \
         it timed out, or its output dropped content), and in every one of those \
         cases the bytes this call wrote are the bytes left on disk. `diff` is \
         in the shape `fs.edit` reports. `bytes` and `hash` describe the file as \
         this call left it.\n\
         \n\
         `fs.write` is a mutate action: the class default is `ask`, and an `ask` \
         with no client connected is a denial.",
    ))
    .parameter(
        "path",
        ValueKind::String,
        "The file, relative to the workspace root.",
    )?
    .parameter("text", ValueKind::String, "The bytes to write.")?
    .optional_parameter(
        "create",
        ValueKind::Boolean,
        "Create the file when it is missing; true by default.",
    )?
    .returns(
        "dict",
        "`path`, `bytes`, whether it was `created`, and `hash`.",
    ))
}

/// `fs.edit`: one replacement, with the diff.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn edit_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "fs.edit",
        Determinism::Nondeterministic,
        "Replace one occurrence of a string in a file and report the changed lines.",
    )?
    .described(&format!(
        "{}\n\n{DIAGNOSTICS_SENTENCE}",
        "`find` must occur exactly once, unless `occurrence` names which one to \
         take (1-based, in file order). A `find` that matches nothing, or matches \
         twice with no `occurrence`, is `tool.failed` and the file is not touched: \
         an edit that silently picked a site would be an edit the caller cannot \
         predict. An `occurrence` past the number of matches is \
         `tool.invalid_argument`, not a quiet fallback to the last one.\n\
         \n\
         The file's line ending is detected first, and `\\n` in both `find` and \
         `replace` is translated into it, so editing a CRLF file leaves every other \
         terminator CRLF. `fs.write` is the call that writes verbatim.\n\
         \n\
         The result is the diff: `{path, line, column, removed_count, added_count, \
         removed, added, clipped}`, plus what the write path's formatter did. \
         `line` and `column` are 1-based and name where the replacement began; \
         `removed` and `added` are the changed lines, at most 40 of each. The file \
         is capped at 8 MiB for an edit; above that, `fs.write` is the call.\n\
         \n\
         After the edit is on disk, the project's formatter runs: `formatted` \
         says whether it completed, `reason` says why not otherwise, and when it \
         ran, `changed`, `language`, `program`, `diff` (this same shape) and \
         `lines` (when the count moved) describe the pass. A formatter that \
         refuses, times out or drops content leaves the edited bytes on disk \
         and sets `formatted` to false. `bytes` and `hash` describe the file as \
         this call left it.",
    ))
    .parameter(
        "path",
        ValueKind::String,
        "The file, relative to the workspace root.",
    )?
    .parameter("find", ValueKind::String, "The text to replace.")?
    .parameter("replace", ValueKind::String, "What to put in its place.")?
    .optional_parameter(
        "occurrence",
        ValueKind::Integer,
        "Which occurrence to replace, 1-based, when `find` matches more than once.",
    )?
    .returns(
        "dict",
        "Where the change landed, and the lines it removed and added.",
    ))
}

/// `fs.multi_edit`: several replacements, all or nothing.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn multi_edit_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "fs.multi_edit",
        Determinism::Nondeterministic,
        "Apply several replacements to one file, all or nothing, and report each diff.",
    )?
    .described(&format!(
        "{}\n\n{DIAGNOSTICS_SENTENCE}",
        "`edits` is a list of `{find, replace}` objects, applied in order to the text \
         in memory. Each `find` must occur exactly once in the text as it stands \
         after the edits before it. The edits land in one write, at the end, so an \
         edit that fails leaves the file untouched rather than half-edited - which is \
         why this exists instead of three `fs.edit` calls.\n\
         \n\
         Line endings are handled as `fs.edit` handles them: detected once, and `\\n` \
         translated into them for every edit.\n\
         \n\
         The result is `{path, edits, bytes, hash, diffs}`, where `diffs` carries one \
         entry per edit in the shape `fs.edit` returns, plus `formatted` and what the \
         formatter did: `reason` when it did nothing, or `changed`, `language`, \
         `program`, the formatter's own `diff` and `lines` (when the count moved) \
         when it ran. A formatter that refuses or drops content leaves the edited \
         bytes on disk and sets `formatted` to false; `bytes` and `hash` describe the \
         file as this call left it.",
    ))
    .parameter(
        "path",
        ValueKind::String,
        "The file, relative to the workspace root.",
    )?
    .parameter(
        "edits",
        ValueKind::Array,
        "A list of `{find, replace}` objects, applied in order.",
    )?
    .returns(
        "dict",
        "`edits`, the new `bytes` and `hash`, and one diff per edit.",
    ))
}

/// `fs.list`: one directory, sorted.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn list_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "fs.list",
        Determinism::Nondeterministic,
        "List one directory, sorted by name, with each entry's kind and size.",
    )?
    .described(
        "Sorted by name, because a filesystem's own order is not a stable one: two \
         listings of one directory would otherwise differ in an order that means \
         nothing, and a caller comparing them would see a change that is not one.\n\
         \n\
         The result is `{path, count, truncated, entries}`, each entry `{name, kind, \
         bytes}` with `kind` one of `file`, `directory`, `symlink`. A symlink is \
         reported as a symlink and not followed: following one is `fs.read`'s \
         decision, made through the containment check.\n\
         \n\
         `max_entries` defaults to 1000. The result also stops at the frame budget, \
         which is why `truncated` can be true before `max_entries` is reached.",
    )
    .parameter(
        "path",
        ValueKind::String,
        "The directory, relative to the workspace root, or `skill:<name>/references` \
         / `skill:<name>/assets`.",
    )?
    .optional_parameter(
        "max_entries",
        ValueKind::Integer,
        "How many entries to list; 1000 by default.",
    )?
    .returns(
        "dict",
        "The sorted entries, how many were listed, and whether more remain.",
    ))
}

/// `fs.stat`: metadata, without reading.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn stat_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "fs.stat",
        Determinism::Nondeterministic,
        "Describe one path: kind, size, whether it is read-only, and when it changed.",
    )?
    .described(
        "The cheap question: does this exist, is it a file or a directory, how big is \
         it. It does not open the file, so it costs one stat and not a read.\n\
         \n\
         The result is `{path, kind, bytes, readonly, modified_ms}`. `modified_ms` is \
         milliseconds since the Unix epoch, or null when the platform cannot say. A \
         missing path is `path.not_found`.",
    )
    .parameter(
        "path",
        ValueKind::String,
        "The path, relative to the workspace root, or a `skill:<name>/...` resource.",
    )?
    .returns("dict", "`kind`, `bytes`, `readonly` and `modified_ms`."))
}

/// `fs.remove`: one file, or one directory tree.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn remove_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "fs.remove",
        Determinism::Nondeterministic,
        "Remove a file, or a directory tree when `recursive` says so, and report the bytes freed.",
    )?
    .described(
        "A directory needs `recursive=True`; without it the call is `tool.failed` and \
         nothing is removed. The workspace root itself is always refused, because a \
         tool that can remove the root can remove everything.\n\
         \n\
         A name that is a symlink is **unlinked**, and the file it points at is left \
         alone: `remove(\"link\")` where `link -> important.txt` removes the link, \
         not `important.txt`. This is the one capability that resolves the parent \
         directory and not the final component, and it is what makes it possible to \
         remove a link that points outside the workspace. A symlinked *directory* in \
         the path is still refused, because the parent is resolved and proved inside \
         before anything is unlinked.\n\
         \n\
         `fs.delete` is asked about the parent directory on every call, and about the \
         leaf as well when the leaf is not a symlink, so a `Deny` on the parent \
         refuses the call even where a rule allows the leaf. The parent question is \
         the containment proof and cannot be skipped.\n\
         \n\
         The result is `{path, removed, unlinked, bytes}`, where `unlinked` is true \
         when the name was a symlink and only the link went. `fs.remove` is a mutate \
         action: the class default is `ask`, and an `ask` with no client connected is \
         a denial.",
    )
    .parameter(
        "path",
        ValueKind::String,
        "The path, relative to the workspace root.",
    )?
    .optional_parameter(
        "recursive",
        ValueKind::Boolean,
        "Remove a directory and everything under it; false by default.",
    )?
    .returns(
        "dict",
        "`removed`, whether it was `unlinked`, and how many `bytes` were freed.",
    ))
}

/// Declare every `fs` capability on `bridge`, answered by `workspace`.
///
/// The wiring seam the design names: a capability arrives by being declared with
/// a handler, and the determinism declaration above is then the registry's to
/// enforce. One handler per capability, each a thin adapter from the argument
/// object to a typed method, so the checks stay in one place.
///
/// # The correlation id, which the wire fills
///
/// `NativeHandler` is `Fn(&Value, &CallContext) -> Result<Value, ErrorEnvelope>`
/// and `CallContext` carries the cell, not the call: a handler cannot name the
/// frame its answer settles. So a refusal built here leaves `correlation_id`
/// empty, and `replen_kernel`'s supervisor writes it from the `call` frame it is
/// answering, once, for every native namespace. A handler that filled it
/// itself would be a second source for the same fact.
///
/// # Errors
///
/// [`DeclareError::Schema`] when a schema is not a capability declaration or a
/// capability has a schema and no handler, and [`DeclareError::Descriptor`]
/// when the bridge already holds a capability with the same name.
pub fn declare(bridge: &mut Bridge, workspace: &Workspace) -> Result<(), DeclareError> {
    for schema in schemas()? {
        let name = schema.name.clone();
        let handler = handler(&name, workspace.clone()).ok_or_else(|| {
            DeclareError::Schema(SchemaError::Parameter {
                name: name.clone(),
                reason: "has a schema and no handler".to_owned(),
            })
        })?;
        bridge.declare(schema, handler)?;
    }
    bridge.declare_namespace_prompt("fs", MODULE_PROMPT)?;
    Ok(())
}

/// The handler that answers one capability name.
fn handler(name: &str, workspace: Workspace) -> Option<NativeHandler> {
    let refuse = |refusal: Refusal| refusal.envelope();
    Some(match name {
        "fs.read" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("fs.read")));
            }
            let path = text(arguments, "path").map_err(refuse)?;
            let offset = integer(arguments, "offset")
                .map_err(refuse)?
                .unwrap_or(0)
                .try_into()
                .map_err(|_| refuse(Refusal::argument("offset", "it must not be negative")))?;
            let limit = integer(arguments, "limit")
                .map_err(refuse)?
                .map(|value| {
                    usize::try_from(value)
                        .map_err(|_| Refusal::argument("limit", "it must not be negative"))
                })
                .transpose()
                .map_err(refuse)?;
            let encoding = Encoding::parse(text_opt(arguments, "encoding")).map_err(refuse)?;
            workspace
                .read(path, offset, limit, encoding)
                .map_err(refuse)
        }),
        "fs.write" => Box::new(move |arguments: &Value, _context: &CallContext| {
            let path = text(arguments, "path").map_err(refuse)?;
            let body = text(arguments, "text").map_err(refuse)?;
            let create = boolean(arguments, "create")
                .map_err(refuse)?
                .unwrap_or(true);
            let create = if create {
                CreatePolicy::Create
            } else {
                CreatePolicy::MustExist
            };
            workspace.write(path, body, create).map_err(refuse)
        }),
        "fs.edit" => Box::new(move |arguments: &Value, _context: &CallContext| {
            let path = text(arguments, "path").map_err(refuse)?;
            let find = text(arguments, "find").map_err(refuse)?;
            let replace = text(arguments, "replace").map_err(refuse)?;
            let occurrence = integer(arguments, "occurrence")
                .map_err(refuse)?
                .map(|value| {
                    u64::try_from(value)
                        .map_err(|_| Refusal::argument("occurrence", "it must not be negative"))
                })
                .transpose()
                .map_err(refuse)?;
            workspace
                .edit(path, find, replace, occurrence)
                .map_err(refuse)
        }),
        "fs.multi_edit" => Box::new(move |arguments: &Value, _context: &CallContext| {
            let path = text(arguments, "path").map_err(refuse)?;
            let edits = arguments
                .get("edits")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .ok_or_else(|| refuse(Refusal::argument("edits", "it must be a list")))?;
            workspace.multi_edit(path, edits).map_err(refuse)
        }),
        "fs.list" => Box::new(move |arguments: &Value, _context: &CallContext| {
            let path = text(arguments, "path").map_err(refuse)?;
            let max_entries = integer(arguments, "max_entries")
                .map_err(refuse)?
                .map(|value| {
                    usize::try_from(value)
                        .map_err(|_| Refusal::argument("max_entries", "it must not be negative"))
                })
                .transpose()
                .map_err(refuse)?;
            workspace.list(path, max_entries).map_err(refuse)
        }),
        "fs.stat" => Box::new(move |arguments: &Value, _context: &CallContext| {
            let path = text(arguments, "path").map_err(refuse)?;
            workspace.stat(path).map_err(refuse)
        }),
        "fs.remove" => Box::new(move |arguments: &Value, _context: &CallContext| {
            let path = text(arguments, "path").map_err(refuse)?;
            let recursive = boolean(arguments, "recursive")
                .map_err(refuse)?
                .unwrap_or(false);
            let recursion = if recursive {
                Recursion::Recursive
            } else {
                Recursion::Single
            };
            workspace.remove(path, recursion).map_err(refuse)
        }),
        _ => return None,
    })
}

/// A required string argument.
pub(crate) fn text<'a>(arguments: &'a Value, name: &str) -> Result<&'a str, Refusal> {
    text_opt(arguments, name).ok_or_else(|| Refusal::argument(name, "it is required"))
}

/// An optional string argument.
pub(crate) fn text_opt<'a>(arguments: &'a Value, name: &str) -> Option<&'a str> {
    arguments.get(name).and_then(Value::as_str)
}

/// An optional integer argument.
pub(crate) fn integer(arguments: &Value, name: &str) -> Result<Option<i64>, Refusal> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| Refusal::argument(name, "it must be an integer")),
    }
}

/// An optional boolean argument.
pub(crate) fn boolean(arguments: &Value, name: &str) -> Result<Option<bool>, Refusal> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_bool()
            .map(Some)
            .ok_or_else(|| Refusal::argument(name, "it must be true or false")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use crate::replen_kernel::artifact::ArtifactStore;
    use crate::replen_kernel::deadline::Deadline;
    use crate::replen_kernel::protocol::CellStatus;
    use crate::replen_kernel::{CellResult, Kernel, SpawnSpec};
    use crate::replen_permissions::{Pattern, Rule, Scope};
    use crate::replen_testkit::TempDir;

    use crate::replen_tools::format::fixture;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The longest a test waits for a cell or the runtime's handshake.
    const CELL_TIMEOUT: Duration = Duration::from_secs(20);

    /// The checkout's `python/` directory, where the runtime package lives.
    fn python_directory() -> PathBuf {
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-tools"))
            .parent()
            .and_then(std::path::Path::parent)
            .map_or_else(|| PathBuf::from("python"), |root| root.join("python"))
    }

    /// A kernel running the real runtime, rooted in `dir`.
    fn runtime_kernel(dir: &TempDir, out: &str) -> Result<Kernel, Box<dyn std::error::Error>> {
        let mut spec = SpawnSpec::new("python3").cwd(dir.path());
        spec.args = vec!["-m".into(), "replen_runtime".into()];
        spec.env_set
            .push(("PYTHONPATH".into(), python_directory().into_os_string()));
        spec.env_set
            .push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
        spec.stderr_log = dir.join(&format!("{out}.kernel.stderr.log"));
        let store = ArtifactStore::open_in(dir.path(), out)?;
        Ok(Kernel::spawn(
            &spec,
            store,
            None,
            Deadline::after(CELL_TIMEOUT),
        )?)
    }

    /// A workspace with every mutate action allowed, so a test is about the
    /// filesystem and not about the policy.
    fn workspace(dir: &TempDir) -> Result<Workspace, Box<dyn std::error::Error>> {
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsEdit,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsDelete,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                // The write path runs the project's formatter, which is a
                // `proc.exec` call like any other. Allowing it here keeps a
                // filesystem test about the filesystem.
                Rule::new(
                    Action::ProcExec,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        Ok(Workspace::open(dir.path())?
            .with_policy(policy)
            // These tests are about the filesystem, not about what a language
            // server thinks of it. Detaching the client keeps them hermetic -
            // no PATH probe, no host config - and still exercises the shape a
            // write returns, because a detached check is a typed `unavailable`
            // and not a missing member.
            .without_lsp())
    }

    /// The default attachment is the process-wide client, and two workspaces
    /// over one root share it.
    ///
    /// X7.7b's anti-thrash invariant: a write asks the same client the daemon
    /// declares for `ai.lsp`, so a diagnostic cannot start a server the idle
    /// reaper has just stopped. Every other test in this module detaches the
    /// client with [`Workspace::without_lsp`] to stay hermetic - no `PATH`
    /// probe, no host config - which would leave the default itself
    /// unexercised. This is the test that fails when the default becomes a
    /// fresh client per call, the exact failure mode the invariant names.
    #[test]
    fn a_workspace_attaches_the_process_wide_client_by_default() -> TestResult {
        let dir = TempDir::new("fs-lsp-shared")?;
        let first = Workspace::open(dir.path())?;
        let client = first
            .lsp()
            .ok_or("the default attachment resolves to the shared cache")?;
        let shared = crate::replen_lsp::Lsp::shared(dir.path())?;
        assert!(
            Arc::ptr_eq(&client, &shared),
            "the default is the process-wide client, not a private one: a \
             private client per call is a second backend lifecycle, and it \
             starts a server the idle reaper just stopped"
        );
        let second = Workspace::open(dir.path())?;
        let again = second.lsp().ok_or("the second workspace has one too")?;
        assert!(
            Arc::ptr_eq(&client, &again),
            "two workspaces over one root share one client, so one idle reaper \
             governs both"
        );
        Ok(())
    }

    /// The witness for R2.22: a refusal the broker made is the answer the cell
    /// receives, with the call's own correlation id, and the kernel survives it.
    ///
    /// A test at the `Workspace` would prove the formatter. This one runs a real
    /// interpreter through the real supervisor and the real bridge, and reads
    /// the cell's own stdout: the four lines below exist only if the denial
    /// crossed as `permission.denied` instead of a refused return frame.
    #[test]
    fn fs_a_denied_read_reaches_the_cell_as_permission_denied() -> TestResult {
        let dir = TempDir::new("fs-denied-cell")?;
        std::fs::write(dir.join("secret.txt"), b"secret")?;
        std::fs::write(dir.join("public.txt"), b"allowed")?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsRead,
                Pattern::glob("secret.txt")?,
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &workspace)?;
        let mut kernel = runtime_kernel(&dir, "out")?;

        // One cell makes both calls: the denied one first, and an allowed one
        // after it in the same interpreter. The cell's own stdout is the
        // witness. A denial that never reached it would be a refused frame,
        // and the kernel would be gone before the allowed read ran.
        let code = r"try:
    ai.fs.read(path='secret.txt')
    stderr.write('the read was not refused' + chr(10))
except ai.CapabilityError as error:
    for line in (error.code, error.message, error.correlation_id, error.details['action']):
        stderr.write(str(line) + chr(10))
    stderr.flush()
ai.fs.read(path='public.txt')['text']
";
        let outcome = kernel.execute_with(code, Deadline::after(CELL_TIMEOUT), &mut bridge)?;
        assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
        assert_eq!(outcome.calls, 2, "the cell made both calls");
        assert!(!kernel.is_closed(), "a refusal is not a teardown");

        let printed = std::fs::read_to_string(&outcome.stderr.path)?;
        let lines: Vec<&str> = printed.lines().collect();
        assert_eq!(lines.len(), 4, "{printed}");
        assert_eq!(lines[0], "permission.denied");
        // The refusal names the capability and the rule's layer: the difference
        // between "denied" and an answer a model can act on.
        assert!(lines[1].contains("fs.read"), "{}", lines[1]);
        assert!(lines[1].contains("secret.txt"), "{}", lines[1]);
        assert!(lines[1].contains("denied by workspace"), "{}", lines[1]);
        assert_eq!(
            lines[2], "call-1",
            "the refusal carries the call it answers"
        );
        assert_eq!(lines[3], "fs.read");

        // The success path is carried by the same mechanism: the second call
        // in the same cell returned its value, which only happens when the
        // return frame is keyed by the id the runtime wrote.
        assert_eq!(
            match &outcome.result {
                CellResult::Inline(text) => text.as_str(),
                other => return Err(format!("expected an inline result, got {other:?}").into()),
            },
            "'allowed'"
        );

        // The denial did not close the kernel: the next cell answers.
        let next = kernel.execute_with("1 + 1", Deadline::after(CELL_TIMEOUT), &mut bridge)?;
        assert_eq!(next.status, CellStatus::Ok, "{next:?}");
        assert_eq!(
            match &next.result {
                CellResult::Inline(text) => text.as_str(),
                other => return Err(format!("expected an inline result, got {other:?}").into()),
            },
            "2"
        );
        assert_eq!(bridge.calls(), 2, "the two calls came through the bridge");
        drop(kernel);
        Ok(())
    }

    /// One `fs.*` call through a real bridge, from the test's cell.
    fn fs_call(
        bridge: &mut Bridge,
        context: &CallContext,
        cell: &crate::replen_kernel::protocol::CellId,
        call_name: &str,
        capability: &str,
        arguments: Value,
    ) -> Result<Value, ErrorEnvelope> {
        let id = crate::replen_kernel::protocol::CallId::new(call_name)
            .unwrap_or_else(|error| unreachable!("the test's call id is valid: {error}"));
        bridge.call(
            &crate::replen_kernel::protocol::CallEvent {
                id: cell.clone(),
                call: id,
                capability: capability.to_owned(),
                arguments,
                background: false,
            },
            context,
        )
    }

    #[test]
    fn fs_a_skill_read_is_named_and_confined_to_the_skill() -> TestResult {
        let dir = TempDir::new("fs-skill-read")?;
        let workspace_root = dir.join("workspace");
        std::fs::create_dir(&workspace_root)?;
        let skill = dir.join("skills/alpha");
        std::fs::create_dir_all(skill.join("references"))?;
        std::fs::create_dir_all(skill.join("assets"))?;
        std::fs::write(skill.join("references/guide.md"), b"REFERENCE BYTES\n")?;
        std::fs::write(skill.join("assets/template.txt"), b"ASSET BYTES\n")?;
        std::fs::write(skill.join("SKILL.toml"), b"[skill]\nname = \"alpha\"\n")?;
        // A reference that resolves outside the skill's root, and a file the
        // same walk reaches by its in-tree name. Both are refused; the second
        // one is the case a lexical `starts_with` on the spec would miss.
        std::fs::write(dir.join("outside.txt"), b"OUTSIDE BYTES\n")?;
        std::os::unix::fs::symlink(dir.join("outside.txt"), skill.join("references/escape.md"))?;

        let workspace = Workspace::open(&workspace_root)?.with_skill_root("alpha", &skill)?;
        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &workspace)?;
        let cell = crate::replen_kernel::protocol::CellId::new("cell-1")?;
        let context = CallContext::new(
            cell.clone(),
            Deadline::after(Duration::from_secs(5)),
            Arc::new(crate::replen_kernel::capability::CallCancels::new()),
        );

        // The one spelling the prompt and the tool must agree on.
        assert_eq!(
            skill_spec("alpha", Path::new("references/guide.md")),
            "skill:alpha/references/guide.md"
        );

        let guide = fs_call(
            &mut bridge,
            &context,
            &cell,
            "call-1",
            "fs.read",
            json!({"path": "skill:alpha/references/guide.md"}),
        )?;
        assert_eq!(guide["text"], "REFERENCE BYTES\n");
        let asset = fs_call(
            &mut bridge,
            &context,
            &cell,
            "call-2",
            "fs.read",
            json!({"path": "skill:alpha/assets/template.txt"}),
        )?;
        assert_eq!(asset["text"], "ASSET BYTES\n");

        // Every path outside the two disclosed directories is a typed refusal,
        // including the `..` spelling and a link that resolves out of the root.
        for (index, spec) in [
            "skill:alpha/SKILL.toml",
            "skill:alpha/references/../SKILL.toml",
            "skill:alpha/references/escape.md",
        ]
        .iter()
        .enumerate()
        {
            let refusal = fs_call(
                &mut bridge,
                &context,
                &cell,
                &format!("call-{}", index + 3),
                "fs.read",
                json!({"path": spec}),
            )
            .err()
            .ok_or_else(|| format!("`{spec}` was read"))?;
            assert_eq!(refusal.code, ErrorCode::PathInvalid, "{spec}: {refusal:?}");
        }

        // An uninstalled name is not a path-shaped question.
        let unknown = fs_call(
            &mut bridge,
            &context,
            &cell,
            "call-6",
            "fs.read",
            json!({"path": "skill:beta/references/guide.md"}),
        )
        .err()
        .ok_or("an uninstalled skill was read")?;
        assert_eq!(unknown.code, ErrorCode::PathNotFound);

        // The scheme is read-only: a write through it is refused and the file
        // keeps its bytes.
        let write = fs_call(
            &mut bridge,
            &context,
            &cell,
            "call-7",
            "fs.write",
            json!({"path": "skill:alpha/references/guide.md", "text": "PWNED\n"}),
        )
        .err()
        .ok_or("a skill resource was written through the skill scheme")?;
        assert_eq!(write.code, ErrorCode::PathInvalid);
        assert_eq!(
            std::fs::read_to_string(skill.join("references/guide.md"))?,
            "REFERENCE BYTES\n"
        );
        Ok(())
    }

    #[test]
    fn fs_a_skill_read_refuses_a_root_file_named_like_a_kind_directory() -> TestResult {
        let dir = TempDir::new("fs-skill-root-file")?;
        let workspace_root = dir.join("workspace");
        std::fs::create_dir(&workspace_root)?;
        let skill = dir.join("skills/alpha");
        std::fs::create_dir_all(&skill)?;
        // Regular files, not directories. The bare spec `skill:alpha/references`
        // resolves to one component; it must not be read as the directory's
        // contents just because the first component matches.
        std::fs::write(skill.join("references"), b"ROOT REFERENCES FILE\n")?;
        std::fs::write(skill.join("assets"), b"ROOT ASSETS FILE\n")?;
        let workspace = Workspace::open(&workspace_root)?.with_skill_root("alpha", &skill)?;

        for spec in ["skill:alpha/references", "skill:alpha/assets"] {
            let refusal = workspace
                .read(spec, 0, None, Encoding::Utf8)
                .err()
                .ok_or_else(|| format!("`{spec}` read a root file as the kind directory"))?;
            println!("{spec}: {}", refusal.message());
            assert_eq!(refusal.code(), ErrorCode::PathInvalid, "{spec}: {refusal}");
            assert!(
                refusal.message().contains("not the directory itself"),
                "{spec}: {refusal}"
            );

            let refused = workspace
                .stat(spec)
                .err()
                .ok_or_else(|| format!("`{spec}` described a root file as the kind directory"))?;
            println!("fs.stat {spec}: {}", refused.message());
            assert_eq!(refused.code(), ErrorCode::PathInvalid, "{spec}: {refused}");
        }
        Ok(())
    }

    #[test]
    fn fs_a_skill_read_is_asked_of_the_fs_read_policy() -> TestResult {
        let dir = TempDir::new("fs-skill-policy")?;
        let workspace_root = dir.join("workspace");
        std::fs::create_dir(&workspace_root)?;
        let skill = dir.join("skills/alpha");
        std::fs::create_dir_all(skill.join("references"))?;
        std::fs::write(skill.join("references/guide.md"), b"REFERENCE BYTES\n")?;
        std::fs::write(skill.join("references/notes.md"), b"NOTES BYTES\n")?;

        // The broker sees the path relative to the skill directory, which is
        // the spelling a policy rule uses for one skill resource.
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsRead,
                Pattern::glob("references/guide.md")?,
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        let workspace = Workspace::open(&workspace_root)?
            .with_policy(policy)
            .with_skill_root("alpha", &skill)?;

        let denied = workspace
            .read("skill:alpha/references/guide.md", 0, None, Encoding::Utf8)
            .err()
            .ok_or("a policy-denied skill reference was read")?;
        assert_eq!(denied.code(), ErrorCode::PermissionDenied);

        // The rule names one file, so its neighbour is still allowed: the
        // skill's declared permissions are not a blanket grant either way.
        let allowed = workspace.read("skill:alpha/references/notes.md", 0, None, Encoding::Utf8)?;
        assert_eq!(allowed["text"], "NOTES BYTES\n");
        Ok(())
    }

    #[test]
    fn fs_a_read_is_bounded_by_the_slice_cap() -> TestResult {
        let dir = TempDir::new("fs-read")?;
        let workspace = workspace(&dir)?;
        // Three distinct regions, so two slices are two different bytes and a
        // hash comparison says something.
        let body = format!(
            "{}{}{}",
            "a".repeat(TAIL_CAP_BYTES),
            "b".repeat(TAIL_CAP_BYTES),
            "c".repeat(TAIL_CAP_BYTES)
        );
        std::fs::write(dir.join("big.txt"), &body)?;

        let first = workspace.read("big.txt", 0, None, Encoding::Utf8)?;
        assert_eq!(first["length"], TAIL_CAP_BYTES);
        assert_eq!(first["bytes"], body.len());
        assert_eq!(first["truncated"], true);
        // The whole file never comes back: the slice is the cap, and the file is
        // three times it.
        let text = first["text"].as_str().ok_or("the slice must be text")?;
        assert_eq!(text.chars().count(), TAIL_CAP_BYTES);
        assert!(text.chars().all(|character| character == 'a'));

        // The next slice is a different slice, which is how a caller pages.
        let second = workspace.read("big.txt", TAIL_CAP_BYTES as u64, None, Encoding::Utf8)?;
        assert_eq!(second["offset"], TAIL_CAP_BYTES);
        assert_ne!(first["hash"], second["hash"]);
        let text = second["text"].as_str().ok_or("the slice must be text")?;
        assert!(text.chars().all(|character| character == 'b'));

        // And a limit above the cap is refused rather than clamped, so the
        // caller is told the cap instead of silently receiving less.
        let refused = workspace.read("big.txt", 0, Some(TAIL_CAP_BYTES + 1), Encoding::Utf8);
        let refusal = refused.err().ok_or("a limit above the cap was accepted")?;
        assert_eq!(refusal.code(), ErrorCode::ToolInvalidArgument);
        assert!(
            refusal.message().contains("4096"),
            "the refusal names the cap: {}",
            refusal.message()
        );
        Ok(())
    }

    #[test]
    fn fs_a_hardlink_to_a_denied_file_is_refused() -> TestResult {
        let dir = TempDir::new("fs-hardlink")?;
        std::fs::create_dir(dir.join("public"))?;
        std::fs::write(dir.join("secret.txt"), b"SECRET\n")?;
        std::fs::write(dir.join("public/plain.txt"), b"plain\n")?;
        std::fs::hard_link(dir.join("secret.txt"), dir.join("public/hard.txt"))?;

        // The premise: one inode, two names, and an ordinary open reaches the
        // denied bytes. The read is the probe; the names and the inode are the
        // evidence that a path resolver cannot tell the two apart.
        let named = std::fs::metadata(dir.join("secret.txt"))?;
        let aliased = std::fs::metadata(dir.join("public/hard.txt"))?;
        println!(
            "secret.txt: inode {}, nlink {}; public/hard.txt: inode {}, nlink {}",
            named.ino(),
            named.nlink(),
            aliased.ino(),
            aliased.nlink()
        );
        assert_eq!(named.ino(), aliased.ino(), "the fixture is not one inode");
        assert_eq!(named.nlink(), 2, "the fixture has one name");
        assert_eq!(
            std::fs::read_to_string(dir.join("public/hard.txt"))?,
            "SECRET\n"
        );

        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsRead,
                    Pattern::glob("secret.txt")?,
                    Decision::Deny,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsDelete,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);

        // A single-named public file is unaffected.
        let plain = workspace.read("public/plain.txt", 0, None, Encoding::Utf8)?;
        assert_eq!(plain["text"], "plain\n");

        // The hardlinked name is refused, and the refusal quotes the path and
        // the count rather than saying "denied".
        let refusal = workspace
            .read("public/hard.txt", 0, None, Encoding::Utf8)
            .err()
            .ok_or("the hardlink read reached the denied file")?;
        println!("fs.read on public/hard.txt: {refusal}");
        assert_eq!(refusal.code(), ErrorCode::PathInvalid);
        assert_eq!(refusal.details()["resource"], "public/hard.txt");
        assert_eq!(refusal.details()["links"], 2);
        assert!(
            refusal.message().contains("2 names"),
            "the refusal does not quote the link count: {}",
            refusal.message()
        );

        // The denied name reports its rule, not the link: the policy was not
        // preempted by a fact about the inode.
        let denied = workspace
            .read("secret.txt", 0, None, Encoding::Utf8)
            .err()
            .ok_or("the denied name was read")?;
        assert_eq!(denied.code(), ErrorCode::PermissionDenied);

        // `stat` asks `fs.read` for the path, so it inherits the refusal; it
        // returns no bytes, and the resource is still not one name.
        let stat = workspace
            .stat("public/hard.txt")
            .err()
            .ok_or("stat described the hardlink")?;
        assert_eq!(stat.code(), ErrorCode::PathInvalid);

        // `remove` acts on the name, not on the inode, so it can unlink the
        // extra name; the denied file keeps its bytes.
        workspace.remove("public/hard.txt", Recursion::Single)?;
        assert_eq!(std::fs::read_to_string(dir.join("secret.txt"))?, "SECRET\n");
        let missing = workspace
            .read("public/hard.txt", 0, None, Encoding::Utf8)
            .err()
            .ok_or("the removed name was read")?;
        assert_eq!(missing.code(), ErrorCode::PathNotFound);

        Ok(())
    }

    /// A write and an edit through a hardlinked name are refused after the
    /// policy allows the name, because both rewrite the shared inode in place.
    /// The refusal comes before the bytes are opened, so an edit cannot quote
    /// them either, and `remove` still unlinks the alias.
    #[test]
    fn fs_a_hardlink_is_refused_for_write_and_edit_and_still_removable() -> TestResult {
        let dir = TempDir::new("fs-hardlink-write")?;
        std::fs::create_dir(dir.join("public"))?;
        std::fs::write(dir.join("secret.txt"), b"SECRET\n")?;
        std::fs::hard_link(dir.join("secret.txt"), dir.join("public/hard.txt"))?;
        let workspace = workspace(&dir)?;

        // The premise: this is a real hardlink, so a plain write would reach
        // the denied bytes.
        assert_eq!(
            std::fs::metadata(dir.join("public/hard.txt"))?.nlink(),
            2,
            "the fixture is not a hardlink"
        );

        let refused = workspace
            .write("public/hard.txt", "PWNED\n", CreatePolicy::MustExist)
            .err()
            .ok_or("fs.write wrote through the hardlink")?;
        println!("fs.write on public/hard.txt: {refused}");
        assert_eq!(refused.code(), ErrorCode::PathInvalid);
        assert_eq!(refused.details()["resource"], "public/hard.txt");
        assert_eq!(refused.details()["links"], 2);
        assert!(
            !refused.message().contains("SECRET"),
            "the refusal carries the denied bytes: {}",
            refused.message()
        );
        assert_eq!(std::fs::read_to_string(dir.join("secret.txt"))?, "SECRET\n");

        let refused = workspace
            .edit("public/hard.txt", "SECRET", "PWNED", None)
            .err()
            .ok_or("fs.edit edited through the hardlink")?;
        println!("fs.edit on public/hard.txt: {refused}");
        assert_eq!(refused.code(), ErrorCode::PathInvalid);
        assert_eq!(refused.details()["links"], 2);
        assert!(
            !refused.message().contains("SECRET"),
            "the refusal carries the denied bytes: {}",
            refused.message()
        );
        assert_eq!(std::fs::read_to_string(dir.join("secret.txt"))?, "SECRET\n");

        let refused = workspace
            .multi_edit(
                "public/hard.txt",
                &[json!({"find": "SECRET", "replace": "PWNED"})],
            )
            .err()
            .ok_or("fs.multi_edit edited through the hardlink")?;
        assert_eq!(refused.code(), ErrorCode::PathInvalid);
        assert!(!refused.message().contains("SECRET"));
        assert_eq!(std::fs::read_to_string(dir.join("secret.txt"))?, "SECRET\n");

        // A single-named file is unaffected: a write replaces it and a new
        // file can be created.
        workspace.write("public/plain.txt", "plain\n", CreatePolicy::Create)?;
        workspace.write("public/plain.txt", "plain 2\n", CreatePolicy::MustExist)?;
        assert_eq!(
            std::fs::read_to_string(dir.join("public/plain.txt"))?,
            "plain 2\n"
        );

        // `remove` acts on the name and is the remedy; the denied file keeps
        // its bytes and its remaining name.
        workspace.remove("public/hard.txt", Recursion::Single)?;
        assert_eq!(std::fs::read_to_string(dir.join("secret.txt"))?, "SECRET\n");
        assert_eq!(std::fs::metadata(dir.join("secret.txt"))?.nlink(), 1);
        Ok(())
    }

    #[test]
    fn fs_a_parent_traversal_is_refused() -> TestResult {
        let outer = TempDir::new("fs-traversal")?;
        let root = outer.join("workspace");
        std::fs::create_dir_all(&root)?;
        // The file exists, one level above the root: a lexical check that merely
        // joined the two would find it.
        std::fs::write(outer.join("secret.txt"), b"outside")?;
        let workspace = Workspace::open(&root)?;

        let containment = workspace.containment("../secret.txt");
        assert!(containment.is_no(), "{containment}");
        assert_eq!(containment.witness(), Some("../secret.txt"));

        let refused = workspace.read("../secret.txt", 0, None, Encoding::Utf8);
        let refusal = refused.err().ok_or("a traversal was read")?;
        assert_eq!(refusal.code(), ErrorCode::PathOutsideWorkspace);
        assert_eq!(refusal.details()["resource"], "../secret.txt");
        Ok(())
    }

    #[test]
    fn fs_a_session_http_body_is_not_a_cell_resource() -> TestResult {
        let dir = TempDir::new("fs-session-http")?;
        let root = dir.path().join("workspace");
        std::fs::create_dir_all(root.join(".replen/sessions/s1/http/run"))?;
        std::fs::write(
            root.join(".replen/sessions/s1/http/run/body-0.bin"),
            b"secret",
        )?;
        std::fs::create_dir_all(root.join(".replen/sessions/s1/tmp"))?;
        std::fs::write(root.join(".replen/sessions/s1/tmp/ok.txt"), b"ok")?;
        let workspace = Workspace::open(&root)?;

        let refused = workspace
            .authorize(Action::FsRead, ".replen/sessions/s1/http/run/body-0.bin")
            .err()
            .ok_or("a session request body was authorized")?;
        assert_eq!(refused.code(), ErrorCode::PermissionDenied);
        assert!(
            refused.message().contains("request bodies"),
            "{}",
            refused.message()
        );

        let refused = workspace
            .list(".replen/sessions/s1/http", None)
            .err()
            .ok_or("a session http directory was listed")?;
        assert_eq!(refused.code(), ErrorCode::PermissionDenied);

        // The session temp and the rest of the workspace stay readable.
        workspace.authorize(Action::FsRead, ".replen/sessions/s1/tmp/ok.txt")?;

        // A link that spells something else and resolves here is refused after
        // resolution, not by the spelling.
        std::os::unix::fs::symlink(root.join(".replen/sessions/s1/http"), root.join("link"))?;
        let refused = workspace
            .authorize(Action::FsRead, "link/run/body-0.bin")
            .err()
            .ok_or("a linked session body was authorized")?;
        assert_eq!(refused.code(), ErrorCode::PermissionDenied);
        Ok(())
    }

    #[test]
    fn fs_a_symlink_out_of_the_workspace_is_refused() -> TestResult {
        let outer = TempDir::new("fs-symlink")?;
        let root = outer.join("workspace");
        std::fs::create_dir_all(&root)?;
        let outside = outer.join("outside.txt");
        std::fs::write(&outside, b"a secret")?;
        // A file that looks inside and resolves outside: the case a prefix check
        // on the written path gets wrong.
        std::os::unix::fs::symlink(&outside, root.join("link.txt"))?;
        let workspace = Workspace::open(&root)?;

        let containment = workspace.containment("link.txt");
        assert!(containment.is_no(), "{containment}");
        assert!(
            containment
                .witness()
                .is_some_and(|witness| witness.starts_with(root.to_string_lossy().as_ref())),
            "the witness is the name that was measured: {containment}"
        );

        let refused = workspace.read("link.txt", 0, None, Encoding::Utf8);
        let refusal = refused.err().ok_or("a symlink escape was read")?;
        assert_eq!(refusal.code(), ErrorCode::PathOutsideWorkspace);
        assert!(
            refusal.message().contains("outside the workspace root"),
            "{}",
            refusal.message()
        );
        // The proof that matters: the call returned no value at all, so the
        // bytes behind the link never came back, and they are not quoted in the
        // refusal either.
        assert!(
            !refusal.message().contains("a secret"),
            "the refusal must not quote the bytes it refused to read"
        );
        Ok(())
    }

    #[test]
    fn fs_a_dangling_symlink_that_points_out_is_refused() -> TestResult {
        let outer = TempDir::new("fs-dangling")?;
        let root = outer.join("workspace");
        std::fs::create_dir_all(&root)?;
        // The target does not exist, so `canonicalize` fails on it. A check that
        // fell back to the written name would call this contained; the resource
        // resolver reads the link instead.
        std::os::unix::fs::symlink(outer.join("not-created"), root.join("evil"))?;
        let workspace = Workspace::open(&root)?;

        let containment = workspace.containment("evil");
        assert!(containment.is_no(), "{containment}");
        let refused = workspace.write("evil", "planted", CreatePolicy::Create);
        let refusal = refused.err().ok_or("a dangling escape was written")?;
        assert_eq!(refusal.code(), ErrorCode::PathOutsideWorkspace);
        assert!(
            !outer.join("not-created").exists(),
            "the write must not have created the file it pointed at"
        );
        Ok(())
    }

    #[test]
    fn fs_an_absolute_path_outside_the_root_is_refused() -> TestResult {
        let dir = TempDir::new("fs-absolute")?;
        let workspace = workspace(&dir)?;
        let containment = workspace.containment("/etc/hostname");
        assert!(containment.is_no(), "{containment}");
        let refused = workspace.read("/etc/hostname", 0, None, Encoding::Utf8);
        let refusal = refused.err().ok_or("an absolute escape was read")?;
        assert_eq!(refusal.code(), ErrorCode::PathOutsideWorkspace);
        Ok(())
    }

    #[test]
    fn fs_a_tilde_is_a_name_and_is_not_expanded() -> TestResult {
        let dir = TempDir::new("fs-tilde")?;
        let workspace = workspace(&dir)?;
        // A directory literally named `~` inside the workspace. A capability
        // that expanded `~` would read the user's home directory instead, so the
        // assertion is that the name is taken literally.
        std::fs::create_dir(dir.join("~"))?;
        std::fs::write(dir.join("~").join("notes.txt"), b"inside the tilde")?;

        let read = workspace.read("~/notes.txt", 0, None, Encoding::Utf8)?;
        assert_eq!(read["text"], "inside the tilde");
        assert_eq!(read["path"], "~/notes.txt");

        // And a tilde path with nothing behind it is not found inside the
        // workspace, which is what proves the home directory was never consulted.
        let refused = workspace.read("~/missing.txt", 0, None, Encoding::Utf8);
        let refusal = refused.err().ok_or("a missing tilde path was read")?;
        assert_eq!(refusal.code(), ErrorCode::PathNotFound);
        Ok(())
    }

    #[test]
    fn fs_a_path_that_cannot_be_resolved_is_refused_not_guessed() -> TestResult {
        let dir = TempDir::new("fs-cycle")?;
        let workspace = workspace(&dir)?;
        // A cycle: the resolver cannot say where the name points, so containment
        // is `Unknown` and the call is refused. The alternative - treating the
        // written name as contained - is the escape this check exists to stop.
        std::os::unix::fs::symlink("b", dir.join("a"))?;
        std::os::unix::fs::symlink("a", dir.join("b"))?;

        let containment = workspace.containment("a");
        assert!(
            matches!(containment, Containment::Unknown { .. }),
            "{containment}"
        );
        assert_eq!(containment.as_str(), "unknown");
        let refused = workspace.read("a", 0, None, Encoding::Utf8);
        let refusal = refused.err().ok_or("an unresolvable path was read")?;
        assert_eq!(refusal.code(), ErrorCode::PathInvalid);
        assert!(
            refusal.message().contains("cannot be resolved"),
            "{}",
            refusal.message()
        );
        Ok(())
    }

    #[test]
    fn fs_roots_allow_workspace_and_session_temp_and_read_assets() -> TestResult {
        let workspace_dir = TempDir::new("fs-roots-workspace")?;
        let temp_dir = TempDir::new("fs-roots-temp")?;
        let asset_dir = TempDir::new("fs-roots-assets")?;
        std::fs::create_dir_all(workspace_dir.join("sub"))?;
        std::fs::write(workspace_dir.join("sub/workspace.txt"), b"workspace")?;
        std::fs::write(temp_dir.join("scratch.txt"), b"scratch")?;
        std::fs::write(asset_dir.join("asset.txt"), b"asset")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(asset_dir.join("asset.txt"), workspace_dir.join("link.txt"))?;
        let workspace = Workspace::open(workspace_dir.path())?
            .with_session_temp(temp_dir.path())?
            .with_read_root(asset_dir.path())?;

        assert_eq!(
            workspace.read("sub/workspace.txt", 0, None, Encoding::Utf8)?["text"],
            "workspace"
        );
        assert_eq!(
            workspace.read(
                &temp_dir.join("scratch.txt").display().to_string(),
                0,
                None,
                Encoding::Utf8
            )?["text"],
            "scratch"
        );
        assert_eq!(
            workspace.read(
                &asset_dir.join("asset.txt").display().to_string(),
                0,
                None,
                Encoding::Utf8
            )?["text"],
            "asset"
        );

        // The read root is not writable, and neither is an asset reached through
        // a link planted in the workspace.
        let denied = workspace
            .write(
                &asset_dir.join("asset.txt").display().to_string(),
                "changed",
                CreatePolicy::MustExist,
            )
            .err()
            .ok_or("a read root was writable")?;
        assert_eq!(denied.code(), ErrorCode::PermissionDenied);
        let linked = workspace
            .write("link.txt", "changed", CreatePolicy::MustExist)
            .err()
            .ok_or("a link into a read root was writable")?;
        assert_eq!(linked.code(), ErrorCode::PermissionDenied);

        // The session temp is writable like the workspace.
        workspace.write(
            &temp_dir.join("scratch.txt").display().to_string(),
            "changed",
            CreatePolicy::MustExist,
        )?;
        workspace.write("sub/new.txt", "new", CreatePolicy::Create)?;

        // A sibling outside both roots is refused.
        let outside = TempDir::new("fs-roots-outside")?;
        let denied = workspace
            .read(
                &outside.join("secret.txt").display().to_string(),
                0,
                None,
                Encoding::Utf8,
            )
            .err()
            .ok_or("a path outside every root was readable")?;
        assert_eq!(denied.code(), ErrorCode::PathOutsideWorkspace);
        Ok(())
    }

    #[test]
    fn fs_a_denied_action_is_refused_before_the_syscall() -> TestResult {
        let dir = TempDir::new("fs-denied")?;
        std::fs::write(dir.join("notes.md"), b"content")?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsWrite,
                Pattern::exact("notes.md"),
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let read = workspace.read("notes.md", 0, None, Encoding::Utf8)?;
        assert_eq!(read["text"], "content");

        let refused = workspace.write("notes.md", "changed", CreatePolicy::Create);
        let refusal = refused
            .err()
            .ok_or("a denied write reached the filesystem")?;
        assert_eq!(refusal.code(), ErrorCode::PermissionDenied);
        assert_eq!(
            std::fs::read(dir.join("notes.md"))?,
            b"content",
            "the file must be untouched"
        );
        Ok(())
    }

    #[test]
    fn fs_an_edit_preserves_crlf() -> TestResult {
        let dir = TempDir::new("fs-crlf")?;
        let workspace = workspace(&dir)?;
        let original = "alpha\r\nbeta\r\ngamma\r\n";
        std::fs::write(dir.join("crlf.txt"), original)?;

        // The caller writes `\n`, as a Python string does.
        let diff = workspace.edit("crlf.txt", "beta", "BETA", None)?;
        assert_eq!(diff["line"], 2);
        assert_eq!(diff["column"], 1);
        assert_eq!(diff["removed"], json!(["beta"]));
        assert_eq!(diff["added"], json!(["BETA"]));

        let after = String::from_utf8(std::fs::read(dir.join("crlf.txt"))?)?;
        assert_eq!(
            after, "alpha\r\nBETA\r\ngamma\r\n",
            "every terminator must still be CRLF"
        );
        assert_eq!(after.matches('\n').count(), 3);
        assert_eq!(after.matches("\r\n").count(), 3);
        Ok(())
    }

    #[test]
    fn fs_a_multi_line_edit_of_a_crlf_file_stays_crlf() -> TestResult {
        let dir = TempDir::new("fs-crlf-multi")?;
        let workspace = workspace(&dir)?;
        std::fs::write(dir.join("a.txt"), "one\r\ntwo\r\nthree\r\n")?;

        // A replacement that spans lines, written with `\n` by the caller.
        workspace.edit("a.txt", "two\nthree", "2\n3", None)?;
        let after = String::from_utf8(std::fs::read(dir.join("a.txt"))?)?;
        assert_eq!(after, "one\r\n2\r\n3\r\n");
        assert!(
            !after.replace("\r\n", "").contains('\n'),
            "no bare LF may remain: {after:?}"
        );
        Ok(())
    }

    #[test]
    fn fs_an_ambiguous_edit_changes_nothing() -> TestResult {
        let dir = TempDir::new("fs-ambiguous")?;
        let workspace = workspace(&dir)?;
        std::fs::write(dir.join("a.txt"), "x\nx\n")?;

        let refused = workspace.edit("a.txt", "x", "y", None);
        let refusal = refused.err().ok_or("an ambiguous edit was applied")?;
        assert_eq!(refusal.code(), ErrorCode::ToolFailed);
        assert!(
            refusal.message().contains("occurs 2 times"),
            "{}",
            refusal.message()
        );
        assert_eq!(std::fs::read(dir.join("a.txt"))?, b"x\nx\n");

        // Naming the occurrence is how a caller picks one.
        workspace.edit("a.txt", "x", "y", Some(2))?;
        assert_eq!(std::fs::read(dir.join("a.txt"))?, b"x\ny\n");

        // And an occurrence past the matches is refused rather than quietly
        // falling back to the one that does exist.
        let refused = workspace.edit("a.txt", "y", "z", Some(2));
        let refusal = refused
            .err()
            .ok_or("an out-of-range occurrence was accepted")?;
        assert_eq!(refusal.code(), ErrorCode::ToolInvalidArgument);
        assert_eq!(std::fs::read(dir.join("a.txt"))?, b"x\ny\n");
        Ok(())
    }

    #[test]
    fn fs_a_multi_edit_is_all_or_nothing() -> TestResult {
        let dir = TempDir::new("fs-multi")?;
        let workspace = workspace(&dir)?;
        std::fs::write(dir.join("a.txt"), "alpha beta gamma\n")?;

        let applied = workspace.multi_edit(
            "a.txt",
            &[
                json!({"find": "alpha", "replace": "A"}),
                json!({"find": "gamma", "replace": "G"}),
            ],
        )?;
        assert_eq!(applied["edits"], 2);
        assert_eq!(std::fs::read(dir.join("a.txt"))?, b"A beta G\n");

        // The second edit does not match, so the first must not land either.
        let refused = workspace.multi_edit(
            "a.txt",
            &[
                json!({"find": "beta", "replace": "B"}),
                json!({"find": "nothing", "replace": "N"}),
            ],
        );
        let refusal = refused.err().ok_or("a failing multi-edit was applied")?;
        assert_eq!(refusal.code(), ErrorCode::ToolFailed);
        assert_eq!(
            std::fs::read(dir.join("a.txt"))?,
            b"A beta G\n",
            "the file must be untouched"
        );
        Ok(())
    }

    #[test]
    fn fs_a_listing_is_sorted_and_bounded() -> TestResult {
        let dir = TempDir::new("fs-list")?;
        let workspace = workspace(&dir)?;
        for name in ["c.txt", "a.txt", "b.txt"] {
            std::fs::write(dir.join(name), b"")?;
        }
        std::fs::create_dir(dir.join("z-dir"))?;

        let listed = workspace.list(".", None)?;
        let names: Vec<&str> = listed["entries"]
            .as_array()
            .ok_or("entries must be a list")?
            .iter()
            .filter_map(|entry| entry["name"].as_str())
            .collect();
        assert_eq!(names, vec!["a.txt", "b.txt", "c.txt", "z-dir"]);
        assert_eq!(listed["count"], 4);
        assert_eq!(listed["truncated"], false);

        // The bound is honoured, and says so.
        let bounded = workspace.list(".", Some(2))?;
        assert_eq!(bounded["count"], 2);
        assert_eq!(bounded["truncated"], true);

        // A missing directory is "not created yet", not "malformed path";
        // stat already reports path.not_found for the same name, and list
        // must agree so callers can branch on the code.
        let missing = workspace.list("missing-dir", None);
        assert_eq!(
            missing.err().map(|refusal| refusal.code()),
            Some(ErrorCode::PathNotFound)
        );
        let not_dir = workspace.list("a.txt", None);
        assert_eq!(
            not_dir.err().map(|refusal| refusal.code()),
            Some(ErrorCode::PathInvalid)
        );
        Ok(())
    }

    #[test]
    fn fs_stat_and_remove_report_what_they_did() -> TestResult {
        let dir = TempDir::new("fs-stat")?;
        let workspace = workspace(&dir)?;
        std::fs::write(dir.join("a.txt"), b"12345")?;

        let stat = workspace.stat("a.txt")?;
        assert_eq!(stat["kind"], "file");
        assert_eq!(stat["bytes"], 5);

        // A link inside the workspace is described by its target: the path is
        // resolved before it is measured, which is why `kind` is never
        // `symlink` here.
        std::fs::write(dir.join("target.txt"), b"abc")?;
        std::os::unix::fs::symlink(dir.join("target.txt"), dir.join("link.txt"))?;
        let linked = workspace.stat("link.txt")?;
        assert_eq!(linked["kind"], "file");
        assert_eq!(linked["bytes"], 3);
        assert_eq!(linked["path"], "target.txt", "the resolved spelling");

        let removed = workspace.remove("a.txt", Recursion::Single)?;
        assert_eq!(removed["removed"], true);
        assert_eq!(removed["unlinked"], false);
        assert_eq!(removed["bytes"], 5);
        assert!(!dir.join("a.txt").exists());

        // A directory needs `recursive`, and the refusal leaves it alone.
        std::fs::create_dir(dir.join("tree"))?;
        std::fs::write(dir.join("tree").join("f"), b"xy")?;
        let refused = workspace.remove("tree", Recursion::Single);
        let refusal = refused
            .err()
            .ok_or("a directory was removed without recursive")?;
        assert_eq!(refusal.code(), ErrorCode::ToolFailed);
        assert!(dir.join("tree").exists());
        let removed = workspace.remove("tree", Recursion::Recursive)?;
        assert_eq!(removed["bytes"], 2);
        assert!(!dir.join("tree").exists());

        // The root is never removable.
        let refused = workspace.remove(".", Recursion::Recursive);
        let refusal = refused.err().ok_or("the workspace root was removed")?;
        assert_eq!(refusal.code(), ErrorCode::PathInvalid);
        assert!(dir.path().exists());
        Ok(())
    }

    #[test]
    fn fs_removing_a_symlink_unlinks_it_and_keeps_its_target() -> TestResult {
        let dir = TempDir::new("fs-unlink")?;
        let workspace = workspace(&dir)?;
        std::fs::write(dir.join("important.txt"), b"keep me")?;
        std::os::unix::fs::symlink(dir.join("important.txt"), dir.join("link.txt"))?;

        let removed = workspace.remove("link.txt", Recursion::Single)?;
        assert_eq!(removed["removed"], true);
        assert_eq!(removed["unlinked"], true);
        assert!(!dir.join("link.txt").exists(), "the link must be gone");
        assert_eq!(
            std::fs::read(dir.join("important.txt"))?,
            b"keep me",
            "the file the caller never named must survive"
        );
        Ok(())
    }

    #[test]
    fn fs_removing_a_link_that_points_out_of_the_workspace_is_allowed() -> TestResult {
        let outer = TempDir::new("fs-unlink-escape")?;
        let root = outer.join("workspace");
        std::fs::create_dir_all(&root)?;
        let outside = outer.join("outside.txt");
        std::fs::write(&outside, b"not ours")?;
        std::os::unix::fs::symlink(&outside, root.join("escape"))?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsDelete,
                Pattern::any(),
                Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        let workspace = Workspace::open(&root)?.with_policy(policy);

        // The link cannot be read, and it can be removed: unlinking it is the
        // one operation that makes the escape go away, and it touches no file
        // outside the root.
        assert_eq!(
            workspace
                .read("escape", 0, None, Encoding::Utf8)
                .err()
                .map(|refusal| refusal.code()),
            Some(ErrorCode::PathOutsideWorkspace)
        );
        let removed = workspace.remove("escape", Recursion::Single)?;
        assert_eq!(removed["unlinked"], true);
        assert!(!root.join("escape").exists());
        assert_eq!(std::fs::read(&outside)?, b"not ours");
        Ok(())
    }

    #[test]
    fn fs_a_symlinked_directory_in_the_path_is_still_refused() -> TestResult {
        let outer = TempDir::new("fs-unlink-linkdir")?;
        let root = outer.join("workspace");
        std::fs::create_dir_all(&root)?;
        let elsewhere = outer.join("elsewhere");
        std::fs::create_dir_all(&elsewhere)?;
        std::fs::write(elsewhere.join("passwd"), b"root:x:0:0")?;
        // The escape that unlinking the leaf would open if the parent were not
        // resolved: `linkdir` points out, and `linkdir/passwd` names a real file
        // outside the workspace.
        std::os::unix::fs::symlink(&elsewhere, root.join("linkdir"))?;
        let workspace = Workspace::open(&root)?;

        let refused = workspace.remove("linkdir/passwd", Recursion::Single);
        let refusal = refused
            .err()
            .ok_or("a file behind a symlinked directory was removed")?;
        assert_eq!(refusal.code(), ErrorCode::PathOutsideWorkspace);
        assert_eq!(
            std::fs::read(elsewhere.join("passwd"))?,
            b"root:x:0:0",
            "nothing outside the workspace may be touched"
        );
        Ok(())
    }

    #[test]
    fn fs_a_symlink_leaf_behind_a_symlinked_directory_is_refused() -> TestResult {
        // The parent check on its own. The leaf here *is* a symlink, so the
        // later `authorize` on the leaf never runs - a symlink is unlinked
        // without its target being resolved - and the only thing between this
        // call and an unlink outside the workspace is the parent resolution
        // above it. A test with a regular leaf would stay green with that
        // check deleted, because the leaf check catches it; this one does not.
        let outer = TempDir::new("fs-unlink-linkdir-leaf")?;
        let root = outer.join("workspace");
        std::fs::create_dir_all(&root)?;
        let elsewhere = outer.join("elsewhere");
        std::fs::create_dir_all(&elsewhere)?;
        let target = outer.join("target.txt");
        std::fs::write(&target, b"still here")?;
        // `elsewhere/link` is the entry that would be unlinked: it lives
        // outside the workspace, and `linkdir/link` spells it from inside.
        std::os::unix::fs::symlink(&target, elsewhere.join("link"))?;
        std::os::unix::fs::symlink(&elsewhere, root.join("linkdir"))?;
        let workspace = Workspace::open(&root)?;

        let refused = workspace.remove("linkdir/link", Recursion::Single);
        let refusal = refused
            .err()
            .ok_or("a symlink behind a symlinked directory was unlinked")?;
        assert_eq!(refusal.code(), ErrorCode::PathOutsideWorkspace);
        assert_eq!(
            std::fs::read_link(elsewhere.join("link"))?,
            target,
            "the entry outside the workspace must still be there"
        );
        Ok(())
    }

    #[test]
    fn fs_every_capability_declares_itself_nondeterministic() -> TestResult {
        // The registry runs a deterministic capability twice and memoizes it by
        // its arguments. A filesystem answer depends on a tree the arguments do
        // not name, so a memo would serve the bytes from before an edit. The
        // declaration says so for every capability here, and the next test
        // drives the consequence through a real bridge.
        let schemas = schemas()?;
        assert_eq!(schemas.len(), 7);
        for schema in &schemas {
            assert_eq!(
                schema.determinism,
                Determinism::Nondeterministic,
                "`{}` touches a tree its arguments do not name",
                schema.name
            );
            assert!(
                schema.docstring.len() > schema.summary.len(),
                "{}",
                schema.name
            );
            assert!(!schema.returns_doc.is_empty(), "{}", schema.name);
        }
        Ok(())
    }

    #[test]
    fn fs_a_read_after_an_edit_sees_the_new_bytes() -> TestResult {
        let dir = TempDir::new("fs-stale")?;
        let workspace = workspace(&dir)?;
        std::fs::write(dir.join("a.txt"), b"before\n")?;

        let mut bridge = Bridge::new()?;
        declare(&mut bridge, &workspace)?;

        let deadline =
            crate::replen_kernel::deadline::Deadline::after(std::time::Duration::from_secs(5));
        let context = CallContext::new(
            crate::replen_kernel::protocol::CellId::new("cell-1")?,
            deadline,
            std::sync::Arc::new(crate::replen_kernel::capability::CallCancels::new()),
        );
        let cell = crate::replen_kernel::protocol::CellId::new("cell-1")?;

        let mut first_call = crate::replen_kernel::protocol::CallEvent {
            id: cell,
            call: crate::replen_kernel::protocol::CallId::new("call-1")?,
            capability: "fs.read".to_owned(),
            arguments: json!({"path": "a.txt"}),
            background: false,
        };
        let first = bridge.call(&first_call, &context)?;
        assert_eq!(first["text"], "before\n");

        first_call.call = crate::replen_kernel::protocol::CallId::new("call-2")?;
        first_call.capability = "fs.edit".to_owned();
        first_call.arguments = json!({"path": "a.txt", "find": "before", "replace": "after"});
        bridge.call(&first_call, &context)?;

        first_call.call = crate::replen_kernel::protocol::CallId::new("call-3")?;
        first_call.capability = "fs.read".to_owned();
        first_call.arguments = json!({"path": "a.txt"});
        let second = bridge.call(&first_call, &context)?;
        assert_eq!(
            second["text"], "after\n",
            "a memoized read would have returned the pre-edit bytes"
        );
        Ok(())
    }

    // --------------------------------------------- formatting after a write

    const FORMAT_WRITTEN: &str = "fn main() {\n    let answer = 42;\n}\n";
    const FORMATTED: &str = "fn main() {\n  let answer = 42;\n}\n";

    #[test]
    fn fs_write_creates_missing_parent_directories() -> TestResult {
        let dir = TempDir::new("fs-write-parents")?;
        let workspace = workspace(&dir)?;
        let result = workspace.write("nested/new/file.txt", "hello\n", CreatePolicy::Create)?;
        assert_eq!(result["created"], true);
        assert_eq!(
            std::fs::read_to_string(dir.join("nested/new/file.txt"))?,
            "hello\n"
        );
        let refused = workspace.write("never/deep/file.txt", "no", CreatePolicy::MustExist);
        assert!(refused.is_err(), "create=false must not create directories");
        assert!(!dir.join("never").exists());
        Ok(())
    }

    #[test]
    fn fs_a_formatter_that_fails_leaves_the_write_alone() -> TestResult {
        let dir = TempDir::new("fs-format-fails")?;
        let table = fixture::table(
            &dir,
            "clobber.sh",
            fixture::CLOBBER_AND_FAIL,
            "rust",
            &["rs"],
        )?;
        let workspace = workspace(&dir)?.with_formatters(table);
        let result = workspace.write("main.rs", FORMAT_WRITTEN, CreatePolicy::Create)?;
        assert_eq!(result["formatted"], false);
        assert!(
            result.get("changed").is_none(),
            "a formatter that ran no pass has no change to report"
        );
        let reason = result["reason"].as_str().ok_or("a reason is required")?;
        assert!(reason.contains("exited with 3"), "{reason}");
        assert!(
            reason.contains("refused: not valid rust"),
            "the formatter's stderr reaches the model: {reason}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("main.rs"))?,
            FORMAT_WRITTEN,
            "the formatter's partial write is rolled back"
        );
        assert_eq!(
            result["hash"],
            crate::replen_tools::fs::hash(FORMAT_WRITTEN.as_bytes())
        );
        // The write succeeded: this is a degradation, not a refusal.
        assert_eq!(result["created"], true);
        Ok(())
    }

    #[test]
    fn fs_a_write_formats_and_says_what_moved() -> TestResult {
        let dir = TempDir::new("fs-format-write")?;
        let table = fixture::table(&dir, "indent.sh", fixture::INDENT, "rust", &["rs"])?;
        let workspace = workspace(&dir)?.with_formatters(table);
        let neighbour = "fn untouched() {\n    let x = 1;\n}\n";
        std::fs::write(dir.join("b.rs"), neighbour)?;
        let result = workspace.write("main.rs", FORMAT_WRITTEN, CreatePolicy::Create)?;
        assert_eq!(result["formatted"], true, "{result}");
        assert_eq!(result["changed"], true, "{result}");
        assert_eq!(result["language"], "rust");
        assert_eq!(result["program"], "/bin/sh", "{result}");
        assert_eq!(result["diff"]["line"], 2);
        assert_eq!(result["diff"]["removed"][0], "    let answer = 42;");
        assert_eq!(result["diff"]["added"][0], "  let answer = 42;");
        assert_eq!(result["bytes"], FORMATTED.len());
        assert_eq!(
            result["hash"],
            crate::replen_tools::fs::hash(FORMATTED.as_bytes())
        );
        assert_eq!(std::fs::read_to_string(dir.join("main.rs"))?, FORMATTED);
        assert_eq!(
            std::fs::read_to_string(dir.join("b.rs"))?,
            neighbour,
            "a file the call did not write is never touched"
        );
        Ok(())
    }

    #[test]
    fn fs_a_formatter_that_truncates_leaves_the_write_alone() -> TestResult {
        let dir = TempDir::new("fs-format-truncate")?;
        let table = fixture::table(&dir, "truncate.sh", fixture::TRUNCATE, "rust", &["rs"])?;
        let workspace = workspace(&dir)?.with_formatters(table);
        let result = workspace.write("main.rs", FORMAT_WRITTEN, CreatePolicy::Create)?;
        assert_eq!(result["formatted"], false);
        let reason = result["reason"].as_str().ok_or("a reason is required")?;
        assert!(reason.contains("empty"), "{reason}");
        assert_eq!(
            std::fs::read_to_string(dir.join("main.rs"))?,
            FORMAT_WRITTEN,
            "a formatter that exits 0 and truncates is not allowed to keep it"
        );
        Ok(())
    }

    #[test]
    fn fs_a_read_never_runs_the_formatter() -> TestResult {
        let dir = TempDir::new("fs-format-read")?;
        let marker = dir.join("formatter-ran");
        let body = format!("#!/bin/sh\n: > '{}'\n", marker.display());
        let table = fixture::table(&dir, "mark.sh", &body, "rust", &["rs"])?;
        let workspace = workspace(&dir)?.with_formatters(table);
        std::fs::write(dir.join("a.rs"), FORMAT_WRITTEN)?;
        let result = workspace.read("a.rs", 0, None, Encoding::Utf8)?;
        assert_eq!(result["text"], FORMAT_WRITTEN);
        assert!(
            !marker.exists(),
            "a read must not start the write path's formatter"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("a.rs"))?,
            FORMAT_WRITTEN,
            "a read of an unformatted file leaves it alone"
        );
        Ok(())
    }

    #[test]
    fn fs_a_missing_formatter_is_not_a_write_failure() -> TestResult {
        let dir = TempDir::new("fs-format-missing")?;
        let empty: &'static [Formatter] = Box::leak(Vec::new().into_boxed_slice());
        let workspace = workspace(&dir)?.with_formatters(empty);
        let written = "print('hi')\n";
        let result = workspace.write("tool.py", written, CreatePolicy::Create)?;
        assert_eq!(result["formatted"], false);
        assert_eq!(result["reason"], "no formatter for python");
        assert_eq!(result["created"], true);
        assert_eq!(result["bytes"], written.len());
        assert_eq!(std::fs::read_to_string(dir.join("tool.py"))?, written);
        Ok(())
    }

    #[test]
    fn fs_an_edit_is_formatted_after_it_lands() -> TestResult {
        let dir = TempDir::new("fs-format-edit")?;
        let table = fixture::table(&dir, "indent.sh", fixture::INDENT, "rust", &["rs"])?;
        let workspace = workspace(&dir)?.with_formatters(table);
        std::fs::write(dir.join("main.rs"), "fn main() {\n    let answer = 0;\n}\n")?;
        let result = workspace.edit("main.rs", "0", "42", None)?;
        assert_eq!(result["formatted"], true, "{result}");
        assert_eq!(result["changed"], true, "{result}");
        assert_eq!(
            std::fs::read_to_string(dir.join("main.rs"))?,
            "fn main() {\n  let answer = 42;\n}\n"
        );
        // The edit's own diff still names the replacement it applied.
        assert_eq!(result["removed"], json!(["0"]));
        assert_eq!(result["added"], json!(["42"]));
        assert_eq!(result["program"], "/bin/sh", "{result}");
        Ok(())
    }

    #[test]
    fn fs_a_multi_edit_formats_and_states_the_formatters_diff() -> TestResult {
        let dir = TempDir::new("fs-format-multi-edit")?;
        let table = fixture::table(&dir, "indent.sh", fixture::INDENT, "rust", &["rs"])?;
        let workspace = workspace(&dir)?.with_formatters(table);
        std::fs::write(dir.join("main.rs"), "fn main() {\n    let answer = 0;\n}\n")?;
        let result = workspace.multi_edit("main.rs", &[json!({"find": "0", "replace": "42"})])?;
        assert_eq!(result["formatted"], true, "{result}");
        assert_eq!(result["changed"], true, "{result}");
        assert_eq!(result["language"], "rust");
        assert_eq!(result["program"], "/bin/sh", "{result}");
        assert_eq!(result["diff"]["line"], 2, "{result}");
        assert_eq!(result["diff"]["removed"][0], "    let answer = 42;");
        assert_eq!(result["diff"]["added"][0], "  let answer = 42;");
        assert_eq!(
            std::fs::read_to_string(dir.join("main.rs"))?,
            "fn main() {\n  let answer = 42;\n}\n"
        );

        // The edit and the formatter each state a `display.diff` fact: the
        // edit's hunk names the replacement, the formatter's names the
        // indentation it applied. A multi_edit that formatted without the
        // fact, or reported the fact without formatting, fails here. The third
        // fact is X7.7b's: the language server's check of the written file, and
        // this workspace detached the client, so the check says so rather than
        // claiming the file is clean.
        let (facts, refused) =
            crate::replen_kernel::display::facts_for_call("fs.multi_edit", &result);
        assert_eq!(refused, 0);
        assert_eq!(
            facts.len(),
            3,
            "the edit, the formatter and the check each state a fact: {facts:?}"
        );
        assert_eq!(facts[0].kind(), "diff");
        assert_eq!(facts[0].data()["hunks"][0]["removed"][0], "0");
        assert_eq!(facts[1].kind(), "diff");
        assert_eq!(facts[1].data()["path"], "main.rs");
        assert_eq!(facts[1].data()["hunks"][0]["line"], 2);
        assert_eq!(
            facts[1].data()["hunks"][0]["removed"][0],
            "    let answer = 42;"
        );
        assert_eq!(
            facts[1].data()["hunks"][0]["added"][0],
            "  let answer = 42;"
        );
        assert_eq!(facts[2].kind(), "diagnostics");
        assert_eq!(facts[2].data()["state"], "unavailable");
        assert_eq!(facts[2].data()["code"], "lsp-no-client");
        Ok(())
    }

    /// Every write-shaped schema tells the model what its `diagnostics` member
    /// can say, and what its absence means.
    ///
    /// The review found the three schemas silent about the member, so a model
    /// reading `help()` could not interpret a `.txt` write that carried none:
    /// "no member" and "no problem" are the same shape to a reader who was
    /// never told. The three states and the absence are the whole vocabulary,
    /// so all four are asserted by name.
    #[test]
    fn the_write_schemas_name_the_diagnostics_member_and_its_states() -> TestResult {
        for schema in [write_schema()?, edit_schema()?, multi_edit_schema()?] {
            let doc = &schema.docstring;
            assert!(
                doc.contains("`diagnostics`"),
                "{} never names the member: {doc}",
                schema.name
            );
            for state in ["`settled`", "`pending`", "`unavailable`"] {
                assert!(
                    doc.contains(state),
                    "{} never names the {state} state",
                    schema.name
                );
            }
            assert!(
                doc.contains("no language this build can name"),
                "{} never says what an absent member means: {doc}",
                schema.name
            );
        }
        Ok(())
    }
}
