//! The addon registry file: the pins, and what state each addon is in.
//!
//! The file is the registry's durable half. Every installed addon has exactly
//! one `[addon.<id>]` table, and that table is its pin: the version it was
//! installed at, the SHA-256 of the bytes that were reviewed, and the state it
//! is in.
//!
//! ```toml
//! version = 1
//!
//! [addon.build-log-triage]
//! version = "0.1.0"
//! digest = "sha256:..."
//! state = "enabled"
//! ```
//!
//! # An unpinned addon is refused
//!
//! An addon directory under the marker with no table here is a refusal, not a
//! discovery: an addon that appears without a pin is an addon nobody reviewed,
//! and the difference between "dropped into the tree" and "installed" has to be
//! visible in a diff. A table here with no directory is a refusal too, because
//! a pin that names nothing is a promise the tree cannot keep.
//!
//! # The load order is not in this file
//!
//! Order is a function of the pins and the `requires` edges, so it is computed
//! every time it is asked for and never stored - the same rule the board
//! follows for readiness, and for the same reason: a recorded derived value is
//! a value that goes stale the moment its inputs move, and a stale lockfile
//! refuses a tree that is correct. [`Registry::activation_order`] answers it.
//!
//! # State
//!
//! | state | loaded | what it means |
//! |---|---|---|
//! | `enabled` | yes | the addon is part of this session |
//! | `disabled` | no | the operator turned it off; no capability of its is in the grant set |
//! | `failed` | no | it failed to load, and `reason` says how; it stays pinned so the failure is visible in a diff |
//!
//! A `failed` addon must carry `reason`, and any other state must not: a reason
//! attached to a healthy addon is a comment that will be read as a diagnosis.
//!
//! # There is no URL in this file
//!
//! No key here names a remote, and none may be added: no layer fetches code at
//! run time (ADR-0003 rule 3). An addon is vendored under the marker's
//! `addons/<id>/` in git, and the pin is what makes the vendored copy
//! reviewable.
//!
//! [`Registry::activation_order`]: crate::replen_addons::Registry::activation_order

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;
use serde::Serialize;
use toml::{Table, Value};

use crate::replen_addons::error::AddonError;
use crate::replen_addons::manifest::{AddonName, version_shape};
use crate::replen_addons::sha256::Digest;

/// The registry file, relative to the workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path; this is still the one
/// spelling of the registry file.
#[must_use]
pub fn registry_file() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("addons.toml")
}

/// The registry format version this build reads and writes.
pub const FORMAT_VERSION: u32 = 1;

/// The keys the document may have at its top level.
const KEYS: [&str; 2] = ["version", "addon"];

/// The keys one `[addon.<id>]` table may have.
const PIN_KEYS: [&str; 4] = ["version", "digest", "state", "reason"];

/// Whether an installed addon is loaded.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// Part of this session: loaded, and its capabilities are in the grant set.
    Enabled,
    /// Turned off by the operator. Not loaded, and not in the grant set.
    Disabled,
    /// It failed to load. Not loaded, and `reason` says how.
    Failed,
}

impl State {
    /// Every state, in declaration order.
    pub const ALL: &'static [Self] = &[Self::Enabled, Self::Disabled, Self::Failed];

    /// The text the file writes.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::Failed => "failed",
        }
    }

    /// Read a tag back.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "enabled" => Some(Self::Enabled),
            "disabled" => Some(Self::Disabled),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    /// Whether an addon in this state is loaded.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

impl core::fmt::Display for State {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.tag())
    }
}

/// One addon's pin: what was installed, at which version, in which state.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Pin {
    id: AddonName,
    version: String,
    digest: Digest,
    state: State,
    reason: Option<String>,
}

impl Pin {
    /// The addon.
    #[must_use]
    pub const fn id(&self) -> &AddonName {
        &self.id
    }

    /// The version that was pinned.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The content hash that was pinned.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// The state it is in.
    #[must_use]
    pub const fn state(&self) -> State {
        self.state
    }

    /// Why it failed, when it did.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// The same pin in another state, with the reason that state demands.
    #[must_use]
    pub fn with_state(&self, state: State, reason: Option<&str>) -> Self {
        Self {
            state,
            reason: reason.map(str::to_owned),
            ..self.clone()
        }
    }
}

