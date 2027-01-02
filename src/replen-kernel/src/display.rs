//! Display facts: typed presentation data, and who emits it.
//!
//! `ADR-0009` decides three things, and this module is where the second and
//! third stop being prose.
//!
//! 1. **A display frame is a fact, not a drawing.** It says `{kind: "diff",
//!    path, hunks}`, never `"--- a/x\n+++ b/x\n@@ ..."`. Rendering belongs to
//!    the client, because only the client knows the terminal, the theme and the
//!    density setting. [`DisplayFact`] is that fact: a kind and the members the
//!    kind documents, with no escape sequence and no layout in it.
//! 2. **A capability that mutates the filesystem emits its own change fact.**
//!    [`facts_for_call`] reads the result a capability already returned and
//!    states what changed. The fact was known before the bytes were written -
//!    the tool computed the hunks to report them - so asking the model to
//!    re-state it would be the "LLM used where an algorithm belongs" that
//!    `SPEC.md` section 4 forbids.
//! 3. **A frame is bounded like everything else.** A diff past
//!    [`MAX_DISPLAY_CHARS`](crate::replen_kernel::protocol::MAX_DISPLAY_CHARS) is refused by
//!    [`DisplayFact::new`], never clipped: a truncated diff draws a line that was
//!    never in the file.
//!
//! # Why the kinds are a closed list here and an open string on the wire
//!
//! [`DISPLAY_KINDS`] is the set of kinds this channel carries, and `PROTOCOL.md`
//! documents it, so a conformance test holds the two together. The wire itself
//! carries `kind` as an open string: a newer runtime must not disconnect an
//! older client, and a client that does not know a kind draws nothing
//! (`ADR-0009`, point 5). The two are not in tension - one is a promise this
//! build makes, the other is a promise this build does not break.

use serde_json::{Map, Value};

use crate::replen_kernel::protocol::{DisplayEvent, ProtocolError, check_display_fact};

/// The display kinds this channel carries, and the ones `PROTOCOL.md`
/// documents.
///
/// One per shape family, which is what proves the channel rather than a single
/// feature: a file change (`diff`), a structure (`tree`, `table`, `json`,
/// `log`), progress (`progress`), a decision (`permission`), a state change
/// (`plan`), a boundary (`compaction`), execution (`cell`) and free text
/// (`note`).
///
/// Being in this list is what a kind is *for*, not a claim that something emits
/// it today: the kernel derives `diff` from a capability result, and the
/// runtime's `ui` namespace emits `diff`, `tree`, `table`, `json`, `log`,
/// `progress`, `cell` and `note`, and `show` is the one display/context call a
/// cell makes. `permission`, `plan` and `compaction` are
/// carried and drawn, and their emitters are the items that produce those
/// facts.
pub const DISPLAY_KINDS: &[&str] = &[
    "diff",
    "progress",
    "permission",
    "plan",
    "compaction",
    "cell",
    "note",
    "tree",
    "table",
    "json",
    "log",
    "show",
    "symbols",
];

/// One display fact: a kind, and the members that kind documents.
///
/// The fields are private, so a caller cannot build an unchecked fact by
/// literal: the public doors are [`DisplayFact::new`], which runs the shape check
/// and the size cap, and the accessors, which only read. The one unchecked door,
/// `DisplayFact::from_checked_frame`, is `pub(crate)` and names its
/// precondition: the frame came out of
/// [`decode_event`](crate::replen_kernel::protocol::decode_event), which already held it to
/// both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayFact {
    /// The display kind, one word.
    kind: String,
    /// The fact's members, as `PROTOCOL.md` documents them for this kind.
    data: Value,
}

impl DisplayFact {
    /// A fact, checked against the shape and the cap.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Invalid`] when `kind` is not one lowercase word
    /// or `data` is not one JSON object, and
    /// [`ProtocolError::DisplayTooLarge`] when the encoded `data` is past
    /// [`MAX_DISPLAY_CHARS`](crate::replen_kernel::protocol::MAX_DISPLAY_CHARS).
    pub fn new(kind: impl Into<String>, data: Value) -> Result<Self, ProtocolError> {
        let fact = Self {
            kind: kind.into(),
            data,
        };
        fact.check()?;
        Ok(fact)
    }

