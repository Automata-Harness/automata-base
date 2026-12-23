//! `ai.vault`: the nine annotation tools, over the vault's disk store.
//!
//! The Rust surface is [`automata_vault::tools`]; this crate is the adapter from a
//! capability's argument object to that surface, and the place the surface is
//! declared on the bridge a run answers through. It keeps no policy of its own:
//! [`BrokerAuthority`] asks the permission broker for `vault.read` before a
//! read and `vault.write` before a mutation, and a move asks for both paths
//! before the store is touched.
//!
//! # Why this is a crate of its own
//!
//! A vault handle is per workspace and per run, so the capabilities cannot live
//! in `Bridge::new`'s process-wide table: their store is the workspace's own
//! `vault/`, under the marker directory, which no default bridge has. The
//! schema cannot live in `automata-bridge` either, because that would make every
//! `automata-tools` consumer link `automata-vault`; and it cannot live in `automata-vault`,
//! because the parse and index crate deliberately does not link `automata-bridge`.
//! A third crate is the only seam that gives both entry points the one table:
//! the daemon's `capability_bridge` and `automata run`'s `capability::bridge` call
//! [`declare_workspace`], and neither has to link the other's crate.
//!
//! # A workspace with no vault
//!
//! [`declare_workspace`] declares nothing when the vault is absent, and the
//! bridge then refuses `vault.*` as `tool.unknown` with the list it consulted -
//! the same answer it gives a capability that does not exist. A workspace
//! created by `automata init` has a vault; a scratch directory used by a test does
//! not, and a host that refused to start for that reason would make the
//! absence of an optional directory fatal.
//!
//! # The bytes are the tool's, not this adapter's
//!
//! Every handler passes the source or body through unchanged: the tool computes
//! the bytes and [`DiskStore`] writes exactly those. Nothing here normalises a
//! note, and nothing here decides whether a write is allowed; both are the
//! surface's job.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use automata_bridge::{
    Bridge, CapabilitySchema, ErrorCode, ErrorEnvelope, NativeHandler, SchemaError, ValueKind,
};
use automata_kernel::capability::{CallContext, Determinism};
use automata_permissions::{Broker, PermissionAsker};
use automata_vault::Vault;
use automata_vault::error::VaultError;
use automata_vault::index::SectionRef;
use automata_vault::store::{BrokerAuthority, DiskStore, note_path};
use automata_vault::tools::{Draft, Precondition, Refusal, Snapshot, Tools};
use serde_json::{Map, Value, json};

/// The store and the authority every handler shares.
///
/// One `Mutex` rather than one per capability: a `Store` mutation takes
/// `&mut self`, and the tool layer may read a note and then write it under the
/// same authority. Serialising the whole surface is what one daemon with one
/// vault costs, and it is cheaper than a lock per path whose bookkeeping would
/// be a second thing to get wrong.
struct VaultTools {
    store: DiskStore,
    authority: BrokerAuthority,
}

/// Declare every `vault` capability on `bridge`, over the vault at `vault_root`.
///
/// `broker` supplies the policies the authority meets: the caller names the
/// policy or grant in force, and [`declare_workspace`] passes the one the
/// run's `Workspace` already holds, so a rule for a vault action is written
/// once. The authority itself is rooted at `vault_root`, so a `vault.write`
/// rule sees the note path (`public/a.md`).
///
/// # Errors
///
/// Returns a message when the vault cannot be opened as a store, when the
/// capability schemas cannot be built, when a schema has no handler, or when
/// `bridge.declare` refuses a declaration. All are startup failures: a bridge
/// that declared half the surface would answer a call that no handler owns.
pub fn declare_at(bridge: &mut Bridge, vault_root: &Path, broker: &Broker) -> Result<(), String> {
    declare_at_with_asker(bridge, vault_root, broker, None)
}

