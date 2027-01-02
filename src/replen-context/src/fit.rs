//! Placing a section into an allowance, under one of three policies.
//!
//! # Head and tail are owed; blocks compete
//!
//! A section is a header, a run of blocks, and sometimes a tail. The header and
//! the tail are not content and are not optional: a data section that lost its
//! closing fence would leave the model reading the payload as instructions,
//! which is the one failure the fence exists to prevent. So the fitter places
//! the head and the tail first, and fits blocks into what the allowance has
//! left. A section that cannot afford its own header is dropped whole rather
//! than emitted as a header with nothing under it.
//!
//! # Whole blocks or cut lines
//!
//! [`OverflowPolicy::Drop`] places a block only when the block fits entirely,
//! because the sections that use it carry things that are meaningless in part:
//! a file slice that ends mid-function is not a smaller slice, it is a wrong
//! one. [`OverflowPolicy::Truncate`] places lines until the allowance runs out,
//! which is right for a ranked retrieval list and for a transcript, where the
//! order carries the meaning and the tail is the least valuable part.
//! [`OverflowPolicy::Summarize`] reduces every block to its first line first,
//! so provenance survives a budget too small for the bodies.
//!
//! # A message is never cut inside
//!
//! The transcript and the tool results arrive as [`Message`] values, and they
//! are dropped whole from the oldest end. Cutting a message's text would change
//! what the model or the tool said, and a transcript the harness has edited is
//! worse than a shorter one. Summarising them is not possible for the same
//! reason, so `summarize` over a message section applies `drop` and the report
//! says so.

use crate::replen_provider::Message;

use crate::replen_context::limits::{OverflowPolicy, SectionKind};
use crate::replen_context::report::{DropReason, Outcome};
use crate::replen_context::section::{
    Body, ContextPart, DataBlock, Lines, message_cost, message_text,
};
use crate::replen_context::tokens::{Meter, Tokens};

/// What a section contributed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placed {
    /// Lines for a rendered section.
    Lines(Vec<String>),
    /// Messages passed through.
    Messages(Vec<Message>),
}

// Only the tests read a placed body back out; the compiler destructures
// [`Fitted::placed`] directly so a section's content is moved, never copied.
#[cfg(test)]
impl Placed {
    /// The lines, when this is a rendered section.
    pub(crate) fn lines(&self) -> Option<&[String]> {
        match self {
            Self::Lines(lines) => Some(lines),
            Self::Messages(_) => None,
        }
    }

    /// The messages, when this is a passed-through section.
    pub(crate) fn messages(&self) -> Option<&[Message]> {
        match self {
            Self::Lines(_) => None,
            Self::Messages(messages) => Some(messages),
        }
    }
}

/// One section, placed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fitted {
    /// What it contributed.
    pub(crate) placed: Placed,
    /// What that cost.
    pub(crate) used: Tokens,
    /// What became of it.
    pub(crate) outcome: Outcome,
    /// The policy that ran, when it lost anything.
    pub(crate) applied: Option<OverflowPolicy>,
}

impl Fitted {
    /// A section that contributed nothing, for the given reason.
    pub(crate) const fn dropped(reason: DropReason, applied: OverflowPolicy) -> Self {
        Self {
            placed: Placed::Lines(Vec::new()),
            used: Tokens::ZERO,
            outcome: Outcome::Dropped(reason),
            applied: Some(applied),
        }
    }
}

/// Place `body` into `allowance` under `policy`.
pub fn fit<M: Meter>(meter: &M, body: &Body, allowance: Tokens, policy: OverflowPolicy) -> Fitted {
    match body {
        Body::Lines(lines) => fit_lines(meter, lines, allowance, policy),
        Body::Messages(messages) => fit_messages(meter, messages, allowance, policy),
    }
}

/// What a body costs when it is whole.
pub fn need<M: Meter>(meter: &M, body: &Body) -> Tokens {
    match body {
        Body::Lines(lines) => lines.need(meter),
        Body::Messages(messages) => messages_need(meter, messages),
    }
}

/// What a run of messages costs when it is whole.
///
/// The compiler prices a required transcript from the input directly, so it can
/// reserve the pool without first copying every message into a [`Body`].
pub fn messages_need<M: Meter>(meter: &M, messages: &[Message]) -> Tokens {
    messages
        .iter()
        .map(|message| message_cost(meter, message))
        .sum()
}

