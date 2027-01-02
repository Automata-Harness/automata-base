//! A cassette is a file a human reviews, so it is tested through the file.
//!
//! The unit tests in `src/cassette.rs` cover the parsing rules. These cover the
//! promise the format makes to a reviewer: what is written is what is read,
//! what is missing is an error, and what is stale fails the replay.

use replen_base::replen_testkit::{
    Cassette, CassetteError, Record, RecordedRequest, RecordedResponse, TempWorkspace,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// One exchange, shaped like the provider calls P1.10 will record.
fn exchange(model: &str, answer: &str) -> Record {
    Record::new(
        RecordedRequest::new(
            "POST",
            "https://api.example.invalid/v1/messages",
            &format!("{{\"model\":\"{model}\"}}"),
        ),
        RecordedResponse::new(200, answer).with_header("content-type", "application/json"),
    )
}

/// Record, write, read back, replay. Nothing in the path opens a socket.
#[test]
fn a_cassette_survives_a_round_trip_through_a_file() -> Fallible {
    let workspace = TempWorkspace::empty("cassette-round-trip")?;
    let path = workspace.write("cassette.jsonl", "")?;

    let mut cassette = Cassette::new();
    cassette.record(exchange("mock-1", "{\"id\":\"msg_1\"}"))?;
    cassette.record(exchange("mock-2", "{\"id\":\"msg_2\"}"))?;
    cassette.save(&path)?;

    let loaded = Cassette::load(&path)?;
    assert_eq!(loaded, cassette);
    assert_eq!(loaded.len(), 2);

    let mut replay = loaded.replay();
    let request = RecordedRequest::new(
        "POST",
        "https://api.example.invalid/v1/messages",
        "{\"model\":\"mock-1\"}",
    );
    let response = replay.respond(&request)?;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, "{\"id\":\"msg_1\"}");
    assert_eq!(
        response.headers.get("content-type").map(String::as_str),
        Some("application/json")
    );

    let second = RecordedRequest::new(
        "POST",
        "https://api.example.invalid/v1/messages",
        "{\"model\":\"mock-2\"}",
    );
    assert_eq!(replay.respond(&second)?.body, "{\"id\":\"msg_2\"}");
    replay.finish()?;
    Ok(())
}

/// The file on disk is one line per exchange, and a comment line is kept out of
/// the parse. This is the property that makes a diff reviewable.
#[test]
fn the_file_is_one_line_per_exchange() -> Fallible {
    let workspace = TempWorkspace::empty("cassette-lines")?;
    let mut cassette = Cassette::new();
    cassette.record(exchange("mock-1", "{}"))?;
    cassette.record(exchange("mock-2", "{}"))?;
    let text = cassette.render()?;

    let path = workspace.write("cassette.jsonl", &format!("# two exchanges\n{text}"))?;
    let loaded = Cassette::load(&path)?;
    assert_eq!(loaded.len(), 2);

    let on_disk = std::fs::read_to_string(&path)?;
    assert_eq!(
        on_disk
            .lines()
            .filter(|line| !line.starts_with('#'))
            .count(),
        2
    );
    Ok(())
}

/// A request nobody recorded is a miss, and a miss is an error. A cassette that
/// answered with an empty body would turn a drifted recording into a green
/// test, which is the failure mode this format exists to prevent.
#[test]
fn a_drifted_recording_fails_loudly() -> Fallible {
    let workspace = TempWorkspace::empty("cassette-drift")?;
    let mut cassette = Cassette::new();
    cassette.record(exchange("mock-1", "{}"))?;
    let path = workspace.write("cassette.jsonl", &cassette.render()?)?;

    let loaded = Cassette::load(&path)?;
    let mut replay = loaded.replay();
    let unrecorded = RecordedRequest::new(
        "POST",
        "https://api.example.invalid/v1/messages",
        "{\"model\":\"mock-9\"}",
    );
    let error = replay.respond(&unrecorded).err();
    assert!(
        matches!(error, Some(CassetteError::Missing { .. })),
        "unexpected: {error:?}"
    );

    // And the other half: the record that was never asked for is drift too.
    let stale = Cassette::load(&path)?.replay().finish().err();
    assert!(
        matches!(stale, Some(CassetteError::Unused { ref keys }) if keys.len() == 1),
        "unexpected: {stale:?}"
    );
    Ok(())
}
