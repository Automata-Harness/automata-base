//! The scene: an engine's world, how it is redacted, and how it renders.
//!
//! An engine already holds its world as data, so the adapter's `inspect` is a
//! typed query over that data rather than a vision problem. This module is the
//! data: [`World`], the [`Entity`] and [`Component`] tree it holds, the
//! [`TraceRow`] a step leaves behind, and the two functions every reporting path
//! goes through - [`render`], which turns the scene into the protocol's
//! [`AppNode`] tree, and [`digest`], which turns it into one number.
//!
//! # The redaction lives in the function that decides
//!
//! A scene can hold a credential: a login screen's account, a remote-play
//! session token. `docs/app-adapter.md` states the rule for the desktop - a
//! password field is redacted by role before any log, event or model turn - and
//! the engine's rule is the same one with a different vocabulary: a component
//! **field** whose name is secret-bearing is redacted, whether the value is
//! rendered, filtered, hashed or written to an artifact.
//!
//! The ordering is the point, and it is why the decision is [`is_secret_field`]
//! rather than a call a caller has to remember:
//!
//! - [`render`] derives a field's safe name **before** it compares an
//!   `inspect` filter against it, so `filter: "hunter2"` matches nothing. A
//!   filter compared against the raw value would be an oracle: it answers
//!   whether a guessed password is in the scene.
//! - [`digest`] redacts before it hashes, so a caller cannot confirm a guess by
//!   watching a digest move. The cost - a change confined to a secret reads as
//!   "the world did not change" - is the safe direction, exactly as it is for
//!   the desktop's tree digest.
//! - [`redact`] rewrites a world in place, and the adapter's `snapshot` calls it
//!   before the artifact's bytes exist. The test that proves it reads the file.
//!
//! `set_component` cannot write one of these fields at all: the adapter refuses
//! it by name. So there is no second redaction in a postcondition - a branch
//! nothing can reach is a branch nothing tests, which is this repository's
//! recurring defect.

use std::collections::BTreeMap;

use automata_proto::app::{AppNode, REDACTED, is_secret_role};
use serde::{Deserialize, Serialize};

/// How many levels below the start node a scene walk reads.
///
/// A scene is three levels deep - level, entity, component, field - and four
/// leaves room for one level of nesting a project may add without making the
/// bound decorative.
pub const MAX_DEPTH: u32 = 4;

/// How many nodes one read returns before it is cut.
pub const MAX_NODES: usize = 500;

/// One value a component field holds.
///
/// The set is closed and integer-typed on purpose. A replay is only a claim when
/// the state is exact, so the reference scene never holds a float: an axis is
/// thousandths of a unit and a position is a whole number of units, which is why
/// two runs of the same recording produce the same digests on any machine. An
/// engine with float state owes the caller a tolerance instead, and
/// `docs/app-adapter.md` says so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FieldValue {
    /// A whole number.
    Int(i64),
    /// A boolean.
    Bool(bool),
    /// Text.
    Text(String),
    /// A value the redaction replaced.
    ///
    /// No engine produces it: [`redact`] does, and a snapshot read back holds it
    /// where a secret used to be. It is a variant rather than a text value so a
    /// redacted field cannot be mistaken for one whose value happens to be the
    /// placeholder, and it carries the placeholder on the wire so a reader of the
    /// artifact sees the same word a caller does.
    #[serde(rename = "<redacted>")]
    Redacted,
}

impl FieldValue {
    /// The value as a caller reads it.
    ///
    /// A redacted value renders as the placeholder, which is the only word a
    /// caller ever sees of it.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            FieldValue::Int(value) => value.to_string(),
            FieldValue::Bool(value) => value.to_string(),
            FieldValue::Text(value) => value.clone(),
            FieldValue::Redacted => REDACTED.to_owned(),
        }
    }

    /// The type word a node's `role` carries for this value.
    #[must_use]
    pub const fn type_word(&self) -> &'static str {
        match self {
            FieldValue::Int(_) => "int",
            FieldValue::Bool(_) => "bool",
            FieldValue::Text(_) => "text",
            FieldValue::Redacted => "redacted",
        }
    }

    /// The type of this value, or nothing for a redacted one.
    ///
    /// A redacted value has no type a caller may rely on, and returning the
    /// original one would publish the shape of what was hidden.
    #[must_use]
    pub const fn field_type(&self) -> Option<FieldType> {
        match self {
            FieldValue::Int(_) => Some(FieldType::Int),
            FieldValue::Bool(_) => Some(FieldType::Bool),
            FieldValue::Text(_) => Some(FieldType::Text),
            FieldValue::Redacted => None,
        }
    }
}

