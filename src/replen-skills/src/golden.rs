//! A captured example, redacted, becomes a golden test.
//!
//! A skill written in a session has evidence the session produced: a tool call,
//! the arguments it was given and the result it returned. That example is worth
//! more than a hand-written test, because it is what actually happened. It is
//! also a leak: the arguments name the caller's files, the result quotes the
//! caller's data, and either can carry a credential.
//!
//! So an example is not stored. It is *redacted* and then *rendered*:
//!
//! ```text
//! captured Example  --redact-->  Golden  --render-->  test_golden_<label>.py
//! ```
//!
//! [`Example::redact`] consumes the example and returns a [`Golden`], and the
//! only writer in this module writes a [`Golden`]. There is no path from a raw
//! example to a file, which is what makes "it never stores the unredacted value"
//! a fact about the types rather than a promise.
//!
//! # One redactor
//!
//! This module holds no credential pattern. Redaction is [`crate::replen_errors::Redact`],
//! the seam this crate already uses for outbound strings, and every caller passes
//! `crate::replen_secrets::Redactor::redact` (or `crate::replen_secrets::redact`) as a closure. A
//! second list of what a token looks like would be the second secrets
//! implementation this repository keeps refusing, and it would drift from the
//! first the day a provider changed its prefix.
//!
//! What the credential filter does not own is a *path*. `replen-secrets` masks
//! credentials; `/home/someone/notes.md` is not a credential and no filter
//! touches it. So the work is split along that line: the caller's home directory
//! is substituted with [`HOME`], and any other home-rooted absolute path that
//! survives is [`GoldenError::Uncertifiable`].
//!
//! # A value that cannot be certified refuses the example
//!
//! A field is certified when, after the filter ran, it carries no home-rooted
//! absolute path and the filter finds nothing new in it when run a second time.
//! An argument the session resolved as a credential is held to one more rule:
//! the filter must have changed it, because a credential that came back
//! untouched is a credential the filter did not know about.
//!
//! A field that fails any of these tests is refused, and the refusal names the
//! example and the field - never the value, because a refusal that quotes the
//! secret is the leak it was refusing.
//!
//! The example is then gone: [`Example::redact`] took it by value, and the
//! refusal carries no copy of it.
//!
//! # A golden test compares shape, not values
//!
//! The rendered test replays the call with the redacted arguments and compares
//! the *shape* of the result - its keys and its types, with no value in it -
//! against the shape of the captured result. That is the only comparison the
//! redaction leaves intact: a value was replaced, so a value can no longer be
//! compared, and the shape is exactly what survived.
//!
//! The test imports the skill's own module and the standard library and nothing
//! else, so it runs in the clean room with no session state
//! ([`crate::replen_skills::cleanroom`]).
//!
//! # `synthetic` is never claimed as `captured`
//!
//! A skill with no captured example has a [`Suite`] of hand-written tests, and
//! every one of them is labelled [`Provenance::Synthetic`] - in each result and
//! in the manifest the authoring surface reports. The only constructor that
//! produces [`Provenance::Captured`] is [`Suite::with_golden`], and its argument
//! is a [`Golden`], which only a redacted [`Example`] can produce. A suite
//! cannot claim to be captured without holding an example that was captured.

use core::fmt;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::replen_errors::Redact;

use crate::replen_skills::cleanroom::RoomResult;

/// What the caller's home directory becomes.
///
/// `$HOME` rather than a marker: the rendered test is read by a person, and a
/// path that says "somewhere under the caller's home" is more useful than one
/// that says "redacted".
pub const HOME: &str = "$HOME";

/// The roots a home directory lives under, each ending in a separator.
///
/// This is a *path* vocabulary, not a credential one: it is the half of the
/// redaction that `replen-secrets` does not own. The separator is load-bearing -
/// `/home/` must not match `/homepage` - and `/root/` names the root user's
/// home rather than the filesystem root.
const HOME_ROOTS: &[&str] = &["/home/", "/Users/", "/root/", "C:\\Users\\"];

/// The prefix every rendered test file carries.
///
/// The clean room collects a `.py` file whose name starts with `test_`, so the
/// prefix is what makes the rendered file a test at all.
const TEST_PREFIX: &str = "test_golden_";

