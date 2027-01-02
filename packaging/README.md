# Packaging and signed releases

What this is: the install layout <code>install.sh</code> writes, the signed
release directory <code>packaging/release.py</code> builds, the verifier
<code>verify_release.py</code>, and the staged updater/rollback tool
<code>updater.py</code> (installed as <code>&lt;prefix&gt;/bin/replen-update</code>).
Public publication and public package-registry uploads are disabled while the
repositories are private; dry-run builds and local verification are the only
pre-production outputs.

What it is not: a public package registry entry or a public mirror. Debian
<code>.deb</code> files are produced on Linux when <code>dpkg-deb</code> is
present, but publishing them to a repository requires the owner decision that
unlocks public releases.

## The layout

<code>install.sh</code> writes one prefix, defaulting to
<code>$REPLEN_PREFIX</code> or <code>~/.local</code>:

    <prefix>/bin/replen
    <prefix>/bin/replend
    <prefix>/bin/replen-web
    <prefix>/bin/replen-tui
    <prefix>/bin/replen-tui-mcp
    <prefix>/bin/replen-gui
    <prefix>/bin/replen-coord
    <prefix>/bin/replen-bench
    <prefix>/bin/replen-sandbox-exec
    <prefix>/bin/replen-update                         signed-update launcher
    <prefix>/lib/replen/python/replen_runtime/**     kernel runtime, copied from python/
    <prefix>/lib/replen/python/replen/**             pre-bound canonical terminal API package
    <prefix>/lib/replen/python/dill/**                 when uv installed dill
    <prefix>/lib/replen/repl-tools/**                  bundled Python REPL-Tools
    <prefix>/lib/replen/plugins/**                     bundled Go plugins when Go is available
    <prefix>/lib/replen/licenses/LICENSE-MIT
    <prefix>/lib/replen/licenses/LICENSE-APACHE
    <prefix>/lib/replen/updater.py                     updater implementation
    <prefix>/lib/replen/release_common.py              verification helpers
    <prefix>/lib/replen/release-version                installed version
    <prefix>/lib/replen/install.sha256                 the install manifest

The kernel is started by the name <code>python3</code>, so the
<code>python3</code> on the operator's effective <code>PATH</code> must be 3.14
or newer; the install prints a <code>PATH</code> entry that puts one in front
when the host's <code>python3</code> is older. <code>REPLEN_PYTHON_PATH</code>
names the prefix runtime, because the kernel refuses a runtime under the
workspace. No install writes into a project: no <code>.replen/</code> file, no
project registry entry and no trust record.

Bundled REPL-Tools are copied as manifests plus Python source (no caches) into
<code>&lt;prefix&gt;/lib/replen/repl-tools/</code>. When <code>go</code> is on
PATH the installer builds <code>plugins/ui-panels</code>, <code>plugins/todo</code>
and <code>plugins/goal</code> into
<code>&lt;prefix&gt;/lib/replen/plugins/replen-{ui,todo,goal}/</code> beside their
<code>plugin.toml</code>; without Go it prints a warning and skips plugins.

## The manifest and verify

<code>install.sha256</code> has one line per installed file:

    # replen install manifest, format 1
    # <sha256>  <path relative to the prefix>
    6f2c...c1  bin/replen
    0b91...aa  lib/replen/python/replen_runtime/__init__.py

The path is relative so a prefix can be moved and still verified. The manifest
itself is not listed. <code>--verify</code> reports a missing file, a changed
hash, and a file under <code>lib/replen/</code> or a managed binary name that
the manifest does not list. <code>--uninstall</code> verifies first and refuses
a changed install unless <code>--force</code> is given; it removes only listed
files, empty directories it created and the <code>share/replen/updater</code>
state directory.

## Signed release directory

<code>packaging/release.py build</code> builds one OS/arch target from pinned
submodules and locked toolchains (<code>cargo build --release --locked</code>,
pinned Rust 1.100.0, Go 1.22, Python 3.14, wasm-bindgen 0.2.130, prettier 3.8.1,
taplo 0.7.0). It installs into a private staging prefix with
<code>install.sh</code>, then writes:

- <code>replen-&lt;tag&gt;-&lt;target&gt;.tar.gz</code>: deterministic archive
  of the installed prefix (sorted entries, fixed uid/gid/mode,
  <code>SOURCE_DATE_EPOCH</code> mtime, gzip mtime pinned, symlinks and special
  files refused);
- <code>replen-&lt;tag&gt;-&lt;target&gt;.cdx.json</code>: CycloneDX 1.5 SBOM
  listing every bundled file with its SHA-256 plus locked Cargo packages;
- <code>replen-&lt;tag&gt;-&lt;target&gt;.provenance.json</code>: in-toto SLSA
  v1 provenance naming the artifact subjects/digests, tag, target, commit,
  pinned submodule commits, toolchains, build invocation and SBOM digest;
- <code>replen*&lt;version&gt;*&lt;arch&gt;.deb</code> on Linux when
  <code>dpkg-deb</code> exists (installable with <code>dpkg -i</code>, layout
  <code>/usr/bin</code> plus <code>/usr/lib/replen</code>);
- <code>release.json</code>: the signed channel index mapping targets to
  artifact, digest, SBOM, provenance and optional package files;
- <code>SHA256SUMS</code>: SHA-256 of every release file;
- <code>SHA256SUMS.sig</code>: detached Ed25519 signature over
  <code>SHA256SUMS</code> made with OpenSSL and an owner-held release key
  (<code>REPLEN_RELEASE_SIGNING_KEY</code> in the protected
  <code>release</code> environment).

A dry run (<code>--dry-run --ephemeral-key</code>) writes
<code>release-pubkey.pem</code> beside the release and marks
<code>release.json</code> as <code>dry_run</code> with an ephemeral key id. The
verifier refuses a <code>dry_run</code> index unless
<code>--allow-dry-run</code> is passed, and a published release must use the
owner-pinned public key. Never trust a public key fetched from the same unsigned
location as the artifacts.

Verify a release directory (signature, every checksum, SBOM shape, SLSA
provenance subject/tag/target, key id and absence of unsigned extras):

    python3 packaging/verify_release.py \
      --release-dir dist --public-key /secure/replen-release-pub.pem \
      --require-target linux-x86_64

For local dry-run evidence add <code>--allow-dry-run</code> and pass the emitted
<code>dist/release-pubkey.pem</code>. Exit 0 is verified, 1 is missing, tampered
or refused, 2 means verification could not run (for example
<code>openssl</code> missing).

## Install, update, verify and roll back from a release

<code>packaging/bootstrap-release.sh</code> is the one-line bootstrap installer
for a signed release: it fetches the updater helper over HTTPS (or uses the local
copy beside the script), requires the owner-pinned Ed25519 public key, and
invokes the same verifier. <code>packaging/install-release.sh</code> is the
local shell entry point for a signed release directory or an <code>https://</code>
channel base URL. It calls <code>updater.py</code>, which:

1. fetches <code>SHA256SUMS</code>, <code>SHA256SUMS.sig</code>,
   <code>release.json</code> and the selected target files into a fresh
   mode-0700 scratch directory (remote URLs must be HTTPS; plain HTTP is
   refused);
2. verifies the Ed25519 signature, pinned key id, checksums, SBOM and SLSA
   provenance before reading the artifact;
3. extracts the deterministic tarball into a fresh staging directory and
   verifies every entry in <code>lib/replen/install.sha256</code> and the
   version marker;
4. replaces only manifest-owned files through same-filesystem temporary files
   and <code>os.replace</code>, so unrelated files in a shared prefix such as
   <code>~/.local</code> survive; the previous manifest/files are copied to
   <code>&lt;prefix&gt;/share/replen/updater/rollback/previous/</code> first;
5. writes <code>share/replen/updater/state.json</code> for
   <code>status</code> and rolls back with <code>replen-update rollback</code>
   by restoring the backed-up manifest and files.

There is no reusable download cache: staged remote files live only for one
verified update and are removed on exit.

    # fresh install into a temp prefix
    ./packaging/install-release.sh --release-dir dist \
      --public-key /secure/replen-release-pub.pem --prefix /tmp/replen-prefix

    # installed version and signed channel check
    /tmp/replen-prefix/bin/replen-update check --release-dir dist \
      --public-key /secure/replen-release-pub.pem --json

    # staged download, signature verification and transactional swap
    /tmp/replen-prefix/bin/replen-update update \
      --base-url https://releases.example/v0.2.0 \
      --public-key /secure/replen-release-pub.pem

    # restore the previous version
    /tmp/replen-prefix/bin/replen-update rollback

    # status, verify and uninstall
    /tmp/replen-prefix/bin/replen-update status --json
    ./install.sh --verify --prefix /tmp/replen-prefix
    ./install.sh --uninstall --prefix /tmp/replen-prefix

## CI and publication gate

<code>.github/workflows/release.yml</code> builds a target matrix on native
runners (<code>linux-x86_64</code>, <code>linux-aarch64</code>,
<code>macos-arm64</code>, <code>macos-x86_64</code>) with pinned action SHAs
and locked toolchains. Each build job produces an unsigned target fragment,
attaches GitHub build provenance attestation and uploads it; the protected
<code>release</code> environment job assembles the fragments, signs
<code>SHA256SUMS</code> with the release key, runs
<code>verify_release.py</code> and attaches the signed artifacts. Tag pushes
and <code>workflow_dispatch</code> default to dry-run verification only.
Creating a private GitHub Release requires an explicit owner
<code>workflow_dispatch</code> with <code>dry_run: false</code> and the signing
key secret; no public release, registry upload or mirror is wired. As
pre-production CI is disabled, no workflow run is claimed; local tests are the
local evidence.

## Proving the packaging scripts

<code>packaging/install_smoke_test.sh</code> builds the real binaries, executes
the source install into a temp prefix, checks the manifest, licenses, version,
updater and <code>--verify</code>, then uninstalls and asserts each managed file
and state directory is gone. Run it with:

    bash packaging/install_smoke_test.sh

<code>packaging/release_test.py</code> builds two synthetic signed releases,
verifies positive and tampered artifact/index/signature/SBOM/provenance negative
cases, checks reproducibility, exercises HTTPS staged download (with a local
opener), installs/updates/rolls back/uninstalls in a temp prefix, checks
unrelated files survive updates and asserts no staging or cache files remain:

    python3 packaging/release_test.py

Both are targeted packaging checks; the full umbrella gate remains
<code>bash scripts/ci/gates.sh</code>.
