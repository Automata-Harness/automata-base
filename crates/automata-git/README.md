# automata-git

Lanes: worktrees, branches and commit policy.

[![crates.io](https://img.shields.io/crates/v/automata-git)](https://crates.io/crates/automata-git) [![docs.rs](https://img.shields.io/docsrs/automata-git)](https://docs.rs/automata-git) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/Automata-Harness/automata-base#license) [![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base/blob/dev/Cargo.toml)

## Status

`0.x` (currently `0.1.0`): APIs may change before 1.0. This crate is part of the 65-crate `automata-base` crates.io publication set. `dev` is the default integration branch and `main` is release-only; see the [umbrella repository](https://github.com/Automata-Harness/automata). GitHub Actions workflows are currently disabled; run the local gates.

## Install

```sh
cargo add automata-git
```

## What it does

This crate encodes the lane rules that keep parallel work in one repository safe. The layout is one integration worktree on `automata/dev`, one worktree and branch per item lane, and detached read-only reviewer checkouts for frozen commits.

`Repository` finds the primary worktree and the worktree a process stands in, so "the main checkout" and "my lane" are separate answers. `Coordinator` is a proof minted only when the handle was discovered from the coordinator worktree and that worktree is on `automata/dev`. Creating, freezing, retiring, merging and discarding lanes are methods on that proof, so an implementer worktree has no call that can land or delete its own work. One operation runs before the coordinator worktree exists: `Repository::bootstrap` creates the integration branch and coordinator worktree from the main checkout. `LaneName` validates one string once because it becomes both a branch suffix and a directory name.

Destructive operations refuse instead of prompting. `Coordinator::retire` refuses a dirty worktree or a branch that is not an ancestor of `automata/dev`, `Coordinator::merge` refuses a dirty integration tree and reports unmerged paths instead of resolving conflicts, `Coordinator::freeze` removes write permission from a reviewer checkout, and `ReviewCheckout::verify` checks that the checkout still points at the frozen commit with no changes. The read-only mode is a guardrail, not a containment boundary; the permission broker and Landlock are the boundary.

The public surface includes `Repository`, `Coordinator`, `LaneName`, `ItemLane`, `Integration`, `Merge`, `Retirement`, `ReviewCheckout`, `Worktree`, `LaneError`, `BRANCH_NAMESPACE`, `integration_branch`, `worktree_directory` and `coordinator_worktree`.

## Example

This example is `no_run` because it shells out to `git` and requires a repository whose integration worktree has already been bootstrapped on `automata/dev`.

```rust no_run
use automata_git::{LaneName, Repository};

fn main() -> Result<(), automata_git::LaneError> {
    let repository = Repository::discover(".")?;
    let coordinator = repository.coordinator()?;
    let name = LaneName::new("graph-labels")?;
    let lane = coordinator.start(&name)?;
    println!("{} on {}", lane.path().display(), lane.branch());
    Ok(())
}
```

## Feature flags and platform notes

No optional Cargo features are declared. MSRV is Rust 1.100 (edition 2024).

The crate invokes the `git` command-line tool with fixed argument vectors, so `git` must be installed and on `PATH`. It reads and writes worktrees through `git worktree`; commit message policy stays in `scripts/check-commit-msg` rather than being reimplemented here.

## Documentation

- API reference: [docs.rs/automata-git](https://docs.rs/automata-git)
- Source repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Local docs: [coordinator runbook](../../docs/runbook-coordinator.md), [Rust lint policy](../../docs/clippy.md)
- Umbrella docs: [architecture](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md), [coordinator runbook](https://github.com/Automata-Harness/automata/blob/dev/docs/runbook-coordinator.md)

## Contributing and security

Use Angular commit messages with a DCO `Signed-off-by:` trailer (`git commit -s`), and open PRs against `dev`. See [CONTRIBUTING.md](../../CONTRIBUTING.md). Install hooks with `bash scripts/install-hooks.sh`, and run the local gates with `bash scripts/ci/gates.sh`; a missing tool is exit 2, never green.

Report vulnerabilities through [SECURITY.md](../../SECURITY.md); do not open a public issue for an exploitable defect. Security design notes are in [docs/security.md](../../docs/security.md).

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and [LICENSE-APACHE](../../LICENSE-APACHE).
