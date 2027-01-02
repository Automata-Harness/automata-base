//! Credential resolution, zeroization and redaction.
//!
//! A secret is resolved from one of three places, first match wins:
//!
//! | # | Source | Where |
//! |---|---|---|
//! | 1 | OS keyring | through [`Keyring`], a trait with no backend compiled in |
//! | 2 | credentials file | `~/.config/replen/credentials.toml`, mode `0600`, owned by the user |
//! | 3 | environment | the variable named by the provider entry |
//!
//! A source that is unavailable is not a match, and a source that is *wrong* is
//! a refusal rather than a fall-through: a credentials file with a mode looser
//! than `0600`, or owned by somebody else, fails the resolution with a typed
//! error that names the path and the actual mode or owner. Silently skipping it
//! would resolve the same provider from a weaker source while the operator
//! believed the file was the answer.
//!
//! # Why the redaction filter lives here
//!
//! `SPEC.md` 7.2 says the filter runs on every outbound string, and the item
//! that asked for it named `replen-log` as its home. There is no `replen-log` crate
//! in the census, and adding one is a plan amendment rather than an
//! implementer's decision, so the filter is [`redact`](fn@redact) here: the same one
//! function and one [`Redactor`], ready to be re-exported by the log, event,
//! artifact, TUI and HTTP crates when they land.
//!
//! # The keyring is a trait, not a dependency
//!
//! A real backend needs a `keyring` dependency, which is a plan amendment too.
//! [`UnavailableKeyring`] is the default: it answers
//! [`KeyringOutcome::Unavailable`] with a reason, resolution moves on to the
//! file, and a later item plugs a backend in by implementing [`Keyring`]
//! without changing a single caller.
//!
//! # What this crate never does
//!
//! - It never prints a secret. [`Secret`] has no `Display`, its `Debug` is a
//!   marker, and it is not `Clone` by accident.
//! - It never takes a secret from argv. [`auth::set`] reads from a reader, and
//!   the CLI hands it stdin.
//! - It never stores a secret in an error. Every refusal names a provider, a
//!   path, a line or a source, and never a value.
//!
//! ```no_run
//! use replen_base::replen_secrets::{Broker, ProviderEntry};
//!
//! let broker = Broker::new();
//! let entry = ProviderEntry::new("openai").with_env("OPENAI_API_KEY");
//! let resolved = broker.resolve(&entry)?;
//! // `expose` is the only way to the value, and it is one call to grep for.
//! println!("{} from {}", resolved.provider(), resolved.source());
//! # let _ = resolved.expose();
//! # Ok::<(), replen_base::replen_secrets::SecretError>(())
//! ```

#![deny(missing_docs)]

pub mod audit;
pub mod auth;
pub mod env;
pub mod error;
pub mod file;
pub mod keyring;
pub mod oauth;
pub mod redact;
pub mod resolve;
pub mod secret;
pub mod source;

pub use audit::AuditRecord;
pub use auth::CredentialSummary;
pub use env::{Environment, MapEnvironment, ProcessEnvironment};
pub use error::SecretError;
pub use file::{
    Credentials, CredentialsFile, PROVIDER_NAME_RULE, REQUIRED_MODE, current_uid,
    valid_provider_name,
};
#[cfg(target_os = "linux")]
pub use keyring::SecretToolKeyring;
pub use keyring::{
    Keyring, KeyringDeleteOutcome, KeyringOutcome, KeyringWriteOutcome, MemoryKeyring,
    SystemKeyring, UnavailableKeyring,
};
pub use redact::{Redactor, redact};
pub use resolve::{Broker, Resolved};
pub use secret::{LastFour, Secret};
pub use source::{ProviderEntry, Source};
