//! A role's output schema, and the proof a report matched it.
//!
//! `SPEC.md` section 10 gives each role an output contract, and the item that
//! built this crate says the contract is *enforced*: a response that does not
//! parse into the role's schema is a typed failure, not a string passed through
//! to whatever applies it.
//!
//! # Two properties, both structural
//!
//! 1. **A schema is checked whole, or it is not accepted.** [`OutputSchema::parse`]
//!    walks the JSON and refuses any keyword in [`KEYWORDS`]'s complement. A
//!    checker that silently skips a keyword it does not know is a checker that
//!    enforces less than the schema states, and nothing tells the reader. So a
//!    schema using `$ref`, `oneOf`, `pattern`, `maximum` or `format` is a load
//!    failure with the keyword named, not a constraint that quietly evaporates.
//! 2. **Nothing applies a report that was not checked.** The only way to obtain
//!    a [`Validated`] is [`OutputSchema::validate`], and its fields are private:
//!
//!    ```compile_fail,E0451
//!    use replen_base::replen_roles::{RoleId, Validated};
//!
//!    // The fields are private and the type has no public constructor, so a
//!    // report cannot be handed to a consumer without having been checked.
//!    let forged = Validated {
//!        role: RoleId::Implementer,
//!        value: serde_json::json!({}),
//!    };
//!    # let _ = forged;
//!    ```
//!
//!    The walk is not the whole door for every role. The mentor's empty-claim
//!    rule is in [`Role::validate_output`](crate::replen_roles::Role::validate_output), which
//!    runs the typed reader after the walk; a consumer admitting a report calls
//!    that method, not [`OutputSchema::validate`] alone.
//!
//! # The implemented subset
//!
//! `serde_json` is the only JSON dependency the census declares and it has no
//! schema engine, so this module implements the subset the four role schemas
//! need, and refuses the rest by name:
//!
//! | keyword | what it enforces |
//! |---|---|
//! | `type` | the JSON type, with `integer` refusing `3.5` |
//! | `enum` | membership of a closed set |
//! | `properties` | the shape of a declared key, recursively |
//! | `required` | the presence of a key |
//! | `additionalProperties` | `false` refuses an undeclared key; `true` says nothing |
//! | `items` | every element of an array, recursively |
//! | `anyOf` | at least one alternative matches |
//! | `minimum` | a `number` or `integer` instance is at least the bound; a schema that carries a `minimum` therefore has to name one of those two types |
//! | `title`, `description` | nothing: annotations that constrain no value |
//!
//! Everything else is refused at load. That is a narrower subset than JSON
//! Schema and a stronger contract than the alternative, which is why the
//! refusal lives in [`OutputSchema::parse`] rather than in this paragraph.

use core::fmt;

use serde_json::Value;

use crate::replen_roles::error::RoleError;
use crate::replen_roles::role::{PLAN_KINDS, RoleId};

/// The keywords this crate implements.
///
/// A schema that uses any other keyword is refused when it is read. Annotations
/// are in the list because they constrain nothing: allowing them costs no
/// enforcement and refusing them would refuse a schema for being documented.
pub const KEYWORDS: [&str; 10] = [
    "additionalProperties",
    "anyOf",
    "description",
    "enum",
    "items",
    "minimum",
    "properties",
    "required",
    "title",
    "type",
];

/// The JSON type names `type` may name.
const TYPE_NAMES: [&str; 7] = [
    "array", "boolean", "integer", "null", "number", "object", "string",
];

/// How deep the walk may go before it gives up.
///
/// A schema is written by hand and a report comes from a model. The bound is
/// there so a deeply nested value costs a refusal rather than a stack overflow.
pub const MAX_DEPTH: usize = 16;

/// Why a report did not match a role's schema.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SchemaError {
    path: String,
    detail: String,
}

impl SchemaError {
    /// Where in the report the problem is, starting at `$`.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// What was wrong, in the model's words.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// A refusal at `path` with `detail` for the model.
    ///
    /// The schema walk builds its own refusals with this. The mentor's role
    /// door also builds one here, from the path and sentence of the typed
    /// reader it runs after the walk: the JSON subset cannot state that a
    /// claims answer has at least one claim, and a role-wide error type must
    /// not grow a second way to say it.
    pub(crate) fn at(path: &str, detail: impl Into<String>) -> Self {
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

/// A report that matched its role's schema.
///
/// The proof that a consumer is holding an answer it may apply, when it comes
/// from [`Role::validate_output`](crate::replen_roles::Role::validate_output). Constructed by
/// [`OutputSchema::validate`] and by nothing else; that walk is shape only for
/// the mentor, whose empty-answer refusal is in the role door, so a `Validated`
/// minted from the schema alone is not a valid mentor answer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Validated {
    role: RoleId,
    value: Value,
}

impl Validated {
    /// The role whose schema the report matched.
    #[must_use]
    pub const fn role(&self) -> RoleId {
        self.role
    }

    /// The report, borrowed.
    #[must_use]
    pub const fn value(&self) -> &Value {
        &self.value
    }