/// [`declare_at`], with an interactive permission asker attached when present.
///
/// # Errors
///
/// Returns a message when the vault or schemas cannot be opened or a declaration is refused.
pub fn declare_at_with_asker(
    bridge: &mut Bridge,
    vault_root: &Path,
    broker: &Broker,
    asker: Option<Arc<dyn PermissionAsker>>,
) -> Result<(), String> {
    let mut authority = BrokerAuthority::at_vault(vault_root)
        .map_err(|error| error.to_string())?
        .with_policies(broker.policies().iter().cloned());
    if let Some(asker) = asker {
        authority = authority.with_permission_asker(asker);
    }
    let store = DiskStore::open(vault_root).map_err(|error| error.to_string())?;
    let state = Arc::new(Mutex::new(VaultTools { store, authority }));
    for schema in schemas().map_err(|error| error.to_string())? {
        let name = schema.name.clone();
        let handler = handler(&name, Arc::clone(&state))
            .ok_or_else(|| format!("`{name}` has a schema and no handler"))?;
        bridge
            .declare(schema, handler)
            .map_err(|error| error.to_string())?;
    }
    bridge
        .declare_namespace_prompt("vault", MODULE_PROMPT)
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Declare the vault capabilities when the workspace has a vault.
///
/// The vault is discovered under `workspace_root` (`.automata/vault`), and the
/// authority inherits the policies `broker` holds through a second `Broker`
/// rooted at the vault, so a rule for either vault action is written once. The
/// production daemon's `Workspace` has no policy until `P1.28` (not merged into
/// `ai/dev`) loads `[permissions]`; with no rule the write is a
/// `permission.denied` that names the action, the note path and the missing
/// rule, not a silent ask.
///
/// # Errors
///
/// Returns a message when the vault exists but cannot be opened or declared,
/// and skips a workspace with no vault at all: the bridge then refuses
/// `vault.*` by name, which is a refusal a caller can read rather than a host
/// that will not start.
pub fn declare_workspace(
    bridge: &mut Bridge,
    workspace_root: &Path,
    broker: &Broker,
) -> Result<(), String> {
    declare_workspace_with_asker(bridge, workspace_root, broker, None)
}

/// [`declare_workspace`], with an interactive permission asker attached.
///
/// # Errors
///
/// Returns a message when the discovered vault cannot be opened or declared.
pub fn declare_workspace_with_asker(
    bridge: &mut Bridge,
    workspace_root: &Path,
    broker: &Broker,
    asker: Option<Arc<dyn PermissionAsker>>,
) -> Result<(), String> {
    let vault = match Vault::discover(workspace_root) {
        Ok(vault) => vault,
        Err(VaultError::Missing { .. }) => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    declare_at_with_asker(bridge, vault.root(), broker, asker)
}

/// The hand-written prompt for the `ai.vault` namespace.
const MODULE_PROMPT: &str = r#"### ai.vault
Namespace: ai.vault
Available tools: note_read, note_create, note_update, section_update, frontmatter_update, note_link, note_unlink, note_move, note_delete

Purpose:
  Read and annotate Markdown notes in the workspace vault.

When to use / when not to use:
  Use for vault notes only, not files outside the vault or to list, search,
  render or graph notes. Use section_update or frontmatter_update for partial
  edits; note_unlink removes links, not the note.

How to use:
  Vault-relative paths use / and end in .md. All tools take path; every write
  also takes hash from note_read, except note_create(path, source, session),
  which merges origin: agent and session into frontmatter and refuses an
  existing path. section_update takes section (path#anchor, same note) and body
  without the heading; frontmatter_update takes keys (an object of string
  values); note_link and note_unlink take target; note_move takes to. note_read
  returns path, source, hash; writes return that snapshot shape.
  Example: read = ai.vault.note_read(path="public/a.md");
  ai.vault.note_update(path="public/a.md", hash=read["hash"], source="body\n").

Good practices:
- Read immediately before writing; on state.conflict, re-read and merge using the
  returned current snapshot and draft.
- Pick the narrowest verb; note_create only for a new note.

Bad practices:
- Do not guess or reuse a hash, or assume note_create overwrites.
- Do not pass non-string frontmatter values or values with a double quote,
  backslash, tab or line break; they are refused as tool.invalid_argument.
- Do not expect note_unlink to remove anchored links like [[A#h]]; it refuses
  when none match.

Limits and refusals:
  One note per call; no batch/force/overwrite. Codes: state.conflict
  (stale hash or occupied create/move destination), permission.denied (refused
  vault.read/vault.write; moves check both paths; vault escapes), path.not_found
  (missing note or anchor), path.invalid (bad path or hardlink),
  tool.invalid_argument, schema.invalid, tool.failed, kernel.timeout. Without a
  vault, vault.* is tool.unknown."#;

/// The nine capability declarations.
///
/// All are `Nondeterministic`: every one reads or writes a file, and the
/// arguments do not name the file's current bytes. A deterministic declaration
/// would let the registry memoise a read past the edit that changed it, which
/// is the one place a stale answer would be believed.
#[allow(clippy::too_many_lines)]
fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    Ok(vec![
        CapabilitySchema::new(
            "vault.note_read",
            Determinism::Nondeterministic,
            "Read one vault note and the content hash its next write must carry.",
        )?
        .described(
            "Read one vault note and return its bytes with the blake3 hash the next write \
             must carry. `path` is vault-relative and a missing note is refused with \
             `path.not_found`. Not for listing notes or rendering the vault; this is the raw \
             note read a later write quotes.",
        )
        .parameter("path", ValueKind::String, "The note path, vault-relative.")?
        .returns("dict", "`path`, `source` and `hash`."),
        CapabilitySchema::new(
            "vault.note_create",
            Determinism::Nondeterministic,
            "Create a note, marked with the agent origin and the session.",
        )?
        .described(
            "Create a note with `source` as its exact bytes, recording the agent origin \
             and the session that wrote it. A path that already holds a note is refused \
             rather than overwritten. Not for changing an existing note; `vault.note_update` \
             is the write that checks the hash it read.",
        )
        .parameter("path", ValueKind::String, "The note path, vault-relative.")?
        .parameter("source", ValueKind::String, "The whole note to create.")?
        .parameter("session", ValueKind::String, "The session that wrote it.")?
        .returns("dict", "The created snapshot: `path`, `source` and `hash`."),
        CapabilitySchema::new(
            "vault.note_update",
            Determinism::Nondeterministic,
            "Replace a note's bytes if it still has the hash the caller read.",
        )?
        .described(
            "Replace a note's bytes only when its current hash equals `hash`, the value \
             `vault.note_read` returned. A note that changed since that read is refused \
             instead of overwritten. Not for a partial edit inside one note; \
             `vault.section_update` and `vault.frontmatter_update` keep the other bytes.",
        )
        .parameter("path", ValueKind::String, "The note path, vault-relative.")?
        .parameter("hash", ValueKind::String, "The hash `note_read` returned.")?
        .parameter("source", ValueKind::String, "The exact bytes to write.")?
        .returns("dict", "The new snapshot: `path`, `source` and `hash`."),
        CapabilitySchema::new(
            "vault.section_update",
            Determinism::Nondeterministic,
            "Replace one section's content, keeping every other byte of the note.",
        )?
        .described(
            "Replace one `path#anchor` section's body and return the new note snapshot \
             and hash. Every byte outside that section is preserved and a stale hash or \
             unknown anchor is refused. Not for changing frontmatter or adding a link; \
             each has its own verb on this namespace.",
        )
        .parameter("path", ValueKind::String, "The note path, vault-relative.")?
        .parameter("hash", ValueKind::String, "The hash `note_read` returned.")?
        .parameter(
            "section",
            ValueKind::String,
            "The `path#anchor` section address.",
        )?
        .parameter("body", ValueKind::String, "The body, without the heading.")?
        .returns("dict", "The new snapshot: `path`, `source` and `hash`."),
        CapabilitySchema::new(
            "vault.frontmatter_update",
            Determinism::Nondeterministic,
            "Merge keys into the note's frontmatter, keeping every other key.",
        )?
        .described(
            "Merge `keys` into the note's YAML frontmatter and return the new snapshot and \
             hash. Keys that are not named are kept, and the body and other bytes are \
             unchanged. Not for replacing the whole note; `vault.note_update` writes exact \
             bytes after checking the hash.",
        )
        .parameter("path", ValueKind::String, "The note path, vault-relative.")?
        .parameter("hash", ValueKind::String, "The hash `note_read` returned.")?
        .parameter("keys", ValueKind::Object, "The keys to set, as strings.")?
        .returns("dict", "The new snapshot: `path`, `source` and `hash`."),
        CapabilitySchema::new(
            "vault.note_link",
            Determinism::Nondeterministic,
            "Append `[[target]]` to the note, keeping every other byte.",
        )?
        .described(
            "Append one `[[target]]` wikilink to the note and return the new snapshot and \
             hash. The rest of the note is kept byte for byte and a stale hash is refused. \
             Not for removing links; `vault.note_unlink` is the removal verb.",
        )
        .parameter("path", ValueKind::String, "The note path, vault-relative.")?
        .parameter("hash", ValueKind::String, "The hash `note_read` returned.")?
        .parameter("target", ValueKind::String, "The inside of the wikilink.")?
        .returns("dict", "The new snapshot: `path`, `source` and `hash`."),
        CapabilitySchema::new(
            "vault.note_unlink",
            Determinism::Nondeterministic,
            "Remove every wikilink to `target`, keeping every other byte.",
        )?
        .described(
            "Remove every wikilink to `target` from the note and return the new snapshot and \
             hash. Other bytes are unchanged and a stale hash is refused. Not for deleting \
             the target note; `vault.note_delete` removes a note file.",
        )
        .parameter("path", ValueKind::String, "The note path, vault-relative.")?
        .parameter("hash", ValueKind::String, "The hash `note_read` returned.")?
        .parameter("target", ValueKind::String, "The destination to remove.")?
        .returns("dict", "The new snapshot: `path`, `source` and `hash`."),
        CapabilitySchema::new(
            "vault.note_move",
            Determinism::Nondeterministic,
            "Move a note, keeping its bytes, if it still has the hash the caller read.",
        )?
        .described(
            "Move a note to `to`, keeping its bytes, only when its current hash equals \
             `hash`. A destination that already exists is refused; the snapshot at the new \
             path is returned. Not for changing a heading; `vault.section_update` owns \
             section bodies.",
        )
        .parameter("path", ValueKind::String, "The note path, vault-relative.")?
        .parameter("hash", ValueKind::String, "The hash `note_read` returned.")?
        .parameter("to", ValueKind::String, "The destination note path.")?
        .returns("dict", "The snapshot at `to`: `path`, `source` and `hash`."),
        CapabilitySchema::new(
            "vault.note_delete",
            Determinism::Nondeterministic,
            "Delete a note if it still has the hash the caller read.",
        )?
        .described(
            "Delete a note only when its current hash equals `hash` and return the deleted \
             snapshot. A stale hash or a missing note is refused. Not for removing one link \
             to the note; `vault.note_unlink` edits references and keeps the file.",
        )
        .parameter("path", ValueKind::String, "The note path, vault-relative.")?
        .parameter("hash", ValueKind::String, "The hash `note_read` returned.")?
        .returns("dict", "The deleted snapshot: `path`, `source` and `hash`."),
    ])
}

/// The handler that answers one capability name.
fn handler(name: &str, state: Arc<Mutex<VaultTools>>) -> Option<NativeHandler> {
    // The closure must be `'static`, so it captures a literal spelling of the
    // capability rather than the caller's borrowed string.
    let capability: &'static str = match name {
        "vault.note_read" => "vault.note_read",
        "vault.note_create" => "vault.note_create",
        "vault.note_update" => "vault.note_update",
        "vault.section_update" => "vault.section_update",
        "vault.frontmatter_update" => "vault.frontmatter_update",
        "vault.note_link" => "vault.note_link",
        "vault.note_unlink" => "vault.note_unlink",
        "vault.note_move" => "vault.note_move",
        "vault.note_delete" => "vault.note_delete",
        _ => return None,
    };
    read_handler(capability, Arc::clone(&state))
        .or_else(|| update_handler(capability, Arc::clone(&state)))
        .or_else(|| write_handler(capability, state))
}

/// The read and create capabilities, split out to keep [`handler`] under the
/// line limit.
fn read_handler(capability: &'static str, state: Arc<Mutex<VaultTools>>) -> Option<NativeHandler> {
    Some(match capability {
        "vault.note_read" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(timeout(capability));
            }
            let path = path_argument(arguments)?;
            let mut guard = lock(&state);
            let VaultTools { store, authority } = &mut *guard;
            let tools = Tools::new(authority);
            let result = tools
                .note_read(store, &path)
                .map(|snapshot| snapshot_json(&snapshot))
                .map_err(|refusal| refuse(&refusal));
            drop(guard);
            result
        }),
        "vault.note_create" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(timeout(capability));
            }
            let path = path_argument(arguments)?;
            let source = text(arguments, "source")?;
            let session = text(arguments, "session")?;
            let mut guard = lock(&state);
            let VaultTools { store, authority } = &mut *guard;
            let tools = Tools::new(authority);
            let result = tools
                .note_create(store, &path, source, session)
                .map(|snapshot| snapshot_json(&snapshot))
                .map_err(|refusal| refuse(&refusal));
            drop(guard);
            result
        }),
        _ => return None,
    })
}