fn fit_lines<M: Meter>(
    meter: &M,
    lines: &Lines,
    allowance: Tokens,
    policy: OverflowPolicy,
) -> Fitted {
    if lines.is_empty() {
        return Fitted {
            placed: Placed::Lines(Vec::new()),
            used: Tokens::ZERO,
            outcome: Outcome::Empty,
            applied: None,
        };
    }

    let whole = lines.need(meter);
    if whole <= allowance {
        return Fitted {
            placed: Placed::Lines(lines.all_lines()),
            used: whole,
            outcome: Outcome::Fitted,
            applied: None,
        };
    }

    // The header and the closing fence are owed before any block is placed.
    let reserved = lines.reserved(meter);
    if reserved > allowance {
        return Fitted::dropped(DropReason::NoRoom, policy);
    }

    match policy {
        OverflowPolicy::Truncate => truncate_lines(meter, lines, allowance, reserved),
        OverflowPolicy::Drop => drop_blocks(meter, lines, allowance, reserved),
        OverflowPolicy::Summarize => summarize_blocks(meter, lines, allowance, reserved),
    }
}

/// Keep the head, then as many lines as fit, then the tail.
fn truncate_lines<M: Meter>(
    meter: &M,
    lines: &Lines,
    allowance: Tokens,
    reserved: Tokens,
) -> Fitted {
    let mut placed = lines.head.clone();
    let mut used = reserved;
    let mut kept = 0usize;
    let mut cut = None;

    'blocks: for (index, block) in lines.blocks.iter().enumerate() {
        for (line_index, line) in block.iter().enumerate() {
            let cost = meter.line(line);
            if used + cost > allowance {
                cut = Some((index, line_index));
                break 'blocks;
            }
            placed.push(line.clone());
            used = used + cost;
        }
        kept += 1;
    }

    let Some((index, line_index)) = cut else {
        // Unreachable: the section did not fit whole, so some line was refused.
        // Dropping is the safe answer if that ever stops being true.
        return Fitted::dropped(DropReason::NoRoom, OverflowPolicy::Truncate);
    };

    if line_index > 0 {
        // The block contributed a prefix of itself, so it counts as kept.
        kept += 1;
    }
    let withheld = lines.blocks[index].len() - line_index
        + lines.blocks[index + 1..]
            .iter()
            .map(Vec::len)
            .sum::<usize>();

    if kept == 0 {
        return Fitted::dropped(DropReason::NoRoom, OverflowPolicy::Truncate);
    }

    placed.extend(lines.tail.iter().cloned());
    Fitted {
        placed: Placed::Lines(placed),
        used,
        outcome: Outcome::Cut {
            kept,
            dropped: lines.blocks.len() - kept,
            lines_withheld: withheld,
        },
        applied: Some(OverflowPolicy::Truncate),
    }
}

/// Keep the head, then as many whole blocks as fit, then the tail.
fn drop_blocks<M: Meter>(meter: &M, lines: &Lines, allowance: Tokens, reserved: Tokens) -> Fitted {
    let mut placed = lines.head.clone();
    let mut used = reserved;
    let mut kept = 0usize;

    for block in &lines.blocks {
        let cost: Tokens = block.iter().map(|line| meter.line(line)).sum();
        if used + cost > allowance {
            break;
        }
        placed.extend(block.iter().cloned());
        used = used + cost;
        kept += 1;
    }

    if kept == 0 {
        return Fitted::dropped(DropReason::NoRoom, OverflowPolicy::Drop);
    }

    let withheld = lines.blocks[kept..].iter().map(Vec::len).sum();
    placed.extend(lines.tail.iter().cloned());
    Fitted {
        placed: Placed::Lines(placed),
        used,
        outcome: Outcome::Cut {
            kept,
            dropped: lines.blocks.len() - kept,
            lines_withheld: withheld,
        },
        applied: Some(OverflowPolicy::Drop),
    }
}

/// The visible marker a context section carries when any part was omitted.
fn omission_marker(dropped: usize) -> Vec<String> {
    let phrase = if dropped == 1 {
        String::from("1 context part was omitted to fit the budget.")
    } else {
        format!("{dropped} context parts were omitted to fit the budget.")
    };
    DataBlock::new("context omitted", phrase).lines()
}

/// What a context selection costs: reserved lines, kept blocks and the marker.
fn context_cost<M: Meter>(
    meter: &M,
    reserved: Tokens,
    costs: &[Tokens],
    kept: &[bool],
    dropped: usize,
) -> Tokens {
    let mut used = reserved;
    for (index, cost) in costs.iter().enumerate() {
        if kept[index] {
            used = used + *cost;
        }
    }
    if dropped > 0 {
        for line in omission_marker(dropped) {
            used = used + meter.line(&line);
        }
    }
    used
}

