//! Starting the operator's browser with a profile this session owns.
//!
//! The live tier is a real browser, and this module is the one place that
//! starts it. The rules are the item's:
//!
//! - **The profile is this session's.** `--user-data-dir` points at the
//!   [`Profile`] the adapter owns, never at the operator's profile and never at
//!   a shared "agent" profile. The profile is deleted when the adapter is
//!   dropped, so cookies and storage are born and die with the session.
//! - **The window exists.** No `--headless` by default: the desktop fallback
//!   for a canvas needs a browser window to look at. A caller that truly has no
//!   display can ask for headless explicitly, and that is the caller's stated
//!   limit rather than this module's default.
//! - **No password manager and no background fetching.** The arguments disable
//!   the password manager, extensions, sync, component updates and background
//!   networking. Downloads are blocked by the session
//!   (`browser.setDownloadBehavior`, `denied`), not by a preference here.
//! - **The endpoint is read, not guessed.** The browser prints its `DevTools` or
//!   `BiDi` endpoint on stderr; [`Launch::start`] reads lines from that pipe and
//!   returns the first `ws://` URL, bounded by [`ENDPOINT_TIMEOUT`]. It does not
//!   poll a file and it does not sleep. A Chromium binary prints a `DevTools`
//!   URL, which is CDP and not a `BiDi` endpoint: the live tier reaches a `BiDi`
//!   remote end through `REPLEN_BIDI_URL` or a browser that prints one, because the
//!   two protocols share a transport shape, not a handshake.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use crate::replen_app::browser::profile::Profile;

/// How long a browser has to print an endpoint before the launch is refused.
pub const ENDPOINT_TIMEOUT: Duration = Duration::from_secs(20);

/// Why a browser could not be started, or never named an endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchError {
    /// The program could not be spawned.
    Spawn {
        /// Why.
        reason: String,
    },
    /// The browser started and never printed a `ws://` endpoint.
    NoEndpoint,
    /// The browser did not print an endpoint before [`ENDPOINT_TIMEOUT`].
    Timeout,
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn { reason } => {
                write!(formatter, "cannot start the browser: {reason}")
            }
            Self::NoEndpoint => formatter.write_str("the browser printed no WebSocket endpoint"),
            Self::Timeout => write!(
                formatter,
                "the browser printed no WebSocket endpoint within {} seconds",
                ENDPOINT_TIMEOUT.as_secs()
            ),
        }
    }
}

impl std::error::Error for LaunchError {}

/// Whether the launched browser shows a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrowserMode {
    /// Launch with a visible window.
    Windowed,
    /// Launch without a window.
    Headless,
}

/// One browser launch: the program, the profile, and the arguments.
#[derive(Debug, Clone)]
pub struct Launch {
    program: PathBuf,
    profile: PathBuf,
    headless: bool,
}

impl Launch {
    /// A launch of `program` with `profile`.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>, profile: &Profile) -> Self {
        Self {
            program: program.into(),
            profile: profile.path().to_path_buf(),
            headless: false,
        }
    }

    /// Ask for a headless browser.
    ///
    /// It is off by default because a headless browser has no window for the
    /// desktop fallback; a caller with no display states the limit here.
    #[must_use]
    pub const fn with_headless(mut self, mode: BrowserMode) -> Self {
        self.headless = matches!(mode, BrowserMode::Headless);
        self
    }

    /// The program this launch runs.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The command this launch would run, without running it.
    ///
    /// It exists so a test can read the arguments - the fresh profile, the
    /// window, the disabled password manager - without a browser on the host.
    #[must_use]
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command
            .arg(format!("--user-data-dir={}", self.profile.display()))
            .arg("--remote-debugging-port=0")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-extensions")
            .arg("--disable-sync")
            .arg("--disable-background-networking")
            .arg("--disable-component-update")
            .arg("--disable-default-apps")
            .arg("--disable-features=PasswordManagerOnboarding,AutofillServerCommunication")
            .arg("--password-store=basic")
            .arg("--disable-save-password-bubble");
        if self.headless {
            command.arg("--headless=new");
        }
        command
    }

    /// Start the browser and wait for the endpoint it prints.
    ///
    /// # Errors
    ///
    /// [`LaunchError::Spawn`] when the program cannot start,
    /// [`LaunchError::NoEndpoint`] when its stderr closes without one, and
    /// [`LaunchError::Timeout`] when neither happens in time.
    pub fn start(&self) -> Result<Browser, LaunchError> {
        let mut child = self
            .command()
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| LaunchError::Spawn {
                reason: error.to_string(),
            })?;
        let Some(stderr) = child.stderr.take() else {
            let _ = child.kill();
            return Err(LaunchError::Spawn {
                reason: String::from("the child has no stderr"),
            });
        };
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        loop {
            match receiver.recv_timeout(ENDPOINT_TIMEOUT) {
                Ok(line) => {
                    if let Some(url) = endpoint(&line) {
                        return Ok(Browser {
                            child: Some(child),
                            ws_url: url,
                        });
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(LaunchError::Timeout);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = child.wait();
                    return Err(LaunchError::NoEndpoint);
                }
            }
        }
    }
}