/// The update capabilities, split out to keep [`handler`] under the line limit.
fn update_handler(
    capability: &'static str,
    state: Arc<Mutex<VaultTools>>,
) -> Option<NativeHandler> {
    Some(match capability {
        "vault.note_update" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(timeout(capability));
            }
            let path = path_argument(arguments)?;
            let expected = hash_argument(arguments)?;
            let source = text(arguments, "source")?;
            let mut guard = lock(&state);
            let VaultTools { store, authority } = &mut *guard;
            let tools = Tools::new(authority);
            let result = tools
                .note_update(store, &path, &expected, source)
                .map(|snapshot| snapshot_json(&snapshot))
                .map_err(|refusal| refuse(&refusal));
            drop(guard);
            result
        }),
        "vault.section_update" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(timeout(capability));
            }
            let path = path_argument(arguments)?;
            let expected = hash_argument(arguments)?;
            let address = section_argument(arguments)?;
            let body = text(arguments, "body")?;
            if address.note() != &path {
                return Err(refuse(&Refusal::InvalidArgument {
                    field: "section",
                    detail: format!(
                        "the address names `{}`, not `{path}`; a section update edits one note",
                        address.note()
                    ),
                }));
            }
            let mut guard = lock(&state);
            let VaultTools { store, authority } = &mut *guard;
            let tools = Tools::new(authority);
            let result = tools
                .section_update(store, &path, &expected, &address, body)
                .map(|snapshot| snapshot_json(&snapshot))
                .map_err(|refusal| refuse(&refusal));
            drop(guard);
            result
        }),
        "vault.frontmatter_update" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(timeout(capability));
            }
            let path = path_argument(arguments)?;
            let expected = hash_argument(arguments)?;
            let updates = keys_argument(arguments)?;
            let mut guard = lock(&state);
            let VaultTools { store, authority } = &mut *guard;
            let tools = Tools::new(authority);
            let result = tools
                .frontmatter_update(store, &path, &expected, &updates)
                .map(|snapshot| snapshot_json(&snapshot))
                .map_err(|refusal| refuse(&refusal));
            drop(guard);
            result
        }),
        _ => return None,
    })
}