/// Where a test came from.
///
/// The two words are the vocabulary the manifest and every result use, and there
/// is no third one: a test either replays a captured example or it was written
/// by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Provenance {
    /// The test replays an example a session captured, after redaction.
    Captured,
    /// The test was written by hand. It proves the skill, not the session.
    Synthetic,
}

impl Provenance {
    /// The word the manifest and each result carry.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Captured => "captured",
            Self::Synthetic => "synthetic",
        }
    }
}

impl fmt::Display for Provenance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One test in a suite: its name and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuiteTest {
    name: String,
    provenance: Provenance,
}

impl SuiteTest {
    /// The Python function's name, as the clean room reports it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Where the test came from.
    #[must_use]
    pub const fn provenance(&self) -> Provenance {
        self.provenance
    }
}

/// The tests one skill ships.
///
/// A suite is built from the tests that were written by hand
/// ([`Suite::synthetic`]) and the golden tests that were captured
/// ([`Suite::with_golden`]). Nothing else adds a test, which is what keeps
/// [`Provenance::Captured`] reachable only from a [`Golden`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suite {
    tests: Vec<SuiteTest>,
}

impl Suite {
    /// The suite of a skill that ships no captured example.
    ///
    /// Every test named here is [`Provenance::Synthetic`], because that is what
    /// a test written without an example is. No argument changes it: the only
    /// way to a captured label is [`Suite::with_golden`].
    pub fn synthetic<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let tests = names
            .into_iter()
            .map(|name| SuiteTest {
                name: name.into(),
                provenance: Provenance::Synthetic,
            })
            .collect();
        Self { tests }
    }

    /// Add one redacted golden test, labelled [`Provenance::Captured`].
    ///
    /// The name is the one the rendered file declares, so a result the clean
    /// room reports for it matches without a second mapping.
    #[must_use]
    pub fn with_golden(mut self, golden: &Golden) -> Self {
        self.tests.push(SuiteTest {
            name: golden.test_name().to_owned(),
            provenance: Provenance::Captured,
        });
        self
    }

    /// The suite's provenance: `captured` when it holds at least one golden
    /// test, `synthetic` otherwise.
    ///
    /// A hand-written test inside a captured suite keeps its own
    /// [`Provenance::Synthetic`] label; this answers for the suite, and
    /// [`Suite::label`] answers for one result.
    #[must_use]
    pub fn provenance(&self) -> Provenance {
        if self
            .tests
            .iter()
            .any(|test| test.provenance == Provenance::Captured)
        {
            Provenance::Captured
        } else {
            Provenance::Synthetic
        }
    }

    /// Every test, in the order it was added.
    #[must_use]
    pub fn tests(&self) -> &[SuiteTest] {
        &self.tests
    }

    /// Label one clean-room result.
    ///
    /// A result whose name the suite does not know is labelled
    /// [`Provenance::Synthetic`]: an unclaimed test never claims to be captured,
    /// and a suite that has lost track of a file is not evidence of anything
    /// else.
    #[must_use]
    pub fn label<'a>(&self, result: &'a RoomResult) -> Labelled<'a> {
        let reported = result
            .name()
            .rsplit_once("::")
            .map_or_else(|| result.name(), |(_, function)| function);
        let provenance = self
            .tests
            .iter()
            .find(|test| test.name == reported || test.name == result.name())
            .map_or(Provenance::Synthetic, |test| test.provenance);
        Labelled { result, provenance }
    }

    /// What the authoring surface reports about this suite.
    #[must_use]
    pub fn manifest(&self) -> Manifest {
        Manifest {
            provenance: self.provenance(),
            tests: self.tests.clone(),
        }
    }
}

/// One clean-room result, labelled with where its test came from.
#[derive(Debug)]
pub struct Labelled<'a> {
    result: &'a RoomResult,
    provenance: Provenance,
}

impl Labelled<'_> {
    /// Where the test came from.
    #[must_use]
    pub const fn provenance(&self) -> Provenance {
        self.provenance
    }

    /// The result as one line: its name, its provenance and its status.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "{} [{}] {}",
            self.result.name(),
            self.provenance,
            self.result.status().as_str()
        )
    }
}

