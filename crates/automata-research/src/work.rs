//! The normalised record every source is projected onto, and identifier parsing.
//!
//! One shape for arXiv, Crossref and `OpenAlex` means a result carries the same
//! fields whichever source answered, so a caller can compare them and a stored
//! record stays readable after the source that produced it changes its schema.
//!
//! The identifier is the anchor. A record that carries none of DOI, arXiv id or
//! `OpenAlex` id is not a result: it cannot be cited, fetched again or kept, so
//! the projections drop it rather than return an item whose `id` is empty. The
//! access timestamp is the other half of the anchor - `accessed_at` is when the
//! bytes behind this record were read, and a citation names both.

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::ResearchError;

/// One paper, as this crate reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    /// The canonical identifier: `doi:...`, `arxiv:...`, or `openalex:W...`.
    pub id: String,
    /// The title, whitespace-collapsed.
    pub title: String,
    /// Author names in order, as the source spells them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// Journal, conference, or repository name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub venue: Option<String>,
    /// Publication year.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
    /// The source's own type word (`journal-article`, `preprint`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The DOI, without a scheme.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doi: Option<String>,
    /// The arXiv id, without a version suffix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arxiv: Option<String>,
    /// The `OpenAlex` work id (`W...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openalex: Option<String>,
    /// A canonical reading URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// How many works cite this one, when the source says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cited_by: Option<u64>,
    /// The abstract, with markup stripped. Bounded by the caller's budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abstract_text: Option<String>,
    /// Which source produced this record.
    pub source: String,
    /// When this record was read (RFC 3339, UTC). The citation anchor.
    pub accessed_at: String,
}

impl Work {
    /// Sets `id` from the strongest identifier the record carries.
    ///
    /// DOI is preferred because it is the identifier a publisher registers and
    /// the one a citation needs; arXiv next because preprints have one;
    /// `OpenAlex` last because it is a graph node, not a published identifier.
    pub fn canonicalise_id(&mut self) {
        self.id = if let Some(doi) = &self.doi {
            format!("doi:{doi}")
        } else if let Some(arxiv) = &self.arxiv {
            format!("arxiv:{arxiv}")
        } else if let Some(openalex) = &self.openalex {
            format!("openalex:{openalex}")
        } else {
            String::new()
        };
    }

    /// The one-line citation form: `Author et al. (year). Title. Venue. doi:...`.
    #[must_use]
    pub fn citation(&self) -> String {
        let authors = match self.authors.len() {
            0 => String::new(),
            1 => format!("{}. ", self.authors[0]),
            2 => format!("{} and {}. ", self.authors[0], self.authors[1]),
            _ => format!("{} et al. ", self.authors[0]),
        };
        let year = self
            .year
            .map_or_else(String::new, |year| format!("({year}). "));
        let venue = self
            .venue
            .as_ref()
            .map_or_else(String::new, |venue| format!(" {venue}."));
        format!(
            "{authors}{year}{}.{venue} {}",
            self.title.trim_end_matches('.'),
            self.id
        )
    }
}

/// A parsed identifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Identifier {
    /// A DOI, without a scheme (`10.1145/2461912.2461949`).
    Doi(String),
    /// An arXiv id, without a version suffix (`2405.13364`).
    Arxiv(String),
    /// An `OpenAlex` work id (`W2038763636`).
    OpenAlex(String),
}

