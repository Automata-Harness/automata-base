//! Recorded HTTP, replayable with no socket.
//!
//! `SPEC.md` section 12 gives the integration gate network access through
//! cassettes. A cassette is a text file a human can read in a diff, because a
//! recording that nobody can review is a recording that quietly records the
//! wrong thing.
//!
//! # The format
//!
//! JSON lines: one object per line, one request and one response in it.
//!
//! ```text
//! # a comment line, which is not JSON and is skipped
//! {"key":"3a1f...","request":{"method":"POST","url":"https://api.example/v1/messages","body":"{\"model\":\"mock-1\"}"},"response":{"status":200,"headers":{"content-type":"application/json"},"body":"{\"id\":\"msg_1\"}"}}
//! ```
//!
//! Three properties are deliberate:
//!
//! - **One line per exchange**, so `git diff` shows a changed response as one
//!   changed line and not a reordered tree.
//! - **Keyed by a hash of the request** ([`RecordedRequest::key`]), so a
//!   recording finds its answer without the caller having to number anything.
//!   The key covers the method, the URL and the body and *not* the headers: a
//!   `Date` or an `Authorization` header must not change the key, or every
//!   recording would miss on the next run.
//! - **A miss is an error**, never an empty response. A cassette that silently
//!   returned nothing would turn a drifted recording into a passing test.
//!
//! [`Replay::finish`] closes the other half: a record that was never asked for
//! is drift too, and it fails. A recording that grows a stale line is a
//! recording that is no longer a recording of anything.

use core::fmt;
use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::replen_testkit::hash::hex64;

/// Why a cassette could not be read, found or trusted.
#[derive(Debug)]
pub enum CassetteError {
    /// A line is not a record.
    Parse {
        /// The 1-based line number.
        line: usize,
        /// What went wrong.
        message: String,
    },
    /// No record matches the request.
    Missing {
        /// The key that was looked for.
        key: String,
    },
    /// Two records carry the same key.
    Duplicate {
        /// The key.
        key: String,
    },
    /// Two different requests hash to the same key. Vanishingly unlikely, and
    /// refused rather than answered with the wrong response.
    Collision {
        /// The key.
        key: String,
    },
    /// A record was never asked for: the recording has drifted from the test.
    Unused {
        /// The keys, sorted.
        keys: Vec<String>,
    },
    /// The file could not be read or written.
    Io {
        /// The path.
        path: String,
        /// The message.
        message: String,
    },
}

impl fmt::Display for CassetteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse { line, message } => {
                write!(formatter, "cassette line {line} is not a record: {message}")
            }
            Self::Missing { key } => write!(formatter, "no recording for request key {key}"),
            Self::Duplicate { key } => write!(formatter, "two records carry key {key}"),
            Self::Collision { key } => {
                write!(formatter, "two different requests hash to key {key}")
            }
            Self::Unused { keys } => write!(
                formatter,
                "{} recorded request(s) were never replayed: {}",
                keys.len(),
                keys.join(", ")
            ),
            Self::Io { path, message } => write!(formatter, "{path}: {message}"),
        }
    }
}

impl std::error::Error for CassetteError {}

/// A recorded request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedRequest {
    /// The HTTP method, uppercase.
    pub method: String,
    /// The full URL.
    pub url: String,
    /// The body, as text.
    pub body: String,
}

impl RecordedRequest {
    /// A request.
    #[must_use]
    pub fn new(method: &str, url: &str, body: &str) -> Self {
        Self {
            method: method.to_owned(),
            url: url.to_owned(),
            body: body.to_owned(),
        }
    }

    /// The key this request is recorded under.
    ///
    /// FNV-1a over the method, the URL and the body, in that order, separated
    /// by newlines. Fixed width hexadecimal, so a diff shows one changed field.
    /// Headers are excluded on purpose; see the module docs.
    #[must_use]
    pub fn key(&self) -> String {
        let canonical = format!("{}\n{}\n{}", self.method, self.url, self.body);
        hex64(canonical.as_bytes())
    }
}

/// A recorded response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedResponse {
    /// The status.
    pub status: u16,
    /// The headers, sorted so the file is stable. A `BTreeMap`, not a
    /// `HashMap`: iteration order is part of the bytes on disk.
    pub headers: BTreeMap<String, String>,
    /// The body, as text.
    pub body: String,
}

