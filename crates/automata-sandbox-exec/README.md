# automata-sandbox-exec

[![crates.io](https://img.shields.io/crates/v/automata-sandbox-exec.svg)](https://crates.io/crates/automata-sandbox-exec) [![docs.rs](https://img.shields.io/docsrs/automata-sandbox-exec.svg)](https://docs.rs/automata-sandbox-exec) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base/blob/dev/Cargo.toml)

Applies a landlock ruleset, then execs.

## Status

Pre-1.0 (`0.x`). The API may change before 1.0. This crate is part of the
crates.io publication set of [automata-base](../../README.md); `dev` is the
integration branch and `main` is release-only. See the
[umbrella project](https://github.com/Automata-Harness/automata) for overall
status and component relationships.

## Install

```sh
cargo install automata-sandbox-exec
```

This crate installs the `automata-sandbox-exec` binary. It has no runtime library
dependencies; launchers such as `automata-sandbox` invoke it with a profile
written as argv.

## What it does

`automata-sandbox-exec` is the containment boundary for a kernel process. It is
a separate binary in front of the interpreter so that the ruleset is active
before any user code runs.

The order is fixed and fail-closed:

1. Parse and validate the profile (the caller's own data, not user code).
2. Create a network namespace when the mode is `off`, before filesystem rules
   would confine the required `/proc` writes.
3. Build and apply the Landlock ruleset on Linux, or the Seatbelt path on macOS.
4. Write an audit line to stderr before control leaves the launcher.
5. `exec` the program; it never runs unconfined.

If landlock is missing, a grant cannot become a rule, or the network mode needs
an ABI the kernel lacks, the launcher exits with status 2 and the program never
starts. The refusal names the path or operation where possible.

Three actions are available: exec a program after `--`, print the ruleset and
apply nothing with `--explain`, or apply the ruleset and perform one operation
with `--probe OP:TARGET` to report the path, errno and allowed grants.

This is not a container. It confines a filesystem allowlist, TCP and supported
UDP ports, and pathname Unix socket resolution according to kernel ABI support;
it does not inspect connection contents or existing descriptors.

## Example

On Linux with Landlock available (paths must be absolute and already exist):

```sh
# Print the ruleset without applying it.
automata-sandbox-exec --cwd "$PWD" --net off --rw "$PWD" --explain

# Apply the ruleset, then exec a program.
automata-sandbox-exec --cwd "$PWD" --net off --rw "$PWD" --rx /usr -- /usr/bin/printf 'confined\n'
```

## Features, MSRV and platforms

No optional Cargo features are defined. The crate requires Rust 1.100 or newer
(edition 2024). Native Linux with Landlock is the primary backend; macOS uses the
Seatbelt backend; WSL2 requires a passing host check and Landlock kernel. Other
hosts, including native Windows, are refused with exit status 2. The crate
declares `unsafe_code = "deny"` and marks only its Landlock and network
namespace syscall bindings with item-level exemptions.

## Documentation

- API reference: [docs.rs/automata-sandbox-exec](https://docs.rs/automata-sandbox-exec)
- Source repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Profile model: [docs/permissions.md](../../docs/permissions.md)
- Security model: [docs/security.md](../../docs/security.md)
- Refusal codes: [docs/errors.md](../../docs/errors.md)
- Companion crate: [automata-sandbox](../automata-sandbox/README.md)
- Umbrella docs: [security](https://github.com/Automata-Harness/automata/blob/dev/docs/security.md),
  [terminal sandbox](https://github.com/Automata-Harness/automata/blob/dev/docs/security/terminal-sandbox.md)

## License and contributing

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE). Contributions follow
[CONTRIBUTING.md](../../CONTRIBUTING.md); open PRs against `dev` and sign commits
with DCO.

## Security

Report vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.
The launcher is one layer of the containment boundary. Do not treat import
policies, audit hooks or interpreter restrictions as a substitute for it. Report
sandbox bypasses through the private channel in [SECURITY.md](../../SECURITY.md).
