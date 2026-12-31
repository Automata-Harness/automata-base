# automata-provider

The provider trait and its adapters.

[![crates.io](https://img.shields.io/crates/v/automata-provider.svg)](https://crates.io/crates/automata-provider)
[![docs.rs](https://img.shields.io/docsrs/automata-provider)](https://docs.rs/automata-provider)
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
cargo add automata-provider
```

## What it does

`automata-provider` gives the engine one provider trait and a small set of
adapters, and normalises everything the provider protocols actually do. No
provider detail leaks past the adapter: callers see `Event`, `Completion`,
`TurnEnd` and `Usage`, never a provider's `finish_reason` or token field
names.

The pipeline is:

```text
bytes -> SseParser -> SseEvent -> wire::* -> Frame -> TurnBuilder -> Event
```

- `Provider` is the object-safe trait: stream a turn, complete a turn, report
  the model's `Capability` record and declare whether a live spend gate must
  authorize each call.
- `CompatibleProvider` covers the OpenAI-compatible spectrum on its chat,
  responses and Gemini wire paths, absorbing field-name quirks and normalising
  finish reasons and tool calls. `AnthropicProvider` serves the messages
  protocol with its version header, cache markers and pre-flight limits.
  `GeminiProvider` is the named constructor for the Gemini native protocol.
- `Capability`, `CapabilityTable`, `Quirks`, `Feature` and `Bounded`
  describe what a model supports. `Provider::stream` refuses unsupported
  requests before sending anything.
- `admission` decides whether a provider may be called from the catalogue's
  kind and the approved list; `conformance` publishes the fixture-backed table
  of what has been proved for each provider.
- `NetTransport` is the only transport that leaves the process. It sends
  through `automata_net::Client`, which owns address checks, redirect checks,
  caps and redaction. `ScriptedTransport` and the `testing` module run turns
  with no socket at all.

## Example

```rust
use automata_provider::{
    Capability, CapabilityTable, CompatibleProvider, CompletionRequest, Provider,
    ScriptedTransport, TurnEnd,
};

fn main() -> Result<(), automata_provider::Error> {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let provider = CompatibleProvider::new(
        ScriptedTransport::once(body),
        "https://example/v1",
        CapabilityTable::new().with("model", Capability::reference()),
    );
    let completion = provider.complete(&CompletionRequest::new("model"))?;
    assert_eq!(completion.text, "hello");
    assert_eq!(completion.end, TurnEnd::Answer);
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features. Minimum supported Rust version: 1.100 (edition
2024). The SSE parser, adapters and scripted testing transport are
platform-neutral. The live `NetTransport` uses `automata-net`, which uses Unix
process and filesystem APIs, so live network turns target Unix-like platforms.

## Documentation

- API reference: <https://docs.rs/automata-provider>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Providers, capabilities and quirks: [docs/providers.md](../../docs/providers.md)
- Errors: [docs/errors.md](../../docs/errors.md)
- Workspace overview: [README.md](../../README.md)
- Umbrella documentation: [providers](../../../automata/docs/providers.md), [architecture](../../../automata/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md) for the Angular commit format,
DCO sign-off and gates, and [SECURITY.md](../../SECURITY.md) for private
vulnerability reporting.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
