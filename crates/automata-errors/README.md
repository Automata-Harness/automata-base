# automata-errors

The error taxonomy and its model-facing formatting.

[![crates.io](https://img.shields.io/crates/v/automata-errors.svg)](https://crates.io/crates/automata-errors)
[![docs.rs](https://img.shields.io/docsrs/automata-errors)](https://docs.rs/automata-errors)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](../../Cargo.toml)

## Status

Pre-1.0 (`0.x`). The API may change between minor releases while the workspace
is stabilized. This crate is part of the crates.io publication set of
[`automata-base`](../../README.md); see the [umbrella architecture
docs](../../../automata/docs/architecture.md) for the surrounding system.

## Install

```sh
cargo add automata-errors
```

## What it does

`automata-errors` is the Rust half of the error contract in
[docs/errors.md](../../docs/errors.md). It gives tool results, kernel calls,
client responses and events one refusal shape instead of letting each surface
invent its own.

- `ErrorCode` is the closed set of refusal codes. `ErrorCode::class` maps each
  code to one `ErrorClass` (`terminal`, `retryable`, `needs-human`), and
  `retryable` is derived from the class. `ErrorCode::parse` refuses unknown
  spellings; they are reported as `internal.unexpected`.
- `Catalog` holds the per-code hint and next actions. `Category` groups codes
  for documents and surface formatting.
- `ErrorReport` carries the code, one sentence, structured `Detail` and `Fact`
  values, request metadata and the renderer. `render` takes a `Redact`
  filter and writes an oversized body through an `ArtifactSink` once it passes
  `INLINE_TOKEN_CAP`, so a refusal never emits an unredacted credential.
- `to_redacted_json` is the only path to the record's wire form and applies the
  same filter.

A refusal tells the model what to do next: the code selects the reaction, the
hint names the fix, and an empty result list is a successful call rather than a
refusal.

## Example

```rust
use automata_errors::{ArtifactSink, ErrorCode, ErrorReport, Fact};
use std::io;
use std::path::PathBuf;

struct Memory;

impl ArtifactSink for Memory {
    fn write(&self, name: &str, _body: &str) -> io::Result<PathBuf> {
        Ok(PathBuf::from(name))
    }
}

fn main() -> Result<(), automata_errors::TaxonomyError> {
    let report = ErrorReport::new(ErrorCode::PathNotFound, "`a.txt` is not under the root")?
        .with_detail("path", Fact::text("a.txt")?)?
        .with_request_id("run-42")?;
    let rendered = report.render(&|text: &str| text.to_owned(), &Memory);

    assert!(rendered.inline.contains("path.not_found: "));
    assert!(rendered.inline.contains("next: "));
    assert!(!report.retryable());
    assert_eq!(report.docs_link(), "docs/errors.md#path");
    Ok(())
}
```

## Features and platform notes

No optional Cargo features are defined; the crate builds its default feature
set. The minimum supported Rust version is 1.100. The crate has no
platform-specific code.

## Documentation

- API reference: <https://docs.rs/automata-errors>
- Error taxonomy reference: [../../docs/errors.md](../../docs/errors.md)
- Providers and errors: [../../docs/providers.md](../../docs/providers.md)
- Repository: <https://github.com/Automata-Harness/automata-base>
- Workspace README: [../../README.md](../../README.md)
- Umbrella architecture: [../../../automata/docs/architecture.md](../../../automata/docs/architecture.md)

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).

## Contributing and security

Contributions use Angular commit messages with a DCO `Signed-off-by:` trailer
and target `dev`; see [CONTRIBUTING.md](../../CONTRIBUTING.md). Report
vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md) and
review the security claims in [docs/security.md](../../docs/security.md).
