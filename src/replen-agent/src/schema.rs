//! Checking a tool call's arguments against the schema the model was offered.
//!
//! `SPEC.md` section 4 puts "tool dispatch and argument validation" on rung 1:
//! a rule a function can compute, never a model. This module is that rule.
//!
//! # Why the harness checks at all
//!
//! A provider that claims strict schema support enforces the schema on its own
//! side, and a provider that does not, does not. The harness cannot tell which
//! one it is talking to from the arguments it receives, and the cost of being
//! wrong is a tool that runs on arguments nobody validated - `write_file` with a
//! path and no contents. So the check happens here, on every call, for every
//! provider. [`crate::replen_agent::ToolError::Schema`] is what a failure becomes, and it is
//! handed to the model as a tool result rather than raised: a model that was
//! told what was wrong can fix it on the next turn.
//!
//! # A stated subset, not JSON Schema
//!
//! `serde_json` is the only JSON dependency the census declares, and it has no
//! schema engine. What is implemented is the subset that catches the failures a
//! model actually makes:
//!
//! | keyword | what it refuses |
//! |---|---|
//! | `type` | a value of the wrong type, including `integer` for `3.5` |
//! | `enum` | a value outside the closed set |
//! | `required` | an object missing a key the tool needs |
//! | `properties` | the wrong shape for a known key, checked recursively |
//! | `additionalProperties: false` | a key the tool never declared |
//! | `items` | an element of an array, checked recursively |
//! | `true` / `false` | a boolean schema, which accepts or refuses everything |
//!
//! What is **not** checked, and is therefore not claimed: `$ref`, `oneOf`,
//! `anyOf`, `allOf`, `not`, `pattern`, `minimum`, `maximum`, `minLength`,
//! `minItems`, `format`, and `additionalProperties` given as a schema. A schema
//! using one of those is not refused for using it - a keyword the checker does
//! not know is skipped - so the limit is a gap in coverage, and it is written
//! down here rather than discovered by the tool that trusted it.
//!
//! A schema that is not an object at all is treated as "nothing to check": the
//! checker's job is to refuse arguments the schema forbids, and it cannot know
//! what an unreadable schema forbids.

use core::fmt;

use serde_json::Value;

/// How deep the recursion may go before the checker gives up.
///
/// A schema is written by hand or generated from a type, and neither goes
/// sixteen levels deep. The bound exists because the arguments come from a
/// model: a deeply nested value must cost a refusal, not a stack overflow.
pub const MAX_DEPTH: usize = 16;

/// Why arguments did not match the schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaError {
    /// Where in the arguments the problem is, as a JSON pointer-ish path.
    path: String,
    /// What was wrong, in the model's words.
    detail: String,
}

impl SchemaError {
    /// The path of the offending value, starting at `$`.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// What was wrong.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }

    fn at(path: &str, detail: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for SchemaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "`{}`: {}", self.path, self.detail)
    }
}

impl std::error::Error for SchemaError {}

/// Check `arguments` against `schema`.
///
/// # Errors
///
/// [`SchemaError`] naming the first value that does not match, its path, and
/// why. The first, because a model given a list of five complaints fixes one;
/// the loop can hand the rest of the list back by dispatching again.
pub fn check(schema: &Value, arguments: &Value) -> Result<(), SchemaError> {
    check_at(schema, arguments, "$", 0)
}

