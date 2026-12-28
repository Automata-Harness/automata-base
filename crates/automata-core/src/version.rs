//! Protocol and schema versions.
//!
//! A version is `major.minor`, and a check is a typed refusal rather than a
//! warning. Two rules live here because a file and a peer are not the same
//! reader:
//!
//! - [`Version::check`] is the data rule. A reader with newer rules can read an
//!   older minor, because older data carries no member it has never seen; a
//!   newer minor is refused, because the reader has no rule for one. This is
//!   the rule for a manifest, a plan or an event log.
//! - [`Version::check_peer`] is the handshake rule. A peer writes back, so on
//!   one connection both sides are readers: a minor either way leaves one of
//!   them decoding frames under rules the other does not share. The handshake
//!   therefore accepts one minor only - the one both builds speak.
//!
//! Both name the two versions so the operator knows which side to move.

use core::fmt;
use core::str::FromStr;

/// The version of the client protocol (`automata-proto`).
///
/// A change to the set of frames moves it. The handshake requires this exact
/// `major.minor` in both directions; see [`Version::check_peer`].
pub const PROTOCOL: Version = Version::new(1, 1);

/// The version of the on-disk configuration and event schemas.
pub const SCHEMA: Version = Version::new(1, 0);

/// The version of the daemon's loopback HTTP/UI contract.
///
/// A change to the health document, action names or snapshot shape moves it.
/// Clients require the exact `major.minor` of the daemon they attach to and
/// replace a local daemon that reports another version.
pub const DAEMON_API: Version = Version::new(1, 0);

/// The build label a compiled crate advertises in daemon health.
///
/// Builds may set `AUTOMATA_BUILD_ID` (for example to a commit hash); otherwise
/// the crate version is the label. This is diagnostic: compatibility is decided
/// by [`PROTOCOL`] and [`DAEMON_API`].
#[must_use]
pub fn build_id() -> &'static str {
    match option_env!("AUTOMATA_BUILD_ID") {
        Some(value) if !value.is_empty() => value,
        _ => env!("CARGO_PKG_VERSION"),
    }
}

/// A `major.minor` pair.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Version {
    major: u16,
    minor: u16,
}

impl Version {
    /// Build a version from its two components.
    #[must_use]
    pub const fn new(major: u16, minor: u16) -> Self {
        Self { major, minor }
    }

    /// The major component.
    #[must_use]
    pub const fn major(self) -> u16 {
        self.major
    }

    /// The minor component.
    #[must_use]
    pub const fn minor(self) -> u16 {
        self.minor
    }

    /// Parse `major.minor`.
    ///
    /// # Errors
    ///
    /// [`VersionError::Shape`] when the text has no `.`, and
    /// [`VersionError::Number`] when either component is not a non-negative
    /// integer that fits a `u16`.
    pub fn parse(text: &str) -> Result<Self, VersionError> {
        let (major, minor) = text.split_once('.').ok_or_else(|| VersionError::Shape {
            input: text.to_owned(),
        })?;
        let major = major.parse::<u16>().map_err(|_| VersionError::Number {
            input: text.to_owned(),
            component: "major",
        })?;
        let minor = minor.parse::<u16>().map_err(|_| VersionError::Number {
            input: text.to_owned(),
            component: "minor",
        })?;
        Ok(Self { major, minor })
    }

    /// Check a version found in the world against the one this build supports.
    ///
    /// Returns `Ok(())` when the found version is readable as data: same major,
    /// and a minor no newer than the supported one. This is not the handshake
    /// rule; a peer that writes back needs [`Version::check_peer`].
    ///
    /// # Errors
    ///
    /// [`VersionMismatch::Major`] when the majors differ, and
    /// [`VersionMismatch::Minor`] when the found minor is newer than the
    /// supported one.
    pub fn check(self, supported: Self) -> Result<(), VersionMismatch> {
        if self.major != supported.major {
            return Err(VersionMismatch::Major {
                found: self,
                supported,
            });
        }
        if self.minor > supported.minor {
            return Err(VersionMismatch::Minor {
                found: self,
                supported,
            });
        }
        Ok(())
    }

