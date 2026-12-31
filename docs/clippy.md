# Rust lint policy

- `[workspace.lints.rust]`: `unsafe_code = "forbid"`, `warnings = "deny"`,
  `unused_must_use = "deny"`.
- `[workspace.lints.clippy]`: `all`, `pedantic` and `nursery` are `deny`;
  `unwrap_used`, `expect_used`, `todo` and `dbg_macro` are `deny`.
- `clippy.toml` only relaxes `unwrap`/`expect`/`print` inside tests.

## Removed workspace allows

The following rows were removed and the sites fixed:

| Lint | Sites |
|---|---|
| `use_self` | 2595 |
| `missing_const_for_fn` | 1190 |
| `must_use_candidate` | 536 |

`crates/automata-lsp` also lost its 60-entry crate-level allow block; the four
remaining findings were fixed (display helper, match arms, position arguments,
unused mutable receiver). `clippy::redundant_clone` has no allow in the base,
TUI, daemon or GUI workspaces.

## Retained allow

`unnecessary_wraps` remains allowed. The house test convention returns
`Result<(), Box<dyn Error>>` even when a test body cannot fail; 306 test
signatures are the measured population. Changing them would be a convention
change, not a lint fix. The production site is documented in
`crates/automata-cli/src/run.rs` in the daemon repository.

Every other suppression is a new item with a measured reason; do not add a
blanket `#[allow]` or `#[expect]`.

## Commands

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
RUSTDOCFLAGS="-Dwarnings" cargo doc --workspace --no-deps --all-features --locked
cargo test --workspace --locked
```