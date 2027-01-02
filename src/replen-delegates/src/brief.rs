//! The narrow brief a parent gives a child.
//!
//! A delegate gets its own context, which means the parent does not hand over
//! its conversation, its variables or its kernel namespace. What crosses the
//! process boundary is this value and nothing else: a task, the scope the child
//! may touch, the acceptance commands it must run, the skills it may call, and
//! the documents it is deliberately given. Everything else the child needs is
//! its role prompt, which is embedded in the binary it runs, not passed by the
//! parent.
//!
//! # One item read builds the task and the brief
//!
//! The dispatcher reads the item file once into a [`Task`], and
//! [`Brief::from_task`] derives this brief from that value. The task text, the
//! scope, the acceptance commands and the skills are the task's, copied whole;
//! no field is parsed a second time. Two readers of one item - one for the
//! loop's contract and one for the brief - disagree the day one of them drops a
//! scope entry, and the implementer then reports against a contract the
//! reviewer never received.
//!
//! The brief is bounded. [`BRIEF_MAX_BYTES`] is deliberately below a pipe's
//! capacity, because the runtime writes the rendered brief to the child's stdin
//! and closes it: a brief larger than the pipe would wait forever for a child
//! that has not started reading yet. A brief that does not fit is refused
//! before a process exists, with the size and the limit in the refusal.

use std::fmt::Write as _;

use crate::replen_roles::Task;

use crate::replen_delegates::error::BriefError;

/// The largest rendered brief, in bytes.
pub const BRIEF_MAX_BYTES: usize = 32 * 1024;

/// What a child is told, and all it is told.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Brief {
    task: String,
    scope: Vec<String>,
    acceptance: Vec<String>,
    skills: Vec<String>,
    context: Vec<String>,
}

impl Brief {
    /// A brief with one task and nothing else yet.
    ///
    /// # Errors
    ///
    /// [`BriefError::EmptyTask`] when the task is empty or whitespace only.
    pub fn new(task: impl Into<String>) -> Result<Self, BriefError> {
        let task = task.into();
        if task.trim().is_empty() {
            return Err(BriefError::EmptyTask);
        }
        Ok(Self {
            task,
            scope: Vec::new(),
            acceptance: Vec::new(),
            skills: Vec::new(),
            context: Vec::new(),
        })
    }

    /// The brief for one item read once into a [`Task`].
    ///
    /// This is the dispatcher's one-read seam: the item is read into a `Task`,
    /// and the brief's task, scope, acceptance and skills are that task's,
    /// copied whole. A brief built by a second parse of the same item can carry
    /// a scope entry the loop does not, and then the implementer reports
    /// against a contract the reviewer never received.
    ///
    /// A caller adds the documents it deliberately gives the child with
    /// [`Self::with_context`]; everything else is the task's.
    ///
    /// # Errors
    ///
    /// [`BriefError::EmptyTask`] when the task text is empty.
    pub fn from_task(task: &Task) -> Result<Self, BriefError> {
        Ok(Self::new(task.text())?
            .with_scope(task.scope().iter().cloned())
            .with_acceptance(task.acceptance().iter().cloned())
            .with_skills(task.skills().iter().cloned()))
    }

    /// Add the paths or globs the child may work inside.
    #[must_use]
    pub fn with_scope<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.scope.extend(entries.into_iter().map(Into::into));
        self
    }

    /// Add the commands the child must run and report.
    #[must_use]
    pub fn with_acceptance<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.acceptance.extend(entries.into_iter().map(Into::into));
        self
    }

    /// Add the skills the child may call.
    #[must_use]
    pub fn with_skills<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.skills.extend(entries.into_iter().map(Into::into));
        self
    }

    /// Add a document the child is deliberately given.
    #[must_use]
    pub fn with_context<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.context.extend(entries.into_iter().map(Into::into));
        self
    }

    /// The task.
    #[must_use]
    pub fn task(&self) -> &str {
        &self.task
    }

    /// The declared scope.
    #[must_use]
    pub fn scope(&self) -> &[String] {
        &self.scope
    }

    /// The acceptance commands.
    #[must_use]
    pub fn acceptance(&self) -> &[String] {
        &self.acceptance
    }

    /// The skills the child may call.
    #[must_use]
    pub fn skills(&self) -> &[String] {
        &self.skills
    }

    /// The documents the child is given.
    #[must_use]
    pub fn context(&self) -> &[String] {
        &self.context
    }

    /// Render the brief, refusing empty entries and an oversized result.
    ///
    /// # Errors
    ///
    /// [`BriefError::EmptyEntry`] for an empty entry and
    /// [`BriefError::TooLarge`] past [`BRIEF_MAX_BYTES`].
    pub fn render(&self) -> Result<String, BriefError> {
        let mut text = String::new();
        let _ = writeln!(text, "# Task\n");
        let _ = writeln!(text, "{}\n", self.task.trim());
        section(&mut text, "Scope", &self.scope)?;
        section(&mut text, "Acceptance", &self.acceptance)?;
        section(&mut text, "Skills", &self.skills)?;
        section(&mut text, "Context", &self.context)?;
        if text.len() > BRIEF_MAX_BYTES {
            return Err(BriefError::TooLarge {
                bytes: text.len(),
                limit: BRIEF_MAX_BYTES,
            });
        }
        Ok(text)
    }
}

/// Append one `## <name>` list, refusing an empty entry.
fn section(text: &mut String, name: &'static str, entries: &[String]) -> Result<(), BriefError> {
    if entries.is_empty() {
        return Ok(());
    }
    let _ = writeln!(text, "## {name}\n");
    for entry in entries {
        if entry.trim().is_empty() {
            return Err(BriefError::EmptyEntry { section: name });
        }
        let _ = writeln!(text, "- {}", entry.trim());
    }
    let _ = writeln!(text);
    Ok(())
}
