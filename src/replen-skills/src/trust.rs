//! The material a skill is trusted on: bytes, signature, permissions, clean room.
//!
//! A skill moves through [`crate::replen_skills::lifecycle`] states, and the one state the
//! harness acts on is `active`. What makes an `active` skill different from a
//! directory that happens to parse is not the state name: it is the material
//! recorded when the state was earned. This module is that material, and it has
//! four parts because four different questions have to be answered before a
//! skill's code may run:
//!
//! | part | the question |
//! |---|---|
//! | [`files`](TrustMaterial::files) | are these the bytes a reviewer approved? |
//! | [`signature`](TrustMaterial::signature) | who vouched for them, if anyone? |
//! | [`permissions`](TrustMaterial::permissions) | what does the declaration say it may touch? |
//! | [`clean_room`](TrustMaterial::clean_room) | did it work without the session that wrote it? |
//!
//! # A hash is per file, over the whole vendored directory
//!
//! [`TrustMaterial::of`] walks the skill's directory and hashes every regular
//! file with BLAKE3. The keys are relative paths, so a record written in one
//! checkout reads in another, and the map is ordered, so the digest is the same
//! on every host. A symbolic link is refused rather than followed: a skill is
//! vendored and pinned (`manifest::resolve_module` says the same thing about a
//! module), and a link is not a vendored file.
//!
//! The material carries one digest over the canonical JSON of all four parts.
//! Two materials that agree on the digest agree on every byte of the record,
//! which is what lets [`crate::replen_skills::lifecycle`] put one string in the journal and
//! still prove the whole record on read.
//!
//! # A signature is recorded, not verified here
//!
//! There is no key registry in this tree: no owner key, no key directory, no
//! revocation list. Inventing one here would be a second trust root, and
//! checking a signature against a key the same record supplies verifies
//! nothing. So [`Signature`] is recorded as material and exported with the
//! skill; [`TrustMaterial::verify`] proves the bytes and the declaration, and
//! never claims more than that. A public promotion is the one place a signature
//! is required ([`crate::replen_skills::lifecycle::Export`]), because an export needs a
//! vouching identity even when this build cannot check it.
//!
//! # Permissions are a declaration, and containment is computed from it
//!
//! [`PermissionManifest`] is the `[permissions]` table as the trust record keeps
//! it. [`PermissionManifest::covers`] answers whether a path is inside both the
//! skill's directory and a grant that allows the access. A grant that climbs out
//! of the directory (`read:../elsewhere`) or names an absolute path therefore
//! covers nothing: the skill's root is the outer bound, and a declaration cannot
//! widen it. That is the same rule `SPEC.md` section 5 states for every layer -
//! a higher layer never widens a lower one - applied to the smallest layer of
//! all.
//!
//! # The clean room is a result, not a promise
//!
//! [`CleanRoom`] is the outcome of [`crate::replen_skills::cleanroom`]'s run, or the fact that
//! it did not run. A suite of zero tests is not a pass (`RoomReport::is_clean`
//! already refuses it), and `not-run` is a distinct value rather than a third
//! kind of failure so that a promotion can require the pass instead of treating
//! silence as success.

use core::fmt;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::replen_events::json::Json;

use crate::replen_skills::cleanroom::RoomReport;
use crate::replen_skills::lifecycle::LifecycleError;
use crate::replen_skills::schema::{Access, Permissions, Skill, SkillName};

/// The first line of a trust-material file.
pub const MATERIAL_FORMAT: &str = "replen-skill-trust 1";

/// Whether a skill's Python may be installed.
///
/// It has three states, and only one of them is evidence: [`CleanRoom::Passed`]
/// is a room that ran at least one test and every result passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanRoom {
    /// The room was not run. This is not a failure and it is not a pass.
    NotRun,
    /// Every test and configured linter passed.
    Passed,
    /// The room ran and something did not pass.
    Failed {
        /// The first non-passing result, as `name: refusal`.
        refusal: String,
    },
}

