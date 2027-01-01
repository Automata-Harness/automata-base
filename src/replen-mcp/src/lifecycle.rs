//! From a declared server to a transport: the handover, not a second supervisor.
//!
//! `SPEC.md` 5, layer 3, lets a skill bring an MCP server with it. What the
//! skill crate reads is a declaration - a name, a transport, a program or a URL,
//! the environment it may see, the broker key its credential comes from, and the
//! tools it intends. This module is the other side of that boundary: it turns the
//! launch half into the two things this crate already knows how to run, a
//! [`ChildSpec`] and an [`HttpTransport`].
//!
//! # The data crosses, and the type does not
//!
//! `replen-skills` and `replen-mcp` have no census edge between them, and adding one is
//! a plan amendment neither item claimed. So a [`Plan`] is built from the pieces
//! a declaration exposes, and the adapter that reads one into the other is one
//! function in the crate that holds both. Nothing here parses a `SKILL.toml`, and
//! nothing in the skills crate spawns a process.
//!
//! That is the *same* reason [`crate::replen_mcp::Gate`] and [`crate::replen_mcp::SecretBroker`] are
//! traits - a caller answers them - but it is not the reason their shipped
//! adapters live here: those are `replen-mcp`'s types, so `replen-mcp` is the crate
//! whose `impl` the orphan rule permits.
//!
//! # Why a plan is not a supervisor
//!
//! It has no timer, no clock, no retry loop and no state beyond the numbers the
//! declaration gave it. That is deliberate, and it is the reason this module is
//! small:
//!
//! - **health** is [`crate::replen_mcp::Client::health`]'s, set by the transport that failed;
//! - **the restart bound** is [`crate::replen_mcp::Client::restart`]'s, and [`Plan::client`]
//!   is the one place the budget is handed over;
//! - **idleness** is the daemon's, because it holds the clock that sees the
//!   calls - [`crate::replen_mcp::Client::idle_shutdown`] says so at length, and a second
//!   scheduler here would disagree with it about which one stops a server a call
//!   is about to reach.
//!
//! A `Plan` that gained any of those would be the second supervisor this item
//! exists to avoid: `crates/replen-kernel` owns processes for the whole daemon, and
//! an MCP server is one of its children, not a lifecycle of its own.
//!
//! # What a failed start is
//!
//! [`Plan::transport`] returns the spawn's refusal unchanged, so it names the
//! server the way [`McpError`] always does. Recording that against the one skill
//! that declared the server is the caller's job, because the skill name is not
//! this crate's data: `crate::replen_skills::Degradations` is where it goes. That crate
//! carries the record and its per-skill grouping; the `doctor` line and the
//! skill notice that read it are a child item, so nothing in this handover
//! prints one.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use crate::replen_sandbox::Launcher;

use crate::replen_mcp::child::{ChildSpec, EnvAllowlist};
use crate::replen_mcp::client::Client;
use crate::replen_mcp::error::McpError;
use crate::replen_mcp::gate::Gate;
use crate::replen_mcp::http::{Exchange, HttpTransport};
use crate::replen_mcp::secret::{Credential, SecretBroker};
use crate::replen_mcp::stdio::StdioTransport;
use crate::replen_mcp::transport::Transport;

/// The restarts a server is given when the declaration names none.
///
/// The same three [`Client`]'s own default carries: a server that dies four
/// times is a server somebody has to look at, and the two defaults disagreeing
/// would make the plan a quiet narrowing of the client's rule.
pub const DEFAULT_RESTARTS: u32 = 3;

/// How one declared server is launched, and the bound it runs under.
#[derive(Debug, Clone)]
pub struct Plan {
    server: String,
    launch: Launch,
    restarts: u32,
}

/// The half of a declaration that says where the server is.
#[derive(Debug, Clone)]
enum Launch {
    /// A program under the sandbox launcher.
    Stdio(ChildSpec),
    /// An endpoint that is already running.
    Http {
        /// The endpoint.
        url: String,
        /// The broker key its credential is resolved from, when it needs one.
        credential: Option<Credential>,
    },
}

