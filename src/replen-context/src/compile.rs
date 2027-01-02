//! The compiler: input to request, deterministically, inside a budget.
//!
//! # One pass
//!
//! 1. **Allocate.** The required sections are placed first, in section order,
//!    because a request missing its system prompt or its tool results is not a
//!    smaller request - it is a wrong one. The optional sections then take what
//!    the pool has left, each within its own share. A section that loses
//!    content is fitted by its policy and reported. Each section is rendered
//!    once, as the allocation reaches it, so a section's content is copied into
//!    the request once rather than into a probe that is then repeated. The
//!    skills catalog is the one exception in the other direction: its selection
//!    is sized against the allowance the allocation will give it, which is
//!    known only when its turn comes.
//! 2. **Assemble.** The stable sections become one system message, the
//!    transcript and the tool results are passed through as messages, and the
//!    volatile data sections - retrieval, the activated skill bodies and the
//!    artifacts - become user messages behind a fence. The order is the cache
//!    order - stable, transcript, volatile tail - and the boundaries follow it:
//!    a stable boundary after the system message, a rolling one after the last
//!    transcript message, and older anchors inside the transcript so a burst of
//!    new messages does not outrun the lookback.
//!
//! # Why the required sections go first
//!
//! Allocation in section order alone would let a large retrieval section eat
//! the pool and leave the tool results unable to fit, which is a refusal the
//! caller could have avoided. Reserving the required sections first makes the
//! request well formed whenever the pool can hold it, and turns the only
//! remaining failure into an honest one: the request genuinely does not fit and
//! the caller must compact.
//!
//! # Determinism is the point, not a nicety
//!
//! The same [`Input`] and the same [`Limits`] produce the same bytes, in the
//! same order, with the same report. There is no map iteration, no clock, no
//! randomness, no environment lookup and no floating point anywhere in the
//! path. `SPEC.md` section 4 makes replay a correctness property: a request
//! that differed between two runs of the same event log would make the replay
//! meaningless, and a request whose prefix moved would miss the provider's
//! prompt cache on every turn.
//!
//! Two tests hold that: `prefix_is_byte_stable` compiles twelve append-only
//! turns and asserts that the stable prefix never moves and that every
//! boundary turn N names is a byte prefix of turn N+1 at the same position,
//! and `compiling_twice_is_identical` asserts that compiling one state twice
//! produces one answer.
//!
//! # Where the cache boundaries go
//!
//! Three positions, in the order the protocol reads them:
//!
//! 1. **The stable boundary**, after the system message. The stable message
//!    holds the sections whose content changes when a human changes something -
//!    the instructions, the tool surface, the skills, the plan - so it is the
//!    one entry that survives every turn.
//! 2. **The rolling boundary**, after the last transcript message. A
//!    conversation is append-only: the REPL adds one result per cell and
//!    rewrites nothing, so the tail of turn N is the head of turn N+1. A marker
//!    there is a write on turn N and a read on turn N+1. This is the boundary
//!    the old compiler was missing; the comment that said a boundary past the
//!    stable message "would be a cache write that never hits" was the
//!    documentation's named common mistake read backwards.
//! 3. **Older anchors**, when the transcript is long enough to hold them. A
//!    protocol's lookback is finite: the messages API searches 20 cache
//!    positions behind a breakpoint, counts the breakpoint itself as position
//!    1, and reaches 19 positions behind it. A turn that appends more than
//!    that between two writes would put the previous entry out of reach. The
//!    anchors are placed so every gap is at most [`CACHE_REACH`] API positions,
//!    counted on the message model rather than in tokens, so the newest entry
//!    is always reachable from the boundary behind it. The plan is capped at
//!    [`MAX_CACHE_BREAKPOINTS`] and `replen-provider`'s
//!    [`CompletionRequest::check_cache`] refuses a plan a protocol cannot
//!    honour.
//!
//! A cache position is what the messages API's lookback counts, and it is not a
//! message: a consecutive run of `tool_use` blocks is one position, and so is a
//! consecutive run of `tool_result` blocks, which is how a burst of parallel
//! calls and their results stays cheap to reach. Position and *placeability* are
//! different questions: a boundary can only sit on a message whose last emitted
//! block is non-empty. An empty assistant turn emits no block, and an empty
//! user text emits one empty block; neither can carry a marker, and the adapter
//! would refuse the plan rather than send it, so the plan skips both. The
//! question is asked of `crate::replen_provider::cache_breakpoint_placeable`, the same
//! function the messages adapter's check calls: one rule, two callers, so the
//! plan and the emission cannot disagree about which message can be marked.
//!
//! The volatile sections - `retrieval`, `activated skills` and `artifacts` -
//! come *after* the transcript. That is what makes the rolling boundary worth
//! anything: a section that changes every turn must never sit between the stable
//! prefix and the growing transcript, or the longest common prefix ends at it.
//! Moving retrieval behind the transcript changes where the model reads it: it
//! now follows the turn it was retrieved for, which is also the order the
//! model's attention rewards, and no section or byte changes. `tests/prefix.rs`
//! pins the order. An activated skill body rides this tail for the same reason:
//! the catalog is stable and the body is not, so the body must not touch the
//! system message.
//!
//! # The residual: compaction, and the TTL
//!
//! Compaction is the one deliberate invalidation. Elision, trimming and
//! summarization all rewrite bytes inside the transcript, so the rolling
//! boundary is a fresh write on the turn after a compaction and a read from the
//! turn after that. The stable boundary survives, because the repairs never
//! touch the stable five sections; that is the part of the cache compaction
//! cannot cost. `compact.rs` says the same where the plan is reused.
//!
//! A cache entry also has a lifetime: the messages API's default entry lives
//! five minutes, and the clock starts when the entry is written. A cell that
//! runs a long tool call spends that lifetime before the next turn asks for a
//! read, so a slow turn can miss the rolling entry and pay a write instead.
//! The stable entry usually survives because every turn rewrites it (as a read)
//! and refreshes it. The harness cannot extend a provider's TTL from here; what
//! it can do is keep the boundary close to the tail, which is why it moves with
//! the transcript instead of sitting at a fixed offset.

