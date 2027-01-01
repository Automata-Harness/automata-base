# Documentation site (local preview)

The repository builds an offline, versioned documentation site with Python
standard-library tooling only. Publication and the eventual public URL/stack
remain owner-gated; this site is a private local preview until the launch gate
allows Pages or another host.

## What is generated

- Landing page and every Markdown document in README.md, docs/ and the
  top-level governance/contribution files, with navigation, search index,
  responsive layout, skip link, landmarks and visible keyboard focus.
- Version trees for stable and next, with a version selector that preserves the
  current page. The stable tree is currently a preview alias for the same
  repository docs; versioned tags can populate it later.
- Generated references under docs/references/ from Rust and documentation
  sources: protocol method table, plugin runtime methods/host effects, and key
  schema version constants. The generator is diff-checked in CI.
- A link and accessibility checker for generated pages, plus a Playwright smoke
  covering skip-link focus, search navigation and version switching.

## Build and verify locally

    python3 scripts/docs/generate_references.py --check
    python3 scripts/ci/check_docs_links.py
    python3 scripts/docs/check_site_test.py
    python3 scripts/docs/build_site.py --out dist/docs-site
    python3 scripts/docs/check_site.py --site dist/docs-site
    node scripts/docs/site_smoke.mjs --site dist/docs-site

Regenerate references after source changes with:

    python3 scripts/docs/generate_references.py

The Playwright smoke resolves the daemon test web dependency (or
PLAYWRIGHT_MODULE) and exits 2 when the browser tooling is unavailable; a
missing dependency is never green. Owner decisions still required for public
docs stack/URL, Pages enablement, and fresh-reader usability validation.