/// The recursion: one value, its path, and how deep we already are.
fn check_at(schema: &Value, value: &Value, path: &str, depth: usize) -> Result<(), SchemaError> {
    if depth > MAX_DEPTH {
        return Err(SchemaError::at(
            path,
            format!("nested deeper than {MAX_DEPTH} levels"),
        ));
    }
    let schema = match schema {
        Value::Bool(false) => {
            return Err(SchemaError::at(
                path,
                "the schema allows no value at all here",
            ));
        }
        Value::Object(object) => object,
        // Not a schema this checker can read. See the module documentation.
        _ => return Ok(()),
    };

    if let Some(types) = schema.get("type") {
        check_type(types, value, path)?;
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.iter().any(|candidate| candidate == value)
    {
        return Err(SchemaError::at(
            path,
            format!("expected one of {allowed:?}, found {value}"),
        ));
    }
    match value {
        Value::Object(fields) => check_object(schema, fields, path, depth),
        Value::Array(items) => check_array(schema, items, path, depth),
        _ => Ok(()),
    }
}

/// The `type` keyword: one name, or a list of them.
fn check_type(types: &Value, value: &Value, path: &str) -> Result<(), SchemaError> {
    let accepts = |name: &str| matches_type(name, value);
    let matches = match types {
        Value::String(name) => accepts(name),
        Value::Array(names) => names.iter().filter_map(Value::as_str).any(accepts),
        // An unreadable `type` forbids nothing; see the module documentation.
        _ => true,
    };
    if matches {
        return Ok(());
    }
    Err(SchemaError::at(
        path,
        format!("expected {}, found {}", names(types), kind(value)),
    ))
}

/// Whether `value` is of the JSON type `name`.
fn matches_type(name: &str, value: &Value) -> bool {
    match name {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "number" => value.is_number(),
        // An integer is a number with nothing after the point. `3.0` counts,
        // because a JSON encoder that wrote `3.0` for an integer is common and
        // refusing it would refuse a correct call.
        "integer" => {
            value.as_i64().is_some()
                || value.as_u64().is_some()
                || value.as_f64().is_some_and(|number| number.fract() == 0.0)
        }
        "string" => value.is_string(),
        // An unknown type name forbids nothing, for the same reason an
        // unreadable `type` does.
        _ => true,
    }
}

/// The names in a `type`, for the message.
fn names(types: &Value) -> String {
    match types {
        Value::String(name) => name.clone(),
        Value::Array(names) => names
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" or "),
        other => other.to_string(),
    }
}

/// The JSON type of a value, for the message.
fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// `required`, `properties` and `additionalProperties: false`.
fn check_object(
    schema: &serde_json::Map<String, Value>,
    fields: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
) -> Result<(), SchemaError> {
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required.iter().filter_map(Value::as_str) {
            if !fields.contains_key(name) {
                return Err(SchemaError::at(
                    path,
                    format!("the required argument `{name}` is missing"),
                ));
            }
        }
    }
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(properties) = properties {
        for (name, subschema) in properties {
            if let Some(value) = fields.get(name) {
                check_at(subschema, value, &format!("{path}.{name}"), depth + 1)?;
            }
        }
    }
    if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
        for name in fields.keys() {
            let declared = properties.is_some_and(|properties| properties.contains_key(name));
            if !declared {
                return Err(SchemaError::at(
                    path,
                    format!("the argument `{name}` is not one this tool declares"),
                ));
            }
        }
    }
    Ok(())
}