impl CleanRoom {
    /// The wire form: `not-run`, `passed` or `failed`.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::NotRun => "not-run",
            Self::Passed => "passed",
            Self::Failed { .. } => "failed",
        }
    }

    /// The first refusal, when the room failed.
    #[must_use]
    pub fn refusal(&self) -> Option<&str> {
        match self {
            Self::Failed { refusal } => Some(refusal),
            Self::NotRun | Self::Passed => None,
        }
    }

    /// Whether a room ran and everything passed.
    #[must_use]
    pub const fn is_passed(&self) -> bool {
        matches!(self, Self::Passed)
    }

    /// The result a report records.
    ///
    /// The refusal is the first non-passing result's name and message, so an
    /// operator reading the record knows which test to rerun. A report that is
    /// not clean always has one: a suite of zero tests is refused by
    /// `RoomReport::is_clean`, and this function names that case rather than
    /// inventing a passing suite.
    #[must_use]
    pub fn from_report(report: &RoomReport) -> Self {
        if report.is_clean() {
            return Self::Passed;
        }
        report
            .results()
            .find(|result| !result.is_passed())
            .map_or_else(
                || Self::Failed {
                    refusal: String::from("the room collected no test to run"),
                },
                |result| Self::Failed {
                    refusal: format!("{}: {}", result.name(), result.message()),
                },
            )
    }
}

/// An identity that vouched for a skill's bytes.
///
/// The record keeps the algorithm, the signer and the value. This build does
/// not verify it: see the module documentation for why a key registry is not
/// invented here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    algorithm: String,
    signer: String,
    value: String,
}

impl Signature {
    /// Record a signature.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::EmptySignature`] when any of the three parts is empty;
    /// a signature with no signer vouches for nothing.
    pub fn new(
        algorithm: impl Into<String>,
        signer: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, LifecycleError> {
        let algorithm = algorithm.into();
        let signer = signer.into();
        let value = value.into();
        for (field, text) in [
            ("algorithm", algorithm.as_str()),
            ("signer", signer.as_str()),
            ("value", value.as_str()),
        ] {
            if text.trim().is_empty() {
                return Err(LifecycleError::EmptySignature { field });
            }
        }
        Ok(Self {
            algorithm,
            signer,
            value,
        })
    }

    /// The signing algorithm, as the signer spells it.
    #[must_use]
    pub fn algorithm(&self) -> &str {
        &self.algorithm
    }

    /// Who signed.
    #[must_use]
    pub fn signer(&self) -> &str {
        &self.signer
    }

    /// The signature value.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// The `[permissions]` table as the trust record keeps it.
///
/// It is the declaration, never a grant: what a running skill gets is the
/// intersection of this and the calling agent's profile. The only thing this
/// type computes is containment - whether a path lies under a declared grant
/// *and* under the skill's own directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionManifest {
    filesystem: Vec<String>,
    network: bool,
    subprocess: bool,
}

impl PermissionManifest {
    /// The manifest a declaration describes.
    #[must_use]
    pub fn from_permissions(permissions: &Permissions) -> Self {
        Self {
            filesystem: permissions
                .filesystem()
                .iter()
                .map(ToString::to_string)
                .collect(),
            network: permissions.network(),
            subprocess: permissions.subprocess(),
        }
    }

    /// The declared filesystem grants, in declaration order, as `read:<path>`.
    #[must_use]
    pub fn filesystem(&self) -> &[String] {
        &self.filesystem
    }

    /// Whether the declaration asks for network access.
    #[must_use]
    pub const fn network(&self) -> bool {
        self.network
    }

    /// Whether the declaration asks to spawn processes.
    #[must_use]
    pub const fn subprocess(&self) -> bool {
        self.subprocess
    }

