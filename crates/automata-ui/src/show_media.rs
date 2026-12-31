// SPDX-License-Identifier: MIT OR Apache-2.0
//! Typed media references for `show_kind: image` and `show_kind: video`.

use serde_json::Value;

/// Where a media payload comes from. Only session attachments or workspace
/// relative paths are accepted; remote URLs are refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaSource {
    Attachment(String),
    Path(String),
}

impl MediaSource {
    /// Human-readable source label used in terminal fallbacks and UI states.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Attachment(id) => format!("attachment:{id}"),
            Self::Path(path) => format!("path:{path}"),
        }
    }
}

/// Validated image show value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageShow {
    pub source: MediaSource,
    pub alt: String,
    pub caption: String,
    pub mime: String,
    pub width: Option<u64>,
    pub height: Option<u64>,
}

/// Validated video show value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoShow {
    pub source: MediaSource,
    pub caption: String,
    pub mime: String,
    pub duration_ms: Option<u64>,
    pub poster: Option<MediaSource>,
    pub poster_alt: String,
}

/// Parse and validate an image show value.
///
/// # Errors
///
/// Returns a human-readable reason when the source, MIME type or dimensions
/// are invalid.
pub fn parse_image(value: &Value) -> Result<ImageShow, String> {
    let object = value
        .as_object()
        .ok_or_else(|| String::from("image value must be an object"))?;
    let source = parse_source(object)?;
    let mime = resolve_mime(object, &source, MediaKind::Image)?;
    let width = bounded_dimension(object.get("width"), "width")?;
    let height = bounded_dimension(object.get("height"), "height")?;
    Ok(ImageShow {
        source,
        alt: clean_text(object.get("alt"), 300),
        caption: clean_text(object.get("caption"), 500),
        mime,
        width,
        height,
    })
}

/// Parse and validate a video show value.
///
/// # Errors
///
/// Returns a human-readable reason when the source, MIME type, duration or
/// poster reference are invalid.
pub fn parse_video(value: &Value) -> Result<VideoShow, String> {
    let object = value
        .as_object()
        .ok_or_else(|| String::from("video value must be an object"))?;
    let source = parse_source(object)?;
    let mime = resolve_mime(object, &source, MediaKind::Video)?;
    let duration_ms = match object.get("duration_ms") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => number
            .as_u64()
            .filter(|duration| *duration > 0 && *duration <= 7 * 24 * 60 * 60 * 1000)
            .map(Some)
            .ok_or_else(|| String::from("video duration_ms is out of range"))?,
        Some(_) => return Err(String::from("video duration_ms must be a number")),
    };
    let poster = parse_poster(object.get("poster"))?;
    let poster_alt = clean_text(object.get("poster_alt"), 300);
    Ok(VideoShow {
        source,
        caption: clean_text(object.get("caption"), 500),
        mime,
        duration_ms,
        poster,
        poster_alt,
    })
}

#[derive(Clone, Copy)]
enum MediaKind {
    Image,
    Video,
}

fn parse_source(object: &serde_json::Map<String, Value>) -> Result<MediaSource, String> {
    let attachment = object
        .get("attachment")
        .or_else(|| object.get("attachment_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let path = object
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match (attachment, path) {
        (Some(id), None) => {
            if id.len() > 128
                || !id
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
            {
                return Err(String::from("invalid attachment id"));
            }
            Ok(MediaSource::Attachment(id.to_owned()))
        }
        (None, Some(path)) => validate_path(path).map(|()| MediaSource::Path(path.to_owned())),
        (Some(_), Some(_)) => Err(String::from(
            "media source must name either attachment or path, not both",
        )),
        (None, None) => Err(String::from(
            "media source requires an attachment id or workspace-relative path",
        )),
    }
}

fn validate_path(path: &str) -> Result<(), String> {
    if path.len() > 512 {
        return Err(String::from("media path is too long"));
    }
    if path.starts_with('/') || path.starts_with('\\') || path.contains('\t') {
        return Err(String::from("media path must be workspace-relative"));
    }
    if path.contains("://") || path.contains('\\') || path.contains('\0') {
        return Err(String::from("media path must not be a URL or contain NUL"));
    }
    if path
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(String::from(
            "media path must not contain traversal segments",
        ));
    }
    if path.chars().any(char::is_control) {
        return Err(String::from("media path contains control characters"));
    }
    Ok(())
}

fn parse_poster(value: Option<&Value>) -> Result<Option<MediaSource>, String> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let mut object = serde_json::Map::new();
    match value {
        Value::Object(map) => {
            object.clone_from(map);
        }
        Value::String(text) if !text.trim().is_empty() => {
            let text = text.trim();
            if text.starts_with("att-") {
                object.insert(String::from("attachment"), Value::String(text.to_owned()));
            } else {
                object.insert(String::from("path"), Value::String(text.to_owned()));
            }
        }
        _ => {
            return Err(String::from(
                "video poster must be a path/attachment object",
            ));
        }
    }
    let source = parse_source(&object)?;
    resolve_mime(&object, &source, MediaKind::Image)?;
    Ok(Some(source))
}