use crate::replen_provider::{
    CacheBreakpoint, CompletionRequest, Content, MAX_CACHE_BREAKPOINTS, Message, Role,
    cache_breakpoint_placeable,
};

use crate::replen_context::error::ContextError;
use crate::replen_context::fit::{
    Fitted, Placed, fit, fit_context, fit_messages, messages_need, need,
};
use crate::replen_context::limits::{Limits, OverflowPolicy, SectionKind};
use crate::replen_context::outline::{ContextBlock, preview_of};
use crate::replen_context::report::{
    CompileReport, DropReason, ModuleReport, Outcome, SectionReport,
};
use crate::replen_context::section::{Body, Input, message_text, normalise, render, skills_lines};
use crate::replen_context::tokens::{ByteMeter, Meter, Tokens};
use sha2::{Digest as _, Sha256};

/// How many sections a request has.
const SECTIONS: usize = SectionKind::COUNT;

/// How many cache positions a protocol's lookback spans.
///
/// The messages API's documented window: a breakpoint searches 20 positions.
const CACHE_LOOKBACK: usize = 20;

/// The furthest an earlier cache entry can sit behind a breakpoint.
///
/// The lookback counts the breakpoint itself as position 1, so the 20 positions
/// reach 19 behind it. A walk that allowed 20 would place the anchor exactly
/// where the lookup stops finding it: a silent miss. The compiler is
/// protocol-agnostic, so it spaces its anchors on this strictest reach; a
/// protocol with a tighter one would need a smaller number, and a protocol with
/// no lookback ignores the anchors.
const CACHE_REACH: usize = CACHE_LOOKBACK - 1;

/// The sections that make up the stable prefix, in order.
///
/// One list, used both to assemble the message and to decide what a boundary
/// covers, so a section cannot be in the prefix without being before the
/// boundary.
const STABLE: [SectionKind; 5] = [
    SectionKind::System,
    SectionKind::Tools,
    SectionKind::Repl,
    SectionKind::Skills,
    SectionKind::Plan,
];

/// The compiler.
///
/// Holds the budget and the meter and nothing else: a compile is a pure
/// function of its input, so the same compiler compiles a thousand turns the
/// same way and two compilers over the same limits agree.
///
/// # Example
///
/// ```
/// use replen_base::replen_context::{Compiler, DataBlock, Input, Limits, SectionKind};
///
/// let compiler = Compiler::new(Limits::default())?;
/// let input = Input::new()
///     .with_system("You are the implementer for P1.6.")
///     .with_retrieval(vec![DataBlock::new("core:src/store.rs", "pub fn open() {}")]);
/// let compiled = compiler.compile(&input)?;
///
/// assert_eq!(compiled.messages().len(), 2);
/// assert!(compiled.text().starts_with("replen-context/2"));
/// assert!(compiled.report().fits());
/// assert!(compiled.report().section(SectionKind::Retrieval).used.get() > 0);
/// # Ok::<(), replen_base::replen_context::ContextError>(())
/// ```
#[derive(Clone, Debug)]
pub struct Compiler<M: Meter = ByteMeter> {
    limits: Limits,
    meter: M,
}

impl Compiler<ByteMeter> {
    /// A compiler with the crate's own meter.
    ///
    /// # Errors
    ///
    /// [`ContextError::ZeroBudget`] or [`ContextError::ZeroShare`] when the
    /// limits could never produce a request.
    pub fn new(limits: Limits) -> Result<Self, ContextError> {
        Self::with_meter(limits, ByteMeter)
    }
}

impl<M: Meter> Compiler<M> {
    /// A compiler with a caller's meter.
    ///
    /// The seam exists because the estimate is this crate's and the settlement
    /// is `replen-budget`'s: a deployment that knows a model's tokenizer can count
    /// with it, and everything else - the order, the policies, the report, the
    /// fence - stays the same.
    ///
    /// # Errors
    ///
    /// As [`Compiler::new`].
    pub fn with_meter(limits: Limits, meter: M) -> Result<Self, ContextError> {
        limits.validate()?;
        Ok(Self { limits, meter })
    }