impl RecordedResponse {
    /// A response with no headers.
    #[must_use]
    pub fn new(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: BTreeMap::new(),
            body: body.to_owned(),
        }
    }

    /// The same response, with a header added.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.insert(name.to_owned(), value.to_owned());
        self
    }
}

/// One recorded exchange.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The request's key, stored so a reader can find a line without hashing.
    pub key: String,
    /// The request.
    pub request: RecordedRequest,
    /// The response.
    pub response: RecordedResponse,
}

impl Record {
    /// Record an exchange, computing the key.
    #[must_use]
    pub fn new(request: RecordedRequest, response: RecordedResponse) -> Self {
        Self {
            key: request.key(),
            request,
            response,
        }
    }
}

/// A set of records, in file order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cassette {
    records: Vec<Record>,
}

impl Cassette {
    /// An empty cassette.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse JSON lines.
    ///
    /// Blank lines and lines whose first non-space character is `#` are
    /// skipped: a cassette is a file a human maintains, and a comment is the
    /// cheapest way to say which test recorded it.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Parse`] for a line that is not a record,
    /// [`CassetteError::Duplicate`] when two lines carry one key, and
    /// [`CassetteError::Collision`] when a stored key disagrees with its
    /// request or two different requests hash to one key.
    pub fn parse(text: &str) -> Result<Self, CassetteError> {
        let mut records = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let number = index.saturating_add(1);
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let record: Record =
                serde_json::from_str(trimmed).map_err(|error| CassetteError::Parse {
                    line: number,
                    message: error.to_string(),
                })?;
            records.push(record);
        }
        let cassette = Self { records };
        cassette.check_keys()?;
        Ok(cassette)
    }

    /// Read a cassette from `path`.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Io`] when the file cannot be read, plus every error
    /// [`Cassette::parse`] reports.
    pub fn load(path: &Path) -> Result<Self, CassetteError> {
        let text = std::fs::read_to_string(path).map_err(|error| CassetteError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        Self::parse(&text)
    }

    /// Render as JSON lines, one record per line, with a trailing newline.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Io`] when a record cannot be serialized; its path is
    /// `<memory>` because no file is involved yet.
    pub fn render(&self) -> Result<String, CassetteError> {
        let mut out = String::new();
        for record in &self.records {
            let line = serde_json::to_string(record).map_err(|error| CassetteError::Io {
                path: String::from("<memory>"),
                message: error.to_string(),
            })?;
            out.push_str(&line);
            out.push('\n');
        }
        Ok(out)
    }

    /// Write as JSON lines to `path`.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Io`] when the text cannot be rendered or the file
    /// cannot be written.
    pub fn save(&self, path: &Path) -> Result<(), CassetteError> {
        let text = self.render()?;
        std::fs::write(path, text).map_err(|error| CassetteError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })
    }

    /// Append an exchange.
    ///
    /// Refuses a duplicate key: a recording that answers one request twice
    /// would make the answer depend on file order, which is not a property a
    /// test should have.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Collision`] when the key is not the request's own, or
    /// when the key already names a different request;
    /// [`CassetteError::Duplicate`] when the same request is already recorded.
    pub fn record(&mut self, record: Record) -> Result<(), CassetteError> {
        if record.key != record.request.key() {
            return Err(CassetteError::Collision { key: record.key });
        }
        if let Some(existing) = self.records.iter().find(|held| held.key == record.key) {
            if existing.request != record.request {
                return Err(CassetteError::Collision {
                    key: record.key.clone(),
                });
            }
            return Err(CassetteError::Duplicate { key: record.key });
        }
        self.records.push(record);
        Ok(())
    }

    /// How many exchanges are recorded.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether it holds nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The records, in file order.
    #[must_use]
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// The record for `request`, if any.
    #[must_use]
    pub fn lookup(&self, request: &RecordedRequest) -> Option<&Record> {
        let key = request.key();
        self.records
            .iter()
            .find(|record| record.key == key && &record.request == request)
    }

    /// Start a replay over this cassette.
    #[must_use]
    pub const fn replay(&self) -> Replay<'_> {
        Replay {
            cassette: self,
            used: BTreeMap::new(),
        }
    }

    fn check_keys(&self) -> Result<(), CassetteError> {
        let mut seen: BTreeMap<&str, &RecordedRequest> = BTreeMap::new();
        for record in &self.records {
            let computed = record.request.key();
            if computed != record.key {
                // The stored key is not the request's key: the file was edited
                // by hand and the two halves disagree.
                return Err(CassetteError::Collision {
                    key: record.key.clone(),
                });
            }
            if let Some(previous) = seen.insert(&record.key, &record.request) {
                if *previous != record.request {
                    return Err(CassetteError::Collision {
                        key: record.key.clone(),
                    });
                }
                return Err(CassetteError::Duplicate {
                    key: record.key.clone(),
                });
            }
        }
        Ok(())
    }
}

