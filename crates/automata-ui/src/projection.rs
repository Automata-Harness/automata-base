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

/// Fold one live reasoning delta into a single thought block for a run.
pub fn apply_reasoning_delta(
    transcript: &mut Vec<Value>,
    thought_block: &mut Option<usize>,
    reasoning_run: &mut Option<String>,
    data: &Value,
) {
    let text = data.get("text").and_then(Value::as_str).unwrap_or("");
    if text.is_empty() {
        return;
    }
    let run = data.get("run").and_then(Value::as_str).map(str::to_owned);
    if run != *reasoning_run {
        reasoning_run.clone_from(&run);
        *thought_block = None;
    }
    if let Some(index) = *thought_block {
        if let Some(block) = transcript.get_mut(index) {
            let old = block.get("text").and_then(Value::as_str).unwrap_or("");
            block["text"] = json!(format!("{old}{text}"));
        }
        return;
    }
    let index = transcript.len();
    let id = run.as_deref().map_or_else(
        || String::from("thought-live"),
        |run| format!("thought-{run}"),
    );
    transcript.push(json!({
        "type": "thought",
        "id": id,
        "seconds": 0.0,
        "text": text,
    }));
    *thought_block = Some(index);
}

/// Project an opaque/encrypted reasoning block as an unavailable thought block.
pub fn apply_reasoning_block(
    transcript: &mut Vec<Value>,
    thought_block: Option<usize>,
    reasoning_run: &Option<String>,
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
    let run = data.get("run").and_then(Value::as_str).map(str::to_owned);
    if thought_block.is_some() && *reasoning_run == run {
        return;
    }
    let id = run.as_deref().map_or_else(
        || String::from("thought-unavailable"),
        |run| format!("thought-{run}-unavailable"),
    );
    transcript.push(json!({
        "type": "thought",
        "id": id,
        "kind": kind,
        "unavailable": true,
        "seconds": 0.0,
        "text": "",
    }));
}

/// Replace an open raw JSON say block with the authoritative closing display.
pub fn apply_closing_display(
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
        apply_reasoning_delta, fork_transcript, hide_rewound_suffix, restore_rewound_suffix,
        rewind_targets,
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
            thought,
            &reasoning_run,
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