    /// The budget in force.
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Place every section into the budget, rendering each one as it is
    /// reached.
    ///
    /// The required sections go first, in section order, so the pool they need
    /// is reserved before an optional section can spend it; the optional ones
    /// then take what is left, each within its own share. A section is rendered
    /// once, just before it is fitted: the transcript and the tool results are
    /// fitted straight from the input, so the only copy of a message is the one
    /// the fitter places, and a lines section is rendered into the body it is
    /// fitted from. The skills catalog is rendered at its own turn in the
    /// optional order because its selection needs the allowance the allocation
    /// will give it.
    ///
    /// Returns each section's allowance and what was placed, both in
    /// [`SectionKind::ALL`] order.
    ///
    /// # Errors
    ///
    /// [`ContextError::DoesNotFit`] when a required section cannot be included,
    /// either because its own share is too small or because the pool is
    /// exhausted before its turn.
    fn allocate(
        &self,
        input: &Input,
    ) -> Result<([Tokens; SECTIONS], [Option<Fitted>; SECTIONS]), ContextError> {
        let total = self.limits.total();
        let mut remaining = total;
        let mut allowances: [Tokens; SECTIONS] = [Tokens::ZERO; SECTIONS];
        let mut placed: [Option<Fitted>; SECTIONS] = std::array::from_fn(|_| None);

        // The required sections first, in section order, so the pool they need
        // is reserved before an optional section can spend it.
        for kind in SectionKind::ALL {
            let limit = self.limits.section(kind);
            if !limit.required {
                continue;
            }
            // The cap is what the section could get; the allowance is the
            // smaller of that and what it needs.
            let cap = limit.share.min(remaining);
            let (need, fitted) = self.price_and_place(kind, input, cap, limit.policy);
            let allowance = need.min(cap);
            if need > allowance {
                return Err(ContextError::DoesNotFit {
                    kind,
                    need,
                    allowance,
                    share: limit.share,
                    total,
                });
            }
            allowances[kind.index()] = allowance;
            remaining = remaining.saturating_sub(fitted.used);
            placed[kind.index()] = Some(fitted);
        }

        // Then the optional ones, each within its own share and what is left.
        for kind in SectionKind::ALL {
            let limit = self.limits.section(kind);
            if limit.required {
                continue;
            }
            if limit.share.is_zero() {
                placed[kind.index()] = Some(Fitted::dropped(DropReason::NoShare, limit.policy));
                continue;
            }
            let allowance = limit.share.min(remaining);
            allowances[kind.index()] = allowance;
            let fitted = self.place(kind, input, allowance, limit.policy);
            remaining = remaining.saturating_sub(fitted.used);
            placed[kind.index()] = Some(fitted);
        }

        Ok((allowances, placed))
    }

    /// A required section's need and its placement, from one render.
    ///
    /// `cap` is the most the section could get, so the allowance the fit is
    /// given is `need.min(cap)`; the caller compares the two to decide whether
    /// the section fits at all. The message sections are priced straight from
    /// the input, so a required transcript is never cloned just to be measured.
    fn price_and_place(
        &self,
        kind: SectionKind,
        input: &Input,
        cap: Tokens,
        policy: OverflowPolicy,
    ) -> (Tokens, Fitted) {
        match kind {
            SectionKind::History => {
                let need = messages_need(&self.meter, &input.history);
                let allowance = need.min(cap);
                (
                    need,
                    fit_messages(&self.meter, &input.history, allowance, policy),
                )
            }
            SectionKind::ToolResults => {
                let need = messages_need(&self.meter, &input.tool_results);
                let allowance = need.min(cap);
                (
                    need,
                    fit_messages(&self.meter, &input.tool_results, allowance, policy),
                )
            }
            _ => {
                let body = self.body(kind, input, cap);
                let need = need(&self.meter, &body);
                let allowance = need.min(cap);
                (need, fit(&self.meter, &body, allowance, policy))
            }
        }
    }

    /// Render and fit one section against `allowance`.
    ///
    /// The transcript and the tool results go to the message fitter directly:
    /// building a [`Body::Messages`] first would copy every message into a
    /// value that the fitter then copies again. The other sections are rendered
    /// here, once, and the fitter keeps what fits.
    fn place(
        &self,
        kind: SectionKind,
        input: &Input,
        allowance: Tokens,
        policy: OverflowPolicy,
    ) -> Fitted {
        match kind {
            SectionKind::History => fit_messages(&self.meter, &input.history, allowance, policy),
            SectionKind::ToolResults => {
                fit_messages(&self.meter, &input.tool_results, allowance, policy)
            }
            SectionKind::Context => fit_context(&self.meter, &input.context, allowance),
            _ => fit(
                &self.meter,
                &self.body(kind, input, allowance),
                allowance,
                policy,
            ),
        }
    }