/// The type a project declares for a field, which is what a write is checked
/// against.
///
/// It is a type and not a schema of its own: a `set_component` names an existing
/// component, an existing field and a value of that field's declared type, which
/// is what makes the command typed rather than reflection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    /// A whole number.
    Int,
    /// A boolean.
    Bool,
    /// Text.
    Text,
}

impl FieldType {
    /// Whether a value of this type may be written into the field.
    #[must_use]
    pub const fn accepts(self, value: &FieldValue) -> bool {
        matches!(
            (self, value),
            (FieldType::Int, FieldValue::Int(_))
                | (FieldType::Bool, FieldValue::Bool(_))
                | (FieldType::Text, FieldValue::Text(_))
        )
    }

    /// The wire word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            FieldType::Int => "int",
            FieldType::Bool => "bool",
            FieldType::Text => "text",
        }
    }
}

/// One component on an entity: a name and the fields it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    /// The component's name, which is its type: `Transform`, `Health`, ...
    pub name: String,
    /// Its fields, in name order, so a digest does not depend on insertion.
    pub fields: BTreeMap<String, FieldValue>,
}

/// One entity in the scene.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entity {
    /// The stable reference: what `act` names as `entity`.
    pub id: String,
    /// Its tag, which is what `inspect`'s filter matches: `player`, `npc`, ...
    pub tag: String,
    /// Its human name.
    pub name: String,
    /// Whether it is in the world at all.
    pub active: bool,
    /// Its components.
    pub components: Vec<Component>,
}

/// The dialogue line a scene is showing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dialogue {
    /// Who is speaking.
    pub speaker: String,
    /// The line.
    pub line: String,
}

/// A fixed-timestep world: the state a snapshot holds and a replay resumes.
///
/// `seed` and `rng` are part of the state rather than of the engine, because a
/// replay that resumed with a fresh random number generator would diverge from
/// the recording on its first tick. A real engine would not publish its
/// generator; the reference scene does, and `docs/app-adapter.md` records that
/// an engine which cannot is an engine whose snapshot is not replayable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct World {
    /// The loaded level.
    pub level: String,
    /// The tick the world is at.
    pub tick: u64,
    /// The fixed timestep, in milliseconds.
    pub timestep_ms: u32,
    /// The seed the world was created with.
    pub seed: u64,
    /// The random number generator's state.
    pub rng: u64,
    /// The entity id the player controls.
    pub player: String,
    /// The input axes, in thousandths of a unit.
    pub inputs: BTreeMap<String, i64>,
    /// The entities, in the engine's order.
    pub entities: Vec<Entity>,
    /// The dialogue line being shown, if any.
    pub dialogue: Option<Dialogue>,
}

/// One tick the engine recorded: where it got to, and what it was asked first.
///
/// A row carries a command's **name and subject**, never its arguments: an
/// argument is caller input, and a trace is an artifact on disk.
///
/// A row carries **no digest**, and that is deliberate. A digest is only useful
/// when two of them are comparable, and the one a caller can compare is
/// `app.step`'s: the adapter computes it over the world it read, with the
/// redaction and the canonical order this crate defines. A bridge that hashed its
/// own state would answer a second, incomparable number - and a trace that
/// invited the comparison would be worse than one that does not offer it. The
/// per-tick digests a replay checks are the recording's `digests`, which are
/// `app.step`'s answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceRow {
    /// The tick.
    pub tick: u64,
    /// The commands delivered before the tick, rendered without their values.
    pub actions: Vec<String>,
}

/// Where a bounded read starts.
#[derive(Debug, Clone, Copy)]
pub enum Start<'a> {
    /// The loaded level, with every entity under it.
    Level,
    /// One entity.
    Entity(&'a Entity),
    /// One component of one entity.
    Component(&'a Entity, &'a Component),
}

/// A rendered scene, and whether the walk was cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    /// The protocol nodes.
    pub nodes: Vec<AppNode>,
    /// Whether a bound cut the walk.
    pub truncated: bool,
}

