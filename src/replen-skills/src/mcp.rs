//! The MCP servers a skill declares, and what a session does with them.
//!
//! A skill may bring a server with it: `[[mcp]]` names a program the harness
//! spawns or an endpoint that is already running, the environment variables it
//! may see, the credential it needs, and the tools the skill intends to use.
//! `SPEC.md` 5, layer 3, gives that declaration a ceiling: a skill "cannot
//! change capabilities beyond the calling agent", and "a higher layer cannot
//! widen a lower layer's permission. Addons and skills intersect with the
//! caller's profile."
//!
//! So this module is a **declaration**, not a grant, in three parts:
//!
//! 1. [`Declaration`] is the typed shape of one `[[mcp]]` table, and `read`
//!    is the only thing that builds one. There is no public constructor: a
//!    declaration comes from a file that was checked, which is the same
//!    property `SKILL.toml` has over a candidate a model proposed.
//! 2. [`Declaration::effective_tools`] is `declared ∩ listed ∩ profile` - the
//!    intersection, never the union, and silence from the profile is not
//!    `Allow` for a destructive tool (X7.5's rule, restated here because the
//!    skill layer is a second place a tool can be released).
//! 3. [`Declaration::exposed_tool`] decides the name a tool is exposed under,
//!    and [`Degradations`] records a server that did not start so that it takes
//!    one skill with it and says which.
//!
//! # A request the caller cannot meet is refused, not narrowed
//!
//! [`Skill::effective_mcp`] is where a `[[mcp]]` declaration meets the caller:
//! a `stdio` server needs `subprocess`, an `http` server needs `network`, and a
//! tool the caller's profile answers `deny` for is not offered. Each of those
//! is a [`Refusal`] at the moment the declaration is read for a session, which
//! is the item's rule - a typed refusal at load time, not a `Deny` at the first
//! call, when the model has already decided to use the server.
//!
//! The filesystem half of the same intersection is not here.
//! `crate::replen_skills::worker::PermissionSet` resolves `[permissions]` against the
//! workspace and meets it with the caller's set, naming every narrowing; a
//! second matcher in this module would be a second answer to "may this path be
//! touched", which is the one question this crate must answer once.
//!
//! # Why the environment is names and the credential is a key
//!
//! `SPEC.md` 7.2: "Kernels and MCP servers get an allowlisted environment. No
//! provider key is inherited unless the skill or server declares it." A
//! declaration that carried a *value* would be a secret in a committed file,
//! which is the one place `SPEC.md` says a secret is never allowed. So `env`
//! is a list of **names**, resolved from the parent's environment at spawn, and
//! `credential` is a **broker key**, resolved per request. Neither can hold a
//! value, which is why both are refused at load when they are spelled like one -
//! and why an `http` `url` carrying userinfo is refused: `https://user:pass@…`
//! is a credential written into a committed file.
//!
//! # What a malformed declaration does
//!
//! It is not installed. Every refusal names the file and the key, as
//! [`crate::replen_skills::manifest`] does for the rest of the document, and the catalog keeps
//! it in `Catalog::rejected`, which is what `doctor` prints. A skill that
//! declares a server it may not run is refused at load rather than at the first
//! call: the call is the moment the model has already decided to use it.

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use toml::{Table, Value};

use crate::replen_skills::error::SkillError;
use crate::replen_skills::manifest::{
    Ctx, check_slug, describe, opt_string, opt_strings, refuse_unknown, string,
};
use crate::replen_skills::schema::{Skill, SkillName, Transport, is_identifier};
use crate::replen_skills::worker::PermissionSet;

/// The keys a `[[mcp]]` table may carry.
///
/// It lives here rather than in [`crate::replen_skills::manifest`] because this module owns the
/// reader, and a key list is only true of the reader that enforces it: two
/// lists, one in each file, would drift and the drift would be an accepted key
/// that nothing reads.
const KEYS: [&str; 8] = [
    "name",
    "transport",
    "command",
    "args",
    "url",
    "env",
    "credential",
    "tools",
];

/// One `[[mcp]]` table, as the skill declared it.
///
/// Every field is a declaration of intent. What the session gets is
/// [`Skill::effective_mcp`] - the servers the caller's set covers, and
/// [`Declaration::effective_tools`] on each - so neither half can add a tool or
/// a capability the calling agent does not already have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    name: String,
    transport: Transport,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
    env: Vec<String>,
    credential: Option<String>,
    tools: Vec<String>,
}

impl Declaration {
    /// The server's name, which is the prefix its tools are exposed under.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How the server is reached.
    #[must_use]
    pub const fn transport(&self) -> Transport {
        self.transport
    }

    /// The program to spawn, for a `stdio` server.
    #[must_use]
    pub fn command(&self) -> Option<&str> {
        self.command.as_deref()
    }

    /// The arguments to spawn it with, for a `stdio` server.
    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The endpoint, for an `http` server.
    #[must_use]
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// The environment variables the child may see, by name.
    ///
    /// Names, not values: the value is read from the parent's environment at
    /// spawn, so a declaration never becomes a place a secret is stored.
    #[must_use]
    pub fn env(&self) -> &[String] {
        &self.env
    }

    /// The broker key the endpoint's credential is resolved from.
    ///
    /// A key, not a token: the value is resolved per request by the transport,
    /// and a declaration that spelled a token here would be refused at load.
    #[must_use]
    pub fn credential(&self) -> Option<&str> {
        self.credential.as_deref()
    }

    /// The tools the skill intends to use on this server, in declaration order.
    #[must_use]
    pub fn tools(&self) -> &[String] {
        &self.tools
    }

    /// The name this server is exposed under in one skill: `skill.server`.
    ///
    /// The qualification is unconditional, and it is not only for the case the
    /// item names - two skills bringing servers with the same name. A
    /// conditional name would make a skill's own tool name depend on the
    /// catalog it happens to be installed beside: with only `triage` installed
    /// the tool is `obsidian.read_note`, and the moment `changelog` also
    /// declares `obsidian` the same tool becomes `triage.obsidian.read_note`. A
    /// skill cannot write that name down in its own instructions, and a name an
    /// author cannot write is not a name. Qualifying always also makes a
    /// collision impossible rather than resolved, so no registry has to decide
    /// which of two skills owns a name.
    ///
    /// The permission key is unaffected: a grant is over a path, a capability
    /// or a tool, and none of those changes spelling with the skill's name.
    #[must_use]
    pub fn exposed_server(&self, skill: &str) -> String {
        format!("{skill}.{}", self.name)
    }

    /// The name one of this server's tools is exposed under.
    ///
    /// `skill.server.tool`, always. See [`Declaration::exposed_server`].
    #[must_use]
    pub fn exposed_tool(&self, skill: &str, tool: &str) -> String {
        format!("{}.{tool}", self.exposed_server(skill))
    }

    /// What this server needs from whoever runs it.
    ///
    /// A `stdio` server is a process the harness spawns, so it needs
    /// [`Capability::Subprocess`]; an `http` server opens a socket, so it needs
    /// [`Capability::Network`].
    #[must_use]
    pub const fn capability(&self) -> Capability {
        match self.transport {
            Transport::Stdio => Capability::Subprocess,
            Transport::Http => Capability::Network,
        }
    }

    /// Whether `held` covers this server, and why not when it does not.
    ///
    /// This is the half of the intersection a declaration can be refused for on
    /// its own: the skill's `[permissions]` already have to cover the server
    /// ([`crate::replen_skills::manifest`] refuses a `stdio` server without `subprocess`), so
    /// what is left to ask is whether the *caller* holds the capability the
    /// skill declared.
    #[must_use]
    pub fn refusal(&self, skill: &str, held: &PermissionSet) -> Option<Refusal> {
        let capability = self.capability();
        if capability.held(held) {
            return None;
        }
        Some(Refusal::capability(self.exposed_server(skill), capability))
    }