    /// The body to fit for `kind`.
    ///
    /// Only the skills catalog reads the allowance: its selection must spend
    /// what the allocation will really give it, header included. Every other
    /// section renders independently of the budget.
    fn body(&self, kind: SectionKind, input: &Input, allowance: Tokens) -> Body {
        if kind == SectionKind::Skills {
            Body::Lines(skills_lines(input, allowance, &self.meter))
        } else {
            render(kind, input)
        }
    }

    /// Compile one request.
    ///
    /// # Errors
    ///
    /// [`ContextError::DoesNotFit`] when a required section cannot be included,
    /// either because its own share is too small or because the pool is
    /// exhausted before its turn.
    pub fn compile(&self, input: &Input) -> Result<Compiled, ContextError> {
        let total = self.limits.total();
        let (allowances, mut placed) = self.allocate(input)?;

        let mut sections: Vec<SectionReport> = Vec::with_capacity(SECTIONS);
        let mut stable_parts: Vec<(SectionKind, String)> = Vec::new();
        let mut retrieval: Option<String> = None;
        let mut activated: Option<String> = None;
        let mut context: Option<String> = None;
        let mut artifacts: Option<String> = None;
        let mut transcript: Vec<Message> = Vec::new();
        let mut used = Tokens::ZERO;

        for kind in SectionKind::ALL {
            let limit = self.limits.section(kind);
            let fitted = placed[kind.index()].take().unwrap_or_else(empty);
            used = used + fitted.used;
            let digest = digest_of(&fitted.placed);
            sections.push(SectionReport {
                kind,
                policy: limit.policy,
                applied: fitted.applied,
                required: limit.required,
                share: limit.share,
                allowance: allowances[kind.index()],
                used: fitted.used,
                digest,
                outcome: fitted.outcome,
            });
            // The content is taken from the same fitted value the report was
            // built from, so the two cannot disagree about what was included.
            // It is moved into place: the fitter's copy is the only one the
            // compile makes of a section's content.
            match fitted.placed {
                Placed::Lines(lines) => {
                    if !lines.is_empty() {
                        let text = lines.join("\n");
                        if STABLE.contains(&kind) {
                            stable_parts.push((kind, text));
                        } else if kind == SectionKind::Retrieval {
                            retrieval = Some(text);
                        } else if kind == SectionKind::Activated {
                            activated = Some(text);
                        } else if kind == SectionKind::Context {
                            context = Some(text);
                        } else if kind == SectionKind::Artifacts {
                            artifacts = Some(text);
                        }
                    }
                }
                Placed::Messages(messages) => transcript.extend(messages),
            }
        }

        let mut messages: Vec<Message> = Vec::new();
        let mut outline: Vec<ContextBlock> = Vec::new();

        if let Some(stable) = stable_prefix(&stable_parts, &mut outline) {
            messages.push(stable);
        }

        // The transcript follows the stable prefix directly. It is the part a
        // later turn extends, so the boundary after its last message is the
        // place a write on this turn becomes a read on the next.
        let transcript_start = messages.len();
        append_transcript(transcript, &mut messages, &mut outline);
        let transcript_end = messages.len();

        // The volatile tail goes last. Retrieval, the activated bodies, shown
        // context and artifacts change per turn, so putting them before the transcript
        // would end the longest common prefix at the first of them and cap the
        // hit at the system message. After the transcript they can only
        // invalidate themselves.
        append_volatile(
            &mut messages,
            &mut outline,
            [
                (SectionKind::Retrieval, retrieval),
                (SectionKind::Activated, activated),
                (SectionKind::Context, context),
                (SectionKind::Artifacts, artifacts),
            ],
        );

        let breakpoints = cache_plan(&messages, transcript_start..transcript_end);
        let repl = sections[SectionKind::Repl.index()].outcome;
        let modules = module_reports(input, repl, &self.meter);

        let report = CompileReport {
            total,
            used,
            sections,
            modules,
            breakpoints: breakpoints.len(),
        };

        Ok(Compiled {
            messages,
            breakpoints,
            report,
            outline,
        })
    }
}

/// Append the transcript messages and their outline entries.
fn append_transcript(
    transcript: Vec<Message>,
    messages: &mut Vec<Message>,
    outline: &mut Vec<ContextBlock>,
) {
    for message in transcript {
        let index = messages.len();
        let role = message.role.label();
        let text = message_text(&message);
        let (label, kind) = match message.role {
            Role::System => ("System context", "system"),
            Role::User => ("User context", "user"),
            Role::Assistant => ("Agent context", "assistant"),
            Role::Tool => ("Tool result", "tool"),
        };
        outline.push(ContextBlock {
            id: format!("message-{index}"),
            label: label.to_owned(),
            kind: kind.to_owned(),
            role: role.to_owned(),
            message: index,
            start_line: 0,
            end_line: text.lines().count().saturating_sub(1),
            chars: text.chars().count(),
            preview: preview_of(&text),
        });
        messages.push(message);
    }
}

