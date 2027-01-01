# Visibility and publication decision (superseded)

- **Status**: superseded by [ADR-0001](../adr/0001-public-visibility-and-publishing.md)
  on 2026-12-31.
- **Historical decision**: all 13 component/umbrella repositories and any
  staging repository remained private; no crates.io/PyPI/npm package, public
  mirror, Pages site or public release existed. `cargo package` and publish
  checks were dry-run only, and `scripts/ops/visibility_audit.py` asserted
  every repository reported `PRIVATE`.
- **Current policy**: the 13 component/umbrella repositories are public in one
  coordinated wave; `replen-staging` stays private; 68 crates are published
  to crates.io; GUI/Web/daemon crates remain unpublished. See ADR-0001 and
  `docs/runbooks/production-activation.md`.

This file is kept as the migration record. It is no longer an instruction.
