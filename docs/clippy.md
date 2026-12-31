# Rust lint policy

- `[workspace.lints.rust]`: `unsafe_code = "forbid"`, `warnings = "deny"`,
  `unused_must_use = "deny"`.
- `[workspace.lints.clippy]`: `all`, `pedantic` and `nursery` are `deny`;
  `unwrap_used`, `expect_used`, `todo` and `dbg_macro` are `deny`.
- `clippy.toml` sets `max-fn-params-bools = 0` and has no test
  relaxations: `unwrap_used` and `expect_used` stay denied in tests too.

## Removed workspace allows

The following rows were removed and the sites fixed:

| Lint                   | Sites |
| ---------------------- | ----- |
| `use_self`             | 2595  |
| `missing_const_for_fn` | 1190  |
| `must_use_candidate`   | 536   |

`crates/automata-lsp` also lost its 60-entry crate-level allow block; the four
remaining findings were fixed (display helper, match arms, position arguments,
unused mutable receiver). `clippy::redundant_clone` has no allow in the base,
TUI, daemon or GUI workspaces.

## Removed per-site suppressions

Every per-site `#[allow(...)]` and `#[expect(...)]` in `crates/**/*.rs` was
removed and the finding fixed: 106 attributes across 53 files, 111 lint entries
because five attributes carried two lints.

| Lint                                                                                                                                                                                                              | Entries |
| ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------- |
| `clippy::too_many_lines`                                                                                                                                                                                          | 48      |
| `clippy::too_many_arguments`                                                                                                                                                                                      | 8       |
| `clippy::struct_excessive_bools`                                                                                                                                                                                  | 8       |
| `clippy::needless_pass_by_value`                                                                                                                                                                                  | 8       |
| `clippy::cast_possible_truncation`                                                                                                                                                                                | 6       |
| `clippy::ptr_arg`                                                                                                                                                                                                 | 6       |
| `dead_code`                                                                                                                                                                                                       | 6       |
| `clippy::trivially_copy_pass_by_ref`                                                                                                                                                                              | 4       |
| `clippy::suboptimal_flops`                                                                                                                                                                                        | 4       |
| `clippy::cast_sign_loss`                                                                                                                                                                                          | 4       |
| `clippy::significant_drop_tightening`                                                                                                                                                                             | 2       |
| `clippy::cast_precision_loss`, `clippy::derive_partial_eq_without_eq`, `clippy::expect_used`, `clippy::imprecise_flops`, `clippy::literal_string_with_formatting_args`, `clippy::type_complexity`, `missing_docs` | 1 each  |

The long functions were split into named helpers, argument clusters became
structs, bool clusters became grouped records (JSON kept flat with
`serde(flatten)` where the shape is on the wire), and the intentional float
narrowings use explicit checked conversions. No site gained a new suppression.

The 12 `#[allow(unsafe_code)]` marks in `automata-sandbox-exec` stay: that
crate declares `unsafe_code = "deny"` itself and marks each syscall item, which
is the documented exemption the offline gate counts. They are not finding
suppressions.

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
