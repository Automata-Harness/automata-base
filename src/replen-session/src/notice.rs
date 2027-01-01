//! What a resume could not restore, named.
//!
//! A resume is a reconstruction from a log, and a log is not the whole of what
//! a live process had. The kernel's namespace lives in a snapshot file, and a
//! turn that was running when the process died left a start with no finish.
//! Both are facts a caller has to be told about: a resumed session that quietly
//! started from an empty namespace would answer a cell's `NameError` three
//! turns later with no clue where the name went.
//!
//! So a notice is a value, not a log line. It is returned by
//! [`crate::replen_session::Session::notices`], it has a `Display` an operator can read, and it
//! has fields a caller can match on - because "the namespace is gone" and "a
//! call never returned" need different answers.

use core::fmt;

use crate::replen_core::{RunId, SessionId};
use crate::replen_events::{Seq, kinds};

use crate::replen_session::namespace::Lost;

/// Something a resume could not restore.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Notice {
    /// The kernel namespace did not survive.
    ///
    /// The next turn starts from an empty namespace. That is allowed and it is
    /// named here rather than discovered later.
    KernelLost {
        /// The session whose namespace is gone.
        session: SessionId,
        /// Why it is gone, and where it was looked for.
        why: Lost,
    },
    /// A model call was started and never finished.
    ///
    /// The process died inside it. Nothing is missing from the log - the start
    /// is the last row there is - and what a caller must not do is treat the
    /// call as answered.
    ModelCallUnfinished {
        /// The position of the start.
        seq: Seq,
        /// The run it belongs to.
        run: RunId,
    },
    /// A tool call was started and never finished.
    ToolCallUnfinished {
        /// The position of the start.
        seq: Seq,
        /// The run it belongs to.
        run: RunId,
        /// The tool that was dispatched.
        tool: String,
    },
}

impl fmt::Display for Notice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KernelLost { session, why } => write!(
                f,
                "{session}: the kernel namespace was not restored, {why}; the next turn \
                 starts from an empty namespace"
            ),
            Self::ModelCallUnfinished { seq, run } => write!(
                f,
                "{seq}: `{}` for run {run} never finished; the process died inside it",
                kinds::MODEL_CALL_STARTED
            ),
            Self::ToolCallUnfinished { seq, run, tool } => write!(
                f,
                "{seq}: `{}` for run {run} never finished; `{tool}` was dispatched and \
                 did not return",
                kinds::TOOL_CALL_STARTED
            ),
        }
    }
}
