//! MCP use, and whether the answer was used downstream.
//!
//! A model's verdict on its own answer is a judgment, not a measurement, and
//! this module does not ask for one. It reports two facts that are observable
//! from the session's own log and a third that is a count, never a judgment:
//!
//! - **Use**: per server, how many `mcp.call` rows the session wrote, which
//!   tools it named, the bytes of the answers the log carries, and the elapsed
//!   time between each call's two rows.
//! - **Used downstream**: did an identifier the server returned appear in the
//!   session's **later** text - a later cell's code, a later answer digest, a
//!   later note the session wrote, or a later prompt? A research hit returns a
//!   DOI or an `arXiv` id; a knowledge hit returns a note path. The search is a
//!   string containment, so it is traceable to the events and reproducible.
//! - **Re-queried**: was the same server called again with the same or a
//!   near-identical query? A repeat is evidence that the first answer did not
//!   settle the question, and it needs no judgment either.
//!
//! A call that **failed** and a call that returned **nothing** are counted
//! apart from a call that returned something and was not used. The four
//! counts - calls, used downstream, re-queried, failed - answer different
//! questions, and this report never merges them.
//!
//! # What a citation that was used is not
//!
//! An identifier found later says the session carried it forward. It says
//! nothing about whether the source is correct, and this module has no field
//! for a source's truth. A used answer is not thereby a good answer.
//!
//! # Where the numbers come from
//!
//! Every fact is a projection over the events already written, in the same
//! log the command fold reads:
//!
//! | Field | Event it comes from |
//! |---|---|
//! | the server, the tool and the query | a `tool_call.started` row whose `tool` is `mcp.call`, in its `arguments` JSON |
//! | `returned_bytes` and the identifiers | that call's `tool_call.finished` row, in its `summary` |
//! | `elapsed` | the `ts` delta between the two rows |
//! | `failed` | `ok: false`, or an `error.recorded` whose `causation` names either row |
//! | `used_downstream` | an identifier from the answer found in a later event's text |
//! | `requeried` | a later call to the same server with a near-identical query |
//!
//! The `arguments` of an `mcp.call` row are the capability's own arguments -
//! `{"server": ..., "tool": ..., "arguments": {...}}` - because that is what
//! `ai.mcp.call(server, tool, arguments)` sends. A row whose arguments name no
//! server is counted as **unparsed** rather than assigned to a server it never
//! named.
//!
//! # What the log does not carry
//!
//! - **No producer writes an `mcp.call` row yet.** The `ai.mcp.call`
//!   capability records an audit line, not an event, and both run dispatchers
//!   still refuse every tool name but `repl`. The shape above is what a
//!   producer will write; a test that folds a recording is the proof the
//!   arithmetic is right, not a claim that this build's logs contain it.
//! - **The answer is the finished row's `summary`.** The server's whole reply
//!   is not in the event, so `returned_bytes` is the size of the answer the log
//!   holds, not the bytes on the wire. A summary that was truncated reports the
//!   truncated size, because that is the fact the log kept.
//! - **No event carries the model's prose.** There is no assistant-text row in
//!   the vocabulary, so an identifier that appeared only in the model's final
//!   message is not observable here and reads as unused. The later text this
//!   module searches is the text the events do carry: a prompt, a cell's code,
//!   a cell's answer digest, and the note a cell wrote through its arguments.
//!   The limitation is stated rather than papered over with a guess.
//! - **A node id is not searched.** `replen-graph` ids are row numbers, not
//!   identifiers a model repeats, so the knowledge identifier this module looks
//!   for is the note path - the stable, human-readable name a hit carries.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use crate::replen_core::RunId;
use crate::replen_events::{Event, Json, Payload, Seq};

use crate::replen_telemetry::projection::{CommandKind, Elapsed};

/// The identifier shapes a server's answer can carry.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum IdentifierKind {
    /// A DOI, without a scheme (`10.1145/2461912.2461949`).
    Doi,
    /// An `arXiv` id, without a version suffix (`2405.13364`).
    Arxiv,
    /// A vault-relative note path (`notes/design.md`).
    Path,
}

impl IdentifierKind {
    /// The one-line wire form.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::Doi => "doi",
            Self::Arxiv => "arxiv",
            Self::Path => "path",
        }
    }
}

impl fmt::Display for IdentifierKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_wire())
    }
}

/// One identifier a server's answer carried.
///
/// `value` is the bare form, without a `doi:`/`arxiv:` prefix and without an
/// `arXiv` version suffix, so a later mention in any of those spellings matches.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Identifier {
    /// Which shape this is.
    pub kind: IdentifierKind,
    /// The bare value the later text is searched for.
    pub value: String,
}

