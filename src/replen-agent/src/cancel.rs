//! The cancel token: one flag, cloned to whoever must stop.
//!
//! `SPEC.md` section 4 lists cancellation among the things a function decides,
//! never a model, and `P1.5`'s second work bullet asks for it to reach the
//! provider and the kernel "within one frame". A flag cannot deliver anything
//! by itself, so what this module owns is narrower and it is stated here once:
//! the token is the *only* channel a cancel arrives on, and every blocking
//! operation in the loop is bounded by a check of it.
//!
//! # One type, cloned
//!
//! There is no `CancelToken`/`Canceller` pair. A clone of [`Cancel`] can set the
//! flag, and a clone can read it, because the direction a clone is used in is
//! the caller's business and a second type would be a second thing to hand out.
//! The signal handler, the TUI's keypress, a test's transport and a tool that
//! spawned a process all hold the same token.
//!
//! # Why `Arc<AtomicBool>` and not a `Cell`
//!
//! A cancel arrives from outside the thread that is streaming: a signal
//! handler, the socket thread, the test that is watching a transport deliver
//! frames. A `Cell` is not shared between threads, so it cannot express that at
//! all, and the workspace forbids the escape hatch that would force it to.
//! `AtomicBool` is the smallest thing that works, and it costs one load per
//! frame.
//!
//! # What a cancel is not
//!
//! It is not a deadline and not a budget. A run stopped by the wall-clock limit
//! stops with [`crate::replen_agent::StopReason::Limit`], because the run chose to stop; a
//! cancel says somebody outside the run chose it. The two are separate stop
//! reasons so that a report can tell them apart without reading a log.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A flag that says "stop".
///
/// Cloning shares the flag. The default is "not cancelled", which is what an
/// unconfigured [`crate::replen_agent::Agent`] carries.
#[derive(Clone, Debug, Default)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
}

impl Cancel {
    /// A token that is not set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the flag. Idempotent, and safe to call from any thread.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    /// Whether the flag is set.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::Cancel;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_clone_shares_the_flag() -> Fallible {
        let token = Cancel::new();
        let elsewhere = token.clone();
        assert!(!token.is_cancelled());
        elsewhere.cancel();
        assert!(token.is_cancelled(), "a clone must set the same flag");
        Ok(())
    }

    #[test]
    fn cancelling_twice_is_the_same_as_once() -> Fallible {
        let token = Cancel::new();
        token.cancel();
        token.cancel();
        assert!(token.is_cancelled());
        Ok(())
    }

    #[test]
    fn two_tokens_are_independent() -> Fallible {
        let first = Cancel::new();
        let second = Cancel::new();
        first.cancel();
        assert!(!second.is_cancelled());
        Ok(())
    }
}
