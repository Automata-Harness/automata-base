# crates.io publication (P2) - DONE

Status: published and verified via crates.io API.
Date: 2027-01-02.

## Version decision

The crates.io API showed that replen-base 0.1.0 already existed (an older
facade package created 2027-01-02T01:02:47Z). Per the plan version policy,
replen-base was bumped to the new breaking version 0.2.0. All 13 component
manifests and lockfiles now depend on replen-base 0.2.0, with updated
submodule gitlinks and versions.toml pins. replen-daemon 0.1.0 is new and
depends on replen-base ^0.2.0.

## Published packages

| Package | Version | Published at (UTC) | Checksum (sha256) |
| --- | --- | --- | --- |
| replen-base | 0.2.0 | 2027-01-02T10:07:45Z | e017de106de9fe417649719de7a3dfdd7aa7d7676667809021ec0e78ec78f30d |
| replen-daemon | 0.1.0 | 2027-01-02T10:11:04Z | b491db2ddb43d513247dcdb81df23dc4317fc4ac8f5afd97516ef33d4123bdb2 |

API confirmation (2027-01-02):

- replen-base 0.2.0: has_lib true, bin_names [], yanked false, license
  MIT OR Apache-2.0, rust_version 1.100, crate_size 5256054.
- replen-daemon 0.1.0: has_lib true, bin_names [], yanked false, license
  MIT OR Apache-2.0, rust_version 1.100, crate_size 1098138; normal
  dependency replen-base ^0.2.0.

## Commands

1. In replen-base: cargo package --list --locked (1077 files), then
   cargo publish --locked -> Published replen-base v0.2.0.
2. In replen-daemon: cargo package --list --locked (98 files), then
   cargo publish --locked -> Published replen-daemon v0.1.0.

## Evidence

- verification/publish-base-0.2.0.log
- verification/publish-daemon-0.1.0.log
- /tmp/opencode/package-base-0.2.0-list.txt
- /tmp/opencode/package-daemon-0.1.0-list.txt