/// `items`.
fn check_array(
    schema: &serde_json::Map<String, Value>,
    items: &[Value],
    path: &str,
    depth: usize,
) -> Result<(), SchemaError> {
    let Some(items_schema) = schema.get("items") else {
        return Ok(());
    };
    for (index, item) in items.iter().enumerate() {
        check_at(items_schema, item, &format!("{path}[{index}]"), depth + 1)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{MAX_DEPTH, check};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn tool_schema() -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "lines": { "type": "integer" },
                "mode": { "enum": ["read", "write"] },
                "tags": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    #[test]
    fn a_matching_call_passes() -> Fallible {
        check(
            &tool_schema(),
            &json!({ "path": "src/lib.rs", "lines": 3, "mode": "read", "tags": ["a"] }),
        )?;
        Ok(())
    }

    #[test]
    fn a_missing_required_argument_is_named() -> Fallible {
        let error = check(&tool_schema(), &json!({})).err();
        let Some(error) = error else {
            return Err("an empty object must fail".into());
        };
        assert_eq!(error.path(), "$");
        assert!(error.detail().contains("`path`"), "{error}");
        Ok(())
    }

    #[test]
    fn an_undeclared_argument_is_refused_when_the_schema_forbids_it() -> Fallible {
        let error = check(&tool_schema(), &json!({ "path": "x", "content": "y" })).err();
        let Some(error) = error else {
            return Err("an extra key must fail".into());
        };
        assert!(error.detail().contains("`content`"), "{error}");
        assert_eq!(error.path(), "$");
        Ok(())
    }

    #[test]
    fn an_extra_argument_is_allowed_when_the_schema_is_silent() -> Fallible {
        let schema = json!({ "type": "object", "properties": {} });
        check(&schema, &json!({ "anything": 1 }))?;
        Ok(())
    }

    #[test]
    fn a_nested_property_reports_its_path() -> Fallible {
        let error = check(&tool_schema(), &json!({ "path": "x", "tags": [1] })).err();
        let Some(error) = error else {
            return Err("an integer in a string array must fail".into());
        };
        assert_eq!(error.path(), "$.tags[0]");
        Ok(())
    }

    #[test]
    fn a_wrong_type_names_both_sides() -> Fallible {
        let error = check(&tool_schema(), &json!({ "path": 3 })).err();
        let Some(error) = error else {
            return Err("a number for a string must fail".into());
        };
        assert_eq!(error.path(), "$.path");
        assert!(error.detail().contains("string"), "{error}");
        assert!(error.detail().contains("integer"), "{error}");
        Ok(())
    }

    #[test]
    fn an_integer_is_not_a_fraction() -> Fallible {
        let schema = json!({ "type": "object", "properties": { "n": { "type": "integer" } } });
        check(&schema, &json!({ "n": 3 }))?;
        assert!(check(&schema, &json!({ "n": 3.5 })).is_err());
        Ok(())
    }

    #[test]
    fn a_value_outside_the_enum_is_refused() -> Fallible {
        let error = check(&tool_schema(), &json!({ "path": "x", "mode": "append" })).err();
        let Some(error) = error else {
            return Err("a value outside the enum must fail".into());
        };
        assert!(error.detail().contains("read"), "{error}");
        Ok(())
    }

    #[test]
    fn a_list_of_types_accepts_either() -> Fallible {
        let schema = json!({ "type": ["string", "null"] });
        check(&schema, &json!(null))?;
        check(&schema, &json!("x"))?;
        assert!(check(&schema, &json!(3)).is_err());
        Ok(())
    }

    #[test]
    fn a_boolean_schema_accepts_or_refuses_everything() -> Fallible {
        check(&json!(true), &json!({ "any": "thing" }))?;
        assert!(check(&json!(false), &json!(null)).is_err());
        Ok(())
    }

    #[test]
    fn a_schema_that_is_not_an_object_checks_nothing() -> Fallible {
        check(&json!("not a schema"), &json!({ "x": 1 }))?;
        Ok(())
    }

    #[test]
    fn an_unknown_keyword_is_skipped_rather_than_refused() -> Fallible {
        // `$ref` is not resolved; the schema is not refused for using it.
        let schema = json!({ "type": "object", "$ref": "#/definitions/x" });
        check(&schema, &json!({ "anything": 1 }))?;
        Ok(())
    }

    #[test]
    fn nesting_past_the_bound_is_refused_rather_than_overflowing() -> Fallible {
        let mut schema = json!({ "type": "object" });
        let mut value = json!(1);
        for _ in 0..MAX_DEPTH + 4 {
            schema = json!({ "type": "object", "properties": { "n": schema } });
            value = json!({ "n": value });
        }
        let error = check(&schema, &value).err();
        let Some(error) = error else {
            return Err("nesting past the bound must fail".into());
        };
        assert!(error.detail().contains("deeper"), "{error}");
        Ok(())
    }
}
