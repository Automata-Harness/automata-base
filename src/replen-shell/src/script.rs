//! The shape a parsed script has: commands, steps, redirects and hazards.
//!
//! Every type here is read-only once built. The builder lives in [`crate::replen_shell::parse`],
//! and the split is the point: a caller cannot construct a [`Command`] that the
//! parser would not have produced, so "the parser is the only thing that decides
//! where a command ends" is a property of the types rather than of the caller's
//! discipline.

use core::fmt;

/// One word of a command, and whether its value is known before it runs.
///
/// `value` is `Some` only when the shell would pass the same bytes whatever the
/// environment holds: a literal, a single-quoted string, or a concatenation of
/// those. A word holding an expansion, a glob, a tilde or a substitution is
/// `None`, and the reason is recorded as a [`Hazard`] on the [`Script`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    raw: String,
    value: Option<String>,
}

impl Word {
    /// A word whose value is known.
    pub(crate) fn literal(raw: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            raw: raw.into(),
            value: Some(value.into()),
        }
    }

    /// A word whose value is not known before the command runs.
    pub(crate) fn undetermined(raw: impl Into<String>) -> Self {
        Self {
            raw: raw.into(),
            value: None,
        }
    }

    /// The word as it was written, quotes and all.
    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// The bytes the shell would pass, when they are known.
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    /// Whether the value is known.
    #[must_use]
    pub const fn is_literal(&self) -> bool {
        self.value.is_some()
    }
}

impl fmt::Display for Word {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

/// What a redirection does to its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectOp {
    /// `>`: the target is truncated and written.
    Write,
    /// `>>`: the target is appended to.
    Append,
    /// `<`: the target is read.
    Read,
    /// `>&` and `<&`: a file descriptor is duplicated; the target is a number,
    /// not a path.
    Dup,
    /// `<<` and `<<-`: the body is fed on standard input.
    HereDoc,
    /// `<<<`: one word is fed on standard input.
    HereString,
}

impl RedirectOp {
    /// The operator as it was written.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Write => ">",
            Self::Append => ">>",
            Self::Read => "<",
            Self::Dup => ">&",
            Self::HereDoc => "<<",
            Self::HereString => "<<<",
        }
    }

    /// Whether the target names a file the shell opens.
    ///
    /// `false` for [`Self::Dup`], whose target is a descriptor number, and for
    /// the two heredoc forms, whose target is a delimiter or a word rather than
    /// a path. A caller checks a path only when this is true.
    #[must_use]
    pub const fn names_a_path(self) -> bool {
        matches!(self, Self::Write | Self::Append | Self::Read)
    }

    /// Whether the shell creates or truncates the target.
    #[must_use]
    pub const fn writes(self) -> bool {
        matches!(self, Self::Write | Self::Append)
    }
}

/// One redirection: which descriptor, what operator, and what target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    /// The descriptor the redirection applies to, when it named one (`2>`).
    pub fd: Option<u32>,
    /// What the redirection does.
    pub operator: RedirectOp,
    /// The target, as a word, so an undetermined target stays undetermined.
    pub target: Word,
}

impl Redirect {
    /// The descriptor, defaulted the way the shell defaults it: 1 for an
    /// output redirection, 0 for an input one.
    #[must_use]
    pub fn descriptor(&self) -> u32 {
        self.fd.unwrap_or(match self.operator {
            RedirectOp::Read | RedirectOp::HereDoc | RedirectOp::HereString => 0,
            _ => 1,
        })
    }
}

/// One simple command: its argv, its assignments and its redirections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    argv: Vec<Word>,
    assignments: Vec<Word>,
    redirects: Vec<Redirect>,
    depth: usize,
    line: u32,
    column: u32,
    text: String,
}

impl Command {
    /// The builder the parser uses. Not public: see the module documentation.
    pub(crate) const fn new(
        argv: Vec<Word>,
        assignments: Vec<Word>,
        redirects: Vec<Redirect>,
        depth: usize,
        line: u32,
        column: u32,
        text: String,
    ) -> Self {
        Self {
            argv,
            assignments,
            redirects,
            depth,
            line,
            column,
            text,
        }
    }