/// Place context parts into `allowance` whole, evicting oldest unpinned first.
///
/// Context parts are whole entries: cutting one in half would hand the model a
/// wrong value. Under budget pressure the oldest unpinned parts go first, then
/// the oldest pinned parts if they alone do not fit. Any omission adds a
/// visible marker block so the model knows its context is incomplete.
pub fn fit_context<M: Meter>(meter: &M, parts: &[ContextPart], allowance: Tokens) -> Fitted {
    if parts.is_empty() {
        return Fitted {
            placed: Placed::Lines(Vec::new()),
            used: Tokens::ZERO,
            outcome: Outcome::Empty,
            applied: None,
        };
    }

    let blocks: Vec<Vec<String>> = parts.iter().map(|part| part.block().lines()).collect();
    let lines = Lines::fenced(SectionKind::Context, blocks);
    let reserved: Tokens = lines
        .head
        .iter()
        .chain(lines.tail.iter())
        .map(|line| meter.line(line))
        .sum();
    if reserved > allowance {
        return Fitted::dropped(DropReason::NoRoom, OverflowPolicy::Drop);
    }

    let costs: Vec<Tokens> = lines
        .blocks
        .iter()
        .map(|block| block.iter().map(|line| meter.line(line)).sum())
        .collect();
    let whole = context_cost(meter, reserved, &costs, &vec![true; parts.len()], 0);
    if whole <= allowance {
        return Fitted {
            placed: Placed::Lines(lines.all_lines()),
            used: whole,
            outcome: Outcome::Fitted,
            applied: None,
        };
    }

    let mut kept = vec![true; parts.len()];
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&index| (parts[index].keep(), index));

    let mut dropped = 0usize;
    while context_cost(meter, reserved, &costs, &kept, dropped) > allowance {
        let Some(&index) = order.iter().find(|&&index| kept[index]) else {
            break;
        };
        kept[index] = false;
        dropped += 1;
    }
    let used = context_cost(meter, reserved, &costs, &kept, dropped);
    if used > allowance {
        return Fitted::dropped(DropReason::NoRoom, OverflowPolicy::Drop);
    }

    let mut placed = lines.head.clone();
    let mut kept_count = 0usize;
    let mut lines_withheld = 0usize;
    for (index, block) in lines.blocks.iter().enumerate() {
        if kept[index] {
            placed.extend(block.iter().cloned());
            kept_count += 1;
        } else {
            lines_withheld += block.len();
        }
    }
    if dropped > 0 {
        placed.extend(omission_marker(dropped));
    }
    placed.extend(lines.tail.iter().cloned());

    Fitted {
        placed: Placed::Lines(placed),
        used,
        outcome: if dropped == 0 {
            Outcome::Fitted
        } else {
            Outcome::Cut {
                kept: kept_count,
                dropped,
                lines_withheld,
            }
        },
        applied: if dropped == 0 {
            None
        } else {
            Some(OverflowPolicy::Drop)
        },
    }
}

/// Keep whole blocks while they fit, then the first line of the rest.
///
/// Summarising the *tail* rather than the whole section is the difference
/// between a budget that is spent and a budget that is wasted. Reducing every
/// block to its label costs almost nothing, so the section would fit with most
/// of its allowance unused - and the model would get two hundred labels instead
/// of the thirty bodies it could have read. So full blocks go in first and only
/// what does not fit is reduced: details for what fits, an index for what does
/// not.
fn summarize_blocks<M: Meter>(
    meter: &M,
    lines: &Lines,
    allowance: Tokens,
    reserved: Tokens,
) -> Fitted {
    let mut placed = lines.head.clone();
    let mut used = reserved;
    let mut whole = 0usize;

    while let Some(block) = lines.blocks.get(whole) {
        let cost: Tokens = block.iter().map(|line| meter.line(line)).sum();
        if used + cost > allowance {
            break;
        }
        placed.extend(block.iter().cloned());
        used = used + cost;
        whole += 1;
    }

    let mut summarized = 0usize;
    let mut index = whole;
    while let Some(block) = lines.blocks.get(index) {
        let Some(first) = block.first() else {
            index += 1;
            continue;
        };
        let cost = meter.line(first);
        if used + cost > allowance {
            break;
        }
        placed.push(first.clone());
        used = used + cost;
        summarized += 1;
        index += 1;
    }

    if whole == 0 && summarized == 0 {
        return Fitted::dropped(DropReason::NoRoom, OverflowPolicy::Summarize);
    }

    placed.extend(lines.tail.iter().cloned());
    let outcome = if summarized == 0 {
        // Nothing needed reducing: the section lost whole blocks instead, and
        // the report says so rather than claiming a summary that did not happen.
        Outcome::Cut {
            kept: whole,
            dropped: lines.blocks.len() - whole,
            lines_withheld: lines.blocks[whole..].iter().map(Vec::len).sum(),
        }
    } else {
        Outcome::Summarized {
            blocks: summarized,
            kept: whole + summarized,
            dropped: lines.blocks.len() - whole - summarized,
        }
    };
    Fitted {
        placed: Placed::Lines(placed),
        used,
        outcome,
        applied: Some(OverflowPolicy::Summarize),
    }
}