    /// The tools this server gives the session: `declared ∩ listed ∩ profile`.
    ///
    /// Three intersections, and each one can only remove:
    ///
    /// - `listed` is what the server's `tools/list` answered, with the
    ///   destructiveness of each. A tool the skill intended and the server does
    ///   not list is not exposed: a declaration cannot make a tool exist.
    /// - a tool the skill did not intend is not exposed however much the
    ///   profile allows, because the declaration is the smaller set.
    /// - the profile's silence is [`Reach::Ask`] for a destructive tool and
    ///   [`Reach::Allow`] for a read-only one. That is X7.5's rule -
    ///   `permission_a_destructive_tool_is_never_released_by_silence` - and it
    ///   is restated here because the skill layer is a second place where a
    ///   tool can be released, and a rule enforced at one of two doors is not
    ///   enforced.
    ///
    /// A profile that answers [`Reach::Deny`] is a [`Refusal`], not a
    /// [`ToolGrant`] with `Deny` on it: the item asks for the refusal at load
    /// time, and a grant that carries a `Deny` is the call-time answer it
    /// rejects.
    ///
    /// The profile is asked about `server/tool`, where `server` is the exposed
    /// server name ([`Declaration::exposed_server`]), so two skills that bring a
    /// server with the same declared name are two resources rather than one
    /// shared entry.
    ///
    /// The answer is in the declaration's order, so a session's tool list does
    /// not depend on the order the server happened to list its tools in.
    ///
    /// # Errors
    ///
    /// [`Refusal::Tool`] when the caller's profile denies a tool the skill
    /// declared.
    pub fn effective_tools(
        &self,
        skill: &str,
        listed: &[(&str, bool)],
        profile: &dyn ToolProfile,
    ) -> Result<Vec<ToolGrant>, Refusal> {
        let server = self.exposed_server(skill);
        let mut granted = Vec::with_capacity(self.tools.len());
        for tool in &self.tools {
            let Some((_, destructive)) = listed.iter().find(|(name, _)| name == tool) else {
                continue;
            };
            let reach = profile.reach(&server, tool).unwrap_or(if *destructive {
                Reach::Ask
            } else {
                Reach::Allow
            });
            if reach == Reach::Deny {
                return Err(Refusal::tool(format!("{server}.{tool}")));
            }
            granted.push(ToolGrant {
                server: server.clone(),
                exposed: format!("{server}.{tool}"),
                tool: tool.clone(),
                destructive: *destructive,
                reach,
            });
        }
        Ok(granted)
    }
}

/// What the intersection says about one tool.
///
/// It is the wire form of the permission broker's answer, spelled here because
/// this crate has no census edge to `replen-permissions` and none to `replen-mcp` -
/// the same trade `crate::replen_net::NetworkMode` makes. The mapping an adapter
/// performs is one `match`: [`Reach::Allow`] is `Decision::Allow`,
/// [`Reach::Ask`] is a historical decode-only state; [`Reach::Deny`] is `Decision::Deny`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    /// The call may proceed.
    Allow,
    /// A human must answer first.
    Ask,
    /// The call may not proceed.
    Deny,
}

impl Reach {
    /// The word a notice spells it with.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }
}

/// A capability a declared server needs from whoever runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// The harness spawns a process: a `stdio` server.
    Subprocess,
    /// The server opens a socket: an `http` server.
    Network,
}

impl Capability {
    /// The word a refusal spells it with, which is also the `[permissions]`
    /// key the skill has to declare.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Subprocess => "subprocess",
            Self::Network => "network",
        }
    }

    /// Whether `set` holds it.
    #[must_use]
    pub const fn held(self, set: &PermissionSet) -> bool {
        match self {
            Self::Subprocess => set.subprocess(),
            Self::Network => set.network(),
        }
    }

    /// Why a server of this kind needs it.
    const fn because(self) -> &'static str {
        match self {
            Self::Subprocess => {
                "a `stdio` server is a process the harness spawns, and the caller holds no \
                 `subprocess` permission"
            }
            Self::Network => {
                "an `http` server opens a socket, and the caller holds no `network` permission"
            }
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a skill's MCP declaration may not be handed to a caller.
///
/// The item asks for a typed refusal at load time rather than a `Deny` at the
/// first call: a skill that requests more than the calling agent has is refused
/// while its declaration is being read for a session, and the refusal names
/// what was asked for. Both variants carry a `subject` an operator can act on -
/// `skill.server` for a server, `skill.server.tool` for a tool - so a reader can
/// name the declaration instead of parsing the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A server whose capability the caller does not hold.
    Capability {
        /// The server, as `skill.server`.
        subject: String,
        /// The capability it needs.
        capability: Capability,
        /// Why it needs it.
        reason: String,
    },
    /// A tool the caller's profile answers `deny` for.
    Tool {
        /// The tool, as `skill.server.tool`.
        subject: String,
        /// Why it was refused.
        reason: String,
    },
}

impl Refusal {
    /// A server the caller cannot run.
    fn capability(subject: String, capability: Capability) -> Self {
        Self::Capability {
            subject,
            capability,
            reason: capability.because().to_owned(),
        }
    }

    /// A tool the caller's profile denies.
    fn tool(subject: String) -> Self {
        Self::Tool {
            subject,
            reason: "the caller's profile denies it, so the skill may not offer it".to_owned(),
        }
    }

    /// The declaration that was refused: `skill.server` or
    /// `skill.server.tool`.
    #[must_use]
    pub fn subject(&self) -> &str {
        match self {
            Self::Capability { subject, .. } | Self::Tool { subject, .. } => subject,
        }
    }

    /// Why it was refused.
    #[must_use]
    pub fn reason(&self) -> &str {
        match self {
            Self::Capability { reason, .. } | Self::Tool { reason, .. } => reason,
        }
    }