/// The tests a skill declares, as the authoring surface reports them.
///
/// It is a report, not a declaration section: `SKILL.toml` refuses an unknown
/// key, so a provenance written into the file would be a key no reader reads.
/// The report is what `validate` and `test` print, and what the promotion
/// decision is taken against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    provenance: Provenance,
    tests: Vec<SuiteTest>,
}

impl Manifest {
    /// The suite's provenance.
    #[must_use]
    pub const fn provenance(&self) -> Provenance {
        self.provenance
    }

    /// Every test the suite declares.
    #[must_use]
    pub fn tests(&self) -> &[SuiteTest] {
        &self.tests
    }
}

impl fmt::Display for Manifest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "tests = {}, provenance = \"{}\"",
            self.tests.len(),
            self.provenance
        )
    }
}

/// One argument the captured call was given.
///
/// `credential` records what the session already knew: this argument was a value
/// the broker resolved, so the filter must recognise it. It is not a guess about
/// a value's shape - the module has no such list - it is a fact the capture
/// carries.
struct Argument {
    name: String,
    value: String,
    credential: bool,
}

/// A tool call a session captured, before redaction.
///
/// It is deliberately not `Clone` and its [`fmt::Debug`] prints no value: the
/// example exists between the capture and the redaction and nowhere else. The
/// only way out of it is [`Example::redact`], which consumes it.
pub struct Example {
    label: String,
    call: String,
    arguments: Vec<Argument>,
    result: String,
}

impl Example {
    /// A captured call to `call`, named `label`.
    ///
    /// `call` is the manifest's tool spelling, `module:attribute`, because the
    /// rendered test imports that module and calls that attribute.
    #[must_use]
    pub fn new(label: impl Into<String>, call: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            call: call.into(),
            arguments: Vec::new(),
            result: String::new(),
        }
    }

    /// One argument the call was given.
    #[must_use]
    pub fn with_argument(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.arguments.push(Argument {
            name: name.into(),
            value: value.into(),
            credential: false,
        });
        self
    }

    /// One argument that carried a credential the session resolved.
    ///
    /// The redaction must change it. A value the filter leaves untouched is a
    /// credential the filter did not know about, and the example is refused
    /// rather than stored with it in place.
    #[must_use]
    pub fn with_credential(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.arguments.push(Argument {
            name: name.into(),
            value: value.into(),
            credential: true,
        });
        self
    }

    /// The result the call returned, as the JSON text the harness carried.
    #[must_use]
    pub fn with_result(mut self, result: impl Into<String>) -> Self {
        self.result = result.into();
        self
    }

    /// The example's name.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Redact the example and render the golden test it becomes.
    ///
    /// `filter` is the one redactor: `crate::replen_secrets::Redactor::redact` at every
    /// call site. `home` is the caller's home directory, substituted with
    /// [`HOME`]; passing `None` means the caller has no home to substitute, and
    /// then every home-rooted path in the example is refused rather than kept.
    ///
    /// # Errors
    ///
    /// [`GoldenError::Uncertifiable`] when a field carries a home-rooted path
    /// the module cannot account for, or when the filter is still finding
    /// something in its own output. [`GoldenError::Call`] when `call` is not
    /// `module:attribute`.
    pub fn redact(self, filter: &dyn Redact, home: Option<&Path>) -> Result<Golden, GoldenError> {
        let Self {
            label,
            call,
            arguments,
            result,
        } = self;
        let (module, function) = split_call(&call).ok_or_else(|| GoldenError::Call {
            example: label.clone(),
            call: call.clone(),
        })?;
        let mut redacted = Vec::with_capacity(arguments.len());
        for argument in arguments {
            let field = format!("arguments.{}", argument.name);
            let credential = if argument.credential {
                CredentialStatus::Credential
            } else {
                CredentialStatus::Plain
            };
            let value = certify(&label, &field, &argument.value, filter, home, credential)?;
            redacted.push((argument.name, value));
        }
        let result = certify(
            &label,
            "result",
            &result,
            filter,
            home,
            CredentialStatus::Plain,
        )?;
        let test = test_name(&label);
        let source = render(&label, &test, &module, &function, &redacted, &result);
        Ok(Golden {
            label,
            call,
            test,
            source,
        })
    }
}