impl Plan {
    /// A `stdio` server: a program the sandbox launcher runs.
    ///
    /// `launcher` is `replen-sandbox`'s [`Launcher`], and `profile` is
    /// `crate::replen_sandbox::Profile::launcher_args`'s argv, opaque and `--`-terminated.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when the program is empty, or the profile
    /// does not end with `--`.
    pub fn stdio(
        server: impl Into<String>,
        launcher: &Launcher,
        profile: Vec<OsString>,
        program: impl Into<OsString>,
    ) -> Result<Self, McpError> {
        let server = server.into();
        let spec = ChildSpec::new(server.clone(), launcher, profile, program)?;
        Ok(Self {
            server,
            launch: Launch::Stdio(spec),
            restarts: DEFAULT_RESTARTS,
        })
    }

    /// An `http` server: an endpoint that is already running.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when the URL is not `http://` or `https://`
    /// with a host.
    pub fn http(server: impl Into<String>, url: impl Into<String>) -> Result<Self, McpError> {
        let server = server.into();
        let url = url.into();
        // The endpoint is checked now rather than at the first send: a
        // declaration is read once, and an endpoint that is not a URL is a
        // refusal an author can act on, not a call that fails at use.
        let _checked = HttpTransport::new(server.clone(), url.clone(), Box::new(NoExchange))?;
        Ok(Self {
            server,
            launch: Launch::Http {
                url,
                credential: None,
            },
            restarts: DEFAULT_RESTARTS,
        })
    }

    /// The refusal for a key that only a `stdio` server has.
    ///
    /// An `http` server is already running and this harness does not start it,
    /// so an argv, a working directory or a stderr artifact is a declaration
    /// nobody reads. The reader refuses the same key
    /// ([`crate::replen_mcp::mcp`]'s `check_keys_for` in the skills crate), and a plan that
    /// is built by hand refuses it here rather than dropping it in silence: a
    /// `with_*` that quietly did nothing would make a test pass over a launch
    /// that is not the one the declaration asked for.
    fn stdio_only(&self, key: &str, reason: &str) -> McpError {
        McpError::Config {
            subject: self.server.clone(),
            reason: format!("`{key}` belongs to a `stdio` server: {reason}"),
        }
    }

    /// The program's arguments, for a `stdio` server.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when the plan is an `http` server.
    pub fn with_args(mut self, args: Vec<OsString>) -> Result<Self, McpError> {
        match self.launch {
            Launch::Stdio(spec) => {
                self.launch = Launch::Stdio(spec.with_args(args));
                Ok(self)
            }
            Launch::Http { .. } => Err(self.stdio_only(
                "args",
                "an `http` server is already running, so it takes no arguments",
            )),
        }
    }

    /// The variables the child may see, by name.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when the plan is an `http` server, and when
    /// a name is empty, carries `=` or a NUL, or is `*` - the same refusal
    /// [`EnvAllowlist::from_names`] makes, asked at the moment the declaration
    /// becomes a launch.
    pub fn with_env(mut self, names: &[&str]) -> Result<Self, McpError> {
        if matches!(self.launch, Launch::Http { .. }) {
            return Err(
                self.stdio_only("env", "an `http` server inherits nothing from this harness")
            );
        }
        let env = EnvAllowlist::from_names(names)?;
        if let Launch::Stdio(spec) = self.launch {
            self.launch = Launch::Stdio(spec.with_env(env));
        }
        Ok(self)
    }

    /// The file the child's stderr is written to.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when the plan is an `http` server.
    pub fn with_stderr(mut self, path: impl Into<PathBuf>) -> Result<Self, McpError> {
        match self.launch {
            Launch::Stdio(spec) => {
                self.launch = Launch::Stdio(spec.with_stderr(path));
                Ok(self)
            }
            Launch::Http { .. } => Err(self.stdio_only(
                "stderr",
                "an `http` server is not a process, so it has no stderr artifact",
            )),
        }
    }

