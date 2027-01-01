//! The three keyless sources: arXiv, Crossref and `OpenAlex`.
//!
//! None of them needs a key, an account or a quota, which is why the crate can
//! be reached from a cell without a secret to distribute. Each one is asked only
//! for the fields this crate reports (`select=` on Crossref and `OpenAlex`), so a
//! response is kilobytes rather than the full record.
//!
//! # A failing source is named, never silent
//!
//! A source that fails does not fail the call: the answer names it in
//! `degraded` and returns what the other sources said. Only when every selected
//! source fails does a search return an error, because an empty list from a dead
//! source must never read as "nothing was published on this". The reason is
//! typed - a [`ResearchError`] per source - so a caller can tell a timeout from
//! a throttled source from a 404.
//!
//! # A 2xx is not an answer
//!
//! A source can answer `200` with something that is not its shape: `OpenAlex`
//! replies `{"error": "Rate limit exceeded"}` to a throttled client, arXiv
//! serves an HTML maintenance page. Neither is a list of zero works, and reading
//! one as such would report "nothing was published" for a source that never said
//! it. Each source's shape is therefore required on every path - Crossref's
//! `message.items` for a search and its `message.title` for one work,
//! `OpenAlex`'s `results` array for a list and its `id`/`display_name` for one
//! work, arXiv's `<feed>` element - and its absence is a typed
//! [`ResearchError::Unavailable`], which the search reports in `degraded`.
//! [`ResearchError::NotFound`] is reserved for a 404, or for a source that
//! answered in its own shape and had nothing under the identifier.
//!
//! # A 2xx in the right shape is still not a work per element
//!
//! The container check is only half the rule. Every source can answer a
//! container of the right shape whose *elements* are not works, and the rule is
//! applied at both levels:
//!
//! - Crossref's search projects through `crossref_work`, which drops an item
//!   with no title or with no identifier, and a `get` requires `message.title`
//!   before projecting at all, so a throttled `message` that is a string never
//!   becomes a record;
//! - `OpenAlex`'s search projects through `openalex_work`, which requires a
//!   `display_name` and an `id` starting with `W`, and a `get` requires both
//!   before projecting, so `{"error": ...}` never becomes a work;
//! - arXiv was the one that only checked its container. A feed's entries were
//!   projected as works, and the API answers an id it cannot parse with a `200`
//!   feed whose only entry is an **error**: `<title>Error</title>` and an id
//!   under `/api/errors#`. That became a work titled `Error` with the id
//!   `arxiv:errors#incorrect_id_format_for_not-an-id`, and `get` with `keep`
//!   stored it. An entry is a work now only when its id passes
//!   `is_arxiv_id` - the same grammar [`Identifier::parse`] applies - so an
//!   entry is a result exactly when the identifier it carries could have been
//!   asked for.
//!
//! # The one rate limit
//!
//! arXiv asks for no more than one request every three seconds, and this crate
//! respects it by **not sending** a request that would break it, not by sleeping
//! through the interval. A search or a `get` inside the window reports arXiv as
//! degraded with the wait that remains; the other sources still answer. The
//! window is measured on a monotonic clock and checked under one lock, so two
//! concurrent searches cannot both pass it.
//!
//! # No key
//!
//! `OpenAlex`'s keyless tier shares a small daily budget per network address, so a
//! throttled `OpenAlex` is reported as degraded rather than retried. The reference
//! server's optional `--openalex-key-file` is not taken: a key is a configuration
//! surface this item does not own, and the source answers without one.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::replen_research::error::ResearchError;
use crate::replen_research::http::{Fetcher, encode_component, encode_path};
use crate::replen_research::work::{
    Identifier, Work, collapse, is_arxiv_id, now_rfc3339, strip_arxiv_version, strip_markup,
};

/// The Crossref source name.
pub const CROSSREF: &str = "crossref";
/// The `OpenAlex` source name.
pub const OPENALEX: &str = "openalex";
/// The arXiv source name.
pub const ARXIV: &str = "arxiv";

/// The Crossref API root.
pub const CROSSREF_BASE: &str = "https://api.crossref.org";
/// The `OpenAlex` API root.
pub const OPENALEX_BASE: &str = "https://api.openalex.org";
/// The arXiv API root. `export.arxiv.org` is the host arXiv sets aside for
/// programmatic access; the interactive host is never used.
pub const ARXIV_BASE: &str = "https://export.arxiv.org/api/query";

/// The host each source is reached at, for the client's allowlist.
pub const CROSSREF_HOST: &str = "api.crossref.org";
/// The `OpenAlex` host.
pub const OPENALEX_HOST: &str = "api.openalex.org";
/// The arXiv host.
pub const ARXIV_HOST: &str = "export.arxiv.org";

/// The most works one call may ask for.
pub const MAX_LIMIT: usize = 50;

/// The interval arXiv asks clients to keep between requests.
pub const ARXIV_INTERVAL: Duration = Duration::from_secs(3);

/// The fields this crate reads from a Crossref work.
const CROSSREF_SELECT: &str =
    "DOI,title,author,container-title,issued,type,abstract,is-referenced-by-count,URL";
/// The fields this crate reads from an `OpenAlex` work.
const OPENALEX_SELECT: &str = "id,doi,display_name,publication_year,type,authorships,primary_location,cited_by_count,abstract_inverted_index";

/// Which sources a search asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every keyless source.
    All,
    /// Crossref only.
    Crossref,
    /// `OpenAlex` only.
    OpenAlex,
    /// arXiv only.
    Arxiv,
}

impl Scope {
    /// Parses a caller-supplied scope name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "all" | "papers" => Some(Self::All),
            "crossref" => Some(Self::Crossref),
            "openalex" => Some(Self::OpenAlex),
            "arxiv" => Some(Self::Arxiv),
            _ => None,
        }
    }

    /// The sources this scope asks, in report order.
    #[must_use]
    pub const fn names(self) -> &'static [&'static str] {
        match self {
            Self::All => &[CROSSREF, OPENALEX, ARXIV],
            Self::Crossref => &[CROSSREF],
            Self::OpenAlex => &[OPENALEX],
            Self::Arxiv => &[ARXIV],
        }
    }

    /// The stable name used in payloads.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Crossref => "crossref",
            Self::OpenAlex => "openalex",
            Self::Arxiv => "arxiv",
        }
    }
}

/// Why a citation walk was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Works that cite the anchor.
    CitedBy,
    /// Works the anchor cites.
    References,
}

impl Direction {
    /// Parses a caller-supplied direction.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "cited_by" | "cited-by" | "citing" => Some(Self::CitedBy),
            "references" | "cited" => Some(Self::References),
            _ => None,
        }
    }

    /// The stable name used in payloads.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CitedBy => "cited_by",
            Self::References => "references",
        }
    }
}

/// One source that did not answer, and why.
#[derive(Clone, Debug)]
pub struct Degraded {
    /// The source name (`crossref`, `openalex`, `arxiv`).
    pub source: &'static str,
    /// The typed reason.
    pub error: ResearchError,
}

/// The answer to one search: the merged works, who answered, and who did not.
#[derive(Clone, Debug, Default)]
pub struct SearchOutcome {
    /// Merged, de-duplicated works in rank order.
    pub works: Vec<Work>,
    /// The sources that answered.
    pub answered: Vec<&'static str>,
    /// The sources that failed, with the reason.
    pub degraded: Vec<Degraded>,
}

/// The answer to one citation walk.
#[derive(Clone, Debug)]
pub struct CitationOutcome {
    /// The works in the requested direction.
    pub works: Vec<Work>,
    /// The anchor in `OpenAlex` form (`W...`).
    pub anchor: String,
    /// The anchor's total citation count, when the source reports one.
    pub total: Option<u64>,
}

/// One monotonic window, checked and recorded under one lock.
///
/// The check is a pure function of the instant it is given, so a test drives it
/// with two instants instead of sleeping. Production passes `Instant::now()`.
#[derive(Debug)]
pub struct RateLimit {
    interval: Duration,
    last: Mutex<Option<Instant>>,
}

