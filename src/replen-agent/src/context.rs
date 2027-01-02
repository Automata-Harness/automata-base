//! What the loop compiles from: the stable sections, the budget, the filter.
//!
//! # One place the loop's context is configured
//!
//! `P1.19` makes the loop send `replen-context`'s `Compiled::request()` instead of
//! the conversation it was handed, and a compile needs three things the
//! conversation does not carry: the operator's instructions, the skills catalog
//! and where the work stands. Those are the same for every turn of a run, so
//! they are a value the caller sets once - [`Context`] - and the loop copies
//! them into the [`Input`] it compiles from.
//!
//! The tool surface is not here: it belongs to the [`Tools`](crate::replen_agent::Tools)
//! implementation, which already answers "which tools are offered", and a second
//! declaration of it would be a second answer to the same question.
//!
//! # The conversation goes in one section, and that is a decision
//!
//! `replen-context`'s `Input` splits conversation material in two: `history`, which
//! is optional, and `tool_results`, which is required. The split exists because
//! a truncated tool result is not the answer the model asked for, so a tool
//! result that does not fit is a refusal rather than a cut. The loop does not
//! use it: everything the conversation carries, this turn's tool results
//! included, goes to `history` and `tool_results` stays empty.
//!
//! That is the `prefix_would_move` decision this item owns, and the reason is
//! allocation order. The compiler allocates the required sections first and the
//! optional ones out of what is left, so a required section whose size changes
//! changes the pool the stable five sections see. Eliding a tool result is
//! exactly that: it shrinks a required section, the pool left for `tools`,
//! `skills` and `plan` grows, those sections are cut less, and the cached prefix
//! moves. `Compactor::plan` and `Compactor::finish` both compare the prefix
//! before and after the repair and refuse with `PrefixWouldMove` when it does -
//! so a repair that made room was refused, which is what the reviewer
//! reproduced at `Limits::with_total(100)`.
//!
//! The two repairs the item named were "define the prefix against a pool no
//! required section has touched" and "change the allocation order". Both are
//! changes inside `replen-context`, which cannot see the loop, and the loop can
//! reach the same property from its own side: **it hands the compiler no
//! required section for a repair to change**. With `tool_results` empty, the
//! only required section is `system`, whose size no repair touches, so the pool
//! left for the stable sections is the same before and after every elision and
//! every trim, and the prefix is stable by construction rather than by a check.
//!
//! Nothing is lost by it. Elision still runs - it walks `history` for
//! `Role::Tool` messages, oldest first, and replaces each body with the marker -
//! and a cut of `history` still drops whole messages from the oldest end, so the
//! newest answer the model asked for is the last thing to go. What the split
//! would have bought is a *refusal* when this turn's tool results cannot fit;
//! what it costs is the cache, on every turn after a compaction. The loop takes
//! the cache, because a compaction that refuses a repairable turn is the failure
//! this item was opened for.

use std::sync::{Arc, Mutex};

use crate::replen_context::{
    Compactor, Compiler, ContextError, ContextPart, DataBlock, Input, Limits, ModulePrompt,
    SkillEntry,
};
use crate::replen_provider::{Message, Role, ToolDefinition};
use crate::replen_secrets::Redactor;

/// The request budget [`Context::with_limits`] takes.
///
/// Re-exported because a caller that sets a budget would otherwise have to
/// depend on `replen-context` for the one type it needs to call this crate. It is
/// the compiler's `Limits`, not [`crate::replen_agent::Limits`]: the second bounds the run,
/// this one bounds a request.
pub use crate::replen_context::Limits as ContextLimits;

/// The material every request of a run is compiled from.
///
/// Built by the caller - the daemon, or a test - and read by
/// [`Agent`](crate::replen_agent::Agent). The defaults are the ones a run that was configured
/// with nothing gets: no instructions, no skills, no plan, the crate's default
/// budget, and a redactor that knows the patterns but no resolved value.
pub struct Context {
    system: String,
    plan: String,
    module_prompts: Vec<ModulePrompt>,
    skills: Vec<SkillEntry>,
    activated: Vec<DataBlock>,
    /// Context parts a cell added with `show(..., to=Target.CONTEXT)`.
    ///
    /// Shared with the tool host so a part added during a run reaches the very
    /// next compiled request rather than waiting for a new turn.
    injected: Arc<Mutex<Vec<ContextPart>>>,
    limits: Limits,
    redactor: Redactor,
    /// Whether the last user message is the run's task, which compaction must
    /// not trim away. See [`crate::replen_context::Input::protect_last_user`].
    protect_last_user: bool,
}

