//! Shared identities for the replen-docs test binaries.

use replen_base::replen_docs::{LockError, PackageId};

/// A package identity, or the reader's refusal.
///
/// # Errors
///
/// Returns the package identifier refusal from the package constructor.
pub fn id(name: &str, version: &str) -> Result<PackageId, LockError> {
    PackageId::new(name, version)
}