impl RateLimit {
    /// A window of `interval`, with nothing recorded yet.
    #[must_use]
    pub const fn new(interval: Duration) -> Self {
        Self {
            interval,
            last: Mutex::new(None),
        }
    }

    /// The window's width.
    #[must_use]
    pub const fn interval(&self) -> Duration {
        self.interval
    }

    /// Admits a request at `now`, or says how much longer to wait.
    ///
    /// # Errors
    ///
    /// The remaining wait when a request was admitted less than [`interval`]
    /// ago, and the whole interval when the lock was poisoned: a window whose
    /// state is unknown refuses rather than admits.
    ///
    /// [`interval`]: RateLimit::interval
    pub fn admit(&self, now: Instant) -> Result<(), Duration> {
        let Ok(mut last) = self.last.lock() else {
            return Err(self.interval);
        };
        if let Some(previous) = *last {
            let elapsed = now.saturating_duration_since(previous);
            if elapsed < self.interval {
                return Err(self.interval.saturating_sub(elapsed));
            }
        }
        *last = Some(now);
        Ok(())
    }
}

/// The three keyless sources over one transport.
#[derive(Clone)]
pub struct Sources {
    fetcher: Arc<dyn Fetcher>,
    arxiv_limit: Arc<RateLimit>,
}

impl Sources {
    /// Builds the sources over a transport, with arXiv's default window.
    #[must_use]
    pub fn new(fetcher: Arc<dyn Fetcher>) -> Self {
        Self {
            fetcher,
            arxiv_limit: Arc::new(RateLimit::new(ARXIV_INTERVAL)),
        }
    }

    /// Builds the sources with a different arXiv window.
    ///
    /// The seam a test uses: a suite that walks arXiv twice should not wait
    /// three real seconds, and a suite that proves the window must be able to
    /// choose it. Production uses [`Sources::new`].
    #[must_use]
    pub fn with_arxiv_interval(fetcher: Arc<dyn Fetcher>, interval: Duration) -> Self {
        Self {
            fetcher,
            arxiv_limit: Arc::new(RateLimit::new(interval)),
        }
    }

    /// Searches the selected sources concurrently and merges the answers.
    ///
    /// # Errors
    ///
    /// [`ResearchError::InvalidArgument`] when the query is empty, and
    /// [`ResearchError::Unavailable`] when every selected source failed. A
    /// partial failure is an `Ok` whose `degraded` names the sources that did
    /// not answer.
    pub fn search(
        &self,
        query: &str,
        scope: Scope,
        limit: usize,
    ) -> Result<SearchOutcome, ResearchError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(ResearchError::InvalidArgument {
                field: "query",
                detail: "the query is empty".to_owned(),
            });
        }
        let limit = limit.clamp(1, MAX_LIMIT);
        let names = scope.names();
        let outcomes: Vec<(&'static str, Result<Vec<Work>, ResearchError>)> =
            std::thread::scope(|scope| {
                names
                    .iter()
                    .map(|name| {
                        let name = *name;
                        let handle = scope.spawn(move || match name {
                            CROSSREF => self.crossref_search(query, limit),
                            OPENALEX => self.openalex_search(query, limit),
                            _ => self.arxiv_search(query, limit),
                        });
                        (name, handle)
                    })
                    .map(|(name, handle)| {
                        let result = handle.join().unwrap_or_else(|_| {
                            Err(ResearchError::Internal {
                                detail: format!("the {name} worker panicked"),
                            })
                        });
                        (name, result)
                    })
                    .collect()
            });

        let mut lists: Vec<(&'static str, Vec<Work>)> = Vec::new();
        let mut outcome = SearchOutcome::default();
        let mut failures = 0usize;
        for (name, result) in outcomes {
            match result {
                Ok(works) => {
                    outcome.answered.push(name);
                    lists.push((name, works));
                }
                Err(error) => {
                    failures += 1;
                    outcome.degraded.push(Degraded {
                        source: name,
                        error,
                    });
                }
            }
        }
        if failures == names.len() {
            let detail = outcome.degraded.first().map_or_else(
                || "no source answered".to_owned(),
                |degraded| degraded.error.to_string(),
            );
            return Err(ResearchError::Unavailable {
                source: names.join("+"),
                detail,
            });
        }
        outcome.works = interleave(&lists, limit);
        Ok(outcome)
    }

    /// Reads one work by identifier, asking the source that owns the identifier.
    ///
    /// # Errors
    ///
    /// [`ResearchError::NotFound`] when the owning source has no record under
    /// the identifier, and [`ResearchError::Unavailable`] when it cannot be
    /// reached.
    pub fn get(&self, id: &Identifier) -> Result<Work, ResearchError> {
        require_identifier(id)?;
        match id {
            Identifier::Doi(doi) => self.crossref_get(doi),
            Identifier::Arxiv(arxiv) => self.arxiv_get(arxiv),
            Identifier::OpenAlex(openalex) => self.openalex_get(openalex),
        }
    }

    /// Walks the citation graph around one work.
    ///
    /// # Errors
    ///
    /// [`ResearchError::NotFound`] when the anchor has no `OpenAlex` record, and
    /// [`ResearchError::Unavailable`] when `OpenAlex` cannot be reached.
    pub fn citations(
        &self,
        id: &Identifier,
        direction: Direction,
        limit: usize,
    ) -> Result<CitationOutcome, ResearchError> {
        let limit = limit.clamp(1, MAX_LIMIT);
        require_identifier(id)?;
        let anchor = self.resolve_openalex(id)?;
        match direction {
            Direction::CitedBy => {
                let url = openalex_url(&format!(
                    "/works?filter=cites:{anchor}&per-page={limit}&sort=cited_by_count:desc&select={OPENALEX_SELECT}"
                ));
                let value = self.get_json(&url, OPENALEX)?;
                let total = value
                    .get("meta")
                    .and_then(|meta| meta.get("count"))
                    .and_then(Value::as_u64);
                Ok(CitationOutcome {
                    works: openalex_results(&value)?,
                    anchor,
                    total,
                })
            }
            Direction::References => {
                let url = openalex_url(&format!(
                    "/works/{anchor}?select=referenced_works,cited_by_count"
                ));
                let value = self.get_json(&url, OPENALEX)?;
                let cited_by = value.get("cited_by_count").and_then(Value::as_u64);
                let mut ids: Vec<String> = referenced_works(&value)?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|url| url.rsplit('/').next().unwrap_or_default().to_owned())
                    .filter(|id| id.starts_with('W'))
                    .take(limit)
                    .collect();
                if ids.is_empty() {
                    return Ok(CitationOutcome {
                        works: Vec::new(),
                        anchor,
                        total: cited_by,
                    });
                }
                ids.dedup();
                let filter = ids.join("|");
                let url = openalex_url(&format!(
                    "/works?filter=openalex:{filter}&per-page={}&select={OPENALEX_SELECT}",
                    ids.len()
                ));
                let value = self.get_json(&url, OPENALEX)?;
                let mut works = openalex_results(&value)?;
                // The filter answers by id set, not by the anchor's reference
                // order, so re-order to what the anchor actually cites.
                works.sort_by_key(|work| {
                    work.openalex
                        .as_ref()
                        .and_then(|id| ids.iter().position(|candidate| candidate == id))
                        .unwrap_or(usize::MAX)
                });
                Ok(CitationOutcome {
                    works,
                    anchor,
                    total: cited_by,
                })
            }
        }
    }

    /// The `OpenAlex` work id an identifier resolves to.
    fn resolve_openalex(&self, id: &Identifier) -> Result<String, ResearchError> {
        let filter = match id {
            Identifier::OpenAlex(openalex) => return Ok(openalex.clone()),
            Identifier::Doi(doi) => format!("doi:{doi}"),
            Identifier::Arxiv(arxiv) => format!("doi:10.48550/arxiv.{arxiv}"),
        };
        let url = openalex_url(&format!(
            "/works?filter={}&per-page=1&select=id",
            encode_component(&filter)
        ));
        let value = self.get_json(&url, OPENALEX)?;
        let items = openalex_results_array(&value)?;
        let Some(first) = items.first() else {
            return Err(ResearchError::NotFound {
                detail: format!(
                    "{} has no OpenAlex record, so its citation graph cannot be walked",
                    id.canonical()
                ),
            });
        };
        first
            .get("id")
            .and_then(Value::as_str)
            .map(|url| url.rsplit('/').next().unwrap_or_default().to_owned())
            .filter(|id| id.starts_with('W'))
            .ok_or_else(|| ResearchError::Unavailable {
                source: OPENALEX.to_owned(),
                detail: "answered a result with no work id".to_owned(),
            })
    }

    /// Fetches a URL and parses it as JSON, mapping the status to a typed error.
    fn get_json(&self, url: &str, source: &str) -> Result<Value, ResearchError> {
        let response = self.fetcher.get(url, "application/json")?;
        match response.status {
            200..=299 => {
                serde_json::from_str(&response.body).map_err(|error| ResearchError::Unavailable {
                    source: source.to_owned(),
                    detail: format!("answered unparseable JSON: {error}"),
                })
            }
            404 => Err(ResearchError::NotFound {
                detail: format!("{source} has no record at this identifier"),
            }),
            _ => Err(response.unavailable(source)),
        }
    }

    /// Fetches a URL and returns its body, mapping the status to a typed error.
    fn get_text(&self, url: &str, source: &str, accept: &str) -> Result<String, ResearchError> {
        let response = self.fetcher.get(url, accept)?;
        match response.status {
            200..=299 => Ok(response.body),
            404 => Err(ResearchError::NotFound {
                detail: format!("{source} has no record at this identifier"),
            }),
            _ => Err(response.unavailable(source)),
        }
    }

    /// Refuses an arXiv request inside the source's window.
    fn arxiv_admit(&self) -> Result<(), ResearchError> {
        self.arxiv_limit
            .admit(Instant::now())
            .map_err(|remaining| ResearchError::Unavailable {
                source: ARXIV.to_owned(),
                detail: format!(
                    "arXiv allows one request every {} ms; wait another {} ms",
                    self.arxiv_limit.interval().as_millis(),
                    remaining.as_millis()
                ),
            })
    }

    fn crossref_search(&self, query: &str, limit: usize) -> Result<Vec<Work>, ResearchError> {
        let url = format!(
            "{CROSSREF_BASE}/works?query.bibliographic={}&rows={limit}&select={CROSSREF_SELECT}",
            encode_component(query)
        );
        let value = self.get_json(&url, CROSSREF)?;
        let items = value
            .get("message")
            .and_then(|message| message.get("items"))
            .and_then(Value::as_array)
            .ok_or_else(|| ResearchError::Unavailable {
                source: CROSSREF.to_owned(),
                detail: "answered no `message.items`".to_owned(),
            })?;
        Ok(items
            .iter()
            .filter_map(|item| crossref_work(item, None))
            .collect())
    }

    fn crossref_get(&self, doi: &str) -> Result<Work, ResearchError> {
        let url = format!("{CROSSREF_BASE}/works/{}", encode_path(doi));
        let value = self.get_json(&url, CROSSREF)?;
        let message = crossref_record(&value)?;
        crossref_work(message, Some(doi)).ok_or_else(|| ResearchError::Unavailable {
            source: CROSSREF.to_owned(),
            detail: format!("answered a record with no title for doi:{doi}"),
        })
    }

    fn openalex_search(&self, query: &str, limit: usize) -> Result<Vec<Work>, ResearchError> {
        let url = openalex_url(&format!(
            "/works?search={}&per-page={limit}&select={OPENALEX_SELECT}",
            encode_component(query)
        ));
        let value = self.get_json(&url, OPENALEX)?;
        openalex_results(&value)
    }

    fn openalex_get(&self, openalex: &str) -> Result<Work, ResearchError> {
        let url = openalex_url(&format!("/works/{openalex}?select={OPENALEX_SELECT}"));
        let value = self.get_json(&url, OPENALEX)?;
        openalex_record(&value)?;
        openalex_work(&value).ok_or_else(|| ResearchError::Unavailable {
            source: OPENALEX.to_owned(),
            detail: format!("answered a work record with no title for {openalex}"),
        })
    }

    fn arxiv_search(&self, query: &str, limit: usize) -> Result<Vec<Work>, ResearchError> {
        self.arxiv_admit()?;
        let url = format!(
            "{ARXIV_BASE}?search_query=all:%22{}%22&max_results={limit}",
            encode_component(query)
        );
        let body = self.get_text(&url, ARXIV, "application/atom+xml")?;
        arxiv_feed(&body)?;
        Ok(parse_arxiv_entries(&body))
    }

    fn arxiv_get(&self, arxiv: &str) -> Result<Work, ResearchError> {
        self.arxiv_admit()?;
        let url = format!("{ARXIV_BASE}?id_list={}", encode_component(arxiv));
        let body = self.get_text(&url, ARXIV, "application/atom+xml")?;
        arxiv_feed(&body)?;
        parse_arxiv_entries(&body)
            .into_iter()
            .next()
            .ok_or_else(|| ResearchError::NotFound {
                detail: format!("arxiv has no record for {arxiv}"),
            })
    }
}

