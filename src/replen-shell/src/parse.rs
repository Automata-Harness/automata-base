//! The walk that turns a source into a [`Script`].
//!
//! `tree-sitter-bash` is the grammar bash itself is generated from, so the
//! places it says a command ends are the places the shell ends one. This module
//! does not re-read the source to find a `;` or a `|`: it reads the tree, and
//! the tree is the only opinion about structure that exists here.
//!
//! # What the walk refuses rather than models
//!
//! A grammar knows more shell than this harness runs. A loop, a conditional, a
//! function, a subshell, `!`, `[ ... ]`, `export`, `|&` and a process
//! substitution are all constructs the shell understands and this parser does
//! not turn into an argv. Each is a [`HazardKind::Unsupported`] hazard naming
//! the node, which means a script containing one is refused rather than run
//! with the construct quietly ignored. The set is closed in the other direction
//! too: a node kind this match does not know is also a hazard, so a grammar
//! upgrade that adds a construct fails closed instead of silently widening what
//! may run.

use tree_sitter::{Node, Parser};

use crate::replen_shell::program::{is_shell_name, shell_named};
use crate::replen_shell::script::{
    Command, Connector, Hazard, HazardKind, Redirect, RedirectOp, Script, Step, Word,
};

/// Parse `source`. See [`Script::parse`].
#[must_use]
pub fn parse(source: &str) -> Script {
    Builder::new(source).run()
}

/// The builtins that run a script this parser has not read.
const SCRIPT_BUILTINS: [&str; 3] = ["eval", "source", "."];

/// The builtins that run their arguments as a command in the shell's own
/// process. There is no shell here, so their meaning does not exist; refusing
/// them by name is what keeps `exec bash` from being a program called `exec`.
const PROCESS_BUILTINS: [&str; 3] = ["exec", "command", "builtin"];

struct Builder<'a> {
    source: &'a str,
    commands: Vec<Command>,
    steps: Vec<Step>,
    hazards: Vec<Hazard>,
    depth: usize,
    last_command: Option<usize>,
}

impl<'a> Builder<'a> {
    const fn new(source: &'a str) -> Self {
        Self {
            source,
            commands: Vec::new(),
            steps: Vec::new(),
            hazards: Vec::new(),
            depth: 0,
            last_command: None,
        }
    }

    fn run(mut self) -> Script {
        let mut parser = Parser::new();
        let language: tree_sitter::Language = tree_sitter_bash::LANGUAGE.into();
        if let Err(error) = parser.set_language(&language) {
            self.push_at(
                HazardKind::Unparseable,
                1,
                1,
                format!("the bash grammar could not be loaded: {error}"),
            );
            return self.finish();
        }
        let Some(tree) = parser.parse(self.source, None) else {
            self.push_at(
                HazardKind::Unparseable,
                1,
                1,
                "the parser produced no tree for this source".to_owned(),
            );
            return self.finish();
        };
        let root = tree.root_node();
        self.errors(root);
        self.statements(root);
        self.finish()
    }

    fn finish(self) -> Script {
        Script::build(self.commands, self.steps, self.hazards)
    }

    // ---------------------------------------------------------------- hazards

    fn push_at(&mut self, kind: HazardKind, line: u32, column: u32, detail: String) {
        self.hazards.push(Hazard::new(kind, line, column, detail));
    }

    fn push(&mut self, kind: HazardKind, node: Node<'_>, detail: impl Into<String>) {
        let start = node.start_position();
        let line = u32::try_from(start.row)
            .unwrap_or(u32::MAX)
            .saturating_add(1);
        let column = u32::try_from(start.column)
            .unwrap_or(u32::MAX)
            .saturating_add(1);
        self.push_at(kind, line, column, detail.into());
    }

    /// Record the first syntax error, if the tree holds one.
    ///
    /// One is enough: the script is refused either way, and the first error is
    /// the one a caller can fix. A tree can hold many, so recording all of them
    /// would bury the first under its consequences.
    fn errors(&mut self, node: Node<'_>) {
        if self
            .hazards
            .iter()
            .any(|hazard| hazard.kind() == HazardKind::Unparseable)
        {
            return;
        }
        if node.is_error() || node.is_missing() {
            let detail = if node.is_missing() {
                format!("the shell grammar expects `{}` here", node.kind())
            } else {
                format!("`{}` does not parse as shell", clip(self.text(node)))
            };
            self.push(HazardKind::Unparseable, node, detail);
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.errors(child);
        }
    }

    // ------------------------------------------------------------- structure

    fn statements(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        for child in children {
            if child.is_named() {
                self.statement(child, Connector::Always);
            } else if child.kind() == "&" {
                self.push(
                    HazardKind::Background,
                    child,
                    "`&` leaves the job running after the call returns",
                );
            }
        }
    }

