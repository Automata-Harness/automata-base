# crates.io publication (P2) - BLOCKED

Status: blocked (exit 2), not attempted.
Date: 2027-01-02.

## Why blocked

Publication of replen-base and replen-daemon requires the owner's crates.io
credentials and explicit approval to publish from this session. The plan marks
P2 as an external publication action; no token was read, printed or used and no
cargo publish command was started for this plan.

## Preconditions verified by P1

- replen-base 0.1.0: cargo package --list and --no-verify exit 0; 1077 files,
  no submodules/docs/artifacts.
- replen-daemon 0.1.0: cargo package --list and --no-verify exit 0 (with the
  local sibling replen-base patch for offline dry-run); 98 files, depends on
  replen-base = "0.1.0".
- Publish flags: only replen-base and replen-daemon have publish enabled; the
  other 12 packages are publish = false.
- Expected order: replen-base first, then replen-daemon.
- Read-only crates.io API check: replen-base returned 404 (no existing 0.1.0
  version conflict).

## What remains

1. Owner approves publication and provides crates.io credentials out of band.
2. cargo publish --locked for replen-base 0.1.0.
3. cargo publish --locked for replen-daemon 0.1.0.
4. Confirm both versions visible in the crates.io API and append the publish
   log here.

## Evidence

- /tmp/opencode/package-audit.log
- /tmp/opencode/package-base-list.txt
- /tmp/opencode/package-daemon-list.txt