/// Refuses an identifier the public enum can hold and `parse` never returns.
///
/// [`Identifier`] is a public enum, so [`Identifier::parse`] is not the only
/// door: `Identifier::Doi(String::new())` is a value a caller can build, and an
/// empty id used to become a request for the listing endpoint - `/works/` on
/// Crossref, `filter=doi:` on `OpenAlex` - rather than a refusal. The guard
/// lives here because the value never passes through the parser.
///
/// # Errors
///
/// [`ResearchError::InvalidArgument`] when the variant's id is empty.
fn require_identifier(id: &Identifier) -> Result<(), ResearchError> {
    let (name, value) = match id {
        Identifier::Doi(value) => ("doi", value),
        Identifier::Arxiv(value) => ("arxiv", value),
        Identifier::OpenAlex(value) => ("openalex", value),
    };
    if !value.trim().is_empty() {
        return Ok(());
    }
    Err(ResearchError::InvalidArgument {
        field: "id",
        detail: format!("the {name} identifier is empty"),
    })
}

/// Refuses a body that is not an Atom feed.
///
/// arXiv answers a maintenance window or a throttled client with `200` and an
/// HTML page. An Atom feed with no `<entry>` is a real answer - nothing matched -
/// and a body with no feed element at all is not, so it is a refusal rather than
/// an empty result. The same rule as Crossref's `message.items`: a 2xx that is
/// not the source's shape never reads as "nothing was published".
///
/// # Errors
///
/// [`ResearchError::Unavailable`] when the body carries no `<feed>` element.
fn arxiv_feed(body: &str) -> Result<(), ResearchError> {
    if body.contains("<feed") {
        return Ok(());
    }
    Err(ResearchError::Unavailable {
        source: ARXIV.to_owned(),
        detail: "answered something that is not an Atom feed".to_owned(),
    })
}

/// The URL of an `OpenAlex` endpoint.
fn openalex_url(path: &str) -> String {
    format!("{OPENALEX_BASE}{path}")
}

