# Registry vetting, consent and starter curation policy

Date: 2026-12-25. Status: local review/consent policy and lifecycle controls are
implemented in the private pre-production tree. Production signing keys and a
signed starter registry index remain owner-gated.

## Namespace ownership and conflicts

- Package names use <code>publisher/slug</code> with safe lowercase ASCII
  segments. The first segment must equal the package publisher, the plugin
  manifest name must equal the slug, and the publisher must have a trusted key
  in the operator trust file. Names that fail validation, claim another
  publisher namespace or emit control/path characters are refused as
  namespace/squatting attempts.
- Two registry packages that would install the same manifest directory are
  refused as conflicts; installed state and files are preserved.
- Revocation is checked for publishers, keys, packages, exact versions, inline
  version revocation, yanked versions and the operator trust file. Host,
  manifest-schema and plugin-schema incompatibilities fail with explicit
  diagnostics before any cache or plugin write.
- Updates refuse downgrades; rollback requires prior history and re-verifies
  signed metadata, revocation, host compatibility and cache/tree digest.

## Third-party plugin and automation-template vetting

Third-party plugin and automation-template submissions require all of the
following before an index entry is approved:

1. Public-or-private source reference at an exact revision and a reproducible
   build recipe producing the signed artifact directory.
2. Signed registry metadata matching the source publisher key, with declared
   docs, screenshots, description, compatibility range and the minimal closed
   capability set.
3. Review of capability escalation paths, secret handling, network/egress
   behavior, subprocess/sandbox requirements, MCP/tool-output trust, plugin
   authority boundaries and update/migration behavior.
4. Documentation of user-visible behavior, limitations, privacy impact and
   uninstall/rollback expectations; automation templates must state required
   tools/permissions and review any bundled scripts.
5. Reviewer record of approval, rejection or requested changes. Any metadata,
   capability or artifact change invalidates approval and requires a new signed
   version; yank/revoke entries are recorded in the index for incidents.

No unsigned code bypass exists: verification, preview, install, update and
rollback all require a trusted signature, matching digest and compatible
closed capability catalog.

## Consent and lifecycle audit

1. Run <code>replen plugins preview</code> (or the Web/TUI/GUI preview
   action) and review the package identity, from/to version, signed digest,
   manifest name and declared capabilities before consenting.
2. Install/update/disable/enable/rollback apply atomically and preserve operator
   config and permissions. Failures restore the prior plugin directory/state.
3. Every mutation appends a bounded audit entry (timestamp, action, package,
   from/to version, digest, capabilities) to registry state, visible through
   the <code>plugin_registry</code> snapshot and CLI state output.
4. Installed cache copies are immutable: re-enable verifies the tree digest and
   works offline; missing/unavailable index or artifacts fail closed without
   changing installed state.

## Starter registry curation

Bundled <code>ui-panels</code>, <code>goal</code> and <code>todo</code> plugins,
plus reviewed examples, are the intended starter set. Local signed fixtures
verify the lifecycle, but a production starter index with owner-held publisher
keys, published artifacts and published vetting approvals is not created yet;
the public repositories do not ship a public registry or publication endpoint.
Owner action: generate/retain publisher keys, sign the starter index outside
the repo, and record approvals under the restricted launch evidence.
