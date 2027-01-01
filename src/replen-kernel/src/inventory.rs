//! The session's REPL inventory: the names its kernel holds, and their kinds.
//!
//! `P1.8e`'s rail draws a `repl` display fact - the session's variables and the
//! functions it defined - and nothing in this tree published one. The kernel is
//! the only thing that can: the names live in the interpreter's namespace, and
//! the `done` frame already carries them as a [`NamespaceDelta`], one bounded
//! report per cell. This module folds those reports into the inventory the
//! session has, and states the fact the rail reads.
//!
//! # Names and kinds, never values
//!
//! A binding is a name and one of three words: [`KIND_CONSTANT`],
//! [`KIND_FUNCTION`], or [`KIND_UNKNOWN`] when the frame did not state what the
//! name is bound to. The value, a `repr`, a length and a source line are not
//! here and cannot be: the names are the model's own identifiers, and a constant
//! can hold a credential, so a value in this fact would be a durable copy of one
//! in the event log, the client and every transcript that replayed it.
//!
//! # On change, not on every cell
//!
//! [`ReplInventory::apply`] reports whether the cell changed the inventory, and
//! only then does [`ReplInventory::fact`] state one. A cell that prints a
//! number, writes a file or calls a capability binds nothing and publishes
//! nothing.
//!
//! # What a cell's report cannot say
//!
//! [`NamespaceDelta::added`] is the names that were *not* bound before the cell,
//! and it is the only place a kind travels. A cell that rebinds a name the
//! namespace already holds is a `read` of it, not an addition, so the row keeps
//! the kind the frame last stated: a name redefined from a constant to a
//! function keeps one row and the old kind. Guessing a new kind from the source
//! would be a second interpreter, which is what `SPEC.md` section 4 forbids; the
//! frame is the authority and it says what it says.
//!
//! A name the cell *reads* that the inventory does not hold is added with kind
//! [`KIND_UNKNOWN`]. That is the ordinary case after a namespace restore, and
//! the honest one: the name is bound in the kernel and this inventory has never
//! been told what it is.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::replen_kernel::display::DisplayFact;
use crate::replen_kernel::protocol::{NamespaceBindingKind, NamespaceDelta};

/// The display kind this inventory's fact carries.
pub const KIND: &str = "repl";

/// The most bindings one `repl` fact carries.
///
/// The `/repl` overlay pages ten rows and the rail draws four; twelve is a page
/// and a bit, and it is a bound on one frame rather than a policy. Past it a
/// name is counted in `hidden`, so a bounded inventory never reads as a
/// complete one.
pub const MAX_BINDINGS: usize = 12;

/// A name bound to a value the cell cannot call.
pub const KIND_CONSTANT: &str = "constant";

/// A name bound to something callable: a function, a lambda or a class.
pub const KIND_FUNCTION: &str = "function";

/// A name the frame did not classify.
pub const KIND_UNKNOWN: &str = "unknown";

/// One name the session's namespace holds, and what it is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// The name, as the cell spelled it.
    pub name: String,
    /// One of [`KIND_CONSTANT`], [`KIND_FUNCTION`] or [`KIND_UNKNOWN`].
    pub kind: &'static str,
}

impl Binding {
    /// One binding as the fact's entry.
    fn data(&self) -> Map<String, Value> {
        let mut data = Map::new();
        data.insert("name".to_owned(), Value::String(self.name.clone()));
        data.insert("kind".to_owned(), Value::String(self.kind.to_owned()));
        data
    }

    /// Whether the binding belongs in the fact's `functions` list.
    fn is_function(&self) -> bool {
        self.kind == KIND_FUNCTION
    }
}

/// The kind word a frame's binding kind becomes.
const fn word(kind: NamespaceBindingKind) -> &'static str {
    match kind {
        NamespaceBindingKind::Constant => KIND_CONSTANT,
        NamespaceBindingKind::Function => KIND_FUNCTION,
    }
}

/// The names one session's kernel holds, in the order the session bound them.
///
/// The kernel owns one of these for its lifetime: every cell's delta is folded
/// through [`Self::apply`], and the fact is taken after the cell. It is the one
/// REPL table - the `/repl` overlay and the rail both read the fact it states,
/// and neither holds a second copy.
#[derive(Debug, Default)]
pub struct ReplInventory {
    bindings: Vec<Binding>,
    set_aside: BTreeSet<String>,
    reported_hidden: u64,
    changed: bool,
    published: bool,
}

