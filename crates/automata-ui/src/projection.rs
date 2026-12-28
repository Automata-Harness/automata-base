//! Shared domain projections consumed by the web adapter and the TUI.
//!
//! The adapter projects daemon events into transcript, queue, visibility and
//! attachment values; the TUI reads those projections for rendering and labels.
//! Keeping the shapes and pure transition helpers here prevents the adapter
//! event match and the TUI display from growing separate models of the same
//! conversation state.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Session settings evaluated when a queued prompt is dispatched.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QueueDispatchProjection {
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
    pub agent: String,
    pub permissions: String,
}

/// One projected queue item, shared by adapter snapshots and TUI strips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItemProjection {
    pub id: String,
    pub text: String,
    pub created_at_ms: i64,
    pub mode: String,
    pub attachments: Vec<String>,
    pub claimed: bool,
    pub dispatch: Option<QueueDispatchProjection>,
}

impl QueueItemProjection {
    /// Parse one snapshot queue item.
    #[must_use]
    pub fn from_json(item: &Value) -> Option<Self> {
        let id = item.get("id").and_then(Value::as_str)?.to_owned();
        let text = item
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let created_at_ms = item
            .get("created_at_ms")
            .or_else(|| item.get("created_at"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let mode = item
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("queue")
            .to_owned();
        let attachments = item
            .get("attachments")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });
        let claimed = item
            .get("claimed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let dispatch = item
            .get("dispatch")
            .filter(|value| !value.is_null())
            .and_then(|value| serde_json::from_value(value.clone()).ok());
        Some(Self {
            id,
            text,
            created_at_ms,
            mode,
            attachments,
            claimed,
            dispatch,
        })
    }

    /// Project the item into the snapshot JSON shape.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "text": self.text,
            "created_at": self.created_at_ms,
            "mode": self.mode,
            "attachments": self.attachments,
            "claimed": self.claimed,
            "dispatch": self.dispatch,
        })
    }

    /// Label shown in the TUI QUEUED strip.
    #[must_use]
    pub fn label(&self, index: usize, paused: Option<&str>) -> String {
        let delivery = match self.mode.as_str() {
            "next_round" => "next model round",
            _ => "next turn",
        };
        let first = self.text.lines().next().unwrap_or("").trim();
        let attachment_label = if self.attachments.is_empty() {
            String::new()
        } else {
            format!(" · {} attachment(s)", self.attachments.len())
        };
        let dispatch_label = self.dispatch.as_ref().map_or_else(String::new, |dispatch| {
            let effort = dispatch.effort.as_deref().unwrap_or("default");
            format!(
                " · dispatched {}/{effort} {} · {}",
                dispatch.model, dispatch.agent, dispatch.permissions
            )
        });
        if index == 1
            && let Some(reason) = paused
        {
            format!(
                "QUEUED · {delivery} {index} (paused: {reason}) · {first}{attachment_label}{dispatch_label}"
            )
        } else {
            format!("QUEUED · {delivery} {index} · {first}{attachment_label}{dispatch_label}")
        }
    }
}

/// Projected attachment metadata shared by attachment actions and TUI trays.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AttachmentProjection {
    pub name: String,
    pub kind: String,
    pub mime: String,
    pub bytes: u64,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub duration_ms: Option<u64>,
}

impl AttachmentProjection {
    /// Parse the daemon attachment metadata JSON shape.
    #[must_use]
    pub fn from_json(meta: &Value) -> Self {
        let number = |key: &str| meta.get(key).and_then(Value::as_u64);
        Self {
            name: meta
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("attachment")
                .to_owned(),
            kind: meta
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("file")
                .to_owned(),
            mime: meta
                .get("mime")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            bytes: number("bytes").unwrap_or(0),
            width: number("width"),
            height: number("height"),
            duration_ms: number("duration_ms"),
        }
    }

    /// Compact human detail used by the footer tray and modal.
    #[must_use]
    pub fn detail(&self) -> String {
        use std::fmt::Write as _;
        let mut detail = format!("{} · {} · {} bytes", self.kind, self.mime, self.bytes);
        if let (Some(width), Some(height)) = (self.width, self.height) {
            let _ = write!(detail, " · {width}x{height}");
        }
        if let Some(duration) = self.duration_ms {
            let _ = write!(
                detail,
                " · {}.{}s",
                duration / 1000,
                (duration % 1000) / 100
            );
        }
        detail
    }