    /// Whether `candidate` is inside `root` and inside a grant that allows
    /// `access`.
    ///
    /// Both sides are compared lexically after `.` and `..` are resolved, so a
    /// path that climbs out of the root is refused even when the climb lands
    /// back inside a symlinked name. `root` is the skill's directory; a grant
    /// that resolves outside it covers nothing, which is what stops a
    /// declaration from widening the layer above it.
    #[must_use]
    pub fn covers(&self, root: &Path, candidate: &Path, access: Access) -> bool {
        let Some(root) = normalize(root) else {
            return false;
        };
        let Some(candidate) = normalize(candidate) else {
            return false;
        };
        if !candidate.starts_with(&root) || candidate == root {
            return false;
        }
        self.filesystem.iter().any(|grant| {
            let Some((declared, path)) = grant.split_once(':') else {
                return false;
            };
            let granted = match declared {
                "read" => Access::Read,
                "write" => Access::Write,
                _ => return false,
            };
            if granted == Access::Read && access == Access::Write {
                return false;
            }
            let Some(grant_path) = normalize(&root.join(path)) else {
                return false;
            };
            grant_path.starts_with(&root) && candidate.starts_with(&grant_path)
        })
    }
}

/// Everything a skill is trusted on, and the digest that names it.
///
/// Built by [`TrustMaterial::of`] from an installed [`Skill`], extended with the
/// signature and the clean-room result the caller has, and written beside the
/// lifecycle journal so a later process can verify the bytes it is about to
/// load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustMaterial {
    name: SkillName,
    version: String,
    files: BTreeMap<String, String>,
    signature: Option<Signature>,
    permissions: PermissionManifest,
    clean_room: CleanRoom,
    digest: String,
}

impl TrustMaterial {
    /// Hash every file under `skill`'s directory and record its declaration.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Read`] when a file cannot be read,
    /// [`LifecycleError::Symlink`] when the directory holds a link,
    /// [`LifecycleError::Utf8`] when a path is not UTF-8, and
    /// [`LifecycleError::Write`] never: this function only reads.
    pub fn of(skill: &Skill) -> Result<Self, LifecycleError> {
        let mut material = Self {
            name: skill.name().clone(),
            version: skill.version().to_owned(),
            files: hash_directory(skill.directory())?,
            signature: None,
            permissions: PermissionManifest::from_permissions(skill.permissions()),
            clean_room: CleanRoom::NotRun,
            digest: String::new(),
        };
        material.digest = material.computed_digest();
        Ok(material)
    }

    /// Record the clean-room result and reseal the digest.
    #[must_use]
    pub fn with_clean_room(mut self, clean_room: CleanRoom) -> Self {
        self.clean_room = clean_room;
        self.digest = self.computed_digest();
        self
    }

    /// Record a signature and reseal the digest.
    #[must_use]
    pub fn with_signature(mut self, signature: Signature) -> Self {
        self.signature = Some(signature);
        self.digest = self.computed_digest();
        self
    }

    /// The skill the material describes.
    #[must_use]
    pub const fn name(&self) -> &SkillName {
        &self.name
    }

    /// The declared version the material was taken at.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Relative path to BLAKE3 hex, ordered by path.
    #[must_use]
    pub const fn files(&self) -> &BTreeMap<String, String> {
        &self.files
    }

    /// The signature, when one was recorded.
    #[must_use]
    pub const fn signature(&self) -> Option<&Signature> {
        self.signature.as_ref()
    }

    /// The declared permissions.
    #[must_use]
    pub const fn permissions(&self) -> &PermissionManifest {
        &self.permissions
    }

    /// The clean-room result.
    #[must_use]
    pub const fn clean_room(&self) -> &CleanRoom {
        &self.clean_room
    }

    /// The digest over the whole record.
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Whether the skill on disk is still the skill this record describes.
    ///
    /// It compares the name, the version, every file and the declared
    /// permissions. The signature and the clean-room result are not recomputed:
    /// neither can be derived from the directory, and pretending a stored pass
    /// is a fresh pass would be a second, weaker claim.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::MaterialStale`] naming the first difference when the
    /// bytes or the declaration changed, and the same errors as
    /// [`TrustMaterial::of`] when the directory cannot be read.
    pub fn verify(&self, skill: &Skill) -> Result<(), LifecycleError> {
        let fresh = Self::of(skill)?;
        if fresh.name != self.name {
            return Err(stale(
                &self.name,
                format!(
                    "the record is for `{}` but the skill is `{}`",
                    self.name, fresh.name
                ),
            ));
        }
        if fresh.version != self.version {
            return Err(stale(
                &self.name,
                format!(
                    "the record is for version `{}`, the declaration says `{}`",
                    self.version, fresh.version
                ),
            ));
        }
        if fresh.permissions != self.permissions {
            return Err(stale(
                &self.name,
                String::from("the `[permissions]` table changed"),
            ));
        }
        for (path, recorded) in &self.files {
            match fresh.files.get(path) {
                Some(actual) if actual == recorded => {}
                Some(actual) => {
                    return Err(stale(
                        &self.name,
                        format!("`{path}` hashes to `{actual}`, the record says `{recorded}`"),
                    ));
                }
                None => {
                    return Err(stale(
                        &self.name,
                        format!("`{path}` is recorded but the skill no longer ships it"),
                    ));
                }
            }
        }
        if let Some(added) = fresh
            .files
            .keys()
            .find(|path| !self.files.contains_key(*path))
        {
            return Err(stale(
                &self.name,
                format!("`{added}` is in the skill but not in the record"),
            ));
        }
        Ok(())
    }

