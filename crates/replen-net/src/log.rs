//! One line per request, and never a credential on it.
//!
//! The log is a trait because this crate has no logger and should not grow one:
//! the daemon owns the log, the redaction filter, and the correlation id a line
//! belongs to. What this crate guarantees is the *content* - one line per hop,
//! naming the method, the target and the headers, with every value that carries
//! a secret replaced before the line is handed over.
//!
//! A caller that writes these lines somewhere has a transcript of exactly what
//! left the process, which is the thing a failed request is debugged with.

/// Where a request line goes.
pub trait Log: Send + Sync {
    /// Record one line. It is already redacted; a sink must not add a value to
    /// it, because a sink cannot know which values are secrets.
    fn line(&self, line: &str);
}

/// A log that records nothing.
///
/// The default, because a client constructed in a test or a one-shot command has
/// nobody to tell, and a client that wrote to stderr by default would put a
/// request line in the middle of a TUI.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullLog;

impl Log for NullLog {
    fn line(&self, _line: &str) {}
}
