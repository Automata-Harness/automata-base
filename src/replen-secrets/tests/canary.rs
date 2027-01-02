//! The canary test: one planted secret, every egress path, no leak.
//!
//! This is the test the item exists for. It plants a value that looks like a
//! credential, resolves it from a credentials file, and then pushes it through
//! every path a string can leave the process by: a log line, an error message,
//! an event payload, an artifact on disk, and the redacted rendering the
//! operator sees. Nothing may carry the canary.
//!
//! Two rules govern the assertions:
//!
//! - The canary is never printed, not even in a failure message. A test that
//!   prints the value it is protecting leaks it into the CI log, which is
//!   exactly the accident this test is meant to catch. Every assertion names
//!   the path instead of the value.
//! - Nothing here depends on host state: the temporary directory is created
//!   and removed by the test, the credentials file's owner is read from the
//!   file itself, and no environment variable is read or written.

#![cfg(unix)]

use std::error::Error;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use replen_base::replen_secrets::redact::redact as pattern_redact;
use replen_base::replen_secrets::{
    Broker, CredentialsFile, ProviderEntry, Redactor, Secret, SecretError,
};
use replen_base::replen_testkit::TempDir;

/// A value shaped like a credential and unique enough that a false positive is
/// impossible. It is a fixture: it authenticates nothing.
const CANARY: &str = "canary-9f3c2b7d4e51a608";

/// The same canary inside a shape the pattern filter knows: an `sk-` key. It
/// still contains [`CANARY`], so the same assertion covers both.
const SHAPED: &str = "sk-canary-9f3c2b7d4e51a608";

type TestResult = Result<(), Box<dyn Error>>;

/// Write a credentials file with the mode the resolver demands.
fn write_private(path: &Path, text: &str) -> TestResult {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(0o600);
    let mut handle = options.open(path)?;
    handle.write_all(text.as_bytes())?;
    Ok(())
}

/// The uid that owns a file: read from the file, so the test never needs to
/// know which user it runs as.
fn owner_of(path: &Path) -> u32 {
    match std::fs::metadata(path) {
        Ok(metadata) => metadata.uid(),
        Err(error) => panic!("the test wrote the file, so it must be statable: {error}"),
    }
}

/// Assert a haystack does not carry the canary, naming the path that leaked.
fn assert_clean(haystack: &str, path: &str) {
    assert!(
        !haystack.contains(CANARY),
        "the canary reached the {path} path"
    );
}

/// Assert the path was exercised at all: a filter that was never applied and a
/// filter that worked both look "clean", so every path proves it redacted.
fn assert_redacted(haystack: &str, path: &str) {
    assert!(
        haystack.contains(replen_base::replen_secrets::redact::MARKER),
        "the {path} path was not filtered"
    );
    assert_clean(haystack, path);
}

