# Signed plugin registry index

Status: the index schema, verification layer and atomic lifecycle manager are
implemented in <code>components/base/crates/replen-plugins/src/registry.rs</code>
and <code>manager.rs</code>, with CLI commands and UI surfaces in
<code>replen-daemon</code>: preview, install, update, disable/enable and
rollback against a signed local fixture. The Web backend exposes
<code>plugin_registry_state/preview/install/update/disable/enable/rollback</code>
actions and attaches <code>plugin_registry</code> snapshot state; the TUI adds
registry palette actions and the GUI adds a Registry inspector tab. Namespace
ownership, manifest-name conflict refusal, bounded install/consent audit and
offline cache re-enable are enforced. See
[registry-vetting.md](registry-vetting.md) for the review, consent and starter
curation policy. No public registry publication is enabled while repositories
are private; production starter index entries still require owner publisher
signing keys.

## Index schema

The local registry document is JSON with schema identifier
<code>replen.registry.v1</code>. Unknown fields are refused.

    {
      "schema": "replen.registry.v1",
      "packages": [
        {
          "name": "acme/demo",
          "publisher": "acme",
          "description": "Signed local demo plugin",
          "docs": "docs/plugins/demo.md",
          "screenshots": ["screenshots/demo.png"],
          "capabilities": ["tool:register"],
          "compatibility": {
            "min_host_version": "0.1.0",
            "max_host_version": "1.0.0",
            "manifest_versions": [2],
            "schema_versions": [1]
          },
          "versions": [
            {
              "version": "0.2.0",
              "digest": "<64-hex BLAKE3 artifact digest>",
              "signature": "<128-hex Ed25519 signature>",
              "manifest_version": 2,
              "schema_version": 1,
              "yanked": false
            }
          ]
        }
      ],
      "revoked": {
        "publishers": {},
        "keys": {},
        "packages": {},
        "versions": {}
      }
    }

Each version signature covers the canonical JSON payload from
<code>version_signing_payload</code>: protocol tag, schema, package
name/publisher, description, docs, screenshots, capabilities, compatibility,
version, digest, manifest version and schema version. Signature, yank and
revocation fields are excluded so revocation can be applied independently.

## Trust, revocation and compatibility

- Package names are namespaced <code>publisher/slug</code> with safe lowercase
  segments; the namespace must equal <code>publisher</code>, and the installed
  plugin manifest name must equal the slug. A second package that maps to an
  already-installed manifest directory is refused as a conflict.
- Publisher keys and trust revocation use the operator
  <code>plugin-trust.toml</code> format (<code>[keys]</code> and
  <code>[revoked]</code>); unknown publishers and unsigned entries are refused
  because no trusted key can verify them.
- Index-level revocation refuses publishers, key hexes, packages and exact
  <code>name@version</code> keys; inline version revocation and
  <code>yanked: true</code> are also refused. Selection skips yanked/revoked
  versions when choosing the newest.
- Capabilities must belong to the closed runtime/UI capability catalogs, and
  duplicate or unknown capabilities are refused.
- Host semver range, manifest version and schema version must match the
  request; incompatible hosts/versions are refused with a typed registry error.
- Artifact bytes supplied during verification must match the signed BLAKE3
  digest; missing/malformed digests and signatures are refused.

## Local fixture tests

<code>crates/replen-plugins/tests/registry.rs</code> builds a signed local
index and trust file in a temporary directory and exercises:

- signature verification, exact/newest version selection and artifact digest;
- tampered metadata, capabilities, digest, signature and artifact refusal;
- revoked publisher, key, package, exact version, inline version and trust
  revocation, plus yanked-version fallback;
- incompatible host range, manifest/schema versions, unknown versions and
  malformed index documents.

Run targeted checks from <code>replen-base</code>:

    cargo test --locked --offline -p replen-plugins --test registry
    cargo clippy --locked --offline -p replen-plugins --all-targets -- -D warnings

See [plugin-authoring.md](plugin-authoring.md) and
[permissions.md](permissions.md) for manifest capabilities and trust boundaries.

## CLI lifecycle

The CLI verifies the local index/trust pair, caches immutable artifacts and swaps
the discovered plugin directory atomically; workspace config is preserved.

    replen plugins preview acme/demo --index index.json --trust plugin-trust.toml --json
    replen plugins install acme/demo --index index.json --trust plugin-trust.toml --version 0.1.0
    replen plugins update acme/demo --index index.json --trust plugin-trust.toml
    replen plugins disable acme/demo
    replen plugins enable acme/demo
    replen plugins rollback acme/demo --index index.json --trust plugin-trust.toml

State, bounded lifecycle audit entries (action, package, versions, digest,
capabilities, timestamp) and immutable artifact copies live under
<code>.replen/state/registry/</code>; installed plugins live under
<code>.replen/plugins/&lt;manifest-name&gt;/</code>. Rollback requires prior
history and re-verifies revocation/signature metadata, and updates refuse
downgrades. Operations use only the local index/trust/artifact fixture with no
network fetch: a missing or unavailable index/artifact fails closed without
mutating installed state, while re-enable verifies the immutable cache digest
and works offline. CLI end-to-end coverage in <code>replen-daemon</code>
<code>tests/registry.rs</code> exercises signed install/update/disable/enable/
rollback plus tampered, revoked, incompatible and capability-escalated packages.

## UI surfaces

- Web: <code>/api/action</code> accepts <code>plugin_registry_state</code>,
  <code>plugin_registry_preview</code>, <code>plugin_registry_install</code>,
  <code>plugin_registry_update</code>, <code>plugin_registry_disable</code>,
  <code>plugin_registry_enable</code> and <code>plugin_registry_rollback</code>;
  snapshots include installed state and available index packages under
  <code>plugin_registry</code>. The local index/trust defaults are
  <code>.replen/registry/index.json</code> and
  <code>.replen/registry/plugin-trust.toml</code> under the workspace.
- TUI: the command palette lists registry preview/install/update/disable/enable/
  rollback actions from snapshot state.
- GUI: the inspector has a Registry tab with installed package controls and
  available package preview/install buttons.