    /// The record as the bytes written to disk.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Material`] when the record cannot be rendered; the
    /// failure is a bug in this module rather than in a caller's input.
    pub fn to_bytes(&self) -> Result<String, LifecycleError> {
        let path = PathBuf::from(format!("{}.toml", self.name.as_str()));
        let mut root = toml::Table::new();
        root.insert(
            String::from("format"),
            toml::Value::String(String::from(MATERIAL_FORMAT)),
        );
        root.insert(
            String::from("name"),
            toml::Value::String(self.name.to_string()),
        );
        root.insert(
            String::from("version"),
            toml::Value::String(self.version.clone()),
        );
        root.insert(
            String::from("digest"),
            toml::Value::String(self.digest.clone()),
        );

        let mut files = toml::Table::new();
        for (relative, hash) in &self.files {
            files.insert(relative.clone(), toml::Value::String(hash.clone()));
        }
        root.insert(String::from("files"), toml::Value::Table(files));

        let mut permissions = toml::Table::new();
        permissions.insert(
            String::from("filesystem"),
            toml::Value::Array(
                self.permissions
                    .filesystem
                    .iter()
                    .map(|grant| toml::Value::String(grant.clone()))
                    .collect(),
            ),
        );
        permissions.insert(
            String::from("network"),
            toml::Value::Boolean(self.permissions.network),
        );
        permissions.insert(
            String::from("subprocess"),
            toml::Value::Boolean(self.permissions.subprocess),
        );
        root.insert(String::from("permissions"), toml::Value::Table(permissions));

        let mut clean_room = toml::Table::new();
        clean_room.insert(
            String::from("status"),
            toml::Value::String(self.clean_room.as_str().to_owned()),
        );
        if let Some(refusal) = self.clean_room.refusal() {
            clean_room.insert(
                String::from("refusal"),
                toml::Value::String(refusal.to_owned()),
            );
        }
        root.insert(String::from("cleanroom"), toml::Value::Table(clean_room));

        if let Some(signature) = &self.signature {
            let mut table = toml::Table::new();
            table.insert(
                String::from("algorithm"),
                toml::Value::String(signature.algorithm.clone()),
            );
            table.insert(
                String::from("signer"),
                toml::Value::String(signature.signer.clone()),
            );
            table.insert(
                String::from("value"),
                toml::Value::String(signature.value.clone()),
            );
            root.insert(String::from("signature"), toml::Value::Table(table));
        }

        toml::to_string(&root).map_err(|error| LifecycleError::Material {
            path,
            message: error.to_string(),
        })
    }

    /// Read a record, and refuse one whose digest does not match its contents.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Read`] when the file cannot be read,
    /// [`LifecycleError::Material`] when it is not valid TOML, is missing a
    /// field, or carries a digest that does not match the record, and
    /// [`LifecycleError::Name`] when the name is not a slug.
    pub fn parse(path: &Path) -> Result<Self, LifecycleError> {
        let text = fs::read_to_string(path).map_err(|source| LifecycleError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let table = text
            .parse::<toml::Table>()
            .map_err(|error| LifecycleError::Material {
                path: path.to_path_buf(),
                message: error.to_string(),
            })?;
        let field = |key: &str| -> Result<String, LifecycleError> {
            table
                .get(key)
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| LifecycleError::Material {
                    path: path.to_path_buf(),
                    message: format!("`{key}` is missing or is not a string"),
                })
        };
        if field("format")? != MATERIAL_FORMAT {
            return Err(LifecycleError::Material {
                path: path.to_path_buf(),
                message: format!("the format is not `{MATERIAL_FORMAT}`"),
            });
        }
        let name_text = field("name")?;
        let name = SkillName::parse(&name_text).map_err(|reason| LifecycleError::Name {
            text: name_text,
            reason,
        })?;
        let version = field("version")?;
        let digest = field("digest")?;
        let files = parse_files(&table, path)?;
        let permissions = parse_permissions(&table, path)?;
        let clean_room = parse_clean_room(&table, path)?;
        let signature = parse_signature(&table, path)?;

        let material = Self {
            name,
            version,
            files,
            signature,
            permissions,
            clean_room,
            digest: String::new(),
        };
        let computed = material.computed_digest();
        if computed != digest {
            return Err(LifecycleError::Material {
                path: path.to_path_buf(),
                message: format!(
                    "the record's digest is `{digest}` but its contents hash to `{computed}`"
                ),
            });
        }
        Ok(Self { digest, ..material })
    }

