# automata-secrets

Credential resolution, zeroization and redaction.

[![crates.io](https://img.shields.io/crates/v/automata-secrets.svg)](https://crates.io/crates/automata-secrets)
[![docs.rs](https://img.shields.io/docsrs/automata-secrets)](https://docs.rs/automata-secrets)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv-and-platform)

## Status

Version 0.x, pre-1.0. The crate is published to crates.io and part of the
[Automata harness](https://github.com/Automata-Harness/automata). The API may
change before 1.0.

## Install

```sh
cargo add automata-secrets
```

## What it does

`automata-secrets` resolves a provider credential from three sources, first
match wins: an OS keyring through the `Keyring` trait, the credentials file at
`~/.config/automata/credentials.toml` (mode `0600`, owned by the user), and the
environment variable named by the provider entry. A wrong source is a typed
refusal, not a silent fall-through: a loose file mode or foreign owner fails
resolution instead of resolving from a weaker source.

The crate also owns the redaction filter (`redact` and `Redactor`) that runs on
every outbound string, the zeroizing `Secret` type, OAuth PKCE helpers and the
audit record for credential use. It never prints a secret, never accepts one
from argv, and never stores one in an error.

```rust,no_run
use automata_secrets::{Broker, ProviderEntry};

fn main() -> Result<(), automata_secrets::SecretError> {
    let broker = Broker::new();
    let entry = ProviderEntry::new("openai").with_env("OPENAI_API_KEY");
    let resolved = broker.resolve(&entry)?;
    println!("{} from {}", resolved.provider(), resolved.source());
    let _ = resolved.expose();
    Ok(())
}
```

The example is marked `no_run` because resolution reads the process
environment, the user's credentials file and, on Linux, `secret-tool`;
documentation builds must not touch real credentials.

## MSRV and platform

- Minimum supported Rust version: 1.100 (edition 2024).
- No Cargo feature flags are defined; docs.rs builds with `all-features`.
- `SystemKeyring` selects a platform backend: `secret-tool` on Linux (also
  exported as `SecretToolKeyring`), `security` on macOS and PowerShell on
  Windows. Other targets fall back to `UnavailableKeyring`, which reports an
  unavailable reason and lets resolution continue to the file and environment.

## Documentation

- API reference: <https://docs.rs/automata-secrets>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Umbrella architecture: <https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md>
- Umbrella security claims: <https://github.com/Automata-Harness/automata/blob/dev/docs/security.md>

## Contributing and security

Angular commits with a DCO `Signed-off-by:` trailer, PRs against `dev`, and
the repository gates are described in [CONTRIBUTING.md](../../CONTRIBUTING.md).
Report vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md);
never include credential values, tokens or personal data in a report.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