    /// The argv words, the program first.
    #[must_use]
    pub fn argv(&self) -> &[Word] {
        &self.argv
    }

    /// The program, when the first word is determined.
    #[must_use]
    pub fn program(&self) -> Option<&str> {
        self.argv.first().and_then(Word::value)
    }

    /// The arguments, without the program.
    #[must_use]
    pub fn arguments(&self) -> &[Word] {
        if self.argv.is_empty() {
            &[]
        } else {
            &self.argv[1..]
        }
    }

    /// The `NAME=value` prefixes, as written.
    #[must_use]
    pub fn assignments(&self) -> &[Word] {
        &self.assignments
    }

    /// The redirections bound to this command.
    #[must_use]
    pub fn redirects(&self) -> &[Redirect] {
        &self.redirects
    }

    /// How deep in a command substitution this command sits; 0 at the top level.
    #[must_use]
    pub const fn depth(&self) -> usize {
        self.depth
    }

    /// The 1-based line the command starts on.
    #[must_use]
    pub const fn line(&self) -> u32 {
        self.line
    }

    /// The 1-based column the command starts at.
    #[must_use]
    pub const fn column(&self) -> u32 {
        self.column
    }

    /// The command's source text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The argv as the shell would pass it, or `None` when a word is not
    /// determined.
    #[must_use]
    pub fn determined_argv(&self) -> Option<Vec<String>> {
        let mut argv = Vec::with_capacity(self.argv.len());
        for word in &self.argv {
            argv.push(word.value()?.to_owned());
        }
        Some(argv)
    }

    /// The first word that is not determined, which is the reason a call cannot
    /// be checked.
    #[must_use]
    pub fn first_undetermined(&self) -> Option<&Word> {
        self.argv.iter().find(|word| !word.is_literal())
    }

    /// Add redirections the parser found on the statement around this command.
    pub(crate) fn push_redirects(&mut self, redirects: Vec<Redirect>) {
        self.redirects.extend(redirects);
    }

    /// Fill in the argv, assignments and redirections of a reserved slot.
    ///
    /// The parser reserves the slot before it parses the words, so that a
    /// command substitution's commands land after the command that asked for
    /// them; this is the second half of that.
    pub(crate) fn complete(
        &mut self,
        argv: Vec<Word>,
        assignments: Vec<Word>,
        redirects: Vec<Redirect>,
    ) {
        self.argv = argv;
        self.assignments = assignments;
        self.redirects = redirects;
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// How a step is joined to the step before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connector {
    /// The first step, or a `;` or a newline: run it.
    Always,
    /// `&&`: run it only when the previous step exited 0.
    And,
    /// `||`: run it only when the previous step exited non-zero.
    Or,
}

impl Connector {
    /// The operator as it was written.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Always => ";",
            Self::And => "&&",
            Self::Or => "||",
        }
    }
}

/// One pipeline: the commands the shell runs at the same time, joined by `|`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Indices into [`Script::commands`], in pipeline order.
    pub stages: Vec<usize>,
    /// How the step is joined to the one before it.
    pub connector: Connector,
}

impl Step {
    /// The commands of this pipeline, in order.
    #[must_use]
    pub fn commands<'a>(&self, script: &'a Script) -> Vec<&'a Command> {
        self.stages
            .iter()
            .filter_map(|index| script.commands().get(*index))
            .collect()
    }
}

/// Why a script cannot be checked, and therefore cannot be run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HazardKind {
    /// The source did not parse: the shell would refuse it too, differently.
    Unparseable,
    /// A second shell, or a builtin that runs a command this parser has not
    /// read: a program whose resolved name is a shell, `exec`, `command`,
    /// `eval`, `source`.
    Nesting,
    /// A variable, glob, tilde, brace or arithmetic expansion: the argv is not
    /// known before the command runs.
    Expansion,
    /// A command substitution: the argv depends on what another command prints.
    Substitution,
    /// A construct this parser does not model: a loop, a conditional, a
    /// function, a subshell, `|&`, process substitution.
    Unsupported,
    /// A job the shell would leave running after the call returned.
    Background,
    /// A heredoc: the body is input the parser does not model as a word.
    Heredoc,
}