impl Identifier {
    /// Parses a caller-supplied identifier.
    ///
    /// Accepts the forms a person or a report actually contains: a bare DOI, a
    /// `doi:` or `https://doi.org/` prefix, a bare or prefixed arXiv id, an
    /// `OpenAlex` id, or an `OpenAlex` URL. Anything else is refused by name rather
    /// than guessed.
    ///
    /// # Errors
    ///
    /// [`ResearchError::InvalidArgument`] when the text is empty or names none
    /// of the three identifier forms.
    pub fn parse(raw: &str) -> Result<Self, ResearchError> {
        let text = raw.trim();
        if text.is_empty() {
            return Err(ResearchError::InvalidArgument {
                field: "id",
                detail: "the identifier is empty".to_owned(),
            });
        }
        let lowered = text.to_ascii_lowercase();
        for prefix in ["https://doi.org/", "http://doi.org/", "https://dx.doi.org/"] {
            if lowered.starts_with(prefix) {
                let rest = text.get(prefix.len()..).unwrap_or_default().trim();
                if rest.is_empty() {
                    return Err(no_remainder(text, prefix));
                }
                return Ok(Self::Doi(rest.to_owned()));
            }
        }
        if lowered.starts_with("doi:") {
            let rest = text.get(4..).unwrap_or_default().trim();
            if rest.is_empty() {
                return Err(no_remainder(text, "doi:"));
            }
            return Ok(Self::Doi(rest.to_owned()));
        }
        for prefix in ["https://arxiv.org/abs/", "http://arxiv.org/abs/", "arxiv:"] {
            if lowered.starts_with(prefix) {
                let rest = text.get(prefix.len()..).unwrap_or_default().trim();
                if rest.is_empty() {
                    return Err(no_remainder(text, prefix));
                }
                return Ok(Self::Arxiv(strip_arxiv_version(rest)));
            }
        }
        for prefix in ["https://openalex.org/", "http://openalex.org/", "openalex:"] {
            if lowered.starts_with(prefix) {
                let rest = text.get(prefix.len()..).unwrap_or_default().trim();
                if rest.is_empty() {
                    return Err(no_remainder(text, prefix));
                }
                if is_openalex_id(rest) {
                    return Ok(Self::OpenAlex(rest.to_owned()));
                }
            }
        }
        if is_openalex_id(text) {
            return Ok(Self::OpenAlex(text.to_owned()));
        }
        if text.starts_with("10.") && text.contains('/') {
            return Ok(Self::Doi(text.to_owned()));
        }
        if is_arxiv_id(text) {
            return Ok(Self::Arxiv(strip_arxiv_version(text)));
        }
        Err(ResearchError::InvalidArgument {
            field: "id",
            detail: format!(
                "`{text}` names no DOI (`10.x/y`), arXiv id (`2405.13364`) or OpenAlex id (`W...`)"
            ),
        })
    }

    /// The canonical form used as a store key and reported in payloads.
    #[must_use]
    pub fn canonical(&self) -> String {
        match self {
            Self::Doi(value) => format!("doi:{value}"),
            Self::Arxiv(value) => format!("arxiv:{value}"),
            Self::OpenAlex(value) => format!("openalex:{value}"),
        }
    }
}

/// The refusal for a prefix with nothing behind it.
///
/// The `https://doi.org/` branch refused an empty remainder and the three
/// prefixed forms below did not, so `doi:` parsed as `Doi("")` and a `get` on it
/// asked the source's listing endpoint, answering with the first paper in it -
/// a work the caller never named. The rule is one rule: a prefix with no
/// identifier after it names nothing, whatever the prefix is.
fn no_remainder(text: &str, prefix: &str) -> ResearchError {
    ResearchError::InvalidArgument {
        field: "id",
        detail: format!("`{text}` carries no identifier after `{prefix}`"),
    }
}

/// Whether `value` looks like an `OpenAlex` work id.
fn is_openalex_id(value: &str) -> bool {
    let Some(digits) = value.get(1..) else {
        return false;
    };
    value.starts_with('W') && !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whether `value` looks like a new-style or legacy arXiv id.
///
/// `pub(crate)` because the parser is not the only door that has to tell an
/// arXiv id from a string: `sources` applies the same rule to every entry a
/// feed carries, so an entry is a result exactly when the identifier it names
/// could have been asked for.
pub(crate) fn is_arxiv_id(value: &str) -> bool {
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
        && tail.len() >= 4
        && tail.len() <= 5
        && head.bytes().all(|byte| byte.is_ascii_digit())
        && tail.bytes().all(|byte| byte.is_ascii_digit())
}

/// Drops a trailing `vN` version from an arXiv id.
#[must_use]
pub fn strip_arxiv_version(value: &str) -> String {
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

/// Collapses runs of whitespace and trims.
#[must_use]
pub fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strips XML/HTML tags and collapses whitespace (Crossref abstracts are JATS).
#[must_use]
pub fn strip_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    for character in text.chars() {
        match character {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            other if depth == 0 => out.push(other),
            _ => {}
        }
    }
    collapse(
        &out.replace("&nbsp;", " ")
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'"),
    )
}

/// Lowercase word tokens of two or more characters, for the store's search.
#[must_use]
pub fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| word.len() >= 2)
        .map(str::to_lowercase)
        .collect()
}

/// The current time as RFC 3339 in UTC.
#[must_use]
pub fn now_rfc3339() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    format_rfc3339(seconds)
}