    /// Check the version a peer announced, in a handshake.
    ///
    /// A peer is not a file: both sides write, so a minor either way leaves one
    /// of them reading frames it has no rules for. The frames refuse a member
    /// they do not know (`protocol.unknown_field`), so accepting an older peer
    /// would refuse its first newer frame there rather than at the handshake,
    /// naming a field instead of the version. This check accepts one minor: the
    /// one both builds speak.
    ///
    /// # Errors
    ///
    /// [`VersionMismatch::Major`] when the majors differ, and
    /// [`VersionMismatch::Minor`] when the minors differ.
    pub fn check_peer(self, supported: Self) -> Result<(), VersionMismatch> {
        if self.major != supported.major {
            return Err(VersionMismatch::Major {
                found: self,
                supported,
            });
        }
        if self.minor != supported.minor {
            return Err(VersionMismatch::Minor {
                found: self,
                supported,
            });
        }
        Ok(())
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

impl FromStr for Version {
    type Err = VersionError;

    fn from_str(text: &str) -> Result<Self, VersionError> {
        Self::parse(text)
    }
}

impl serde::Serialize for Version {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Version {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str> as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(text.as_ref()).map_err(serde::de::Error::custom)
    }
}

/// Why a version string did not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionError {
    /// The text is not `major.minor`.
    Shape {
        /// The text that was offered.
        input: String,
    },
    /// One component is not a number that fits a `u16`.
    Number {
        /// The text that was offered.
        input: String,
        /// Which half failed.
        component: &'static str,
    },
}

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VersionError::Shape { input } => {
                write!(f, "`{input}` is not a version: expected `major.minor`")
            }
            VersionError::Number { input, component } => write!(
                f,
                "`{input}` is not a version: the {component} component is not a number"
            ),
        }
    }
}

impl std::error::Error for VersionError {}

/// The refusal a version check produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionMismatch {
    /// The two sides disagree about what the bytes mean.
    Major {
        /// The version found.
        found: Version,
        /// The version this build supports.
        supported: Version,
    },
    /// The writer used a minor the reader does not speak.
    Minor {
        /// The version found.
        found: Version,
        /// The version this build supports.
        supported: Version,
    },
}

impl fmt::Display for VersionMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VersionMismatch::Major { found, supported } => write!(
                f,
                "version {found} is refused: this build speaks major {supported}",
            ),
            VersionMismatch::Minor { found, supported } => {
                write!(
                    f,
                    "version {found} is refused: this build speaks {supported}",
                )
            }
        }
    }
}

impl std::error::Error for VersionMismatch {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_displays() -> Result<(), VersionError> {
        let parsed = Version::parse("1.7")?;
        assert_eq!(parsed.major(), 1);
        assert_eq!(parsed.minor(), 7);
        assert_eq!(parsed.to_string(), "1.7");
        Ok(())
    }

    #[test]
    fn a_shape_error_names_the_input() {
        let error = Version::parse("one.seven");
        assert!(
            matches!(
                &error,
                Err(VersionError::Number {
                    component: "major",
                    ..
                })
            ),
            "unexpected: {error:?}"
        );
        let error = Version::parse("1");
        assert!(
            matches!(error, Err(VersionError::Shape { .. })),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn same_major_older_or_equal_minor_is_readable_as_data() {
        assert_eq!(SCHEMA.check(SCHEMA), Ok(()));
        assert_eq!(Version::new(1, 0).check(Version::new(1, 3)), Ok(()));
    }

    #[test]
    fn a_newer_minor_is_a_typed_refusal_as_data() {
        let error = Version::new(1, 4).check(Version::new(1, 3));
        assert_eq!(
            error,
            Err(VersionMismatch::Minor {
                found: Version::new(1, 4),
                supported: Version::new(1, 3),
            })
        );
    }

    #[test]
    fn a_peer_must_speak_the_same_minor() {
        assert_eq!(PROTOCOL.check_peer(PROTOCOL), Ok(()));

        let Some(behind_minor) = PROTOCOL.minor().checked_sub(1) else {
            panic!("the protocol must have a minor below it for this test");
        };
        let behind = Version::new(PROTOCOL.major(), behind_minor).check_peer(PROTOCOL);
        assert_eq!(
            behind,
            Err(VersionMismatch::Minor {
                found: Version::new(PROTOCOL.major(), behind_minor),
                supported: PROTOCOL,
            }),
            "an older peer writes frames this build may answer with a member it lacks"
        );

        let ahead_minor = PROTOCOL.minor() + 1;
        let ahead = Version::new(PROTOCOL.major(), ahead_minor).check_peer(PROTOCOL);
        assert_eq!(
            ahead,
            Err(VersionMismatch::Minor {
                found: Version::new(PROTOCOL.major(), ahead_minor),
                supported: PROTOCOL,
            })
        );
    }

    #[test]
    fn a_different_major_is_a_typed_refusal() {
        let error = Version::new(2, 0).check(PROTOCOL);
        assert_eq!(
            error,
            Err(VersionMismatch::Major {
                found: Version::new(2, 0),
                supported: PROTOCOL,
            })
        );
        let peer = Version::new(2, 0).check_peer(PROTOCOL);
        assert_eq!(
            peer,
            Err(VersionMismatch::Major {
                found: Version::new(2, 0),
                supported: PROTOCOL,
            })
        );
    }
}
