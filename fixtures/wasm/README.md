# Guest fixtures

Ten components, each one property the host tests turn on:

| file | feature | what it does |
|---|---|---|
| `granted-tool.wasm` | `granted-tool` | calls `call-tool("echo", "hello")`, then logs the answer |
| `granted-read.wasm` | `granted-read` | reads `inside.txt` under a granted root, then logs it |
| `denied-read.wasm` | `denied-read` | calls `read-file("secret.txt")` without a read grant |
| `fuel-loop.wasm` | `fuel-loop` | never returns; the fuel budget stops it |
| `output-flood.wasm` | `output-flood` | emits a 256-byte render block against a 16-byte output budget |
| `wasi-import.wasm` | `granted-tool` built for `wasm32-wasip2` | imports `wasi:cli`, `wasi:io` and `wasi:clocks`; the host refuses it before instantiating |
| `host-functions.wasm` | `host-functions` | calls seven of the eight host functions; `read-file` needs a granted root and has its own fixture |
| `command-echo.wasm` | `command-echo` | joins the user's words into the command answer |
| `render-upper.wasm` | `render-upper` | uppercases the block it is asked to render |
| `event-record.wasm` | `event-record` | logs `name:payload` for the event it receives |

The tool fixtures target `tool-addon`; `command-echo`, `render-upper` and
`event-record` target their own worlds. Every fixture except `wasi-import`
imports only `replen:addon/host` and nothing else - no WASI filesystem, no WASI
sockets, no clock. `wasi-import` is the deliberate negative: built for
`wasm32-wasip2`, it imports `wasi:cli`, `wasi:io` and `wasi:clocks`, and the
host refuses it before it is instantiated, which is the ambient-authority
assertion made executable.

The same fixtures also carry the capability denials: `denied-read` is the
un-granted `fs:read`, `granted-tool` run without a tool grant is `tool:call`,
`host-functions` run without `event:emit` stops at `emit-event`, and
`output-flood` run without `ui:pane` stops at `render-block`. The host tests
assert each one is a typed `denied` refusal naming the addon and the
capability, and that none of them disables the addon.

## Integrity

`SHA256SUMS` records the SHA-256 of every binary here and of the guest source
that produced it (`guests/src/lib.rs`, `guests/guest.Cargo.toml.txt` and `guests/guest.Cargo.lock.txt`).
`the_fixtures_match_their_recorded_sha256` in `tests/host.rs` recomputes them
with `sha256sum`, so a binary edited by hand and a guest source changed without
the rebuild that should follow it both fail the suite. The digests are one
commit unit with the binaries: a rebuild is not finished until they are
refreshed.

## Why the binaries are checked in

`cargo test -p replen-wasm` must not need a wasm target, a `wasm-tools` binary or a
network. The components are 16-50 KiB each and are inputs, like a golden file.
The source that produced them is in `fixtures/wasm/guests/` and is not a workspace
member.

## Rebuilding them

The guest source uses `wit-bindgen` 0.57.1, and the components were encoded by
`wasm-tools` 1.263.0. Both were present when the fixtures were made; neither is
a prerequisite of the gate.

To rebuild, copy `guests/guest.Cargo.toml.txt` and `guests/guest.Cargo.lock.txt`
to `guests/Cargo.toml` and `guests/Cargo.lock` for the duration of the build,
then remove the copied files before committing so the repository keeps one
Cargo manifest at its root.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-tools --version 1.263.0 --locked
cp guests/guest.Cargo.toml.txt guests/Cargo.toml
cp guests/guest.Cargo.lock.txt guests/Cargo.lock

build() {
    feature=$1
    world=$2
    cargo build --manifest-path fixtures/wasm/guests/Cargo.toml \
        --target wasm32-unknown-unknown --release \
        --no-default-features --features "$feature"
    module=fixtures/wasm/guests/target/wasm32-unknown-unknown/release/replen_wasm_guests.wasm
    wasm-tools component embed src/replen-wasm/wit --world "$world" "$module" -o /tmp/opencode/embed.wasm
    wasm-tools component new /tmp/opencode/embed.wasm \
        -o "fixtures/wasm/$feature.wasm"
}

build granted-tool tool-addon
build granted-read tool-addon
build denied-read tool-addon
build fuel-loop tool-addon
build output-flood tool-addon
build host-functions tool-addon
build command-echo command-addon
build render-upper render-addon
build event-record event-addon

# The negative fixture: a `wasm32-wasip2` build of the same guest imports WASI
# by default, so the host's import check can refuse it before instantiation.
cargo build --manifest-path fixtures/wasm/guests/Cargo.toml \
    --target wasm32-wasip2 --release \
    --no-default-features --features granted-tool
cp fixtures/wasm/guests/target/wasm32-wasip2/release/replen_wasm_guests.wasm \
    fixtures/wasm/wasi-import.wasm
rm -f guests/Cargo.toml guests/Cargo.lock
```

The built component carries no adapter. `wit-bindgen` generates the canonical
ABI exports and `cabi_realloc`; `wasm-tools component embed` adds the WIT world
and `component new` encodes the component without adding a WASI preview1
adapter, because the guest imports none.
