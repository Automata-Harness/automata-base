//! The argv the launcher reads, which is the profile it was handed.
//!
//! This parser is written out rather than imported because `automata-sandbox-exec`
//! has no runtime dependencies. That is deliberate: it is the process that
//! applies the ruleset, and a launcher that linked a library to decide what to
//! confine would be trusting that library with the boundary. The format is the
//! same text `automata_sandbox::Profile::launcher_args` writes:
//!
//! ```text
//! --cwd PATH --net MODE [--ro PATH]... [--rx PATH]... [--rw PATH]... --
//! ```
//!
//! Everything here is refused rather than repaired. An unknown flag is a
//! refusal, a flag with no value is a refusal, a missing `--` is a refusal, and
//! a path that is not absolute, does not exist, climbs with `..` or is `/` is a
//! refusal that names the path. A launcher that guessed would be a launcher
//! whose ruleset is not the one the caller wrote down.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use crate::error::Refusal;

/// The usage text, printed when the argv is not this format.
pub const USAGE: &str = "\
usage: automata-sandbox-exec [profile] -- program [args...]
       automata-sandbox-exec [profile] --explain
       automata-sandbox-exec [profile] --probe OP:TARGET

Applies a landlock ruleset to itself, then execs the program. A profile that
cannot be applied is exit 2 and the program is not run: a process that cannot be
confined does not start.

profile:
  --cwd PATH        the working directory, inside a grant
  --net MODE        off | on | proxy:HOST:PORT
  --ro PATH         read and list
  --rx PATH         read, list and execute
  --rw PATH         read, list, create files, directories, symlinks, sockets
                    and FIFOs in, write to, rename within and remove from; a
                    device node is not creatable
  --                end of the profile; the program follows

without a program:
  --explain         print the ruleset that would be applied, apply nothing
  --probe OP:TARGET apply the ruleset, then do OP to TARGET and report it
                    OP is read, list, write, execute, connect, udp, unix or ioctl
                    `udp` takes HOST:PORT, `unix` takes a socket path

exit codes:
  0  the program ran, or the report was printed
  2  refused; the program did not run
";

/// What may be done to a granted path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Read and list.
    Read,
    /// Read, list and execute.
    ReadExecute,
    /// Read, list, create files, directories, symlinks, sockets and FIFOs in,
    /// write to, rename within and remove from. Device nodes are not included.
    ReadWrite,
}

impl Access {
    fn from_flag(flag: &str) -> Option<Self> {
        match flag {
            "--ro" => Some(Self::Read),
            "--rx" => Some(Self::ReadExecute),
            "--rw" => Some(Self::ReadWrite),
            _ => None,
        }
    }

    /// The short form a report shows.
    #[must_use]
    pub const fn short(self) -> &'static str {
        match self {
            Self::Read => "ro",
            Self::ReadExecute => "rx",
            Self::ReadWrite => "rw",
        }
    }
}

/// One grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// The path, resolved.
    pub path: PathBuf,
    /// What may be done to it.
    pub access: Access,
}

/// What the process may reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Network {
    /// A network namespace with no route out of it.
    ///
    /// The namespace's own loopback device exists and starts down; the process
    /// is uid 0 in its user namespace and can bring it up, but that loopback
    /// reaches only the namespace, never the host or another one.
    Off,
    /// TCP to one loopback port.
    Proxy {
        /// The proxy's host, as written.
        host: String,
        /// The proxy's port.
        port: u16,
    },
    /// Nothing is restricted.
    On,
}

impl Network {
    /// Whether the mode needs a network namespace of its own.
    #[must_use]
    pub const fn needs_namespace(&self) -> bool {
        matches!(self, Self::Off)
    }

    /// Whether this mode can be honoured without landlock's network support.
    ///
    /// `off` can, because the namespace is what removes the route; `proxy`
    /// cannot, because a port rule is the only thing that narrows it.
    #[must_use]
    pub const fn needs_landlock_net(&self) -> bool {
        matches!(self, Self::Proxy { .. })
    }