impl Context {
    /// A context with nothing in it and the default budget.
    #[must_use]
    pub fn new() -> Self {
        Self {
            system: String::new(),
            plan: String::new(),
            module_prompts: Vec::new(),
            skills: Vec::new(),
            activated: Vec::new(),
            injected: Arc::new(Mutex::new(Vec::new())),
            limits: Limits::default(),
            redactor: Redactor::new(),
            protect_last_user: false,
        }
    }

    /// The same context, with the last user message held back from trimming.
    ///
    /// A headless run hands the turn its whole task as the final user message,
    /// so compaction must refuse with `CannotMakeRoom` rather than drop it. A chat
    /// session leaves this unset, because its last message is one turn among
    /// many and may be summarised like any other.
    #[must_use]
    pub const fn with_protect_last_user(mut self) -> Self {
        self.protect_last_user = true;
        self
    }

    /// The same context with the operator's instructions.
    #[must_use]
    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = system.into();
        self
    }

    /// The same context with a plan summary.
    #[must_use]
    pub fn with_plan(mut self, plan: impl Into<String>) -> Self {
        self.plan = plan.into();
        self
    }

    /// The same context with the activated REPL modules' prompts.
    #[must_use]
    pub fn with_module_prompts(mut self, prompts: Vec<ModulePrompt>) -> Self {
        self.module_prompts = prompts;
        self
    }

    /// The same context with a skills catalog.
    #[must_use]
    pub fn with_skills(mut self, skills: Vec<SkillEntry>) -> Self {
        self.skills = skills;
        self
    }

    /// The same context with this turn's activated skill bodies.
    ///
    /// The bodies are per-turn material: the loop is built once per turn, so a
    /// caller that rebuilds the context for each prompt sets them fresh and a
    /// turn that activates nothing passes none. They ride the compiler's
    /// volatile tail, not the system message, so an activation does not move the
    /// cached prefix.
    #[must_use]
    pub fn with_activated(mut self, activated: Vec<DataBlock>) -> Self {
        self.activated = activated;
        self
    }

    /// The same context reading its cell-injected parts from `injected`.
    ///
    /// The handle is shared with the daemon's tool host: a cell's
    /// `show(..., to=Target.CONTEXT)` appends to it while the run is live, and
    /// the loop refreshes the volatile tail before its next compiled request.
    #[must_use]
    pub fn with_injected(mut self, injected: Arc<Mutex<Vec<ContextPart>>>) -> Self {
        self.injected = injected;
        self
    }

    /// Re-read the live injected parts into already-built state.
    pub(crate) fn refresh(&self, state: &mut Input) {
        state.context = self.context_with_injected();
    }

    fn context_with_injected(&self) -> Vec<ContextPart> {
        match self.injected.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// The same context with a request budget.
    #[must_use]
    pub const fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// The same context with a request budget of `total` tokens.
    ///
    /// The common case, so a caller who wants "a budget of 200 tokens" does not
    /// have to name the compiler's two types to say it. The section shares are
    /// the crate's defaults, which is what [`Limits::with_total`] documents.
    #[must_use]
    pub fn with_total(mut self, total: u64) -> Self {
        self.limits = Limits::with_total(crate::replen_context::Tokens::new(total));
        self
    }

    /// The same context, filtering egress with `redactor`.
    ///
    /// The loop holds it so the summarization request can be filtered where it
    /// is built. A deployment registers the values it resolved, because a
    /// filter that knows only the patterns cannot catch a credential whose shape
    /// is ordinary.
    #[must_use]
    pub fn with_redactor(mut self, redactor: Redactor) -> Self {
        self.redactor = redactor;
        self
    }

    /// The budget every request of the run is compiled to fit.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The filter the loop runs over the summarization request.
    #[must_use]
    pub const fn redactor(&self) -> &Redactor {
        &self.redactor
    }

    /// A compiler over this budget.
    ///
    /// # Errors
    ///
    /// [`ContextError::ZeroBudget`] or [`ContextError::ZeroShare`] when the
    /// budget could never produce a request. Both are configuration mistakes and
    /// both are answered before a turn is spent.
    pub fn compiler(&self) -> Result<Compiler, ContextError> {
        Compiler::new(self.limits)
    }

    /// A compactor over the same budget.
    ///
    /// # Errors
    ///
    /// As [`Context::compiler`].
    pub fn compactor(&self) -> Result<Compactor, ContextError> {
        Compactor::new(self.limits)
    }

    /// The input one request is compiled from.
    ///
    /// The conversation goes to `history` whole and `tool_results` stays empty;
    /// the module documentation says why, and it is the reason a compaction
    /// cannot move the cached prefix.
    ///
    /// # A conversation's own instructions are hoisted, not drained
    ///
    /// `replen-context` copies `history` into the transcript section as it is, and
    /// `oldest_turn` starts at the first `Role::User` message - so a
    /// conversation whose first message is a system message would have it
    /// *before* the first turn boundary, and a trim would drop it with turn one.
    /// Losing the caller's instructions to a budget repair is the worst trade in
    /// this module: the model would answer a question nobody asked in a voice
    /// nobody configured.
    ///
    /// So a leading run of system messages is hoisted into the required system
    /// section, where no repair touches it, and the rest of the conversation
    /// stays in `history` starting at its first non-system message. The operator's
    /// [`Context::with_system`] text comes first when both are present, because
    /// the operator outranks the caller.
    ///
    /// # Panics
    ///
    /// Never: `split` is the index of the first message that is not a system
    /// message, which is a valid slice bound by construction.
    #[must_use]
    pub fn input(&self, tools: &[ToolDefinition], messages: &[Message]) -> Input {
        let split = messages
            .iter()
            .position(|message| message.role != Role::System)
            .unwrap_or(messages.len());
        let (leading, conversation) = messages.split_at(split);
        Input {
            system: join_system(&self.system, leading),
            tools: tools.to_vec(),
            module_prompts: self.module_prompts.clone(),
            skills: self.skills.clone(),
            plan: self.plan.clone(),
            activated: self.activated.clone(),
            context: self.context_with_injected(),
            history: conversation.to_vec(),
            protect_last_user: self.protect_last_user,
            ..Input::new()
        }
    }
}