    /// A fact whose frame the decoder already checked.
    ///
    /// The supervisor's door, and `pub(crate)` for that reason: a caller outside
    /// this crate has to go through [`DisplayFact::new`], which checks. The
    /// precondition is the frame's provenance, not a promise the caller makes -
    /// [`decode_event`](crate::replen_kernel::protocol::decode_event) validates every field of
    /// a `display` frame before it hands one back.
    pub(crate) fn from_checked_frame(frame: DisplayEvent) -> Self {
        Self {
            kind: frame.kind,
            data: frame.data,
        }
    }

    /// The display kind, one word.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The fact's members, as `PROTOCOL.md` documents them for this kind.
    #[must_use]
    pub const fn data(&self) -> &Value {
        &self.data
    }

    /// Check the fact against the shape and the cap.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Invalid`] when the kind is not one lowercase
    /// word or the data is not one JSON object, and
    /// [`ProtocolError::DisplayTooLarge`] when the encoded data is past
    /// [`MAX_DISPLAY_CHARS`](crate::replen_kernel::protocol::MAX_DISPLAY_CHARS).
    pub fn check(&self) -> Result<(), ProtocolError> {
        check_display_fact(&self.kind, &self.data)
    }
}

// ------------------------------------------------- capabilities state their own change

/// The display facts one capability's result states, and how many were refused.
///
/// The second value is not a detail: a fact that could not be built - because
/// the tool reported more changed lines than a frame carries - is *counted* and
/// reported rather than dropped in silence, and never clipped into a drawing
/// that lies.
///
/// # Which kinds are derived here, and which a cell states directly
///
/// Only the three capabilities that change a file have a shape here, and only
/// `diff` is derived. The fact is known before the bytes are written - the
/// capability computed the hunks to report them - so asking the model to
/// restate it would be work an algorithm already did. The formatter those three
/// capabilities run after the write states a **second** `diff` for the same
/// path: the capability's fact is the change the model asked for, and the
/// formatter's is the change the write path then applied.
///
/// The language server's check of the written file is a third family: one
/// `diagnostics` fact per diagnostic, plus a fact for a check that is `pending`
/// or `unavailable` (X7.7b). That fact is not derived from the file either - it
/// is the server's answer, already shaped by the write's result.
///
/// `tree`, `table`, `json` and `log` are the other way round: the data is the
/// cell's, not a capability's result. A cell calls `ui.tree(...)`,
/// `ui.table(...)`, `ui.json(...)` or `ui.log(...)` with what it already has,
/// and there is no derivation to make - inventing one from a read result would
/// be a fact the capability never produced. Everything else returns nothing,
/// which is the honest answer for a capability that read a file and has no
/// change to state.
#[must_use]
pub fn facts_for_call(capability: &str, result: &Value) -> (Vec<DisplayFact>, u64) {
    let mut refused = 0u64;
    let mut keep = Vec::new();
    for fact in match capability {
        "fs.write" => {
            let mut facts = write_fact(result);
            facts.extend(format_fact(result));
            facts.extend(diagnostics_facts(result));
            facts
        }
        "fs.edit" => {
            let mut facts = edit_facts(result);
            facts.extend(format_fact(result));
            facts.extend(diagnostics_facts(result));
            facts
        }
        "fs.multi_edit" => {
            let mut facts = multi_edit_facts(result);
            facts.extend(format_fact(result));
            facts.extend(diagnostics_facts(result));
            facts
        }
        "fs.remove" => remove_facts(result),
        _ => Vec::new(),
    } {
        match fact {
            Ok(fact) => keep.push(fact),
            Err(_) => refused += 1,
        }
    }
    (keep, refused)
}

/// The fact for the formatter's own change, when the write path made one.
///
/// A second `diff` for the same path, not a member of the write's: the write's
/// fact states what the capability committed, and this one states what the
/// format pass then changed (R2.5c). Emitting them separately keeps each fact
/// bounded by construction, and it draws one line per change. No fact is
/// stated when the formatter changed nothing, when it did not run, or when it
/// restored the write - the result says `formatted: false` and nothing changed.
fn format_fact(result: &Value) -> Vec<Result<DisplayFact, ProtocolError>> {
    if result.get("formatted").and_then(Value::as_bool) != Some(true)
        || result.get("changed").and_then(Value::as_bool) != Some(true)
    {
        return Vec::new();
    }
    let Some(path) = result.get("path").and_then(Value::as_str) else {
        return Vec::new();
    };
    let Some(diff) = result.get("diff") else {
        return Vec::new();
    };
    let empty = |member: &str| {
        diff.get(member)
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    };
    if empty("removed") && empty("added") {
        // A byte-level change with no line diff: there is nothing to draw.
        return Vec::new();
    }
    let Some(hunk) = hunk_of(diff) else {
        return Vec::new();
    };
    vec![diff_fact(path, vec![hunk], diff)]
}