    /// Write the record, replacing any previous one.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Write`] when the file cannot be written and
    /// [`LifecycleError::Material`] when it cannot be rendered.
    pub fn write(&self, path: &Path) -> Result<(), LifecycleError> {
        let text = self.to_bytes()?;
        fs::write(path, text).map_err(|source| LifecycleError::Write {
            path: path.to_path_buf(),
            source,
        })
    }

    /// The digest over the canonical JSON of every part.
    fn computed_digest(&self) -> String {
        let files = Json::Object(
            self.files
                .iter()
                .map(|(path, hash)| (path.clone(), Json::text(hash)))
                .collect(),
        );
        let signature = self.signature.as_ref().map_or(Json::Null, |signature| {
            Json::object([
                ("algorithm", Json::text(signature.algorithm.as_str())),
                ("signer", Json::text(signature.signer.as_str())),
                ("value", Json::text(signature.value.as_str())),
            ])
        });
        let clean_room = Json::object([
            ("status", Json::text(self.clean_room.as_str())),
            (
                "refusal",
                self.clean_room.refusal().map_or(Json::Null, Json::text),
            ),
        ]);
        let permissions = Json::object([
            (
                "filesystem",
                Json::Array(
                    self.permissions
                        .filesystem
                        .iter()
                        .map(|grant| Json::text(grant.as_str()))
                        .collect(),
                ),
            ),
            ("network", Json::from(self.permissions.network)),
            ("subprocess", Json::from(self.permissions.subprocess)),
        ]);
        let record = Json::object([
            ("cleanroom", clean_room),
            ("files", files),
            ("name", Json::text(self.name.as_str())),
            ("permissions", permissions),
            ("signature", signature),
            ("version", Json::text(self.version.as_str())),
        ]);
        blake3::hash(record.to_text().as_bytes())
            .to_hex()
            .to_string()
    }
}

/// A stale-material refusal naming the first difference.
fn stale(name: &SkillName, detail: String) -> LifecycleError {
    LifecycleError::MaterialStale {
        name: name.to_string(),
        detail,
    }
}

/// A table the record cannot be read without.
fn required_table<'a>(
    table: &'a toml::Table,
    key: &str,
    path: &Path,
) -> Result<&'a toml::Table, LifecycleError> {
    match table.get(key) {
        Some(toml::Value::Table(inner)) => Ok(inner),
        _ => Err(LifecycleError::Material {
            path: path.to_path_buf(),
            message: format!("`{key}` is missing or is not a table"),
        }),
    }
}

/// The `files` table: relative path to hash.
fn parse_files(
    table: &toml::Table,
    path: &Path,
) -> Result<BTreeMap<String, String>, LifecycleError> {
    let files = required_table(table, "files", path)?;
    let mut hashes = BTreeMap::new();
    for (relative, value) in files {
        let hash = value.as_str().ok_or_else(|| LifecycleError::Material {
            path: path.to_path_buf(),
            message: format!("`files.{relative}` is not a string"),
        })?;
        hashes.insert(relative.clone(), hash.to_owned());
    }
    Ok(hashes)
}