/// The stable system prefix and its outline entries, when there is one.
fn stable_prefix(
    parts: &[(SectionKind, String)],
    outline: &mut Vec<ContextBlock>,
) -> Option<Message> {
    let stable = parts
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if stable.is_empty() {
        return None;
    }
    let mut line = 0usize;
    for (kind, text) in parts {
        let lines = text.lines().count().max(1);
        push_outline_blocks(
            outline,
            format!("stable-{}", kind.index()),
            *kind,
            "system",
            0,
            line,
            text,
        );
        line += lines;
    }
    Some(Message::system(stable))
}

/// Append the volatile tail messages and their outline entries.
fn append_volatile(
    messages: &mut Vec<Message>,
    outline: &mut Vec<ContextBlock>,
    parts: [(SectionKind, Option<String>); 4],
) {
    for (kind, part) in parts {
        if let Some(text) = part {
            let index = messages.len();
            push_outline_blocks(
                outline,
                format!("volatile-{}", kind.index()),
                kind,
                "user",
                index,
                0,
                &text,
            );
            messages.push(Message::user(text));
        }
    }
}

/// The cache plan for a request whose transcript is `transcript`.
///
/// The plan is a list of message indexes, ascending, so a reader sees it in the
/// order the request is read and a protocol that numbers its markers emits them
/// in that order:
///
/// - the stable boundary, after message 0, when message 0 is the system
///   message;
/// - the rolling boundary, after the last *placeable* transcript message;
/// - older anchors inside the transcript, each at most [`CACHE_REACH`] cache
///   positions behind the one after it, until [`MAX_CACHE_BREAKPOINTS`] is
///   reached.
///
/// # The residual, stated where the plan is made
///
/// Compaction rewrites the transcript - a tool result is elided, a turn is
/// trimmed, a summary stands in for both - so the rolling boundary is a cache
/// write on the first request after a compaction and a read on the next. That
/// is the one deliberate invalidation, and it costs the transcript, never the
/// stable message. A five-minute entry TTL is the other loss the plan cannot
/// prevent: a cell that takes longer than the TTL to finish leaves the next
/// turn nothing to read, whatever the boundary layout. What the plan can do is
/// put an anchor at the tail, where the next turn's extension is closest.
///
/// # Why the transcript is not counted in tokens
///
/// [`api_positions`] counts cache positions, not tokens. It is the number the
/// lookback actually uses, derived from the message model and the API's two run
/// rules, and it is not a provider tokenizer's estimate. A guessed token count
/// here would be a second, unmeasured answer to a question the budget already
/// answers.
pub fn cache_plan(
    messages: &[Message],
    transcript: std::ops::Range<usize>,
) -> Vec<CacheBreakpoint> {
    debug_assert!(transcript.end <= messages.len());
    debug_assert!(transcript.start <= transcript.end);

    // Message 0 is the stable message when the request has one; a range that
    // starts after it is the contract this function documents. It has to be
    // placeable too: a boundary on an empty text block is a 400, and the
    // system section normally carries the format line, so this only bites a
    // caller that built its own empty system message.
    let stable = transcript.start > 0
        && messages.first().is_some_and(|message| {
            message.role == Role::System && cache_breakpoint_placeable(message)
        });
    let room = MAX_CACHE_BREAKPOINTS.saturating_sub(usize::from(stable));
    let prefix = position_prefix(messages);

    let mut anchors: Vec<usize> = Vec::new();
    if room > 0 {
        // The rolling boundary goes on the last message the provider can mark.
        // An empty assistant turn emits no block, and an empty user text emits
        // one empty block; the adapter refuses a boundary on either instead of
        // sending it, so it is skipped rather than placed and fixed up later.
        let tail = (transcript.start..transcript.end)
            .rev()
            .find(|index| cache_breakpoint_placeable(&messages[*index]));
        if let Some(tail) = tail {
            anchors.push(tail);
            while anchors.len() < room {
                let Some(&cursor) = anchors.last() else {
                    break;
                };
                // The earliest placeable message that is still within reach,
                // and at least one position behind the anchor after it. A
                // message inside the same run is zero positions behind and
                // would spend a boundary without extending the reach.
                let mut best: Option<usize> = None;
                let mut candidate = cursor;
                while candidate > transcript.start {
                    candidate -= 1;
                    let distance = prefix[cursor] - prefix[candidate];
                    if distance > CACHE_REACH {
                        break;
                    }
                    if distance == 0 || !cache_breakpoint_placeable(&messages[candidate]) {
                        continue;
                    }
                    best = Some(candidate);
                }
                let Some(next) = best else {
                    break;
                };
                anchors.push(next);
            }
            anchors.reverse();
        }
    }

    let mut plan = Vec::with_capacity(anchors.len() + usize::from(stable));
    if stable {
        plan.push(CacheBreakpoint::after(0));
    }
    plan.extend(anchors.into_iter().map(CacheBreakpoint::after));
    plan
}