/// The facts for the language server's check of a written file (X7.7b).
///
/// One fact per diagnostic, carrying the server's own `path`, `range`,
/// `severity`, `code`, `source` and `message`: the transcript draws one row per
/// fact, and a fact that held a list could pass the frame cap and be refused as
/// a whole. A `pending` check is one fact that says so with the bound it
/// waited - "unknown" is not "clean" - and an `unavailable` one carries the
/// typed code and the fix. A settled check with no diagnostics states one fact
/// only when the server counted errors elsewhere, because "nothing here, three
/// elsewhere" is what the model was told and "nothing" alone is not.
///
/// A settled check with nothing to report draws **nothing at all**, and that
/// silence is deliberate: it is the same drawing a file with no language gets,
/// because a write to a `.txt` carries no `diagnostics` member. The two are not
/// the same fact - a clean check has an empty `items` and a `counts` of zeros,
/// an unnameable file has no member - but neither has a row to draw, and a row
/// saying "checked, clean" would claim the server was asked about every write
/// the harness ever made. Read the silence as "no diagnostic to draw", never as
/// "the check did not happen": the member in the write's own result is where
/// that difference is stated, and it is the model's copy of it.
///
/// The state words are the write path's: `settled`, `pending`, `unavailable`.
fn diagnostics_facts(result: &Value) -> Vec<Result<DisplayFact, ProtocolError>> {
    let Some(diagnostics) = result.get("diagnostics") else {
        return Vec::new();
    };
    let state = diagnostics.get("state").and_then(Value::as_str);
    let path = diagnostics.get("path").and_then(Value::as_str);
    let elsewhere = diagnostics
        .get("elsewhere")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let row = |state: &str, extra: Map<String, Value>| {
        let mut data = Map::new();
        data.insert("state".to_owned(), Value::String(state.to_owned()));
        if let Some(path) = path {
            data.insert("path".to_owned(), Value::String(path.to_owned()));
        }
        data.extend(extra);
        DisplayFact::new("diagnostics", Value::Object(data))
    };
    match state {
        Some("settled") => {
            let items: &[Value] = diagnostics
                .get("items")
                .and_then(Value::as_array)
                .map_or(&[], Vec::as_slice);
            if items.is_empty() {
                if elsewhere == 0 {
                    return Vec::new();
                }
                let mut extra = Map::new();
                extra.insert("elsewhere".to_owned(), Value::from(elsewhere));
                return vec![row("clean", extra)];
            }
            items
                .iter()
                .map(|item| {
                    // The diagnostic is the fact: the members the server sent
                    // are the members the client draws, and nothing here
                    // rewrites one.
                    let mut data = item.as_object().cloned().unwrap_or_default();
                    data.insert("state".to_owned(), Value::String("settled".to_owned()));
                    if let Some(path) = path
                        && !data.contains_key("path")
                    {
                        data.insert("path".to_owned(), Value::String(path.to_owned()));
                    }
                    DisplayFact::new("diagnostics", Value::Object(data))
                })
                .collect()
        }
        Some("pending") => {
            let mut extra = Map::new();
            if let Some(bound) = diagnostics.get("bound_ms").and_then(Value::as_u64) {
                extra.insert("bound_ms".to_owned(), Value::from(bound));
            }
            if let Some(stale) = diagnostics.get("stale").and_then(Value::as_u64) {
                extra.insert("stale".to_owned(), Value::from(stale));
            }
            vec![row("pending", extra)]
        }
        Some("unavailable") => {
            let mut extra = Map::new();
            if let Some(code) = diagnostics.get("code").and_then(Value::as_str) {
                extra.insert("code".to_owned(), Value::String(code.to_owned()));
            }
            if let Some(reason) = diagnostics.get("reason").and_then(Value::as_str) {
                extra.insert("reason".to_owned(), Value::String(reason.to_owned()));
            }
            vec![row("unavailable", extra)]
        }
        _ => Vec::new(),
    }
}

