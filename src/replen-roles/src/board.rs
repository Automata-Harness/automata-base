//! The board a plan-shaped session authors.
//!
//! A board is built from the plan agent's answer and from nothing else:
//! [`Board::composed`] takes a [`Validated`] and refuses one that is not a plan,
//! so a reviewer's verdict cannot be turned into a board. An item is what the
//! plan agent named - a title, a weight, a kind, an optional parent and its
//! dependencies - and the plan's schema and step-graph rules are what guarantee
//! the five are coherent. The kind and parent are H8.53's front-matter
//! spellings, so the plan writes to the board without a second vocabulary.
//!
//! # Why this is not in `session.rs`
//!
//! `session.rs` is the dispatcher: it reads a role's declaration and decides
//! what the session is for. It names no [`RoleId`] variant, and a test holds it
//! to that, so "the mode is read from the declaration and never matched on the
//! name" is falsifiable rather than a claim. The one place a role id has to be
//! named is here, where a report's provenance is checked, and it is a separate
//! file so the scan can tell the two apart.
//!
//! Moving an item between its states is not here. That is `replen-orchestrator`'s,
//! which is why the orchestrator is subagent-only: it is dispatched against a
//! board another agent is driving.

use serde_json::Value;

use crate::replen_roles::error::RoleError;
use crate::replen_roles::role::RoleId;
use crate::replen_roles::schema::Validated;

/// The board a plan-shaped session authors.
///
/// Built by [`Board::composed`]. There is no `new` and no way to add an item: a
/// board that nobody composed from a plan is a list, and the point of the type
/// is that the plan is what makes one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Board {
    items: Vec<Item>,
}

impl Board {
    /// The board a plan report describes.
    ///
    /// # Errors
    ///
    /// [`RoleError::WrongReport`] when the report is not the plan agent's. A
    /// verdict, an implementer's report and an orchestrator's wave are all
    /// answers to other questions, and none of them is a plan.
    ///
    /// [`RoleError::SchemaShape`] when a step carries a value the board cannot
    /// read - a weight that is not a positive integer, a title that is not a
    /// string, or a `kind`, `parent` or `deps` of the wrong type. The refusal
    /// names the step by index and title and quotes the value: a step the board
    /// cannot carry never leaves the board short without saying so.
    pub fn composed(plan: &Validated) -> Result<Self, RoleError> {
        if plan.role() != RoleId::Plan {
            return Err(RoleError::WrongReport {
                expected: RoleId::Plan,
                found: plan.role(),
            });
        }
        // The plan schema requires `steps` and, in each step, `title` and
        // `weight`; `kind`, `parent` and `deps` are optional. Every read below
        // is fallible anyway. A board that skipped a step it could not read
        // would report a plan of five as a board of four, and the missing work
        // would only be noticed when it never appeared; so a step the board
        // cannot carry is a refusal that names it, never a step dropped on the
        // floor. That is why this function returns a `Result` and why the
        // projection returns one too: the safety cannot rest on a second
        // function's checks staying in step with this one.
        let steps = plan
            .value()
            .get("steps")
            .and_then(Value::as_array)
            .ok_or_else(|| RoleError::SchemaShape {
                path: String::from("$.steps"),
                detail: String::from(
                    "a plan carries `steps` as an array; this one has none the board can read",
                ),
            })?;
        let mut items = Vec::with_capacity(steps.len());
        for (index, step) in steps.iter().enumerate() {
            items.push(item_of(index, step)?);
        }
        Ok(Self { items })
    }

    /// The items, in the order the plan agent named them.
    #[must_use]
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// How many items the board holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the plan named no items at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// One item on a board: what the plan agent's answer named.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Item {
    title: String,
    weight: u32,
    kind: String,
    parent: Option<String>,
    deps: Vec<String>,
}

impl Item {
    /// The item's title, in the imperative.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The item's weight, which is its task level.
    #[must_use]
    pub const fn weight(&self) -> u32 {
        self.weight
    }

