//! The redaction seam, as this crate needs it.
//!
//! `SPEC.md` 7.2 says the filter runs on every outbound string: logs, events,
//! artifacts, errors, the TUI and HTTP. This crate produces the error strings, so
//! it has to run the filter - but it cannot call it, because the filter lives in
//! `replen-secrets` and `replen-secrets` already depends on this crate. A dependency in
//! the other direction would be a cycle.
//!
//! So the filter is a trait here and the implementation is the caller's. That is
//! not a weakening: [`crate::replen_errors::ErrorReport::render`] takes a `&dyn Redact` and has
//! no other way to produce model-facing text, so a surface that skips the filter
//! has to pass an identity function on purpose, in one visible place, rather than
//! forget to call one.
//!
//! The trait is deliberately one method. The redaction rules - what a credential
//! looks like, how short is too short to match - belong to the crate that owns
//! credentials, and restating them here would be the second copy this repository
//! keeps refusing.

/// The redaction filter, as an error renderer calls it.
///
/// Implemented for every `Fn(&str) -> String`, so a caller can pass a closure:
/// `report.render(&|text: &str| filter.redact(text))`. `replen-secrets::Redactor`
/// implements it directly once a crate that may depend on both exists.
pub trait Redact {
    /// Replace every credential in `text` with the filter's marker.
    fn redact(&self, text: &str) -> String;
}

impl<F> Redact for F
where
    F: Fn(&str) -> String,
{
    fn redact(&self, text: &str) -> String {
        self(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closure_is_a_filter() {
        let filter = |text: &str| text.replace("canary-9f3c", "[REDACTED]");
        let redacted = Redact::redact(&filter, "value=canary-9f3c2b7d");
        assert_eq!(redacted, "value=[REDACTED]2b7d");
    }
}