impl HazardKind {
    /// The word a refusal uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unparseable => "unparseable",
            Self::Nesting => "nesting",
            Self::Expansion => "expansion",
            Self::Substitution => "substitution",
            Self::Unsupported => "unsupported",
            Self::Background => "background",
            Self::Heredoc => "heredoc",
        }
    }
}

impl fmt::Display for HazardKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One reason a script cannot be checked, with where it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hazard {
    kind: HazardKind,
    line: u32,
    column: u32,
    detail: String,
}

impl Hazard {
    /// The builder the parser uses.
    pub(crate) fn new(kind: HazardKind, line: u32, column: u32, detail: impl Into<String>) -> Self {
        Self {
            kind,
            line,
            column,
            detail: detail.into(),
        }
    }

    /// What kind of hazard it is.
    #[must_use]
    pub const fn kind(&self) -> HazardKind {
        self.kind
    }

    /// The 1-based line it was found on.
    #[must_use]
    pub const fn line(&self) -> u32 {
        self.line
    }

    /// The 1-based column it was found at.
    #[must_use]
    pub const fn column(&self) -> u32 {
        self.column
    }

    /// One clause saying what was found.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// One sentence: where, what kind, and what was found.
    #[must_use]
    pub fn reason(&self) -> String {
        format!(
            "line {}, column {}: {} ({})",
            self.line, self.column, self.detail, self.kind
        )
    }
}

impl fmt::Display for Hazard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason())
    }
}

/// A parsed script: every command, the steps they run in, and every hazard.
///
/// Build one with [`Script::parse`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Script {
    commands: Vec<Command>,
    steps: Vec<Step>,
    hazards: Vec<Hazard>,
}

impl Script {
    /// The builder the parser uses.
    pub(crate) const fn build(
        commands: Vec<Command>,
        steps: Vec<Step>,
        hazards: Vec<Hazard>,
    ) -> Self {
        Self {
            commands,
            steps,
            hazards,
        }
    }

    /// Parse `source` into the commands the shell would run.
    ///
    /// Total: an unparseable source yields a [`HazardKind::Unparseable`] hazard
    /// and whatever the parser recovered, never an error and never a panic.
    #[must_use]
    pub fn parse(source: &str) -> Self {
        crate::replen_shell::parse::parse(source)
    }

    /// Every simple command in the source, at any depth, in source order.
    #[must_use]
    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    /// The pipelines, in the order the shell runs them.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Every reason the script cannot be checked.
    #[must_use]
    pub fn hazards(&self) -> &[Hazard] {
        &self.hazards
    }

    /// Whether every command and every redirect target is determined.
    #[must_use]
    pub const fn is_determined(&self) -> bool {
        self.hazards.is_empty()
    }

    /// The first hazard, which is the one a refusal names.
    #[must_use]
    pub fn first_hazard(&self) -> Option<&Hazard> {
        self.hazards.first()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_literal_word_carries_its_value() {
        let word = Word::literal("'a b'", "a b");
        assert_eq!(word.raw(), "'a b'");
        assert_eq!(word.value(), Some("a b"));
        assert!(word.is_literal());
    }

    #[test]
    fn an_undetermined_word_carries_no_value() {
        let word = Word::undetermined("$HOME");
        assert_eq!(word.value(), None);
        assert!(!word.is_literal());
    }

    #[test]
    fn a_dup_redirect_does_not_name_a_path() {
        let redirect = Redirect {
            fd: Some(2),
            operator: RedirectOp::Dup,
            target: Word::literal("1", "1"),
        };
        assert!(!redirect.operator.names_a_path());
        assert_eq!(redirect.descriptor(), 2);
    }

    #[test]
    fn an_output_redirect_defaults_to_descriptor_one() {
        let redirect = Redirect {
            fd: None,
            operator: RedirectOp::Write,
            target: Word::literal("f", "f"),
        };
        assert_eq!(redirect.descriptor(), 1);
        assert!(redirect.operator.writes());
    }

    #[test]
    fn an_input_redirect_defaults_to_descriptor_zero() {
        let redirect = Redirect {
            fd: None,
            operator: RedirectOp::Read,
            target: Word::literal("f", "f"),
        };
        assert_eq!(redirect.descriptor(), 0);
        assert!(!redirect.operator.writes());
    }
}