/// How many cache positions one message takes on the messages API.
///
/// Positions are content blocks, with the two run rules the lookback applies:
/// a consecutive run of `tool_use` blocks is one position, and a consecutive
/// run of `tool_result` blocks is one position. [`position_prefix`] applies the
/// cross-message half of the run rule; this is the per-message count, and it is
/// zero for a message that emits no block at all. An empty *text* block still
/// takes a position - it is a block on the wire - but it cannot carry a
/// boundary; that is [`cache_breakpoint_placeable`]'s question, not this one.
fn api_positions(message: &Message) -> usize {
    match message.role {
        // The system message is one text block, even when its text is empty.
        Role::System => 1,
        Role::User => match &message.content {
            Content::Text(_) => 1,
            Content::Parts(parts) => parts.len(),
        },
        Role::Assistant => {
            let text = usize::from(!message.content.text().is_empty());
            let calls = usize::from(!message.tool_calls.is_empty());
            text + calls
        }
        // A tool result is one block; a run of result messages collapses in
        // `position_prefix`. A result with no call id answers nothing and emits
        // no block, so it takes no position.
        Role::Tool => usize::from(message.tool_call_id.is_some()),
    }
}

/// The cumulative position count through each message.
///
/// The messages API counts a consecutive run of `tool_result` blocks as one
/// position, and the wire merges a run of tool result messages into one user
/// message, so the run is collapsed across messages here. A message that emits
/// nothing takes no position and does not break a run: the wire skips it, which
/// leaves the blocks around it adjacent.
fn position_prefix(messages: &[Message]) -> Vec<usize> {
    let mut prefix = Vec::with_capacity(messages.len());
    let mut total = 0usize;
    let mut in_tool_run = false;
    for message in messages {
        let count = api_positions(message);
        if count == 0 {
            // No block, no position, and no break in the run next to it.
        } else if message.role == Role::Tool {
            if !in_tool_run {
                total += 1;
            }
            in_tool_run = true;
        } else {
            total += count;
            in_tool_run = false;
        }
        prefix.push(total);
    }
    prefix
}

/// A section that contributed nothing, for the case the allocation loop cannot
/// reach: every section is either required or optional, so every slot is filled.
const fn empty() -> Fitted {
    Fitted {
        placed: Placed::Lines(Vec::new()),
        used: Tokens::ZERO,
        outcome: Outcome::Empty,
        applied: None,
    }
}