/// The `permissions` table.
fn parse_permissions(
    table: &toml::Table,
    path: &Path,
) -> Result<PermissionManifest, LifecycleError> {
    let permissions = required_table(table, "permissions", path)?;
    let filesystem = match permissions.get("filesystem") {
        Some(toml::Value::Array(values)) => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| LifecycleError::Material {
                        path: path.to_path_buf(),
                        message: String::from("`permissions.filesystem` holds a non-string"),
                    })
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => {
            return Err(LifecycleError::Material {
                path: path.to_path_buf(),
                message: String::from("`permissions.filesystem` is missing or is not an array"),
            });
        }
    };
    let flag = |key: &str| -> Result<bool, LifecycleError> {
        permissions
            .get(key)
            .and_then(toml::Value::as_bool)
            .ok_or_else(|| LifecycleError::Material {
                path: path.to_path_buf(),
                message: format!("`permissions.{key}` is missing or is not a boolean"),
            })
    };
    Ok(PermissionManifest {
        filesystem,
        network: flag("network")?,
        subprocess: flag("subprocess")?,
    })
}

/// The `cleanroom` table.
fn parse_clean_room(table: &toml::Table, path: &Path) -> Result<CleanRoom, LifecycleError> {
    let clean_room = required_table(table, "cleanroom", path)?;
    let status = clean_room
        .get("status")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| LifecycleError::Material {
            path: path.to_path_buf(),
            message: String::from("`cleanroom.status` is missing"),
        })?;
    match status {
        "not-run" => Ok(CleanRoom::NotRun),
        "passed" => Ok(CleanRoom::Passed),
        "failed" => Ok(CleanRoom::Failed {
            refusal: clean_room
                .get("refusal")
                .and_then(toml::Value::as_str)
                .unwrap_or("the room failed")
                .to_owned(),
        }),
        other => Err(LifecycleError::Material {
            path: path.to_path_buf(),
            message: format!(
                "`cleanroom.status` is `{other}`, not `not-run`, `passed` or `failed`"
            ),
        }),
    }
}

/// The optional `signature` table.
fn parse_signature(table: &toml::Table, path: &Path) -> Result<Option<Signature>, LifecycleError> {
    match table.get("signature") {
        None => Ok(None),
        Some(toml::Value::Table(signature)) => {
            let part = |key: &str| -> Result<String, LifecycleError> {
                signature
                    .get(key)
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| LifecycleError::Material {
                        path: path.to_path_buf(),
                        message: format!("`signature.{key}` is missing or is not a string"),
                    })
            };
            Ok(Some(Signature::new(
                part("algorithm")?,
                part("signer")?,
                part("value")?,
            )?))
        }
        Some(_) => Err(LifecycleError::Material {
            path: path.to_path_buf(),
            message: String::from("`signature` is not a table"),
        }),
    }
}

/// Hash every regular file under `root`, keyed by relative path.
fn hash_directory(root: &Path) -> Result<BTreeMap<String, String>, LifecycleError> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = fs::read_dir(&directory).map_err(|source| LifecycleError::Read {
            path: directory.clone(),
            source,
        })?;
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| LifecycleError::Read {
                path: directory.clone(),
                source,
            })?;
            paths.push(entry.path());
        }
        paths.sort();
        for path in paths.into_iter().rev() {
            let metadata = fs::symlink_metadata(&path).map_err(|source| LifecycleError::Read {
                path: path.clone(),
                source,
            })?;
            let kind = metadata.file_type();
            if kind.is_symlink() {
                return Err(LifecycleError::Symlink { path });
            }
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                let bytes = fs::read(&path).map_err(|source| LifecycleError::Read {
                    path: path.clone(),
                    source,
                })?;
                files.insert(
                    relative(root, &path)?,
                    blake3::hash(&bytes).to_hex().to_string(),
                );
            }
        }
    }
    Ok(files)
}

/// A path relative to `root`, with `/` separators.
fn relative(root: &Path, path: &Path) -> Result<String, LifecycleError> {
    let relative = path.strip_prefix(root).map_err(|_| LifecycleError::Utf8 {
        path: path.to_path_buf(),
    })?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(text) => {
                let Some(text) = text.to_str() else {
                    return Err(LifecycleError::Utf8 {
                        path: path.to_path_buf(),
                    });
                };
                parts.push(text.to_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(LifecycleError::Utf8 {
                    path: path.to_path_buf(),
                });
            }
        }
    }
    Ok(parts.join("/"))
}