/// The pins: every addon the workspace has installed.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Lockfile {
    pins: BTreeMap<AddonName, Pin>,
}

impl Lockfile {
    /// An empty lockfile: nothing installed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Read a lockfile from text.
    ///
    /// # Errors
    ///
    /// Returns [`AddonError::Syntax`] when `text` is not TOML, and
    /// [`AddonError::Invalid`] when a top-level key is not one the registry
    /// declares, when `version` is missing, is not an integer or is not the
    /// format this build reads, when `addon` is not a table, when an addon name
    /// is not a slug, or when a pin is malformed: an unknown pin key, a missing
    /// or mistyped `version`, `digest` or `reason`, a mistyped `state`, an empty
    /// `reason`, or a `reason` that disagrees with the state.
    pub fn parse(path: &Path, text: &str) -> Result<Self, AddonError> {
        let table = text.parse::<Table>().map_err(|error| AddonError::Syntax {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        for key in table.keys() {
            if !KEYS.contains(&key.as_str()) {
                return Err(AddonError::Invalid {
                    path: path.to_path_buf(),
                    key: key.clone(),
                    reason: format!(
                        "it is not a key the registry declares; the keys are {}",
                        KEYS.join(", ")
                    ),
                });
            }
        }
        match table.get("version") {
            Some(Value::Integer(version)) if *version == i64::from(FORMAT_VERSION) => {}
            Some(Value::Integer(version)) => {
                return Err(AddonError::Invalid {
                    path: path.to_path_buf(),
                    key: String::from("version"),
                    reason: format!(
                        "the file declares format {version}; this build reads {FORMAT_VERSION}"
                    ),
                });
            }
            Some(other) => {
                return Err(AddonError::Invalid {
                    path: path.to_path_buf(),
                    key: String::from("version"),
                    reason: format!(
                        "it is {}; a registry format version is an integer",
                        describe(other)
                    ),
                });
            }
            None => {
                return Err(AddonError::Invalid {
                    path: path.to_path_buf(),
                    key: String::from("version"),
                    reason: format!(
                        "it is required; the file starts with `version = {FORMAT_VERSION}`"
                    ),
                });
            }
        }

        let mut pins = BTreeMap::new();
        if let Some(value) = table.get("addon") {
            let Some(declared) = value.as_table() else {
                return Err(AddonError::Invalid {
                    path: path.to_path_buf(),
                    key: String::from("addon"),
                    reason: format!("it is {}; it must be a table of addons", describe(value)),
                });
            };
            for (spelling, value) in declared {
                let id = AddonName::parse(spelling).map_err(|reason| AddonError::Invalid {
                    path: path.to_path_buf(),
                    key: format!("addon.{spelling}"),
                    reason,
                })?;
                let pin = read_pin(path, &id, value)?;
                pins.insert(id, pin);
            }
        }
        Ok(Self { pins })
    }

    /// Read the registry file under `root`.
    ///
    /// A workspace with no such file has no addons: the file appears the first
    /// time one is installed. That is not the same as a file that is empty,
    /// which is a registry somebody deliberately cleared.
    ///
    /// # Errors
    ///
    /// Returns [`AddonError::Read`] when the file exists and cannot be read, and
    /// every refusal [`Lockfile::parse`] makes for the text it read. A missing
    /// file is not an error.
    pub fn load(root: &Path) -> Result<Self, AddonError> {
        let path = root.join(registry_file());
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse(&path, &text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::new()),
            Err(source) => Err(AddonError::Read { path, source }),
        }
    }

    /// Render the file this module reads back.
    ///
    /// Sorted by id and with no derived value in it, so rendering the same
    /// lockfile twice is byte-identical and a diff shows only what changed.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = header();
        let _ = writeln!(out, "version = {FORMAT_VERSION}");
        for pin in self.pins.values() {
            out.push('\n');
            let _ = writeln!(out, "[addon.{}]", pin.id);
            let _ = writeln!(out, "version = {}", quote(&pin.version));
            let _ = writeln!(out, "digest = {}", quote(&pin.digest.to_string()));
            let _ = writeln!(out, "state = {}", quote(pin.state.tag()));
            if let Some(reason) = &pin.reason {
                let _ = writeln!(out, "reason = {}", quote(reason));
            }
        }
        out
    }