/// The link and delete capabilities, split out to keep [`handler`] under the
/// line limit.
fn write_handler(capability: &'static str, state: Arc<Mutex<VaultTools>>) -> Option<NativeHandler> {
    Some(match capability {
        "vault.note_link" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(timeout(capability));
            }
            let path = path_argument(arguments)?;
            let expected = hash_argument(arguments)?;
            let target = text(arguments, "target")?;
            let mut guard = lock(&state);
            let VaultTools { store, authority } = &mut *guard;
            let tools = Tools::new(authority);
            let result = tools
                .note_link(store, &path, &expected, target)
                .map(|snapshot| snapshot_json(&snapshot))
                .map_err(|refusal| refuse(&refusal));
            drop(guard);
            result
        }),
        "vault.note_unlink" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(timeout(capability));
            }
            let path = path_argument(arguments)?;
            let expected = hash_argument(arguments)?;
            let target = text(arguments, "target")?;
            let mut guard = lock(&state);
            let VaultTools { store, authority } = &mut *guard;
            let tools = Tools::new(authority);
            let result = tools
                .note_unlink(store, &path, &expected, target)
                .map(|snapshot| snapshot_json(&snapshot))
                .map_err(|refusal| refuse(&refusal));
            drop(guard);
            result
        }),
        "vault.note_move" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(timeout(capability));
            }
            let from = path_argument(arguments)?;
            let expected = hash_argument(arguments)?;
            let to = note_path(text(arguments, "to")?).map_err(|refusal| refuse(&refusal))?;
            let mut guard = lock(&state);
            let VaultTools { store, authority } = &mut *guard;
            let tools = Tools::new(authority);
            let result = tools
                .note_move(store, &from, &expected, &to)
                .map(|snapshot| snapshot_json(&snapshot))
                .map_err(|refusal| refuse(&refusal));
            drop(guard);
            result
        }),
        "vault.note_delete" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(timeout(capability));
            }
            let path = path_argument(arguments)?;
            let expected = hash_argument(arguments)?;
            let mut guard = lock(&state);
            let VaultTools { store, authority } = &mut *guard;
            let tools = Tools::new(authority);
            let result = tools
                .note_delete(store, &path, &expected)
                .map(|snapshot| snapshot_json(&snapshot))
                .map_err(|refusal| refuse(&refusal));
            drop(guard);
            result
        }),
        _ => return None,
    })
}