/// Resolve `.` and `..` lexically, or `None` when the path climbs above its
/// own start.
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut resolved = PathBuf::new();
    let mut depth = 0usize;
    for component in path.components() {
        match component {
            Component::ParentDir => {
                if depth == 0 {
                    return None;
                }
                resolved.pop();
                depth -= 1;
            }
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir => {
                resolved.push(component.as_os_str());
            }
            Component::Normal(text) => {
                resolved.push(text);
                depth += 1;
            }
        }
    }
    Some(resolved)
}

impl fmt::Display for CleanRoom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRun => f.write_str("not-run"),
            Self::Passed => f.write_str("passed"),
            Self::Failed { refusal } => write!(f, "failed: {refusal}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crate::replen_testkit::TempDir;

    use super::{CleanRoom, PermissionManifest, Signature, TrustMaterial};
    use crate::replen_skills::catalog::{Catalog, Layers, skills_dir};
    use crate::replen_skills::manifest::MANIFEST;
    use crate::replen_skills::schema::{Access, Skill};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const DESCRIPTION: &str = "Use when a build fails, so the log is triaged before it is read.";

    fn temp_dir(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(directory) => directory,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        }
    }

    fn layers(root: &Path) -> Layers {
        Layers::new().with_workspace(root.join(skills_dir()))
    }

    fn write_skill(root: &Path, name: &str, filesystem: &str) -> TestResult {
        let directory = root.join(skills_dir()).join(name);
        fs::create_dir_all(directory.join("docs"))?;
        let manifest = format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"{DESCRIPTION}\"\n\
             category = \"build\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Report the first actionable error.\n\
             \"\"\"\n\
             \n\
             [permissions]\n\
             filesystem = [{filesystem}]\n\
             \n\
             [python]\n\
             module = \"tool\"\n\
             pure = false\n"
        );
        fs::write(directory.join(MANIFEST), manifest)?;
        fs::write(
            directory.join("tool.py"),
            "def run(arguments):\n    return arguments\n",
        )?;
        fs::write(directory.join("docs").join("note.txt"), "note\n")?;
        Ok(())
    }

    fn installed(
        root: &Path,
        name: &str,
        filesystem: &str,
    ) -> Result<Skill, Box<dyn std::error::Error>> {
        write_skill(root, name, filesystem)?;
        let catalog = Catalog::load(&layers(root))?;
        catalog
            .show(name)
            .cloned()
            .ok_or_else(|| format!("`{name}` must be installed").into())
    }

    #[test]
    fn trust_material_hashes_every_file_in_path_order() -> TestResult {
        let fixture = temp_dir("trust-files");
        let skill = installed(fixture.path(), "triage", "\"read:docs\"")?;
        let material = TrustMaterial::of(&skill)?;
        let paths: Vec<&str> = material.files().keys().map(String::as_str).collect();
        assert_eq!(paths, vec!["SKILL.toml", "docs/note.txt", "tool.py"]);
        assert!(material.files().values().all(|hash| hash.len() == 64));
        assert_eq!(material.version(), "0.1.0");
        assert_eq!(material.clean_room(), &CleanRoom::NotRun);
        assert_eq!(material.digest().len(), 64);
        Ok(())
    }

    #[test]
    fn trust_material_verification_detects_a_changed_file() -> TestResult {
        let fixture = temp_dir("trust-changed");
        let skill = installed(fixture.path(), "triage", "\"read:docs\"")?;
        let material = TrustMaterial::of(&skill)?;
        material.verify(&skill)?;
        fs::write(
            skill.directory().join("tool.py"),
            "def run(arguments):\n    return 1\n",
        )?;
        let Err(error) = material.verify(&skill) else {
            return Err("a changed file must fail verification".into());
        };
        assert!(error.to_string().contains("tool.py"), "{error}");
        Ok(())
    }

    #[test]
    fn trust_material_verification_detects_an_added_file() -> TestResult {
        let fixture = temp_dir("trust-added");
        let skill = installed(fixture.path(), "triage", "\"read:docs\"")?;
        let material = TrustMaterial::of(&skill)?;
        fs::write(skill.directory().join("extra.py"), "VALUE = 1\n")?;
        let Err(error) = material.verify(&skill) else {
            return Err("an added file must fail verification".into());
        };
        assert!(error.to_string().contains("extra.py"), "{error}");
        Ok(())
    }

    #[test]
    fn trust_material_verification_names_both_skills_when_the_record_is_for_another() -> TestResult
    {
        let fixture = temp_dir("trust-other-name");
        let skill = installed(fixture.path(), "triage", "\"read:docs\"")?;
        write_skill(fixture.path(), "notes", "\"read:docs\"")?;
        let catalog = Catalog::load(&layers(fixture.path()))?;
        let other = catalog
            .show("notes")
            .cloned()
            .ok_or("`notes` must be installed")?;
        let material = TrustMaterial::of(&other)?;
        let Err(error) = material.verify(&skill) else {
            return Err("a record for another skill must fail verification".into());
        };
        let rendered = error.to_string();
        assert!(rendered.contains("notes"), "{rendered}");
        assert!(rendered.contains("triage"), "{rendered}");
        Ok(())
    }

    #[test]
    fn trust_material_round_trips_through_its_file() -> TestResult {
        let fixture = temp_dir("trust-round-trip");
        let skill = installed(fixture.path(), "triage", "\"read:docs\"")?;
        let signature = Signature::new("ed25519", "fluffy-den", "c2lnbmF0dXJl")?;
        let material = TrustMaterial::of(&skill)?
            .with_signature(signature)
            .with_clean_room(CleanRoom::Passed);
        let path = fixture.join("triage.toml");
        material.write(&path)?;
        let read = TrustMaterial::parse(&path)?;
        assert_eq!(read, material);
        assert_eq!(read.signature().map(Signature::signer), Some("fluffy-den"));
        assert!(read.clean_room().is_passed());
        Ok(())
    }

    #[test]
    fn trust_material_refuses_a_digest_that_does_not_match() -> TestResult {
        let fixture = temp_dir("trust-digest");
        let skill = installed(fixture.path(), "triage", "\"read:docs\"")?;
        let material = TrustMaterial::of(&skill)?;
        let path = fixture.join("triage.toml");
        material.write(&path)?;
        let text = fs::read_to_string(&path)?;
        let digest = material.digest();
        let broken = text.replace(
            &format!("digest = \"{digest}\""),
            "digest = \"0000000000000000000000000000000000000000000000000000000000000000\"",
        );
        assert_ne!(broken, text, "the fixture must rewrite the digest");
        fs::write(&path, broken)?;
        let Err(error) = TrustMaterial::parse(&path) else {
            return Err("a mismatched digest must be refused".into());
        };
        assert!(error.to_string().contains("digest"), "{error}");
        Ok(())
    }

    #[test]
    fn trust_material_refuses_a_symlinked_file() -> TestResult {
        let fixture = temp_dir("trust-symlink");
        let skill = installed(fixture.path(), "triage", "\"read:docs\"")?;
        std::os::unix::fs::symlink("/etc/hostname", skill.directory().join("link.py"))?;
        let Err(error) = TrustMaterial::of(&skill) else {
            return Err("a symlink must be refused".into());
        };
        assert!(error.to_string().contains("link.py"), "{error}");
        Ok(())
    }

    #[test]
    fn permission_manifest_records_the_declaration() -> TestResult {
        let fixture = temp_dir("trust-manifest");
        let skill = installed(fixture.path(), "triage", "\"read:docs\", \"write:notes\"")?;
        let manifest = PermissionManifest::from_permissions(skill.permissions());
        assert_eq!(manifest.filesystem(), ["read:docs", "write:notes"]);
        assert!(!manifest.network());
        assert!(!manifest.subprocess());
        Ok(())
    }

    #[test]
    fn permission_manifest_covers_only_inside_the_grant() -> TestResult {
        let fixture = temp_dir("trust-covers");
        let skill = installed(fixture.path(), "triage", "\"read:docs\"")?;
        let manifest = PermissionManifest::from_permissions(skill.permissions());
        let directory = skill.directory();
        assert!(manifest.covers(
            directory,
            &directory.join("docs").join("note.txt"),
            Access::Read
        ));
        assert!(!manifest.covers(directory, &directory.join("tool.py"), Access::Read));
        assert!(!manifest.covers(
            directory,
            &directory.join("docs").join("note.txt"),
            Access::Write
        ));
        assert!(
            !manifest.covers(
                directory,
                &directory
                    .join("docs")
                    .join("..")
                    .join("..")
                    .join("outside.txt"),
                Access::Read
            )
        );
        Ok(())
    }
}