impl ReplInventory {
    /// An empty inventory: a namespace nobody has bound a name in.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one cell's report, and say whether the inventory changed.
    ///
    /// A name the frame added takes the frame's kind. A name the cell read that
    /// the inventory does not hold is added with [`KIND_UNKNOWN`], because it is
    /// bound in the kernel and this table has never been told what it is. A name
    /// the frame could not carry at all is counted in `hidden`, and so is a name
    /// past [`MAX_BINDINGS`].
    pub fn apply(&mut self, delta: &NamespaceDelta) -> bool {
        let mut changed = false;
        for binding in &delta.added {
            changed |= self.insert(&binding.name, word(binding.kind));
        }
        for name in &delta.read {
            if !self.bindings.iter().any(|binding| binding.name == *name) {
                changed |= self.insert(name, KIND_UNKNOWN);
            }
        }
        self.reported_hidden = self.reported_hidden.saturating_add(delta.hidden);
        if changed {
            self.changed = true;
        }
        changed
    }

    /// Insert one binding, replacing the kind of a row already holding the name.
    fn insert(&mut self, name: &str, kind: &'static str) -> bool {
        if let Some(slot) = self
            .bindings
            .iter_mut()
            .find(|binding| binding.name == name)
        {
            if slot.kind == kind {
                return false;
            }
            slot.kind = kind;
            return true;
        }
        if self.bindings.len() >= MAX_BINDINGS {
            self.set_aside.insert(name.to_owned());
            return false;
        }
        self.set_aside.remove(name);
        self.bindings.push(Binding {
            name: name.to_owned(),
            kind,
        });
        true
    }

    /// The bindings, in the order the session bound them.
    #[must_use]
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// How many names the bound left out.
    #[must_use]
    pub fn hidden(&self) -> u64 {
        self.reported_hidden
            .saturating_add(u64::try_from(self.set_aside.len()).unwrap_or(u64::MAX))
    }