    fn statement(&mut self, node: Node<'_>, connector: Connector) {
        match node.kind() {
            "comment" => {}
            "list" => self.list(node, connector),
            "pipeline" => self.pipeline(node, connector),
            "redirected_statement" => self.redirected(node, connector),
            "command" => {
                let index = self.command_node(node);
                self.step(vec![index], connector);
            }
            "variable_assignment" | "variable_assignments" => self.push(
                HazardKind::Unsupported,
                node,
                "an assignment with no command sets a shell variable, and every \
                 command here is its own process",
            ),
            "negated_command" => self.push(
                HazardKind::Unsupported,
                node,
                "`!` inverts an exit status, which needs a shell",
            ),
            "test_command" => self.push(
                HazardKind::Unsupported,
                node,
                "`[ ... ]` and `[[ ... ]]` are shell builtins, not programs",
            ),
            "declaration_command" => self.push(
                HazardKind::Unsupported,
                node,
                "`export`, `local` and `declare` set shell state, which does not \
                 survive into a child process",
            ),
            "unset_command" => self.push(
                HazardKind::Unsupported,
                node,
                "`unset` sets shell state, which does not survive into a child \
                 process",
            ),
            "subshell" => self.push(HazardKind::Unsupported, node, "`( ... )` is a second shell"),
            "compound_statement" => self.push(
                HazardKind::Unsupported,
                node,
                "`{ ... }` groups commands in a shell",
            ),
            "if_statement"
            | "for_statement"
            | "c_style_for_statement"
            | "while_statement"
            | "case_statement" => self.push(
                HazardKind::Unsupported,
                node,
                format!(
                    "`{}` is control flow, which this parser does not model",
                    node.kind()
                ),
            ),
            "function_definition" => self.push(
                HazardKind::Unsupported,
                node,
                "a function definition is shell state, not a command",
            ),
            other => self.push(
                HazardKind::Unsupported,
                node,
                format!("`{other}` is not a command, a pipeline or a list"),
            ),
        }
    }

    fn list(&mut self, node: Node<'_>, connector: Connector) {
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        if children.len() != 3 {
            self.push(
                HazardKind::Unsupported,
                node,
                "a list this parser cannot read as `left op right`",
            );
            return;
        }
        self.statement(children[0], connector);
        let next = match children[1].kind() {
            "&&" => Connector::And,
            "||" => Connector::Or,
            other => {
                self.push(
                    HazardKind::Unsupported,
                    children[1],
                    format!("`{other}` is not a list operator this parser models"),
                );
                return;
            }
        };
        self.statement(children[2], next);
    }

    fn pipeline(&mut self, node: Node<'_>, connector: Connector) {
        let mut stages = Vec::new();
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        for child in children {
            if child.is_named() {
                if let Some(index) = self.stage(child) {
                    stages.push(index);
                }
            } else if child.kind() == "|&" {
                self.push(
                    HazardKind::Unsupported,
                    child,
                    "`|&` merges stderr into the pipe, which this parser does not \
                     model as two descriptors",
                );
            }
        }
        self.step(stages, connector);
    }

    /// One stage of a pipeline: a command, or a command with redirections.
    fn stage(&mut self, node: Node<'_>) -> Option<usize> {
        match node.kind() {
            "command" => Some(self.command_node(node)),
            "redirected_statement" => {
                let body = node.child_by_field_name("body")?;
                let index = self.command_node(body);
                let mut redirects = Vec::new();
                self.redirects_of(node, &mut redirects);
                self.attach(index, redirects);
                Some(index)
            }
            other => {
                self.push(
                    HazardKind::Unsupported,
                    node,
                    format!("`{other}` is not a command this parser can run as a stage"),
                );
                None
            }
        }
    }

    fn step(&mut self, stages: Vec<usize>, connector: Connector) {
        if self.depth > 0 || stages.is_empty() {
            return;
        }
        self.steps.push(Step { stages, connector });
    }

    /// `body` with the statement's own redirections attached to its last
    /// command.
    fn redirected(&mut self, node: Node<'_>, connector: Connector) {
        let mut redirects = Vec::new();
        self.redirects_of(node, &mut redirects);
        let Some(body) = node.child_by_field_name("body") else {
            self.push(
                HazardKind::Unsupported,
                node,
                "a redirection with nothing to redirect",
            );
            return;
        };
        if body.kind() == "command" {
            let index = self.command_node(body);
            self.attach(index, redirects);
            self.step(vec![index], connector);
            return;
        }
        self.statement(body, connector);
        match self.last_command {
            Some(index) => self.attach(index, redirects),
            None => self.push(
                HazardKind::Unsupported,
                node,
                "a redirection whose command was not modelled, so its target would \
                 be unchecked",
            ),
        }
    }

    fn redirects_of(&mut self, node: Node<'_>, out: &mut Vec<Redirect>) {
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node
            .children_by_field_name("redirect", &mut cursor)
            .collect();
        for child in children {
            self.redirect(child, out);
        }
    }

    fn attach(&mut self, index: usize, redirects: Vec<Redirect>) {
        if redirects.is_empty() {
            return;
        }
        if let Some(command) = self.commands.get_mut(index) {
            command.push_redirects(redirects);
        }
    }

    // ---------------------------------------------------------------- command