    /// Write the rendered file under `root`.
    ///
    /// The bytes land in a sibling staging file and are renamed over the pin, so
    /// the pin is the old one or the new one and never a truncated half of the
    /// new one. A plain `fs::write` truncates in place, and a failure part-way -
    /// a full disk is the one that happens - leaves a file that no longer
    /// parses, which refuses the whole workspace at the next load. That is the
    /// state [`Registry::remove`](crate::replen_addons::Registry::remove) renames a directory
    /// back to avoid, so the write it reverts to must not create it.
    ///
    /// # Errors
    ///
    /// Returns [`AddonError::Write`] when the parent directory cannot be
    /// created, the staging file cannot be written, or the rename over the pin
    /// fails. A failed write leaves the previous pin in place.
    pub fn write(&self, root: &Path) -> Result<(), AddonError> {
        let path = root.join(registry_file());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| AddonError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        // The pin -> `addons.toml.new`, a sibling because a rename
        // across filesystems is a copy. One fixed name, so a failed write leaves
        // at most one staging file and the next write overwrites it; the reader
        // opens the pin and never this.
        let staging = path.with_extension("toml.new");
        fs::write(&staging, self.render()).map_err(|source| AddonError::Write {
            path: staging.clone(),
            source,
        })?;
        fs::rename(&staging, &path).map_err(|source| AddonError::Write { path, source })
    }

    /// Every pin, in id order.
    pub fn pins(&self) -> impl Iterator<Item = &Pin> {
        self.pins.values()
    }

    /// The pin for `id`.
    #[must_use]
    pub fn pin(&self, id: &AddonName) -> Option<&Pin> {
        self.pins.get(id)
    }

    /// How many addons are pinned.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pins.len()
    }

    /// Whether nothing is pinned.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pins.is_empty()
    }

    /// Pin an addon, replacing any pin it already had.
    pub fn insert(&mut self, pin: Pin) {
        self.pins.insert(pin.id.clone(), pin);
    }

    /// Drop a pin.
    pub fn remove(&mut self, id: &AddonName) -> Option<Pin> {
        self.pins.remove(id)
    }

    /// The ids of the addons in `state`, in id order.
    #[must_use]
    pub fn with_state(&self, state: State) -> Vec<&AddonName> {
        self.pins
            .values()
            .filter(|pin| pin.state == state)
            .map(Pin::id)
            .collect()
    }
}

/// A pin, built by the registry when an addon is installed or reloaded.
///
/// There is no public constructor taking a digest *string*: a pin is made from
/// a [`Digest`], which is made from bytes, so there is no path from "a hash
/// somebody typed" to "a pin".
impl Pin {
    /// A pin of `digest` at `version`, in `state`.
    ///
    /// `reason` is the failure, and only a [`State::Failed`] pin may carry one:
    /// the lockfile reader refuses the other combinations, so the same rule
    /// holds for a pin built here and a pin read from the file.
    #[must_use]
    pub const fn new(
        id: AddonName,
        version: String,
        digest: Digest,
        state: State,
        reason: Option<String>,
    ) -> Self {
        Self {
            id,
            version,
            digest,
            state,
            reason,
        }
    }
}

/// The comment block a rendered file starts with.
///
/// A function rather than a constant because the marker's name is formatted
/// into it: the shipped registry's prose moves with the constant, and the bytes
/// it renders are the bytes this function produces.
fn header() -> String {
    format!(
        "\
# The addon registry.
#
# One [addon.<id>] table per installed addon, and that table is its pin: the
# version it was installed at, the SHA-256 of its manifest and entry, and the
# state it is in. `{WORKSPACE_MARKER}/addons/<id>/addon.toml` is the declaration; this file is
# what makes the declaration trustworthy, because a copy that changes without
# the pin changing is refused at load.
#
#   state = \"enabled\"    loaded, and its capabilities are in the grant set
#   state = \"disabled\"   not loaded, and its capabilities leave the grant set
#   state = \"failed\"     not loaded; `reason` says how it failed
#
# The grant set is the union of the enabled addons' capabilities. No consumer
# reads it yet: the permission broker exists (F0.12) and reads no addon
# capability, and the addon host (X7.3) is the caller that will hand this set
# to it.
#
# The load order is not here on purpose: it is a function of these pins and the
# `requires` edges, computed every time it is asked for. A recorded derived
# value goes stale the moment its inputs move. `replen addons list` prints it.
#
# No key in this file names a remote, and none may be added. An addon is
# vendored under {WORKSPACE_MARKER}/addons/ in git and pinned here; nothing fetches code at run
# time (ADR-0003 rule 3). Written by `replen addons install` and `replen addons
# remove`; read by `crates/replen-addons/src/lockfile.rs`.

"
    )
}

