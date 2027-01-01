# Changelog

## 0.1.0

- Renamed the project, GitHub organization, repositories, crates, binaries,
  Python packages, Go modules, configuration paths and environment variables
  from `automata` to `replen` (Replen Harness). There are no compatibility
  aliases. See [docs/migration/replen-rename.md](docs/migration/replen-rename.md)
  for the old-to-new mapping and migration steps.

Versions and release notes are generated from Angular commits by release-plz/
git-cliff when the private release flow runs. No public package publication or
public release occurs while repositories are private.

Process: release candidates are tagged by the release authority from a green
pinned state; release notes list user-visible changes, breaking changes
(<code>BREAKING CHANGE:</code> footer), security fixes and migration links.
Owner approval is required for any public visibility, changelog publication or
release asset upload. See [ROADMAP.md](ROADMAP.md) and
the umbrella docs/runbooks/release-umbrella.md.