    /// One-line detail naming the attachment first.
    #[must_use]
    pub fn named_detail(&self) -> String {
        format!("{}: {}", self.name, self.detail())
    }
}

/// Messages that can be the target of a conversation rewind. Only complete
/// message boundaries are listed; tool cells and permission blocks stay out.
#[must_use]
pub fn rewind_targets(snapshot: &Value) -> Vec<(usize, String)> {
    let Some(blocks) = snapshot.get("transcript").and_then(Value::as_array) else {
        return Vec::new();
    };
    blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| {
            let kind = block.get("type").and_then(Value::as_str)?;
            let label = match kind {
                "user" => "You",
                "system" => "System",
                "say" => "Assistant",
                "closing" => "Closing summary",
                "thought" => "Thinking summary",
                _ => return None,
            };
            let body = block
                .get("text")
                .or_else(|| block.get("summary"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let preview = body.lines().next().unwrap_or("");
            let preview: String = preview.chars().take(64).collect();
            Some((index, format!("#{index} {label}: {preview}")))
        })
        .collect()
}

/// Move transcript messages after the kept prefix into the hidden archive.
pub fn hide_rewound_suffix(
    #[allow(
        clippy::ptr_arg,
        reason = "the transcript is a growing Vec; slicing it here would remove the push and drain the fold needs"
    )]
    transcript: &mut Vec<Value>,
    hidden_transcript: &mut Vec<Value>,
    keep: usize,
) {
    let keep = keep.min(transcript.len());
    let hidden = transcript.drain(keep..).collect::<Vec<_>>();
    hidden_transcript.extend(hidden);
}

/// Restore the latest archived rewind batch to the active transcript.
pub fn restore_rewound_suffix(
    #[allow(
        clippy::ptr_arg,
        reason = "the transcript is a growing Vec; slicing it here would remove the push and drain the fold needs"
    )]
    transcript: &mut Vec<Value>,
    hidden_transcript: &mut Vec<Value>,
    rewind_note_id: &mut Option<String>,
    rewind_hidden_count: &mut usize,
) {
    if let Some(note_id) = rewind_note_id.take()
        && transcript
            .last()
            .and_then(|block| block.get("id"))
            .and_then(Value::as_str)
            == Some(note_id.as_str())
    {
        transcript.pop();
    }
    let count = (*rewind_hidden_count).min(hidden_transcript.len());
    let split = hidden_transcript.len().saturating_sub(count);
    let restored: Vec<Value> = hidden_transcript.split_off(split);
    transcript.extend(restored);
    *rewind_hidden_count = 0;
}

/// Copy the retained transcript prefix into a forked branch.
#[must_use]
pub fn fork_transcript(transcript: &[Value], index: usize) -> Vec<Value> {
    transcript.iter().take(index + 1).cloned().collect()
}

/// Clear streaming handles and context rounds after a rewind.
pub fn invalidate_after_rewind(
    delta_block: &mut Option<usize>,
    thought_block: &mut Option<usize>,
    reasoning_run: &mut Option<String>,
    current_run: &mut Option<String>,
    context: &mut Value,
) {
    *delta_block = None;
    *thought_block = None;
    *reasoning_run = None;
    *current_run = None;
    if let Some(context) = context.as_object_mut() {
        context.insert(String::from("rounds"), json!([]));
    }
}

/// Key one streaming block by the model call that produced it.
///
/// A run can make many model calls. Reasoning and answer deltas belong to one
/// call/attempt; keying only on `run` merges every call of a run into the
/// first block's position. Older events without call/attempt fall back to the
/// run alone.
#[must_use]
pub fn stream_key(data: &Value) -> String {
    let run = data.get("run").and_then(Value::as_str).unwrap_or("");
    let call = data.get("call").and_then(Value::as_u64).unwrap_or(0);
    let attempt = data.get("attempt").and_then(Value::as_u64).unwrap_or(0);
    format!("{run}:{call}:{attempt}")
}

/// Suffix used in a block id for one call/attempt.
fn stream_suffix(data: &Value) -> String {
    let call = data.get("call").and_then(Value::as_u64).unwrap_or(0);
    let attempt = data.get("attempt").and_then(Value::as_u64).unwrap_or(0);
    if call == 0 {
        String::new()
    } else {
        format!("-{call}-{attempt}")
    }
}