/// The fact for `fs.write`: a file was written, whole.
///
/// No hunks, because the capability never read what was there: claiming a diff
/// against a previous content it did not see would be the drawing inventing the
/// fact. `created` and `bytes` are what it does know.
fn write_fact(result: &Value) -> Vec<Result<DisplayFact, ProtocolError>> {
    let Some(path) = result.get("path").and_then(Value::as_str) else {
        return Vec::new();
    };
    let mut data = Map::new();
    data.insert("path".to_owned(), Value::String(path.to_owned()));
    data.insert("hunks".to_owned(), Value::Array(Vec::new()));
    if let Some(bytes) = result.get("bytes").and_then(Value::as_u64) {
        data.insert("bytes".to_owned(), Value::from(bytes));
    }
    if result.get("created").and_then(Value::as_bool) == Some(true) {
        data.insert("created".to_owned(), Value::Bool(true));
    }
    vec![DisplayFact::new("diff", Value::Object(data))]
}

/// The fact for `fs.edit`: one hunk, in the file the tool named.
fn edit_facts(result: &Value) -> Vec<Result<DisplayFact, ProtocolError>> {
    let Some(path) = result.get("path").and_then(Value::as_str) else {
        return Vec::new();
    };
    let Some(hunk) = hunk_of(result) else {
        return Vec::new();
    };
    vec![diff_fact(path, vec![hunk], result)]
}

/// One fact per hunk for `fs.multi_edit`, so a single fact stays under the cap.
///
/// The tool reports one diff per edit it applied; emitting them separately is
/// what keeps each fact bounded by construction, and it matches what the client
/// draws: one line per changed place rather than one line for the file.
fn multi_edit_facts(result: &Value) -> Vec<Result<DisplayFact, ProtocolError>> {
    let Some(diffs) = result.get("diffs").and_then(Value::as_array) else {
        return Vec::new();
    };
    let fallback = result.get("path").and_then(Value::as_str);
    diffs
        .iter()
        .filter_map(|entry| {
            let path = entry.get("path").and_then(Value::as_str).or(fallback)?;
            let hunk = hunk_of(entry)?;
            Some(diff_fact(path, vec![hunk], entry))
        })
        .collect()
}

/// The fact for a removed file or directory tree.
fn remove_facts(result: &Value) -> Vec<Result<DisplayFact, ProtocolError>> {
    let Some(path) = result.get("path").and_then(Value::as_str) else {
        return Vec::new();
    };
    if result.get("removed").and_then(Value::as_bool) == Some(false) {
        return Vec::new();
    }
    let mut data = Map::new();
    data.insert("path".to_owned(), Value::String(path.to_owned()));
    data.insert("hunks".to_owned(), Value::Array(Vec::new()));
    data.insert("deleted".to_owned(), Value::Bool(true));
    if let Some(bytes) = result.get("bytes").and_then(Value::as_u64) {
        data.insert("bytes".to_owned(), Value::from(bytes));
    }
    vec![DisplayFact::new("diff", Value::Object(data))]
}

/// One `diff` fact for one file, with the hunks it changed.
fn diff_fact(path: &str, hunks: Vec<Value>, source: &Value) -> Result<DisplayFact, ProtocolError> {
    let mut data = Map::new();
    data.insert("path".to_owned(), Value::String(path.to_owned()));
    data.insert("hunks".to_owned(), Value::Array(hunks));
    if source.get("clipped").and_then(Value::as_bool) == Some(true) {
        data.insert("clipped".to_owned(), Value::Bool(true));
    }
    DisplayFact::new("diff", Value::Object(data))
}