/// Whether a component or a field name is secret-bearing.
///
/// The desktop's rule is by accessibility role; the engine has no roles, so the
/// rule is by **name**, on two levels:
///
/// - **a component.** `Account` and `Credentials` group the fields a login form
///   holds, and every field under one is a credential whatever its own name:
///   `pin`, `card` and `user` are as sensitive as `password`. This level is the
///   reason a field-name-only rule is not enough - it would redact `password`
///   and leak `pin`.
/// - **a field.** A field whose name says so - `password`, `passwd`, `secret`,
///   `token`, `credential` - is a credential wherever it sits.
///
/// Matching on the name rather than on the value is what makes the decision
/// independent of the secret it protects: a rule that looked at the value could
/// not redact a value it had not already read.
///
/// Both levels are load-bearing, and each has a test that reds when its branch is
/// removed: `a_component_whose_name_is_a_credential_redacts_every_field` for the
/// component, and `a_field_name_is_a_credential_wherever_it_sits` for the field -
/// the second is needed because `Account.password` is redacted by its component
/// whatever the field branch does.
#[must_use]
pub fn is_secret_field(component: &str, field: &str) -> bool {
    is_secret_component(component) || is_secret_name(field)
}

/// The component names whose every field is a credential.
///
/// A prefix match rather than an equality, because a project spells the same
/// component `Account`, `Accounts` or `AccountSettings`; the question this list
/// answers is "does this component group credentials", and a longer name that
/// starts with one of these still does.
const SECRET_COMPONENTS: &[&str] = &["account", "credential"];

/// Whether a component groups credentials.
fn is_secret_component(component: &str) -> bool {
    let lowered = component.trim().to_ascii_lowercase();
    SECRET_COMPONENTS
        .iter()
        .any(|held| lowered.starts_with(held))
}

/// Whether a field's own name is one the redaction covers.
fn is_secret_name(name: &str) -> bool {
    let lowered = name.trim().to_ascii_lowercase();
    // `is_secret_role` is the protocol's spelling of the accessibility rule, and
    // a field called `password` is the same fact in the engine's vocabulary.
    is_secret_role(&lowered)
        || lowered.contains("secret")
        || lowered.contains("token")
        || lowered.contains("credential")
}

/// Replace every secret-bearing field's value with the placeholder, in place.
///
/// This is the redactor for everything that reports a whole [`World`]: the
/// snapshot's bytes and the digest. [`render`] does not call it, and must not
/// need to: the renderer derives each field's safe name itself, inside the
/// function that compares a filter, so there is no ordering a caller can get
/// wrong.
pub fn redact(world: &mut World) {
    for entity in &mut world.entities {
        for component in &mut entity.components {
            for (field, value) in &mut component.fields {
                if is_secret_field(&component.name, field) {
                    *value = FieldValue::Redacted;
                }
            }
        }
    }
}

/// The digest of a world, so "the world changed" is a number.
///
/// It hashes the **redacted** world in a canonical order, for two reasons. The
/// redaction is the same defence in depth the desktop's tree digest applies: the
/// hex never leaves the adapter, because the only thing a caller sees of it is
/// whether two of them are equal. The canonical order - entities by id,
/// components by name, fields already sorted by the map - is what makes two
/// engines that hold the same world answer the same digest, whatever order their
/// iteration happened to use.
///
/// # Errors
///
/// The serialiser's own refusal, which cannot happen for this type and is
/// propagated rather than swallowed: a digest over an empty document would be a
/// number two different worlds could share.
pub fn digest(world: &World) -> Result<String, serde_json::Error> {
    let mut canonical = world.clone();
    redact(&mut canonical);
    canonical
        .entities
        .sort_by(|left, right| left.id.cmp(&right.id));
    for entity in &mut canonical.entities {
        entity
            .components
            .sort_by(|left, right| left.name.cmp(&right.name));
    }
    let bytes = serde_json::to_vec(&canonical)?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

/// The field one entity holds, if it is still there.
#[must_use]
pub fn field<'a>(
    world: &'a World,
    entity: &str,
    component: &str,
    name: &str,
) -> Option<&'a FieldValue> {
    world
        .entities
        .iter()
        .find(|held| held.id == entity)?
        .components
        .iter()
        .find(|held| held.name == component)?
        .fields
        .get(name)
}