/// Render one string as a TOML basic string.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// The name a value has, for a type refusal that says what was found.
const fn describe(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "a string",
        Value::Integer(_) => "an integer",
        Value::Float(_) => "a float",
        Value::Boolean(_) => "a boolean",
        Value::Datetime(_) => "a datetime",
        Value::Array(_) => "an array",
        Value::Table(_) => "a table",
    }
}

/// The refusal a malformed key inside one `[addon.<id>]` table produces.
fn pin_invalid(path: &Path, id: &AddonName, key: &str, reason: String) -> AddonError {
    AddonError::Invalid {
        path: path.to_path_buf(),
        key: format!("addon.{id}.{key}"),
        reason,
    }
}

/// Read a pin's `version`, and check its shape.
fn read_version(path: &Path, id: &AddonName, table: &Table) -> Result<String, AddonError> {
    let version = match table.get("version") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => {
            return Err(pin_invalid(
                path,
                id,
                "version",
                format!("it is {}; it must be a string", describe(other)),
            ));
        }
        None => {
            return Err(pin_invalid(
                path,
                id,
                "version",
                String::from("it is required"),
            ));
        }
    };
    version_shape(&version).map_err(|reason| pin_invalid(path, id, "version", reason))?;
    Ok(version)
}

/// Read a pin's `digest`, which is `sha256:` and sixty-four hex digits.
fn read_digest(path: &Path, id: &AddonName, table: &Table) -> Result<Digest, AddonError> {
    match table.get("digest") {
        Some(Value::String(text)) => Digest::parse(text).ok_or_else(|| {
            pin_invalid(
                path,
                id,
                "digest",
                format!(
                    "`{text}` is not a content pin; a pin is `sha256:` and sixty-four lowercase \
                     hex digits"
                ),
            )
        }),
        Some(other) => Err(pin_invalid(
            path,
            id,
            "digest",
            format!("it is {}; it must be a string", describe(other)),
        )),
        None => Err(pin_invalid(
            path,
            id,
            "digest",
            String::from("it is required; a pin without a hash pins nothing"),
        )),
    }
}

/// Read a pin's `state`, which defaults to [`State::Enabled`].
fn read_state(path: &Path, id: &AddonName, table: &Table) -> Result<State, AddonError> {
    match table.get("state") {
        Some(Value::String(text)) => State::parse(text).ok_or_else(|| {
            pin_invalid(
                path,
                id,
                "state",
                format!(
                    "`{text}` is not a state; the states are {}",
                    State::ALL
                        .iter()
                        .map(|state| state.tag())
                        .collect::<Vec<&str>>()
                        .join(", ")
                ),
            )
        }),
        Some(other) => Err(pin_invalid(
            path,
            id,
            "state",
            format!("it is {}; it must be a string", describe(other)),
        )),
        None => Ok(State::Enabled),
    }
}

/// Read a pin's `reason`, refusing an empty one.
fn read_reason(path: &Path, id: &AddonName, table: &Table) -> Result<Option<String>, AddonError> {
    match table.get("reason") {
        Some(Value::String(text)) if text.trim().is_empty() => Err(pin_invalid(
            path,
            id,
            "reason",
            String::from("it is empty; leave the key out instead"),
        )),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(pin_invalid(
            path,
            id,
            "reason",
            format!("it is {}; it must be a string", describe(other)),
        )),
        None => Ok(None),
    }
}