fn resolve_mime(
    object: &serde_json::Map<String, Value>,
    source: &MediaSource,
    kind: MediaKind,
) -> Result<String, String> {
    let declared = object
        .get("mime")
        .and_then(Value::as_str)
        .map(|mime| mime.trim().to_ascii_lowercase())
        .filter(|mime| !mime.is_empty());
    let inferred = source
        .path()
        .and_then(|path| path.rsplit('.').next())
        .map(|ext| match ext.to_ascii_lowercase().as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "bmp" => "image/bmp",
            "mp4" => "video/mp4",
            "webm" => "video/webm",
            "ogv" | "ogg" => "video/ogg",
            _ => "",
        })
        .filter(|mime| !mime.is_empty())
        .map(str::to_owned);
    let mime = match (declared, inferred) {
        (Some(declared), Some(inferred)) if declared != inferred => {
            return Err(format!(
                "media MIME {declared} does not match file type {inferred}"
            ));
        }
        (Some(declared), _) | (None, Some(declared)) => declared,
        (None, None) => {
            return Err(String::from(
                "media source needs a supported image or video extension or MIME",
            ));
        }
    };
    let allowed = match kind {
        MediaKind::Image => matches!(
            mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
        ),
        MediaKind::Video => matches!(mime.as_str(), "video/mp4" | "video/webm" | "video/ogg"),
    };
    if !allowed {
        return Err(format!("unsupported media MIME {mime}"));
    }
    Ok(mime)
}

impl MediaSource {
    fn path(&self) -> Option<&str> {
        match self {
            Self::Path(path) => Some(path),
            Self::Attachment(_) => None,
        }
    }
}

fn bounded_dimension(value: Option<&Value>, name: &str) -> Result<Option<u64>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .filter(|dimension| *dimension > 0 && *dimension <= 100_000)
            .map(Some)
            .ok_or_else(|| format!("{name} is out of range")),
        Some(_) => Err(format!("{name} must be a number")),
    }
}

fn clean_text(value: Option<&Value>, limit: usize) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let cleaned: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= limit {
        collapsed
    } else {
        let mut clipped: String = collapsed.chars().take(limit.saturating_sub(3)).collect();
        clipped.push_str("...");
        clipped
    }
}

#[cfg(test)]
mod tests {
    use super::{MediaSource, parse_image, parse_video};
    use serde_json::json;

    #[test]
    fn parses_image_attachment_and_path_sources() {
        let attached = parse_image(&json!({
            "attachment": "att-123", "mime": "image/png",
            "alt": "Parser diagram", "width": 640, "height": 480
        }))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "attachment image"));
        assert_eq!(
            attached.source,
            MediaSource::Attachment(String::from("att-123"))
        );
        assert_eq!(attached.mime, "image/png");
        assert_eq!(attached.alt, "Parser diagram");
        let path = parse_image(&json!({"path": "assets/chart.webp"}))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "path image"));
        assert_eq!(path.mime, "image/webp");
    }

    #[test]
    fn parses_video_with_poster_and_rejects_unsafe_sources() {
        let video = parse_video(&json!({
            "path": "media/demo.mp4", "duration_ms": 2500,
            "poster": {"path": "media/poster.png"}, "caption": "Walkthrough"
        }))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "video"));
        assert_eq!(video.mime, "video/mp4");
        assert_eq!(
            video.poster,
            Some(MediaSource::Path(String::from("media/poster.png")))
        );
        assert!(parse_video(&json!({"path": "../secret.mp4"})).is_err());
        assert!(parse_video(&json!({"path": "https://evil/x.mp4"})).is_err());
        assert!(parse_video(&json!({"attachment": "../bad"})).is_err());
        assert!(parse_video(&json!({"path": "x.mp4", "mime": "video/webm"})).is_err());
        assert!(parse_image(&json!({"path": "x.svg"})).is_err());
        assert!(parse_image(&json!({"attachment": "att-1", "path": "x.png"})).is_err());
    }
}