    fn command_node(&mut self, node: Node<'_>) -> usize {
        let start = node.start_position();
        let line = u32::try_from(start.row)
            .unwrap_or(u32::MAX)
            .saturating_add(1);
        let column = u32::try_from(start.column)
            .unwrap_or(u32::MAX)
            .saturating_add(1);
        // The slot is reserved before the words are parsed, because parsing a
        // word can find a command substitution and push the commands inside it.
        // Reserving keeps the list in source order: the outer command first,
        // then the commands the shell would run to build its arguments.
        let index = self.commands.len();
        self.commands.push(Command::new(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            self.depth,
            line,
            column,
            self.text(node).to_owned(),
        ));
        self.last_command = Some(index);

        let mut argv = Vec::new();
        let mut assignments = Vec::new();
        let mut redirects = Vec::new();
        let name = node.child_by_field_name("name");
        if let Some(name) = name {
            self.words_of(name, &mut argv);
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        for (position, child) in children.iter().enumerate() {
            if !child.is_named() {
                continue;
            }
            if Some(child.id()) == name.map(|node| node.id()) {
                continue;
            }
            if matches!(
                node.field_name_for_child(u32::try_from(position).unwrap_or(u32::MAX)),
                Some("redirect")
            ) {
                continue;
            }
            match child.kind() {
                "variable_assignment" => assignments.push(self.assignment(*child)),
                "subshell" => self.push(
                    HazardKind::Unsupported,
                    *child,
                    "`( ... )` is a second shell",
                ),
                _ => argv.push(self.word(*child)),
            }
        }
        self.nesting(node, &argv);
        self.redirects_of(node, &mut redirects);
        if let Some(command) = self.commands.get_mut(index) {
            command.complete(argv, assignments, redirects);
        }
        index
    }

    /// The words of a `command_name`, which wraps one or more expressions.
    fn words_of(&mut self, node: Node<'_>, out: &mut Vec<Word>) {
        if node.named_child_count() == 0 {
            out.push(self.word(node));
            return;
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        for child in children {
            out.push(self.word(child));
        }
    }

    /// A shell, a process builtin or a script builtin: a second parser this
    /// script would hand its commands to.
    ///
    /// The shell test is [`shell_named`]'s, not a name comparison here: the
    /// program as written and the file it resolves to are both matched, so
    /// `/usr/bin/rbash` is refused as `bash`, and the applet dispatch a
    /// multi-call binary follows is matched in both spellings and through
    /// every stacked prefix, so `busybox busybox hush` and a link named `hush`
    /// are refused as `hush`. The parser can place an absolute path by itself;
    /// a relative one it hands to the caller that knows the working directory,
    /// and `proc.bash` re-checks the located name and the absolute path it
    /// authorised, which are what start.
    fn nesting(&mut self, node: Node<'_>, argv: &[Word]) {
        let Some(program) = argv.first() else {
            return;
        };
        let program = program.value().unwrap_or_else(|| program.raw());
        let name = program.rsplit('/').next().unwrap_or(program);
        let command = clip(self.text(node));
        if SCRIPT_BUILTINS.contains(&name) {
            self.push(
                HazardKind::Nesting,
                node,
                format!(
                    "`{command}` runs a script this parser has not read, so its \
                     commands would be unchecked; write those commands in this \
                     script instead, where each one is checked"
                ),
            );
            return;
        }
        if PROCESS_BUILTINS.contains(&name) {
            self.push(
                HazardKind::Unsupported,
                node,
                format!(
                    "`{command}` is a shell builtin that runs its argument as a \
                     command, and there is no shell here to run it in; write the \
                     program as the command instead"
                ),
            );
            return;
        }
        let real = if std::path::Path::new(program).is_absolute() {
            std::fs::canonicalize(program).ok()
        } else {
            None
        };
        let arguments: Vec<&str> = argv.iter().skip(1).filter_map(Word::value).collect();
        let Some(shell) = shell_named(program, real.as_deref(), &arguments) else {
            return;
        };
        // Every way a shell runs a command is a second parser: `-c`'s string, a
        // script file, standard input (`bash`, `bash -s`, `bash -`, a pipe, a
        // redirect, `/dev/fd/N`), a startup file (`--rcfile`, `-i`), and any
        // flag this grammar does not know. Enumerating those inputs would be a
        // sample that a spelling or a flag walks around, so the shell program
        // itself is the refusal. `bash run.sh` is refused for the same reason
        // and is deliberately not offered as the alternative; writing the
        // commands in this script is, and every one of them is checked.
        //
        // A program whose written name is not a shell's, but whose file is one,
        // says so: `rbash` is a link to `bash`, and the refusal has to name the
        // shell that would run rather than the name that was typed.
        let how = if is_shell_name(name) {
            String::new()
        } else {
            format!(" (`{program}` runs `{shell}`)")
        };
        self.push(
            HazardKind::Nesting,
            node,
            format!(
                "`{command}` is a shell{how}, and a shell's commands (`-c`, a \
                 script file, standard input) are a script this parser has not \
                 read; write the commands in this script instead, where each one \
                 is checked"
            ),
        );
    }

    fn assignment(&mut self, node: Node<'_>) -> Word {
        let raw = self.text(node).to_owned();
        let Some(name) = node.child_by_field_name("name") else {
            return Word::undetermined(raw);
        };
        let name = self.text(name).to_owned();
        let value = node.child_by_field_name("value");
        let Some(value) = value else {
            return Word::literal(raw, format!("{name}="));
        };
        let parsed = self.word(value);
        match parsed.value() {
            Some(text) => Word::literal(raw, format!("{name}={text}")),
            None => Word::undetermined(raw),
        }
    }

    // ----------------------------------------------------------------- words

    fn word(&mut self, node: Node<'_>) -> Word {
        let raw = self.text(node).to_owned();
        match node.kind() {
            "word" | "number" => {
                if node.named_child_count() == 0 {
                    if let Some(why) = metachar(&raw) {
                        self.push(
                            HazardKind::Expansion,
                            node,
                            format!(
                                "`{raw}` is {why}, so the argument is not known \
                                 before the command runs"
                            ),
                        );
                        return Word::undetermined(raw);
                    }
                    let value = unescape_unquoted(&raw);
                    return Word::literal(raw, value);
                }
                self.fold(node)
            }
            "string_content" => {
                let value = unescape_double(&raw);
                Word::literal(raw, value)
            }
            "raw_string" => {
                let value = strip_quotes(&raw).to_owned();
                Word::literal(raw, value)
            }
            "string" | "concatenation" | "command_name" => self.fold(node),
            "simple_expansion" | "expansion" => {
                self.push(
                    HazardKind::Expansion,
                    node,
                    format!(
                        "`{raw}` is a variable expansion, so the argument is not \
                         known before the command runs"
                    ),
                );
                Word::undetermined(raw)
            }
            "arithmetic_expansion" => {
                self.push(
                    HazardKind::Expansion,
                    node,
                    format!("`{raw}` is arithmetic, evaluated by the shell"),
                );
                Word::undetermined(raw)
            }
            "translated_string" | "ansi_c_string" => {
                self.push(
                    HazardKind::Expansion,
                    node,
                    format!("`{raw}` needs escape decoding, which this parser does not do"),
                );
                Word::undetermined(raw)
            }
            "brace_expression" => {
                self.push(
                    HazardKind::Expansion,
                    node,
                    format!("`{raw}` is a brace expansion, expanded by the shell"),
                );
                Word::undetermined(raw)
            }
            "command_substitution" => {
                self.push(
                    HazardKind::Substitution,
                    node,
                    format!(
                        "`{raw}` is a command substitution: its output decides the \
                         argument, so the argv is not known before the command runs"
                    ),
                );
                self.substituted(node);
                Word::undetermined(raw)
            }
            "process_substitution" => {
                self.push(
                    HazardKind::Unsupported,
                    node,
                    format!("`{raw}` is a process substitution, which needs a shell"),
                );
                self.substituted(node);
                Word::undetermined(raw)
            }
            other => {
                self.push(
                    HazardKind::Unsupported,
                    node,
                    format!("`{other}` is not a word this parser models"),
                );
                Word::undetermined(raw)
            }
        }
    }

    /// Concatenate the parts of a word, keeping it determined only when every
    /// part is.
    ///
    /// The metacharacter check runs on the node's whole text here, not on the
    /// leaves, because the grammar splits `{a,b}` and `[abc]` into several
    /// words: only the concatenation is the word the shell expands.
    fn fold(&mut self, node: Node<'_>) -> Word {
        let raw = self.text(node).to_owned();
        let mut value = String::new();
        let mut determined = true;
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        for child in children {
            let part = self.word(child);
            match part.value() {
                Some(text) => value.push_str(text),
                None => determined = false,
            }
        }
        if !determined {
            return Word::undetermined(raw);
        }
        if let Some(why) = metachar(&raw) {
            self.push(
                HazardKind::Expansion,
                node,
                format!(
                    "`{raw}` is {why}, so the argument is not known before the \
                     command runs"
                ),
            );
            return Word::undetermined(raw);
        }
        Word::literal(raw, value)
    }

    /// The commands inside a substitution: parsed, so they are checked, and at
    /// a depth that keeps them out of the script's own steps.
    fn substituted(&mut self, node: Node<'_>) {
        let saved = self.last_command;
        self.depth += 1;
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        for child in children {
            self.statement(child, Connector::Always);
        }
        self.depth -= 1;
        self.last_command = saved;
    }

    // ------------------------------------------------------------- redirects

    fn redirect(&mut self, node: Node<'_>, out: &mut Vec<Redirect>) {
        match node.kind() {
            "file_redirect" => {
                let fd = node
                    .child_by_field_name("descriptor")
                    .and_then(|descriptor| self.text(descriptor).parse::<u32>().ok());
                let Some(operator) = Self::operator(node) else {
                    self.push(
                        HazardKind::Unsupported,
                        node,
                        format!(
                            "`{}` is not a redirection this parser models",
                            self.text(node)
                        ),
                    );
                    return;
                };
                let Some(destination) = node.child_by_field_name("destination") else {
                    self.push(
                        HazardKind::Unsupported,
                        node,
                        "a redirection with no target",
                    );
                    return;
                };
                let target = self.word(destination);
                out.push(Redirect {
                    fd,
                    operator,
                    target,
                });
            }
            "heredoc_redirect" => self.push(
                HazardKind::Heredoc,
                node,
                "a heredoc body is input this parser does not model as a word",
            ),
            "herestring_redirect" => self.push(
                HazardKind::Heredoc,
                node,
                "a herestring is input this parser does not model as a word",
            ),
            other => self.push(
                HazardKind::Unsupported,
                node,
                format!("`{other}` is not a redirection this parser models"),
            ),
        }
    }

    fn operator(node: Node<'_>) -> Option<RedirectOp> {
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        for child in children {
            if child.is_named() {
                continue;
            }
            match child.kind() {
                ">" | ">|" | "&>" => return Some(RedirectOp::Write),
                ">>" | "&>>" => return Some(RedirectOp::Append),
                "<" => return Some(RedirectOp::Read),
                ">&" | "<&" => return Some(RedirectOp::Dup),
                _ => {}
            }
        }
        None
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }
}

/// Strip one layer of matching single quotes.
fn strip_quotes(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'' {
        &raw[1..raw.len() - 1]
    } else {
        raw
    }
}

/// Undo the backslash escapes the shell would undo outside quotes.
fn unescape_unquoted(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut characters = raw.chars();
    while let Some(character) = characters.next() {
        if character == '\\' {
            if let Some(next) = characters.next() {
                out.push(next);
            }
        } else {
            out.push(character);
        }
    }
    out
}

/// Undo the escapes the shell undoes inside double quotes.
///
/// Only `\"`, `\\`, `\$`, `` \` `` and a backslash before a newline are special
/// there; every other backslash is a literal backslash and is kept.
fn unescape_double(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut characters = raw.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match characters.peek().copied() {
            Some('"' | '\\' | '$' | '`') => {
                if let Some(next) = characters.next() {
                    out.push(next);
                }
            }
            Some('\n') => {
                characters.next();
            }
            _ => out.push('\\'),
        }
    }
    out
}

/// Whether an unquoted part of a word holds a metacharacter the shell expands.
///
/// The scan is quote-aware and escape-aware because the answer is a property of
/// the *shell's* reading, not of the bytes: `a"*"b` is a literal star and
/// `{a,b}` is a brace expansion even though the grammar splits it into three
/// words. A character between single or double quotes, or behind a backslash,
/// is not a metacharacter.
fn metachar(raw: &str) -> Option<&'static str> {
    let mut escaped = false;
    let mut single = false;
    let mut double = false;
    let mut brace = false;
    let mut comma = false;
    let mut first = true;
    for character in raw.chars() {
        if escaped {
            escaped = false;
            first = false;
            continue;
        }
        if character == '\\' && !single {
            escaped = true;
            continue;
        }
        if single {
            if character == '\'' {
                single = false;
            }
            first = false;
            continue;
        }
        if double {
            if character == '"' {
                double = false;
            }
            first = false;
            continue;
        }
        if character == '\'' {
            single = true;
            first = false;
            continue;
        }
        if character == '"' {
            double = true;
            first = false;
            continue;
        }
        if character == '~' && first {
            return Some("a tilde expansion");
        }
        first = false;
        match character {
            '*' | '?' => return Some("a glob"),
            '[' => return Some("a glob character class"),
            '{' => {
                brace = true;
                comma = false;
            }
            ',' if brace => comma = true,
            '}' if brace && comma => return Some("a brace expansion"),
            '}' => brace = false,
            _ => {}
        }
    }
    None
}