/// A cassette plus the count of what has been asked of it.
#[derive(Debug)]
pub struct Replay<'a> {
    cassette: &'a Cassette,
    used: BTreeMap<String, u64>,
}

impl<'a> Replay<'a> {
    /// The recorded response for `request`.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Missing`] when no record matches the request.
    pub fn respond(
        &mut self,
        request: &RecordedRequest,
    ) -> Result<&'a RecordedResponse, CassetteError> {
        let key = request.key();
        let found = self
            .cassette
            .records
            .iter()
            .find(|record| record.key == key && &record.request == request)
            .ok_or_else(|| CassetteError::Missing { key: key.clone() })?;
        let count = self.used.entry(key).or_insert(0);
        *count = count.saturating_add(1);
        Ok(&found.response)
    }

    /// How often `request` was replayed.
    #[must_use]
    pub fn hits(&self, request: &RecordedRequest) -> u64 {
        self.used.get(&request.key()).copied().unwrap_or(0)
    }

    /// Assert that every record was used.
    ///
    /// The half of the contract that catches a stale recording: a record nobody
    /// asks for is a record of behaviour that no longer happens.
    ///
    /// # Errors
    ///
    /// [`CassetteError::Unused`] with the keys of every record never replayed.
    pub fn finish(self) -> Result<(), CassetteError> {
        let unused: Vec<String> = self
            .cassette
            .records
            .iter()
            .filter(|record| !self.used.contains_key(&record.key))
            .map(|record| record.key.clone())
            .collect();
        if unused.is_empty() {
            return Ok(());
        }
        Err(CassetteError::Unused { keys: unused })
    }
}

#[cfg(test)]
mod tests {
    use super::{Cassette, CassetteError, Record, RecordedRequest, RecordedResponse, Replay};

    fn exchange(url: &str, body: &str, answer: &str) -> Record {
        Record::new(
            RecordedRequest::new("POST", url, body),
            RecordedResponse::new(200, answer),
        )
    }

    #[test]
    fn the_key_covers_the_method_the_url_and_the_body_only()
    -> Result<(), Box<dyn std::error::Error>> {
        let request = RecordedRequest::new("POST", "https://api.example/v1", "{\"a\":1}");
        let other_body = RecordedRequest::new("POST", "https://api.example/v1", "{\"a\":2}");
        let other_method = RecordedRequest::new("GET", "https://api.example/v1", "{\"a\":1}");
        assert_eq!(request.key(), request.key());
        assert_eq!(request.key().len(), 16);
        assert_ne!(request.key(), other_body.key());
        assert_ne!(request.key(), other_method.key());
        Ok(())
    }

