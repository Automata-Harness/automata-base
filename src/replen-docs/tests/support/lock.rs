// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lockfile fixtures for the tests that read the Cargo lock.

use replen_base::replen_docs::{CargoLock, Lockfile, LockfileReader};

/// Read a fixture lockfile.
pub fn read(document: &str) -> Result<Lockfile, Box<dyn std::error::Error>> {
    Ok(CargoLock.read(document)?)
}

/// A lockfile with one local package, one direct registry dependency, one
/// direct git dependency and two transitive packages, one of them a second
/// version of a name the workspace also uses.
pub const LOCK: &str = r#"
version = 4

[[package]]
name = "root"
version = "0.1.0"
dependencies = ["nix 0.31.4", "helper", "gitdep"]

[[package]]
name = "helper"
version = "0.1.0"

[[package]]
name = "nix"
version = "0.31.4"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "nix-checksum"
dependencies = ["bitflags 2.6.0", "serde 1.0.229"]

[[package]]
name = "bitflags"
version = "2.6.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "bitflags-checksum"

[[package]]
name = "gitdep"
version = "0.2.0"
source = "git+https://example.com/gitdep#0123456789abcdef"

[[package]]
name = "serde"
version = "0.9.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "old-serde"

[[package]]
name = "serde"
version = "1.0.229"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "new-serde"
"#;