    /// The child's working directory, inside a grant the profile carries.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when the plan is an `http` server.
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Result<Self, McpError> {
        match self.launch {
            Launch::Stdio(spec) => {
                self.launch = Launch::Stdio(spec.with_cwd(cwd));
                Ok(self)
            }
            Launch::Http { .. } => Err(self.stdio_only(
                "cwd",
                "an `http` server is not a process, so it has no working directory",
            )),
        }
    }

    /// The broker key the endpoint's credential is resolved from.
    ///
    /// It is a key, never a value: the transport resolves it per request, so a
    /// rotated token is picked up without a restart.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when the plan is a `stdio` server, which has
    /// no credential of its own: a variable it needs is named in `with_env`, and
    /// the value comes from the parent's environment.
    pub fn with_credential(mut self, credential: Credential) -> Result<Self, McpError> {
        let server = self.server.clone();
        match &mut self.launch {
            Launch::Http {
                credential: slot, ..
            } => {
                *slot = Some(credential);
                Ok(self)
            }
            Launch::Stdio(_) => Err(McpError::Config {
                subject: server,
                reason: format!(
                    "`{}` is a credential key, and a `stdio` server has no credential of its own; \
                     a variable it needs is named in the environment allowlist",
                    credential.key()
                ),
            }),
        }
    }

    /// How many restarts the server may attempt before it stays dead.
    #[must_use]
    pub const fn with_restarts(mut self, restarts: u32) -> Self {
        self.restarts = restarts;
        self
    }

    /// The server this plan launches.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The spec a `stdio` server is spawned from, when this is one.
    #[must_use]
    pub const fn child_spec(&self) -> Option<&ChildSpec> {
        match &self.launch {
            Launch::Stdio(spec) => Some(spec),
            Launch::Http { .. } => None,
        }
    }

    /// The endpoint, when this is an `http` server.
    #[must_use]
    pub fn url(&self) -> Option<&str> {
        match &self.launch {
            Launch::Stdio(_) => None,
            Launch::Http { url, .. } => Some(url),
        }
    }

    /// The credential's broker key, when the endpoint needs one.
    #[must_use]
    pub const fn credential(&self) -> Option<&Credential> {
        match &self.launch {
            Launch::Stdio(_) => None,
            Launch::Http { credential, .. } => credential.as_ref(),
        }
    }

    /// The restart bound handed to [`Plan::client`].
    #[must_use]
    pub const fn restarts(&self) -> u32 {
        self.restarts
    }

    /// Build the transport this plan describes.
    ///
    /// A `stdio` plan spawns the child, so its stderr artifact must be set - the
    /// refusal [`ChildSpec::spawn`] makes, reached here rather than at the first
    /// call. An `http` plan needs the [`Exchange`] that owns the network policy;
    /// `broker` is what resolves its credential, and a credential with no broker
    /// is [`McpError::SecretMissing`] at the first send, not an unauthenticated
    /// request.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Config`] when a `stdio` plan has no stderr artifact or
    /// an `http` plan has no exchange, and the spawn's or the endpoint's refusal
    /// otherwise.
    pub fn transport(
        &self,
        exchange: Option<Box<dyn Exchange>>,
        broker: Option<Box<dyn SecretBroker>>,
    ) -> Result<Box<dyn Transport>, McpError> {
        match &self.launch {
            Launch::Stdio(spec) => Ok(Box::new(StdioTransport::spawn(spec)?)),
            Launch::Http { url, credential } => {
                let Some(exchange) = exchange else {
                    return Err(McpError::Config {
                        subject: self.server.clone(),
                        reason: "an `http` server is reached through an exchange, and this crate \
                                 opens no socket of its own"
                            .to_owned(),
                    });
                };
                let mut transport = HttpTransport::new(self.server.clone(), url.clone(), exchange)?;
                if let Some(credential) = credential {
                    transport = transport.with_credential(credential.clone());
                }
                if let Some(broker) = broker {
                    transport = transport.with_broker(broker);
                }
                Ok(Box::new(transport))
            }
        }
    }

