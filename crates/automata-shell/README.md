# automata-shell

The shell parser: what the shell will actually run.

[![crates.io](https://img.shields.io/crates/v/automata-shell.svg)](https://crates.io/crates/automata-shell)
[![docs.rs](https://img.shields.io/docsrs/automata-shell)](https://docs.rs/automata-shell)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv-and-platform)

## Status

Version 0.x, pre-1.0. The crate is published to crates.io and part of the
[Automata harness](https://github.com/Automata-Harness/automata). The API may
change before 1.0.

## Install

```sh
cargo add automata-shell
```

## What it does

A command string is not the same thing as the command the shell runs:
`ls; rm -rf /` is two commands, `echo "a;b"` is one, and `cat $(find .)` is
two processes. `automata-shell` parses with the `tree-sitter-bash` grammar and
reports, in plain data:

- steps joined by `Connector` values and pipelines with multiple stages;
- flat `commands()` across the whole source, including commands inside
  `$(...)` and backticks, so a checker cannot miss a nested command;
- redirects on the command they bind to, and shell assignments kept apart from
  argv;
- `Hazard` values for anything not determined before execution (expansions,
  globs, substitutions, heredocs, loops, conditionals, functions, subshells and
  shells such as `bash -c`);
- shell-name and path resolution via `is_shell_name` and `shell_named` so a
  link or multi-call applet named `sh` is recognized as a shell.

`Script::parse` is total: a syntax error becomes an `Unparseable` hazard with
its position and the rest of the tree is still reported. The crate does not
execute commands and does not decide permissions; `automata-tools` asks the
permission broker about each command and redirect target.

## Example

```rust
use automata_shell::Script;

fn main() {
    let script = Script::parse("cargo build 2>&1 | tail -20");
    assert!(script.is_determined());
    assert_eq!(script.steps().len(), 1);
    assert_eq!(script.commands().len(), 2);

    let sneaky = Script::parse("ls; rm -rf /");
    assert_eq!(sneaky.commands().len(), 2);
    assert_eq!(sneaky.commands()[1].program(), Some("rm"));
}
```

## MSRV and platform

- Minimum supported Rust version: 1.100 (edition 2024).
- No Cargo feature flags are defined; docs.rs builds with `all-features`.
- No OS-specific code paths; the crate links the `tree-sitter` runtime and the
  `tree-sitter-bash` grammar.

## Documentation

- API reference: <https://docs.rs/automata-shell>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Permissions and the wrapper class limit: [docs/permissions.md](../../docs/permissions.md)
- Umbrella architecture: <https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md>

## Contributing and security

Angular commits with a DCO `Signed-off-by:` trailer, PRs against `dev`, and
the repository gates are described in [CONTRIBUTING.md](../../CONTRIBUTING.md).
Report vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