/// Refuse a `reason` that disagrees with the state it was read with.
fn check_reason(
    path: &Path,
    id: &AddonName,
    state: State,
    reason: Option<&str>,
) -> Result<(), AddonError> {
    match (state, reason) {
        (State::Failed, None) => Err(pin_invalid(
            path,
            id,
            "reason",
            String::from(
                "it is required when `state = \"failed\"`; a failure with no reason is a state nobody can act on",
            ),
        )),
        (State::Enabled | State::Disabled, Some(_)) => Err(pin_invalid(
            path,
            id,
            "reason",
            format!("it is only read when `state = \"failed\"`, and this addon is {state}"),
        )),
        _ => Ok(()),
    }
}

/// Read one `[addon.<id>]` table.
fn read_pin(path: &Path, id: &AddonName, value: &Value) -> Result<Pin, AddonError> {
    let Some(table) = value.as_table() else {
        return Err(AddonError::Invalid {
            path: path.to_path_buf(),
            key: format!("addon.{id}"),
            reason: format!("it is {}; a pin is a table", describe(value)),
        });
    };
    for key in table.keys() {
        if !PIN_KEYS.contains(&key.as_str()) {
            return Err(pin_invalid(
                path,
                id,
                key,
                format!(
                    "it is not a key a pin declares; the keys are {}",
                    PIN_KEYS.join(", ")
                ),
            ));
        }
    }

    let version = read_version(path, id, table)?;
    let digest = read_digest(path, id, table)?;
    let state = read_state(path, id, table)?;
    let reason = read_reason(path, id, table)?;
    check_reason(path, id, state, reason.as_deref())?;

    Ok(Pin {
        id: id.clone(),
        version,
        digest,
        state,
        reason,
    })
}

/// Where a pin lives, for a refusal that came from the registry file.
#[must_use]
pub fn registry_path(root: &Path) -> PathBuf {
    root.join(registry_file())
}

#[cfg(test)]
mod tests {
    use super::{FORMAT_VERSION, Lockfile, State, registry_file};
    use crate::replen_addons::error::AddonError;
    use crate::replen_addons::manifest::AddonName;
    use crate::replen_addons::sha256::Digest;
    use std::path::Path;

    fn path() -> std::path::PathBuf {
        Path::new("/tmp/opencode/replen-addons-no-such-directory/addons.toml").to_path_buf()
    }

    const DOCUMENT: &str = "\
version = 1

[addon.build-log-triage]
version = \"0.1.0\"
digest = \"sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\"
state = \"enabled\"
";

    #[test]
    fn a_pin_is_read() {
        let Ok(lock) = Lockfile::parse(Path::new("addons.toml"), DOCUMENT) else {
            panic!("the document was refused");
        };
        assert_eq!(lock.len(), 1);
        let Ok(id) = AddonName::parse("build-log-triage") else {
            panic!("the id was refused");
        };
        let Some(pin) = lock.pin(&id) else {
            panic!("the pin is missing");
        };
        assert_eq!(pin.version(), "0.1.0");
        assert_eq!(pin.state(), State::Enabled);
        assert_eq!(pin.reason(), None);
        assert_eq!(
            pin.digest(),
            Digest::of(b""),
            "the empty-string vector is the pin this document names"
        );
    }

    #[test]
    fn an_unknown_key_is_refused_by_file_and_key() {
        // The top-level key has to go above the first table: a key written after
        // `[addon.x]` belongs to that table, which is the second case below.
        let text = DOCUMENT.replace("version = 1\n", "version = 1\ncolour = \"red\"\n");
        let error = Lockfile::parse(&path(), &text);
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("an unknown key was accepted"),
        };
        assert!(message.contains("key `colour`"), "{message}");
        assert!(message.contains("addons.toml"), "{message}");

