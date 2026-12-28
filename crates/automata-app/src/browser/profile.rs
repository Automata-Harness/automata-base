//! The session's browser profile: fresh, dedicated, and discarded with the run.
//!
//! A browser profile is a login. Its cookie jar, its local storage and its
//! saved sessions are the operator's identity on every site the browser has
//! visited, so a session that reused the operator's profile - or a shared
//! "agent" profile reused between runs - would hand one agent turn every
//! credential the operator has ever saved. The rule is therefore structural:
//! [`Profile::fresh`] creates a new directory, the browser is launched with
//! `--user-data-dir` pointing at it, and [`Profile`]'s drop deletes it. There is
//! no constructor that opens an existing profile.
//!
//! # The operator's profile is refused, not trusted
//!
//! `Profile::fresh` refuses a base directory inside the operator's browser
//! state (`~/.config/google-chrome`, `~/.config/chromium`, `~/.mozilla`,
//! `~/.config/microsoft-edge`, `~/.config/BraveSoftware`, `~/.config/vivaldi`,
//! `~/snap/firefox`) and refuses `$HOME` itself. The check is before the
//! directory is created, so a caller that passed the wrong path learns it
//! without a cookie being read.
//!
//! # Downloads and the password manager
//!
//! Downloads are blocked by default and this module is where the default is
//! stated: [`Profile::downloads_allowed`] is false. The live `BiDi` session
//! sends `browser.setDownloadBehavior` with `denied` before it navigates, and
//! a browser that will not deny downloads is refused as a target. The password
//! manager is never interacted with: the launch arguments in
//! [`crate::browser::launch`] disable it, and no adapter verb can type into a
//! password field it did not already name as an element.
//!
//! # Why the directory is created with `create_dir`
//!
//! `create_dir_all` on the leaf would reuse a directory that already exists and
//! silently inherit a cookie jar from a stale run. `create_dir` fails instead,
//! and the failure is reported: a profile is a fresh thing or it is not a
//! profile.

use std::fmt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

/// The prefix every profile directory carries.
pub const PROFILE_PREFIX: &str = "automata-browser-";

/// Why a profile could not be created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileError {
    /// The session name is not one path component.
    InvalidSession {
        /// The name the caller used.
        session: String,
    },
    /// The path is inside the operator's browser state.
    Operator {
        /// The path that would have been used.
        path: PathBuf,
    },
    /// A directory of that name already exists.
    Exists {
        /// The path.
        path: PathBuf,
    },
    /// The directory could not be created.
    Io {
        /// The path.
        path: PathBuf,
        /// The operating system's own words.
        reason: String,
    },
}

impl fmt::Display for ProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProfileError::InvalidSession { session } => write!(
                formatter,
                "`{session}` is not a session id: a profile name is one path component"
            ),
            ProfileError::Operator { path } => write!(
                formatter,
                "{} is inside the operator's browser profile, and a session never shares it",
                path.display()
            ),
            ProfileError::Exists { path } => {
                write!(formatter, "a profile already exists at {}", path.display())
            }
            ProfileError::Io { path, reason } => {
                write!(
                    formatter,
                    "cannot create the profile at {}: {reason}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for ProfileError {}

/// A fresh browser profile, deleted when the session ends.
#[derive(Debug)]
pub struct Profile {
    id: String,
    path: PathBuf,
}

impl Profile {
    /// A profile under `base`, named for `session`.
    ///
    /// # Errors
    ///
    /// [`ProfileError`] when the session is not one component, when `base` is
    /// inside the operator's browser state, when the directory already exists,
    /// or when it cannot be created.
    pub fn fresh(base: &Path, session: &str) -> Result<Self, ProfileError> {
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
        Self::fresh_below(base, session, &home)
    }

    /// The same, with an explicit home directory.
    ///
    /// It exists so a test can prove the operator-profile refusal without
    /// reading the machine's real home; production always uses [`Profile::fresh`].
    ///
    /// # Errors
    ///
    /// The refusals of [`Profile::fresh`].
    pub fn fresh_below(base: &Path, session: &str, home: &Path) -> Result<Self, ProfileError> {
        if !is_one_component(session) {
            return Err(ProfileError::InvalidSession {
                session: session.to_owned(),
            });
        }
        let path = base.join(format!("{PROFILE_PREFIX}{session}"));
        if is_operator_profile(base, &path, home) {
            return Err(ProfileError::Operator { path });
        }
        if path.exists() {
            return Err(ProfileError::Exists { path });
        }
        std::fs::create_dir_all(base).map_err(|error| ProfileError::Io {
            path: base.to_path_buf(),
            reason: error.to_string(),
        })?;
        std::fs::create_dir(&path).map_err(|error| ProfileError::Io {
            path: path.clone(),
            reason: error.to_string(),
        })?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).map_err(
            |error| ProfileError::Io {
                path: path.clone(),
                reason: error.to_string(),
            },
        )?;
        Ok(Self {
            id: format!("browser-{session}"),
            path,
        })
    }

    /// The profile's id, which is what `hello` reports.
    ///
    /// It is an id rather than the filesystem path: a frame is read by a model
    /// and written to logs, and the operator's directory layout is not a fact a
    /// turn needs.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The directory the browser is launched with.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether downloads are allowed. They are not, for every profile.
    #[must_use]
    pub const fn downloads_allowed(&self) -> bool {
        false
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.path) {
            if std::thread::panicking() {
                eprintln!(
                    "automata-app: left the browser profile at {} behind: {error}",
                    self.path.display()
                );
            } else {
                panic!(
                    "cannot remove the browser profile at {}: {error}",
                    self.path.display()
                );
            }
        }
    }
}