    /// The item's kind, spelled as H8.53's front matter spells it.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The epic this item is a child of, if any.
    ///
    /// The value is the epic step's title, the only identity a plan step has.
    /// The board's own front matter carries `parent` as an item id, so the
    /// record step resolves this title to the id it assigns when the plan is
    /// applied; this projection carries the value unchanged so that resolution
    /// happens once.
    #[must_use]
    pub fn parent(&self) -> Option<&str> {
        self.parent.as_deref()
    }

    /// The items this one waits for, by id.
    #[must_use]
    pub fn deps(&self) -> &[String] {
        &self.deps
    }
}

/// One step of a plan report as an item, or a refusal naming the step.
///
/// `Board::composed` only receives a [`Validated`] plan, and the plan's schema
/// plus its step-graph rules guarantee every step has a title, a weight the
/// board can carry, and a kind in the board's list. This is still a `Result`
/// rather than an `Option`: an `Option` here feeds a `filter_map`, and a
/// `filter_map` over a schema-validated value drops the step while reporting
/// success. The weight is read by the board's own rule and not by
/// [`weight_of`](crate::replen_roles::schema::weight_of), because the schema calls `1.0` an
/// integer while the board stores a `u32`: the value is refused with the step
/// named rather than guessed at or dropped.
fn item_of(index: usize, step: &Value) -> Result<Item, RoleError> {
    let title = step
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| unreadable(index, None, "title", step.get("title")))?;
    let weight = step
        .get("weight")
        .and_then(Value::as_u64)
        .and_then(|weight| u32::try_from(weight).ok())
        // A weight is a positive task level: at least 1, because 0 is a step
        // nobody can schedule.
        .filter(|weight| *weight > 0)
        .ok_or_else(|| unreadable(index, Some(title), "weight", step.get("weight")))?;
    let kind = match step.get("kind") {
        None => String::from("implement"),
        Some(Value::String(kind)) => kind.clone(),
        Some(other) => return Err(unreadable(index, Some(title), "kind", Some(other))),
    };
    let parent = match step.get("parent") {
        None => None,
        Some(Value::String(parent)) => Some(parent.clone()),
        Some(other) => return Err(unreadable(index, Some(title), "parent", Some(other))),
    };
    let deps = match step.get("deps") {
        None => Vec::new(),
        Some(Value::Array(deps)) => {
            let mut read = Vec::with_capacity(deps.len());
            for dep in deps {
                match Value::as_str(dep) {
                    Some(dep) => read.push(dep.to_owned()),
                    None => return Err(unreadable(index, Some(title), "deps", Some(dep))),
                }
            }
            read
        }
        Some(other) => return Err(unreadable(index, Some(title), "deps", Some(other))),
    };
    Ok(Item {
        title: title.to_owned(),
        weight,
        kind,
        parent,
        deps,
    })
}

/// The step's name for a refusal: its title when it has one, its index always.
fn step_name(index: usize, title: Option<&str>) -> String {
    title.map_or_else(
        || format!("the step at index {index}"),
        |title| format!("step `{title}` (index {index})"),
    )
}