/// Place a run of messages into `allowance`.
///
/// A message is never cut inside: the oldest are dropped whole, and only the
/// kept run is copied, which is the one copy a compile makes of a transcript.
pub fn fit_messages<M: Meter>(
    meter: &M,
    messages: &[Message],
    allowance: Tokens,
    policy: OverflowPolicy,
) -> Fitted {
    if messages.is_empty() {
        return Fitted {
            placed: Placed::Messages(Vec::new()),
            used: Tokens::ZERO,
            outcome: Outcome::Empty,
            applied: None,
        };
    }

    let costs: Vec<Tokens> = messages
        .iter()
        .map(|message| message_cost(meter, message))
        .collect();
    let whole: Tokens = costs.iter().copied().sum();
    if whole <= allowance {
        return Fitted {
            placed: Placed::Messages(messages.to_vec()),
            used: whole,
            outcome: Outcome::Fitted,
            applied: None,
        };
    }

    // The newest messages are the ones a turn is about, so the oldest go first.
    let mut used = Tokens::ZERO;
    let mut keep_from = messages.len();
    for index in (0..messages.len()).rev() {
        if used + costs[index] > allowance {
            break;
        }
        used = used + costs[index];
        keep_from = index;
    }

    // A message cannot be summarised without changing what was said, so the
    // only honest policy over messages is to drop whole ones.
    let applied = match policy {
        OverflowPolicy::Summarize => OverflowPolicy::Drop,
        other => other,
    };

    if keep_from == messages.len() {
        return Fitted::dropped(DropReason::NoRoom, applied);
    }

    // A dropped message contributes the lines it would have carried, so
    // `lines_withheld` means the same thing in every section.
    let lines_withheld = messages[..keep_from]
        .iter()
        .map(|message| message_text(message).lines().count())
        .sum();

    Fitted {
        placed: Placed::Messages(messages[keep_from..].to_vec()),
        used,
        outcome: Outcome::Cut {
            kept: messages.len() - keep_from,
            dropped: keep_from,
            lines_withheld,
        },
        applied: Some(applied),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_context::section::{DataBlock, Lines};
    use crate::replen_context::tokens::ByteMeter;

    fn data_lines(count: usize, body: &str) -> Lines {
        Lines {
            head: vec!["head".to_owned()],
            blocks: (0..count)
                .map(|index| DataBlock::new(format!("block {index}"), body).lines())
                .collect(),
            tail: vec!["tail".to_owned()],
        }
    }

    #[test]
    fn a_whole_section_fits_without_a_policy() {
        let lines = data_lines(2, "one line");
        let whole = lines.need(&ByteMeter);
        let fitted = fit(
            &ByteMeter,
            &Body::Lines(lines),
            whole,
            OverflowPolicy::Truncate,
        );
        assert_eq!(fitted.outcome, Outcome::Fitted);
        assert_eq!(fitted.applied, None);
        assert_eq!(fitted.used, whole);
    }

    #[test]
    fn a_truncated_section_keeps_its_fence() {
        let lines = data_lines(8, "one line");
        let fitted = fit(
            &ByteMeter,
            &Body::Lines(lines),
            Tokens::new(12),
            OverflowPolicy::Truncate,
        );
        let placed = fitted.placed.lines().unwrap_or(&[]);
        assert_eq!(placed.first().map(String::as_str), Some("head"));
        assert_eq!(placed.last().map(String::as_str), Some("tail"));
        assert!(matches!(fitted.outcome, Outcome::Cut { .. }));
    }

    #[test]
    fn a_dropped_section_keeps_whole_blocks() {
        let lines = data_lines(8, "one line");
        let fitted = fit(
            &ByteMeter,
            &Body::Lines(lines),
            Tokens::new(12),
            OverflowPolicy::Drop,
        );
        // Every block is three lines here (label plus a two-line body is not,
        // but the block is `label` plus one body line), so the allowance holds
        // a whole number of them and no half block.
        let placed = fitted.placed.lines().unwrap_or(&[]);
        assert!(placed.contains(&"tail".to_owned()));
        assert!(matches!(fitted.outcome, Outcome::Cut { .. }));
    }

    #[test]
    fn a_section_with_no_room_for_its_header_is_dropped() {
        let lines = data_lines(4, "one line");
        let fitted = fit(
            &ByteMeter,
            &Body::Lines(lines),
            Tokens::new(1),
            OverflowPolicy::Truncate,
        );
        assert_eq!(fitted.outcome, Outcome::Dropped(DropReason::NoRoom));
        assert_eq!(fitted.used, Tokens::ZERO);
    }

    #[test]
    fn summarising_keeps_the_first_line_of_the_blocks_that_do_not_fit() {
        let lines = data_lines(4, "a body line");
        let whole = lines.need(&ByteMeter);
        let fitted = fit(
            &ByteMeter,
            &Body::Lines(lines),
            whole.saturating_sub(Tokens::new(1)),
            OverflowPolicy::Summarize,
        );
        // One line short of whole: every block still fits whole but the last,
        // which is reduced. Nothing is dropped.
        match fitted.outcome {
            Outcome::Summarized {
                blocks,
                kept,
                dropped,
            } => {
                assert_eq!(blocks, 1);
                assert_eq!(kept, 4);
                assert_eq!(dropped, 0);
            }
            other => panic!("expected a summary, got {other}"),
        }
        let placed = fitted.placed.lines().unwrap_or(&[]);
        assert!(placed.iter().any(|line| line.contains("[block 0]")));
        // The first blocks kept their bodies and the last kept only its label.
        assert!(placed.iter().any(|line| line.contains("a body line")));
        assert_eq!(
            placed
                .iter()
                .filter(|line| line.contains("a body line"))
                .count(),
            3
        );
    }

    #[test]
    fn summarising_a_section_that_cannot_hold_one_block_summarises_it_all() {
        let lines = data_lines(4, "a body line");
        let fitted = fit(
            &ByteMeter,
            &Body::Lines(lines),
            Tokens::new(9),
            OverflowPolicy::Summarize,
        );
        // One head line, one tail line and one label: nothing whole fits, so
        // the section is an index.
        match fitted.outcome {
            Outcome::Summarized { blocks, kept, .. } => {
                assert_eq!(blocks, 1);
                assert_eq!(kept, 1);
            }
            other => panic!("expected a summary, got {other}"),
        }
    }

    #[test]
    fn messages_are_dropped_from_the_oldest_end() {
        let messages: Vec<Message> = (0..6)
            .map(|index| Message::user(format!("message number {index}")))
            .collect();
        let allowance = Tokens::new(20);
        let fitted = fit(
            &ByteMeter,
            &Body::Messages(messages.clone()),
            allowance,
            OverflowPolicy::Truncate,
        );
        let kept = fitted.placed.messages().unwrap_or(&[]);
        assert_ne!(kept, [] as [Message; 0]);
        // The newest message is always kept; the oldest is always the first to
        // go.
        assert_eq!(kept.last(), messages.last());
        assert!(kept.len() < messages.len());
        assert!(fitted.used <= allowance);
        match fitted.outcome {
            Outcome::Cut {
                kept: reported,
                dropped,
                lines_withheld,
            } => {
                assert_eq!(reported, kept.len());
                assert_eq!(reported + dropped, messages.len());
                // Every message here is one line, so the withheld lines are the
                // dropped messages.
                assert_eq!(lines_withheld, dropped);
            }
            other => panic!("expected a cut, got {other}"),
        }
    }

    #[test]
    fn summarising_a_message_section_reports_drop() {
        let messages: Vec<Message> = (0..6)
            .map(|index| Message::user(format!("message number {index}")))
            .collect();
        let fitted = fit(
            &ByteMeter,
            &Body::Messages(messages),
            Tokens::new(20),
            OverflowPolicy::Summarize,
        );
        assert_eq!(fitted.applied, Some(OverflowPolicy::Drop));
    }
}