impl fmt::Debug for Example {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Example({:?}, {} arguments, {} result bytes)",
            self.label,
            self.arguments.len(),
            self.result.len()
        )
    }
}

/// A captured example after redaction: the golden test it became.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Golden {
    label: String,
    call: String,
    test: String,
    source: String,
}

impl Golden {
    /// The example's name.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The `module:attribute` call the test replays.
    #[must_use]
    pub fn call(&self) -> &str {
        &self.call
    }

    /// The Python function the test declares.
    #[must_use]
    pub fn test_name(&self) -> &str {
        &self.test
    }

    /// The file the test lives in, as the clean room's pattern collects it.
    #[must_use]
    pub fn file_name(&self) -> String {
        format!("{}.py", self.test)
    }

    /// The rendered Python.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Write the test into `directory` and return its path.
    ///
    /// # Errors
    ///
    /// [`GoldenError::Write`] when the file cannot be written.
    pub fn write(&self, directory: &Path) -> Result<PathBuf, GoldenError> {
        let path = directory.join(self.file_name());
        fs::write(&path, &self.source).map_err(|source| GoldenError::Write {
            path: path.clone(),
            source,
        })?;
        Ok(path)
    }
}

/// Why an example was refused, or a golden test could not be written.
#[derive(Debug)]
pub enum GoldenError {
    /// A field survived the redaction with a value the module cannot certify.
    ///
    /// The refusal names the example and the field, and never the value: the
    /// value is the thing that must not be stored, so it is not stored in the
    /// refusal either.
    Uncertifiable {
        /// The example's name.
        example: String,
        /// The field that could not be certified, such as `result`.
        field: String,
        /// What the module saw, in the vocabulary it can name.
        what: &'static str,
    },
    /// The captured call is not `module:attribute`.
    Call {
        /// The example's name.
        example: String,
        /// The call as captured.
        call: String,
    },
    /// The rendered test could not be written.
    Write {
        /// The path that was written.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
}

impl GoldenError {
    /// The stable code from `docs/errors.md`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Uncertifiable { .. } | Self::Call { .. } => "schema.invalid",
            Self::Write { .. } => "internal.unexpected",
        }
    }

    /// The error class, as `docs/errors.md` defines it.
    #[must_use]
    pub const fn class(&self) -> &'static str {
        match self {
            Self::Uncertifiable { .. } | Self::Call { .. } => "terminal",
            Self::Write { .. } => "needs-human",
        }
    }
}

impl fmt::Display for GoldenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uncertifiable {
                example,
                field,
                what,
            } => write!(
                f,
                "the captured example `{example}` is refused: `{field}` carries {what} after \
                 redaction, so the example cannot be certified and is not stored"
            ),
            Self::Call { example, call } => write!(
                f,
                "the captured example `{example}` names the call `{call}`, which is not a \
                 `module:attribute` tool entry"
            ),
            Self::Write { path, source } => write!(
                f,
                "the golden test could not be written to {}: {source}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for GoldenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Write { source, .. } => Some(source),
            Self::Uncertifiable { .. } | Self::Call { .. } => None,
        }
    }
}

/// Redact one field and refuse it when the result cannot be certified.
#[derive(Clone, Copy)]
enum CredentialStatus {
    Plain,
    Credential,
}

fn certify(
    example: &str,
    field: &str,
    text: &str,
    filter: &dyn Redact,
    home: Option<&Path>,
    credential: CredentialStatus,
) -> Result<String, GoldenError> {
    let substituted = substitute_home(text, home);
    let redacted = filter.redact(&substituted);
    if HOME_ROOTS.iter().any(|root| redacted.contains(root)) {
        return Err(GoldenError::Uncertifiable {
            example: example.to_owned(),
            field: field.to_owned(),
            what: "an absolute path into a user's home directory",
        });
    }
    if matches!(credential, CredentialStatus::Credential) && redacted == substituted {
        return Err(GoldenError::Uncertifiable {
            example: example.to_owned(),
            field: field.to_owned(),
            what: "a credential the filter left in place",
        });
    }
    if filter.redact(&redacted) != redacted {
        return Err(GoldenError::Uncertifiable {
            example: example.to_owned(),
            field: field.to_owned(),
            what: "a value the filter is still finding after it ran",
        });
    }
    Ok(redacted)
}