/// Seconds of reasoning reported by a reasoning event.
///
/// The daemon sends `elapsed_ms` while a thought streams and the final
/// `seconds` when it closes; older events without either stay at zero.
fn reasoning_seconds(data: &Value) -> Option<f64> {
    data.get("seconds").and_then(Value::as_f64).or_else(|| {
        data.get("elapsed_ms")
            .and_then(Value::as_u64)
            .map(|millis| std::time::Duration::from_millis(millis).as_secs_f64())
    })
}

/// Fold one live reasoning delta into the thought block for its call.
///
/// The block is extended only while it is still the last transcript block and
/// the call/attempt key matches. Any intervening cell, answer or system block
/// closes it, so thoughts always render in call order and split per thought.
pub fn apply_reasoning_delta(
    #[allow(
        clippy::ptr_arg,
        reason = "the transcript is a growing Vec; slicing it here would remove the push and drain the fold needs"
    )]
    transcript: &mut Vec<Value>,
    thought_block: &mut Option<usize>,
    reasoning_run: &mut Option<String>,
    data: &Value,
) {
    let text = data.get("text").and_then(Value::as_str).unwrap_or("");
    if text.is_empty() {
        return;
    }
    let key = stream_key(data);
    let contiguous = thought_block.is_some_and(|index| index + 1 == transcript.len());
    let usable = *reasoning_run == Some(key.clone())
        && contiguous
        && thought_block.is_some_and(|index| {
            transcript
                .get(index)
                .is_some_and(|block| block.get("unavailable") != Some(&json!(true)))
        });
    if usable {
        if let Some(index) = *thought_block
            && let Some(block) = transcript.get_mut(index)
        {
            let old = block.get("text").and_then(Value::as_str).unwrap_or("");
            block["text"] = json!(format!("{old}{text}"));
            if let Some(seconds) = reasoning_seconds(data) {
                block["seconds"] = json!(seconds);
            }
        }
        return;
    }
    if *reasoning_run != Some(key.clone()) {
        reasoning_run.clone_from(&Some(key));
    }
    let run = data.get("run").and_then(Value::as_str).unwrap_or("");
    let suffix = stream_suffix(data);
    let id = if run.is_empty() {
        format!("thought-live{suffix}")
    } else {
        format!("thought-{run}{suffix}")
    };
    let index = transcript.len();
    let mut block = json!({
        "type": "thought",
        "id": id,
        "text": text,
    });
    if let Some(seconds) = reasoning_seconds(data) {
        block["seconds"] = json!(seconds);
    }
    transcript.push(block);
    *thought_block = Some(index);
}

/// Project an opaque/encrypted reasoning block as an unavailable thought block.
pub fn apply_reasoning_block(
    #[allow(
        clippy::ptr_arg,
        reason = "the transcript is a growing Vec; slicing it here would remove the push and drain the fold needs"
    )]
    transcript: &mut Vec<Value>,
    thought_block: &mut Option<usize>,
    reasoning_run: &mut Option<String>,
    data: &Value,
) {
    let displayable = data
        .get("displayable")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if displayable {
        return;
    }
    let kind = data
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("reasoning");
    let key = stream_key(data);
    let contiguous = thought_block.is_some_and(|index| index + 1 == transcript.len());
    if *reasoning_run == Some(key.clone()) && contiguous && thought_block.is_some() {
        return;
    }
    reasoning_run.clone_from(&Some(key));
    let run = data.get("run").and_then(Value::as_str).unwrap_or("");
    let suffix = stream_suffix(data);
    let id = if run.is_empty() {
        format!("thought-unavailable{suffix}")
    } else {
        format!("thought-{run}{suffix}-unavailable")
    };
    let index = transcript.len();
    let mut block = json!({
        "type": "thought",
        "id": id,
        "kind": kind,
        "unavailable": true,
        "text": "",
    });
    if let Some(seconds) = reasoning_seconds(data) {
        block["seconds"] = json!(seconds);
    }
    transcript.push(block);
    *thought_block = Some(index);
}