/// Merges source lists by rank, keeping the first occurrence of each work.
///
/// Position `p` of every list is offered before position `p + 1` of any, and a
/// work already merged is skipped. The loop ends when every list is exhausted,
/// not at the first position where nothing new was pushed: one source can rank a
/// work below a work the other source already had, and stopping there dropped
/// it. The reference's loop stopped on `!pushed`, which lost every work that sat
/// beyond such a position.
fn interleave(lists: &[(&'static str, Vec<Work>)], limit: usize) -> Vec<Work> {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut merged: Vec<Work> = Vec::new();
    let mut position = 0usize;
    loop {
        let mut exhausted = true;
        for (_, works) in lists {
            if position < works.len() {
                exhausted = false;
            }
            if let Some(work) = works.get(position)
                && seen.insert(dedupe_key(work))
            {
                merged.push(work.clone());
            }
        }
        if exhausted || merged.len() >= limit {
            break;
        }
        position += 1;
    }
    merged.truncate(limit);
    merged
}

/// The key two records are de-duplicated on: DOI, else arXiv id, else title+year.
fn dedupe_key(work: &Work) -> String {
    if let Some(doi) = &work.doi {
        return format!("doi:{}", doi.to_ascii_lowercase());
    }
    if let Some(arxiv) = &work.arxiv {
        return format!("arxiv:{arxiv}");
    }
    format!(
        "title:{}:{}",
        work.title.to_ascii_lowercase(),
        work.year.unwrap_or(0)
    )
}

/// The `message` of a Crossref answer, required to be a work record.
///
/// A 2xx is not a shape. Crossref answers a throttled client with
/// `200 {"status":"failed","message":"rate limited"}`, whose `message` is a
/// string; reading that as a record, finding no title and answering
/// [`ResearchError::NotFound`] would make a down source say "this paper does not
/// exist", which `error.rs` forbids. A real answer carries `message` as an
/// object with a `title` array. Anything else is the source failing, and only a
/// 404 is a not-found.
///
/// # Errors
///
/// [`ResearchError::Unavailable`] when `message` is absent, is not an object, or
/// carries no `title` array.
fn crossref_record(value: &Value) -> Result<&Value, ResearchError> {
    let unshaped = |detail: &str| ResearchError::Unavailable {
        source: CROSSREF.to_owned(),
        detail: detail.to_owned(),
    };
    let Some(message) = value.get("message").filter(|message| message.is_object()) else {
        return Err(unshaped("answered no `message` object"));
    };
    if message.get("title").and_then(Value::as_array).is_none() {
        return Err(unshaped("answered a `message` with no `title` array"));
    }
    Ok(message)
}

/// Projects one Crossref work.
///
/// `assume_doi` is the identifier a `get` asked for: a Crossref record that
/// omits the DOI field still belongs to the DOI that was requested. A search
/// passes `None`, and a record with no DOI, arXiv id or `OpenAlex` id is dropped
/// because it carries no identifier to cite.
fn crossref_work(item: &Value, assume_doi: Option<&str>) -> Option<Work> {
    let title = item
        .get("title")
        .and_then(Value::as_array)
        .and_then(|titles| titles.first())
        .and_then(Value::as_str)
        .map(collapse)
        .filter(|title| !title.is_empty())?;
    let doi = item
        .get("DOI")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| assume_doi.map(str::to_owned));
    let mut work = Work {
        title,
        authors: item
            .get("author")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |authors| {
                authors.iter().filter_map(author_name).collect()
            }),
        venue: item
            .get("container-title")
            .and_then(Value::as_array)
            .and_then(|venues| venues.first())
            .and_then(Value::as_str)
            .map(collapse)
            .filter(|venue| !venue.is_empty()),
        year: item
            .get("issued")
            .and_then(|issued| issued.get("date-parts"))
            .and_then(Value::as_array)
            .and_then(|parts| parts.first())
            .and_then(Value::as_array)
            .and_then(|parts| parts.first())
            .and_then(Value::as_u64)
            .and_then(|year| u32::try_from(year).ok()),
        kind: item.get("type").and_then(Value::as_str).map(str::to_owned),
        doi: doi.clone(),
        cited_by: item.get("is-referenced-by-count").and_then(Value::as_u64),
        abstract_text: item
            .get("abstract")
            .and_then(Value::as_str)
            .map(strip_markup)
            .filter(|text| !text.is_empty()),
        url: item
            .get("URL")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| doi.map(|doi| format!("https://doi.org/{doi}"))),
        source: CROSSREF.to_owned(),
        accessed_at: now_rfc3339(),
        ..Work::default()
    };
    work.canonicalise_id();
    (!work.id.is_empty()).then_some(work)
}

/// A Crossref author's display name.
fn author_name(author: &Value) -> Option<String> {
    if let Some(name) = author.get("name").and_then(Value::as_str) {
        return Some(collapse(name));
    }
    let given = author.get("given").and_then(Value::as_str);
    let family = author.get("family").and_then(Value::as_str);
    match (given, family) {
        (Some(given), Some(family)) => Some(collapse(&format!("{given} {family}"))),
        (None, Some(family)) => Some(collapse(family)),
        _ => None,
    }
}

/// The `results` array of an `OpenAlex` answer.
///
/// A 2xx is not a shape. `OpenAlex` answers a throttled request with
/// `200 {"error": "Rate limit exceeded"}`, which carries no `results`; reading
/// that as an empty list would report "nothing was published" for a source that
/// said nothing of the kind. The array's absence is a refusal, and an array that
/// is there and empty is the source answering that it has nothing.
///
/// # Errors
///
/// [`ResearchError::Unavailable`] when the answer carries no `results` array.
fn openalex_results_array(value: &Value) -> Result<&[Value], ResearchError> {
    value
        .get("results")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| ResearchError::Unavailable {
            source: OPENALEX.to_owned(),
            detail: "answered no `results` array".to_owned(),
        })
}

/// Projects an `OpenAlex` `results` array.
///
/// # Errors
///
/// The same refusal [`openalex_results_array`] gives: a 2xx without `results` is
/// not an empty result.
fn openalex_results(value: &Value) -> Result<Vec<Work>, ResearchError> {
    Ok(openalex_results_array(value)?
        .iter()
        .filter_map(openalex_work)
        .collect())
}

/// The shape of a single `OpenAlex` work record.
///
/// The same rule as [`openalex_results_array`], for the endpoint that answers one
/// work: `200 {"error": "Rate limit exceeded"}` carries neither `id` nor
/// `display_name`, and projecting it produced no work, which `get` answered as
/// [`ResearchError::NotFound`] - a throttled source claiming the paper does not
/// exist. Only a 404 is a not-found.
///
/// # Errors
///
/// [`ResearchError::Unavailable`] when the body carries no non-empty `id` and
/// `display_name`.
fn openalex_record(value: &Value) -> Result<(), ResearchError> {
    let shaped = value
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty())
        && value
            .get("display_name")
            .and_then(Value::as_str)
            .is_some_and(|name| !name.trim().is_empty());
    if shaped {
        return Ok(());
    }
    Err(ResearchError::Unavailable {
        source: OPENALEX.to_owned(),
        detail: "answered a body that is not a work record: no `id` and `display_name`".to_owned(),
    })
}

/// The `referenced_works` array of an `OpenAlex` work.
///
/// A missing array used to become an empty list, and an empty list is the answer
/// "this work cites nothing" - the nothing-published lie in the direction the
/// reference list reports. Only an array that is there and empty is that answer;
/// a throttled `200 {"error": ...}` carries none and is a refusal.
///
/// # Errors
///
/// [`ResearchError::Unavailable`] when the body carries no `referenced_works`
/// array.
fn referenced_works(value: &Value) -> Result<&[Value], ResearchError> {
    value
        .get("referenced_works")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| ResearchError::Unavailable {
            source: OPENALEX.to_owned(),
            detail: "answered no `referenced_works` array".to_owned(),
        })
}