/// Lock the shared surface, recovering from a poisoned mutex.
fn lock(state: &Mutex<VaultTools>) -> MutexGuard<'_, VaultTools> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A required string argument.
fn text<'a>(arguments: &'a Value, field: &'static str) -> Result<&'a str, ErrorEnvelope> {
    arguments.get(field).and_then(Value::as_str).ok_or_else(|| {
        refuse(&Refusal::InvalidArgument {
            field,
            detail: String::from("it is required as a string"),
        })
    })
}

/// The note path argument, parsed before the store is touched.
fn path_argument(arguments: &Value) -> Result<automata_vault::NotePath, ErrorEnvelope> {
    note_path(text(arguments, "path")?).map_err(|refusal| refuse(&refusal))
}

/// The content hash a write must carry.
fn hash_argument(arguments: &Value) -> Result<Precondition, ErrorEnvelope> {
    Ok(Precondition::Hash(text(arguments, "hash")?.to_owned()))
}

/// The `path#anchor` a section update names.
fn section_argument(arguments: &Value) -> Result<SectionRef, ErrorEnvelope> {
    SectionRef::parse(text(arguments, "section")?).map_err(|defect| {
        refuse(&Refusal::InvalidArgument {
            field: "section",
            detail: defect.to_string(),
        })
    })
}

/// The frontmatter keys a merge sets, every value a string.
fn keys_argument(arguments: &Value) -> Result<Vec<(String, String)>, ErrorEnvelope> {
    let object = arguments
        .get("keys")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            refuse(&Refusal::InvalidArgument {
                field: "keys",
                detail: String::from("it is required as an object of strings"),
            })
        })?;
    let mut updates = Vec::with_capacity(object.len());
    for (key, value) in object {
        let value = value.as_str().ok_or_else(|| {
            refuse(&Refusal::InvalidArgument {
                field: "keys",
                detail: format!("`{key}` must be a string"),
            })
        })?;
        updates.push((key.clone(), value.to_owned()));
    }
    Ok(updates)
}

/// A snapshot as the capability result carries it.
fn snapshot_json(snapshot: &Snapshot) -> Value {
    json!({
        "path": snapshot.path().as_str(),
        "source": snapshot.source(),
        "hash": snapshot.hash(),
    })
}

/// A refusal as `docs/errors.md`'s envelope carries it.
///
/// The code is the surface's own closed-set spelling, looked up rather than
/// trusted; a spelling the taxonomy does not know becomes `internal.unexpected`.
/// The detail carries both sides of a race and the draft, so a caller that lost
/// one can merge its intent into the new bytes.
fn refuse(refusal: &Refusal) -> ErrorEnvelope {
    let code = ErrorCode::parse(refusal.code()).unwrap_or(ErrorCode::InternalUnexpected);
    let details = match &refusal {
        Refusal::Stale(state) => json!({
            "path": state.path().as_str(),
            "expected": precondition_json(state.expected()),
            "current": state.current().map(snapshot_json),
            "current_hash": state.current_hash(),
            "draft": draft_json(state.draft()),
        }),
        Refusal::Denied {
            action,
            path,
            reason,
        } => json!({
            "action": action,
            "path": path.as_str(),
            "reason": reason,
        }),
        Refusal::Missing { path } => json!({"path": path.as_str()}),
        Refusal::NoSuchSection { path, anchor } => {
            json!({"path": path.as_str(), "anchor": anchor})
        }
        Refusal::InvalidArgument { field, detail } => {
            json!({"field": field, "detail": detail})
        }
        Refusal::Note { path, defect } => json!({
            "path": path.as_str(),
            "defect": defect.to_string(),
            "line": defect.line(),
        }),
        Refusal::Path { path, defect } => json!({
            "path": path,
            "defect": defect.to_string(),
        }),
        Refusal::Store {
            path,
            operation,
            reason,
        } => json!({
            "path": path.as_str(),
            "operation": operation,
            "reason": reason,
        }),
    };
    ErrorEnvelope::new(code, refusal.to_string(), details, "")
}

/// A precondition as the refusal carries it.
fn precondition_json(precondition: &Precondition) -> Value {
    match precondition {
        Precondition::Absent => json!({"kind": "absent"}),
        Precondition::Hash(hash) => json!({"kind": "hash", "hash": hash}),
    }
}

/// The draft a refused write was about to commit.
fn draft_json(draft: &Draft) -> Value {
    match draft {
        Draft::Note(source) => json!({"kind": "note", "source": source}),
        Draft::Section { anchor, body } => {
            json!({"kind": "section", "anchor": anchor, "body": body})
        }
        Draft::Frontmatter(keys) => {
            let map: Map<String, Value> = keys
                .iter()
                .map(|(key, value)| (key.clone(), Value::String(value.clone())))
                .collect();
            json!({"kind": "frontmatter", "keys": map})
        }
        Draft::Link { target, remove } => {
            json!({"kind": "link", "target": target, "remove": remove})
        }
        Draft::Move { from, to } => {
            json!({"kind": "move", "from": from.as_str(), "to": to.as_str()})
        }
        Draft::Delete(path) => json!({"kind": "delete", "path": path.as_str()}),
    }
}