/// Close the open thought block with its final measured duration.
///
/// The daemon publishes `reasoning.finished` when the model moves on to text,
/// a tool call or the run end, so the block's last delta can stop short of the
/// true duration and still be corrected here. A finished event for a block
/// that is already closed is a no-op.
pub fn apply_reasoning_finished(
    #[allow(
        clippy::ptr_arg,
        reason = "the transcript is a growing Vec; slicing it here would remove the push and drain the fold needs"
    )]
    transcript: &mut Vec<Value>,
    thought_block: &mut Option<usize>,
    reasoning_run: &mut Option<String>,
    data: &Value,
) {
    let key = stream_key(data);
    if reasoning_run.as_deref() != Some(key.as_str()) {
        return;
    }
    if let Some(seconds) = reasoning_seconds(data)
        && let Some(index) = *thought_block
        && let Some(block) = transcript.get_mut(index)
        && block.get("type") == Some(&json!("thought"))
    {
        block["seconds"] = json!(seconds);
    }
    *thought_block = None;
    *reasoning_run = None;
}

/// Replace an open raw JSON say block with the authoritative closing display.
pub fn apply_closing_display(
    #[allow(
        clippy::ptr_arg,
        reason = "the transcript is a growing Vec; slicing it here would remove the push and drain the fold needs"
    )]
    transcript: &mut Vec<Value>,
    delta_block: &mut Option<usize>,
    seq: u64,
    fact: &serde_json::Map<String, Value>,
) {
    let summary = fact
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    if summary.is_empty() {
        return;
    }
    let prose = fact
        .get("prose")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let block = json!({
        "type": "closing",
        "id": format!("closing-{seq}"),
        "summary": summary,
        "suggestions": fact.get("suggestions").cloned().unwrap_or_else(|| json!([])),
        "questions": fact.get("questions").cloned().unwrap_or_else(|| json!([])),
        "prose": prose,
    });
    if let Some(index) = delta_block.take()
        && let Some(say) = transcript.get_mut(index)
        && say.get("type") == Some(&json!("say"))
        && say.get("say_kind") == Some(&json!("markdown"))
        && say.get("title").and_then(Value::as_str) == Some("")
    {
        *say = block;
        return;
    }
    transcript.push(block);
}

#[cfg(test)]
mod tests {
    use super::{
        AttachmentProjection, QueueItemProjection, apply_closing_display, apply_reasoning_block,
        apply_reasoning_delta, apply_reasoning_finished, fork_transcript, hide_rewound_suffix,
        restore_rewound_suffix, rewind_targets,
    };
    use serde_json::json;

    #[test]
    fn queue_and_attachment_projections_round_trip() {
        let item = QueueItemProjection::from_json(&json!({
            "id": "q1", "text": "follow up", "mode": "next_round",
            "attachments": ["abc"], "claimed": true,
            "dispatch": {"model": "m", "effort": "high", "agent": "build",
                         "permissions": "1 permission layer(s) evaluated"}
        }))
        .expect("queue item");
        let label = item.label(1, None);
        assert!(label.contains("next model round"));
        assert!(label.contains("dispatched m/high build"));
        assert!(item.to_json().get("dispatch").is_some());
        let meta = json!({
            "name": "clip.mp4", "kind": "video", "mime": "video/mp4",
            "bytes": 42, "duration_ms": 1500
        });
        let attachment = AttachmentProjection::from_json(&meta);
        assert_eq!(attachment.detail(), "video · video/mp4 · 42 bytes · 1.5s");
        assert_eq!(
            attachment.named_detail(),
            "clip.mp4: video · video/mp4 · 42 bytes · 1.5s"
        );
    }

