# Multi-repo shape decisions recorded during the split

- Component ownership after dependency-cycle fixes: Base holds 64 crates
  (including `replen-app` and `replen-evals`), umbrella holds 2
  (`replen-bench`, `replen-coord`), daemon 4, TUI 2, GUI 1. The new
  `replen-base` facade crate is part of the Base repository and depends on no
  UI/daemon/web/CLI/adapter crate.
- Submodule mounts match the plan exactly; `.gitmodules` uses relative
  `../replen-*.git` URLs with `branch = dev`. CI and release use pinned
  gitlinks plus `versions.toml`; update PRs change pins explicitly.
- Private dependency transport: while no private org/tags are reachable,
  umbrella/submodule checkouts resolve through the sibling layout and tracked
  umbrella path overrides (`components/replen-base` symlink, `go.work` for
  Go plugins). Release builds target versioned/tagged private dependencies;
  no credentials are embedded in manifests or `.gitmodules`.
- Local commits disable GPG signing (`commit.gpgsign=false`) because pinentry
  is unavailable non-interactively; every commit carries the DCO
  `Signed-off-by:` trailer and Angular format.
- TUI/GUI generated test artifacts are not tracked; they live under ignored
  `tests/*/artifacts/` directories and are produced by their test runners.
- Public visibility and crates.io publication (2026-12-31) supersede the
  all-private decision; see `docs/adr/0001-public-visibility-and-publishing.md`.
  The 13 component/umbrella repositories are public; 68 crates are published.