/// Formats Unix seconds as RFC 3339 in UTC.
///
/// The tree has no date library and no other RFC 3339 renderer: the only
/// timestamp type in it, `automata_events::Timestamp`, is milliseconds since the
/// epoch and formats as the number. A citation anchor has to be a date a person
/// can read, so this is the one conversion, and the test pins three known
/// instants.
#[must_use]
pub fn format_rfc3339(seconds: u64) -> String {
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    let remainder = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        remainder / 3_600,
        (remainder % 3_600) / 60,
        remainder % 60
    )
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 to (year, month, day).
///
/// The casts are bounded by construction: the day is 1..=31 and the month
/// 1..=12, so narrowing them to `u32` cannot truncate.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
const fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_parse_in_every_form_a_report_contains() {
        for (raw, expected) in [
            ("10.1145/2461912.2461949", "doi:10.1145/2461912.2461949"),
            ("doi:10.1145/2461912.2461949", "doi:10.1145/2461912.2461949"),
            (
                "https://doi.org/10.1145/2461912.2461949",
                "doi:10.1145/2461912.2461949",
            ),
            ("2405.13364", "arxiv:2405.13364"),
            ("2405.13364v2", "arxiv:2405.13364"),
            ("arxiv:2405.13364", "arxiv:2405.13364"),
            ("https://arxiv.org/abs/2405.13364v3", "arxiv:2405.13364"),
            ("hep-th/9901001", "arxiv:hep-th/9901001"),
            ("W2038763636", "openalex:W2038763636"),
            ("https://openalex.org/W2038763636", "openalex:W2038763636"),
        ] {
            assert_eq!(
                Identifier::parse(raw).map(|id| id.canonical()),
                Ok(expected.to_owned()),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_prefix_with_no_identifier_behind_it_is_refused() {
        // Every prefixed form refuses an empty remainder, so no branch can hand
        // back an identifier that is the empty string: `doi:` parsed as
        // `Doi("")`, and a `get` on it fetched the listing endpoint and answered
        // with the first paper in it.
        for raw in [
            "doi:",
            "doi:   ",
            "arxiv:",
            "https://arxiv.org/abs/",
            "openalex:",
            "https://openalex.org/",
            "https://doi.org/",
        ] {
            let refused = Identifier::parse(raw).err();
            assert_eq!(
                refused.as_ref().map(ResearchError::code),
                Some("research-invalid-argument"),
                "{raw}"
            );
            let detail = refused.map_or_else(String::new, |error| error.to_string());
            assert!(detail.contains("carries no identifier"), "{raw}: {detail}");
        }
    }

    #[test]
    fn an_unrecognised_identifier_is_refused_by_name() {
        let refused = Identifier::parse("two-layer sparse compression").err();
        assert_eq!(
            refused.as_ref().map(ResearchError::code),
            Some("research-invalid-argument")
        );
        let detail = refused.map_or_else(String::new, |error| error.to_string());
        assert!(detail.contains("names no DOI"), "{detail}");
        assert_eq!(
            Identifier::parse("  ").err().map(|error| error.code()),
            Some("research-invalid-argument")
        );
    }

    #[test]
    fn a_doi_prefixed_url_strips_the_scheme_exactly() {
        // The prefix is matched case-insensitively but the value keeps its case.
        assert_eq!(
            Identifier::parse("https://doi.org/10.1145/ABCdef"),
            Ok(Identifier::Doi("10.1145/ABCdef".to_owned()))
        );
    }

    #[test]
    fn markup_is_stripped_and_entities_decoded() {
        assert_eq!(
            strip_markup("<jats:p>Order&nbsp;&amp; <b>transparency</b></jats:p>"),
            "Order & transparency"
        );
    }

    #[test]
    fn the_canonical_id_prefers_doi_then_arxiv_then_openalex() {
        let mut work = Work {
            openalex: Some("W1".to_owned()),
            ..Work::default()
        };
        work.canonicalise_id();
        assert_eq!(work.id, "openalex:W1");
        work.arxiv = Some("2405.13364".to_owned());
        work.canonicalise_id();
        assert_eq!(work.id, "arxiv:2405.13364");
        work.doi = Some("10.1145/x".to_owned());
        work.canonicalise_id();
        assert_eq!(work.id, "doi:10.1145/x");
    }

    #[test]
    fn a_citation_line_names_the_authors_year_venue_and_id() {
        let work = Work {
            id: "doi:10.1145/x".to_owned(),
            title: "Two-layer sparse compression".to_owned(),
            authors: vec!["A".to_owned(), "B".to_owned(), "C".to_owned()],
            venue: Some("SIGGRAPH".to_owned()),
            year: Some(2012),
            ..Work::default()
        };
        assert_eq!(
            work.citation(),
            "A et al. (2012). Two-layer sparse compression. SIGGRAPH. doi:10.1145/x"
        );
    }

    #[test]
    fn rfc3339_is_utc_and_round_trips_a_known_instant() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_rfc3339(1_767_225_600), "2026-01-01T00:00:00Z");
    }

    #[test]
    fn tokens_ignore_short_words_and_case() {
        let set = tokens("Order-Independent Transparency, a survey");
        assert!(set.contains("order"));
        assert!(set.contains("transparency"));
        assert!(!set.contains("a"));
    }
}
