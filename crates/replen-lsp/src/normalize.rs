//! The one place LSP's zero-based positions become the surface's 1-based ones.
//!
//! LSP positions are zero-based line and character offsets; this harness's
//! surface is 1-based, as `lsp-mcp`'s is. The conversion happens in exactly one
//! module so it cannot be applied twice or forgotten in one result shape: every
//! method below takes an LSP payload and returns the surface's JSON, and no
//! other file adds or subtracts one to a line.
//!
//! `file://` URIs are translated to workspace-relative paths here too. A path
//! outside the workspace keeps its absolute form, because a definition in a
//! system header is a real answer and hiding it would be a lie about the
//! navigation.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The `file://` URI of an absolute path.
///
/// Bytes that are not unreserved are percent-encoded. A test fixture's path is
/// plain ASCII, and a real workspace may hold a space or a non-ASCII name; both
/// survive the round trip.
#[must_use]
pub(crate) fn file_uri(path: &Path) -> String {
    let mut encoded = String::new();
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    format!("file://{encoded}")
}

/// The path a `file://` URI names, when it is one this host can read.
#[must_use]
pub(crate) fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let mut bytes = Vec::with_capacity(rest.len());
    let mut characters = rest.bytes();
    while let Some(byte) = characters.next() {
        if byte == b'%' {
            let high = characters.next()?;
            let low = characters.next()?;
            let text = String::from_utf8(vec![high, low]).ok()?;
            bytes.push(u8::from_str_radix(&text, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    Some(PathBuf::from(text))
}

/// A path relative to `root` with forward slashes, or absolute when outside.
#[must_use]
pub(crate) fn path_text(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let mut text = String::new();
    for component in relative.components() {
        if matches!(component, std::path::Component::RootDir) {
            text.push('/');
            continue;
        }
        if !text.is_empty() && !text.ends_with('/') {
            text.push('/');
        }
        text.push_str(&component.as_os_str().to_string_lossy());
    }
    text
}

/// The 1-based surface range of an LSP range object.
#[must_use]
pub(crate) fn range_json(range: &Value) -> Value {
    let start = range.get("start");
    let end = range.get("end");
    json!({
        "line": one_based(start.and_then(|value| value.get("line"))),
        "character": one_based(start.and_then(|value| value.get("character"))),
        "end_line": one_based(end.and_then(|value| value.get("line"))),
        "end_character": one_based(end.and_then(|value| value.get("character"))),
    })
}

/// One LSP zero-based number as the surface's 1-based number.
fn one_based(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_u64)
        .map_or(1, |value| value.saturating_add(1))
}

/// One location, whether the server answered a `Location` or a `LocationLink`.
#[must_use]
pub(crate) fn location_json(root: &Path, location: &Value) -> Option<Value> {
    let uri = location
        .get("uri")
        .or_else(|| location.get("targetUri"))
        .and_then(Value::as_str)?;
    let path = uri_to_path(uri)?;
    let range = location
        .get("range")
        .or_else(|| location.get("targetSelectionRange"))
        .or_else(|| location.get("targetRange"))?;
    let mut value = range_json(range);
    if let Some(object) = value.as_object_mut() {
        object.insert("path".to_owned(), json!(path_text(root, &path)));
        object.insert("uri".to_owned(), json!(uri));
    }
    Some(value)
}

/// Every location a definition/reference/implementation answer holds.
#[must_use]
pub(crate) fn locations_json(root: &Path, result: &Value) -> Vec<Value> {
    match result {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| location_json(root, item))
            .collect(),
        Value::Null => Vec::new(),
        single => location_json(root, single).into_iter().collect(),
    }
}

/// One hover answer.
#[must_use]
pub(crate) fn hover_json(root: &Path, result: &Value) -> Value {
    let contents = result.get("contents").cloned().unwrap_or(Value::Null);
    let range = result.get("range").map_or(Value::Null, range_json);
    let _ = root;
    json!({"contents": contents, "range": range})
}

/// One document symbol, recursive.
#[must_use]
pub(crate) fn symbol_json(root: &Path, file: &Path, symbol: &Value) -> Value {
    let path = symbol
        .get("location")
        .and_then(|location| location.get("uri"))
        .and_then(Value::as_str)
        .and_then(uri_to_path);
    let location_range = symbol
        .get("location")
        .and_then(|location| location.get("range"));
    let range = symbol
        .get("range")
        .or(location_range)
        .map_or(Value::Null, range_json);
    let selection = symbol
        .get("selectionRange")
        .or(location_range)
        .map_or(Value::Null, range_json);
    let children: Vec<Value> = symbol
        .get("children")
        .and_then(Value::as_array)
        .map_or_default(|children| {
            children
                .iter()
                .map(|child| symbol_json(root, file, child))
                .collect()
        });
    json!({
        "name": symbol.get("name").cloned().unwrap_or(Value::Null),
        "kind": symbol.get("kind").cloned().unwrap_or(Value::Null),
        "detail": symbol.get("detail").cloned().unwrap_or(Value::Null),
        "deprecated": symbol.get("deprecated").cloned().unwrap_or(Value::Bool(false)),
        "path": path.as_deref().map_or_else(
            || path_text(root, file),
            |path| path_text(root, path),
        ),
        "range": range,
        "selection_range": selection,
        "children": children,
    })
}

/// One diagnostic, with its file's path and its 1-based range.
#[must_use]
pub(crate) fn diagnostic_json(root: &Path, uri: &str, diagnostic: &Value) -> Value {
    let path = uri_to_path(uri);
    let severity = match diagnostic.get("severity").and_then(Value::as_u64) {
        Some(1) => "error",
        Some(2) => "warning",
        Some(3) => "information",
        Some(4) => "hint",
        _ => "unknown",
    };
    json!({
        "path": path.as_deref().map_or_else(
            || uri.to_owned(),
            |path| path_text(root, path),
        ),
        "range": diagnostic.get("range").map_or(Value::Null, range_json),
        "severity": severity,
        "code": diagnostic.get("code").cloned().unwrap_or(Value::Null),
        "source": diagnostic.get("source").cloned().unwrap_or(Value::Null),
        "message": diagnostic.get("message").cloned().unwrap_or(Value::Null),
    })
}

/// One code action, with its edit's ranges converted.
#[must_use]
pub(crate) fn code_action_json(root: &Path, action: &Value) -> Value {
    json!({
        "title": action.get("title").cloned().unwrap_or(Value::Null),
        "kind": action.get("kind").cloned().unwrap_or(Value::Null),
        "is_preferred": action.get("isPreferred").cloned().unwrap_or(Value::Bool(false)),
        "command": action.get("command").cloned().unwrap_or(Value::Null),
        "edit": action.get("edit").map(|edit| workspace_edit_json(root, edit)),
        "data": action.get("data").cloned().unwrap_or(Value::Null),
    })
}

/// A workspace edit, as files and 1-based text edits.
#[must_use]
pub(crate) fn workspace_edit_json(root: &Path, edit: &Value) -> Value {
    let mut files: Vec<Value> = Vec::new();
    let mut push = |uri: &str, edits: &Value| {
        let Some(path) = uri_to_path(uri) else {
            return;
        };
        let edits: Vec<Value> = edits.as_array().map_or_default(|edits| {
            edits
                .iter()
                .map(|edit| {
                    json!({
                        "range": edit.get("range").map_or(Value::Null, range_json),
                        "new_text": edit.get("newText").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        });
        files.push(json!({
            "path": path_text(root, &path),
            "edits": edits,
        }));
    };
    if let Some(changes) = edit.get("changes").and_then(Value::as_object) {
        for (uri, edits) in changes {
            push(uri, edits);
        }
    }
    if let Some(changes) = edit.get("documentChanges").and_then(Value::as_array) {
        for change in changes {
            if let Some(document) = change
                .get("textDocument")
                .and_then(|value| value.get("uri"))
                && let Some(edits) = change.get("edits")
                && let Some(uri) = document.as_str()
            {
                push(uri, edits);
            }
        }
    }
    json!({"files": files})
}

/// One call-hierarchy item, with the `from`/`to` relation flattened.
#[must_use]
pub(crate) fn call_item_json(root: &Path, item: &Value, kind: &str) -> Value {
    let uri = item.get("uri").and_then(Value::as_str).unwrap_or_default();
    let path = uri_to_path(uri);
    let range = item
        .get("selectionRange")
        .or_else(|| item.get("range"))
        .map_or(Value::Null, range_json);
    json!({
        "relation": kind,
        "name": item.get("name").cloned().unwrap_or(Value::Null),
        "kind": item.get("kind").cloned().unwrap_or(Value::Null),
        "detail": item.get("detail").cloned().unwrap_or(Value::Null),
        "path": path.as_deref().map_or_else(
            || uri.to_owned(),
            |path| path_text(root, path),
        ),
        "range": range,
    })
}

/// The `fromRanges` a call-hierarchy edge carries, 1-based.
#[must_use]
pub(crate) fn call_ranges_json(edge: &Value) -> Vec<Value> {
    edge.get("fromRanges")
        .and_then(Value::as_array)
        .map_or_default(|ranges| ranges.iter().map(range_json).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    #[test]
    fn a_uri_round_trips_and_percent_encodes() {
        let path = Path::new("/tmp/a b/c.rs");
        let uri = file_uri(path);
        assert!(uri.starts_with("file:///tmp/a%20b/"), "{uri}");
        assert_eq!(uri_to_path(&uri), Some(path.to_path_buf()));
    }

    #[test]
    fn a_zero_based_range_is_one_based_at_the_surface() {
        let converted = range_json(&json!({
            "start": {"line": 0, "character": 2},
            "end": {"line": 4, "character": 7},
        }));
        assert_eq!(converted["line"], json!(1));
        assert_eq!(converted["character"], json!(3));
        assert_eq!(converted["end_line"], json!(5));
        assert_eq!(converted["end_character"], json!(8));
    }

    #[test]
    fn a_location_outside_the_root_keeps_its_absolute_path() {
        let converted = location_json(
            Path::new("/workspace"),
            &json!({
                "uri": "file:///usr/include/stdio.h",
                "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 5}},
            }),
        );
        assert_eq!(
            converted.as_ref().and_then(|value| value.get("path")),
            Some(&json!("/usr/include/stdio.h"))
        );
    }

    #[test]
    fn a_workspace_edit_becomes_files_and_edits() {
        let converted = workspace_edit_json(
            Path::new("/workspace"),
            &json!({
                "changes": {
                    "file:///workspace/src/main.rs": [
                        {
                            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}},
                            "newText": "renamed"
                        }
                    ]
                }
            }),
        );
        assert_eq!(converted["files"][0]["path"], json!("src/main.rs"));
        assert_eq!(
            converted["files"][0]["edits"][0]["range"]["character"],
            json!(1)
        );
        assert_eq!(
            converted["files"][0]["edits"][0]["new_text"],
            json!("renamed")
        );
    }
}