/// Resolve an `inspect` path to the node it names.
///
/// The forms are the ones `docs/app-adapter.md` lists: absent or `/` for the
/// loaded level, `/<entity>` for one entity, `/<entity>/<Component>` for one
/// component. A deeper path is refused rather than guessed at, because a caller
/// that named a field meant to read it and an answer from the entity would be a
/// different question.
///
/// # Errors
///
/// A sentence naming the forms when the path is not one of them, or the names
/// that do exist when it names an entity or component the scene does not hold.
pub fn start<'a>(world: &'a World, path: Option<&str>) -> Result<Start<'a>, String> {
    let Some(path) = path else {
        return Ok(Start::Level);
    };
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    if trimmed.is_empty() {
        return Ok(Start::Level);
    }
    let mut parts = trimmed.split('/');
    let id = parts.next().unwrap_or_default();
    let entity = world
        .entities
        .iter()
        .find(|held| held.id == id)
        .ok_or_else(|| {
            format!(
                "`{path}` names no entity: the scene holds {}",
                names(world.entities.iter().map(|held| held.id.as_str()))
            )
        })?;
    let component = parts.next();
    let extra = parts.next();
    match (component, extra) {
        (None, _) => Ok(Start::Entity(entity)),
        (Some(name), None) => entity
            .components
            .iter()
            .find(|held| held.name == name)
            .map(|held| Start::Component(entity, held))
            .ok_or_else(|| {
                format!(
                    "`{path}` names no component of `{id}`: it holds {}",
                    names(entity.components.iter().map(|held| held.name.as_str()))
                )
            }),
        (Some(_), Some(_)) => Err(format!(
            "`{path}` is deeper than `<entity>/<Component>`: name the level, an entity or one component"
        )),
    }
}

/// A list of names as one sentence.
fn names<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let collected: Vec<&str> = names.collect();
    if collected.is_empty() {
        return String::from("nothing");
    }
    collected.join(", ")
}

/// The scene as protocol nodes, cut at `depth` and the node budget.
///
/// **A field's safe name is derived before the filter reads it**, and the
/// derivation is here rather than at the call site. An `inspect` filter is
/// caller input, so a filter compared against a raw value is an oracle:
/// `filter: "hunter2"` would answer whether that credential is in the scene. A
/// caller that forgot to redact cannot reopen it, because there is no ordering
/// to get wrong.
///
/// # Errors
///
/// The refusal [`start`] answers for a path that names nothing.
pub fn render(
    world: &World,
    path: Option<&str>,
    filter: Option<&str>,
    depth: u32,
) -> Result<Rendered, String> {
    let begin = start(world, path)?;
    let mut budget = MAX_NODES;
    let mut truncated = false;
    let nodes = match begin {
        Start::Level => level_nodes(world, depth, filter, &mut budget, &mut truncated),
        Start::Entity(entity) => entity_nodes(entity, depth, filter, &mut budget, &mut truncated),
        Start::Component(entity, component) => component_nodes(
            entity,
            component,
            depth,
            filter,
            &mut budget,
            &mut truncated,
        ),
    };
    Ok(Rendered { nodes, truncated })
}

/// The loaded level and everything under it.
fn level_nodes(
    world: &World,
    depth: u32,
    filter: Option<&str>,
    budget: &mut usize,
    truncated: &mut bool,
) -> Vec<AppNode> {
    if *budget == 0 {
        *truncated = true;
        return Vec::new();
    }
    let path = String::from("/");
    if !matches_filter(filter, "level", &world.level, &path) {
        // A filtered read still walks: the match may be deeper.
        return world
            .entities
            .iter()
            .flat_map(|entity| {
                entity_nodes(entity, depth.saturating_sub(1), filter, budget, truncated)
            })
            .collect();
    }
    *budget -= 1;
    let children = if depth == 0 {
        if !world.entities.is_empty() {
            *truncated = true;
        }
        Vec::new()
    } else {
        world
            .entities
            .iter()
            .flat_map(|entity| entity_nodes(entity, depth - 1, None, budget, truncated))
            .collect()
    };
    vec![AppNode {
        node: path,
        role: String::from("level"),
        name: world.level.clone(),
        states: Vec::new(),
        actions: Vec::new(),
        redacted: false,
        children,
    }]
}