    /// The capability that was missing, when that is why it was refused.
    #[must_use]
    pub const fn capability_needed(&self) -> Option<Capability> {
        match self {
            Self::Capability { capability, .. } => Some(*capability),
            Self::Tool { .. } => None,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}`: {}", self.subject(), self.reason())
    }
}

impl std::error::Error for Refusal {}

/// One tool the skill intended, and what it gets.
///
/// The grant carries the name the model will call it by as well as the name the
/// server listed, because the two are different strings: the server knows
/// `read_note`, and the session exposes `triage.obsidian.read_note`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolGrant {
    server: String,
    exposed: String,
    tool: String,
    destructive: bool,
    reach: Reach,
}

impl ToolGrant {
    /// The server the tool belongs to, by its exposed name: `skill.server`.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The name the session exposes the tool under: `skill.server.tool`.
    #[must_use]
    pub fn exposed(&self) -> &str {
        &self.exposed
    }

    /// The tool's name, as the server lists it.
    #[must_use]
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// Whether the tool declares itself destructive, or said nothing.
    #[must_use]
    pub const fn destructive(&self) -> bool {
        self.destructive
    }

    /// What the intersection says about it.
    #[must_use]
    pub const fn reach(&self) -> Reach {
        self.reach
    }
}

/// What the calling agent's profile says about one tool.
///
/// `None` is silence, and silence is not `Allow` for a destructive tool. The
/// implementation is the permission broker's adapter; [`NoOpinion`] is the
/// value a caller gets when nothing is configured, so that "no profile" is a
/// value rather than an absent check.
///
/// `server` is the **exposed** server name ([`Declaration::exposed_server`]),
/// not the name the skill declared. Two skills that both bring an `obsidian`
/// server are two resources - `triage.obsidian` and `changelog.obsidian` - so a
/// profile rule for one is not a rule for the other.
pub trait ToolProfile {
    /// The profile's answer for one tool on one server.
    fn reach(&self, server: &str, tool: &str) -> Option<Reach>;
}

/// A profile that has no opinion about anything.
///
/// It is not a permit: with it, a destructive tool is [`Reach::Ask`]. It exists
/// so that a session that forgot to wire the broker refuses a destructive call
/// rather than releasing it.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOpinion;

impl ToolProfile for NoOpinion {
    fn reach(&self, _server: &str, _tool: &str) -> Option<Reach> {
        None
    }
}

/// The profile's answers as data, keyed `server/tool`.
///
/// This is what a configuration file holds and what the broker's adapter builds
/// from its rules: the key is the resource `docs/permissions.md` already spells
/// `server/tool`, with the exposed server name in the first half, so the map and
/// the rule engine name the same thing.
impl ToolProfile for BTreeMap<String, Reach> {
    fn reach(&self, server: &str, tool: &str) -> Option<Reach> {
        self.get(&format!("{server}/{tool}")).copied()
    }
}

impl Skill {
    /// The MCP half of this skill, as `effective` may have it.
    ///
    /// `effective` is the caller's set - the same [`PermissionSet`] the worker
    /// host meets the skill's `[permissions]` with - and this is where a
    /// `[[mcp]]` declaration is connected to it. A `stdio` server needs
    /// `subprocess`, an `http` server needs `network`, and a tool the caller's
    /// profile answers `deny` for is not offered; each of those is a [`Refusal`]
    /// naming the subject, at the moment the declaration is read for a session.
    /// Nothing here launches a server and nothing waits for a call to fail.
    ///
    /// Every server is checked before any tool is granted, so an `Ok` means
    /// every server in [`Skill::mcp`] may be started. `listed` is what each
    /// server's `tools/list` answered, keyed by the server's declared name; a
    /// server with no entry has listed nothing, so its tools are not exposed.
    ///
    /// # Who calls this
    ///
    /// `Overlays::bind_at_start` (the loader that installs a skill for a
    /// session) calls it once per skill before the trust check and before any
    /// `uv` process, with the session's set from
    /// [`OverlaySpec::with_caller`](crate::replen_skills::OverlaySpec::with_caller) and an
    /// empty `listed` - no server has been started at that point, so what the
    /// call decides is exactly whether the session may run the declared
    /// servers. A refusal there is a
    /// [`NoticeKind::Refused`](crate::replen_skills::NoticeKind::Refused) notice and the skill
    /// is not installed; the rest of the start continues. The capability
    /// bridge that serves `skill.call` asks the same question when it reads the
    /// catalog, so a skill the session cannot run is not a callable one there
    /// either.
    ///
    /// # Errors
    ///
    /// [`Refusal`] for a server the caller's set does not cover, and for a tool
    /// the caller's profile denies.
    pub fn effective_mcp(
        &self,
        effective: &PermissionSet,
        listed: &[(&str, &[(&str, bool)])],
        profile: &dyn ToolProfile,
    ) -> Result<Vec<ToolGrant>, Refusal> {
        for declaration in self.mcp() {
            if let Some(refusal) = declaration.refusal(self.name().as_str(), effective) {
                return Err(refusal);
            }
        }
        let mut granted = Vec::new();
        for declaration in self.mcp() {
            let tools: &[(&str, bool)] = listed
                .iter()
                .find(|(server, _)| *server == declaration.name())
                .map_or(&[], |(_, tools)| *tools);
            granted.extend(declaration.effective_tools(self.name().as_str(), tools, profile)?);
        }
        Ok(granted)
    }
}

/// A server that did not start, and the skill it took with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Degradation {
    skill: SkillName,
    server: String,
    reason: String,
}

impl Degradation {
    /// The skill that lost a server.
    #[must_use]
    pub fn skill(&self) -> &str {
        self.skill.as_str()
    }

    /// The skill that lost a server, as the name a session knows it by.
    ///
    /// [`Notice::degraded`](crate::replen_skills::Notice::degraded) builds a notice from this,
    /// so the record carries the checked name rather than a string the notice
    /// layer would have to parse again.
    #[must_use]
    pub const fn skill_name(&self) -> &SkillName {
        &self.skill
    }

    /// The server that failed.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// Why it failed, as the transport reported it.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl std::fmt::Display for Degradation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "skill `{}` lost server `{}`: {}",
            self.skill, self.server, self.reason
        )
    }
}

/// The servers a session could not start, grouped by the skill they belonged to.
///
/// A failure is recorded here and nowhere else, which is what makes "a server
/// that fails to start degrades that skill only" a property of the data rather
/// than of a `try` around a loop: a skill with no entry is a skill whose tools
/// are all there, and a session asks [`Degradations::is_degraded`] rather than
/// inferring it.
///
/// # Who reads it
///
/// - `replen doctor` prints one finding per entry, under the check name
///   `mcp.<skill>.<server>`, beside the `skills` finding that
///   `Catalog::rejected` produces. They are different facts and stay different
///   lines: a rejected declaration is a file the parser refused, and a
///   degradation is a server that was declared correctly and did not start.
/// - [`crate::replen_skills::Overlays::degraded`] turns each entry into a
///   [`NoticeKind::Degraded`](crate::replen_skills::NoticeKind::Degraded), so a session can
///   draw the loss at the start that had it.
///
/// Only the first is wired. `Overlays::degraded` is the seam a session host
/// calls with the record its launch produced, and no host calls it yet:
/// `grep -rn '\.degraded('` finds the definition and two tests. Until S5.4b's
/// launch path lands, no session pushes a `Degraded` notice, and the checklist
/// box that asks for one drawn in a session is proved by a test calling the
/// seam by hand. An earlier version of this paragraph said two readers, which
/// was wrong when it was written; the count is one reader and one seam.
///
/// [`Degradations::probe`] is the one writer: it asks a caller-supplied launch
/// about each declared server and records the ones that answered with a
/// refusal. The launch is the caller's because this crate starts no process -
/// `replen-mcp`'s `Plan::transport` is the real one, and `doctor`'s resolution
/// check is the other, which reports a program this host cannot resolve rather
/// than one that ran and died - and what this type promises is the record: one
/// entry per server that failed, under the skill that declared it, with the
/// launch's reason unchanged.
#[derive(Debug, Clone, Default)]
pub struct Degradations {
    entries: Vec<Degradation>,
}

impl Degradations {
    /// Nothing has failed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Attempt every server one skill declares, and record the ones that did not
    /// start.
    ///
    /// `start` is the launch: `Ok(())` when the server came up, `Err(reason)`
    /// when it did not, carrying the reason the transport gave. A caller that
    /// cannot start a process answers one step earlier and reports the same kind
    /// of fact - `doctor` says a program does not resolve, which is the half a
    /// read-only check can prove - and the record does not care which. Every
    /// declaration is attempted even after one fails, because a skill with two
    /// servers can lose both and the operator has to hear about both.
    ///
    /// A server that started is not recorded, so [`Degradations::is_degraded`]
    /// answers "did this skill lose a server" rather than "was this skill
    /// checked": an absent entry is the claim that nothing was lost.
    pub fn probe(
        &mut self,
        skill: &Skill,
        mut start: impl FnMut(&Declaration) -> Result<(), String>,
    ) {
        for declaration in skill.mcp() {
            if let Err(reason) = start(declaration) {
                self.record(skill.name(), declaration.name(), reason);
            }
        }
    }

    /// Record one server that failed for one skill.
    ///
    /// The name is a [`SkillName`] rather than a string because every writer has
    /// one - [`Degradations::probe`] takes it from the declaration - and a
    /// record whose skill could not be a skill name would be an entry no notice
    /// could be built from.
    pub fn record(&mut self, skill: &SkillName, server: &str, reason: impl Into<String>) {
        self.entries.push(Degradation {
            skill: skill.clone(),
            server: server.to_owned(),
            reason: reason.into(),
        });
    }

    /// Every failure, in the order it was recorded.
    #[must_use]
    pub fn entries(&self) -> &[Degradation] {
        &self.entries
    }

    /// Whether a skill lost any server at all.
    #[must_use]
    pub fn is_degraded(&self, skill: &str) -> bool {
        self.entries.iter().any(|entry| entry.skill() == skill)
    }

    /// The skills that lost a server, in name order.
    #[must_use]
    pub fn skills(&self) -> BTreeSet<&str> {
        self.entries.iter().map(Degradation::skill).collect()
    }

    /// One line per failure: [`Degradation`]'s own `Display`.
    ///
    /// The shape is the record's, not a reader's. `doctor` renders the same
    /// sentence and appends the fix, and a session's notice draws the same
    /// reason after the skill it already knows, so the three readers of one
    /// entry cannot disagree about what happened. This is the record as lines,
    /// for a caller that wants one sentence per failure and no check name beside
    /// it.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.entries.iter().map(ToString::to_string).collect()
    }
}

/// Read the `[[mcp]]` entries of a document.
///
/// # Errors
///
/// Returns [`SkillError::Invalid`] naming the key when an entry is not a table,
/// carries an unknown key, repeats a server name, or breaks any rule in this
/// module's refusals.
pub(crate) fn read(ctx: &Ctx, root: &Table) -> Result<Vec<Declaration>, SkillError> {
    let Some(value) = root.get("mcp") else {
        return Ok(Vec::new());
    };
    let Value::Array(servers) = value else {
        return Err(ctx.invalid(
            "mcp",
            format!(
                "it is {}; an MCP server is declared as `[[mcp]]`",
                describe(value)
            ),
        ));
    };
    let mut declared: Vec<Declaration> = Vec::with_capacity(servers.len());
    for (index, value) in servers.iter().enumerate() {
        let scope = format!("mcp[{index}]");
        let server = Ctx::new(ctx.path(), &scope);
        let Value::Table(table) = value else {
            return Err(ctx.invalid(
                &scope,
                format!(
                    "it is {}; an MCP server is a table, `[[mcp]]`",
                    describe(value)
                ),
            ));
        };
        refuse_unknown(&server, table, &KEYS)?;
        let name = string(&server, table, "name")?;
        check_slug(&server, "name", &name)?;
        if declared
            .iter()
            .any(|existing: &Declaration| existing.name() == name)
        {
            return Err(server.invalid(
                "name",
                format!(
                    "`{name}` is declared twice; a server name prefixes its tools, so it is unique"
                ),
            ));
        }
        let transport = read_transport(&server, table)?;
        let command = opt_string(&server, table, "command")?;
        let args = opt_strings(&server, table, "args")?;
        let url = opt_string(&server, table, "url")?;
        let env = read_env(&server, table)?;
        let credential = read_credential(&server, table)?;
        let tools = read_tools(&server, table)?;
        check_endpoint(&server, transport, command.as_ref(), &args, url.as_ref())?;
        check_keys_for(&server, transport, &env, credential.as_ref())?;
        declared.push(Declaration {
            name,
            transport,
            command,
            args,
            url,
            env,
            credential,
            tools,
        });
    }
    Ok(declared)
}

fn read_transport(ctx: &Ctx, table: &Table) -> Result<Transport, SkillError> {
    match string(ctx, table, "transport")?.as_str() {
        "stdio" => Ok(Transport::Stdio),
        "http" => Ok(Transport::Http),
        other => Err(ctx.invalid(
            "transport",
            format!("`{other}` is not a transport; the two are `stdio` and `http`"),
        )),
    }
}

/// The environment names, trimmed and checked one at a time.
///
/// A name that is `*`, empty, carries `=` or a NUL is refused: `*` is the
/// ambient environment with a longer spelling, and the other three are not
/// names a process can be given. A name declared twice is one variable, so the
/// second mention is dropped rather than refused.
///
/// The name is trimmed here, once, because the launch trims it too: `replen-mcp`'s
/// `EnvAllowlist::from_names` trims before it stores, and a reader that kept
/// `" HOME "` would install a name with spaces and launch `HOME` - two
/// spellings of one variable, and the declaration would show the one the child
/// never sees.
fn read_env(ctx: &Ctx, table: &Table) -> Result<Vec<String>, SkillError> {
    let declared = opt_strings(ctx, table, "env")?;
    let mut names: Vec<String> = Vec::with_capacity(declared.len());
    for (index, name) in declared.iter().enumerate() {
        let name = name.trim();
        check_env_name(ctx, index, name)?;
        if !names.iter().any(|kept| kept == name) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

fn check_env_name(ctx: &Ctx, index: usize, name: &str) -> Result<(), SkillError> {
    let key = format!("env[{index}]");
    if name.is_empty() {
        return Err(ctx.invalid(
            &key,
            "it is empty; an environment entry is a variable's name",
        ));
    }
    if name == "*" {
        return Err(ctx.invalid(
            &key,
            "`*` names the ambient environment; a server names each variable it wants, and a \
             wildcard here would hand a provider key to every skill that asks",
        ));
    }
    if name.contains('=') {
        return Err(ctx.invalid(
            &key,
            format!(
                "`{name}` carries `=`; an environment entry is a name, and the value comes from \
                 the parent's environment at spawn"
            ),
        ));
    }
    if name.contains('\0') {
        return Err(ctx.invalid(
            &key,
            "it carries a NUL; a name a process cannot be given is not a name",
        ));
    }
    Ok(())
}

/// The credential's broker key, checked for shape.
fn read_credential(ctx: &Ctx, table: &Table) -> Result<Option<String>, SkillError> {
    let Some(key) = opt_string(ctx, table, "credential")? else {
        return Ok(None);
    };
    if !is_broker_key(&key) {
        return Err(ctx.invalid(
            "credential",
            format!(
                "`{key}` is not a broker key; a credential names the key the broker resolves, as \
                 in `mcp.obsidian`, and a declaration never carries the value itself"
            ),
        ));
    }
    Ok(Some(key))
}

/// The tools the skill intends, each a plain identifier.
fn read_tools(ctx: &Ctx, table: &Table) -> Result<Vec<String>, SkillError> {
    let declared = opt_strings(ctx, table, "tools")?;
    let mut tools: Vec<String> = Vec::with_capacity(declared.len());
    for (index, tool) in declared.iter().enumerate() {
        if !is_identifier(tool) {
            return Err(ctx.invalid(
                &format!("tools[{index}]"),
                format!(
                    "`{tool}` is not a tool name; a tool name is an identifier, because it is the \
                     name the server lists"
                ),
            ));
        }
        if !tools.iter().any(|kept| kept == tool) {
            tools.push(tool.clone());
        }
    }
    Ok(tools)
}

/// Whether `text` is a broker key.
///
/// Lowercase letters, digits, `.`, `-` and `_`, with no leading, trailing or
/// doubled `.`. A shape check cannot tell a key from a token - a short token is
/// spelled like a key - so what it refuses is the *spellings a token has and a
/// key does not*: an uppercase run, whitespace, `=`, `:` and `/`. A declaration
/// that fails here is a declaration somebody pasted a secret into.
#[must_use]
pub fn is_broker_key(text: &str) -> bool {
    if text.is_empty() || text.starts_with('.') || text.ends_with('.') || text.contains("..") {
        return false;
    }
    text.chars().all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || matches!(character, '.' | '-' | '_')
    })
}

/// Refuse an endpoint that disagrees with its transport.
fn check_endpoint(
    ctx: &Ctx,
    transport: Transport,
    command: Option<&String>,
    args: &[String],
    url: Option<&String>,
) -> Result<(), SkillError> {
    match transport {
        Transport::Stdio => {
            let Some(command) = command else {
                return Err(ctx.invalid(
                    "command",
                    "a `stdio` server is a process the harness spawns, so `command` is required",
                ));
            };
            if command.starts_with('-') {
                return Err(ctx.invalid(
                    "command",
                    format!(
                        "`{command}` begins with `-`, so it is a flag rather than a program; the \
                         launcher's profile already ends with `--`, and a program after it is \
                         exec'd, not parsed"
                    ),
                ));
            }
            if url.is_some() {
                return Err(ctx.invalid(
                    "url",
                    "a `stdio` server has no endpoint; `url` belongs to an `http` server",
                ));
            }
        }
        Transport::Http => {
            if command.is_some() || !args.is_empty() {
                return Err(ctx.invalid(
                    "command",
                    "an `http` server is already running; a command belongs to a `stdio` server",
                ));
            }
            let Some(url) = url.map(String::as_str) else {
                return Err(ctx.invalid(
                    "url",
                    "an `http` server is reached at an endpoint, so `url` is required",
                ));
            };
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(ctx.invalid("url", format!("`{url}` is not an http or https endpoint")));
            }
            if authority(url).contains('@') {
                return Err(ctx.invalid(
                    "url",
                    "it carries userinfo, which is a credential written into the declaration; a \
                     token belongs in the broker, named by `credential`, and a declaration never \
                     carries one",
                ));
            }
            if let Some(parameter) = credential_parameter(url) {
                return Err(ctx.invalid(
                    "url",
                    format!(
                        "it carries `{parameter}` in the query string, which is a credential \
                         written into the declaration; a token belongs in the broker, named by \
                         `credential`, and a declaration never carries one"
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// The query parameter names that carry a credential.
///
/// The comparison folds `-` to `_` and lowercases, so `api-key`, `API_KEY` and
/// `Api-Key` are one name. `key` is on the list because a query parameter called
/// `key` is an API key in every spelling this has seen, and refusing one an
/// author meant as an identifier costs a rename where accepting a token costs a
/// secret.
const CREDENTIAL_PARAMETERS: [&str; 18] = [
    "token",
    "access_token",
    "id_token",
    "refresh_token",
    "api_key",
    "apikey",
    "key",
    "secret",
    "client_secret",
    "password",
    "passwd",
    "signature",
    "sig",
    "auth",
    "authorization",
    "bearer",
    "credential",
    "credentials",
];

/// The first query parameter that names a credential, when there is one.
///
/// # The boundary is the name, not the value
///
/// `?token=sk-live-abc` is the case this exists for, and it is caught because
/// the parameter says what it carries. What is *not* caught is a token under a
/// parameter with an unremarkable name (`?q=sk-live-abc`) or one in the path: no
/// shape check tells a short token from an id, and a check that guessed would
/// refuse URLs that are not secrets. So the rule is the narrow one - a parameter
/// that names a credential is refused - and the supported way to give a server a
/// credential is the broker key, which is resolved per request and never
/// written down.
fn credential_parameter(url: &str) -> Option<&str> {
    let (_endpoint, query) = url.split_once('?')?;
    let query = query.split('#').next().unwrap_or(query);
    for parameter in query.split('&') {
        let name = parameter.split('=').next().unwrap_or(parameter);
        let folded = name.trim().to_ascii_lowercase().replace('-', "_");
        if CREDENTIAL_PARAMETERS.contains(&folded.as_str()) {
            return Some(name);
        }
    }
    None
}

/// The authority of a URL: the host part, without the path or the query.
///
/// It exists for the userinfo check and nothing else. It is not a URL parser -
/// the transport refuses a URL that is not a URL - so a `://` that is absent
/// gives the whole text, which is the conservative answer: a bare `host@host`
/// still reads as userinfo.
fn authority(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_scheme, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
}

/// Refuse a key that only makes sense for the other transport.
///
/// `env` is a variable list for a process, and an `http` server is already
/// running: it inherits nothing from this harness, so the list would be a
/// declaration nobody reads. `credential` is a broker key, and the broker is
/// resolved per request by the HTTP transport; a `stdio` server's credential
/// would be a variable, which is `env`'s job.
fn check_keys_for(
    ctx: &Ctx,
    transport: Transport,
    env: &[String],
    credential: Option<&String>,
) -> Result<(), SkillError> {
    match transport {
        Transport::Stdio => {
            if credential.is_some() {
                return Err(ctx.invalid(
                    "credential",
                    "a `stdio` server has no credential of its own; a variable it needs is named \
                     in `env`, and the value comes from the parent's environment",
                ));
            }
        }
        Transport::Http => {
            if !env.is_empty() {
                return Err(ctx.invalid(
                    "env",
                    "an `http` server is already running and inherits nothing from this harness, \
                     so `env` is a list nobody reads; `env` belongs to a `stdio` server",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::replen_testkit::TempDir;

    use super::*;
    use crate::replen_skills::{Catalog, Layers};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The declarations one `[[mcp]]` block produced, without a file.
    ///
    /// The reader takes a parsed table, so a refusal can be tested for the key
    /// it names without a fixture on disk; the end-to-end case below is the one
    /// test that goes through `Catalog::load`.
    fn declarations(document: &str) -> Result<Vec<Declaration>, SkillError> {
        let table: Table = match document.parse() {
            Ok(table) => table,
            Err(error) => panic!("the test's TOML is valid: {error}"),
        };
        let ctx = Ctx::new(Path::new("SKILL.toml"), "");
        read(&ctx, &table)
    }

    /// The one declaration a single-server document produced.
    fn only_declaration(document: &str) -> Result<Declaration, Box<dyn std::error::Error>> {
        let mut declared = declarations(document)?;
        if declared.len() != 1 {
            return Err(format!("expected one server, got {}", declared.len()).into());
        }
        Ok(declared.remove(0))
    }

    /// The one refusal a document produced.
    fn only_refusal(document: &str) -> Result<SkillError, Box<dyn std::error::Error>> {
        match declarations(document) {
            Ok(declared) => {
                Err(format!("the document installed {} servers", declared.len()).into())
            }
            Err(error) => Ok(error),
        }
    }

    /// A manifest that validates, with the block under test appended.
    fn manifest(name: &str, body: &str) -> String {
        format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"Triage a failing build log and name the first actionable error.\"\n\
             category = \"build\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Read the log and report the first actionable error.\n\
             \"\"\"\n\
             {body}"
        )
    }

    #[test]
    fn skill_mcp_a_declaration_reads_every_key() -> TestResult {
        let declaration = only_declaration(
            r#"
            [[mcp]]
            name = "obsidian"
            transport = "stdio"
            command = "obsidian-mcp"
            args = ["--vault", "notes"]
            env = ["HOME", "HTTPS_PROXY"]
            tools = ["read_note", "search"]
            "#,
        )?;
        assert_eq!(declaration.name(), "obsidian");
        assert_eq!(declaration.transport(), Transport::Stdio);
        assert_eq!(declaration.command(), Some("obsidian-mcp"));
        assert_eq!(declaration.args(), ["--vault", "notes"]);
        assert_eq!(declaration.url(), None);
        assert_eq!(declaration.env(), ["HOME", "HTTPS_PROXY"]);
        assert_eq!(declaration.credential(), None);
        assert_eq!(declaration.tools(), ["read_note", "search"]);
        Ok(())
    }

    #[test]
    fn skill_mcp_an_http_server_carries_its_url_and_broker_key() -> TestResult {
        let declaration = only_declaration(
            r#"
            [[mcp]]
            name = "notes"
            transport = "http"
            url = "https://notes.example/mcp"
            credential = "mcp.notes"
            tools = ["search"]
            "#,
        )?;
        assert_eq!(declaration.transport(), Transport::Http);
        assert_eq!(declaration.url(), Some("https://notes.example/mcp"));
        assert_eq!(declaration.credential(), Some("mcp.notes"));
        assert_eq!(declaration.command(), None);
        assert_eq!(declaration.env().len(), 0);
        Ok(())
    }

    /// The key list is the reader's, and the three new keys are in it.
    ///
    /// This is the end-to-end half: `manifest::parse` refuses an unknown key
    /// before this module is reached, so a `[[mcp]]` carrying `env`, `credential`
    /// or `tools` is only readable if the reader's list admits them.
    #[test]
    fn skill_mcp_a_manifest_carrying_the_new_keys_installs() -> TestResult {
        let directory = TempDir::new("skills-mcp-keys")?;
        let root = directory.path().join("skills");
        let skill = root.join("triage");
        std::fs::create_dir_all(&skill)?;
        std::fs::write(
            skill.join(crate::replen_skills::manifest::MANIFEST),
            manifest(
                "triage",
                "[[mcp]]\n\
                 name = \"obsidian\"\n\
                 transport = \"stdio\"\n\
                 command = \"obsidian-mcp\"\n\
                 env = [\"HOME\"]\n\
                 tools = [\"read_note\"]\n\
                 [permissions]\n\
                 subprocess = true\n",
            ),
        )?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;
        assert_eq!(catalog.rejected().len(), 0, "{:?}", catalog.rejected());
        let parsed = catalog.show("triage").ok_or("the skill installs")?;
        assert_eq!(parsed.mcp()[0].env(), ["HOME"]);
        assert_eq!(parsed.mcp()[0].tools(), ["read_note"]);
        Ok(())
    }

    #[test]
    fn skill_mcp_a_server_name_is_declared_once() -> TestResult {
        let error = only_refusal(
            r#"
            [[mcp]]
            name = "obsidian"
            transport = "stdio"
            command = "obsidian-mcp"

            [[mcp]]
            name = "obsidian"
            transport = "stdio"
            command = "obsidian-mcp"
            "#,
        )?;
        assert_eq!(error.key(), Some("mcp[1].name"));
        assert!(error.to_string().contains("declared twice"), "{error}");
        Ok(())
    }

    #[test]
    fn skill_mcp_an_unknown_key_is_refused() -> TestResult {
        let error = only_refusal(
            r#"
            [[mcp]]
            name = "obsidian"
            transport = "stdio"
            command = "obsidian-mcp"
            port = 8080
            "#,
        )?;
        assert_eq!(error.key(), Some("mcp[0].port"));
        assert!(error.to_string().contains("the keys here are"), "{error}");
        Ok(())
    }

    /// `*` is the ambient environment, and the other three are not names.
    ///
    /// The four are one test because they are one rule - an `env` entry is a
    /// variable's name - and the assertions name the index, so a guard that
    /// refused the block without saying which entry would fail here.
    #[test]
    fn skill_mcp_a_wildcard_or_malformed_environment_name_is_refused() -> TestResult {
        for (name, expected) in [
            ("*", "ambient environment"),
            ("A=B", "carries `=`"),
            ("", "it is empty"),
            ("A\\u0000B", "NUL"),
        ] {
            let error = only_refusal(&format!(
                "[[mcp]]\n\
                 name = \"obsidian\"\n\
                 transport = \"stdio\"\n\
                 command = \"obsidian-mcp\"\n\
                 env = [\"{name}\"]\n"
            ))?;
            assert_eq!(error.key(), Some("mcp[0].env[0]"), "{name}");
            assert!(
                error.to_string().contains(expected),
                "`{name}` was refused without saying why: {error}"
            );
        }
        Ok(())
    }

    /// A name is trimmed once, in the reader, so the stored name is the launched
    /// one.
    ///
    /// `EnvAllowlist::from_names` trims, so a reader that did not would install
    /// `" HOME "` and launch `HOME`: two spellings of one variable, and the
    /// declaration would show the one the child never sees.
    #[test]
    fn skill_mcp_an_environment_name_is_trimmed_once() -> TestResult {
        let declaration = only_declaration(
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             env = [\" HOME \", \"HOME\", \" HTTPS_PROXY\"]\n",
        )?;
        assert_eq!(
            declaration.env(),
            ["HOME", "HTTPS_PROXY"],
            "the stored names are not the names a launch would resolve"
        );

        // Whitespace is not a name: it trims to nothing, and nothing is refused.
        let error = only_refusal(
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             env = [\"  \"]\n",
        )?;
        assert_eq!(error.key(), Some("mcp[0].env[0]"));
        assert!(error.to_string().contains("it is empty"), "{error}");
        Ok(())
    }

    /// A program is exec'd after the launcher's `--`, so a flag is not a program.
    #[test]
    fn skill_mcp_a_program_that_is_a_flag_or_empty_is_refused() -> TestResult {
        for command in ["--", "-x"] {
            let error = only_refusal(&format!(
                "[[mcp]]\nname = \"obsidian\"\ntransport = \"stdio\"\ncommand = \"{command}\"\n"
            ))?;
            assert_eq!(error.key(), Some("mcp[0].command"), "{command}");
            assert!(error.to_string().contains("flag"), "{error}");
        }
        let error =
            only_refusal("[[mcp]]\nname = \"obsidian\"\ntransport = \"stdio\"\ncommand = \"\"\n")?;
        assert_eq!(error.key(), Some("mcp[0].command"));
        assert!(error.to_string().contains("it is empty"), "{error}");
        Ok(())
    }

    /// A token is not a key, and the four shapes below are what one looks like.
    #[test]
    fn skill_mcp_a_credential_that_is_not_a_broker_key_is_refused() -> TestResult {
        for key in ["sk-live/abc", "MCP.notes", "a=b", "Bearer abc"] {
            let error = only_refusal(&format!(
                "[[mcp]]\n\
                 name = \"notes\"\n\
                 transport = \"http\"\n\
                 url = \"https://notes.example/mcp\"\n\
                 credential = \"{key}\"\n"
            ))?;
            assert_eq!(error.key(), Some("mcp[0].credential"), "{key}");
            assert!(
                error.to_string().contains("broker key"),
                "`{key}` was refused without naming what it should be: {error}"
            );
        }
        Ok(())
    }

    #[test]
    fn skill_mcp_a_tool_that_is_not_an_identifier_is_refused() -> TestResult {
        let error = only_refusal(
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             tools = [\"read_note\", \"read-note\"]\n",
        )?;
        assert_eq!(error.key(), Some("mcp[0].tools[1]"));
        assert!(error.to_string().contains("identifier"), "{error}");
        Ok(())
    }

    /// `env` is a process's variable list and `credential` is an endpoint's key.
    #[test]
    fn skill_mcp_env_and_credential_belong_to_their_transport() -> TestResult {
        let error = only_refusal(
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             credential = \"mcp.obsidian\"\n",
        )?;
        assert_eq!(error.key(), Some("mcp[0].credential"));
        assert!(error.to_string().contains("`env`"), "{error}");

        let error = only_refusal(
            "[[mcp]]\n\
             name = \"notes\"\n\
             transport = \"http\"\n\
             url = \"https://notes.example/mcp\"\n\
             env = [\"HOME\"]\n",
        )?;
        assert_eq!(error.key(), Some("mcp[0].env"));
        assert!(error.to_string().contains("stdio"), "{error}");
        Ok(())
    }

    /// `https://user:pass@host/` is a credential in a committed file.
    #[test]
    fn skill_mcp_a_url_carrying_userinfo_is_refused() -> TestResult {
        let error = only_refusal(
            "[[mcp]]\n\
             name = \"notes\"\n\
             transport = \"http\"\n\
             url = \"https://user:pass@notes.example/mcp\"\n",
        )?;
        assert_eq!(error.key(), Some("mcp[0].url"));
        assert!(error.to_string().contains("userinfo"), "{error}");
        // The path is not the authority: an `@` after the first `/` is a URL,
        // and refusing it would be a guard that rejects the wrong thing.
        assert!(
            declarations(
                "[[mcp]]\n\
                 name = \"notes\"\n\
                 transport = \"http\"\n\
                 url = \"https://notes.example/mcp/@me\"\n"
            )
            .is_ok(),
            "an `@` in the path was read as userinfo"
        );
        Ok(())
    }

    /// A credential in a query string is a credential in a committed file.
    ///
    /// The userinfo check covers `https://user:pass@host/`; this covers the other
    /// spelling, `?token=...`, which is what a pasted endpoint usually carries.
    /// The boundary is the parameter's name, so an ordinary query is still a URL.
    #[test]
    fn skill_mcp_a_url_carrying_a_credential_parameter_is_refused() -> TestResult {
        for url in [
            "https://notes.example/mcp?token=sk-live-abc",
            "https://notes.example/mcp?api-key=abc",
            "https://notes.example/mcp?v=2&access_token=abc",
            "https://notes.example/mcp?Authorization=Bearer+abc",
        ] {
            let error = only_refusal(&format!(
                "[[mcp]]\n\
                 name = \"notes\"\n\
                 transport = \"http\"\n\
                 url = \"{url}\"\n"
            ))?;
            assert_eq!(error.key(), Some("mcp[0].url"), "{url}");
            assert!(
                error.to_string().contains("credential"),
                "`{url}` was refused without naming what it carries: {error}"
            );
        }

        // The boundary: a query that names no credential is a query.
        assert!(
            declarations(
                "[[mcp]]\n\
                 name = \"notes\"\n\
                 transport = \"http\"\n\
                 url = \"https://notes.example/mcp?page=2&limit=10\"\n"
            )
            .is_ok(),
            "an ordinary query was read as a credential"
        );
        Ok(())
    }

    /// A failure is recorded against one skill, and the others are untouched.
    ///
    /// What this asserts is the grouping: a skill with no entry lost nothing,
    /// and a skill with one lost exactly the server the launch named. The
    /// readers are `doctor` (`crates/replen-cli/src/doctor.rs`) and the session
    /// notice (`NoticeKind::Degraded`), and each has its own test.
    #[test]
    fn skill_mcp_a_failure_is_recorded_against_one_skill_only() -> TestResult {
        let mut degradations = Degradations::new();
        assert!(!degradations.is_degraded("triage"));
        degradations.record(
            &SkillName::parse("triage")?,
            "obsidian",
            "the program exited with status 127",
        );

        assert!(degradations.is_degraded("triage"));
        assert!(
            !degradations.is_degraded("changelog"),
            "a failure took a second skill with it"
        );
        assert_eq!(degradations.skills(), BTreeSet::from(["triage"]));
        assert_eq!(degradations.entries().len(), 1);
        assert_eq!(degradations.entries()[0].server(), "obsidian");
        assert_eq!(
            degradations.entries()[0].reason(),
            "the program exited with status 127",
            "the transport's reason was rewritten"
        );
        let line = degradations.lines().join("\n");
        assert!(line.contains("triage"), "{line}");
        assert!(line.contains("obsidian"), "{line}");
        assert!(line.contains("127"), "{line}");
        Ok(())
    }

    /// `probe` records the servers that did not start, and only those.
    ///
    /// The launch is the caller's, so the closure here answers for two servers:
    /// the `stdio` one refuses and the `http` one comes up. A record that
    /// carried the success too would make `is_degraded` mean "was this skill
    /// checked", which is not the question a session asks.
    #[test]
    fn skill_mcp_probe_records_only_the_servers_that_did_not_start() -> TestResult {
        let skill = installed(
            "triage",
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             [[mcp]]\n\
             name = \"notes\"\n\
             transport = \"http\"\n\
             url = \"https://notes.example/mcp\"\n\
             [permissions]\n\
             subprocess = true\n\
             network = true\n",
        )?;
        assert_eq!(skill.mcp().len(), 2, "the fixture declares two servers");

        let mut degradations = Degradations::new();
        degradations.probe(&skill, |declaration| {
            if declaration.name() == "obsidian" {
                Err("the program `obsidian-mcp` could not be run".to_owned())
            } else {
                Ok(())
            }
        });

        assert_eq!(degradations.entries().len(), 1);
        assert_eq!(degradations.entries()[0].skill(), "triage");
        assert_eq!(
            degradations.entries()[0].skill_name(),
            &SkillName::parse("triage")?
        );
        assert_eq!(degradations.entries()[0].server(), "obsidian");
        assert!(
            degradations.entries()[0]
                .reason()
                .contains("could not be run"),
            "the launch's reason was rewritten: {}",
            degradations.entries()[0].reason()
        );
        Ok(())
    }

    /// Every key the reader accepts is named in the document an author reads.
    ///
    /// `docs/skills.md` is where an author discovers the shape, and its
    /// `[[mcp]]` block named `name`, `transport`, `command`, `args` and `url`
    /// only: `env`, `credential` and `tools` were read by this module and
    /// invisible in the reference. Nothing redded on the omission, because
    /// `tests/documented.rs` asks only that the block parses, and a block that
    /// omits a key still parses. This is the guard for that: the key list and
    /// the document are the same claim, so a key added here and not there is
    /// refused here.
    ///
    /// The keys must be on a live line. The first version of this guard matched
    /// the raw text, and `url` and `credential` were comments in the block, so
    /// it passed on the shapes it was written to require.
    #[test]
    fn skill_mcp_the_document_names_every_key_the_reader_accepts() {
        let document = include_str!("../tests/fixtures/skills.md");
        let block = mcp_block(document);
        assert!(
            !block.is_empty(),
            "docs/skills.md has no `[[mcp]]` block, so an author has nothing to copy"
        );
        for key in KEYS {
            assert!(
                block.contains(key),
                "the `[[mcp]]` block in docs/skills.md never names `{key}`, so an author \
                 cannot discover a key this reader accepts:\n{block}"
            );
        }
    }

    /// The `[[mcp]]` block of a Markdown document: its table header to the fence,
    /// with every comment removed.
    ///
    /// Scoped to the block rather than the whole document, because a key named
    /// in the rules list is not a key shown in the shape: the point of the guard
    /// is that the block an author copies carries it.
    ///
    /// Comments are stripped on the same rule as `tests/documented.rs`'s
    /// `uncommented`, because a commented-out key is not a key. `url` and
    /// `credential` were comments in this block - the `http` shape, spelled out
    /// beside the `stdio` one - and a `contains` over the raw text passed on
    /// both, which is the omission the guard exists to catch.
    fn mcp_block(document: &str) -> String {
        let mut lines = document
            .lines()
            .skip_while(|line| !line.trim_start().starts_with("[[mcp]]"));
        let mut block = String::new();
        for line in lines.by_ref() {
            if line.trim_start().starts_with("```") {
                break;
            }
            block.push_str(uncommented(line));
            block.push('\n');
        }
        block
    }

    /// One line with its comment removed.
    ///
    /// A `#` inside a string is part of the value; no example here has one, and
    /// refusing to guess keeps this honest.
    fn uncommented(line: &str) -> &str {
        match line.find('#') {
            Some(index) if !line[..index].contains('"') => &line[..index],
            _ => line,
        }
    }

    /// Every tool is `skill.server.tool`, whatever the catalog holds.
    ///
    /// Unconditional rather than "when two skills bring the same server": a
    /// conditional name would change under a skill the moment another skill was
    /// installed beside it, and an author cannot write down a name that changes.
    /// The second assertion is the case the item names, and it is now a
    /// different name rather than a collision.
    #[test]
    fn skill_mcp_a_tool_name_is_always_qualified_by_its_skill() -> TestResult {
        let obsidian = only_declaration(
            "[[mcp]]\nname = \"obsidian\"\ntransport = \"stdio\"\ncommand = \"obsidian-mcp\"\n",
        )?;
        assert_eq!(obsidian.exposed_server("triage"), "triage.obsidian");
        assert_eq!(
            obsidian.exposed_tool("triage", "read_note"),
            "triage.obsidian.read_note"
        );
        assert_eq!(
            obsidian.exposed_tool("changelog", "read_note"),
            "changelog.obsidian.read_note",
            "two skills bringing one server name shared a tool name"
        );
        Ok(())
    }

    /// Silence is `Ask` for a destructive tool and `Allow` for a read-only one.
    ///
    /// This is X7.5's `permission_a_destructive_tool_is_never_released_by_silence`
    /// at the skill layer: `mcp.call`'s class default is `deny`, so a profile
    /// with no rule for a tool must not release a destructive one.
    #[test]
    fn permission_intersection_a_destructive_tool_is_asked_about_by_silence() -> TestResult {
        let declaration = only_declaration(
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             tools = [\"search\", \"delete_note\"]\n",
        )?;
        let listed = [("search", false), ("delete_note", true)];

        let granted = declaration.effective_tools("triage", &listed, &NoOpinion)?;
        assert_eq!(granted.len(), 2);
        assert_eq!(granted[0].tool(), "search");
        assert_eq!(granted[0].reach(), Reach::Allow);
        assert_eq!(granted[1].tool(), "delete_note");
        assert!(granted[1].destructive());
        assert_eq!(
            granted[1].reach(),
            Reach::Ask,
            "silence released a destructive tool"
        );
        Ok(())
    }

    /// The profile's answers are honoured in both directions.
    #[test]
    fn permission_intersection_honours_a_profile_that_answers() -> TestResult {
        let declaration = only_declaration(
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             tools = [\"search\", \"delete_note\"]\n",
        )?;
        let listed = [("search", false), ("delete_note", true)];

        let mut profile: BTreeMap<String, Reach> = BTreeMap::new();
        profile.insert("triage.obsidian/delete_note".to_owned(), Reach::Allow);
        profile.insert("triage.obsidian/search".to_owned(), Reach::Allow);
        let granted = declaration.effective_tools("triage", &listed, &profile)?;
        assert_eq!(
            granted[0].reach(),
            Reach::Allow,
            "an allow was not honoured"
        );
        assert_eq!(
            granted[1].reach(),
            Reach::Allow,
            "an allow was not honoured for the second tool"
        );

        // An explicit `ask` is a question, not a release.
        let mut asking: BTreeMap<String, Reach> = BTreeMap::new();
        asking.insert("triage.obsidian/search".to_owned(), Reach::Ask);
        assert_eq!(
            declaration.effective_tools("triage", &listed, &asking)?[0].reach(),
            Reach::Ask
        );
        Ok(())
    }

    /// The intersection is the declaration's set, never the profile's.
    ///
    /// A tool the skill did not declare is not exposed however much the profile
    /// allows, and a tool the server does not list cannot be declared into
    /// existence.
    #[test]
    fn permission_intersection_is_the_declaration_and_not_the_profile() -> TestResult {
        let declaration = only_declaration(
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             tools = [\"search\", \"not_listed\"]\n",
        )?;
        let listed = [("search", false), ("delete_note", true)];
        let mut profile: BTreeMap<String, Reach> = BTreeMap::new();
        profile.insert("triage.obsidian/delete_note".to_owned(), Reach::Allow);
        profile.insert("triage.obsidian/search".to_owned(), Reach::Allow);

        let granted = declaration.effective_tools("triage", &listed, &profile)?;
        assert_eq!(
            granted.iter().map(ToolGrant::tool).collect::<Vec<_>>(),
            ["search"],
            "the profile added a tool the skill did not declare, or a listed tool \
             appeared that the server never listed"
        );
        Ok(())
    }

    /// One installed skill, for the tests that need the whole type.
    ///
    /// The declaration is read through [`crate::replen_skills::manifest::parse`], so the rules
    /// the reader enforces - `subprocess` for a `stdio` server, `network` for an
    /// `http` one - have already been applied before the intersection is asked.
    fn installed(name: &str, body: &str) -> Result<Skill, Box<dyn std::error::Error>> {
        let directory = TempDir::new(&format!("skills-mcp-{name}"))?;
        let root = directory.path().join("skills");
        let skill = root.join(name);
        std::fs::create_dir_all(&skill)?;
        let path = skill.join(crate::replen_skills::manifest::MANIFEST);
        std::fs::write(&path, manifest(name, body))?;
        Ok(crate::replen_skills::manifest::parse(
            &path,
            crate::replen_skills::schema::Layer::Workspace,
        )?)
    }

    /// A server whose capability the caller does not hold is refused at load.
    ///
    /// This is the item's evidence: a skill requesting network when the agent
    /// has none is refused, and the refusal names the skill, the server and the
    /// capability. It is not a `Deny` at the first call, which is the time the
    /// item rejects.
    #[test]
    fn permission_intersection_a_capability_the_caller_lacks_is_refused() -> TestResult {
        let skill = installed(
            "triage",
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             tools = [\"read_note\"]\n\
             [permissions]\n\
             subprocess = true\n",
        )?;
        let listed: &[(&str, &[(&str, bool)])] = &[("obsidian", &[("read_note", false)])];

        let refusal = skill
            .effective_mcp(&PermissionSet::empty(), listed, &NoOpinion)
            .err()
            .ok_or("a caller with no `subprocess` was handed a `stdio` server")?;
        assert_eq!(refusal.subject(), "triage.obsidian");
        assert_eq!(refusal.capability_needed(), Some(Capability::Subprocess));
        assert!(
            refusal.to_string().contains("subprocess"),
            "the refusal did not name the capability: {refusal}"
        );

        // The same declaration, with the capability the caller holds, is handed
        // over - and the tool is named for the model.
        let caller =
            PermissionSet::empty().with_subprocess(crate::replen_skills::HostPermission::Allowed);
        let granted = skill.effective_mcp(&caller, listed, &NoOpinion)?;
        assert_eq!(granted.len(), 1);
        assert_eq!(granted[0].exposed(), "triage.obsidian.read_note");
        assert_eq!(granted[0].server(), "triage.obsidian");
        assert_eq!(granted[0].tool(), "read_note");

        // An `http` server asks for `network` instead, so a caller that holds
        // `subprocess` still does not reach it.
        let notes = installed(
            "notes",
            "[[mcp]]\n\
             name = \"notes\"\n\
             transport = \"http\"\n\
             url = \"https://notes.example/mcp\"\n\
             tools = [\"search\"]\n\
             [permissions]\n\
             network = true\n",
        )?;
        let listed: &[(&str, &[(&str, bool)])] = &[("notes", &[("search", false)])];
        let refusal = notes
            .effective_mcp(&caller, listed, &NoOpinion)
            .err()
            .ok_or("a caller with no `network` was handed an `http` server")?;
        assert_eq!(refusal.subject(), "notes.notes");
        assert_eq!(refusal.capability_needed(), Some(Capability::Network));
        assert!(
            notes
                .effective_mcp(
                    &PermissionSet::empty()
                        .with_network(crate::replen_skills::HostPermission::Allowed),
                    listed,
                    &NoOpinion
                )
                .is_ok(),
            "a caller holding `network` was refused an `http` server"
        );
        Ok(())
    }

    /// A tool the caller's profile denies is refused, not granted as a `Deny`.
    #[test]
    fn permission_intersection_a_denied_tool_is_refused() -> TestResult {
        let declaration = only_declaration(
            "[[mcp]]\n\
             name = \"obsidian\"\n\
             transport = \"stdio\"\n\
             command = \"obsidian-mcp\"\n\
             tools = [\"search\", \"delete_note\"]\n",
        )?;
        let listed = [("search", false), ("delete_note", true)];

        let mut denying: BTreeMap<String, Reach> = BTreeMap::new();
        denying.insert("triage.obsidian/search".to_owned(), Reach::Deny);
        let refusal = declaration
            .effective_tools("triage", &listed, &denying)
            .err()
            .ok_or("a denied tool was carried as a call-time `Deny`")?;
        assert_eq!(refusal.subject(), "triage.obsidian.search");
        assert_eq!(
            refusal.capability_needed(),
            None,
            "a tool refusal is not a capability refusal"
        );

        // The deny is per resource: the same server's other tool is untouched,
        // and a deny under the *unqualified* server name is not a rule for this
        // skill's server at all.
        let mut unqualified: BTreeMap<String, Reach> = BTreeMap::new();
        unqualified.insert("obsidian/search".to_owned(), Reach::Deny);
        let granted = declaration.effective_tools("triage", &listed, &unqualified)?;
        assert_eq!(granted.len(), 2, "another skill's server rule was applied");
        assert_eq!(granted[0].exposed(), "triage.obsidian.search");
        Ok(())
    }

    #[test]
    fn a_broker_key_is_lowercase_and_dotted() {
        assert!(is_broker_key("mcp.obsidian"));
        assert!(is_broker_key("provider.anthropic"));
        assert!(is_broker_key("mcp.notes-2"));
        assert!(!is_broker_key(""));
        assert!(!is_broker_key("MCP.obsidian"));
        assert!(!is_broker_key("sk-live/abc"));
        assert!(!is_broker_key("a=b"));
        assert!(!is_broker_key("two words"));
        assert!(!is_broker_key(".leading"));
        assert!(!is_broker_key("trailing."));
        assert!(!is_broker_key("doubled..dot"));
    }
}
