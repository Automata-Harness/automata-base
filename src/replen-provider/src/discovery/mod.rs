//! Endpoint model discovery and active capability probing.
//!
//! The harness does not hardcode a model's context window, effort levels or
//! capabilities. It reads what the endpoint declares in `GET /models`, probes
//! what the listing does not state with small bounded requests, and keeps the
//! resulting profile in a per-machine store under
//! `$XDG_STATE_HOME/replen/models`.

pub mod facts;
pub mod metadata;
pub mod probe;
pub mod store;

use core::fmt;

pub use facts::{
    Fact, FactKind, FactSource, ModelProfile, PROBE_VERSION, PROFILE_SCHEMA, ProfileProtocol,
};
pub use metadata::{ModelDeclaration, fetch_model, fetch_models, parse_model, parse_models};

pub use metadata::protocol_headers;
pub use probe::{ProbeOptions, ProbeReport, probe_model};
pub use store::{ModelStore, machine_model_dir, machine_state_root, machine_state_root_in};

/// Why a discovery or probe call could not be completed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscoveryError {
    /// The transport refused or failed.
    Transport(String),
    /// The endpoint answered a non-success status.
    Status {
        /// HTTP status.
        status: u16,
        /// The endpoint's message, bounded.
        message: String,
    },
    /// The response was not the JSON shape discovery understands.
    BadResponse(String),
    /// The store could not be read or written.
    Store(String),
}

impl fmt::Display for DiscoveryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(message) => write!(formatter, "discovery transport failed: {message}"),
            Self::Status { status, message } => {
                write!(formatter, "endpoint answered {status}: {message}")
            }
            Self::BadResponse(detail) => write!(formatter, "invalid discovery response: {detail}"),
            Self::Store(detail) => write!(formatter, "model profile store failed: {detail}"),
        }
    }
}

impl std::error::Error for DiscoveryError {}

impl From<crate::replen_provider::error::Error> for DiscoveryError {
    fn from(error: crate::replen_provider::error::Error) -> Self {
        Self::Transport(error.to_string())
    }
}