    /// The mode as a clause a sentence can carry.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Off => "off - a network namespace with no route out of it".to_owned(),
            Self::On => "on - unrestricted".to_owned(),
            Self::Proxy { host, port } => {
                format!("proxy - TCP to {} only", host_and_port(host, *port))
            }
        }
    }

    /// The URL the program is told to use, for the one mode that has a proxy.
    ///
    /// A bare IPv6 host is bracketed: `http://::1:3128` is not a URL, because
    /// the colons of the address and the colon before the port cannot be told
    /// apart without them. `automata_sandbox::Endpoint::url` writes the same form,
    /// and the two sides are tested against the same literal.
    #[must_use]
    pub fn proxy_url(&self) -> Option<String> {
        match self {
            Self::Proxy { host, port } => Some(format!("http://{}", host_and_port(host, *port))),
            Self::Off | Self::On => None,
        }
    }

    fn parse(text: &str) -> Result<Self, Refusal> {
        match text {
            "off" => Ok(Self::Off),
            "on" => Ok(Self::On),
            other => {
                let endpoint = other.strip_prefix("proxy:").ok_or_else(|| {
                    Refusal::profile(format!(
                        "`{other}` is not a network mode; the three are `off`, `on` and \
                         `proxy:HOST:PORT`"
                    ))
                })?;
                let (host, port) = endpoint.rsplit_once(':').ok_or_else(|| {
                    Refusal::profile(format!("`{other}` needs a `:PORT` after the host"))
                })?;
                let port: u16 = port.parse().map_err(|_| {
                    Refusal::profile(format!("`{port}` is not a port in `{other}`"))
                })?;
                if port == 0 {
                    return Err(Refusal::profile(format!(
                        "port 0 is not a proxy in `{other}`"
                    )));
                }
                if host.is_empty() {
                    return Err(Refusal::profile(format!("`{other}` has no host")));
                }
                let bare = host.trim_start_matches('[').trim_end_matches(']');
                // The same four shapes `automata_sandbox::NetworkMode::is_loopback`
                // accepts. The two parsers are separate on purpose, so the
                // list is kept in step by a test on each side rather than by
                // one side importing the other.
                let loopback = bare.eq_ignore_ascii_case("localhost")
                    || bare == "::1"
                    || bare.starts_with("127.")
                    || bare.eq_ignore_ascii_case("ip6-localhost");
                if !loopback {
                    return Err(Refusal::profile(format!(
                        "the proxy endpoint {host}:{port} is not loopback; `proxy` reaches the \
                         local proxy and nothing else"
                    )));
                }
                Ok(Self::Proxy {
                    host: bare.to_owned(),
                    port,
                })
            }
        }
    }
}

/// `HOST:PORT`, with an IPv6 literal bracketed so the colons parse.
fn host_and_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// What the launcher does once the ruleset is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Replace this process with the program.
    Exec {
        /// The program.
        program: OsString,
        /// Its arguments.
        args: Vec<OsString>,
    },
    /// Print the ruleset and apply nothing.
    Explain,
    /// Apply the ruleset, then perform one operation and report it.
    Probe {
        /// The operation.
        op: Op,
        /// What to do it to.
        target: String,
    },
}

/// One operation a probe can perform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Open a file and read it.
    Read,
    /// Enumerate a directory.
    List,
    /// Create and write a file.
    Write,
    /// Execute a program.
    Execute,
    /// Open a TCP connection.
    Connect,
    /// Send one UDP datagram.
    SendUdp,
    /// Connect to a pathname unix socket.
    ConnectUnix,
    /// Ask a device for its window size, which is a driver ioctl.
    Ioctl,
}

impl Op {
    /// The op as a noun a sentence can carry.
    #[must_use]
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::List => "listing",
            Self::Write => "write",
            Self::Execute => "execution",
            Self::Connect => "connection",
            Self::SendUdp => "udp send",
            Self::ConnectUnix => "unix connection",
            Self::Ioctl => "device ioctl",
        }
    }

    fn parse(text: &str) -> Result<Self, Refusal> {
        match text {
            "read" => Ok(Self::Read),
            "list" => Ok(Self::List),
            "write" => Ok(Self::Write),
            "execute" => Ok(Self::Execute),
            "connect" => Ok(Self::Connect),
            "udp" => Ok(Self::SendUdp),
            "unix" => Ok(Self::ConnectUnix),
            "ioctl" => Ok(Self::Ioctl),
            other => Err(Refusal::profile(format!(
                "`{other}` is not a probe operation; the eight are read, list, write, execute, \
                 connect, udp, unix and ioctl"
            ))),
        }
    }
}

/// A parsed and validated profile, plus what to do with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The working directory.
    pub cwd: PathBuf,
    /// What the process may reach.
    pub network: Network,
    /// Every grant, resolved.
    pub rules: Vec<Rule>,
    /// What to do once the ruleset is on.
    pub action: Action,
}