    /// The report, taken.
    #[must_use]
    pub fn into_value(self) -> Value {
        self.value
    }
}

/// One role's output schema.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OutputSchema {
    role: RoleId,
    schema: Value,
}

impl OutputSchema {
    /// Read a schema for `role`.
    ///
    /// # Errors
    ///
    /// [`RoleError::UnsupportedKeyword`] for a keyword outside [`KEYWORDS`], and
    /// [`RoleError::SchemaShape`] for a keyword whose value is not the shape the
    /// keyword needs. Both are refusals at load, because a schema the checker
    /// cannot read is a contract the harness cannot keep.
    pub fn parse(role: RoleId, schema: Value) -> Result<Self, RoleError> {
        expressible(&schema, "$", 0)?;
        Ok(Self { role, schema })
    }

    /// The role the schema belongs to.
    #[must_use]
    pub const fn role(&self) -> RoleId {
        self.role
    }

    /// The schema itself, for a record or a test.
    #[must_use]
    pub const fn schema(&self) -> &Value {
        &self.schema
    }

    /// Check a report against the schema's own walk.
    ///
    /// This mints a [`Validated`] for anything the schema can state. It is not
    /// the whole door for a role whose contract has a rule the JSON subset
    /// cannot express: a mentor answer with an empty `claims` array passes this
    /// walk and is refused by
    /// [`Role::validate_output`](crate::replen_roles::Role::validate_output), which runs the
    /// typed reader after it. A consumer admitting a report calls that method;
    /// this one checks shape and, for the plan, the step graph and the research
    /// record's meaning ([`crate::replen_roles::research::check`]).
    ///
    /// # Errors
    ///
    /// [`SchemaError`] naming the first value that does not match, its path, and
    /// why. The first, because a model given one complaint fixes it; a list of
    /// five is a list it works through in five turns.
    pub fn validate(&self, value: &Value) -> Result<Validated, SchemaError> {
        // The plan's step graph is a semantic contract the JSON subset cannot
        // express: a weight above 1 is an epic, an epic has children, a parent
        // names an epic's title, and the relation is one level. It is checked
        // before the generic walk so a refusal names the step by title, not by
        // its index alone. A report whose shape the walk will refuse is left
        // to the walk.
        if self.role == RoleId::Plan {
            check_plan(value)?;
        }
        check(&self.schema, value, "$", 0)?;
        // The plan's research record is checked in two halves, in this order.
        // The walk above enforces what JSON can state about it - the required
        // keys, the closed verdict and reason sets, "a reject carries a
        // reason". `crate::replen_roles::research::check` then enforces what the subset cannot
        // state and what makes the record evidence rather than a summary: text
        // that is not blank, an empty search that names its gap, a degraded
        // source the gap names. Shape first, because the meaning rules read
        // values the walk has already typed.
        if self.role == RoleId::Plan {
            crate::replen_roles::research::check(value)?;
        }
        Ok(Validated {
            role: self.role,
            value: value.clone(),
        })
    }
}

/// Refuse a schema this crate cannot enforce whole.
fn expressible(schema: &Value, path: &str, depth: usize) -> Result<(), RoleError> {
    if depth > MAX_DEPTH {
        return Err(RoleError::SchemaShape {
            path: path.to_owned(),
            detail: format!("nested deeper than {MAX_DEPTH} levels"),
        });
    }
    let Some(object) = schema.as_object() else {
        return Err(RoleError::SchemaShape {
            path: path.to_owned(),
            detail: String::from("a schema is an object; a boolean schema is not implemented"),
        });
    };
    for (keyword, value) in object {
        match keyword.as_str() {
            "type" => types(value, path)?,
            "enum" => {
                let Some(values) = value.as_array() else {
                    return Err(shape(path, "`enum` is an array of values"));
                };
                if values.is_empty() {
                    return Err(shape(path, "`enum` accepts no value at all"));
                }
            }
            "properties" => {
                let Some(properties) = value.as_object() else {
                    return Err(shape(path, "`properties` is an object of schemas"));
                };
                for (name, subschema) in properties {
                    expressible(subschema, &format!("{path}.{name}"), depth + 1)?;
                }
            }
            "required" => {
                let Some(names) = value.as_array() else {
                    return Err(shape(path, "`required` is an array of key names"));
                };
                for name in names {
                    if !name.is_string() {
                        return Err(shape(path, "`required` is an array of key names"));
                    }
                }
            }
            "additionalProperties" => {
                if !value.is_boolean() {
                    return Err(shape(
                        path,
                        "`additionalProperties` is `true` or `false`; a schema here is not \
                         implemented",
                    ));
                }
            }
            "items" => expressible(value, &format!("{path}[]"), depth + 1)?,
            "minimum" => {
                // A bound needs a number to apply to, and the subset compares
                // numbers only. A `minimum` beside `type: "string"` would be a
                // constraint the checker never runs, so it is refused here
                // rather than loaded and ignored.
                if !value.is_number() {
                    return Err(shape(path, "`minimum` is a number"));
                }
                let numeric = object
                    .get("type")
                    .and_then(type_names)
                    .is_some_and(|names| {
                        !names.is_empty()
                            && names
                                .iter()
                                .all(|name| *name == "number" || *name == "integer")
                    });
                if !numeric {
                    return Err(shape(
                        path,
                        "`minimum` bounds a number, so the schema carrying it names \
                         `number` or `integer` in `type`",
                    ));
                }
            }
            "anyOf" => {
                let Some(alternatives) = value.as_array() else {
                    return Err(shape(path, "`anyOf` is an array of schemas"));
                };
                if alternatives.is_empty() {
                    return Err(shape(path, "`anyOf` with no alternative accepts nothing"));
                }
                for (index, alternative) in alternatives.iter().enumerate() {
                    expressible(alternative, &format!("{path}|{index}"), depth + 1)?;
                }
            }
            "title" | "description" => {
                if !value.is_string() {
                    return Err(shape(path, "`title` and `description` are strings"));
                }
            }
            other => {
                return Err(RoleError::UnsupportedKeyword {
                    path: path.to_owned(),
                    keyword: other.to_owned(),
                });
            }
        }
    }
    Ok(())
}