    #[test]
    fn reasoning_and_closing_transcript_projections_are_shared() {
        let mut transcript = Vec::new();
        let mut thought = None;
        let mut reasoning_run = None;
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "text": "first "}),
        );
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "text": "second"}),
        );
        assert_eq!(transcript.len(), 1);
        assert_eq!(transcript[0]["text"], "first second");
        apply_reasoning_block(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "displayable": false}),
        );
        assert_eq!(transcript.len(), 1);

        let mut say_transcript = vec![json!({
            "type": "say", "id": "delta-1", "say_kind": "markdown",
            "title": "", "text": "{}"
        })];
        let mut delta_block = Some(0);
        let fact = json!({"summary": "done", "suggestions": [], "questions": []});
        apply_closing_display(
            &mut say_transcript,
            &mut delta_block,
            9,
            fact.as_object().expect("object"),
        );
        assert_eq!(say_transcript.len(), 1);
        assert_eq!(say_transcript[0]["type"], "closing");
        assert!(delta_block.is_none());
    }

    #[test]
    fn reasoning_splits_per_call_and_interleaved_block() {
        let mut transcript = Vec::new();
        let mut thought = None;
        let mut reasoning_run = None;
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 1, "attempt": 1, "text": "one"}),
        );
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 1, "attempt": 1, "text": " tail"}),
        );
        transcript.push(json!({"type": "cell", "id": "cell-0", "n": 0}));
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 2, "attempt": 1, "text": "two"}),
        );
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 2, "attempt": 1, "text": " more"}),
        );
        assert_eq!(
            transcript
                .iter()
                .map(|block| block["type"].as_str().expect("type"))
                .collect::<Vec<_>>(),
            vec!["thought", "cell", "thought"]
        );
        assert_eq!(transcript[0]["text"], "one tail");
        assert_eq!(transcript[2]["text"], "two more");
        assert_ne!(transcript[0]["id"], transcript[2]["id"]);
    }

    #[test]
    fn reasoning_seconds_follow_live_elapsed_and_the_final_duration() {
        let mut transcript = Vec::new();
        let mut thought = None;
        let mut reasoning_run = None;
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 1, "attempt": 1, "text": "think", "elapsed_ms": 250}),
        );
        assert_eq!(transcript[0]["seconds"], 0.25);
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 1, "attempt": 1, "text": " more", "elapsed_ms": 1400}),
        );
        assert_eq!(transcript[0]["seconds"], 1.4);
        apply_reasoning_finished(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 1, "attempt": 1, "seconds": 1.75}),
        );
        assert_eq!(transcript[0]["seconds"], 1.75);
        assert!(thought.is_none());
        assert!(reasoning_run.is_none());
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 1, "attempt": 1, "text": "new", "elapsed_ms": 100}),
        );
        assert_eq!(transcript.len(), 2);
        assert_eq!(transcript[1]["seconds"], 0.1);
    }

    #[test]
    fn reasoning_without_timing_omits_seconds() {
        let mut transcript = Vec::new();
        let mut thought = None;
        let mut reasoning_run = None;
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 1, "attempt": 1, "text": "think"}),
        );
        assert!(
            transcript[0].get("seconds").is_none(),
            "a stream with no clock reading must not claim 0.0s"
        );
        apply_reasoning_delta(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 1, "attempt": 1, "text": " more", "elapsed_ms": 250}),
        );
        assert_eq!(transcript[0]["seconds"], 0.25);
        apply_reasoning_finished(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({"run": "r1", "call": 1, "attempt": 1}),
        );
        assert_eq!(
            transcript[0]["seconds"], 0.25,
            "a finished event without a duration keeps the last measured one"
        );
        apply_reasoning_block(
            &mut transcript,
            &mut thought,
            &mut reasoning_run,
            &json!({
                "run": "r2",
                "call": 1,
                "attempt": 1,
                "kind": "thinking",
                "displayable": false
            }),
        );
        assert!(
            transcript[1].get("seconds").is_none(),
            "an opaque block with no timing must not claim 0.0s"
        );
    }

    #[test]
    fn visibility_projections_hide_restore_fork_and_target_messages() {
        let mut transcript = vec![
            json!({"type": "user", "id": "u1", "text": "kept"}),
            json!({"type": "say", "id": "s1", "text": "hidden"}),
            json!({"type": "user", "id": "u2", "text": "hidden two"}),
        ];
        let snapshot = json!({"transcript": transcript});
        assert_eq!(rewind_targets(&snapshot).len(), 3);
        let forked = fork_transcript(&transcript, 1);
        assert_eq!(forked.len(), 2);
        let mut hidden = Vec::new();
        hide_rewound_suffix(&mut transcript, &mut hidden, 1);
        assert_eq!(transcript.len(), 1);
        assert_eq!(hidden.len(), 2);
        let mut note_id = Some(String::from("rewind-1"));
        let mut hidden_count = 2;
        transcript.push(json!({"type": "note", "id": "rewind-1", "text": "rewound"}));
        restore_rewound_suffix(
            &mut transcript,
            &mut hidden,
            &mut note_id,
            &mut hidden_count,
        );
        assert_eq!(transcript.len(), 3);
        assert_eq!(hidden.len(), 0);
        assert!(note_id.is_none());
        assert_eq!(hidden_count, 0);
    }
}