    #[test]
    fn render_and_parse_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let mut cassette = Cassette::new();
        cassette.record(exchange("https://api.example/v1", "{}", "{\"id\":1}"))?;
        cassette.record(exchange(
            "https://api.example/v1",
            "{\"b\":2}",
            "{\"id\":2}",
        ))?;
        let text = cassette.render()?;
        assert_eq!(text.lines().count(), 2, "one line per exchange");
        let parsed = Cassette::parse(&text)?;
        assert_eq!(parsed, cassette);
        Ok(())
    }

    #[test]
    fn comments_and_blank_lines_are_skipped() -> Result<(), Box<dyn std::error::Error>> {
        let mut cassette = Cassette::new();
        cassette.record(exchange("https://api.example/v1", "{}", "{}"))?;
        let text = format!(
            "# recorded by the conformance suite\n\n{}\n\n",
            cassette.render()?
        );
        let parsed = Cassette::parse(&text)?;
        assert_eq!(parsed.len(), 1);
        Ok(())
    }

    #[test]
    fn a_miss_is_an_error_not_an_empty_answer() -> Result<(), Box<dyn std::error::Error>> {
        let mut cassette = Cassette::new();
        cassette.record(exchange("https://api.example/v1", "{}", "{}"))?;
        let mut replay = cassette.replay();
        let asked = RecordedRequest::new("POST", "https://api.example/v1", "{\"unseen\":true}");
        let error = replay.respond(&asked).err();
        assert!(
            matches!(error, Some(CassetteError::Missing { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_replayed_record_is_answered_and_counted() -> Result<(), Box<dyn std::error::Error>> {
        let mut cassette = Cassette::new();
        cassette.record(exchange("https://api.example/v1", "{}", "{\"id\":1}"))?;
        let asked = RecordedRequest::new("POST", "https://api.example/v1", "{}");
        let mut replay = cassette.replay();
        let response = replay.respond(&asked)?;
        assert_eq!(response.body, "{\"id\":1}");
        let again = replay.respond(&asked)?;
        assert_eq!(again.status, 200);
        assert_eq!(replay.hits(&asked), 2);
        replay.finish()?;
        Ok(())
    }

    #[test]
    fn an_unused_record_fails_the_replay() -> Result<(), Box<dyn std::error::Error>> {
        let mut cassette = Cassette::new();
        cassette.record(exchange("https://api.example/v1", "{}", "{}"))?;
        cassette.record(exchange("https://api.example/v1", "{\"b\":2}", "{}"))?;
        let mut replay = cassette.replay();
        replay.respond(&RecordedRequest::new(
            "POST",
            "https://api.example/v1",
            "{}",
        ))?;
        let error = replay.finish().err();
        assert!(
            matches!(error, Some(CassetteError::Unused { ref keys }) if keys.len() == 1),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_duplicate_key_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let mut cassette = Cassette::new();
        cassette.record(exchange("https://api.example/v1", "{}", "{}"))?;
        let error = cassette
            .record(exchange("https://api.example/v1", "{}", "{\"other\":1}"))
            .err();
        assert!(
            matches!(error, Some(CassetteError::Duplicate { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_record_whose_key_disagrees_with_its_request_is_refused() {
        // `Record`'s fields are public so a hand-written cassette can be read;
        // that also means an in-memory record can carry a stale key. Recording
        // it must refuse rather than file a response under a key no request
        // will ever compute.
        let mut record = exchange("https://api.example/v1", "{}", "{}");
        record.key = String::from("0000000000000000");
        let mut cassette = Cassette::new();
        let error = cassette.record(record).err();
        assert!(
            matches!(error, Some(CassetteError::Collision { .. })),
            "a record whose key is not its request's key must be refused: {error:?}"
        );
        assert!(cassette.is_empty(), "the refused record must not be filed");
    }

    #[test]
    fn lookup_finds_only_the_exact_request() -> Result<(), Box<dyn std::error::Error>> {
        let mut cassette = Cassette::new();
        cassette.record(exchange("https://api.example/v1", "{}", "{\"id\":1}"))?;
        let found = cassette.lookup(&RecordedRequest::new(
            "POST",
            "https://api.example/v1",
            "{}",
        ));
        assert_eq!(
            found.map(|record| record.response.body.as_str()),
            Some("{\"id\":1}")
        );

        let absent = cassette.lookup(&RecordedRequest::new(
            "POST",
            "https://api.example/v1",
            "{\"other\":true}",
        ));
        assert!(absent.is_none(), "a different body is a different request");
        Ok(())
    }

    #[test]
    fn a_hand_edited_key_is_refused_at_parse() -> Result<(), Box<dyn std::error::Error>> {
        let mut cassette = Cassette::new();
        cassette.record(exchange("https://api.example/v1", "{}", "{}"))?;
        let text = cassette.render()?;
        let tampered = text.replace(&cassette.records()[0].key, "0000000000000000");
        let error = Cassette::parse(&tampered).err();
        assert!(
            matches!(error, Some(CassetteError::Collision { .. })),
            "a stored key that does not hash its request is a broken file: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_bad_line_names_itself() {
        let error = Cassette::parse("{not json}\n").err();
        assert!(
            matches!(error, Some(CassetteError::Parse { line: 1, .. })),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_replay_is_debug() -> Result<(), Box<dyn std::error::Error>> {
        let cassette = Cassette::new();
        let replay: Replay<'_> = cassette.replay();
        assert!(format!("{replay:?}").contains("Replay"));
        Ok(())
    }
}