impl Plan {
    /// Read the argv, and refuse anything that is not this format.
    ///
    /// # Errors
    ///
    /// Refuses an unknown flag, a flag with no value, a missing `--`, a second
    /// action, a path that is not absolute, does not exist, climbs with `..` or
    /// is `/`, and a working directory no grant covers.
    pub fn parse(argv: &[OsString]) -> Result<Self, Refusal> {
        let mut cwd: Option<PathBuf> = None;
        let mut network: Option<Network> = None;
        let mut rules: Vec<Rule> = Vec::new();
        let mut action: Option<Action> = None;
        let mut saw_separator = false;
        let mut index = 0;

        while index < argv.len() {
            let flag = argv[index].to_string_lossy().into_owned();
            if flag == "--" {
                index += 1;
                saw_separator = true;
                break;
            }
            if flag == "--explain" {
                set_action(&mut action, Action::Explain)?;
                index += 1;
                continue;
            }
            let takes_value = Access::from_flag(&flag).is_some()
                || matches!(flag.as_str(), "--cwd" | "--net" | "--probe");
            if !takes_value {
                let hint = if flag.starts_with('-') {
                    String::new()
                } else {
                    "; a program follows the `--` separator".to_owned()
                };
                return Err(Refusal::profile(format!(
                    "`{flag}` is not a launcher flag{hint}\n\n{USAGE}"
                )));
            }
            let value = argv
                .get(index + 1)
                .ok_or_else(|| Refusal::profile(format!("`{flag}` has no value\n\n{USAGE}")))?
                .to_string_lossy()
                .into_owned();
            if let Some(access) = Access::from_flag(&flag) {
                rules.push(Rule {
                    path: resolve_grant(&value)?,
                    access,
                });
            } else if flag == "--cwd" {
                cwd = Some(resolve_required("working directory", &value)?);
            } else if flag == "--net" {
                network = Some(Network::parse(&value)?);
            } else {
                let (op, target) = value.split_once(':').ok_or_else(|| {
                    Refusal::profile(format!("`--probe {value}` needs `OP:TARGET`"))
                })?;
                set_action(
                    &mut action,
                    Action::Probe {
                        op: Op::parse(op)?,
                        target: target.to_owned(),
                    },
                )?;
            }
            index += 2;
        }

        if index < argv.len() {
            if action.is_some() {
                return Err(Refusal::profile(
                    "a program was given beside `--explain` or `--probe`; give one or the other"
                        .to_owned(),
                ));
            }
            action = Some(Action::Exec {
                program: argv[index].clone(),
                args: argv[index + 1..].to_vec(),
            });
        } else if action.is_none() && !saw_separator {
            return Err(Refusal::profile(format!(
                "the profile does not end in `--`, so there is no program\n\n{USAGE}"
            )));
        }

        let action = action.ok_or_else(|| {
            Refusal::profile(format!("no program and no report was asked for\n\n{USAGE}"))
        })?;
        let cwd = cwd.ok_or_else(|| Refusal::profile("no `--cwd` was given".to_owned()))?;
        let network = network.ok_or_else(|| {
            Refusal::profile(
                "no `--net` was given; a profile with no network mode is not a profile".to_owned(),
            )
        })?;

        let plan = Self {
            cwd,
            network,
            rules,
            action,
        };
        plan.validate()?;
        Ok(plan)
    }

    /// Whether the working directory is inside a grant.
    ///
    /// # Errors
    ///
    /// Refuses a working directory no grant covers, naming the directory. A
    /// process that starts in a directory it cannot read fails as a broken
    /// interpreter, and nobody would suspect the profile.
    pub fn validate(&self) -> Result<(), Refusal> {
        let covered = self
            .rules
            .iter()
            .any(|rule| self.cwd.starts_with(&rule.path));
        if covered {
            Ok(())
        } else {
            Err(Refusal::profile(format!(
                "the working directory {} is inside no grant; the profile grants {}",
                self.cwd.display(),
                self.describe_rules()
            )))
        }
    }

    /// Every grant on one line, for a refusal that has to say what was allowed.
    #[must_use]
    pub fn describe_rules(&self) -> String {
        if self.rules.is_empty() {
            return "nothing".to_owned();
        }
        self.rules
            .iter()
            .map(|rule| format!("{} {}", rule.access.short(), rule.path.display()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The program the plan would exec, if it execs one.
    #[must_use]
    pub fn program(&self) -> Option<String> {
        match &self.action {
            Action::Exec { program, .. } => Some(program.to_string_lossy().into_owned()),
            Action::Explain | Action::Probe { .. } => None,
        }
    }
}

fn set_action(slot: &mut Option<Action>, action: Action) -> Result<(), Refusal> {
    if slot.is_some() {
        return Err(Refusal::profile(
            "one action per run: `--explain`, `--probe` or a program".to_owned(),
        ));
    }
    *slot = Some(action);
    Ok(())
}

/// A path that must exist, named by what it was for.
fn resolve_required(what: &'static str, path: &str) -> Result<PathBuf, Refusal> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(Refusal::profile(format!(
            "the {what} {} is not an absolute path",
            path.display()
        )));
    }
    path.canonicalize()
        .map_err(|error| Refusal::profile(format!("no {what} at {}: {error}", path.display())))
}