/// Projects one `OpenAlex` work.
fn openalex_work(item: &Value) -> Option<Work> {
    let title = item
        .get("display_name")
        .and_then(Value::as_str)
        .map(collapse)
        .filter(|title| !title.is_empty())?;
    let openalex = item
        .get("id")
        .and_then(Value::as_str)
        .map(|url| url.rsplit('/').next().unwrap_or_default().to_owned())
        .filter(|id| id.starts_with('W'));
    let doi = item.get("doi").and_then(Value::as_str).map(|url| {
        url.trim_start_matches("https://doi.org/")
            .trim_start_matches("http://doi.org/")
            .to_owned()
    });
    let mut work = Work {
        title,
        authors: item
            .get("authorships")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |authorships| {
                authorships
                    .iter()
                    .filter_map(|authorship| {
                        authorship
                            .get("author")
                            .and_then(|author| author.get("display_name"))
                            .and_then(Value::as_str)
                            .map(collapse)
                    })
                    .collect()
            }),
        venue: item
            .get("primary_location")
            .and_then(|location| location.get("source"))
            .and_then(|source| source.get("display_name"))
            .and_then(Value::as_str)
            .map(collapse),
        year: item
            .get("publication_year")
            .and_then(Value::as_u64)
            .and_then(|year| u32::try_from(year).ok()),
        kind: item.get("type").and_then(Value::as_str).map(str::to_owned),
        doi,
        openalex,
        url: item
            .get("doi")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| item.get("id").and_then(Value::as_str).map(str::to_owned)),
        cited_by: item.get("cited_by_count").and_then(Value::as_u64),
        abstract_text: item
            .get("abstract_inverted_index")
            .and_then(inverted_abstract),
        source: OPENALEX.to_owned(),
        accessed_at: now_rfc3339(),
        ..Work::default()
    };
    work.canonicalise_id();
    (!work.id.is_empty()).then_some(work)
}

/// Rebuilds an abstract from `OpenAlex`'s inverted index.
fn inverted_abstract(index: &Value) -> Option<String> {
    let map = index.as_object()?;
    let mut positioned: Vec<(u64, &str)> = Vec::new();
    for (word, positions) in map {
        if let Some(positions) = positions.as_array() {
            for position in positions.iter().filter_map(Value::as_u64) {
                positioned.push((position, word.as_str()));
            }
        }
    }
    if positioned.is_empty() {
        return None;
    }
    positioned.sort_by_key(|(position, _)| *position);
    Some(collapse(
        &positioned
            .iter()
            .map(|(_, word)| *word)
            .collect::<Vec<_>>()
            .join(" "),
    ))
}

/// Extracts the `<entry>` blocks of an arXiv Atom response.
///
/// An entry is a work only when its id is an arXiv id. The feed check above
/// answers "this is the source's shape", which is not the same claim: the API
/// answers an id it cannot parse with a `200` feed whose only entry is an
/// error - `<title>Error</title>` and an id under `/api/errors#` - and every
/// entry in a feed was projected, so that became a work titled `Error` with the
/// id `arxiv:errors#incorrect_id_format_for_not-an-id`. `get` with `keep` stored
/// it. [`is_arxiv_id`] is the same rule [`Identifier::parse`] applies, so an
/// entry is a result exactly when the identifier it carries could have been
/// asked for.
fn parse_arxiv_entries(body: &str) -> Vec<Work> {
    let mut works = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("<entry>") {
        let after = &rest[start + "<entry>".len()..];
        let Some(end) = after.find("</entry>") else {
            break;
        };
        let entry = &after[..end];
        rest = &after[end + "</entry>".len()..];
        let Some(title) = entry_tag(entry, "title") else {
            continue;
        };
        // An entry with no id, or an id that is not an arXiv id, has no
        // identifier to cite, so it is not a result. Dropping it is what "every
        // item carries an identifier" means for the one source that can answer
        // with an entry that names no work.
        let Some(arxiv) = entry_arxiv_id(entry) else {
            continue;
        };
        let mut work = Work {
            title: collapse(&title),
            authors: entry_tags(entry, "name"),
            venue: Some("arXiv".to_owned()),
            year: entry_tag(entry, "published")
                .and_then(|date| date.get(..4).and_then(|year| year.parse::<u32>().ok())),
            kind: Some("preprint".to_owned()),
            arxiv: Some(arxiv.clone()),
            url: Some(format!("https://arxiv.org/abs/{arxiv}")),
            abstract_text: entry_tag(entry, "summary").map(|summary| collapse(&summary)),
            source: ARXIV.to_owned(),
            accessed_at: now_rfc3339(),
            ..Work::default()
        };
        work.canonicalise_id();
        works.push(work);
    }
    works
}

/// The arXiv id an entry carries, or `None` when it carries none.
///
/// The id is read after `/abs/` and not after the last slash: a legacy id puts
/// its archive in a path segment (`http://arxiv.org/abs/hep-th/9901001v1`), and
/// taking only the final segment would both lose the archive and make the id
/// fail [`is_arxiv_id`]. The version is stripped because it names the same
/// preprint.
fn entry_arxiv_id(entry: &str) -> Option<String> {
    let raw = entry_tag(entry, "id")?;
    let candidate = raw
        .split_once("/abs/")
        .map_or_else(|| raw.rsplit('/').next().unwrap_or_default(), |(_, id)| id);
    let id = strip_arxiv_version(candidate.trim());
    is_arxiv_id(&id).then_some(id)
}

/// The text of the first `<tag>...</tag>` in `xml`.
fn entry_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].to_owned())
}

