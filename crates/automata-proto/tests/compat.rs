// SPDX-License-Identifier: MIT OR Apache-2.0
//! Protocol v1 wire snapshot: parse each golden frame and serialize it back
//! byte-for-byte. A change to an envelope shape or canonical key order fails
//! here before a client discovers it.

use automata_proto::Message;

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