impl Identifier {
    /// The bare value, for a caller that only needs the string.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// One tool on one server, and how many times the session called it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolUse {
    /// The tool name, as the call named it.
    pub tool: String,
    /// How many calls named it.
    pub calls: u64,
}

/// What one MCP server did in a session.
///
/// The counts are deliberately separate. `calls` is use, `used_downstream` is
/// use that carried an identifier forward, `requeried` is a repeat that says the
/// first answer did not settle it, and `failed`/`empty` are answers that did not
/// arrive. Merging any two would be a number about nothing.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServerUse {
    /// The server name, as the call's arguments spelled it.
    pub server: String,
    /// How many `mcp.call` rows named this server.
    pub calls: u64,
    /// The tools called, in name order, each with its own count.
    pub tools: Vec<ToolUse>,
    /// The bytes of the answer digests the log carries, for calls that
    /// succeeded. A failed call's error message is not a returned answer.
    pub returned_bytes: u64,
    /// The summed elapsed time, or [`Elapsed::Unknown`] when a call did not
    /// pair or a pair ran backwards.
    pub elapsed: Elapsed,
    /// Calls whose answer carried at least one identifier that appears in the
    /// session's later text.
    pub used_downstream: u64,
    /// Calls whose answer carried at least one identifier that appears nowhere
    /// later. This is the "returned something and it was not used" count.
    pub unused: u64,
    /// Calls whose answer carried no identifier this module knows, so
    /// downstream use is not observable for them.
    pub no_identifier: u64,
    /// Calls followed later by a near-identical query to the same server.
    pub requeried: u64,
    /// Calls that errored: `ok: false`, or an `error.recorded` naming the call.
    pub failed: u64,
    /// Calls that succeeded and whose answer was empty.
    pub empty: u64,
    /// Calls with no `tool_call.finished` row, so the answer is unknown.
    pub unmeasured: u64,
}

/// The per-server MCP facts a recorded session implies.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct McpUseReport {
    servers: Vec<ServerUse>,
    unparsed: u64,
    orphans: u64,
}

impl McpUseReport {
    /// Fold a recorded log into its per-server MCP facts.
    ///
    /// The slice is read in order and nothing else is consulted. An empty slice
    /// projects to no servers and no defects.
    #[must_use]
    pub fn project(events: &[Event]) -> Self {
        let scan = scan(events);
        let mut builders: BTreeMap<String, Builder> = BTreeMap::new();
        let mut requeried = vec![false; scan.calls.len()];
        mark_requeries(&scan.calls, &mut requeried);

        for (index, call) in scan.calls.iter().enumerate() {
            let Some(server) = &call.server else {
                continue;
            };
            let builder = builders.entry(server.clone()).or_default();
            builder.calls = builder.calls.saturating_add(1);
            let tool = builder.tools.entry(call.tool.clone()).or_default();
            *tool = tool.saturating_add(1);
            if requeried[index] {
                builder.requeried = builder.requeried.saturating_add(1);
            }
            builder.absorb(events, call);
        }

        Self {
            servers: builders
                .into_iter()
                .map(|(server, builder)| builder.finish(server))
                .collect(),
            unparsed: scan.unparsed,
            orphans: scan.orphans,
        }
    }

    /// The servers, in name order.
    #[must_use]
    pub fn servers(&self) -> &[ServerUse] {
        &self.servers
    }

    /// One server's facts, when the session called it.
    #[must_use]
    pub fn server(&self, name: &str) -> Option<&ServerUse> {
        self.servers.iter().find(|server| server.server == name)
    }

    /// `mcp.call` rows whose arguments named no server.
    ///
    /// A row that cannot be placed is still a call the session made; it is
    /// reported here rather than assigned to a server it never named.
    #[must_use]
    pub const fn unparsed(&self) -> u64 {
        self.unparsed
    }

    /// `mcp.call` finished rows with no matching started row.
    ///
    /// A log defect, and one that makes a server's elapsed total unknown: the
    /// call's start is missing, so no delta can be taken.
    #[must_use]
    pub const fn orphans(&self) -> u64 {
        self.orphans
    }
}