/// The refusal for a handler that starts after the cell's deadline.
fn timeout(capability: &str) -> ErrorEnvelope {
    ErrorEnvelope::new(
        ErrorCode::KernelTimeout,
        format!("`{capability}` did not start before the cell's deadline"),
        json!({"capability": capability}),
        "",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use automata_bridge::Bridge;
    use automata_kernel::capability::{CallCancels, CallContext};
    use automata_kernel::deadline::Deadline;
    use automata_kernel::protocol::{CallEvent, CallId, CellId};
    use automata_permissions::{Action, Broker, Decision, Pattern, Policy, Rule, Scope};
    use automata_testkit::TempDir;
    use automata_vault::layout::{AI_DIR, VAULT_DIR};

    /// A workspace with the vault layout `automata init` creates.
    fn workspace(label: &str) -> Result<(TempDir, PathBuf), Box<dyn Error>> {
        let fixture = TempDir::new(label)?;
        let root = fixture.join("workspace");
        let vault = root.join(AI_DIR).join(VAULT_DIR);
        for folder in ["public", "internal", "_meta"] {
            fs::create_dir_all(vault.join(folder))?;
        }
        Ok((fixture, root))
    }

    /// A workspace policy that allows `vault.write` under `public/`.
    ///
    /// Deliberately a prefix rather than `any`: the resource the rule sees is
    /// the note path, and the tests assert that a write under `internal/` is
    /// not covered by it. A rule whose pattern is ignored cannot be
    /// distinguished from one whose resource is the whole vault.
    fn allow_public_writes() -> Result<Policy, Box<dyn Error>> {
        Ok(Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::VaultWrite,
                Pattern::prefix("public"),
                Decision::Allow,
                Scope::Workspace,
            )],
        )?)
    }

    /// A policy that allows `vault.write` except under `internal/`.
    fn deny_internal() -> Result<Policy, Box<dyn Error>> {
        Ok(Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::VaultWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::VaultWrite,
                    Pattern::prefix("internal"),
                    Decision::Deny,
                    Scope::Workspace,
                ),
            ],
        )?)
    }

    /// A refusal the test demanded, with the value it got instead when the
    /// call succeeded.
    fn refusal(result: Result<Value, ErrorEnvelope>, what: &str) -> ErrorEnvelope {
        match result {
            Ok(value) => panic!("{what}: the call succeeded with {value}"),
            Err(error) => error,
        }
    }

    /// One bridge plus the call frame and context every test reuses.
    struct Harness {
        bridge: Bridge,
        event: CallEvent,
        context: CallContext,
    }

    impl Harness {
        fn new(bridge: Bridge) -> Result<Self, Box<dyn Error>> {
            let cell = CellId::new("cell-vault")?;
            Ok(Self {
                bridge,
                event: CallEvent {
                    id: cell.clone(),
                    call: CallId::new("call-vault")?,
                    capability: String::new(),
                    arguments: Value::Null,
                    background: false,
                },
                context: CallContext::new(
                    cell,
                    Deadline::after(Duration::from_secs(5)),
                    Arc::new(CallCancels::new()),
                ),
            })
        }

        fn call(&mut self, capability: &str, arguments: Value) -> Result<Value, ErrorEnvelope> {
            self.event.capability = capability.to_owned();
            self.event.arguments = arguments;
            self.bridge.call(&self.event, &self.context)
        }
    }

    #[test]
    fn vault_create_read_and_update_cross_the_bridge() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = workspace("vault-capabilities")?;
        let vault_root = root.join(AI_DIR).join(VAULT_DIR);
        let mut bridge = Bridge::new()?;
        declare_at(
            &mut bridge,
            &vault_root,
            &Broker::new(&vault_root)?.with_policy(allow_public_writes()?),
        )?;
        let mut harness = Harness::new(bridge)?;

        let source = "---\ntitle: A\n---\nbody  \n";
        let created = harness
            .call(
                "vault.note_create",
                json!({"path": "public/a.md", "source": source, "session": "s1"}),
            )
            .map_err(|error| format!("create refused: {}", error.message))?;
        let created_source = created["source"]
            .as_str()
            .ok_or("the created snapshot has no source")?;
        assert!(created_source.contains("origin: agent"), "{created_source}");
        assert!(created_source.contains("session: s1"), "{created_source}");
        assert_eq!(
            fs::read_to_string(vault_root.join("public/a.md"))?,
            created_source,
            "the capability wrote bytes other than the snapshot's"
        );
        let created_hash = created["hash"]
            .as_str()
            .ok_or("the created snapshot has no hash")?
            .to_owned();

        let read = harness
            .call("vault.note_read", json!({"path": "public/a.md"}))
            .map_err(|error| format!("read refused: {}", error.message))?;
        assert_eq!(read["source"], created["source"]);
        assert_eq!(read["hash"], created["hash"]);

        // The loser's source arrives with the refusal, and the current hash is
        // the one the file actually has.
        let refused = refusal(
            harness.call(
                "vault.note_update",
                json!({
                    "path": "public/a.md",
                    "hash": "0000000000000000",
                    "source": "the loser's bytes\n",
                }),
            ),
            "a stale hash must be refused",
        );
        assert_eq!(refused.code.as_str(), "state.conflict");
        assert_eq!(refused.details["current_hash"], created_hash.as_str());
        assert_eq!(refused.details["draft"]["source"], "the loser's bytes\n");
        assert_eq!(
            fs::read_to_string(vault_root.join("public/a.md"))?,
            created_source,
            "a refused write changed the file"
        );

        let next = "---\ntitle: B\n---\nbody  \n";
        let updated = harness
            .call(
                "vault.note_update",
                json!({"path": "public/a.md", "hash": created_hash, "source": next}),
            )
            .map_err(|error| format!("update refused: {}", error.message))?;
        assert_eq!(updated["source"], next);
        assert_eq!(
            fs::read_to_string(vault_root.join("public/a.md"))?,
            next,
            "the update did not write the exact bytes it was handed"
        );

        // The rule's resource is the note path, not the vault: `internal/` is
        // outside `public` and the same authority refuses it. A test that only
        // wrote under `public` would pass with a rule whose pattern was ignored.
        let refused = refusal(
            harness.call(
                "vault.note_create",
                json!({"path": "internal/a.md", "source": "body\n", "session": "s1"}),
            ),
            "a path outside the rule must be refused",
        );
        assert_eq!(refused.code.as_str(), "permission.denied");
        assert_eq!(refused.details["path"], "internal/a.md");
        assert!(
            !vault_root.join("internal/a.md").exists(),
            "the refused create wrote a note"
        );
        Ok(())
    }

    #[test]
    fn vault_move_asks_for_the_destination_and_leaves_the_source() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = workspace("vault-move-policy")?;
        let vault_root = root.join(AI_DIR).join(VAULT_DIR);
        let mut bridge = Bridge::new()?;
        declare_at(
            &mut bridge,
            &vault_root,
            &Broker::new(&vault_root)?.with_policy(deny_internal()?),
        )?;
        let mut harness = Harness::new(bridge)?;

        let created = harness
            .call(
                "vault.note_create",
                json!({"path": "public/a.md", "source": "source\n", "session": "s1"}),
            )
            .map_err(|error| format!("create refused: {}", error.message))?;
        let hash = created["hash"].as_str().ok_or("no hash")?;

        let refused = refusal(
            harness.call(
                "vault.note_move",
                json!({"path": "public/a.md", "hash": hash, "to": "internal/a.md"}),
            ),
            "the destination is denied",
        );
        assert_eq!(refused.code.as_str(), "permission.denied");
        assert_eq!(refused.details["path"], "internal/a.md");
        assert_eq!(refused.details["action"], "vault.write");
        assert!(
            vault_root.join("public/a.md").is_file(),
            "the refused move removed the source"
        );
        assert!(
            !vault_root.join("internal/a.md").exists(),
            "the refused move created the destination"
        );
        Ok(())
    }

    #[test]
    fn declare_workspace_declares_nothing_without_a_vault() -> Result<(), Box<dyn Error>> {
        let fixture = TempDir::new("vault-absent")?;
        let root = fixture.join("workspace");
        fs::create_dir(&root)?;
        let broker = Broker::new(&root)?;
        let mut bridge = Bridge::new()?;
        declare_workspace(&mut bridge, &root, &broker)?;
        assert!(
            !bridge
                .schemas()
                .any(|schema| schema.name.starts_with("vault.")),
            "a workspace without a vault declared vault capabilities"
        );
        Ok(())
    }

    #[test]
    fn declare_workspace_declares_the_read_over_an_empty_vault() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = workspace("vault-empty")?;
        let broker = Broker::new(&root)?;
        let mut bridge = Bridge::new()?;
        declare_workspace(&mut bridge, &root, &broker)?;
        let names: Vec<&str> = bridge
            .schemas()
            .map(|schema| schema.name.as_str())
            .collect();
        assert!(names.contains(&"vault.note_read"), "{names:?}");
        assert!(names.contains(&"vault.note_update"), "{names:?}");

        let mut harness = Harness::new(bridge)?;
        // `vault.read` is allowed by the class default, so the read reaches the
        // store and the store answers that the note is not there.
        let refused = refusal(
            harness.call("vault.note_read", json!({"path": "public/missing.md"})),
            "the note does not exist",
        );
        assert_eq!(refused.code.as_str(), "path.not_found");
        assert_eq!(refused.details["path"], "public/missing.md");
        Ok(())
    }

    /// The production default is a typed refusal, not a silent ask.
    ///
    /// `declare_workspace` builds the authority with no policy because the
    /// `[permissions]` loader is P1.28's (not merged into `ai/dev`). The
    /// capability still has to answer: the bridge returns
    /// `permission.denied` naming `vault.write`, the note path, and the fact
    /// that no rule matched and the class default is `ask`. A silent success or
    /// a `tool.failed` would pass a weaker test; this asserts the code and the
    /// sentence an operator acts on.
    #[test]
    fn vault_write_with_no_policy_is_a_typed_refusal_naming_the_rule() -> Result<(), Box<dyn Error>>
    {
        let (_fixture, root) = workspace("vault-no-policy")?;
        let vault_root = root.join(AI_DIR).join(VAULT_DIR);
        let broker = Broker::new(&root)?;
        let mut bridge = Bridge::new()?;
        declare_workspace(&mut bridge, &root, &broker)?;
        let mut harness = Harness::new(bridge)?;

        let refused = refusal(
            harness.call(
                "vault.note_create",
                json!({"path": "public/a.md", "source": "body\n", "session": "s1"}),
            ),
            "a write with no policy in force must be refused",
        );
        assert_eq!(refused.code.as_str(), "permission.denied");
        assert_eq!(refused.details["action"], "vault.write");
        assert_eq!(refused.details["path"], "public/a.md");
        println!(
            "vault.write with no policy: {} {}",
            refused.code.as_str(),
            refused.details
        );
        let reason = refused.details["reason"]
            .as_str()
            .ok_or("the refusal carries no reason")?;
        assert!(
            reason.contains("no rule matched"),
            "the refusal does not name the missing rule: {reason}"
        );
        assert!(
            reason.contains("ask"),
            "the refusal does not name the class default: {reason}"
        );
        assert!(
            !vault_root.join("public/a.md").exists(),
            "the refused create wrote a note"
        );
        Ok(())
    }

    /// The workspace rule decides the call, and the resource is the note path.
    ///
    /// The same `Workspace` the `fs` capabilities are handed carries a
    /// `vault.write` rule for `public/`; `declare_workspace` gives the rule to
    /// the vault broker, which normalises the note path. A create under
    /// `public/` answers from the rule and a create under `internal/` does not,
    /// so the pattern is doing the work rather than a blanket allow.
    /// The capability refuses a link that leaves the vault before it reads.
    ///
    /// The tool asks `vault.read`; the authority resolves the note path with
    /// the permission crate's own resolver, so a `public/link.md` that points
    /// beside the workspace is `permission.denied` naming
    /// `path.outside_workspace`, and the outside bytes never reach the answer.
    /// Removing the `authorize` call in `Tools::note_read` makes this return
    /// the outside source and redden.
    #[test]
    fn vault_read_refuses_a_symlink_that_leaves_the_vault() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = workspace("vault-symlink-read")?;
        let outside = root
            .parent()
            .ok_or("the workspace has no parent")?
            .join("outside.md");
        fs::write(&outside, "OUTSIDE\n")?;
        let link = root
            .join(AI_DIR)
            .join(VAULT_DIR)
            .join("public")
            .join("link.md");
        std::os::unix::fs::symlink(&outside, &link)?;
        assert_eq!(fs::read_to_string(&link)?, "OUTSIDE\n");

        let broker = Broker::new(&root)?;
        let mut bridge = Bridge::new()?;
        declare_workspace(&mut bridge, &root, &broker)?;
        let mut harness = Harness::new(bridge)?;

        let refused = refusal(
            harness.call("vault.note_read", json!({"path": "public/link.md"})),
            "a link outside the vault must be refused",
        );
        assert_eq!(refused.code.as_str(), "permission.denied");
        assert_eq!(refused.details["path"], "public/link.md");
        let reason = refused.details["reason"]
            .as_str()
            .ok_or("the refusal carries no reason")?;
        println!(
            "vault.read on public/link.md: {} {reason}",
            refused.code.as_str()
        );
        assert!(
            reason.contains("path.outside_workspace"),
            "the refusal does not name the escape: {reason}"
        );
        Ok(())
    }

    #[test]
    fn vault_write_answers_from_the_workspace_rule() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = workspace("vault-workspace-policy")?;
        let vault_root = root.join(AI_DIR).join(VAULT_DIR);
        let broker = Broker::new(&root)?.with_policy(allow_public_writes()?);
        let mut bridge = Bridge::new()?;
        declare_workspace(&mut bridge, &root, &broker)?;
        let mut harness = Harness::new(bridge)?;

        let created = harness
            .call(
                "vault.note_create",
                json!({"path": "public/a.md", "source": "body\n", "session": "s1"}),
            )
            .map_err(|error| format!("the public create was refused: {}", error.message))?;
        assert_eq!(created["path"], "public/a.md");
        assert!(
            vault_root.join("public/a.md").is_file(),
            "the rule allowed the call but no note was written"
        );

        let refused = refusal(
            harness.call(
                "vault.note_create",
                json!({"path": "internal/a.md", "source": "body\n", "session": "s1"}),
            ),
            "the rule covers public/ only",
        );
        assert_eq!(refused.code.as_str(), "permission.denied");
        assert_eq!(refused.details["path"], "internal/a.md");
        assert!(
            !vault_root.join("internal/a.md").exists(),
            "a path outside the rule was written"
        );
        Ok(())
    }

    #[test]
    fn vault_section_update_keeps_the_bytes_outside_the_section() -> Result<(), Box<dyn Error>> {
        let (_fixture, root) = workspace("vault-section")?;
        let vault_root = root.join(AI_DIR).join(VAULT_DIR);
        let mut bridge = Bridge::new()?;
        declare_at(
            &mut bridge,
            &vault_root,
            &Broker::new(&vault_root)?.with_policy(allow_public_writes()?),
        )?;
        let mut harness = Harness::new(bridge)?;

        let source = "---\nz: 1\na: 2\n---\n# One\r\nfirst\r\n\r\n## Two\r\nsecond";
        let created = harness
            .call(
                "vault.note_create",
                json!({"path": "public/a.md", "source": source, "session": "s1"}),
            )
            .map_err(|error| format!("create refused: {}", error.message))?;
        let created_source = created["source"].as_str().ok_or("no source")?;
        let hash = created["hash"].as_str().ok_or("no hash")?;
        let updated = harness
            .call(
                "vault.section_update",
                json!({"path": "public/a.md", "hash": hash, "section": "public/a.md#two", "body": "last"}),
            )
            .map_err(|error| format!("section update refused: {}", error.message))?;
        let boundary = created_source.find("## Two").ok_or("no heading")?;
        let expected = format!("{}## Two\r\nlast", &created_source[..boundary]);
        assert_eq!(updated["source"], expected);
        assert!(
            expected.starts_with(&created_source[..boundary]),
            "a byte before the section moved: {expected:?}"
        );
        assert_eq!(
            fs::read_to_string(vault_root.join("public/a.md"))?,
            expected
        );
        Ok(())
    }

    #[test]
    fn every_vault_capability_documents_itself() -> Result<(), Box<dyn Error>> {
        let violations: Vec<String> = schemas()?
            .iter()
            .flat_map(automata_bridge::schema::documentation_violations)
            .collect();
        assert!(
            violations.is_empty(),
            "vault capability documentation gaps:\n{}",
            violations.join("\n")
        );
        Ok(())
    }
}