/// One entity and its components.
fn entity_nodes(
    entity: &Entity,
    depth: u32,
    filter: Option<&str>,
    budget: &mut usize,
    truncated: &mut bool,
) -> Vec<AppNode> {
    if *budget == 0 {
        *truncated = true;
        return Vec::new();
    }
    let path = format!("/{}", entity.id);
    if !matches_filter(filter, &entity.tag, &entity.name, &path) {
        return entity
            .components
            .iter()
            .flat_map(|component| {
                component_nodes(
                    entity,
                    component,
                    depth.saturating_sub(1),
                    filter,
                    budget,
                    truncated,
                )
            })
            .collect();
    }
    *budget -= 1;
    let children = if depth == 0 {
        if !entity.components.is_empty() {
            *truncated = true;
        }
        Vec::new()
    } else {
        entity
            .components
            .iter()
            .flat_map(|component| {
                component_nodes(entity, component, depth - 1, None, budget, truncated)
            })
            .collect()
    };
    vec![AppNode {
        node: path,
        role: entity.tag.clone(),
        name: entity.name.clone(),
        states: vec![if entity.active {
            String::from("active")
        } else {
            String::from("inactive")
        }],
        // An engine's commands are typed and name their subject in `args`, so an
        // entity declares no per-node action: the closed set is `describe`'s, and
        // the registry refuses an action outside it before an adapter is asked.
        actions: Vec::new(),
        redacted: false,
        children,
    }]
}

/// One component and its fields.
fn component_nodes(
    entity: &Entity,
    component: &Component,
    depth: u32,
    filter: Option<&str>,
    budget: &mut usize,
    truncated: &mut bool,
) -> Vec<AppNode> {
    if *budget == 0 {
        *truncated = true;
        return Vec::new();
    }
    let path = format!("/{}/{}", entity.id, component.name);
    if !matches_filter(filter, "component", &component.name, &path) {
        if depth == 0 {
            return Vec::new();
        }
        return component
            .fields
            .iter()
            .flat_map(|(name, value)| {
                field_nodes(entity, component, name, value, filter, budget, truncated)
            })
            .collect();
    }
    *budget -= 1;
    let children = if depth == 0 {
        if !component.fields.is_empty() {
            *truncated = true;
        }
        Vec::new()
    } else {
        component
            .fields
            .iter()
            .flat_map(|(name, value)| {
                field_nodes(entity, component, name, value, None, budget, truncated)
            })
            .collect()
    };
    vec![AppNode {
        node: path,
        role: String::from("component"),
        name: component.name.clone(),
        states: Vec::new(),
        actions: Vec::new(),
        redacted: false,
        children,
    }]
}

/// One field, rendered as `name = value` with the safe name derived first.
///
/// The protocol's node has no value member, so a field's value is its rendering:
/// `node` is the stable path, `role` is the value's type, and `name` is what a
/// caller reads. `docs/app-adapter.md` records a `value` member on the protocol
/// node as a gap owned by no item rather than inventing one here.
fn field_nodes(
    entity: &Entity,
    component: &Component,
    name: &str,
    value: &FieldValue,
    filter: Option<&str>,
    budget: &mut usize,
    truncated: &mut bool,
) -> Vec<AppNode> {
    if *budget == 0 {
        *truncated = true;
        return Vec::new();
    }
    let path = format!("/{}/{}/{}", entity.id, component.name, name);
    let secret = is_secret_field(&component.name, name) || matches!(value, FieldValue::Redacted);
    let rendered = if secret {
        format!("{name} = {REDACTED}")
    } else {
        format!("{name} = {}", value.render())
    };
    let role = if secret {
        "redacted"
    } else {
        value.type_word()
    };
    if !matches_filter(filter, role, &rendered, &path) {
        return Vec::new();
    }
    *budget -= 1;
    vec![AppNode {
        node: path,
        role: role.to_owned(),
        name: rendered,
        states: Vec::new(),
        actions: Vec::new(),
        redacted: secret,
        children: Vec::new(),
    }]
}

/// Whether a node matches an `inspect` filter.
fn matches_filter(filter: Option<&str>, role: &str, name: &str, path: &str) -> bool {
    filter.is_none_or(|needle| role.contains(needle) || name.contains(needle) || path == needle)
}

/// Replace every secret-bearing node's name with the placeholder, in place.
///
/// This is the redactor for a tree the **bridge** produced, which is the engine's
/// own menu and HUD: a `Control` tree, not the scene. The scene is redacted by
/// [`render`] and [`redact`]; this function is the third path, and it is separate
/// because a Control tree's secret is a node **name** and its rule is the
/// accessibility role the protocol already spells.
pub fn redact_tree(node: &mut AppNode) {
    if is_secret_role(&node.role) {
        REDACTED.clone_into(&mut node.name);
        node.redacted = true;
    }
    for child in &mut node.children {
        redact_tree(child);
    }
}