/// Every identifier an answer carries, in the order it appears.
///
/// The three shapes are the ones a first-party MCP answer returns: a DOI, an
/// `arXiv` id and a vault-relative note path. A token that is none of them is
/// not an identifier, and a bare number that happens to have four digits and a
/// dot is only an `arXiv` id when it has the id's exact shape.
#[must_use]
pub fn identifiers_in(text: &str) -> Vec<Identifier> {
    let mut found = Vec::new();
    for raw in text.split(|character: char| {
        !(character.is_ascii_alphanumeric() || matches!(character, '.' | '/' | ':' | '-' | '_'))
    }) {
        let token = raw.trim_end_matches('.');
        if let Some(identifier) = classify(token).filter(|identifier| !found.contains(identifier)) {
            found.push(identifier);
        }
    }
    found
}

/// Classify one token, if it names an identifier this module searches for.
fn classify(token: &str) -> Option<Identifier> {
    let lower = token.to_ascii_lowercase();
    if let Some(rest) = strip(
        &lower,
        &[
            "https://doi.org/",
            "http://doi.org/",
            "https://dx.doi.org/",
            "doi:",
        ],
    ) {
        if is_doi(rest) {
            return Some(Identifier {
                kind: IdentifierKind::Doi,
                value: rest.to_owned(),
            });
        }
        return None;
    }
    if let Some(rest) = strip(
        &lower,
        &["https://arxiv.org/abs/", "http://arxiv.org/abs/", "arxiv:"],
    ) {
        let bare = strip_arxiv_version(rest);
        if is_arxiv_id(&bare) {
            return Some(Identifier {
                kind: IdentifierKind::Arxiv,
                value: bare,
            });
        }
        return None;
    }
    if is_doi(&lower) {
        return Some(Identifier {
            kind: IdentifierKind::Doi,
            value: lower,
        });
    }
    if is_arxiv_id(&lower) {
        return Some(Identifier {
            kind: IdentifierKind::Arxiv,
            value: strip_arxiv_version(&lower),
        });
    }
    if is_note_path(token) {
        return Some(Identifier {
            kind: IdentifierKind::Path,
            value: token.to_owned(),
        });
    }
    None
}

/// The remainder after the first matching prefix, when it is not empty.
fn strip<'a>(text: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix).filter(|rest| !rest.is_empty()))
}

/// Whether `value` has the DOI's `10.<4-9 digits>/<suffix>` shape.
fn is_doi(value: &str) -> bool {
    let Some((prefix, suffix)) = value.split_once('/') else {
        return false;
    };
    let Some(digits) = prefix.strip_prefix("10.") else {
        return false;
    };
    (4..=9).contains(&digits.len())
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && !suffix.is_empty()
}

/// Whether `value` looks like a new-style or legacy `arXiv` id.
///
/// This mirrors `crate::replen_research::work::is_arxiv_id`, which this crate cannot
/// depend on: a projection over the producers it measures is the lower layer.
fn is_arxiv_id(value: &str) -> bool {
    let value = strip_arxiv_version(value);
    if let Some((archive, number)) = value.split_once('/') {
        let archive_ok = !archive.is_empty()
            && archive
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'-' || byte == b'.')
            && archive
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_lowercase());
        return archive_ok && number.len() == 7 && number.bytes().all(|byte| byte.is_ascii_digit());
    }
    let Some((head, tail)) = value.split_once('.') else {
        return false;
    };
    head.len() == 4
        && (4..=5).contains(&tail.len())
        && head.bytes().all(|byte| byte.is_ascii_digit())
        && tail.bytes().all(|byte| byte.is_ascii_digit())
}

/// Drops a trailing `vN` version from an `arXiv` id.
fn strip_arxiv_version(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1].is_ascii_digit() {
        end -= 1;
    }
    if end < bytes.len() && end > 0 && bytes[end - 1] == b'v' && end - 1 > 0 {
        return value.get(..end - 1).unwrap_or(value).to_owned();
    }
    value.to_owned()
}

/// Whether `token` is a vault-relative note path.
///
/// A bare `README.md` is not a vault path, and neither is an absolute one: the
/// identifier a knowledge hit returns is relative to the vault root.
fn is_note_path(token: &str) -> bool {
    std::path::Path::new(token)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
        && token.contains('/')
        && !token.starts_with('/')
}

/// One `mcp.call`, as the two rows describe it.
struct Call {
    /// The started row's `ts`.
    started_at: i64,
    /// The server the arguments named, when they named one.
    server: Option<String>,
    /// The tool the arguments named, or the row's own tool name when unparsed.
    tool: String,
    /// The query inside the arguments, when there is one.
    query: Option<String>,
    /// The finished row, when the log holds one.
    finished: Option<Finished>,
    /// Whether an `error.recorded` row named this call.
    failed: bool,
}