/// One line of a node's text, for a refusal message.
fn clip(text: &str) -> String {
    let line = text.lines().next().unwrap_or("");
    if line.chars().count() > 80 {
        let clipped: String = line.chars().take(80).collect();
        format!("{clipped}...")
    } else {
        line.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_testkit::TempDir;

    use super::*;

    fn commands(source: &str) -> Vec<String> {
        Script::parse(source)
            .commands()
            .iter()
            .map(|command| command.text().to_owned())
            .collect()
    }

    #[test]
    fn a_semicolon_separates_two_commands() {
        let script = Script::parse("ls; rm -rf /");
        assert_eq!(script.commands().len(), 2);
        assert_eq!(script.commands()[0].program(), Some("ls"));
        assert_eq!(script.commands()[1].program(), Some("rm"));
        assert_eq!(
            script.commands()[1].determined_argv().as_deref(),
            Some(&["rm".to_owned(), "-rf".to_owned(), "/".to_owned()][..])
        );
        assert!(script.is_determined());
    }

    #[test]
    fn a_quoted_semicolon_does_not_end_a_command() {
        let script = Script::parse("echo 'a;b'");
        assert_eq!(script.commands().len(), 1);
        let argv = script.commands()[0].determined_argv();
        assert_eq!(
            argv.as_deref(),
            Some(&["echo".to_owned(), "a;b".to_owned()][..])
        );
    }

    #[test]
    fn a_pipeline_is_one_step_of_two_commands() {
        let script = Script::parse("cargo build 2>&1 | tail -20");
        assert_eq!(script.commands().len(), 2);
        assert_eq!(script.steps().len(), 1);
        assert_eq!(script.steps()[0].stages, vec![0, 1]);
        assert_eq!(script.commands()[0].program(), Some("cargo"));
        assert_eq!(script.commands()[1].program(), Some("tail"));
    }

    #[test]
    fn and_and_or_join_steps() {
        let script = Script::parse("a && b || c");
        assert_eq!(script.steps().len(), 3);
        assert_eq!(script.steps()[0].connector, Connector::Always);
        assert_eq!(script.steps()[1].connector, Connector::And);
        assert_eq!(script.steps()[2].connector, Connector::Or);
    }

    #[test]
    fn a_redirect_binds_to_its_own_command() {
        let script = Script::parse("echo hi > out.txt 2>&1");
        assert_eq!(script.commands().len(), 1);
        let redirects = script.commands()[0].redirects();
        assert_eq!(redirects.len(), 2);
        assert_eq!(redirects[0].operator, RedirectOp::Write);
        assert_eq!(redirects[0].target.value(), Some("out.txt"));
        assert_eq!(redirects[0].descriptor(), 1);
        assert_eq!(redirects[1].operator, RedirectOp::Dup);
        assert_eq!(redirects[1].descriptor(), 2);
        assert!(!redirects[1].operator.names_a_path());
    }

    #[test]
    fn an_input_redirect_is_read() {
        let script = Script::parse("sort < names.txt");
        let redirects = script.commands()[0].redirects();
        assert_eq!(redirects.len(), 1);
        assert_eq!(redirects[0].operator, RedirectOp::Read);
        assert_eq!(redirects[0].descriptor(), 0);
        assert!(!redirects[0].operator.writes());
    }

    #[test]
    fn a_redirect_before_the_command_still_binds_to_it() {
        let script = Script::parse("> out.txt echo hi");
        assert_eq!(script.commands().len(), 1);
        assert_eq!(script.commands()[0].program(), Some("echo"));
        assert_eq!(script.commands()[0].redirects().len(), 1);
    }

    #[test]
    fn substitution_checked_finds_the_command_inside_a_substitution()
    -> Result<(), Box<dyn std::error::Error>> {
        let script = Script::parse("echo $(rm -rf /)");
        // Both commands are reported: the outer one, and the one the shell
        // would run to build its argument.
        assert_eq!(script.commands().len(), 2);
        assert_eq!(script.commands()[0].program(), Some("echo"));
        assert_eq!(script.commands()[1].program(), Some("rm"));
        assert_eq!(script.commands()[1].depth(), 1);
        // And the outer argument is not determined, so the script is refused
        // even though both commands are visible.
        assert!(!script.is_determined());
        let hazard = script.first_hazard().ok_or("a substitution is a hazard")?;
        assert_eq!(hazard.kind(), HazardKind::Substitution);
        assert_eq!(hazard.line(), 1);
        assert!(script.commands()[0].determined_argv().is_none());
        Ok(())
    }

    #[test]
    fn substitution_checked_does_not_put_a_nested_command_in_a_step() {
        let script = Script::parse("echo $(ls)");
        assert_eq!(script.steps().len(), 1);
        assert_eq!(script.steps()[0].stages, vec![0]);
    }

    #[test]
    fn a_backtick_substitution_is_the_same_hazard() {
        let script = Script::parse("echo `ls`");
        assert_eq!(script.commands().len(), 2);
        assert_eq!(script.commands()[1].program(), Some("ls"));
        assert_eq!(
            script.first_hazard().map(Hazard::kind),
            Some(HazardKind::Substitution)
        );
    }

    #[test]
    fn an_unparseable_script_is_a_hazard_not_a_panic() {
        let script = Script::parse("if true; then echo hi");
        assert!(!script.is_determined());
        assert_eq!(
            script.first_hazard().map(Hazard::kind),
            Some(HazardKind::Unparseable)
        );
    }

    #[test]
    fn bash_c_is_nesting() {
        let script = Script::parse("bash -c 'rm -rf /'");
        assert_eq!(
            script.first_hazard().map(Hazard::kind),
            Some(HazardKind::Nesting)
        );
    }

    #[test]
    fn every_shell_invocation_is_nesting() -> Result<(), Box<dyn std::error::Error>> {
        for source in [
            "bash",
            "bash --version",
            "bash -s",
            "bash -",
            "bash --",
            "bash -i",
            "bash -O extglob",
            "/bin/bash < run.sh",
            "/bin/bash -s < run.sh",
            "/bin/echo '/bin/echo PWNED > pwned-pipe.txt' | /bin/bash",
            "bash <&0",
            "bash /dev/fd/3",
            "bash -c 'rm -rf /'",
            "bash run.sh",
            "sh ./x",
            "zsh -f",
            "dash -c 'echo hi'",
            "ksh -c 'echo hi'",
            "csh -c 'echo hi'",
            "tcsh -c 'echo hi'",
            "fish -c 'echo hi'",
            // `busybox` is not itself a shell; the applet it is given is one.
            "busybox sh -c 'echo hi'",
            "busybox ash -c 'echo hi'",
            "busybox hush -c 'echo hi'",
            "busybox msh -c 'echo hi'",
            // A copy or a hardlink that keeps the prefix is the same
            // dispatcher: `appletlib.c` tests the first seven bytes, not
            // equality, and reads the applet from the following argument.
            "busybox.static hush -c 'echo hi'",
            "busybox-hush hush -c 'echo hi'",
            // `busybox_main` shifts one argument and dispatches again, so the
            // prefix stacks; reading one level saw `busybox` as an applet.
            "busybox busybox hush -c 'echo hi'",
            "busybox busybox busybox sh -c 'echo hi'",
            "busybox.static busybox hush -c 'echo hi'",
            // The same applet named as the program: a multi-call binary
            // dispatches on `argv[0]`, so a link named `hush` is the applet.
            "hush -c 'echo hi'",
            "msh -c 'echo hi'",
        ] {
            let script = Script::parse(source);
            assert!(!script.is_determined(), "{source} must be refused");
            // The kind, not just the refusal: a script that merely failed to
            // parse is a different answer to a different question.
            assert_eq!(
                script.first_hazard().map(Hazard::kind),
                Some(HazardKind::Nesting),
                "{source}: {:?}",
                script.hazards()
            );
        }

        // A shell is the file, not the word. `/usr/bin/rbash` is a link to
        // `bash`, and a link under a name no list holds is a shell all the same.
        // A string case cannot fail when the resolution is missing, so the
        // fixture is a real link and this test would go red without it.
        let dir = TempDir::new("shell-link")?;
        let shell = dir.join("rbash");
        std::os::unix::fs::symlink("/bin/bash", &shell)?;
        let source = format!("{} -c 'echo hi'", shell.display());
        let script = Script::parse(&source);
        assert!(!script.is_determined(), "{source} must be refused");
        let hazard = script
            .first_hazard()
            .ok_or_else(|| format!("{source} must name a hazard"))?;
        assert_eq!(hazard.kind(), HazardKind::Nesting, "{source}");
        assert!(
            hazard.detail().contains("bash"),
            "{source} must name the resolved shell: {}",
            hazard.detail()
        );

        // And the control: a link to a program that is not a shell is an
        // ordinary program. A check that refused every link would pass the case
        // above and be useless.
        let harmless = dir.join("myshell");
        std::os::unix::fs::symlink("/bin/echo", &harmless)?;
        let source = format!("{} hello", harmless.display());
        let script = Script::parse(&source);
        assert!(
            script.is_determined(),
            "{source} is not a shell: {:?}",
            script.hazards()
        );
        Ok(())
    }

    #[test]
    fn a_shell_with_a_stdin_heredoc_is_refused_for_both_reasons() {
        // These are a shell and a stdin source at once, so the refusal may name
        // either; both are recorded, and the script is refused before it runs.
        for source in ["bash <<< 'echo hi'", "bash <<EOF\n/bin/echo hi\nEOF\n"] {
            let script = Script::parse(source);
            assert!(!script.is_determined(), "{source}");
            for kind in [HazardKind::Nesting, HazardKind::Heredoc] {
                assert!(
                    script.hazards().iter().any(|hazard| hazard.kind() == kind),
                    "{source} must report {kind}: {:?}",
                    script.hazards()
                );
            }
        }
    }

    #[test]
    fn a_shell_with_a_process_substitution_is_refused() {
        // The process substitution is refused as needing a shell, and the
        // command it feeds is a shell: both are recorded, and neither runs.
        for source in ["bash < <(echo hi)", "bash <(echo hi)"] {
            let script = Script::parse(source);
            assert!(!script.is_determined(), "{source}");
            for kind in [HazardKind::Unsupported, HazardKind::Nesting] {
                assert!(
                    script.hazards().iter().any(|hazard| hazard.kind() == kind),
                    "{source} must report {kind}: {:?}",
                    script.hazards()
                );
            }
        }
    }

    #[test]
    fn a_process_builtin_is_refused_by_name() {
        for source in [
            "exec bash",
            "exec /bin/echo hi",
            "command bash",
            "builtin echo",
        ] {
            let script = Script::parse(source);
            let Some(hazard) = script.first_hazard() else {
                panic!("{source} must be refused");
            };
            assert_eq!(hazard.kind(), HazardKind::Unsupported, "{source}");
            assert!(
                hazard
                    .detail()
                    .contains(source.split(' ').next().unwrap_or(source)),
                "{source} must be named: {}",
                hazard.detail()
            );
        }
    }

    #[test]
    fn a_shell_inside_a_subshell_is_refused() {
        for source in ["( bash )", "( bash < run.sh )", "( exec bash )"] {
            let script = Script::parse(source);
            assert!(!script.is_determined(), "{source} must be refused");
            assert_eq!(
                script.first_hazard().map(Hazard::kind),
                Some(HazardKind::Unsupported),
                "{source}: {:?}",
                script.hazards()
            );
        }
    }

    #[test]
    fn eval_and_source_are_nesting() {
        for source in ["eval 'echo hi'", "source ./setup.sh", ". ./setup.sh"] {
            let script = Script::parse(source);
            assert_eq!(
                script.first_hazard().map(Hazard::kind),
                Some(HazardKind::Nesting),
                "{source}"
            );
        }
        // An `eval` whose argument is an expansion is refused either way: the
        // expansion is reported first because the words are read first.
        assert!(!Script::parse("eval \"$X\"").is_determined());
    }

    #[test]
    fn a_variable_expansion_is_not_determined() -> Result<(), Box<dyn std::error::Error>> {
        let script = Script::parse("rm -rf $HOME");
        assert!(!script.is_determined());
        let hazard = script.first_hazard().ok_or("an expansion is a hazard")?;
        assert_eq!(hazard.kind(), HazardKind::Expansion);
        assert_eq!(hazard.column(), 8);
        Ok(())
    }

    #[test]
    fn a_quoted_expansion_is_still_an_expansion() {
        let script = Script::parse("echo \"$HOME/x\"");
        assert_eq!(
            script.first_hazard().map(Hazard::kind),
            Some(HazardKind::Expansion)
        );
    }

    #[test]
    fn a_glob_is_not_determined() {
        for source in ["rm -rf *", "ls *.rs", "ls [abc]", "ls ~/x", "ls {a,b}"] {
            let script = Script::parse(source);
            assert!(!script.is_determined(), "{source} must not be determined");
            assert_eq!(
                script.first_hazard().map(Hazard::kind),
                Some(HazardKind::Expansion),
                "{source}"
            );
        }
    }

    #[test]
    fn an_escaped_glob_is_a_literal() {
        let script = Script::parse("ls \\*.rs");
        assert!(script.is_determined(), "{:?}", script.hazards());
        assert_eq!(
            script.commands()[0].determined_argv().as_deref(),
            Some(&["ls".to_owned(), "*.rs".to_owned()][..])
        );
    }

    #[test]
    fn an_assignment_is_kept_apart_from_the_argv() {
        let script = Script::parse("FOO=bar cargo build");
        let command = &script.commands()[0];
        assert_eq!(command.program(), Some("cargo"));
        assert_eq!(command.assignments().len(), 1);
        assert_eq!(command.assignments()[0].value(), Some("FOO=bar"));
        assert_eq!(
            command.determined_argv().as_deref(),
            Some(&["cargo".to_owned(), "build".to_owned()][..])
        );
    }

    #[test]
    fn an_assignment_alone_is_refused() {
        let script = Script::parse("FOO=bar");
        assert_eq!(
            script.first_hazard().map(Hazard::kind),
            Some(HazardKind::Unsupported)
        );
    }

    #[test]
    fn a_background_job_is_refused() {
        let script = Script::parse("sleep 10 &");
        assert_eq!(
            script.first_hazard().map(Hazard::kind),
            Some(HazardKind::Background)
        );
    }

    #[test]
    fn a_heredoc_is_refused() {
        let script = Script::parse("cat <<EOF\nhi\nEOF\n");
        assert_eq!(
            script.first_hazard().map(Hazard::kind),
            Some(HazardKind::Heredoc)
        );
    }

    #[test]
    fn control_flow_is_refused_by_name() {
        for source in [
            "for f in a b; do echo $f; done",
            "while true; do echo x; done",
            "if true; then echo hi; fi",
            "f() { echo hi; }",
            "( echo hi )",
            "{ echo hi; }",
            "export FOO=bar",
            "! true",
            "[ -f x ]",
        ] {
            let script = Script::parse(source);
            assert!(!script.is_determined(), "{source} must be refused");
            // The kind is asserted too: `is_determined` alone would be satisfied
            // by a script that merely failed to parse, which is a different
            // answer to a different question.
            assert_eq!(
                script.first_hazard().map(Hazard::kind),
                Some(HazardKind::Unsupported),
                "{source}"
            );
        }
    }

    #[test]
    fn a_shell_given_a_script_file_is_nesting() {
        for source in ["/bin/bash run.sh", "bash scripts/build.sh", "sh ./x"] {
            let script = Script::parse(source);
            assert_eq!(
                script.first_hazard().map(Hazard::kind),
                Some(HazardKind::Nesting),
                "{source}"
            );
        }
    }

    #[test]
    fn a_shell_flag_with_a_value_is_refused_rather_than_guessed() {
        // `-o pipefail` is a flag and its value, not a script file. A shell is
        // refused whatever its argv, so this is the same refusal as `bash`.
        assert_eq!(
            Script::parse("bash -o pipefail run.sh")
                .first_hazard()
                .map(Hazard::kind),
            Some(HazardKind::Nesting)
        );
    }

    #[test]
    fn a_newline_separates_commands() {
        let script = Script::parse("echo a\necho b\n");
        assert_eq!(script.commands().len(), 2);
        assert_eq!(script.steps().len(), 2);
    }

    #[test]
    fn an_empty_source_has_nothing_to_run() {
        let script = Script::parse("");
        assert_eq!(script.commands(), []);
        assert!(script.is_determined());
    }

    #[test]
    fn a_comment_is_not_a_command() {
        let script = Script::parse("# just a note\necho hi\n");
        assert_eq!(script.commands().len(), 1);
        assert!(script.is_determined());
    }

    #[test]
    fn a_double_quoted_word_keeps_its_space() {
        let script = Script::parse("echo \"a b\"");
        assert_eq!(
            script.commands()[0].determined_argv().as_deref(),
            Some(&["echo".to_owned(), "a b".to_owned()][..])
        );
    }

    #[test]
    fn a_concatenation_of_a_literal_and_a_quoted_string_is_determined() {
        let script = Script::parse("echo a\"b\"c");
        assert_eq!(
            script.commands()[0].determined_argv().as_deref(),
            Some(&["echo".to_owned(), "abc".to_owned()][..])
        );
    }

    #[test]
    fn an_escaped_space_is_one_word() {
        let script = Script::parse("echo a\\ b");
        assert_eq!(
            script.commands()[0].determined_argv().as_deref(),
            Some(&["echo".to_owned(), "a b".to_owned()][..])
        );
    }

    #[test]
    fn a_command_is_found_after_a_connector_that_would_hide_it() {
        // The whole point: a checker reading the first word sees `ls`.
        let script = Script::parse("ls && rm -rf /");
        assert_eq!(script.commands().len(), 2);
        assert_eq!(script.commands()[1].program(), Some("rm"));
        assert_eq!(
            script.commands()[1].determined_argv().as_deref(),
            Some(&["rm".to_owned(), "-rf".to_owned(), "/".to_owned()][..])
        );
        assert_eq!(commands("ls && rm -rf /").len(), 2);
    }

    #[test]
    fn every_hazard_names_a_line_and_a_column() -> Result<(), Box<dyn std::error::Error>> {
        let script = Script::parse("echo ok\necho $HOME\n");
        let hazard = script.first_hazard().ok_or("an expansion is a hazard")?;
        assert_eq!(hazard.line(), 2);
        assert!(hazard.column() >= 6);
        assert!(hazard.reason().contains("line 2"));
        Ok(())
    }
}