#[test]
fn redaction_covers_all_paths() -> TestResult {
    let dir = TempDir::new("canary")?;
    let path = dir.join("credentials.toml");
    write_private(&path, &format!("openai = \"{CANARY}\"\n"))?;
    let file = CredentialsFile::at(&path).with_expected_owner(owner_of(&path));

    // The plant: a registered secret, and a resolved one. The filter has to
    // work for both, because a value can reach a string without having been
    // resolved in this process.
    let registered = Secret::new(CANARY);
    let mut redactor = Redactor::new();
    assert!(
        redactor.register(&registered),
        "a canary of this length must be registrable"
    );

    let broker = Broker::new().with_file(file.clone());
    let entry = ProviderEntry::new("openai").with_env("REPLEN_CANARY_KEY");
    let resolved = broker.resolve(&entry)?;
    assert!(
        resolved.expose() == CANARY,
        "the credentials file did not resolve"
    );

    // 1. A log line. The value is interpolated the way a log record would.
    let log_line = format!(
        "resolved credential provider={} source={} value={}",
        resolved.provider(),
        resolved.source(),
        resolved.expose()
    );
    assert_redacted(&redactor.redact(&log_line), "log line");

    // 2. An error message. A malformed line that happens to carry the canary
    // must be refused by name and position, never by echoing the content.
    let malformed = dir.join("broken.toml");
    write_private(
        &malformed,
        &format!("openai = \"{CANARY}\"\ngarbage {CANARY}\n"),
    )?;
    let malformed_file = CredentialsFile::at(&malformed).with_expected_owner(owner_of(&malformed));
    let Err(error) = malformed_file.read() else {
        panic!("a malformed credentials file must be refused");
    };
    let message = error.to_string();
    assert_clean(&message, "error message");
    assert_clean(&redactor.redact(&message), "redacted error message");
    assert!(
        matches!(error, SecretError::Malformed { line: 2, .. }),
        "the refusal must name the line it could not read"
    );

    // A miss names the provider and the sources it tried, and nothing else.
    let miss = match broker.resolve(&ProviderEntry::new("absent")) {
        Ok(_) => panic!("a provider with no credential must not resolve"),
        Err(error) => error.to_string(),
    };
    assert_clean(&miss, "missing-credential error");

    // 3. An event payload: the shape the append-only log stores.
    let event = format!(
        "{{\"type\":\"secret.used\",\"provider\":\"{}\",\"value\":\"{}\"}}",
        resolved.provider(),
        resolved.expose()
    );
    assert_redacted(&redactor.redact(&event), "event payload");

    // 4. An artifact write: the redacted text is what lands on disk, and the
    // file is read back rather than trusted.
    let artifact = dir.join("artifact.log");
    let redacted = redactor.redact(&format!("{log_line}\n{event}\n"));
    std::fs::write(&artifact, &redacted)?;
    let on_disk = std::fs::read_to_string(&artifact)?;
    assert_redacted(&on_disk, "artifact");

    // 5. The redacted output itself, both through a registered value and
    // through the patterns that carry one.
    assert_redacted(&redactor.redact(CANARY), "bare redacted value");
    // The pattern filter has no registry, so it catches only shapes. A value
    // that has no credential shape is the documented gap: that is why every
    // egress path carries a `Redactor` rather than calling the pattern
    // function alone.
    assert_redacted(&pattern_redact(SHAPED), "sk-shaped pattern filter");
    assert_redacted(
        &pattern_redact(&format!("?key={SHAPED}")),
        "param pattern filter",
    );
    // The header and the parameter are proven on the pattern filter, not on
    // the registry: with the canary registered, the value would be caught
    // before either rule ran.
    assert_redacted(
        &pattern_redact(&format!("Authorization: Bearer {SHAPED}")),
        "authorization header",
    );
    assert_redacted(
        &pattern_redact(&format!("GET /v1?token={SHAPED}&other=1")),
        "query parameter",
    );

    // The types that hold a secret must not print it either: a debug-printed
    // struct is the most common leak in a log line that never mentioned the
    // value at all.
    assert_clean(&format!("{registered:?}"), "Secret debug");
    assert_clean(&format!("{resolved:?}"), "Resolved debug");
    assert_clean(&format!("{redactor:?}"), "Redactor debug");
    assert_clean(&format!("{file:?}"), "CredentialsFile debug");

    // The `auth list` surface: provider, tail and source, never the value.
    let summary = resolved.summary();
    assert_clean(&summary.to_string(), "auth list line");
    assert_clean(&format!("{summary:?}"), "auth list debug");

    // The audit record says that a credential was used, never what it was.
    assert_clean(&resolved.audit().to_string(), "audit record");

    Ok(())
}

/// Ordinary prose must survive the filter byte for byte. A filter that
/// mangles text is a filter people turn off.
#[test]
fn prose_is_not_corrupted() {
    let prose = concat!(
        "The task-runner keeps a key=value map per node. ",
        "A risk-averse posture is not the same as a secretive one. ",
        "Bearer tokens are short-lived by design. ",
        "See the authorization: none branch for the fallback. ",
        "sk-learn is a course, not a credential."
    );
    let filtered = Redactor::new().redact(prose);
    assert_eq!(filtered, prose, "the filter rewrote ordinary prose");
}