/// Replace the caller's home directory with [`HOME`].
///
/// A path that is a prefix of a longer name is not a directory - `/home/ann`
/// must not rewrite `/home/anna` - so the character after the match must end the
/// path or be a separator.
fn substitute_home(text: &str, home: Option<&Path>) -> String {
    let Some(home) = home else {
        return text.to_owned();
    };
    let root = home.to_string_lossy();
    if root.is_empty() || root == "/" {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(root.as_ref()) {
        let after = &rest[index + root.len()..];
        out.push_str(&rest[..index]);
        let boundary = after
            .chars()
            .next()
            .is_none_or(|next| matches!(next, '/' | '\\'));
        if boundary {
            out.push_str(HOME);
        } else {
            out.push_str(root.as_ref());
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Split the manifest's tool spelling into its module and its attribute.
fn split_call(call: &str) -> Option<(String, String)> {
    let (module, function) = call.split_once(':')?;
    let module = module.trim();
    let function = function.trim();
    let identifier = |text: &str| {
        !text.is_empty()
            && !text.starts_with(|character: char| character.is_ascii_digit())
            && text
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
    };
    if !identifier(module) || !identifier(function) {
        return None;
    }
    Some((module.to_owned(), function.to_owned()))
}

/// The Python function name a label becomes.
fn test_name(label: &str) -> String {
    let body: String = label
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("{TEST_PREFIX}{body}")
}

/// Render the Python a [`Golden`] holds.
fn render(
    label: &str,
    test: &str,
    module: &str,
    function: &str,
    arguments: &[(String, String)],
    result: &str,
) -> String {
    let call = render_arguments(arguments);
    format!(
        "\"\"\"The golden test `{label}`, replayed from a captured example.

The example was redacted before it was stored: every value below is a
placeholder, so this test compares the shape of the result and never a value.
It imports the skill's module and the standard library and nothing else, so it
runs in the clean room with no session state.
\"\"\"

import json

from {module} import {function}

CAPTURED_RESULT = {captured}


def _shape(value, at=\"\"):
    \"\"\"The shape of `value`: its keys and its types, with no value in it.\"\"\"
    if isinstance(value, dict):
        shape = [at + \":dict\"]
        for key in sorted(value):
            shape.extend(_shape(value[key], at + \".\" + str(key)))
        return shape
    if isinstance(value, (list, tuple)):
        shape = [at + \":list\"]
        if value:
            shape.extend(_shape(value[0], at + \"[]\"))
        return shape
    if isinstance(value, bool):
        return [at + \":bool\"]
    if value is None:
        return [at + \":null\"]
    return [at + \":\" + type(value).__name__]


def {test}():
    result = {function}({call})
    assert _shape(result) == _shape(json.loads(CAPTURED_RESULT)), (
        \"the replay of `{label}` changed the result's shape\"
    )
",
        captured = python_string(result),
    )
}

/// The arguments as a Python dict literal, in the order they were captured.
fn render_arguments(arguments: &[(String, String)]) -> String {
    let mut out = String::from("{");
    for (index, (name, value)) in arguments.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&python_string(name));
        out.push_str(": ");
        out.push_str(&python_string(value));
    }
    out.push('}');
    out
}

/// One string as a Python literal that `json.loads` reads back unchanged.
fn python_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 || control as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", control as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_testkit::TempDir;

    use crate::replen_skills::cleanroom::{RoomReport, RoomSpec, run_with};
    use crate::replen_skills::manifest::{MANIFEST, parse};
    use crate::replen_skills::schema::{Layer, Skill};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A description that passes the "when" rule the catalog applies.
    const DESCRIPTION: &str =
        "Use when a build log needs triage, so the first actionable error is named.";

    /// The credential the captured example carries.
    const CAPTURED_SECRET: &str = "sk-live-9f3c2b7d4e5a6f70819a";

    /// The caller's home directory, in the shape a capture carries it.
    const CAPTURED_HOME: &str = "/home/ann";

    /// What the one redactor replaces a credential with.
    ///
    /// The real filter is `replen_secrets`, whose marker this is; the test's
    /// closure is the same contract.
    const MARKER: &str = "[REDACTED]";

    /// A filter that masks the captured credential the way `replen-secrets` does.
    ///
    /// The real call site passes `crate::replen_secrets::Redactor::redact`; this closure is
    /// the same contract, and it is registered with the value because a value the
    /// process resolved is matched verbatim.
    fn filter(text: &str) -> String {
        text.replace(CAPTURED_SECRET, MARKER)
    }

    /// A captured call, with a credential and a home path in it.
    fn captured() -> Example {
        Example::new("triage_the_build_log", "triage:triage")
            .with_argument("log", format!("{CAPTURED_HOME}/work/build.log"))
            .with_credential("api_key", CAPTURED_SECRET)
            .with_result(format!(
                "{{\"first\": \"{CAPTURED_HOME}/work/build.log\", \"count\": 3, \
                 \"key\": \"{CAPTURED_SECRET}\"}}"
            ))
    }

    #[test]
    fn golden_a_captured_example_round_trips_after_redaction() -> TestResult {
        let golden = captured().redact(&filter, Some(Path::new(CAPTURED_HOME)))?;
        assert_eq!(golden.label(), "triage_the_build_log");
        assert_eq!(golden.call(), "triage:triage");
        assert_eq!(golden.test_name(), "test_golden_triage_the_build_log");
        assert_eq!(golden.file_name(), "test_golden_triage_the_build_log.py");
        let source = golden.source();
        assert!(
            source.contains("from triage import triage"),
            "the test must import the captured call: {source}"
        );
        assert!(
            source.contains("\"$HOME/work/build.log\""),
            "the home directory must become $HOME: {source}"
        );
        assert!(
            source.contains("def test_golden_triage_the_build_log():"),
            "the file must declare the collected test: {source}"
        );
        assert!(
            source.contains("_shape(json.loads(CAPTURED_RESULT))"),
            "the comparison must be of the shape, not of the value: {source}"
        );
        Ok(())
    }

    #[test]
    fn golden_a_captured_secret_is_absent_from_the_stored_example() -> TestResult {
        let golden = captured().redact(&filter, Some(Path::new(CAPTURED_HOME)))?;
        let source = golden.source();
        assert!(
            !source.contains(CAPTURED_SECRET),
            "the stored example still carries the credential: {source}"
        );
        assert!(
            !source.contains("9f3c2b7d4e5a6f70819a"),
            "the stored example still carries the credential's body: {source}"
        );
        assert!(
            !source.contains(CAPTURED_HOME),
            "the stored example still carries the home directory: {source}"
        );
        assert!(
            source.contains(MARKER),
            "the credential must be replaced, not dropped: {source}"
        );
        Ok(())
    }

    #[test]
    fn golden_a_credential_the_filter_leaves_refuses_the_example() -> TestResult {
        // A filter that knows no value and finds no pattern is the gap
        // `replen-secrets` documents. The credential argument came back untouched,
        // so the example is refused rather than stored with it in place.
        let blind = |text: &str| text.to_owned();
        let error = captured()
            .redact(&blind, Some(Path::new(CAPTURED_HOME)))
            .err()
            .ok_or("an example the filter did not redact must be refused")?;
        let message = error.to_string();
        assert!(message.contains("triage_the_build_log"), "{message}");
        assert!(message.contains("arguments.api_key"), "{message}");
        assert!(message.contains("credential"), "{message}");
        assert!(
            !message.contains(CAPTURED_SECRET),
            "the refusal repeated the credential: {message}"
        );
        assert_eq!(error.code(), "schema.invalid");
        assert_eq!(error.class(), "terminal");
        Ok(())
    }

    #[test]
    fn golden_a_filter_that_is_not_finished_refuses_the_example() -> TestResult {
        // A filter that masks one occurrence per call leaves the second one in
        // place; the module runs it again and the text changes, which is how it
        // knows the redaction is not done.
        let once = |text: &str| text.replacen(CAPTURED_SECRET, MARKER, 1);
        let example = Example::new("two_copies", "triage:triage").with_result(format!(
            "{{\"a\": \"{CAPTURED_SECRET}\", \"b\": \"{CAPTURED_SECRET}\"}}"
        ));
        let error = example
            .redact(&once, None)
            .err()
            .ok_or("a filter that is still finding a value must be refused")?;
        let message = error.to_string();
        assert!(message.contains("two_copies"), "{message}");
        assert!(message.contains("result"), "{message}");
        assert!(
            !message.contains(CAPTURED_SECRET),
            "the refusal repeated the credential: {message}"
        );
        Ok(())
    }

    #[test]
    fn golden_an_uncertifiable_user_path_refuses_the_example() -> TestResult {
        let example = Example::new("read_somebody_elses_notes", "notes:read")
            .with_argument("path", "/home/bob/notes.md")
            .with_result("{\"lines\": 2}");
        let error = example
            .redact(&filter, Some(Path::new(CAPTURED_HOME)))
            .err()
            .ok_or("a path under another user's home must be refused")?;
        let message = error.to_string();
        assert!(message.contains("read_somebody_elses_notes"), "{message}");
        assert!(message.contains("arguments.path"), "{message}");
        assert!(message.contains("home directory"), "{message}");
        assert!(
            !message.contains("/home/bob"),
            "the refusal repeated the path: {message}"
        );
        Ok(())
    }

    #[test]
    fn golden_a_home_directory_that_is_a_prefix_is_not_rewritten() -> TestResult {
        assert_eq!(
            substitute_home("/home/ann/x", Some(Path::new("/home/ann"))),
            "$HOME/x"
        );
        assert_eq!(
            substitute_home("/home/anna/x", Some(Path::new("/home/ann"))),
            "/home/anna/x"
        );
        assert_eq!(
            substitute_home("/home/ann", Some(Path::new("/home/ann"))),
            "$HOME"
        );
        Ok(())
    }

    #[test]
    fn golden_a_call_that_is_not_a_tool_entry_is_refused() -> TestResult {
        let error = Example::new("no_call", "not a call")
            .redact(&filter, None)
            .err()
            .ok_or("a call that is not `module:attribute` must be refused")?;
        assert!(matches!(&error, GoldenError::Call { .. }), "{error}");
        assert!(error.to_string().contains("no_call"), "{error}");
        Ok(())
    }

    #[test]
    fn golden_a_golden_test_passes_in_the_clean_room() -> TestResult {
        let fixture = TempDir::new("golden-clean-room")?;
        let directory = write_skill(&fixture, "log-triage", None)?;
        let golden = Example::new("triage_the_build_log", "log_triage:triage")
            .with_argument("log", format!("{CAPTURED_HOME}/work/build.log"))
            .with_credential("api_key", CAPTURED_SECRET)
            // The captured values are not the replayed ones: they were
            // redacted, and the test compares the shape they still share.
            .with_result("{\"first\": \"[REDACTED]\", \"count\": 99, \"ok\": false}")
            .redact(&filter, Some(Path::new(CAPTURED_HOME)))?;
        golden.write(&directory)?;
        let skill = parse(&directory.join(MANIFEST), Layer::Global)?;
        let report = run_in(&skill, &fixture)?;
        let suite = Suite::synthetic(["test_triage"]).with_golden(&golden);
        let lines = labelled(&suite, &report);
        assert!(
            report.is_clean(),
            "the golden test must pass in the clean room: {lines:?}"
        );
        assert!(
            lines.iter().any(|line| line
                == "test_golden_triage_the_build_log.py::test_golden_triage_the_build_log \
                    [captured] pass"),
            "the captured test must be labelled captured: {lines:?}"
        );
        Ok(())
    }

    #[test]
    fn synthetic_a_skill_with_no_examples_is_labelled_synthetic() -> TestResult {
        let fixture = TempDir::new("golden-synthetic-suite")?;
        let directory = write_skill(&fixture, "log-triage", Some(HAND_WRITTEN))?;
        let skill = parse(&directory.join(MANIFEST), Layer::Global)?;
        let report = run_in(&skill, &fixture)?;
        let suite = Suite::synthetic(["test_triage"]);
        assert_eq!(suite.provenance(), Provenance::Synthetic);
        let lines = labelled(&suite, &report);
        assert!(
            report.is_clean(),
            "the hand-written test must pass in the clean room: {lines:?}"
        );
        assert!(
            lines
                .iter()
                .all(|line| line.contains("[synthetic]") && line.ends_with("pass")),
            "every result of a suite with no example must be synthetic: {lines:?}"
        );
        let manifest = suite.manifest().to_string();
        assert!(
            manifest.contains("provenance = \"synthetic\""),
            "{manifest}"
        );
        assert!(
            !manifest.contains("captured"),
            "a synthetic suite claimed to be captured: {manifest}"
        );
        Ok(())
    }

    #[test]
    fn synthetic_a_suite_never_claims_to_be_captured() -> TestResult {
        let fixture = TempDir::new("golden-captured-suite")?;
        let directory = write_skill(&fixture, "log-triage", Some(HAND_WRITTEN))?;
        let golden = Example::new("triage_the_build_log", "log_triage:triage")
            .with_argument("log", format!("{CAPTURED_HOME}/work/build.log"))
            .with_result("{\"first\": \"x\", \"count\": 1, \"ok\": true}")
            .redact(&filter, Some(Path::new(CAPTURED_HOME)))?;
        golden.write(&directory)?;
        let skill = parse(&directory.join(MANIFEST), Layer::Global)?;
        let report = run_in(&skill, &fixture)?;
        // The suite knows the golden test and no hand-written one: the file it
        // did not claim must not borrow the example's provenance.
        let suite = Suite::synthetic(Vec::<String>::new()).with_golden(&golden);
        assert_eq!(suite.provenance(), Provenance::Captured);
        let lines = labelled(&suite, &report);
        assert!(
            lines.iter().any(|line| line.contains("test_golden_")
                && line.contains("[captured]")
                && line.ends_with("pass")),
            "the golden test must be labelled captured: {lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("test_log_triage.py::test_triage")
                    && line.contains("[synthetic]")),
            "an unclaimed test must not claim to be captured: {lines:?}"
        );
        let manifest = suite.manifest().to_string();
        assert!(manifest.contains("provenance = \"captured\""), "{manifest}");
        Ok(())
    }

    /// A hand-written test the skill ships beside its golden one.
    const HAND_WRITTEN: &str = "from log_triage import triage\n\n\ndef test_triage():\n    assert triage({\"log\": \"x\"})[\"count\"] == 1\n";

    /// Run the skill in a room rooted inside the fixture.
    fn run_in(skill: &Skill, fixture: &TempDir) -> Result<RoomReport, Box<dyn std::error::Error>> {
        let root = fixture.join("room");
        Ok(run_with(skill, &RoomSpec::new().with_root(&root))?)
    }

    /// Every result, labelled.
    fn labelled(suite: &Suite, report: &RoomReport) -> Vec<String> {
        report
            .tests()
            .iter()
            .map(|result| suite.label(result).line())
            .collect()
    }

    /// Write a skill whose `triage` returns the same shape for any argument.
    fn write_skill(
        fixture: &TempDir,
        name: &str,
        test: Option<&str>,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let directory = fixture.join(name);
        fs::create_dir_all(&directory)?;
        let module = name.replace('-', "_");
        let manifest = format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"{DESCRIPTION}\"\n\
             category = \"test\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Triage a build log.\n\
             \"\"\"\n\
             \n\
             [python]\n\
             module = \"{module}\"\n\
             pure = true\n\
             \n\
             [tools.triage]\n\
             entry = \"{module}:triage\"\n\
             description = \"Group the failures in a build log.\"\n"
        );
        fs::write(directory.join(MANIFEST), manifest)?;
        fs::write(
            directory.join(format!("{module}.py")),
            "def triage(args):\n    return {\"first\": str(args.get(\"log\")), \"count\": 1, \"ok\": True}\n",
        )?;
        if let Some(test) = test {
            fs::write(directory.join(format!("test_{module}.py")), test)?;
        }
        Ok(directory)
    }
}