/// The text of every `<tag>...</tag>` in `xml`.
fn entry_tags(xml: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut values = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let Some(end) = after.find(&close) else {
            break;
        };
        values.push(collapse(&after[..end]));
        rest = &after[end + close.len()..];
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_research::http::Answer;

    const CROSSREF_SEARCH: &str = r#"{"message":{"items":[
      {"DOI":"10.1145/2461912.2461949","title":["Two-layer sparse compression"],
       "author":[{"given":"Ladislav","family":"Kavan"},{"given":"Dan","family":"Gersho"}],
       "container-title":["ACM Transactions on Graphics"],"issued":{"date-parts":[[2012]]},
       "type":"journal-article","abstract":"<jats:p>We present a method.</jats:p>",
       "is-referenced-by-count":18,"URL":"https://doi.org/10.1145/2461912.2461949"}
    ]}}"#;

    const OPENALEX_SEARCH: &str = r#"{"meta":{"count":1},"results":[
      {"id":"https://openalex.org/W2038763636","doi":"https://doi.org/10.1145/2461912.2461949",
       "display_name":"Two-layer sparse compression","publication_year":2012,
       "type":"article","authorships":[{"author":{"display_name":"Ladislav Kavan"}}],
       "primary_location":{"source":{"display_name":"ACM Transactions on Graphics"}},
       "cited_by_count":18,
       "abstract_inverted_index":{"We":[0],"present":[1],"a":[2],"method.":[3]}}
    ]}"#;

    const ARXIV_SEARCH: &str = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom">
      <title>ArXiv Query</title>
      <entry>
        <id>http://arxiv.org/abs/2405.13364v2</id>
        <published>2024-05-22T00:00:00Z</published>
        <title>Order independent transparency, revisited</title>
        <summary>A survey of OIT.</summary>
        <author><name>Ada Lovelace</name></author>
        <author><name>Alan Turing</name></author>
      </entry>
    </feed>"#;

    /// A transport over canned responses, for these tests only.
    ///
    /// Routes are matched in order on a substring of the URL, so the most
    /// specific route is registered first. The `seen` log is what proves a
    /// request was *not* made.
    #[derive(Debug)]
    struct Canned {
        routes: Vec<(String, u16, String)>,
        seen: Mutex<Vec<String>>,
    }

    impl Canned {
        fn new() -> Self {
            Self {
                routes: Vec::new(),
                seen: Mutex::new(Vec::new()),
            }
        }

        fn route(mut self, needle: &str, status: u16, body: &str) -> Self {
            self.routes
                .push((needle.to_owned(), status, body.to_owned()));
            self
        }

        fn seen(&self) -> Vec<String> {
            self.seen
                .lock()
                .map_or_else(|_| Vec::new(), |seen| seen.clone())
        }
    }

    impl Fetcher for Canned {
        fn get(&self, url: &str, _accept: &str) -> Result<Answer, ResearchError> {
            if let Ok(mut seen) = self.seen.lock() {
                seen.push(url.to_owned());
            }
            for (needle, status, body) in &self.routes {
                if url.contains(needle) {
                    return Ok(Answer {
                        status: *status,
                        body: body.clone(),
                    });
                }
            }
            Err(ResearchError::Unavailable {
                source: url.to_owned(),
                detail: "no canned route matches this URL".to_owned(),
            })
        }
    }

    fn canned() -> Arc<Canned> {
        Arc::new(
            Canned::new()
                .route("query.bibliographic", 200, CROSSREF_SEARCH)
                .route("/works?", 200, OPENALEX_SEARCH)
                .route("export.arxiv.org", 200, ARXIV_SEARCH),
        )
    }

    fn sources() -> Sources {
        Sources::new(canned())
    }

    #[test]
    fn a_search_merges_every_source_and_deduplicates_on_doi()
    -> Result<(), Box<dyn std::error::Error>> {
        let outcome = sources().search("order independent transparency", Scope::All, 10)?;
        assert_eq!(outcome.answered, vec![CROSSREF, OPENALEX, ARXIV]);
        assert_eq!(outcome.degraded.len(), 0);
        // Crossref and OpenAlex report the same DOI, so it appears once.
        assert_eq!(outcome.works.len(), 2);
        assert_eq!(outcome.works[0].id, "doi:10.1145/2461912.2461949");
        assert_eq!(outcome.works[1].id, "arxiv:2405.13364");
        Ok(())
    }

    #[test]
    fn degradation_names_a_failing_source_and_the_others_still_answer()
    -> Result<(), Box<dyn std::error::Error>> {
        let fetcher = Canned::new()
            .route("query.bibliographic", 200, CROSSREF_SEARCH)
            .route("/works?", 503, "");
        let sources = Sources::new(Arc::new(fetcher));
        let outcome = sources.search("x", Scope::Crossref, 5)?;
        assert_eq!(outcome.answered, vec![CROSSREF]);
        assert_eq!(outcome.works.len(), 1);

        let fetcher = Canned::new()
            .route("query.bibliographic", 200, CROSSREF_SEARCH)
            .route("/works?", 503, "")
            .route("export.arxiv.org", 200, ARXIV_SEARCH);
        let sources = Sources::new(Arc::new(fetcher));
        let outcome = sources.search("x", Scope::All, 5)?;
        assert_eq!(outcome.answered, vec![CROSSREF, ARXIV]);
        assert_eq!(outcome.degraded.len(), 1);
        assert_eq!(outcome.degraded[0].source, OPENALEX);
        assert_eq!(
            outcome.degraded[0].error.code(),
            "research-unavailable",
            "a throttled source is a typed reason, not a string"
        );
        Ok(())
    }

    #[test]
    fn degradation_is_a_reason_and_never_an_empty_result() -> Result<(), Box<dyn std::error::Error>>
    {
        // The property the item exists for: when the only selected source is
        // dead, the call is a refusal, not an empty list that reads as "nothing
        // was published on this".
        let fetcher = Canned::new().route("/works?", 503, "");
        let sources = Sources::new(Arc::new(fetcher));
        let error = sources
            .search("x", Scope::OpenAlex, 5)
            .err()
            .ok_or("a dead source must be a refusal")?;
        assert_eq!(error.code(), "research-unavailable");
        assert!(error.to_string().contains("openalex"), "{error}");
        Ok(())
    }

    #[test]
    fn a_throttled_openalex_200_is_a_degradation_not_an_empty_list()
    -> Result<(), Box<dyn std::error::Error>> {
        // OpenAlex answers a throttled client with `200` and an error object. The
        // absence of `results` is the source failing, and reporting it as zero
        // works would say "nothing was published" for a source that said nothing.
        let throttled = r#"{"error":"Rate limit exceeded","message":"..."}"#;
        let fetcher = Canned::new().route("/works?", 200, throttled);
        let error = Sources::new(Arc::new(fetcher))
            .search("x", Scope::OpenAlex, 5)
            .err()
            .ok_or("a 200 with no `results` must be a refusal")?;
        assert_eq!(error.code(), "research-unavailable");
        assert!(error.to_string().contains("openalex"), "{error}");

        // Beside two sources that answer, it is named in `degraded` and the
        // others still answer.
        let fetcher = Canned::new()
            .route("query.bibliographic", 200, CROSSREF_SEARCH)
            .route("/works?", 200, throttled)
            .route("export.arxiv.org", 200, ARXIV_SEARCH);
        let outcome = Sources::new(Arc::new(fetcher)).search("x", Scope::All, 5)?;
        assert_eq!(outcome.answered, vec![CROSSREF, ARXIV]);
        assert_eq!(outcome.degraded.len(), 1);
        assert_eq!(outcome.degraded[0].source, OPENALEX);
        assert_eq!(outcome.degraded[0].error.code(), "research-unavailable");
        assert_eq!(outcome.works.len(), 2, "the other sources still answered");
        Ok(())
    }

    #[test]
    fn an_openalex_answer_with_an_empty_results_array_is_an_empty_answer()
    -> Result<(), Box<dyn std::error::Error>> {
        // The guard refuses a missing `results`, not an empty one: a source that
        // answers "no matches" has answered.
        let fetcher = Canned::new().route("/works?", 200, r#"{"meta":{"count":0},"results":[]}"#);
        let outcome = Sources::new(Arc::new(fetcher)).search("x", Scope::OpenAlex, 5)?;
        assert_eq!(outcome.answered, vec![OPENALEX]);
        assert_eq!(outcome.works, Vec::new(), "an empty `results` is an answer");
        Ok(())
    }

    #[test]
    fn an_arxiv_maintenance_page_is_a_degradation_not_an_empty_list()
    -> Result<(), Box<dyn std::error::Error>> {
        let page = "<html><head><title>arXiv is down for maintenance</title></head></html>";
        let fetcher = Canned::new().route("export.arxiv.org", 200, page);
        let error = Sources::new(Arc::new(fetcher))
            .search("x", Scope::Arxiv, 5)
            .err()
            .ok_or("a 200 with no Atom feed must be a refusal")?;
        assert_eq!(error.code(), "research-unavailable");
        assert!(error.to_string().contains("arxiv"), "{error}");

        // A `get` through the same page is not a "no such paper" either.
        let fetcher = Canned::new().route("export.arxiv.org", 200, page);
        let error = Sources::new(Arc::new(fetcher))
            .get(&Identifier::Arxiv("2405.13364".to_owned()))
            .err()
            .ok_or("a 200 with no Atom feed must be a refusal")?;
        assert_eq!(error.code(), "research-unavailable");
        assert!(error.to_string().contains("Atom feed"), "{error}");
        Ok(())
    }

    #[test]
    fn an_arxiv_feed_with_no_entries_is_an_empty_answer() -> Result<(), Box<dyn std::error::Error>>
    {
        // The other half of the rule: a feed that parsed and carried no entry is
        // the source saying "no match", which is a result and not a failure.
        let feed = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom">
          <title>ArXiv Query: search_query=all:"nothing matches this"</title>
        </feed>"#;
        let fetcher = Canned::new().route("export.arxiv.org", 200, feed);
        let outcome = Sources::new(Arc::new(fetcher)).search("x", Scope::Arxiv, 5)?;
        assert_eq!(outcome.answered, vec![ARXIV]);
        assert_eq!(
            outcome.works,
            Vec::new(),
            "a feed with no entry is an answer"
        );
        assert!(outcome.degraded.is_empty());
        Ok(())
    }

    /// The feed the arXiv API answers for an id it cannot parse.
    ///
    /// A `200` with a well-formed Atom feed whose only entry is an error: the
    /// title is `Error` and the id is under `/api/errors#`. It carries a
    /// `<feed>`, so the shape check passed it, and the entry was projected as a
    /// work with the id `arxiv:errors#incorrect_id_format_for_not-an-id` - a
    /// record no source published, which `get` with `keep` stored.
    const ARXIV_ERROR_FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
    <feed xmlns="http://www.w3.org/2005/Atom">
      <link href="http://arxiv.org/api/query?search_query=&amp;id_list=not-an-id&amp;start=0&amp;max_results=10" rel="self" type="application/atom+xml"/>
      <title type="html">ArXiv Query: search_query=&amp;id_list=not-an-id&amp;start=0&amp;max_results=10</title>
      <id>http://arxiv.org/api/errors#incorrect_id_format_for_not-an-id</id>
      <updated>2026-11-28T00:00:00-05:00</updated>
      <opensearch:totalResults xmlns:opensearch="http://a9.com/-/spec/opensearch/1.1/">0</opensearch:totalResults>
      <entry>
        <id>http://arxiv.org/api/errors#incorrect_id_format_for_not-an-id</id>
        <title>Error</title>
        <summary>incorrect id format for not-an-id</summary>
      </entry>
    </feed>"#;

    #[test]
    fn an_arxiv_error_entry_is_not_a_work() -> Result<(), Box<dyn std::error::Error>> {
        // The feed check answers "this is the source's shape", not "every entry
        // in it is a paper". The API's error answer is a feed with one entry, so
        // the entry rule is what keeps it out: an entry whose id is not an arXiv
        // id names no work.
        let fetcher = Canned::new().route("export.arxiv.org", 200, ARXIV_ERROR_FEED);
        let answered = Sources::new(Arc::new(fetcher))
            .get(&Identifier::Arxiv("not-an-id".to_owned()))
            .map(|work| work.id);
        assert_ne!(
            answered.as_deref().ok(),
            Some("arxiv:errors#incorrect_id_format_for_not-an-id"),
            "the error entry was projected as a work"
        );
        let fetcher = Canned::new().route("export.arxiv.org", 200, ARXIV_ERROR_FEED);
        let error = Sources::new(Arc::new(fetcher))
            .get(&Identifier::Arxiv("not-an-id".to_owned()))
            .err()
            .ok_or("an error entry must not answer as a work")?;
        assert_eq!(error.code(), "research-not-found", "{error}");

        // The same feed through `search` is an empty answer: the source answered
        // in its shape, and the entry it carried is not a result.
        let fetcher = Canned::new().route("export.arxiv.org", 200, ARXIV_ERROR_FEED);
        let outcome = Sources::new(Arc::new(fetcher)).search("x", Scope::Arxiv, 5)?;
        assert_eq!(outcome.answered, vec![ARXIV]);
        assert!(
            outcome.works.is_empty(),
            "a search answered {:?} from an error entry",
            outcome
                .works
                .iter()
                .map(|work| &work.id)
                .collect::<Vec<_>>()
        );
        assert!(outcome.degraded.is_empty());
        Ok(())
    }

    #[test]
    fn a_legacy_arxiv_id_keeps_its_archive() -> Result<(), Box<dyn std::error::Error>> {
        // The id is read after `/abs/`, not after the last slash: a legacy id
        // carries its archive in a path segment, and reading only `9901001`
        // would drop the record once an entry has to look like an arXiv id.
        let feed = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom">
          <title>ArXiv Query</title>
          <entry>
            <id>http://arxiv.org/abs/hep-th/9901001v1</id>
            <published>1999-01-01T00:00:00Z</published>
            <title>A legacy preprint</title>
          </entry>
        </feed>"#;
        let fetcher = Canned::new().route("export.arxiv.org", 200, feed);
        let outcome = Sources::new(Arc::new(fetcher)).search("x", Scope::Arxiv, 5)?;
        assert_eq!(outcome.works.len(), 1);
        assert_eq!(outcome.works[0].id, "arxiv:hep-th/9901001");
        assert_eq!(
            outcome.works[0].url.as_deref(),
            Some("https://arxiv.org/abs/hep-th/9901001")
        );
        Ok(())
    }

    #[test]
    fn arxiv_is_not_asked_twice_inside_its_window() -> Result<(), Box<dyn std::error::Error>> {
        let fetcher = canned();
        let sources = Sources::with_arxiv_interval(fetcher.clone(), ARXIV_INTERVAL);
        sources.search("x", Scope::All, 5)?;
        let outcome = sources.search("x", Scope::All, 5)?;
        assert_eq!(outcome.answered, vec![CROSSREF, OPENALEX]);
        assert_eq!(outcome.degraded.len(), 1);
        assert_eq!(outcome.degraded[0].source, ARXIV);
        assert!(
            outcome.degraded[0]
                .error
                .to_string()
                .contains("wait another")
        );
        let asked = fetcher
            .seen()
            .iter()
            .filter(|url| url.contains("export.arxiv.org"))
            .count();
        assert_eq!(asked, 1, "the window must refuse, not sleep and retry");
        Ok(())
    }

    #[test]
    fn the_rate_limit_window_is_a_pure_function_of_the_instant() {
        let limit = RateLimit::new(Duration::from_secs(3));
        let start = Instant::now();
        assert!(limit.admit(start).is_ok());
        assert_eq!(
            limit.admit(start + Duration::from_millis(1_000)),
            Err(Duration::from_millis(2_000))
        );
        assert!(limit.admit(start + Duration::from_secs(3)).is_ok());
    }

    #[test]
    fn a_paper_record_keeps_the_abstract_and_the_citation_anchor()
    -> Result<(), Box<dyn std::error::Error>> {
        let outcome = sources().search("x", Scope::Crossref, 5)?;
        let work = &outcome.works[0];
        assert_eq!(work.abstract_text.as_deref(), Some("We present a method."));
        assert_eq!(work.authors, vec!["Ladislav Kavan", "Dan Gersho"]);
        assert_eq!(work.year, Some(2012));
        assert_eq!(work.cited_by, Some(18));
        assert_ne!(work.accessed_at, "");
        assert!(work.id.starts_with("doi:"));
        Ok(())
    }

    #[test]
    fn an_arxiv_entry_is_projected_without_its_version() -> Result<(), Box<dyn std::error::Error>> {
        let outcome = sources().search("x", Scope::Arxiv, 5)?;
        let work = &outcome.works[0];
        assert_eq!(work.id, "arxiv:2405.13364");
        assert_eq!(work.arxiv.as_deref(), Some("2405.13364"));
        assert_eq!(work.year, Some(2024));
        assert_eq!(work.authors, vec!["Ada Lovelace", "Alan Turing"]);
        assert_eq!(
            work.url.as_deref(),
            Some("https://arxiv.org/abs/2405.13364")
        );
        Ok(())
    }

    #[test]
    fn an_openalex_abstract_is_rebuilt_from_the_inverted_index()
    -> Result<(), Box<dyn std::error::Error>> {
        let outcome = sources().search("x", Scope::OpenAlex, 5)?;
        assert_eq!(
            outcome.works[0].abstract_text.as_deref(),
            Some("We present a method.")
        );
        Ok(())
    }

    #[test]
    fn a_record_without_an_identifier_is_not_a_result() -> Result<(), Box<dyn std::error::Error>> {
        let body = r#"{"message":{"items":[
          {"title":["A record with no identifier"],"type":"journal-article"}
        ]}}"#;
        let fetcher = Canned::new().route("query.bibliographic", 200, body);
        let outcome = Sources::new(Arc::new(fetcher)).search("x", Scope::Crossref, 5)?;
        assert_eq!(outcome.works.len(), 0);
        Ok(())
    }

    #[test]
    fn a_throttled_openalex_200_on_get_is_unavailable_not_a_missing_paper()
    -> Result<(), Box<dyn std::error::Error>> {
        // `error.rs` is explicit: a source that is down must never read as "this
        // paper does not exist". The guard `search` got was not on `get`, so a
        // throttled OpenAlex answered `research-not-found`.
        let throttled = r#"{"error":"Rate limit exceeded","message":"..."}"#;
        let fetcher = Canned::new().route("/works/W2038763636?", 200, throttled);
        let error = Sources::new(Arc::new(fetcher))
            .get(&Identifier::OpenAlex("W2038763636".to_owned()))
            .err()
            .ok_or("a throttled 200 must be a refusal")?;
        assert_eq!(
            error.code(),
            "research-unavailable",
            "a down source said the paper does not exist: {error}"
        );
        assert!(error.to_string().contains("openalex"), "{error}");

        // The control: a real 404 is still `not-found`, so the rule is "a 2xx
        // that is not the shape", not "no work at all".
        let fetcher = Canned::new().route("/works/W2038763636?", 404, "");
        let error = Sources::new(Arc::new(fetcher))
            .get(&Identifier::OpenAlex("W2038763636".to_owned()))
            .err()
            .ok_or("a 404 is a refusal")?;
        assert_eq!(error.code(), "research-not-found");
        Ok(())
    }

    #[test]
    fn a_throttled_crossref_200_on_get_is_unavailable_not_a_missing_doi()
    -> Result<(), Box<dyn std::error::Error>> {
        // Crossref's throttle is `200 {"status":"failed","message":"rate
        // limited"}`: `message` is a string, so the projection found no title and
        // the call answered "no such DOI".
        let throttled = r#"{"status":"failed","message":"rate limited"}"#;
        let fetcher = Canned::new().route("api.crossref.org/works/", 200, throttled);
        let error = Sources::new(Arc::new(fetcher))
            .get(&Identifier::Doi("10.1145/x".to_owned()))
            .err()
            .ok_or("a throttled 200 must be a refusal")?;
        assert_eq!(
            error.code(),
            "research-unavailable",
            "a down source said the DOI does not exist: {error}"
        );
        assert!(error.to_string().contains("crossref"), "{error}");
        Ok(())
    }

    #[test]
    fn a_throttled_openalex_200_on_citations_is_a_refusal_not_an_empty_list()
    -> Result<(), Box<dyn std::error::Error>> {
        // `cited_by` already required `results`; `references` did not, so a
        // throttled anchor answered an empty reference list - "this work cites
        // nothing" - for a source that said nothing of the kind.
        let throttled = r#"{"error":"Rate limit exceeded"}"#;
        let anchor = Identifier::OpenAlex("W2038763636".to_owned());
        let fetcher = Canned::new().route("/works/W2038763636?", 200, throttled);
        let error = Sources::new(Arc::new(fetcher))
            .citations(&anchor, Direction::References, 10)
            .err()
            .ok_or("a throttled 200 must be a refusal")?;
        assert_eq!(
            error.code(),
            "research-unavailable",
            "a down source said the work cites nothing: {error}"
        );

        // The same body on the `cited_by` walk, whose `results` guard is the
        // other half of the rule; both directions are asserted, not promised.
        let fetcher = Canned::new().route("filter=cites:", 200, throttled);
        let error = Sources::new(Arc::new(fetcher))
            .citations(&anchor, Direction::CitedBy, 10)
            .err()
            .ok_or("a throttled 200 must be a refusal")?;
        assert_eq!(error.code(), "research-unavailable", "{error}");

        // The control: a work that really cites nothing answers an empty list.
        let nothing = r#"{"referenced_works":[],"cited_by_count":0}"#;
        let fetcher = Canned::new().route("/works/W2038763636?", 200, nothing);
        let outcome =
            Sources::new(Arc::new(fetcher)).citations(&anchor, Direction::References, 10)?;
        assert!(
            outcome.works.is_empty(),
            "an empty `referenced_works` is an answer"
        );
        Ok(())
    }

    #[test]
    fn an_identifier_the_enum_holds_empty_never_reaches_a_source()
    -> Result<(), Box<dyn std::error::Error>> {
        // `Identifier` is a public enum, so `parse` is not the only door. An
        // empty id became a request for the listing endpoint - `/works/` on
        // Crossref, `filter=doi:` on OpenAlex - rather than a refusal.
        let fetcher = canned();
        let sources = Sources::new(fetcher.clone());
        let empty = [
            Identifier::Doi(String::new()),
            Identifier::Arxiv(String::new()),
            Identifier::OpenAlex(String::new()),
        ];
        for id in &empty {
            let error = sources
                .get(id)
                .err()
                .ok_or("an empty identifier must be refused")?;
            assert_eq!(error.code(), "research-invalid-argument", "{id:?}");
            let error = sources
                .citations(id, Direction::CitedBy, 5)
                .err()
                .ok_or("an empty anchor must be refused")?;
            assert_eq!(error.code(), "research-invalid-argument", "{id:?}");
        }
        assert!(
            fetcher.seen().is_empty(),
            "a refused identifier reached a source: {:?}",
            fetcher.seen()
        );
        Ok(())
    }

    #[test]
    fn a_404_is_a_typed_not_found_and_not_an_empty_record() -> Result<(), Box<dyn std::error::Error>>
    {
        let fetcher = Canned::new().route("/works/", 404, "");
        let sources = Sources::new(Arc::new(fetcher));
        let error = sources
            .get(&Identifier::Doi("10.1145/missing".to_owned()))
            .err()
            .ok_or("a 404 is a refusal")?;
        assert_eq!(error.code(), "research-not-found");
        Ok(())
    }

    #[test]
    fn citations_walk_both_directions_in_the_anchors_order()
    -> Result<(), Box<dyn std::error::Error>> {
        let resolve = r#"{"meta":{"count":1},"results":[
          {"id":"https://openalex.org/W1","display_name":"Anchor"}
        ]}"#;
        let cited_by = r#"{"meta":{"count":1},"results":[
          {"id":"https://openalex.org/W9","display_name":"Citing work","publication_year":2024}
        ]}"#;
        let reference_ids = r#"{"referenced_works":[
          "https://openalex.org/W2","https://openalex.org/W3"
        ],"cited_by_count":5}"#;
        let works_body = r#"{"meta":{"count":2},"results":[
          {"id":"https://openalex.org/W2","display_name":"First reference"},
          {"id":"https://openalex.org/W3","display_name":"Second reference"}
        ]}"#;
        let fetcher = Arc::new(
            Canned::new()
                .route("/works/W1?", 200, reference_ids)
                .route("filter=cites:", 200, cited_by)
                .route("filter=openalex:", 200, works_body)
                .route("filter=doi", 200, resolve),
        );
        let sources = Sources::new(fetcher);
        let anchor = Identifier::Doi("10.1145/x".to_owned());

        let citing_works = sources.citations(&anchor, Direction::CitedBy, 10)?;
        assert_eq!(citing_works.anchor, "W1");
        assert_eq!(citing_works.total, Some(1));
        assert_eq!(citing_works.works.len(), 1);

        let reference_works = sources.citations(&anchor, Direction::References, 10)?;
        assert_eq!(reference_works.anchor, "W1");
        assert_eq!(reference_works.total, Some(5));
        assert_eq!(
            reference_works
                .works
                .iter()
                .map(|work| work.openalex.clone().unwrap_or_default())
                .collect::<Vec<_>>(),
            vec!["W2".to_owned(), "W3".to_owned()]
        );
        Ok(())
    }

    #[test]
    fn a_merge_keeps_a_work_that_only_the_second_source_ranks_beyond_the_first()
    -> Result<(), Box<dyn std::error::Error>> {
        // Crossref ranks [A, B]; OpenAlex ranks [B, A, C]. Position 1 offers
        // nothing new, and the reference's loop stopped there, so C - which
        // only OpenAlex has, at position 2 - was dropped from the answer.
        let at = |id: &str| Work {
            id: format!("doi:{id}"),
            title: id.to_owned(),
            doi: Some(id.to_owned()),
            ..Work::default()
        };
        let crossref = vec![at("10.1/a"), at("10.1/b")];
        let openalex = vec![at("10.1/b"), at("10.1/a"), at("10.1/c")];
        let merged = interleave(&[(CROSSREF, crossref), (OPENALEX, openalex)], 10);
        let ids: Vec<&str> = merged.iter().map(|work| work.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["doi:10.1/a", "doi:10.1/b", "doi:10.1/c"],
            "every work either source ranked must reach the merge"
        );
        Ok(())
    }

    #[test]
    fn a_scope_name_is_parsed_and_an_unknown_one_is_refused() {
        assert_eq!(Scope::parse("arxiv"), Some(Scope::Arxiv));
        assert_eq!(Scope::parse(""), Some(Scope::All));
        assert_eq!(Scope::parse("scopus"), None);
        assert_eq!(Direction::parse("cited_by"), Some(Direction::CitedBy));
        assert_eq!(Direction::parse("references"), Some(Direction::References));
        assert_eq!(Scope::All.as_str(), "all");
        assert_eq!(Direction::CitedBy.as_str(), "cited_by");
    }
}