        let text = DOCUMENT.replace(
            "state = \"enabled\"",
            "state = \"enabled\"\ncolour = \"red\"",
        );
        let error = Lockfile::parse(&path(), &text);
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("an unknown pin key was accepted"),
        };
        assert!(
            message.contains("key `addon.build-log-triage.colour`"),
            "{message}"
        );
    }

    #[test]
    fn a_digest_that_is_not_a_pin_is_refused() {
        let text = DOCUMENT.replace(
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "not-a-hash",
        );
        let error = Lockfile::parse(&path(), &text);
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a non-hash digest was accepted"),
        };
        assert!(
            message.contains("key `addon.build-log-triage.digest`"),
            "{message}"
        );
    }

    #[test]
    fn a_pin_without_a_digest_pins_nothing() {
        let text = DOCUMENT.replace(
            "digest = \"sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\"\n",
            "",
        );
        let error = Lockfile::parse(&path(), &text);
        let message = match error {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a pin without a digest was accepted"),
        };
        assert!(
            message.contains("key `addon.build-log-triage.digest`"),
            "{message}"
        );
    }

    #[test]
    fn a_failed_addon_must_say_how_it_failed() {
        let failed = DOCUMENT.replace("state = \"enabled\"", "state = \"failed\"");
        assert!(Lockfile::parse(&path(), &failed).is_err());

        let with_reason = format!("{failed}reason = \"the component trapped at load\"\n");
        assert!(Lockfile::parse(&path(), &with_reason).is_ok());

        let healthy_with_reason = format!("{DOCUMENT}reason = \"why\"\n");
        assert!(Lockfile::parse(&path(), &healthy_with_reason).is_err());
    }

    #[test]
    fn a_format_this_build_does_not_read_is_refused() {
        for text in [
            String::from("addon = {}\n"),
            format!("version = {}\n", FORMAT_VERSION + 1),
            String::from("version = \"1\"\n"),
        ] {
            assert!(
                Lockfile::parse(&path(), &text).is_err(),
                "`{text}` was accepted"
            );
        }
    }

    #[test]
    fn rendering_is_a_fixed_point() {
        let Ok(lock) = Lockfile::parse(Path::new("addons.toml"), DOCUMENT) else {
            panic!("the document was refused");
        };
        let first = lock.render();
        let Ok(again) = Lockfile::parse(Path::new("addons.toml"), &first) else {
            panic!("the rendered file was refused");
        };
        assert_eq!(first, again.render(), "rendering is not a fixed point");
        assert!(first.contains("[addon.build-log-triage]"), "{first}");
    }

    #[test]
    fn a_state_round_trips_and_only_one_is_active() {
        for state in State::ALL {
            assert_eq!(State::parse(state.tag()), Some(*state));
            assert_eq!(state.is_active(), *state == State::Enabled);
        }
        for tag in ["on", "Enabled", ""] {
            assert_eq!(State::parse(tag), None, "`{tag}` was accepted");
        }
    }

    #[test]
    fn a_malformed_pin_is_reported_as_an_invalid_file() {
        let text = DOCUMENT.replace("version = \"0.1.0\"", "version = \"one\"");
        assert!(matches!(
            Lockfile::parse(&path(), &text),
            Err(AddonError::Invalid { .. })
        ));
    }

    #[test]
    fn a_pin_write_is_a_rename_and_a_refused_one_changes_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::replen_testkit::TempDir;
        use std::fs;
        use std::os::unix::fs::PermissionsExt as _;

        let root = TempDir::new("addons-lock-write")?;
        let Ok(lock) = Lockfile::parse(Path::new("addons.toml"), DOCUMENT) else {
            panic!("the document was refused");
        };
        lock.write(root.path())?;

        let pin = root.path().join(registry_file());
        assert_eq!(fs::read_to_string(&pin)?, lock.render());
        // The bytes were renamed into place, so nothing is staged beside them.
        let staging = registry_file().with_extension("toml.new");
        assert!(!root.path().join(staging).exists());

        // A write that cannot land leaves the pin it was going to replace: the
        // reader still parses it and it still says what it said. Truncating in
        // place is the failure this rules out, because a half-written registry
        // refuses the whole workspace at the next load.
        let ai = root.path().join(crate::replen_core::WORKSPACE_MARKER);
        fs::set_permissions(&ai, fs::Permissions::from_mode(0o555))?;
        let refused = Lockfile::new().write(root.path());
        fs::set_permissions(&ai, fs::Permissions::from_mode(0o755))?;
        assert!(
            refused.is_err(),
            "a write into a read-only directory reported success"
        );
        let after = fs::read_to_string(&pin)?;
        assert_eq!(after, lock.render(), "the pin moved under a failed write");
        assert!(Lockfile::parse(&pin, &after).is_ok());
        Ok(())
    }
}
