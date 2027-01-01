# Roadmap, release cadence and changelog process

## Current phase

Public pre-1.0. The 13 component/umbrella repositories are public; `dev` is the
default integration branch and `main` is release-only. CI, security workflows,
rulesets, Renovate and release-plz are active. The 65 `replen-base` crates,
`replen-cli`, `replen-tui` and `replen-tui-mcp` are published to
crates.io; GUI/Web/daemon crates are experimental and unpublished. The strict
Rust gate (zero suppressions) is a prerequisite for the public flip and for
publication. See [ADR-0001](docs/adr/0001-public-visibility-and-publishing.md)
and [the public activation runbook](docs/runbooks/production-activation.md).

## Themes

1. Local-first daily-driver parity across CLI, TUI, Web and GUI: sessions,
   plugins/addons, background work, notifications, search and opt-in memory.
2. Production hardening: signed local registry, identity/RBAC/admin model,
   audit/SIEM, budgets, chaos/fault matrix, performance and compatibility gates.
3. Enterprise readiness: live SSO/SCIM connectors, retention/encryption,
   deployment guides and independently audited compliance evidence.
4. Ecosystem and launch readiness: community docs, registry vetting, support
   and rollback runbooks, release evidence pack and owner go/no-go.

Items are tracked in the production-readiness plan and issue labels; owner
decisions and public launch dates are never implied by roadmap text.

## Release cadence and changelog

- Public cadence follows the release-plz version/changelog PR into `dev`, a
  release PR `dev -> main`, and a protected `v*` tag on `main`.
- The tag runs `release.yml`, which publishes the eligible crates to crates.io
  through the `release` environment and trusted publishing, and creates the
  GitHub release.
- Component release: component change -> release-plz PR -> component tag ->
  `bump-component-pins` updates the umbrella gitlinks, `versions.toml` and
  `Cargo.lock` -> install smoke -> rollback rehearsal -> owner approval.
- [CHANGELOG.md](CHANGELOG.md) is generated from Angular commits by
  release-plz/git-cliff. Roadmap/changelog changes follow the same review and
  DCO process as code.
