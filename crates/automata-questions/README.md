# automata-questions

Questions, triage and policy auto-answers.

[![crates.io](https://img.shields.io/crates/v/automata-questions.svg)](https://crates.io/crates/automata-questions)
[![docs.rs](https://docs.rs/automata-questions/badge.svg)](https://docs.rs/automata-questions)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv)

## Status

0.x (currently 0.1.0). The API is pre-1.0 and may change between minor
releases. This crate is part of the published `automata-base` crate set; see
the [umbrella docs](https://github.com/Automata-Harness/automata/tree/dev/docs)
for the wider architecture.

## Install

```sh
cargo add automata-questions
```

## What it does

`automata-questions` is the vocabulary, durable fold, router and ACP surface
mapping for questions put to a person.

- **Only three roles may ask.** `Question` has no public constructor; it can
  only be opened through `AskAuthority<A>`, generic over the sealed `Askable`
  markers the crate implements. Workers file a `WorkerReport` with suggestions
  and question text instead of opening questions themselves.
- **Questions are durable, visible and blocked.** `QuestionEvent` is the fact
  vocabulary (asked, answered, cancelled, merged); `Inbox::replay` folds facts
  into state without reading a clock, `Inbox::view` lists blocking and waiting
  questions, and `Inbox::blocked_runs` derives which runs are waiting.
- **Triage is a pure function.** `Triage::route` deduplicates against open
  questions, applies the first matching `Policy` rule, then asks the user or
  queues the question, carrying a rationale for every route.
- **One question, every client.** `surface::request` and `surface::answer`
  map a question onto ACP `session/request_permission` and `elicitation/create`
  and back onto the same `QuestionEvent::Answered`.
- **Budget top-up.** `TopUp` builds the one question whose answer may raise a
  budget pool's capacity, refusing anything that is not an increase of a pool in
  deficit.

Persistence, the daemon and the wire envelope are outside this crate: the store
belongs to `automata-store`, the inbox protocol to `automata-proto`, and the ACP
session envelope to the daemon.

## Example

```rust
use automata_questions::{Policy, Pool, QuestionDraft, QuestionKind, Rule, TopUp, When};

let draft = QuestionDraft::blocking(QuestionKind::BudgetTopUp, "raise capacity?")
    .with_choice("raise by 30", "clears the deficit")
    .with_choice("do not raise", "the pool stays blocked")
    .recommending(0);

let policy = Policy::new([Rule::answering(
    "accept-budget-top-up",
    When::Kind(QuestionKind::BudgetTopUp),
    0,
)]);
assert_eq!(policy.first_match(&draft).map(Rule::name), Some("accept-budget-top-up"));

let pool = Pool::new(100, 30);
let top_up = TopUp::propose(pool, 30)?;
assert_eq!(top_up.capacity_after(), 130);
assert_eq!(top_up.increase_for(0), Some(30));

Ok::<(), Box<dyn std::error::Error>>(())
```

The example is compiled as a documentation test during validation. Routing into
an `Inbox` also needs an `AskAuthority`, which is created from a role in
`automata-roles`.

## Feature flags and platform notes

No feature flags are defined. The crate is pure Rust and has no
platform-specific requirements.

## MSRV

Rust 1.100, edition 2024.

## Documentation

- API reference: [docs.rs/automata-questions](https://docs.rs/automata-questions)
- Repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Umbrella docs: [automata/docs](https://github.com/Automata-Harness/automata/tree/dev/docs)
- Client protocol and question facts: [docs/protocol.md](../../docs/protocol.md)
- Extensions and authority surfaces: [docs/extensions.md](../../docs/extensions.md)

## Contributing

Use Angular commit messages with a DCO `Signed-off-by:` trailer, open PRs
against `dev`, and run `bash scripts/ci/gates.sh` before review. See
[CONTRIBUTING.md](../../CONTRIBUTING.md).

## Security

Report vulnerabilities through the process in [SECURITY.md](../../SECURITY.md).
Do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
