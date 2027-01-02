//! The shell parser: what the shell will actually run.
//!
//! A command string is not a command. `ls; rm -rf /` is two commands, `echo
//! "a;b"` is one, `cat $(find . -name '*.rs')` is two processes and an argv
//! nobody knows until the inner one has run. A checker that reads a command
//! line and matches it against an allowlist therefore disagrees with the shell
//! about where the first command ends - and the shell is the one that executes.
//! That disagreement is the whole bug class this crate exists to remove: the
//! allowlist says `ls`, the shell runs `rm`.
//!
//! So the answer is not a better string matcher. It is the grammar the shell
//! itself is generated from. [`Script::parse`] parses with `tree-sitter-bash`,
//! the grammar of bash, and hands back the commands the shell would run:
//!
//! | What the shell does | What [`Script`] reports |
//! |---|---|
//! | a simple command | one [`Command`] with its argv words |
//! | `a \| b` | one [`Step`] with two stages |
//! | `a && b`, `a \|\| b`, `a; b` | steps joined by [`Connector`] |
//! | `> f`, `2>&1`, `< f` | [`Redirect`] on the command they bind to |
//! | `$(...)`, backticks | the inner commands, parsed as commands of their own |
//! | `FOO=bar cmd` | [`Command::assignments`], kept apart from the argv |
//!
//! # Every command is found, including the ones inside a substitution
//!
//! [`Script::commands`] is **flat**: it lists every simple command in the
//! source, at any nesting depth, in source order. A command substitution's
//! body is in that list. That is deliberate, and it is the property the
//! "check every segment" rule needs to be structural rather than careful: a
//! checker walks one list, and there is no second place where a command could
//! hide. `echo $(rm -rf /)` reports two commands, the second being `rm -rf /`.
//!
//! # What is not determined is not guessed
//!
//! Some of what the shell runs cannot be known before it runs: a variable
//! expansion, a glob, a command substitution, a heredoc body. Those are not
//! silently passed through as text. Each one is a [`Hazard`], and a script with
//! a hazard is not safe to run: [`Script::is_determined`] is false, and the
//! caller refuses. The same goes for the constructs this parser does not model
//! (a loop, a conditional, a function, a subshell, a shell - `-c`, a script file
//! or standard input - and a process builtin), which are reported as hazards by
//! name rather than being treated as ordinary text.
//!
//! A hazard is a refusal, never an assumption. `$HOME` is not `/home/someone`;
//! `*.rs` is not "whatever is in the directory"; `bash -c "..."` is a second
//! parser the caller did not run, and so is every other way a shell is given
//! commands. There is no argv shape for a shell that this crate treats as a
//! determined command: the inputs a shell reads are open, and refusing the
//! program removes the class instead of chasing its spellings.
//!
//! # A shell is a file, not a spelling
//!
//! "The program is a shell" cannot be answered by looking at the word that was
//! typed. `/usr/bin/rbash` is a link to `bash`; the kernel runs `bash`, and a
//! list of names that does not hold `rbash` would wave it through - which is
//! exactly the defect that made this rule a resolution. [`shell_named`] matches
//! the located name (the `argv[0]` the child receives), the name of the file it
//! resolves to, and the applet a multi-call binary dispatches on, so a link to
//! a shell is a shell whatever it is called, and `busybox hush` and a link
//! named `hush` are the same shell applet. A basename beginning `busybox` is
//! the multi-call binary itself, so a copy named `busybox.static` or a hardlink
//! named `busybox-hush` consumes its arguments too: that is the prefix busybox
//! dispatches on. `busybox_main` shifts one argument and calls the dispatch
//! again, so the prefix can stack - `busybox busybox hush` is a shell through
//! two steps - and the model follows every prefix to the first name that is not
//! one. The located name is passed after `resolve` strips its `.` components
//! and trailing separator, because that is the name the kernel hands the
//! child: `./sh/` against a multi-call file is the `sh` applet, not an empty
//! name that leaves `-c` as the dispatch.
//! The list of names, [`is_shell_name`], says what shells and their
//! applets are called; resolution says which file carries the name. The list is
//! a sample, not a closure: `nu`, `elvish`, `xonsh` and `osh` are shells it does
//! not hold, and the wrapper class below is where that gap is stated.
//!
//! What resolution still cannot see is a shell *copied* under an unrelated name,
//! or a hardlink, which [`std::fs::canonicalize`] does not collapse. That is the
//! wrapper class `docs/permissions.md` documents: `env`, `nice`, `timeout`,
//! `setsid`, a `#!` line and `find -exec` run the program they are given, and the
//! sandbox (R2.8) is the boundary around the call. The rule is honest about
//! that limit rather than a longer list pretending otherwise.
//!
//! # The parse is total
//!
//! [`Script::parse`] returns a [`Script`] for every input, including input that
//! does not parse: a syntax error is an [`HazardKind::Unparseable`] hazard with
//! its position, and the rest of the tree is still reported. There is no error
//! type to unwrap and no `Result` a caller could `?` past, because the caller's
//! next act is to refuse - and a refusal needs the position, not a panic.
//!
//! # What this crate is not
//!
//! It does not run anything and it does not know the permission broker. It
//! resolves one path and only one: the program's own, to ask what file a command
//! would start. That resolution is the parser's when the command writes an
//! absolute path, and the executor's when it does not, because only the executor
//! knows the working directory; `replen-tools` asks the broker about each command
//! and each redirect target, and `docs/permissions.md` says why the two halves
//! are separate.
//!
//! ```no_run
//! use replen_base::replen_shell::Script;
//!
//! let script = Script::parse("cargo build 2>&1 | tail -20");
//! assert!(script.is_determined());
//! assert_eq!(script.steps().len(), 1);
//! assert_eq!(script.commands().len(), 2);
//!
//! let sneaky = Script::parse("ls; rm -rf /");
//! assert_eq!(sneaky.commands().len(), 2);
//! assert_eq!(sneaky.commands()[1].program(), Some("rm"));
//! ```

#![deny(missing_docs)]

mod parse;
mod program;
mod script;

pub use parse::parse;
pub use program::{is_shell_name, shell_named};
pub use script::{
    Command, Connector, Hazard, HazardKind, Redirect, RedirectOp, Script, Step, Word,
};