/// The half of a call the finished row carries.
struct Finished {
    /// The position of the finished row; later text starts after it.
    index: usize,
    /// The finished row's `ts`.
    at: i64,
    /// Whether the call reported success.
    ok: bool,
    /// The bounded answer the log carries.
    summary: String,
}

/// What one pass over the log produced.
struct Scan {
    calls: Vec<Call>,
    unparsed: u64,
    orphans: u64,
}

/// Pair the `mcp.call` rows in one forward pass.
fn scan(events: &[Event]) -> Scan {
    let mut calls: Vec<Call> = Vec::new();
    let mut open: BTreeMap<(RunId, String), VecDeque<usize>> = BTreeMap::new();
    let mut by_seq: BTreeMap<Seq, usize> = BTreeMap::new();
    let mut unparsed = 0_u64;
    let mut orphans = 0_u64;

    for (index, event) in events.iter().enumerate() {
        match &event.payload {
            Payload::ToolCallStarted {
                run,
                tool,
                arguments,
            } if CommandKind::classify(tool) == CommandKind::McpCall => {
                let parsed = parse_arguments(arguments);
                if parsed.is_none() {
                    unparsed = unparsed.saturating_add(1);
                }
                let tool_name = parsed
                    .as_ref()
                    .map_or_else(|| tool.clone(), |p| p.tool.clone());
                let call = Call {
                    started_at: event.ts.millis(),
                    server: parsed.as_ref().map(|p| p.server.clone()),
                    tool: tool_name,
                    query: parsed.and_then(|p| p.query),
                    finished: None,
                    failed: false,
                };
                let position = calls.len();
                by_seq.insert(event.seq, position);
                open.entry((*run, tool.clone()))
                    .or_default()
                    .push_back(position);
                calls.push(call);
            }
            Payload::ToolCallFinished {
                run,
                tool,
                ok,
                summary,
            } if CommandKind::classify(tool) == CommandKind::McpCall => {
                let position = open
                    .get_mut(&(*run, tool.clone()))
                    .and_then(VecDeque::pop_front);
                match position {
                    Some(position) => {
                        calls[position].finished = Some(Finished {
                            index,
                            at: event.ts.millis(),
                            ok: *ok,
                            summary: summary.clone(),
                        });
                        by_seq.insert(event.seq, position);
                    }
                    None => orphans = orphans.saturating_add(1),
                }
            }
            Payload::ErrorRecorded { .. } => {
                if let Some(position) = event.causation.and_then(|cause| by_seq.get(&cause)) {
                    calls[*position].failed = true;
                }
            }
            _ => {}
        }
    }

    Scan {
        calls,
        unparsed,
        orphans,
    }
}

/// The arguments an `mcp.call` row carries.
struct Arguments {
    server: String,
    tool: String,
    query: Option<String>,
}

/// Read the server, the tool and the query from an `mcp.call` row's arguments.
///
/// The shape is the capability's own: `server`, `tool` and an `arguments`
/// object. A query is the `query` member of that object; a tool whose parameter
/// has another name has no re-query signal rather than a guessed one.
fn parse_arguments(text: &str) -> Option<Arguments> {
    let json = Json::parse(text).ok()?;
    let server = json.get("server")?.as_text()?.to_owned();
    let tool = json.get("tool")?.as_text()?.to_owned();
    let query = json
        .get("arguments")
        .and_then(|arguments| arguments.get("query"))
        .and_then(Json::as_text)
        .map(str::to_owned);
    Some(Arguments {
        server,
        tool,
        query,
    })
}

/// Mark every call that a later call re-queried.
fn mark_requeries(calls: &[Call], requeried: &mut [bool]) {
    for (index, call) in calls.iter().enumerate() {
        let Some(query) = &call.query else {
            continue;
        };
        let Some(server) = &call.server else {
            continue;
        };
        let repeated = calls.iter().skip(index + 1).any(|later| {
            later.server.as_ref() == Some(server)
                && later
                    .query
                    .as_ref()
                    .is_some_and(|other| near_identical(query, other))
        });
        requeried[index] = repeated;
    }
}

