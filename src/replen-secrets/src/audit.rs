//! What the audit log records about a credential: that it was used, never
//! what it was.
//!
//! `SPEC.md` 7.2 asks for exactly one fact - a credential was used, for this
//! provider, from this source - and the value is not part of it. The record is
//! a small type rather than a formatted string so the fact cannot grow a field
//! by accident: there is nowhere to put a secret.

use core::fmt;

use crate::replen_secrets::source::Source;

/// One auditable use of a credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    provider: String,
    source: Source,
}

impl AuditRecord {
    /// The record for one use.
    #[must_use]
    pub fn new(provider: &str, source: Source) -> Self {
        Self {
            provider: provider.to_owned(),
            source,
        }
    }

    /// The provider whose credential was used.
    #[must_use]
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// Where the credential came from.
    #[must_use]
    pub const fn source(&self) -> &Source {
        &self.source
    }
}

impl fmt::Display for AuditRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "secret.use provider={} source={}",
            self.provider, self.source
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_record_names_the_provider_and_the_source_only() {
        let record = AuditRecord::new(
            "openai",
            Source::File {
                path: PathBuf::from("/home/u/.config/replen/credentials.toml"),
            },
        );
        let rendered = record.to_string();
        assert!(rendered.starts_with("secret.use "), "{rendered}");
        assert!(rendered.contains("openai"), "{rendered}");
        assert!(rendered.contains("credentials.toml"), "{rendered}");
        assert_eq!(record.provider(), "openai");
    }
}