/// The first `ws://` URL in a browser's stderr line.
fn endpoint(line: &str) -> Option<String> {
    let start = line.find("ws://")?;
    let rest = &line[start..];
    let end = rest
        .find(|character: char| character.is_whitespace() || character == '\'')
        .unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

/// A running browser, killed when it is stopped or dropped.
pub struct Browser {
    child: Option<Child>,
    ws_url: String,
}

impl Browser {
    /// The endpoint the browser printed.
    #[must_use]
    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    /// Stop the browser and wait for it to exit.
    ///
    /// # Errors
    ///
    /// The operating system's reason when the child cannot be killed or
    /// reaped. A stop that cannot stop is reported, never swallowed: a browser
    /// left running is a profile lock the next session meets.
    pub fn stop(mut self) -> Result<(), LaunchError> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        child.kill().map_err(|error| LaunchError::Spawn {
            reason: error.to_string(),
        })?;
        child.wait().map_err(|error| LaunchError::Spawn {
            reason: error.to_string(),
        })?;
        Ok(())
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take()
            && let Err(error) = child.kill().and_then(|()| child.wait().map(|_| ()))
        {
            if std::thread::panicking() {
                eprintln!("replen-app: left the browser running: {error}");
            } else {
                panic!("cannot stop the browser: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Result<(crate::replen_testkit::TempDir, Profile), Box<dyn std::error::Error>> {
        let workspace = crate::replen_testkit::TempDir::new("app-browser-launch")?;
        let profile = Profile::fresh(workspace.path(), "sess-launch")?;
        Ok((workspace, profile))
    }

    fn args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_launch_uses_the_fresh_profile_and_never_the_operators()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_workspace, profile) = profile()?;
        let launch = Launch::new("/usr/bin/false", &profile);
        let command = launch.command();
        let args = args(&command);
        let expected = format!("--user-data-dir={}", profile.path().display());
        assert!(args.contains(&expected), "{args:?}");
        assert!(
            !args.iter().any(|arg| arg.contains(".config/google-chrome")),
            "the launch names the operator's profile: {args:?}"
        );
        assert!(!args.iter().any(|arg| arg == "--headless=new"), "{args:?}");
        assert!(args.iter().any(|arg| arg == "--no-first-run"), "{args:?}");
        assert!(
            args.iter().any(|arg| arg == "--password-store=basic"),
            "the password manager is not disabled: {args:?}"
        );
        Ok(())
    }

    #[test]
    fn a_headless_launch_is_explicit_and_still_uses_the_profile()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_workspace, profile) = profile()?;
        let launch = Launch::new("/usr/bin/false", &profile).with_headless(BrowserMode::Headless);
        let args = args(&launch.command());
        assert!(args.iter().any(|arg| arg == "--headless=new"), "{args:?}");
        assert!(
            args.iter().any(|arg| arg.starts_with("--user-data-dir=")),
            "{args:?}"
        );
        Ok(())
    }

    #[test]
    fn the_endpoint_reader_takes_the_first_ws_url_and_stops_at_whitespace() {
        assert_eq!(
            endpoint("DevTools listening on ws://127.0.0.1:9222/devtools/browser/abc"),
            Some(String::from("ws://127.0.0.1:9222/devtools/browser/abc"))
        );
        assert_eq!(
            endpoint("WebDriver BiDi listening on ws://127.0.0.1:4444/session'"),
            Some(String::from("ws://127.0.0.1:4444/session"))
        );
        assert_eq!(endpoint("no endpoint here"), None);
    }
}