/// The system section: the operator's instructions, then the conversation's.
///
/// Joined with a blank line so a reader can see where one ends and the next
/// begins. Empty pieces contribute nothing, so a run with neither gets an empty
/// section rather than a stray newline.
fn join_system(operator: &str, leading: &[Message]) -> String {
    let mut text = String::from(operator);
    for message in leading {
        let body = message.content.text();
        if body.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&body);
    }
    text
}

impl Default for Context {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use crate::replen_context::ContextPart;

    use super::Context;

    #[test]
    fn injected_parts_reach_the_compiled_request_and_refresh_live()
    -> Result<(), Box<dyn std::error::Error>> {
        let injected = Arc::new(Mutex::new(vec![ContextPart::new(
            "vars",
            "alpha = 1",
            crate::replen_context::ContextRetention::Evict,
        )]));
        let context = Context::new().with_injected(Arc::clone(&injected));
        let mut state = context.input(&[], &[]);
        let compiler = context.compiler()?;
        let first = compiler.compile(&state)?.text();
        assert_eq!(first.matches("[vars]").count(), 1, "{first}");
        assert!(first.contains("alpha = 1"), "{first}");

        match injected.lock() {
            Ok(mut guard) => guard.push(ContextPart::new(
                "later",
                "beta = 2",
                crate::replen_context::ContextRetention::Evict,
            )),
            Err(poisoned) => poisoned.into_inner().push(ContextPart::new(
                "later",
                "beta = 2",
                crate::replen_context::ContextRetention::Evict,
            )),
        }
        context.refresh(&mut state);
        let second = compiler.compile(&state)?.text();
        assert_eq!(second.matches("[later]").count(), 1, "{second}");
        assert!(second.contains("beta = 2"), "{second}");
        Ok(())
    }

    #[test]
    fn module_prompts_reach_the_compiled_request() -> Result<(), Box<dyn std::error::Error>> {
        let context = Context::new()
            .with_system("instructions")
            .with_module_prompts(vec![crate::replen_context::ModulePrompt::new(
                "ai.fs",
                "### ai.fs\nNamespace: ai.fs",
            )]);
        let compiled = context.compiler()?.compile(&context.input(&[], &[]))?;
        assert!(
            compiled
                .text()
                .contains("--- repl ---\n### ai.fs\nNamespace: ai.fs"),
            "{}",
            compiled.text()
        );
        Ok(())
    }
}