/// Whether two queries are the same or near-identical.
///
/// Both are normalised - lowercased, punctuation to spaces, whitespace
/// collapsed - and then compared as token sets: equal sets, or at least three
/// quarters of the combined set in common. A rewrite that keeps the question's
/// words is a re-query; a different question that shares a word is not.
fn near_identical(left: &str, right: &str) -> bool {
    let left = normalize(left);
    let right = normalize(right);
    if left == right {
        return true;
    }
    let left: Vec<&str> = left.split(' ').filter(|token| !token.is_empty()).collect();
    let right: Vec<&str> = right.split(' ').filter(|token| !token.is_empty()).collect();
    if left.is_empty() || right.is_empty() {
        return false;
    }
    let common = left.iter().filter(|token| right.contains(token)).count();
    let union = left.len() + right.len() - common;
    common * 4 >= union * 3
}

/// Lowercase, punctuation to spaces, whitespace collapsed.
fn normalize(query: &str) -> String {
    let mut out = String::with_capacity(query.len());
    for character in query.chars() {
        if character.is_alphanumeric() {
            out.push(character.to_ascii_lowercase());
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The text an event contributes to "later text", when it carries any.
fn event_text(payload: &Payload) -> Option<&str> {
    match payload {
        Payload::PromptSubmitted { text, .. } => Some(text),
        Payload::ToolCallStarted { arguments, .. } => Some(arguments),
        Payload::ToolCallFinished { summary, .. } => Some(summary),
        _ => None,
    }
}

/// Whether `value` appears in the text of any event after `after`.
fn found_later(events: &[Event], after: usize, value: &str) -> bool {
    let needle = value.to_lowercase();
    events
        .iter()
        .skip(after.saturating_add(1))
        .filter_map(|event| event_text(&event.payload))
        .any(|text| text.to_lowercase().contains(&needle))
}

/// The mutable fold for one server.
#[derive(Default)]
struct Builder {
    calls: u64,
    tools: BTreeMap<String, u64>,
    returned_bytes: u64,
    elapsed_millis: u64,
    elapsed_unknown: bool,
    used_downstream: u64,
    unused: u64,
    no_identifier: u64,
    requeried: u64,
    failed: u64,
    empty: u64,
    unmeasured: u64,
}

impl Builder {
    /// Fold one call's answer into this server's counts.
    fn absorb(&mut self, events: &[Event], call: &Call) {
        let Some(finished) = &call.finished else {
            self.unmeasured = self.unmeasured.saturating_add(1);
            self.elapsed_unknown = true;
            if call.failed {
                self.failed = self.failed.saturating_add(1);
            }
            return;
        };
        match finished.at.checked_sub(call.started_at) {
            Some(delta) if delta >= 0 => {
                self.elapsed_millis = self
                    .elapsed_millis
                    .saturating_add(u64::try_from(delta).unwrap_or(u64::MAX));
            }
            _ => self.elapsed_unknown = true,
        }
        if !finished.ok || call.failed {
            self.failed = self.failed.saturating_add(1);
            return;
        }
        let bytes = u64::try_from(finished.summary.len()).unwrap_or(u64::MAX);
        self.returned_bytes = self.returned_bytes.saturating_add(bytes);
        if finished.summary.trim().is_empty() {
            self.empty = self.empty.saturating_add(1);
            return;
        }
        let identifiers = identifiers_in(&finished.summary);
        if identifiers.is_empty() {
            self.no_identifier = self.no_identifier.saturating_add(1);
            return;
        }
        let used = identifiers
            .iter()
            .any(|identifier| found_later(events, finished.index, &identifier.value));
        if used {
            self.used_downstream = self.used_downstream.saturating_add(1);
        } else {
            self.unused = self.unused.saturating_add(1);
        }
    }

    /// Freeze the fold into one server's report.
    fn finish(self, server: String) -> ServerUse {
        let elapsed = if self.elapsed_unknown {
            Elapsed::Unknown
        } else {
            Elapsed::Known(self.elapsed_millis)
        };
        ServerUse {
            server,
            calls: self.calls,
            tools: self
                .tools
                .into_iter()
                .map(|(tool, calls)| ToolUse { tool, calls })
                .collect(),
            returned_bytes: self.returned_bytes,
            elapsed,
            used_downstream: self.used_downstream,
            unused: self.unused,
            no_identifier: self.no_identifier,
            requeried: self.requeried,
            failed: self.failed,
            empty: self.empty,
            unmeasured: self.unmeasured,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_core::RunId;
    use crate::replen_events::{Actor, Event, EventDraft, Json, Payload, Seq, Timestamp};

    use super::{IdentifierKind, McpUseReport, identifiers_in};

    const RUN: &str = "run_0000000000000000000000000a";

    fn run() -> RunId {
        RunId::parse(RUN).unwrap_or_else(|error| panic!("{RUN} should parse: {error}"))
    }

    fn position(value: u64) -> Seq {
        Seq::new(value).unwrap_or_else(|error| panic!("{value} should be a position: {error}"))
    }

    fn actor() -> Actor {
        Actor::Tool {
            tool: String::from("mcp.call"),
        }
    }

    /// One server's facts, or a panic naming the server the fixture called.
    fn server(report: &McpUseReport, name: &str) -> super::ServerUse {
        report
            .server(name)
            .map_or_else(|| panic!("{name} was called by the fixture"), Clone::clone)
    }

    /// One `mcp.call` started row, with the capability's argument shape.
    fn started(seq: u64, at: i64, server: &str, tool: &str, query: Option<&str>) -> Event {
        let inner = query.map_or_else(
            || Json::Object(std::collections::BTreeMap::new()),
            |query| Json::object([("query", Json::text(query))]),
        );
        let body = Json::object([
            ("server", Json::text(server)),
            ("tool", Json::text(tool)),
            ("arguments", inner),
        ]);
        EventDraft::new(
            Timestamp::from_millis(at),
            actor(),
            Payload::ToolCallStarted {
                run: run(),
                tool: String::from("mcp.call"),
                arguments: body.to_text(),
            },
        )
        .at(position(seq))
    }

    /// One `mcp.call` started row whose arguments are chosen verbatim.
    fn started_raw(seq: u64, at: i64, arguments: &str) -> Event {
        EventDraft::new(
            Timestamp::from_millis(at),
            actor(),
            Payload::ToolCallStarted {
                run: run(),
                tool: String::from("mcp.call"),
                arguments: arguments.to_owned(),
            },
        )
        .at(position(seq))
    }

    /// Whether a finished MCP call succeeded.
    #[derive(Clone, Copy)]
    enum Finished {
        Ok,
        Failed,
    }

    /// One `mcp.call` finished row.
    fn finished(seq: u64, at: i64, ok: Finished, summary: &str) -> Event {
        let ok = matches!(ok, Finished::Ok);
        EventDraft::new(
            Timestamp::from_millis(at),
            actor(),
            Payload::ToolCallFinished {
                run: run(),
                tool: String::from("mcp.call"),
                ok,
                summary: summary.to_owned(),
            },
        )
        .at(position(seq))
    }

    /// One `repl` started row: a later cell, whose code is the later text.
    fn cell(seq: u64, at: i64, code: &str) -> Event {
        EventDraft::new(
            Timestamp::from_millis(at),
            Actor::Tool {
                tool: String::from("repl"),
            },
            Payload::ToolCallStarted {
                run: run(),
                tool: String::from("repl"),
                arguments: Json::object([("code", Json::text(code))]).to_text(),
            },
        )
        .at(position(seq))
    }

    /// One `error.recorded` row caused by `cause`.
    fn error(seq: u64, at: i64, cause: u64) -> Event {
        EventDraft::new(
            Timestamp::from_millis(at),
            Actor::System,
            Payload::ErrorRecorded {
                session: crate::replen_core::SessionId::parse("sess_0000000000000000000000000a")
                    .unwrap_or_else(|error| panic!("the fixture session should parse: {error}")),
                run: Some(run()),
                code: String::from("mcp.unavailable"),
                message: String::from("the server did not answer"),
            },
        )
        .caused_by(position(cause))
        .at(position(seq))
    }

    #[test]
    fn mcp_use_is_counted_per_server_with_tools_bytes_and_elapsed() {
        let log = vec![
            started(1, 1_000, "knowledge", "recall", Some("telemetry")),
            finished(2, 1_200, Finished::Ok, "notes/telemetry.md"),
            started(3, 2_000, "research", "search", Some("citation graphs")),
            finished(4, 2_300, Finished::Ok, "doi:10.1145/2461912.2461949"),
        ];

        let report = McpUseReport::project(&log);
        assert_eq!(report.servers().len(), 2, "two servers, never merged");

        let knowledge = server(&report, "knowledge");
        assert_eq!(knowledge.calls, 1);
        assert_eq!(knowledge.tools.len(), 1);
        assert_eq!(knowledge.tools[0].tool, "recall");
        assert_eq!(knowledge.tools[0].calls, 1);
        assert_eq!(
            knowledge.returned_bytes,
            u64::try_from("notes/telemetry.md".len()).unwrap_or(u64::MAX)
        );
        assert_eq!(knowledge.elapsed, super::Elapsed::Known(200));

        let research = server(&report, "research");
        assert_eq!(research.calls, 1);
        assert_eq!(research.elapsed, super::Elapsed::Known(300));
    }

    #[test]
    fn mcp_a_returned_identifier_found_later_is_used_downstream() {
        let log = vec![
            started(1, 1_000, "research", "search", Some("telemetry")),
            finished(
                2,
                1_200,
                Finished::Ok,
                "found doi:10.1145/abc and arxiv:2405.13364v2",
            ),
            cell(3, 1_300, "print('10.1145/abc')"),
        ];

        let research = server(&McpUseReport::project(&log), "research");
        assert_eq!(
            research.used_downstream, 1,
            "the DOI appears in a later cell"
        );
        assert_eq!(research.unused, 0);
        assert_eq!(research.no_identifier, 0);
    }

    #[test]
    fn mcp_a_returned_identifier_absent_later_is_unused() {
        let log = vec![
            started(1, 1_000, "research", "search", Some("telemetry")),
            finished(2, 1_200, Finished::Ok, "found doi:10.1145/abc"),
            cell(3, 1_300, "print('something else entirely')"),
        ];

        let research = server(&McpUseReport::project(&log), "research");
        assert_eq!(research.used_downstream, 0);
        assert_eq!(research.unused, 1, "returned something and it was not used");
    }

    #[test]
    fn mcp_an_answer_with_no_identifier_is_unobservable_not_unused() {
        // The answer carries no DOI, arXiv id or note path, so downstream use
        // cannot be observed for it. Counting it as unused would claim the
        // session ignored an identifier it never received.
        let log = vec![
            started(1, 1_000, "knowledge", "recall", Some("telemetry")),
            finished(2, 1_200, Finished::Ok, "three matching documents"),
        ];

        let knowledge = server(&McpUseReport::project(&log), "knowledge");
        assert_eq!(knowledge.no_identifier, 1);
        assert_eq!(
            knowledge.unused, 0,
            "no identifier to be unused, so the count stays zero"
        );
        assert_eq!(knowledge.used_downstream, 0);
    }

    #[test]
    fn mcp_a_note_path_found_in_a_later_note_write_is_used_downstream() {
        let log = vec![
            started(1, 1_000, "knowledge", "recall", Some("design")),
            finished(2, 1_200, Finished::Ok, "notes/design.md"),
            cell(3, 1_300, "ai.vault.write('notes/design.md', text)"),
        ];

        let knowledge = server(&McpUseReport::project(&log), "knowledge");
        assert_eq!(knowledge.used_downstream, 1);
    }

    #[test]
    fn mcp_a_repeated_query_is_requeried_while_a_different_one_is_not() {
        let log = vec![
            started(
                1,
                1_000,
                "knowledge",
                "recall",
                Some("rust telemetry design"),
            ),
            finished(2, 1_100, Finished::Ok, "notes/a.md"),
            started(
                3,
                2_000,
                "knowledge",
                "recall",
                Some("rust telemetry design 2026"),
            ),
            finished(4, 2_100, Finished::Ok, "notes/b.md"),
            started(5, 3_000, "knowledge", "recall", Some("python packaging")),
            finished(6, 3_100, Finished::Ok, "notes/c.md"),
        ];

        let knowledge = server(&McpUseReport::project(&log), "knowledge");
        assert_eq!(
            knowledge.requeried, 1,
            "the first query was repeated near-identically; the third is another question"
        );
        // A re-query is a repeat, not a use: none of the three answers carries
        // an identifier the session later mentions, so the re-queried call is
        // unused like the other two. Folding a re-query into a downstream use
        // would red this, which is what keeps the four counts separate.
        assert_eq!(
            knowledge.used_downstream, 0,
            "asking again is not the same as using the answer"
        );
        assert_eq!(
            knowledge.unused, 3,
            "every answer carried a note path and none was used"
        );
    }

    #[test]
    fn mcp_a_different_server_is_not_a_requery() {
        let log = vec![
            started(
                1,
                1_000,
                "knowledge",
                "recall",
                Some("rust telemetry design"),
            ),
            finished(2, 1_100, Finished::Ok, "notes/a.md"),
            started(
                3,
                2_000,
                "research",
                "search",
                Some("rust telemetry design"),
            ),
            finished(4, 2_100, Finished::Ok, "doi:10.1145/abc"),
        ];

        let report = McpUseReport::project(&log);
        assert_eq!(
            report.server("knowledge").map(|server| server.requeried),
            Some(0)
        );
        assert_eq!(
            report.server("research").map(|server| server.requeried),
            Some(0)
        );
    }

    #[test]
    fn mcp_failed_and_empty_are_counted_apart_from_unused() {
        let log = vec![
            started(1, 1_000, "knowledge", "recall", Some("a")),
            finished(2, 1_100, Finished::Failed, "the server refused"),
            started(3, 2_000, "knowledge", "recall", Some("b")),
            finished(4, 2_100, Finished::Ok, ""),
            started(5, 3_000, "knowledge", "recall", Some("c")),
            finished(6, 3_100, Finished::Ok, "notes/c.md"),
        ];

        let knowledge = server(&McpUseReport::project(&log), "knowledge");
        assert_eq!(knowledge.calls, 3);
        assert_eq!(knowledge.failed, 1, "ok: false is a failure");
        assert_eq!(knowledge.empty, 1, "an empty answer is its own count");
        assert_eq!(
            knowledge.unused, 1,
            "returned a note path and did not use it"
        );
        assert_eq!(knowledge.used_downstream, 0);
        assert_eq!(
            knowledge.returned_bytes,
            u64::try_from("notes/c.md".len()).unwrap_or(u64::MAX),
            "a failed call's error message is not a returned answer"
        );
    }

    #[test]
    fn mcp_an_error_row_attributed_to_the_call_counts_as_failed() {
        let log = vec![
            started(1, 1_000, "research", "search", Some("a")),
            finished(2, 1_100, Finished::Ok, "doi:10.1145/abc"),
            error(3, 1_150, 1),
        ];

        let research = server(&McpUseReport::project(&log), "research");
        assert_eq!(research.failed, 1, "causation names the call");
    }

    #[test]
    fn mcp_a_call_with_no_finish_is_unmeasured_and_elapsed_unknown() {
        let log = vec![started(1, 1_000, "knowledge", "recall", Some("a"))];

        let knowledge = server(&McpUseReport::project(&log), "knowledge");
        assert_eq!(knowledge.calls, 1);
        assert_eq!(knowledge.unmeasured, 1);
        assert_eq!(knowledge.returned_bytes, 0);
        assert_eq!(
            knowledge.elapsed,
            super::Elapsed::Unknown,
            "a start with no finish is unknown, never zero"
        );
    }

    #[test]
    fn mcp_a_call_whose_arguments_name_no_server_is_unparsed() {
        let log = vec![
            started_raw(1, 1_000, "{}"),
            finished(2, 1_100, Finished::Ok, "notes/a.md"),
        ];

        let report = McpUseReport::project(&log);
        assert_eq!(report.servers(), [], "no server was named");
        assert_eq!(report.unparsed(), 1);
        assert_eq!(report.orphans(), 0, "the finish paired with the start");
    }

    #[test]
    fn mcp_a_finish_with_no_start_is_an_orphan() {
        let log = vec![finished(1, 1_000, Finished::Ok, "notes/a.md")];

        let report = McpUseReport::project(&log);
        assert_eq!(report.servers(), []);
        assert_eq!(report.orphans(), 1);
        assert_eq!(report.unparsed(), 0);
    }

    #[test]
    fn mcp_an_empty_log_projects_to_no_servers() {
        let report = McpUseReport::project(&[]);
        assert_eq!(report.servers(), []);
        assert_eq!(report.unparsed(), 0);
        assert_eq!(report.orphans(), 0);
    }

    #[test]
    fn mcp_identifiers_are_read_from_the_three_shapes() {
        let found = identifiers_in(
            "doi:10.1145/abc, see https://doi.org/10.1000/xyz. arxiv:2405.13364v2 \
             and notes/design.md; a plain 2024.1 is not one.",
        );
        assert_eq!(
            found
                .iter()
                .map(|identifier| (identifier.kind, identifier.value.as_str()))
                .collect::<Vec<_>>(),
            [
                (IdentifierKind::Doi, "10.1145/abc"),
                (IdentifierKind::Doi, "10.1000/xyz"),
                (IdentifierKind::Arxiv, "2405.13364"),
                (IdentifierKind::Path, "notes/design.md"),
            ]
        );
    }

    #[test]
    fn mcp_the_same_log_projects_twice_to_the_same_answer() {
        let log = vec![
            started(1, 1_000, "knowledge", "recall", Some("rust telemetry")),
            finished(2, 1_100, Finished::Ok, "notes/a.md"),
            started(3, 2_000, "knowledge", "recall", Some("rust telemetry")),
            finished(4, 2_100, Finished::Ok, "notes/b.md"),
            cell(5, 2_200, "print('notes/b.md')"),
        ];

        assert_eq!(McpUseReport::project(&log), McpUseReport::project(&log));
    }
}