/// The refusal for a step field the board cannot read.
///
/// The message names the step by index and title and quotes the value that
/// could not be read, so the model is told which step to fix and what it wrote
/// there, rather than that the plan is bad.
fn unreadable(index: usize, title: Option<&str>, field: &str, found: Option<&Value>) -> RoleError {
    let what = found.map_or_else(
        || format!("has no `{field}`"),
        |found| format!("has `{field}` {found}"),
    );
    RoleError::SchemaShape {
        path: format!("$.steps[{index}].{field}"),
        detail: format!(
            "{} {what}; a board item is a title, a positive integer weight, a kind, an \
             optional parent and its deps, and a step the board cannot read is refused, \
             never dropped",
            step_name(index, title)
        ),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::Board;
    use crate::replen_roles::role::{Role, RoleId};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_epic_and_its_children_compose_with_kind_and_parent() -> Fallible {
        let role = Role::of(RoleId::Plan)?;
        let report = json!({
            "steps": [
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
            ],
            "notes": "one epic with two slices",
            "research": {
                "searches": [],
                "findings": [],
                "gaps": [],
                "skipped": "this test is about the step graph"
            }
        });
        let validated = role.validate_output(&report)?;
        let board = Board::composed(&validated)?;
        assert_eq!(board.len(), 3);

        let items = board.items();
        let epic = items.first().ok_or("the board is empty")?;
        assert_eq!(epic.title(), "split the role text");
        assert_eq!(epic.weight(), 2);
        assert_eq!(epic.kind(), "epic");
        assert_eq!(epic.parent(), None);

        let first = items.get(1).ok_or("the first child is missing")?;
        assert_eq!(first.title(), "write the schema");
        assert_eq!(first.weight(), 1);
        assert_eq!(first.kind(), "implement", "an omitted kind is implement");
        assert_eq!(first.parent(), Some("split the role text"));

        let second = items.get(2).ok_or("the second child is missing")?;
        assert_eq!(second.kind(), "docs");
        // The parent value is carried unchanged: the epic's title, not an id,
        // so the record step resolves it once when the board is written.
        assert_eq!(second.parent(), Some(epic.title()));
        Ok(())
    }

    /// One step on its own, as `Board::composed` hands it to `item_of`.
    fn step(title: &str, weight: &serde_json::Value) -> serde_json::Value {
        json!({ "title": title, "weight": weight })
    }

    #[test]
    fn a_weight_the_board_cannot_read_is_refused_naming_the_step() -> Fallible {
        // `1.0` is an integer to the schema's validator, `-1` is an integer
        // the schema's type accepts, a string is neither, and a missing weight
        // is a required key. The board refuses all four by the same rule, and
        // every refusal names the step by index and title and quotes the value
        // it could not read.
        let cases = [
            (json!(1.0), "1.0"),
            (json!(-1), "-1"),
            (json!("1"), "\"1\""),
        ];
        for (index, (weight, shown)) in cases.into_iter().enumerate() {
            let one = step("one slice", &weight);
            let Some(error) = super::item_of(index, &one).err() else {
                return Err(format!("weight {shown} was dropped instead of refused").into());
            };
            assert_eq!(error.code(), "role.schema_shape");
            let text = error.to_string();
            assert!(text.contains("one slice"), "{shown}: {text}");
            assert!(text.contains(&format!("index {index}")), "{shown}: {text}");
            assert!(text.contains(shown), "{shown}: {text}");
        }

        let missing = json!({ "title": "one slice" });
        let Some(error) = super::item_of(2, &missing).err() else {
            return Err("a step with no weight was dropped instead of refused".into());
        };
        let text = error.to_string();
        assert!(text.contains("one slice"), "{text}");
        assert!(text.contains("index 2"), "{text}");
        assert!(text.contains("no `weight`"), "{text}");
        Ok(())
    }

    #[test]
    fn a_step_field_the_board_cannot_read_is_refused_not_defaulted() -> Fallible {
        // The other four fields are read the same way as the weight: a value
        // the board cannot carry is refused, not replaced with a default and
        // not filtered out of `deps`.
        let cases = [
            (
                json!({ "title": "one slice", "weight": 1, "kind": 3 }),
                "kind",
            ),
            (
                json!({ "title": "one slice", "weight": 1, "parent": 3 }),
                "parent",
            ),
            (
                json!({ "title": "one slice", "weight": 1, "deps": ["A6.1", 3] }),
                "deps",
            ),
            (
                json!({ "title": "one slice", "weight": 1, "deps": "A6.1" }),
                "deps",
            ),
        ];
        for (one, field) in cases {
            let Some(error) = super::item_of(0, &one).err() else {
                return Err(format!("{one} was composed with a defaulted `{field}`").into());
            };
            let text = error.to_string();
            assert!(text.contains(field), "{text}");
            assert!(text.contains("one slice"), "{text}");
            assert!(text.contains("index 0"), "{text}");
        }
        Ok(())
    }
}
