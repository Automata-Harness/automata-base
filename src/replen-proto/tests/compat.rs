// SPDX-License-Identifier: MIT OR Apache-2.0
//! Protocol v1 wire snapshot: parse each golden frame and serialize it back
//! byte-for-byte. A change to an envelope shape or canonical key order fails
//! here before a client discovers it.

use replen_base::replen_proto::Message;

#[test]
fn protocol_v1_frames_round_trip_byte_for_byte() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = include_str!("fixtures/protocol-v1.jsonl");
    let frames: Vec<&str> = fixture.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(frames.len(), 5, "the v1 snapshot must stay populated");
    for frame in frames {
        let parsed = Message::parse(frame)?;
        let encoded = parsed.to_frame()?;
        assert_eq!(encoded, frame, "protocol v1 frame changed: {frame}");
    }
    Ok(())
}

#[test]
fn version_feature_and_method_compatibility_matrix() -> Result<(), Box<dyn std::error::Error>> {
    use replen_base::replen_core::{PROTOCOL, Version};
    use replen_base::replen_proto::Refusal;
    use replen_base::replen_proto::error::Code;
    use replen_base::replen_proto::handshake::FeatureSet;
    use replen_base::replen_proto::method::Method;

    assert_eq!(PROTOCOL, Version::new(1, 1));
    assert!(PROTOCOL.check_peer(PROTOCOL).is_ok());
    for older_or_newer in [Version::new(1, 0), Version::new(1, 2), Version::new(2, 1)] {
        assert!(
            PROTOCOL.check_peer(older_or_newer).is_err(),
            "peer {older_or_newer} must be refused at the handshake"
        );
    }
    assert!(
        Version::new(1, 0).check(PROTOCOL).is_ok(),
        "an older stored data version is readable"
    );
    assert!(
        Version::new(1, 2).check(PROTOCOL).is_err(),
        "a newer stored data version is refused"
    );

    let mut client = FeatureSet::new();
    client.insert(FeatureSet::EVENT_CURSOR);
    client.insert(String::from("future.feature"));
    let mut server = FeatureSet::server();
    server.insert(FeatureSet::EVENT_FILTER);
    let negotiated = FeatureSet::negotiated(&client, &server);
    assert!(negotiated.contains(FeatureSet::EVENT_CURSOR));
    assert!(!negotiated.contains("future.feature"));
    assert!(!negotiated.contains(FeatureSet::EVENT_FILTER));

    let refusal = Refusal::unknown_method("session.future");
    assert_eq!(refusal.code, Code::UnknownMethod);
    assert_eq!(refusal.code.text(), "protocol.unknown_method");
    assert!(!refusal.retryable());
    assert!(
        include_str!("fixtures/protocol-v1.jsonl").contains("workspace.hello"),
        "the golden snapshot carries an event kind a v1 decoder did not define"
    );
    for (method, name) in [
        (Method::SessionPrompt, "session.prompt"),
        (Method::SessionCancel, "session.cancel"),
    ] {
        assert_eq!(method.name(), name);
    }
    Ok(())
}
