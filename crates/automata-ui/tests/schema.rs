#[test]
fn scene_json_schema_is_valid_json_and_documents_root() {
    let text = include_str!("../schema/scene.schema.json");
    let value: serde_json::Value =
        serde_json::from_str(text).unwrap_or_else(|error| panic!("{}: {error:?}", "schema parses"));
    assert_eq!(value["title"], "Automata UI Scene");
    assert!(
        value["$defs"]["node"]["required"]
            .as_array()
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .iter()
            .any(|v| v == "id")
    );
}