    /// The fact the inventory states, once, when it changed since the last one.
    ///
    /// `None` is "nothing to publish". The **first** call states the inventory
    /// whether or not a cell ran, because a kernel's namespace begins empty and
    /// a client that kept the previous run's rows would be drawing names the new
    /// process does not hold: the run boundary is a change like any other.
    ///
    /// A fact past [`MAX_DISPLAY_CHARS`](crate::replen_kernel::protocol::MAX_DISPLAY_CHARS) is
    /// not clipped: the bindings that do not fit are counted in `hidden`,
    /// because a name cut in half is not a name.
    pub fn fact(&mut self) -> Option<DisplayFact> {
        if !self.changed && self.published {
            return None;
        }
        self.changed = false;
        self.published = true;
        for keep in (0..=self.bindings.len()).rev() {
            let mut data = Map::new();
            let kept = &self.bindings[..keep];
            data.insert(
                "variables".to_owned(),
                Value::Array(
                    kept.iter()
                        .filter(|binding| !binding.is_function())
                        .map(|binding| Value::Object(binding.data()))
                        .collect(),
                ),
            );
            data.insert(
                "functions".to_owned(),
                Value::Array(
                    kept.iter()
                        .filter(|binding| binding.is_function())
                        .map(|binding| Value::Object(binding.data()))
                        .collect(),
                ),
            );
            let dropped = self
                .hidden()
                .saturating_add(u64::try_from(self.bindings.len() - keep).unwrap_or(u64::MAX));
            if dropped > 0 {
                data.insert("hidden".to_owned(), Value::from(dropped));
            }
            if let Ok(fact) = DisplayFact::new(KIND, Value::Object(data)) {
                return Some(fact);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_kernel::protocol::{NamespaceBinding, NamespaceBindingKind};

    fn added(name: &str, kind: NamespaceBindingKind) -> NamespaceBinding {
        NamespaceBinding {
            name: name.to_owned(),
            kind,
        }
    }

    fn delta(added_names: Vec<NamespaceBinding>, read: &[&str]) -> NamespaceDelta {
        NamespaceDelta {
            added: added_names,
            read: read.iter().map(|name| (*name).to_owned()).collect(),
            hidden: 0,
        }
    }

    #[test]
    fn three_cells_leave_one_row_per_name_and_a_fact_per_change() -> Result<(), String> {
        let mut inventory = ReplInventory::new();
        // Cell one binds a variable and a function.
        assert!(inventory.apply(&delta(
            vec![
                added("root", NamespaceBindingKind::Constant),
                added("brief", NamespaceBindingKind::Function),
            ],
            &[],
        )));
        let fact = inventory.fact().ok_or("the cell states a fact")?;
        assert_eq!(fact.kind(), KIND);
        assert_eq!(
            fact.data()["variables"],
            serde_json::json!([{"name": "root", "kind": "constant"}])
        );
        assert_eq!(
            fact.data()["functions"],
            serde_json::json!([{"name": "brief", "kind": "function"}])
        );

        // Cell two binds nothing and reads one: no change, no fact.
        assert!(!inventory.apply(&delta(vec![], &["root"])));
        assert!(
            inventory.fact().is_none(),
            "a read of a held name changes nothing"
        );

        // Cell three binds one more name and redefines `brief` by reading it.
        assert!(inventory.apply(&delta(
            vec![added("gate", NamespaceBindingKind::Function)],
            &["brief"],
        )));
        let fact = inventory.fact().ok_or("the cell states a fact")?;
        let functions = fact.data()["functions"].as_array().ok_or("functions")?;
        assert_eq!(
            functions.len(),
            2,
            "a redefinition keeps one row, and it is not a second `brief`"
        );
        assert_eq!(functions[0]["name"], "brief");
        assert_eq!(functions[1]["name"], "gate");
        assert_eq!(inventory.bindings().len(), 3);
        Ok::<(), String>(())
    }

    #[test]
    fn a_new_kernel_states_its_empty_table_and_only_once() -> Result<(), String> {
        let mut inventory = ReplInventory::new();
        let first = inventory
            .fact()
            .ok_or("a kernel that just started states what it holds")?;
        assert_eq!(first.data()["variables"], serde_json::json!([]));
        assert_eq!(first.data()["functions"], serde_json::json!([]));
        assert!(
            inventory.fact().is_none(),
            "the boundary is published once, not on every ask"
        );
        Ok::<(), String>(())
    }

    #[test]
    fn a_name_the_inventory_never_learned_is_unknown_not_guessed() -> Result<(), String> {
        let mut inventory = ReplInventory::new();
        // The ordinary case after a restore: the kernel holds the name, and the
        // frame says only that the cell read it.
        assert!(inventory.apply(&delta(vec![], &["restored_name"])));
        let fact = inventory.fact().ok_or("the cell states a fact")?;
        assert_eq!(
            fact.data()["variables"],
            serde_json::json!([{"name": "restored_name", "kind": "unknown"}])
        );
        Ok::<(), String>(())
    }

    #[test]
    fn no_binding_carries_a_value_or_a_repr() -> Result<(), String> {
        let mut inventory = ReplInventory::new();
        inventory.apply(&delta(
            vec![
                added("SECRET", NamespaceBindingKind::Constant),
                added("read_env", NamespaceBindingKind::Function),
            ],
            &[],
        ));
        let fact = inventory.fact().ok_or("the cell states a fact")?;
        let encoded = fact.data().to_string();
        for member in ["value", "repr", "source", "length"] {
            assert!(
                !encoded.contains(member),
                "the fact carries `{member}`: {encoded}"
            );
        }
        for row in ["variables", "functions"] {
            for entry in fact.data()[row].as_array().ok_or(row)? {
                let members: Vec<&String> = entry.as_object().ok_or("entry")?.keys().collect();
                assert_eq!(
                    members.len(),
                    2,
                    "a binding is a name and a kind: {members:?}"
                );
            }
        }
        Ok::<(), String>(())
    }

    #[test]
    fn the_bound_sets_names_aside_and_counts_them_once() -> Result<(), String> {
        let mut inventory = ReplInventory::new();
        let over: Vec<NamespaceBinding> = (0..=MAX_BINDINGS)
            .map(|index| added(&format!("name{index}"), NamespaceBindingKind::Constant))
            .collect();
        inventory.apply(&delta(over, &[]));
        assert_eq!(inventory.bindings().len(), MAX_BINDINGS);
        assert_eq!(inventory.hidden(), 1);
        // The cell that reads the set-aside name again does not count it twice.
        inventory.apply(&delta(vec![], &["name12"]));
        assert_eq!(inventory.hidden(), 1);
        let fact = inventory.fact().ok_or("the change states a fact")?;
        assert_eq!(fact.data()["hidden"], 1);
        Ok::<(), String>(())
    }

    #[test]
    fn a_frame_that_could_not_carry_a_name_says_so() -> Result<(), String> {
        let mut inventory = ReplInventory::new();
        let mut oversized = delta(vec![added("kept", NamespaceBindingKind::Constant)], &[]);
        oversized.hidden = 3;
        assert!(inventory.apply(&oversized));
        let fact = inventory.fact().ok_or("the cell states a fact")?;
        assert_eq!(
            fact.data()["hidden"],
            3,
            "a bounded report never reads as a complete one"
        );
        Ok::<(), String>(())
    }

    #[test]
    fn a_full_inventory_of_long_names_still_fits_one_frame() -> Result<(), String> {
        let mut inventory = ReplInventory::new();
        // Every name is at the protocol's own bound and distinct, which is the
        // largest a full inventory can be.
        let distinct: Vec<NamespaceBinding> = (0..MAX_BINDINGS)
            .map(|index| {
                let mut name = "y".repeat(crate::replen_kernel::protocol::MAX_DELTA_NAME_CHARS - 1);
                name.push(char::from(b'a' + u8::try_from(index).unwrap_or(0)));
                added(&name, NamespaceBindingKind::Constant)
            })
            .collect();
        inventory.apply(&delta(distinct, &[]));
        assert_eq!(inventory.bindings().len(), MAX_BINDINGS);
        assert!(
            inventory.fact().is_some(),
            "the worst case fits a frame without dropping a name"
        );
        Ok::<(), String>(())
    }
}
