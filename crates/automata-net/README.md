# automata-net

HTTP with host policy, SSRF protection and redaction.

[![crates.io](https://img.shields.io/crates/v/automata-net.svg)](https://crates.io/crates/automata-net)
[![docs.rs](https://img.shields.io/docsrs/automata-net)](https://docs.rs/automata-net)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](Cargo.toml)

## Status

`0.x`. Pre-1.0, so the public API may change between minor releases. This crate
is part of the published `automata-base` workspace; see the
[automata-base README](../../README.md) and the
[umbrella Automata repository](../../../automata/README.md).

## Install

```sh
cargo add automata-net
```

## What it does

`automata-net` is the single surface for outbound HTTP in Automata. It enforces
four properties as refusals:

- SSRF protection: a host that resolves to a private, link-local, loopback or
  metadata address is refused before the request leaves, including through a
  redirect. Checked addresses are pinned into the transport.
- Network mode: `Off` makes no request at all, `Proxy` routes through a proxy
  and `On` connects directly. The mode is supplied by the caller, never
  inferred.
- Redaction: credential headers are a closed list, logs and errors pass through
  the `automata-secrets` filter, cross-origin redirects drop credentials and a
  body containing a registered secret is refused rather than written.
- Deadlines: one timeout is taken per exchange, covering every redirect.
  Nothing here retries; `NetError::is_retryable` tells the caller whether a
  bounded retry is appropriate.

Response bodies are written to per-run artifact files. The permission model
stays in `automata-permissions`; this crate answers what a request may reach
once the caller is allowed to make it.

## Example

```rust,no_run
use automata_net::{AllowRule, Client, NetworkMode, Policy, Request};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let policy = Policy::deny_all()
        .allow(AllowRule::host("docs.example.com")?)
        .with_max_response_bytes(2 * 1024 * 1024);
    let client = Client::new(
        policy,
        NetworkMode::parse("on")?,
        "/tmp/opencode/automata-net",
    )?;
    let answer = client.send(&Request::get("https://docs.example.com/guide"))?;
    println!(
        "{} bytes at {}",
        answer.body().len(),
        answer.body().path().display()
    );
    Ok(())
}
```

Why `no_run`: the example makes a live HTTPS request to `docs.example.com` and
writes a body artifact. It compiles but is not executed by default.

## Features, MSRV and platforms

No optional Cargo features. Minimum supported Rust version: 1.100 (edition
2024). The crate uses Unix process and filesystem APIs through `nix`, so it
targets Unix-like platforms.

## Documentation

- API reference: <https://docs.rs/automata-net>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Permissions and the `net.http` action: [docs/permissions.md](../../docs/permissions.md)
- Security claims: [docs/security.md](../../docs/security.md)
- Workspace overview: [README.md](../../README.md)
- Umbrella documentation: [architecture](../../../automata/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md) for the Angular commit format,
DCO sign-off and gates, and [SECURITY.md](../../SECURITY.md) for private
vulnerability reporting.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