/// `type`: one name, or a list of them, each a JSON type name.
fn types(value: &Value, path: &str) -> Result<(), RoleError> {
    let names: Vec<&Value> = match value {
        Value::String(_) => vec![value],
        Value::Array(names) => names.iter().collect(),
        _ => return Err(shape(path, "`type` is a type name or an array of them")),
    };
    for name in names {
        let Some(name) = name.as_str() else {
            return Err(shape(path, "`type` is a type name or an array of them"));
        };
        if !TYPE_NAMES.contains(&name) {
            return Err(shape(
                path,
                format!(
                    "`{name}` is not a JSON type; the types are {}",
                    TYPE_NAMES.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

/// The names a `type` keyword lists, or `None` when it is not readable as one.
///
/// `types` refuses a `type` it cannot read; this reads one only to answer what
/// `minimum` may be attached to, so an unreadable `type` is reported by `types`
/// and here means "no numeric type named".
fn type_names(types: &Value) -> Option<Vec<&str>> {
    match types {
        Value::String(name) => Some(vec![name.as_str()]),
        Value::Array(names) => names.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

/// A keyword whose value has the wrong shape.
fn shape(path: &str, detail: impl Into<String>) -> RoleError {
    RoleError::SchemaShape {
        path: path.to_owned(),
        detail: detail.into(),
    }
}

/// Check one value against one schema node.
fn check(schema: &Value, value: &Value, path: &str, depth: usize) -> Result<(), SchemaError> {
    if depth > MAX_DEPTH {
        return Err(SchemaError::at(
            path,
            format!("nested deeper than {MAX_DEPTH} levels"),
        ));
    }
    // Every node here was checked by `expressible`, so an object is guaranteed.
    // A non-object is refused rather than skipped: skipping would enforce less
    // than the schema states, which is the failure this module exists to
    // prevent.
    let Some(object) = schema.as_object() else {
        return Err(SchemaError::at(path, "the schema node is not an object"));
    };
    if let Some(alternatives) = object.get("anyOf").and_then(Value::as_array) {
        let mut first: Option<SchemaError> = None;
        let mut matched = false;
        for alternative in alternatives {
            match check(alternative, value, path, depth + 1) {
                Ok(()) => {
                    matched = true;
                    break;
                }
                Err(error) => {
                    if first.is_none() {
                        first = Some(error);
                    }
                }
            }
        }
        if !matched {
            let detail = first.map_or_else(
                || String::from("no alternative matched"),
                |error| format!("the closest alternative said `{error}`"),
            );
            return Err(SchemaError::at(path, detail));
        }
    }
    if let Some(types) = object.get("type") {
        check_type(types, value, path)?;
    }
    if let Some(allowed) = object.get("enum").and_then(Value::as_array)
        && !allowed.iter().any(|candidate| candidate == value)
    {
        return Err(SchemaError::at(
            path,
            format!("expected one of {allowed:?}, found {value}"),
        ));
    }
    // `minimum` is checked after `type`, so a value of the wrong type is
    // refused by the type rule with the type's own message, and this one only
    // ever sees a number. A non-numeric instance under a numeric type has
    // already been refused above.
    if let Some(minimum) = object.get("minimum")
        && value.is_number()
        && !at_or_above(value, minimum)
    {
        return Err(SchemaError::at(
            path,
            format!("expected a number of at least {minimum}, found {value}"),
        ));
    }
    match value {
        Value::Object(fields) => check_object(object, fields, path, depth),
        Value::Array(items) => check_array(object, items, path, depth),
        _ => Ok(()),
    }
}

/// `type`: one name or a list, matched against the value's JSON type.
fn check_type(types: &Value, value: &Value, path: &str) -> Result<(), SchemaError> {
    let matches = match types {
        Value::String(name) => matches_type(name, value),
        Value::Array(names) => names
            .iter()
            .filter_map(Value::as_str)
            .any(|name| matches_type(name, value)),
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
        // An integer is a number with nothing after the point. `3.0` counts: a
        // JSON encoder that wrote `3.0` for an integer is common, and refusing
        // it would refuse a correct report.
        "integer" => {
            value.as_i64().is_some()
                || value.as_u64().is_some()
                || value.as_f64().is_some_and(|number| number.fract() == 0.0)
        }
        "string" => value.is_string(),
        _ => false,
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

/// Whether a numeric instance is at or above `minimum`.
///
/// Integers are compared as `i128`, so a bound near `u64::MAX` is exact; when
/// either side is a float, the two are compared as `f64`, the only comparison
/// JSON numbers of different shapes share. A comparison this crate cannot make
/// is `false`, which refuses rather than accepts: the same direction the rest
/// of this module refuses in.
fn at_or_above(value: &Value, minimum: &Value) -> bool {
    if let (Some(value), Some(minimum)) = (as_i128(value), as_i128(minimum)) {
        return value >= minimum;
    }
    match (value.as_f64(), minimum.as_f64()) {
        (Some(value), Some(minimum)) => value >= minimum,
        _ => false,
    }
}

/// A JSON integer as `i128`, or `None` when the value is not an integer.
fn as_i128(value: &Value) -> Option<i128> {
    if let Some(value) = value.as_i64() {
        return Some(i128::from(value));
    }
    value.as_u64().map(i128::from)
}

/// `required`, `properties` and `additionalProperties`.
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
                    format!("the required key `{name}` is missing"),
                ));
            }
        }
    }
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(properties) = properties {
        for (name, subschema) in properties {
            if let Some(value) = fields.get(name) {
                check(subschema, value, &format!("{path}.{name}"), depth + 1)?;
            }
        }
    }
    if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
        for name in fields.keys() {
            if !properties.is_some_and(|properties| properties.contains_key(name)) {
                return Err(SchemaError::at(
                    path,
                    format!("the key `{name}` is not one this schema declares"),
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
        check(items_schema, item, &format!("{path}[{index}]"), depth + 1)?;
    }
    Ok(())
}

/// One plan step, read far enough for the step-graph rules.
struct PlanStep<'a> {
    title: &'a str,
    weight: u32,
    kind: &'a str,
    parent: Option<&'a str>,
}

/// The plan's step graph: weight, kind and parent, checked together.
///
/// The generic schema checks a step's shape; these rules are about the steps
/// as a graph, which this crate's JSON subset cannot state. Every refusal
/// names the offending step by title. A report the generic walk will refuse is
/// left to it: `Ok(())` here means "no semantic defect found in what is
/// readable", not "the report is valid".
fn check_plan(report: &Value) -> Result<(), SchemaError> {
    let Some(steps) = report.get("steps").and_then(Value::as_array) else {
        return Ok(());
    };
    let mut parsed: Vec<PlanStep<'_>> = Vec::with_capacity(steps.len());
    for (index, step) in steps.iter().enumerate() {
        let Some(parsed_step) = readable_step(index, step)? else {
            return Ok(());
        };
        parsed.push(parsed_step);
    }
    check_kinds(&parsed)?;
    check_relations(&parsed)
}

/// Parse one step the generic walk can read, or `None` when it should refuse.
///
/// Every `None` is a shape the generic schema already names, which is why this
/// function does not duplicate the message. A weight the board cannot carry is
/// the one refusal this module owns.
fn readable_step(index: usize, step: &Value) -> Result<Option<PlanStep<'_>>, SchemaError> {
    let path = format!("$.steps[{index}]");
    let Some(step) = step.as_object() else {
        return Ok(None);
    };
    let Some(title) = step.get("title").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(raw_weight) = step.get("weight") else {
        return Ok(None);
    };
    if !is_integer(raw_weight) {
        return Ok(None);
    }
    let Some(weight) = weight_of(raw_weight) else {
        return Err(SchemaError::at(
            &format!("{path}.weight"),
            format!(
                "step `{title}` has weight {raw_weight}; a weight is a positive \
                 task level (at least 1) the board can carry"
            ),
        ));
    };
    let kind = match step.get("kind") {
        None => "implement",
        Some(Value::String(kind)) => kind.as_str(),
        Some(_) => return Ok(None),
    };
    let parent = match step.get("parent") {
        None => None,
        Some(Value::String(parent)) => Some(parent.as_str()),
        Some(_) => return Ok(None),
    };
    Ok(Some(PlanStep {
        title,
        weight,
        kind,
        parent,
    }))
}

/// Every kind is in the board's vocabulary before a relation reads it.
fn check_kinds(parsed: &[PlanStep<'_>]) -> Result<(), SchemaError> {
    for (index, step) in parsed.iter().enumerate() {
        if !PLAN_KINDS.contains(&step.kind) {
            return Err(SchemaError::at(
                &format!("$.steps[{index}].kind"),
                format!(
                    "step `{}` has kind `{}`, which is not one of {}",
                    step.title,
                    step.kind,
                    PLAN_KINDS.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

/// The epic-or-slice graph: one level, weight 1 for a child, one parent.
fn check_relations(parsed: &[PlanStep<'_>]) -> Result<(), SchemaError> {
    for (index, step) in parsed.iter().enumerate() {
        let path = format!("$.steps[{index}]");
        if step.kind == "epic" {
            if let Some(parent) = step.parent {
                return Err(SchemaError::at(
                    &format!("{path}.parent"),
                    format!(
                        "epic `{}` names parent `{parent}`; an epic may not be a child, \
                         because the relation is one level",
                        step.title
                    ),
                ));
            }
            if !parsed
                .iter()
                .any(|candidate| candidate.parent == Some(step.title))
            {
                return Err(SchemaError::at(
                    &path,
                    format!(
                        "epic `{}` has no children; an epic is a contract and must name \
                         at least one child",
                        step.title
                    ),
                ));
            }
            continue;
        }
        if let Some(parent) = step.parent {
            if step.weight > 1 {
                return Err(SchemaError::at(
                    &path,
                    format!(
                        "step `{}` has weight {}; a child of an epic is a slice and has \
                         weight 1",
                        step.title, step.weight
                    ),
                ));
            }
            let matches: Vec<&PlanStep<'_>> = parsed
                .iter()
                .filter(|candidate| candidate.title == parent)
                .collect();
            match matches.as_slice() {
                [] => {
                    return Err(SchemaError::at(
                        &format!("{path}.parent"),
                        format!(
                            "step `{}` names parent `{parent}`, which is not a step in \
                             this plan",
                            step.title
                        ),
                    ));
                }
                [epic] if epic.kind == "epic" => {}
                [not_epic] => {
                    return Err(SchemaError::at(
                        &format!("{path}.parent"),
                        format!(
                            "step `{}` names parent `{parent}`, which is `{}`, not an epic",
                            step.title, not_epic.kind
                        ),
                    ));
                }
                _ => {
                    return Err(SchemaError::at(
                        &format!("{path}.parent"),
                        format!(
                            "step `{}` names parent `{parent}`, which two steps carry; a \
                             parent must name one epic",
                            step.title
                        ),
                    ));
                }
            }
        } else if step.weight > 1 {
            return Err(SchemaError::at(
                &path,
                format!(
                    "step `{}` has weight {}; a step of weight > 1 must be an epic with \
                     children",
                    step.title, step.weight
                ),
            ));
        }
    }
    Ok(())
}

/// Whether a value is an integer by the schema's own rule.
fn is_integer(value: &Value) -> bool {
    value.as_i64().is_some()
        || value.as_u64().is_some()
        || value.as_f64().is_some_and(|number| number.fract() == 0.0)
}

/// A step's weight as the board carries it, or `None` outside a positive u32.
///
/// The schema calls `3.0` an integer because encoders write it that way; the
/// board stores a `u32`, so this reads the same rule and refuses a value the
/// board cannot carry. `check_plan` is the only caller: the board's refusal is
/// structural, `item_of` returning a `Result` that `Board::composed`
/// propagates, and `board.rs` neither imports nor calls this function.
pub(crate) fn weight_of(value: &Value) -> Option<u32> {
    if let Some(weight) = value.as_u64() {
        return u32::try_from(weight).ok().filter(|weight| *weight > 0);
    }
    if let Some(weight) = value.as_i64() {
        return u32::try_from(weight).ok().filter(|weight| *weight > 0);
    }
    let number = value.as_f64()?;
    if number.fract() != 0.0 || !(1.0..=f64::from(u32::MAX)).contains(&number) {
        return None;
    }
    // The range and fraction checks above prove the value is an exact integer
    // the board can carry; formatting and parsing it back is the checked
    // conversion, with no float-to-integer cast to truncate.
    format!("{number:.0}").parse::<u32>().ok()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{KEYWORDS, MAX_DEPTH, OutputSchema, SchemaError};
    use crate::replen_roles::error::RoleError;
    use crate::replen_roles::role::{Role, RoleId};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn schema() -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "verdict": { "enum": ["pass", "fail"] },
                "findings": {
                    "type": "array",
                    "items": {
                        "anyOf": [
                            { "type": "string" },
                            {
                                "type": "object",
                                "properties": { "blocking": { "type": "boolean" } },
                                "required": ["blocking"],
                                "additionalProperties": false
                            }
                        ]
                    }
                }
            },
            "required": ["verdict", "findings"],
            "additionalProperties": false
        })
    }

    #[test]
    fn a_report_that_matches_the_schema_becomes_a_validated_output() -> Fallible {
        let schema = OutputSchema::parse(RoleId::Implementer, schema())?;
        let report = json!({ "verdict": "pass", "findings": [] });
        let validated = schema.validate(&report)?;
        assert_eq!(validated.role(), RoleId::Implementer);
        assert_eq!(validated.value(), &report);
        let report =
            json!({ "verdict": "fail", "findings": ["the gate is red", { "blocking": true }] });
        schema.validate(&report)?;
        Ok(())
    }

    #[test]
    fn a_malformed_report_is_refused_with_its_path() {
        let Ok(schema) = OutputSchema::parse(RoleId::Implementer, schema()) else {
            panic!("the test schema must load");
        };
        let cases = [
            (json!({}), "$"),
            (json!({ "verdict": "maybe", "findings": [] }), "$.verdict"),
            (
                json!({ "verdict": "pass", "findings": [3] }),
                "$.findings[0]",
            ),
            (
                json!({ "verdict": "pass", "findings": [{ "blocking": "yes" }] }),
                "$.findings[0]",
            ),
            (
                json!({ "verdict": "pass", "findings": [], "extra": 1 }),
                "$",
            ),
            (json!("a string"), "$"),
        ];
        for (report, expected) in cases {
            let error = schema.validate(&report).err();
            let Some(error) = error else {
                panic!("{report} was accepted");
            };
            assert_eq!(error.path(), expected, "{report}: {error}");
        }
    }

    #[test]
    fn an_integer_is_not_a_fraction() -> Fallible {
        let schema = OutputSchema::parse(
            RoleId::Plan,
            json!({ "type": "object", "properties": { "weight": { "type": "integer" } } }),
        )?;
        schema.validate(&json!({ "weight": 2 }))?;
        assert!(schema.validate(&json!({ "weight": 2.5 })).is_err());
        Ok(())
    }

    #[test]
    fn a_schema_keyword_the_checker_does_not_implement_is_refused() -> Fallible {
        let unsupported = [
            json!({ "$ref": "#/definitions/report" }),
            json!({ "type": "object", "oneOf": [{ "type": "object" }] }),
            json!({ "type": "string", "pattern": "^a" }),
            // `minimum` was in this list until A6.42. It is not here now
            // because it has a check and a test of its own below, not because
            // the checker started ignoring it: a keyword that is skipped is a
            // constraint the harness states and does not enforce.
            json!({ "type": "integer", "maximum": 3 }),
            json!({ "type": "string", "format": "date" }),
            json!({ "type": "object", "properties": { "x": { "not": {} } } }),
        ];
        for schema in unsupported {
            let error = OutputSchema::parse(RoleId::Plan, schema.clone());
            assert!(
                matches!(error, Err(RoleError::UnsupportedKeyword { .. })),
                "{schema} was accepted"
            );
        }
        // The keyword that is unsupported is named, so the reader is told what
        // to rewrite rather than that the schema is bad.
        let error = OutputSchema::parse(RoleId::Plan, json!({ "pattern": "^a" }));
        assert!(matches!(
            error,
            Err(RoleError::UnsupportedKeyword { ref keyword, .. }) if keyword == "pattern"
        ));
        assert!(KEYWORDS.contains(&"anyOf"));
        assert!(KEYWORDS.contains(&"minimum"));
        Ok(())
    }

    #[test]
    fn a_minimum_is_enforced_on_the_numbers_it_bounds() -> Fallible {
        let schema = OutputSchema::parse(
            RoleId::Plan,
            json!({ "type": "object", "properties": { "weight": { "type": "integer", "minimum": 1 } } }),
        )?;
        for weight in [json!(1), json!(2), json!(u32::MAX)] {
            schema.validate(&json!({ "weight": weight }))?;
        }
        for weight in [json!(0), json!(-1)] {
            let Some(error) = schema.validate(&json!({ "weight": weight })).err() else {
                return Err(format!("weight {weight} was accepted").into());
            };
            assert_eq!(error.path(), "$.weight", "{weight}: {error}");
            assert!(error.detail().contains("at least 1"), "{weight}: {error}");
            assert!(
                error.detail().contains(&weight.to_string()),
                "{weight}: {error}"
            );
        }
        // A float bound is a number too, and it compares as one.
        let schema = OutputSchema::parse(
            RoleId::Plan,
            json!({ "type": "object", "properties": { "t": { "type": "number", "minimum": 0.5 } } }),
        )?;
        schema.validate(&json!({ "t": 0.5 }))?;
        assert!(schema.validate(&json!({ "t": 0.4 })).is_err());
        // A fraction under the bound is the bound's refusal too, because the
        // type rule accepts every number here.
        let error = schema.validate(&json!({ "t": -1.5 })).err();
        let Some(error) = error else {
            return Err("a number below the bound was accepted".into());
        };
        assert!(error.detail().contains("at least 0.5"), "{error}");
        Ok(())
    }

    #[test]
    fn a_minimum_the_checker_cannot_apply_is_refused_at_load() {
        // A bound beside a non-numeric type, or a bound that is not a number,
        // is a constraint the subset would never run. Both are refused by the
        // compiler with the reason, not loaded and ignored.
        let malformed = [
            json!({ "type": "string", "minimum": 1 }),
            json!({ "type": ["integer", "string"], "minimum": 1 }),
            json!({ "minimum": 1 }),
            json!({ "type": "integer", "minimum": "1" }),
            json!({ "type": "integer", "minimum": null }),
        ];
        for schema in malformed {
            let error = OutputSchema::parse(RoleId::Plan, schema.clone());
            let Err(RoleError::SchemaShape { path, detail }) = error else {
                panic!("{schema} was accepted or refused for the wrong reason");
            };
            assert_eq!(path, "$", "{schema}");
            assert!(
                detail.contains("`minimum`") && detail.contains("number"),
                "{schema}: {detail}"
            );
        }
    }

    #[test]
    fn a_schema_whose_keyword_has_the_wrong_shape_is_refused() {
        let malformed = [
            json!("not a schema"),
            json!({ "type": 3 }),
            json!({ "type": "map" }),
            json!({ "enum": "pass" }),
            json!({ "enum": [] }),
            json!({ "properties": [] }),
            json!({ "required": [1] }),
            json!({ "additionalProperties": "no" }),
            json!({ "additionalProperties": { "type": "string" } }),
            json!({ "anyOf": [] }),
            json!({ "items": 3 }),
            json!({ "title": 1 }),
        ];
        for schema in malformed {
            let error = OutputSchema::parse(RoleId::Plan, schema.clone());
            assert!(
                matches!(error, Err(RoleError::SchemaShape { .. })),
                "{schema} was accepted"
            );
        }
    }

    #[test]
    fn nesting_past_the_bound_is_refused_rather_than_overflowing() -> Fallible {
        let mut schema = json!({ "type": "object" });
        let mut value = json!(1);
        for _ in 0..MAX_DEPTH + 4 {
            schema = json!({ "type": "object", "properties": { "n": schema } });
            value = json!({ "n": value });
        }
        // A schema past the bound is refused at load, which is the earlier of
        // the two refusals and the one that names the schema.
        assert!(matches!(
            OutputSchema::parse(RoleId::Plan, schema),
            Err(RoleError::SchemaShape { .. })
        ));
        Ok(())
    }

    /// A plan report with the given steps and a note.
    ///
    /// The research record is the shape a plan that did not look anything up
    /// writes: the key is required, and `skipped` is how a plan says so. The
    /// tests below are about the step graph, so each of them also proves that a
    /// plan written without research is a valid plan.
    fn plan_report(steps: &Value) -> Value {
        json!({
            "steps": steps,
            "notes": "the plan's notes",
            "research": {
                "searches": [],
                "findings": [],
                "gaps": [],
                "skipped": "these tests are about the step graph"
            }
        })
    }

    /// The refusal a plan report earns, or an error when it is accepted.
    ///
    /// The return type is [`SchemaError`], so every test below holds the
    /// refusal to the type the validator promises as well as to its message.
    fn refused(report: &Value) -> Result<SchemaError, Box<dyn std::error::Error>> {
        let plan = Role::of(RoleId::Plan)?;
        match plan.validate_output(report) {
            Ok(_) => Err(format!("the plan was accepted: {report}").into()),
            Err(error) => Ok(error),
        }
    }

    #[test]
    fn a_weight_at_the_u32_edge_is_read_and_one_past_it_is_refused() {
        assert_eq!(
            super::weight_of(&json!(4_294_967_295.0)),
            Some(u32::MAX),
            "the largest u32 weight is carried"
        );
        assert_eq!(
            super::weight_of(&json!(4_294_967_296.0)),
            None,
            "one past the largest u32 is refused, not truncated"
        );
        assert_eq!(
            super::weight_of(&json!(-1.0)),
            None,
            "a negative is refused"
        );
    }

    #[test]
    fn a_non_epic_step_of_weight_greater_than_one_is_refused() -> Fallible {
        let error = refused(&plan_report(&json!([
            { "title": "add the parser", "weight": 2 }
        ])))?;
        assert_eq!(error.path(), "$.steps[0]");
        assert!(error.detail().contains("add the parser"), "{error}");
        assert!(error.detail().contains("weight 2"), "{error}");
        Ok(())
    }

    #[test]
    fn an_epic_with_no_children_is_refused() -> Fallible {
        let error = refused(&plan_report(&json!([
            { "title": "split the crate", "weight": 2, "kind": "epic" }
        ])))?;
        assert_eq!(error.path(), "$.steps[0]");
        assert!(error.detail().contains("split the crate"), "{error}");
        assert!(error.detail().contains("no children"), "{error}");
        Ok(())
    }

    #[test]
    fn a_child_of_a_missing_parent_is_refused() -> Fallible {
        let error = refused(&plan_report(&json!([
            { "title": "read the parser", "weight": 1, "parent": "split the crates" }
        ])))?;
        assert_eq!(error.path(), "$.steps[0].parent");
        assert!(error.detail().contains("read the parser"), "{error}");
        assert!(error.detail().contains("split the crates"), "{error}");
        Ok(())
    }

    #[test]
    fn a_child_of_a_non_epic_parent_is_refused() -> Fallible {
        let error = refused(&plan_report(&json!([
            { "title": "add the parser", "weight": 1 },
            { "title": "read the parser", "weight": 1, "parent": "add the parser" }
        ])))?;
        assert_eq!(error.path(), "$.steps[1].parent");
        assert!(error.detail().contains("read the parser"), "{error}");
        assert!(error.detail().contains("add the parser"), "{error}");
        assert!(error.detail().contains("not an epic"), "{error}");
        Ok(())
    }

    #[test]
    fn a_child_of_weight_greater_than_one_is_refused() -> Fallible {
        let error = refused(&plan_report(&json!([
            { "title": "split the crate", "weight": 2, "kind": "epic" },
            { "title": "read the parser", "weight": 2, "parent": "split the crate" }
        ])))?;
        assert_eq!(error.path(), "$.steps[1]");
        assert!(error.detail().contains("read the parser"), "{error}");
        assert!(error.detail().contains("weight 1"), "{error}");
        Ok(())
    }

    #[test]
    fn a_nested_epic_is_refused() -> Fallible {
        let error = refused(&plan_report(&json!([
            { "title": "split the crate", "weight": 2, "kind": "epic" },
            {
                "title": "read the parser",
                "weight": 1,
                "kind": "epic",
                "parent": "split the crate"
            }
        ])))?;
        assert_eq!(error.path(), "$.steps[1].parent");
        assert!(error.detail().contains("read the parser"), "{error}");
        assert!(error.detail().contains("one level"), "{error}");
        Ok(())
    }

    #[test]
    fn a_kind_outside_the_list_is_refused() -> Fallible {
        let error = refused(&plan_report(&json!([
            { "title": "add the parser", "weight": 1, "kind": "slice" }
        ])))?;
        assert_eq!(error.path(), "$.steps[0].kind");
        assert!(error.detail().contains("add the parser"), "{error}");
        assert!(error.detail().contains("slice"), "{error}");
        Ok(())
    }

    #[test]
    fn a_parent_that_two_steps_carry_is_refused() -> Fallible {
        let error = refused(&plan_report(&json!([
            { "title": "split the crate", "weight": 2, "kind": "epic" },
            { "title": "split the crate", "weight": 2, "kind": "epic" },
            { "title": "read the parser", "weight": 1, "parent": "split the crate" }
        ])))?;
        assert_eq!(error.path(), "$.steps[2].parent");
        assert!(error.detail().contains("read the parser"), "{error}");
        assert!(error.detail().contains("two steps"), "{error}");
        Ok(())
    }

    #[test]
    fn a_weight_the_board_cannot_carry_is_refused() -> Fallible {
        let error = refused(&plan_report(&json!([
            { "title": "add the parser", "weight": 0 }
        ])))?;
        assert_eq!(error.path(), "$.steps[0].weight");
        assert!(error.detail().contains("add the parser"), "{error}");
        assert!(error.detail().contains("positive"), "{error}");
        Ok(())
    }

    #[test]
    fn a_weight_below_the_bound_is_refused_by_the_validator_itself() -> Fallible {
        // 0 and -1 are integers the type rule accepts, and both are refused by
        // `validate_output` with the step's path and the bound - not by
        // `Board::composed`, and not by a message that only says the weight is
        // wrong. On a real plan report the rule that fires is `check_plan`'s:
        // it runs before the walk and `weight_of` rejects the value, so the
        // schema's own `minimum` is shadowed here. What the schema's generic
        // `minimum` check does is pinned by
        // `a_minimum_is_enforced_on_the_numbers_it_bounds`, on a schema
        // `check_plan` has nothing to say about.
        for (weight, shown) in [(json!(0), "0"), (json!(-1), "-1")] {
            let error = refused(&plan_report(&json!([
                { "title": "add the parser", "weight": weight }
            ])))?;
            assert_eq!(error.path(), "$.steps[0].weight", "{shown}: {error}");
            assert!(
                error.detail().contains("add the parser"),
                "{shown}: {error}"
            );
            assert!(error.detail().contains(shown), "{shown}: {error}");
            assert!(
                error.detail().contains("at least 1"),
                "{shown}: the bound is not named: {error}"
            );
        }

        // The bound is declarative as well as checked, so a schema reader sees
        // it and the walk enforces it independently of `check_plan`. The type
        // stays `integer`: a `number` here would accept `2.5`.
        let plan = Role::of(RoleId::Plan)?;
        let weight = plan
            .output()
            .schema()
            .pointer("/properties/steps/items/properties/weight")
            .ok_or("the plan schema declares no weight")?;
        assert_eq!(weight.get("minimum"), Some(&json!(1)));
        assert_eq!(weight.get("type"), Some(&json!("integer")));
        Ok(())
    }

    #[test]
    fn an_epic_with_two_children_is_a_valid_plan() -> Fallible {
        let plan = Role::of(RoleId::Plan)?;
        let report = plan_report(&json!([
            { "title": "split the role text", "weight": 2, "kind": "epic" },
            {
                "title": "write the schema",
                "weight": 1,
                "parent": "split the role text"
            },
            {
                "title": "write the prose",
                "weight": 1,
                "kind": "docs",
                "parent": "split the role text"
            }
        ]));
        let validated = plan.validate_output(&report)?;
        assert_eq!(validated.role(), RoleId::Plan);
        // A weight written as an integer-valued float is an integer to the
        // schema; the graph rules read it the same way.
        let report = plan_report(&json!([
            { "title": "one slice", "weight": 1.0 }
        ]));
        plan.validate_output(&report)?;
        Ok(())
    }
}