    /// Build the client over a transport this plan started.
    ///
    /// The budget is the plan's, and the gate is required: a client that cannot
    /// ask cannot be built. Health, the restart bound and the idle shutdown are
    /// the client's from here on, which is what keeps this module a handover
    /// rather than a supervisor.
    #[must_use]
    pub fn client(&self, transport: Box<dyn Transport>, gate: Arc<dyn Gate>) -> Client {
        Client::new(self.server.clone(), transport, gate).with_restart_budget(self.restarts)
    }
}

/// An exchange that refuses every request, used only to validate a URL.
///
/// [`Plan::http`] checks the endpoint before it stores it, and
/// [`HttpTransport::new`] is where that check lives. This stands in for the
/// exchange that check does not call, so the validation is the transport's own
/// rather than a second URL parser here.
struct NoExchange;

impl Exchange for NoExchange {
    fn post(
        &mut self,
        _request: &crate::replen_mcp::http::ExchangeRequest,
    ) -> Result<crate::replen_mcp::http::ExchangeResponse, crate::replen_mcp::http::ExchangeError>
    {
        Err(crate::replen_mcp::http::ExchangeError::new(
            crate::replen_errors::ErrorCode::NetBlocked,
            "a plan validates a URL and performs no request",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::sync::Arc;

    use serde_json::json;

    use super::{DEFAULT_RESTARTS, Plan};
    use crate::replen_mcp::error::McpError;
    use crate::replen_mcp::gate::DenyAll;
    use crate::replen_mcp::message::{Id, Message};
    use crate::replen_mcp::secret::Credential;
    use crate::replen_mcp::transport::Transport;
    use crate::replen_sandbox::Launcher;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn profile() -> Vec<OsString> {
        vec![
            OsString::from("--net"),
            OsString::from("off"),
            OsString::from("--"),
        ]
    }

    /// A launcher a plan can carry: a file under the sandbox launcher's own name.
    ///
    /// These tests never start a child - the stdio plan's `transport` is called
    /// with no stderr artifact, which is refused before a spawn - so the script
    /// is never executed and only has to exist, be executable and be named
    /// `replen-sandbox-exec`.
    fn launcher(
        label: &str,
    ) -> Result<(crate::replen_testkit::TempDir, Launcher), Box<dyn std::error::Error>> {
        let root = crate::replen_testkit::TempDir::new(label)?;
        let path = crate::replen_testkit::executable::install(
            root.path(),
            crate::replen_sandbox::LAUNCHER,
            "#!/bin/sh\nexec \"$@\"\n",
        )?;
        let launcher = Launcher::at(path)?;
        Ok((root, launcher))
    }

    fn stdio() -> Result<(crate::replen_testkit::TempDir, Plan), Box<dyn std::error::Error>> {
        let (root, launcher) = launcher("mcp-plan-launcher")?;
        let plan = Plan::stdio("obsidian", &launcher, profile(), "obsidian-mcp")?;
        Ok((root, plan))
    }

    #[test]
    fn lifecycle_a_stdio_plan_builds_the_child_spec_the_declaration_named() -> TestResult {
        let (_root, plan) = stdio()?;
        let plan = plan
            .with_args(vec![OsString::from("--vault"), OsString::from("notes")])?
            .with_env(&["HOME", "HTTPS_PROXY"])?
            .with_stderr("/tmp/opencode/s54/obsidian.log")?
            .with_restarts(1);

        assert_eq!(plan.server(), "obsidian");
        assert_eq!(plan.url(), None);
        assert_eq!(plan.credential(), None);
        assert_eq!(plan.restarts(), 1);
        let spec = plan.child_spec().ok_or("a stdio plan has a child spec")?;
        assert_eq!(spec.server(), "obsidian");
        assert_eq!(spec.env().names(), ["HOME", "HTTPS_PROXY"]);
        assert_eq!(
            spec.stderr(),
            std::path::Path::new("/tmp/opencode/s54/obsidian.log")
        );
        let argv: Vec<String> = spec
            .argv()
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            argv.first().map(String::as_str),
            Some(
                plan.child_spec()
                    .ok_or("a stdio plan has a child spec")?
                    .launcher()
                    .to_str()
                    .unwrap_or_default()
            ),
            "the argv is headed by the sandbox launcher the plan was handed"
        );
        assert_eq!(
            argv.last().map(String::as_str),
            Some("notes"),
            "the program and its arguments are the launcher's tail: {argv:?}"
        );
        Ok(())
    }

    /// A key that belongs to the other transport is refused, not ignored.
    ///
    /// An `http` server is already running, so an argv, an environment, a
    /// stderr artifact and a working directory are all declarations nobody
    /// reads. A `with_*` that quietly did nothing would hand back a plan whose
    /// launch is not the one the declaration asked for, and the reader refuses
    /// the same four keys - so this is the second door asking the same question.
    #[test]
    fn lifecycle_an_http_plan_refuses_a_stdio_key() -> TestResult {
        let error = Plan::http("notes", "https://notes.example/mcp")?
            .with_args(vec![OsString::from("--vault")])
            .err()
            .ok_or("an `http` plan took an argv")?;
        assert!(error.to_string().contains("args"), "{error}");
        assert!(error.to_string().contains("notes"), "{error}");

        let error = Plan::http("notes", "https://notes.example/mcp")?
            .with_env(&["HOME"])
            .err()
            .ok_or("an `http` plan took an environment")?;
        assert!(error.to_string().contains("env"), "{error}");

        let error = Plan::http("notes", "https://notes.example/mcp")?
            .with_stderr("/tmp/opencode/s54/notes.log")
            .err()
            .ok_or("an `http` plan took a stderr artifact")?;
        assert!(error.to_string().contains("stderr"), "{error}");

        let error = Plan::http("notes", "https://notes.example/mcp")?
            .with_cwd("/tmp/opencode/s54")
            .err()
            .ok_or("an `http` plan took a working directory")?;
        assert!(error.to_string().contains("cwd"), "{error}");
        Ok(())
    }

    /// The env names reach the spec through the same allowlist the child uses.
    #[test]
    fn lifecycle_a_plan_refuses_a_wildcard_environment_name() -> TestResult {
        let (_root, plan) = stdio()?;
        let error = plan
            .with_env(&["*"])
            .err()
            .ok_or("`*` was accepted as an environment name")?;
        assert!(error.to_string().contains("ambient environment"), "{error}");
        Ok(())
    }

    /// A credential is an endpoint's, and a `stdio` server has none of its own.
    #[test]
    fn lifecycle_a_plan_refuses_a_credential_on_a_stdio_server() -> TestResult {
        let (_root, plan) = stdio()?;
        let error = plan
            .with_credential(Credential::new("mcp.obsidian"))
            .err()
            .ok_or("a stdio server took a credential")?;
        assert!(error.to_string().contains("mcp.obsidian"), "{error}");
        assert!(
            error.to_string().contains("environment allowlist"),
            "{error}"
        );
        Ok(())
    }

    /// A `stdio` plan with no stderr artifact is refused before it spawns.
    #[test]
    fn lifecycle_a_stdio_plan_without_a_stderr_artifact_is_refused() -> TestResult {
        let (_root, plan) = stdio()?;
        let error = plan
            .transport(None, None)
            .err()
            .ok_or("a plan with no stderr artifact started a child")?;
        assert!(error.to_string().contains("stderr"), "{error}");
        Ok(())
    }

    #[test]
    fn lifecycle_an_http_plan_needs_an_exchange_and_refuses_a_bad_url() -> TestResult {
        let plan = Plan::http("notes", "https://notes.example/mcp")?
            .with_credential(Credential::new("mcp.notes"))?;
        assert_eq!(plan.url(), Some("https://notes.example/mcp"));
        assert_eq!(
            plan.credential().map(Credential::key),
            Some("mcp.notes"),
            "the plan carries the key and not a value"
        );
        assert!(
            plan.child_spec().is_none(),
            "an http plan has no child spec"
        );
        assert_eq!(plan.restarts(), DEFAULT_RESTARTS);

        let error = plan
            .transport(None, None)
            .err()
            .ok_or("an http plan built a transport with no exchange")?;
        assert!(error.to_string().contains("notes"), "{error}");

        assert!(Plan::http("notes", "notes.example/mcp").is_err());
        Ok(())
    }

    /// The credential reaches the transport, and a missing broker refuses by key.
    ///
    /// This is R2.19's rule at the handover: a plan that carries a key and is
    /// given no broker is `SecretMissing` naming the key at the first send, not a
    /// request that goes out unauthenticated.
    #[test]
    fn lifecycle_an_http_plan_carries_the_broker_key_to_the_transport() -> TestResult {
        let plan = Plan::http("notes", "https://notes.example/mcp")?
            .with_credential(Credential::new("mcp.notes"))?;
        let mut transport = plan.transport(Some(Box::new(Refusing)), None)?;
        let message = Message::request(Id::Number(1), "ping", json!({}));
        let error = transport
            .send(&message)
            .err()
            .ok_or("a credential with no broker sent a request")?;
        assert!(matches!(error, McpError::SecretMissing { .. }), "{error:?}");
        assert!(error.to_string().contains("mcp.notes"), "{error}");
        Ok(())
    }

    /// The client is the client's: the plan hands over and stops.
    ///
    /// The budget is spent rather than read. [`crate::replen_mcp::Client`] has no getter for
    /// it, and the spent count starts at zero whatever the bound is, so
    /// `restarts() == 0` would pass for a client built with the default three -
    /// which is the bug this test exists to catch. Seven restarts reach seven,
    /// and the eighth is refused naming seven: a client with the default budget
    /// would have refused at the fourth.
    #[test]
    fn lifecycle_the_plan_hands_the_restart_bound_to_the_client() -> TestResult {
        let (_root, plan) = stdio()?;
        let plan = plan.with_restarts(7);
        let (gate, transport) = (
            Arc::new(DenyAll) as Arc<dyn crate::replen_mcp::Gate>,
            Box::new(Counting) as Box<dyn Transport>,
        );
        let mut client = plan.client(transport, gate);
        assert_eq!(client.server(), "obsidian");
        assert_eq!(client.restarts(), 0);
        assert_eq!(client.health(), crate::replen_mcp::Health::Idle);

        // The handshake fails over a transport that answers nothing; the
        // restart is counted before it is attempted, so the count is the
        // budget's and not the wire's.
        for _ in 0..7 {
            let _ = client.restart(Box::new(Counting));
        }
        assert_eq!(
            client.restarts(),
            7,
            "the client stopped before the plan's bound"
        );
        let error = client
            .restart(Box::new(Counting))
            .err()
            .ok_or("an eighth restart was attempted")?;
        assert!(
            matches!(error, McpError::RestartExhausted { attempts: 7, .. }),
            "{error:?}"
        );
        assert_eq!(plan.restarts(), 7);
        Ok(())
    }

    /// An exchange that refuses, so a test can reach the transport's own checks.
    struct Refusing;

    impl crate::replen_mcp::Exchange for Refusing {
        fn post(
            &mut self,
            _request: &crate::replen_mcp::ExchangeRequest,
        ) -> Result<crate::replen_mcp::ExchangeResponse, crate::replen_mcp::ExchangeError> {
            Err(crate::replen_mcp::ExchangeError::new(
                crate::replen_errors::ErrorCode::NetBlocked,
                "the test performs no request",
            ))
        }
    }

    /// A transport that answers nothing, so a client can be built without a wire.
    struct Counting;

    impl Transport for Counting {
        fn server(&self) -> &'static str {
            "obsidian"
        }

        fn send(&mut self, _message: &Message) -> Result<(), McpError> {
            Ok(())
        }

        fn next(&mut self) -> Result<Message, McpError> {
            Err(McpError::NoReply {
                server: "obsidian".to_owned(),
            })
        }

        fn close(&mut self) -> Result<(), McpError> {
            Ok(())
        }
    }
}