/// A grant's path, refused in the four shapes a grant must not have.
fn resolve_grant(path: &str) -> Result<PathBuf, Refusal> {
    let written = Path::new(path);
    if !written.is_absolute() {
        return Err(Refusal::profile(format!(
            "cannot grant {path}: it is not an absolute path"
        )));
    }
    if written
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(Refusal::profile(format!(
            "cannot grant {path}: it climbs with a `..` component; resolve it before writing \
             it down"
        )));
    }
    let resolved = written.canonicalize().map_err(|error| {
        Refusal::profile(format!("cannot grant {path}: it does not exist: {error}"))
    })?;
    if resolved.parent().is_none() {
        return Err(Refusal::profile(format!(
            "cannot grant {path}: a grant on `/` is the whole filesystem, not a sandbox"
        )));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::{Access, Network, Op, Plan};
    use std::ffi::OsString;

    fn argv(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn a_flag_with_no_value_is_refused() {
        let error = Plan::parse(&argv(&["--cwd"])).err();
        assert!(error.is_some(), "a flag with no value must be refused");
    }

    #[test]
    fn an_unknown_flag_is_refused_and_named() {
        let error = Plan::parse(&argv(&["--read-everything", "/", "--"]))
            .err()
            .map_or_default(|error| error.message().to_owned());
        assert!(
            error.contains("--read-everything"),
            "the refusal must name the flag: {error}"
        );
    }

    #[test]
    fn a_relative_grant_is_refused_and_named() {
        let error = Plan::parse(&argv(&["--ro", "relative/path", "--"]))
            .err()
            .map_or_default(|error| error.message().to_owned());
        assert!(
            error.contains("relative/path"),
            "the refusal must name the path: {error}"
        );
    }

    #[test]
    fn the_access_flags_are_the_three_the_profile_writes() {
        assert_eq!(Access::from_flag("--ro"), Some(Access::Read));
        assert_eq!(Access::from_flag("--rx"), Some(Access::ReadExecute));
        assert_eq!(Access::from_flag("--rw"), Some(Access::ReadWrite));
        assert_eq!(Access::from_flag("--read"), None);
    }

    #[test]
    fn a_proxy_that_is_not_loopback_is_refused_and_named() {
        let error = Network::parse("proxy:10.0.0.1:3128")
            .err()
            .map_or_default(|error| error.message().to_owned());
        assert!(
            error.contains("10.0.0.1"),
            "the refusal must name the endpoint: {error}"
        );
    }

    #[test]
    fn the_three_network_modes_parse() {
        assert_eq!(Network::parse("off"), Ok(Network::Off));
        assert_eq!(Network::parse("on"), Ok(Network::On));
        assert_eq!(
            Network::parse("proxy:127.0.0.1:3128"),
            Ok(Network::Proxy {
                host: "127.0.0.1".to_owned(),
                port: 3128
            })
        );
    }

    #[test]
    fn ip6_localhost_is_a_loopback_name() {
        assert_eq!(
            Network::parse("proxy:ip6-localhost:3128"),
            Ok(Network::Proxy {
                host: "ip6-localhost".to_owned(),
                port: 3128
            }),
            "the names automata_sandbox::Endpoint::is_loopback accepts are the names this parser \
             accepts"
        );
    }

    #[test]
    fn a_proxy_url_brackets_an_ipv6_literal() {
        for (mode, expected) in [
            ("proxy:127.0.0.1:3128", "http://127.0.0.1:3128"),
            ("proxy:[::1]:3128", "http://[::1]:3128"),
            ("proxy:localhost:8080", "http://localhost:8080"),
        ] {
            let network = Network::parse(mode);
            let network = match network {
                Ok(network) => network,
                Err(error) => panic!("{mode} must parse: {error}"),
            };
            assert_eq!(network.proxy_url().as_deref(), Some(expected), "{mode}");
        }
        assert_eq!(Network::Off.proxy_url(), None);
        assert_eq!(Network::On.proxy_url(), None);
        assert!(
            Network::parse("proxy:[::1]:3128")
                .is_ok_and(|network| network.describe().contains("[::1]:3128")),
            "the description must spell the endpoint the same way as the URL"
        );
    }

    #[test]
    fn the_eight_probe_operations_parse() {
        for (text, op) in [
            ("read", Op::Read),
            ("list", Op::List),
            ("write", Op::Write),
            ("execute", Op::Execute),
            ("connect", Op::Connect),
            ("udp", Op::SendUdp),
            ("unix", Op::ConnectUnix),
            ("ioctl", Op::Ioctl),
        ] {
            assert_eq!(Op::parse(text), Ok(op), "{text}");
        }
        assert!(Op::parse("delete").is_err());
    }
}