/// One hunk, from the shape `fs.edit` reports.
fn hunk_of(entry: &Value) -> Option<Value> {
    let line = entry.get("line").and_then(Value::as_u64)?;
    let removed = entry.get("removed").and_then(Value::as_array)?;
    let added = entry.get("added").and_then(Value::as_array)?;
    let mut hunk = Map::new();
    hunk.insert("line".to_owned(), Value::from(line));
    hunk.insert("removed".to_owned(), Value::Array(removed.clone()));
    hunk.insert("added".to_owned(), Value::Array(added.clone()));
    Some(Value::Object(hunk))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_kernel::protocol::MAX_DISPLAY_CHARS;
    use serde_json::json;

    /// A display kind this build provably does not carry.
    ///
    /// Computed rather than written down: every fixed name is a kind a later
    /// item may add, and a test about forward compatibility must not start
    /// failing because the build grew the thing it was testing the absence of.
    fn unknown_kind() -> String {
        let mut kind = "unlisted".to_owned();
        while DISPLAY_KINDS.contains(&kind.as_str()) {
            kind.push('_');
        }
        kind
    }

    #[test]
    fn an_edit_result_becomes_one_diff_fact() -> Result<(), Box<dyn std::error::Error>> {
        // The shape `crate::replen_tools::fs` returns, member for member.
        let result = json!({
            "path": "src/lib.rs",
            "line": 12,
            "column": 5,
            "removed_count": 1,
            "added_count": 2,
            "removed": ["let a = 1;"],
            "added": ["let a = 2;", "let b = 3;"],
            "clipped": false,
        });
        let (facts, refused) = facts_for_call("fs.edit", &result);
        assert_eq!(refused, 0);
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].kind, "diff");
        assert_eq!(facts[0].data["path"], "src/lib.rs");
        assert_eq!(facts[0].data["hunks"][0]["line"], 12);
        assert_eq!(facts[0].data["hunks"][0]["removed"][0], "let a = 1;");
        assert_eq!(facts[0].data["hunks"][0]["added"][1], "let b = 3;");
        // No `clipped` member when nothing was clipped: a false would read as a
        // member a client has to interpret for no reason.
        assert!(facts[0].data.get("clipped").is_none());
        Ok(())
    }

    #[test]
    fn a_clipped_edit_says_so_rather_than_looking_complete()
    -> Result<(), Box<dyn std::error::Error>> {
        let result = json!({
            "path": "big.txt",
            "line": 1,
            "removed": ["x"],
            "added": ["y"],
            "clipped": true,
        });
        let (facts, refused) = facts_for_call("fs.edit", &result);
        assert_eq!(refused, 0);
        assert_eq!(facts[0].data["clipped"], true);
        Ok(())
    }

    #[test]
    fn a_remove_is_a_deleted_diff_with_no_hunks() -> Result<(), Box<dyn std::error::Error>> {
        let result = json!({
            "path": "src/gone.rs",
            "removed": true,
            "unlinked": false,
            "bytes": 12,
        });
        let (facts, refused) = facts_for_call("fs.remove", &result);
        assert_eq!(refused, 0);
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].kind, "diff");
        assert_eq!(facts[0].data["path"], "src/gone.rs");
        assert_eq!(facts[0].data["deleted"], true);
        assert_eq!(facts[0].data["bytes"], 12);
        assert_eq!(facts[0].data["hunks"], json!([]));
        Ok(())
    }

    #[test]
    fn a_write_is_a_diff_with_no_hunks() -> Result<(), Box<dyn std::error::Error>> {
        let result = json!({
            "path": "new.txt",
            "bytes": 5,
            "created": true,
            "hash": "abc",
        });
        let (facts, refused) = facts_for_call("fs.write", &result);
        assert_eq!(refused, 0);
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].kind, "diff");
        assert_eq!(facts[0].data["created"], true);
        assert_eq!(facts[0].data["bytes"], 5);
        assert_eq!(facts[0].data["hunks"], json!([]));
        Ok(())
    }

    #[test]
    fn a_multi_edit_is_one_fact_per_hunk() -> Result<(), Box<dyn std::error::Error>> {
        let result = json!({
            "path": "a.rs",
            "edits": 2,
            "diffs": [
                {"path": "a.rs", "line": 1, "removed": ["a"], "added": ["b"]},
                {"path": "a.rs", "line": 9, "removed": ["c"], "added": ["d"]},
            ],
        });
        let (facts, refused) = facts_for_call("fs.multi_edit", &result);
        assert_eq!(refused, 0);
        assert_eq!(facts.len(), 2, "one fact per changed place");
        assert_eq!(facts[1].data["hunks"][0]["line"], 9);
        Ok(())
    }

    #[test]
    fn a_capability_that_changes_nothing_states_nothing() {
        let read = json!({"path": "a.txt", "text": "hello", "bytes": 5});
        assert_eq!(facts_for_call("fs.read", &read).0.len(), 0);
        // And a result that is not the shape it expected is not a fact either:
        // a fact invented from a shape nobody agreed on is worse than none.
        assert_eq!(facts_for_call("fs.edit", &json!({"path": "a"})).0.len(), 0);
    }

    #[test]
    fn a_format_change_is_a_second_diff_fact() -> Result<(), Box<dyn std::error::Error>> {
        // The write result's shape after R2.5c: the capability's own fact, and
        // the formatter's diff beside it.
        let result = json!({
            "path": "main.rs",
            "bytes": 30,
            "created": false,
            "hash": "abc",
            "formatted": true,
            "changed": true,
            "language": "rust",
            "program": "rustfmt",
            "reason": null,
            "diff": {
                "path": "main.rs",
                "line": 2,
                "column": 1,
                "removed_count": 1,
                "added_count": 1,
                "removed": ["    let answer = 42;"],
                "added": ["  let answer = 42;"],
                "clipped": false,
            },
        });
        let (facts, refused) = facts_for_call("fs.write", &result);
        assert_eq!(refused, 0);
        assert_eq!(
            facts.len(),
            2,
            "the write and the formatter each state a change"
        );
        assert_eq!(facts[0].data["hunks"], json!([]));
        assert_eq!(facts[1].kind, "diff");
        assert_eq!(facts[1].data["path"], "main.rs");
        assert_eq!(facts[1].data["hunks"][0]["line"], 2);
        assert_eq!(
            facts[1].data["hunks"][0]["removed"][0],
            "    let answer = 42;"
        );
        assert_eq!(facts[1].data["hunks"][0]["added"][0], "  let answer = 42;");
        Ok(())
    }

    #[test]
    fn a_formatter_that_changed_nothing_states_nothing() {
        let result = json!({
            "path": "main.rs",
            "formatted": true,
            "changed": false,
            "diff": {
                "path": "main.rs",
                "line": 1,
                "removed": [],
                "added": [],
                "clipped": false,
            },
        });
        let (facts, refused) = facts_for_call("fs.write", &result);
        assert_eq!(refused, 0);
        assert_eq!(facts.len(), 1, "only the write's own fact");
        assert_eq!(facts[0].kind, "diff");
        assert_eq!(facts[0].data["hunks"], json!([]));
    }

    #[test]
    fn a_servers_diagnostic_is_one_fact_per_row() -> Result<(), Box<dyn std::error::Error>> {
        // The shape the write result carries after X7.7b: the write's own
        // fact, and one fact per diagnostic the server published for the file.
        let result = json!({
            "path": "main.rs",
            "bytes": 30,
            "hash": "abc",
            "diagnostics": {
                "state": "settled",
                "path": "main.rs",
                "language": "rust",
                "server": "rust-analyzer",
                "elsewhere": 2,
                "bound_ms": 2000,
                "items": [
                    {
                        "path": "main.rs",
                        "range": {"line": 2, "character": 11, "end_line": 2, "end_character": 14},
                        "severity": "error",
                        "code": "E0308",
                        "source": "rust-analyzer",
                        "message": "mismatched types",
                    },
                    {
                        "path": "main.rs",
                        "range": {"line": 4, "character": 1, "end_line": 4, "end_character": 9},
                        "severity": "hint",
                        "code": null,
                        "source": "rust-analyzer",
                        "message": "unused variable",
                    },
                ],
            },
        });
        let (facts, refused) = facts_for_call("fs.write", &result);
        assert_eq!(refused, 0);
        assert_eq!(facts.len(), 3, "the write and one row per diagnostic");
        assert_eq!(facts[1].kind, "diagnostics");
        assert_eq!(facts[1].data["state"], "settled");
        assert_eq!(facts[1].data["severity"], "error");
        assert_eq!(facts[1].data["code"], "E0308");
        assert_eq!(facts[1].data["range"]["line"], 2);
        assert_eq!(
            facts[2].data["severity"], "hint",
            "a hint stays a hint: the fact does not promote it"
        );
        assert_eq!(facts[2].data["range"]["end_character"], 9);
        Ok(())
    }

    #[test]
    fn a_pending_check_is_a_fact_with_its_bound_and_no_rows() {
        let result = json!({
            "path": "main.rs",
            "diagnostics": {
                "state": "pending",
                "path": "main.rs",
                "language": "rust",
                "elsewhere": 0,
                "bound_ms": 2000,
            },
        });
        let (facts, refused) = facts_for_call("fs.edit", &result);
        assert_eq!(refused, 0);
        let pending: Vec<&DisplayFact> = facts
            .iter()
            .filter(|fact| fact.kind == "diagnostics")
            .collect();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].data["state"], "pending");
        assert_eq!(
            pending[0].data["bound_ms"], 2000,
            "a pending check says what it waited"
        );
        assert!(pending[0].data.get("severity").is_none(), "no row to draw");
    }

    #[test]
    fn an_unavailable_check_states_its_typed_code() -> Result<(), Box<dyn std::error::Error>> {
        let result = json!({
            "path": "main.rs",
            "diagnostics": {
                "state": "unavailable",
                "path": "main.rs",
                "language": "rust",
                "elsewhere": 0,
                "code": "lsp-missing-tool",
                "reason": "the server `absent` needs `x`, which is not on PATH",
            },
        });
        let (facts, refused) = facts_for_call("fs.multi_edit", &result);
        assert_eq!(refused, 0);
        let row = facts
            .iter()
            .find(|fact| fact.kind == "diagnostics")
            .ok_or("an unavailable check is a fact")?;
        assert_eq!(row.data["state"], "unavailable");
        assert_eq!(row.data["code"], "lsp-missing-tool");
        Ok(())
    }

    #[test]
    fn a_clean_check_with_nothing_elsewhere_states_nothing() {
        let result = json!({
            "path": "main.rs",
            "diagnostics": {
                "state": "settled",
                "path": "main.rs",
                "language": "rust",
                "elsewhere": 0,
                "items": [],
            },
        });
        let (facts, refused) = facts_for_call("fs.write", &result);
        assert_eq!(refused, 0);
        assert_eq!(facts.len(), 1, "only the write's own fact");
    }

    #[test]
    fn a_clean_check_with_errors_elsewhere_says_the_count() -> Result<(), Box<dyn std::error::Error>>
    {
        let result = json!({
            "path": "main.rs",
            "diagnostics": {
                "state": "settled",
                "path": "main.rs",
                "language": "rust",
                "elsewhere": 3,
                "items": [],
            },
        });
        let (facts, refused) = facts_for_call("fs.write", &result);
        assert_eq!(refused, 0);
        let row = facts
            .iter()
            .find(|fact| fact.kind == "diagnostics")
            .ok_or("the elsewhere count is a fact")?;
        assert_eq!(row.data["state"], "clean");
        assert_eq!(row.data["elsewhere"], 3);
        Ok(())
    }

    #[test]
    fn a_fact_past_the_cap_is_refused_and_counted() {
        let huge = "x".repeat(MAX_DISPLAY_CHARS);
        let result = json!({
            "path": "a.txt",
            "line": 1,
            "removed": [huge],
            "added": ["y"],
        });
        let (facts, refused) = facts_for_call("fs.edit", &result);
        assert!(facts.is_empty(), "a diff past the cap is not emitted");
        assert_eq!(
            refused, 1,
            "and it is counted rather than dropped in silence"
        );
    }

    #[test]
    fn a_kind_is_a_name_and_a_fact_is_an_object() {
        assert!(DisplayFact::new("diff", json!({})).is_ok());
        assert!(DisplayFact::new("", json!({})).is_err());
        assert!(DisplayFact::new("Diff", json!({})).is_err());
        assert!(DisplayFact::new("two words", json!({})).is_err());
        assert!(DisplayFact::new("diff", json!([])).is_err());
        // An unknown kind is not refused here: the wire keeps it open, and this
        // build simply does not emit one. The name is computed, so adding a
        // kind to `DISPLAY_KINDS` does not edit this test.
        let unknown = unknown_kind();
        assert!(!DISPLAY_KINDS.contains(&unknown.as_str()));
        assert!(DisplayFact::new(unknown, json!({})).is_ok());
    }
}