/// SHA-256 of the content a fitted section contributes, as lowercase hex.
///
/// A section that contributed nothing has no digest: an empty string is not a
/// hash of empty content, and a reader can tell the two apart at a glance.
fn digest_of(placed: &Placed) -> String {
    let text = match placed {
        Placed::Lines(lines) => lines.join("\n"),
        Placed::Messages(messages) => join_messages(messages),
    };
    if text.is_empty() {
        return String::new();
    }
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// One report per module prompt, whether or not it reached the request.
///
/// The candidate text and its cost are reported even for a prompt that was
/// dropped, so an operator can see what was left out and what it would have
/// cost. Drop fitting keeps a prefix of the module blocks and withholds the
/// rest, so the outcome's kept count decides inclusion in rendered order.
fn module_reports<M: Meter>(input: &Input, outcome: Outcome, meter: &M) -> Vec<ModuleReport> {
    let kept = match outcome {
        Outcome::Fitted => usize::MAX,
        Outcome::Cut { kept, .. } | Outcome::Summarized { kept, .. } => kept,
        Outcome::Dropped(_) | Outcome::Empty => 0,
    };
    input
        .module_prompts
        .iter()
        .filter_map(|prompt| {
            let text = normalise(prompt.text()).join("\n");
            if text.is_empty() {
                return None;
            }
            Some((prompt, text))
        })
        .enumerate()
        .map(|(index, (prompt, text))| ModuleReport {
            namespace: prompt.namespace().to_owned(),
            tokens: meter.text(&text),
            digest: digest_text(&text),
            included: index < kept,
        })
        .collect()
}

/// SHA-256 of one text, as lowercase hex.
fn digest_text(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Messages as one text, separated by a newline only where one is needed.
///
/// [`Compiled::text`] doubles as the meter's view of the request: the report
/// charges each message's lines, so the join must not introduce a separator
/// line the report never charged for. A message that already ends in a newline
/// therefore takes no extra separator, and an empty message contributes
/// neither a line nor a charge.
fn join_messages(messages: &[Message]) -> String {
    let mut out = String::new();
    for message in messages {
        let text = message_text(message);
        if !out.is_empty() && !out.ends_with('\n') && !text.is_empty() {
            out.push('\n');
        }
        out.push_str(&text);
    }
    out
}

/// A request, compiled.
///
/// The bytes are fixed the moment this value exists: nothing here consults the
/// clock, the environment or a random source, so two compiles of one state are
/// equal and [`Compiled::text`] is a stable digest of what the model was sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compiled {
    messages: Vec<Message>,
    breakpoints: Vec<CacheBreakpoint>,
    report: CompileReport,
    outline: Vec<ContextBlock>,
}

impl Compiled {
    /// The request's messages, in order.
    #[must_use]
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// The messages, taken.
    #[must_use]
    pub fn into_messages(self) -> Vec<Message> {
        self.messages
    }

    /// Where the cache boundaries are.
    #[must_use]
    pub fn cache_breakpoints(&self) -> &[CacheBreakpoint] {
        &self.breakpoints
    }

    /// What the compile did, section by section.
    #[must_use]
    pub const fn report(&self) -> &CompileReport {
        &self.report
    }

    /// The labelled blocks of the compiled request, in jump-list order.
    #[must_use]
    pub fn outline(&self) -> &[ContextBlock] {
        &self.outline
    }

    /// The whole request as one string: every message, in order, each on its
    /// own line.
    ///
    /// This is what the model reads, modulo the protocol's framing, and it is
    /// what a replay records. It is also what makes the budget checkable: for a
    /// text-only request, the meter's count of this string is exactly
    /// [`CompileReport::used`]. The join is done by `join_messages` rather
    /// than by `str::join`, because a message that already ends in a newline
    /// must not be given a second separator that the report never charged for.
    #[must_use]
    pub fn text(&self) -> String {
        join_messages(&self.messages)
    }

    /// The stable prefix: every message up to and including the *first*
    /// boundary.
    ///
    /// This is the part that never moves across turns - the stable sections,
    /// which change only when the operator changes something - and it is what
    /// [`crate::replen_context::Compactor`] compares across a repair. The transcript boundary
    /// that follows it moves with the conversation by design, so the longest
    /// cached prefix is [`Self::cached_prefix`].
    ///
    /// Empty when the plan has no boundary at all. A compile does not produce
    /// that: the system section always carries the format line, so message 0 is
    /// placeable and the stable boundary is always placed. An empty prefix here
    /// would be a compiler bug, not an empty request. A caller that compares
    /// this across turns is checking the property prompt caching rests on: the
    /// same state must produce the same prefix, byte for byte.
    #[must_use]
    pub fn prefix(&self) -> String {
        let Some(first) = self.breakpoints.first().map(|boundary| boundary.message) else {
            // Defensive: the system section always carries the format line, so
            // a compiled request always has a boundary. An empty prefix here
            // would be a compiler bug, not an empty request.
            return String::new();
        };
        self.through(first)
    }

    /// The longest cached prefix: every message up to and including the *last*
    /// boundary.
    ///
    /// It grows by appending as the conversation does, so it is not the prefix
    /// to compare across turns; it is the region the most recent request wrote.
    #[must_use]
    pub fn cached_prefix(&self) -> String {
        let Some(last) = self.breakpoints.last().map(|boundary| boundary.message) else {
            return String::new();
        };
        self.through(last)
    }

    /// Every message through `index`, joined the way [`Self::text`] joins them.
    fn through(&self, index: usize) -> String {
        let end = (index + 1).min(self.messages.len());
        join_messages(&self.messages[..end])
    }

    /// The request a provider would be asked to complete.
    ///
    /// The messages and the cache plan come from the compile; the tools are the
    /// caller's to add, because the tool *list* is the provider's contract and
    /// the tool *docs* in the prompt are the model's, and only the caller holds
    /// both. A caller that hands the same tools to both is the intended use.
    pub fn request(&self, model: impl Into<String>) -> CompletionRequest {
        let mut request = CompletionRequest::new(model);
        request.messages.clone_from(&self.messages);
        request.cache_breakpoints.clone_from(&self.breakpoints);
        request
    }

    /// The same request, moving the compiled messages instead of copying them.
    ///
    /// The loop owns the compiled value only long enough to send it, so a
    /// second deep copy of every history message on every model call is pure
    /// overhead. The caller that still needs the compiled value uses
    /// [`Self::request`] instead.
    #[must_use]
    pub fn into_request(self, model: impl Into<String>) -> CompletionRequest {
        let mut request = CompletionRequest::new(model);
        request.messages = self.messages;
        request.cache_breakpoints = self.breakpoints;
        request
    }
}

/// Label and kind for one section in the client's context outline.
const fn section_label(kind: SectionKind) -> (&'static str, &'static str) {
    match kind {
        SectionKind::System => ("System instructions", "system"),
        SectionKind::Tools => ("Tool context", "tools"),
        SectionKind::Repl => ("REPL-Tools", "repl-tools"),
        SectionKind::Skills => ("Skills", "skills"),
        SectionKind::Plan => ("Plan", "plan"),
        SectionKind::Retrieval => ("Retrieval", "retrieval"),
        SectionKind::Activated => ("Activated skills", "activated"),
        SectionKind::Context => ("Context parts", "context"),
        SectionKind::Artifacts => ("Artifacts", "artifacts"),
        SectionKind::History => ("Conversation", "user"),
        SectionKind::ToolResults => ("Tool results", "tool"),
    }
}

/// Push the outline entries for one section (or its data blocks).
fn push_outline_blocks(
    outline: &mut Vec<ContextBlock>,
    id_prefix: String,
    kind: SectionKind,
    role: &str,
    message: usize,
    start_line: usize,
    text: &str,
) {
    let (base_label, kind_word) = section_label(kind);
    let lines: Vec<&str> = text.lines().collect();
    if matches!(
        kind,
        SectionKind::Context
            | SectionKind::Retrieval
            | SectionKind::Activated
            | SectionKind::Artifacts
    ) {
        let mut starts: Vec<(usize, String)> = Vec::new();
        for (line_index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_end();
            if let Some(rest) = trimmed.strip_prefix("  [")
                && let Some(label) = rest.strip_suffix(']')
                && !label.is_empty()
            {
                starts.push((line_index, label.to_owned()));
            }
        }
        if !starts.is_empty() {
            for (position, (start, label)) in starts.iter().enumerate() {
                let end = starts.get(position + 1).map_or_else(
                    || lines.len().saturating_sub(1),
                    |(next, _)| next.saturating_sub(1),
                );
                let slice = &lines[*start..=end.min(lines.len().saturating_sub(1))];
                let body = slice.join("\n");
                let preview = preview_of(&slice.get(1..).unwrap_or(&[]).join("\n"));
                outline.push(ContextBlock {
                    id: format!("{id_prefix}:block-{position}"),
                    label: format!("{base_label} \u{00b7} {label}"),
                    kind: kind_word.to_owned(),
                    role: role.to_owned(),
                    message,
                    start_line: start_line + *start,
                    end_line: start_line + end,
                    chars: body.chars().count(),
                    preview,
                });
            }
            return;
        }
    }
    outline.push(ContextBlock {
        id: id_prefix,
        label: base_label.to_owned(),
        kind: kind_word.to_owned(),
        role: role.to_owned(),
        message,
        start_line,
        end_line: start_line + lines.len().saturating_sub(1),
        chars: text.chars().count(),
        preview: preview_of(text),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_context::limits::{OverflowPolicy, SectionLimit};
    use crate::replen_context::section::{ContextPart, DataBlock, SkillEntry};

    #[test]
    fn an_empty_input_compiles_to_the_format_line_only() -> Result<(), ContextError> {
        let compiler = Compiler::new(Limits::default())?;
        let request = compiler.compile(&Input::new())?;
        assert_eq!(request.text(), "replen-context/2");
        assert_eq!(request.report().used, ByteMeter.text("replen-context/2"));
        Ok(())
    }

    #[test]
    fn a_data_section_is_a_user_message_behind_a_fence() -> Result<(), ContextError> {
        let compiler = Compiler::new(Limits::default())?;
        let input = Input::new()
            .with_system("instructions")
            .with_retrieval(vec![DataBlock::new("path/a.rs", "fn a() {}")]);
        let request = compiler.compile(&input)?;
        assert_eq!(request.messages().len(), 2);
        assert_eq!(request.cache_breakpoints().len(), 1);
        assert_eq!(request.cache_breakpoints()[0].message, 0);
        assert!(request.text().contains("<<<DATA"));
        assert!(request.text().contains("DATA>>>"));
        Ok(())
    }

    #[test]
    fn into_request_moves_the_same_request_as_request() -> Result<(), ContextError> {
        let compiler = Compiler::new(Limits::default())?;
        let input = Input::new()
            .with_system("instructions")
            .with_history(vec![Message::user("first"), Message::user("second")]);
        let compiled_value = compiler.compile(&input)?;
        let borrowed = compiled_value.request("fixture-model");
        let consumed = compiled_value.into_request("fixture-model");
        assert_eq!(consumed.model, borrowed.model);
        assert_eq!(consumed.messages, borrowed.messages);
        assert_eq!(consumed.cache_breakpoints, borrowed.cache_breakpoints);
        Ok(())
    }

    #[test]
    fn compiled_outline_labels_blocks_and_line_spans() -> Result<(), ContextError> {
        let compiler = Compiler::new(Limits::default())?;
        let input = Input::new()
            .with_system("You implement changes.")
            .with_plan("1. inspect\n2. patch")
            .with_history(vec![Message::user("first line\nsecond line")])
            .with_context(vec![ContextPart::new(
                "pinned",
                "remember this",
                crate::replen_context::ContextRetention::Keep,
            )]);
        let result = compiler.compile(&input)?;
        let outline = result.outline();
        let labels: Vec<&str> = outline.iter().map(|block| block.label.as_str()).collect();
        for expected in [
            "System instructions",
            "Plan",
            "User context",
            "Context parts \u{00b7} pinned",
        ] {
            assert!(labels.contains(&expected), "missing {expected}: {labels:?}");
        }
        for block in outline {
            assert!(block.message < result.messages().len());
            assert!(block.end_line >= block.start_line);
            assert!(block.chars > 0);
            assert_ne!(block.preview.as_str(), "");
        }
        Ok(())
    }

    #[test]
    fn a_zero_share_section_is_dropped_and_named() -> Result<(), ContextError> {
        let limits = Limits::default().with_section(
            SectionKind::Skills,
            SectionLimit::new(0, OverflowPolicy::Truncate),
        );
        let compiler = Compiler::new(limits)?;
        let input = Input::new().with_skills(vec![SkillEntry::new("a", "test", "b")]);
        let request = compiler.compile(&input)?;
        let report = request.report().section(SectionKind::Skills);
        assert_eq!(report.outcome, Outcome::Dropped(DropReason::NoShare));
        assert_eq!(report.used, Tokens::ZERO);
        Ok(())
    }
}