/// Whether `name` is exactly one ordinary path component.
fn is_one_component(name: &str) -> bool {
    if name.is_empty() || name.contains('\0') {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

/// Whether `base` or `path` is inside the operator's browser state.
fn is_operator_profile(base: &Path, path: &Path, home: &Path) -> bool {
    if base == home {
        return true;
    }
    operator_paths(home)
        .iter()
        .any(|operator| base.starts_with(operator) || path.starts_with(operator))
}

/// The directories a browser keeps the operator's own profile in.
fn operator_paths(home: &Path) -> Vec<PathBuf> {
    [
        ".config/google-chrome",
        ".config/chromium",
        ".config/microsoft-edge",
        ".config/BraveSoftware",
        ".config/vivaldi",
        ".mozilla",
        "snap/firefox",
    ]
    .iter()
    .map(|relative| home.join(relative))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Result<automata_testkit::TempDir, Box<dyn std::error::Error>> {
        automata_testkit::TempDir::new("app-browser-profile")
    }

    #[test]
    fn every_session_gets_its_own_directory_and_the_same_session_twice_is_refused()
    -> Result<(), Box<dyn std::error::Error>> {
        let workspace = base()?;
        let first = Profile::fresh(workspace.path(), "sess-a")?;
        let second = Profile::fresh(workspace.path(), "sess-b")?;
        assert_ne!(first.path(), second.path());
        assert!(first.path().exists());
        let again = Profile::fresh(workspace.path(), "sess-a");
        assert!(
            matches!(again, Err(ProfileError::Exists { .. })),
            "a second profile reused the first: {again:?}"
        );
        Ok(())
    }

    #[test]
    fn a_profile_is_owner_only() -> Result<(), Box<dyn std::error::Error>> {
        let workspace = base()?;
        let profile = Profile::fresh(workspace.path(), "sess-mode")?;
        let mode = std::fs::metadata(profile.path())?.permissions().mode();
        assert_eq!(mode & 0o077, 0, "the profile is readable by another user");
        Ok(())
    }

    #[test]
    fn the_operator_profile_is_refused_before_it_is_created()
    -> Result<(), Box<dyn std::error::Error>> {
        let workspace = base()?;
        let home = workspace.path().join("home");
        let operator = home.join(".config").join("google-chrome");
        std::fs::create_dir_all(&operator)?;
        let refused = Profile::fresh_below(&operator, "sess", &home);
        assert!(
            matches!(refused, Err(ProfileError::Operator { .. })),
            "the operator's profile was accepted: {refused:?}"
        );
        let at_home = Profile::fresh_below(&home, "sess", &home);
        assert!(
            matches!(at_home, Err(ProfileError::Operator { .. })),
            "$HOME itself was accepted as a profile base: {at_home:?}"
        );
        // And the same session under a safe base is still fine, so the refusal
        // is the path rather than the name.
        let safe = Profile::fresh_below(&workspace.path().join("safe"), "sess", &home)?;
        assert!(safe.path().exists());
        Ok(())
    }

    #[test]
    fn a_session_name_that_is_a_path_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let workspace = base()?;
        for name in ["../escape", "a/b", "", "."] {
            let refused = Profile::fresh(workspace.path(), name);
            assert!(
                matches!(refused, Err(ProfileError::InvalidSession { .. })),
                "`{name}` was accepted"
            );
        }
        Ok(())
    }

    #[test]
    fn dropping_the_profile_discards_the_cookies_with_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let workspace = base()?;
        let path = {
            let profile = Profile::fresh(workspace.path(), "sess-drop")?;
            let cookies = profile.path().join("Cookies");
            std::fs::write(&cookies, b"a cookie jar")?;
            assert!(cookies.exists());
            profile.path().to_path_buf()
        };
        assert!(
            !path.exists(),
            "the profile outlived its session at {}",
            path.display()
        );
        Ok(())
    }

    #[test]
    fn downloads_are_blocked_for_every_profile() -> Result<(), Box<dyn std::error::Error>> {
        let workspace = base()?;
        let profile = Profile::fresh(workspace.path(), "sess-downloads")?;
        assert!(!profile.downloads_allowed());
        Ok(())
    }
}
