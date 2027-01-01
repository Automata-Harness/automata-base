//! Faults the filesystem itself produces: a full device, a damaged artifact, a
//! burst of events.
//!
//! Three faults, and each one is driven by the kernel rather than by a fake
//! writer, because a fake writer that returns `ENOSPC` proves that the test can
//! return `ENOSPC`:
//!
//! - [`full_disk`] writes to `/dev/full`, which accepts `write(2)` and answers
//!   `ENOSPC` on every one. That is the kernel refusing, at the syscall, with no
//!   cooperation from anything in this process.
//! - [`Corrupt`] flips one byte of a real file in place and names the offset and
//!   both bytes, so the damage is exactly the one the test made and a recovery
//!   can be checked byte for byte.
//! - [`storm`] writes a declared number of files over a declared number of paths
//!   and then reads every path back, reporting the write each file ends at. That
//!   is the input a coalescer must turn into one batch per path; the coalescing
//!   itself is `replen-index`'s and is **not** observed here.
//!
//! # What is not here
//!
//! The corrupt index's *rebuild* is not this module's. The graph is derived and
//! disposable (ADR-0006), so its rebuild belongs to the crate that owns the
//! graph, and the test in `crates/replen-graph/tests/faults.rs` drives it. What
//! this module supplies is the damage: a real file with a real flipped byte and a
//! [`Corrupt::verify`] that says whether the file is still the one that was
//! damaged.

use std::error::Error;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::replen_testkit::faults::{Fault, FaultError, Fixture};

/// The device that refuses every write with `ENOSPC`, on Linux.
pub const FULL_DEVICE: &str = "/dev/full";

/// What a write to the full device returned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DiskFull {
    /// How many bytes the write attempted.
    pub attempted: usize,
    /// The errno the kernel reported.
    pub errno: i32,
}

impl DiskFull {
    /// Whether the refusal is the one this fault is about.
    #[must_use]
    pub const fn is_enospc(self) -> bool {
        self.errno == ENOSPC
    }

    /// The outcome the recovery path owes.
    #[must_use]
    pub const fn expected(self) -> crate::replen_testkit::faults::Expected {
        crate::replen_testkit::faults::Expected::Notice
    }
}

/// `ENOSPC`: "No space left on device".
pub const ENOSPC: i32 = 28;

/// Write `bytes` bytes to the full device and report the kernel's refusal.
///
/// The device exists on Linux and not everywhere; a host without it is
/// [`std::io::ErrorKind::NotFound`] from the open, and the caller decides
/// whether that is a cannot-run. Nothing here invents an error code.
///
/// # Errors
///
/// Returns the open's error when the device is absent, and
/// [`std::io::Error`] when the write fails for a reason other than `ENOSPC`
/// (which would mean the fault under test is not the one that fired).
pub fn full_disk(bytes: usize) -> Result<DiskFull, Box<dyn Error>> {
    let mut device = std::fs::OpenOptions::new().write(true).open(FULL_DEVICE)?;
    let payload = vec![b'x'; bytes];
    match device.write_all(&payload) {
        Ok(()) => {
            Err(format!("{FULL_DEVICE} accepted {bytes} bytes; it must refuse every write").into())
        }
        Err(error) if error.kind() == ErrorKind::StorageFull => {
            // The kernel's own code, not the constant: a `DiskFull` that stored
            // `ENOSPC` itself would compare the constant to itself in the test
            // and pass for a write refused with something else.
            let errno = error
                .raw_os_error()
                .ok_or_else(|| format!("{FULL_DEVICE} refused the write with no errno"))?;
            Ok(DiskFull {
                attempted: bytes,
                errno,
            })
        }
        Err(error) => Err(error.into()),
    }
}

/// The device rule, as a function of the fixture it is given.
///
/// This is a separate function rather than two checks inside
/// [`disk_full_fixture`] because a rule that can only be applied to the file it
/// just read cannot be tested: the test below hands it a fixture whose device it
/// changed, and the rule has to refuse *that* fixture. The first version of this
/// check reloaded the committed fixture instead and so could never fail.
///
/// # Errors
///
/// Refuses a fixture that names no byte count, one that names no device, and one
/// that names a device other than [`FULL_DEVICE`] - because a test that silently
/// wrote somewhere else would be a test of nothing.
pub fn disk_full_params(fixture: &Fixture) -> Result<usize, FaultError> {
    let path = crate::replen_testkit::faults::fixture_root().join(Fault::DiskFull.label());
    let bytes = fixture.bytes.ok_or_else(|| FaultError::Malformed {
        path: path.clone(),
        message: String::from("disk-full must name how many bytes it attempts"),
    })?;
    if fixture.device.as_deref() != Some(FULL_DEVICE) {
        return Err(FaultError::Malformed {
            path,
            message: format!(
                "disk-full must name {FULL_DEVICE} as its device, not {:?}",
                fixture.device
            ),
        });
    }
    Ok(bytes)
}

/// The fault as its fixture describes it.
///
/// # Errors
///
/// Returns the fixture's own error, and [`disk_full_params`]'s refusal for a
/// fixture that names a device other than [`FULL_DEVICE`].
pub fn disk_full_fixture() -> Result<(Fixture, usize), FaultError> {
    let fixture = Fixture::load(Fault::DiskFull)?;
    fixture.check(Fault::DiskFull)?;
    let bytes = disk_full_params(&fixture)?;
    Ok((fixture, bytes))
}

/// A file with one byte flipped in place, and the record of which byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Corrupt {
    /// The file that was damaged.
    pub path: PathBuf,
    /// The offset that was flipped.
    pub offset: usize,
    /// The byte that was there.
    pub before: u8,
    /// The byte that replaced it.
    pub after: u8,
    /// The file's length after the flip.
    pub length: u64,
}

impl Corrupt {
    /// Flip the byte at `offset` in `path` to `after`.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the file cannot be read or
    /// written, and refuses an offset past the end, which would be a damage the
    /// test did not make.
    pub fn at(path: &Path, offset: usize, after: u8) -> Result<Self, Box<dyn Error>> {
        let mut bytes = std::fs::read(path)?;
        let before = *bytes.get(offset).ok_or_else(|| {
            format!(
                "{} is {} bytes; there is no offset {offset} to damage",
                path.display(),
                bytes.len()
            )
        })?;
        bytes[offset] = after;
        std::fs::write(path, &bytes)?;
        Ok(Self {
            path: path.to_path_buf(),
            offset,
            before,
            after,
            length: u64::try_from(bytes.len())?,
        })
    }

    /// Whether the file is still exactly the damaged bytes this made.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the file cannot be read.
    pub fn verify(&self) -> Result<bool, Box<dyn Error>> {
        let bytes = std::fs::read(&self.path)?;
        Ok(bytes.len() == usize::try_from(self.length)?
            && bytes.get(self.offset) == Some(&self.after)
            && self.before != self.after)
    }

    /// Restore the byte that was there.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the file cannot be read or
    /// written.
    pub fn restore(&self) -> Result<(), Box<dyn Error>> {
        let mut bytes = std::fs::read(&self.path)?;
        bytes[self.offset] = self.before;
        std::fs::write(&self.path, &bytes)?;
        Ok(())
    }

    /// The outcome the recovery path owes: a typed notice, and the file restored
    /// byte for byte.
    #[must_use]
    pub const fn expected(&self) -> crate::replen_testkit::faults::Expected {
        crate::replen_testkit::faults::Expected::Notice
    }
}

/// One path the burst wrote, and the write its file ends at.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Landed {
    /// The file's name, as the burst wrote it.
    pub path: String,
    /// The index of the burst's write the file ends at, counting from zero.
    pub last_write: usize,
}

/// What a burst left on disk: how many writes it made, and where each path ended.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Storm {
    /// The number of writes the burst made.
    pub writes: usize,
    /// One entry per path, in ascending path order, read back from disk.
    pub landed: Vec<Landed>,
}

impl Storm {
    /// The number of distinct paths the burst landed on.
    #[must_use]
    pub const fn paths(&self) -> usize {
        self.landed.len()
    }
}

/// Write `burst` files over `paths` names under `directory`, rewriting each name
/// several times, then read every name back and report where it ended.
///
/// This is the input a watcher sees when a formatter rewrites a tree: a burst of
/// events for a handful of paths. The witness is the final content of each path,
/// read back from the filesystem, so a coalescer that dropped the last event for
/// a path is caught by the file it did not see rather than by a count.
///
/// # What this does not observe
///
/// No watcher is attached and no event is delivered: this writes files and reads
/// them back. Turning the burst into one coalesced unit per path is
/// [`crate::replen_testkit::faults::Fault::WatcherStorm`]'s *outcome*, and it is `replen-index`'s
/// `Coalescer` that owes it, proved by that crate's own tests. This crate cannot
/// assert it, and does not pretend to.
///
/// # Errors
///
/// Returns the operating system's reason when a write or a read fails, and
/// refuses a burst smaller than its path count, which cannot spread the writes it
/// claims.
pub fn storm(directory: &Path, burst: usize, paths: usize) -> Result<Storm, Box<dyn Error>> {
    if paths == 0 || burst < paths {
        return Err(format!(
            "a storm of {burst} writes over {paths} paths cannot spread its writes"
        )
        .into());
    }
    std::fs::create_dir_all(directory)?;
    for write in 0..burst {
        let index = write % paths;
        let path = directory.join(format!("storm-{index}.txt"));
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        writeln!(file, "write {write}")?;
    }
    let mut landed = Vec::with_capacity(paths);
    for index in 0..paths {
        let name = format!("storm-{index}.txt");
        let contents = std::fs::read_to_string(directory.join(&name))?;
        let last = contents.lines().next_back().unwrap_or_default();
        let expected = (0..burst)
            .rev()
            .find(|write| write % paths == index)
            .ok_or("every path received at least one write")?;
        if last != format!("write {expected}") {
            return Err(format!(
                "{} ended at {last:?}, not the last write {expected}",
                directory.join(&name).display()
            )
            .into());
        }
        landed.push(Landed {
            path: name,
            last_write: expected,
        });
    }
    Ok(Storm {
        writes: burst,
        landed,
    })
}

#[cfg(test)]
mod tests {
    use super::{Corrupt, DiskFull, FULL_DEVICE, disk_full_fixture, full_disk, storm};
    use crate::replen_testkit::TempDir;
    use crate::replen_testkit::faults::{Expected, Fault, Fixture};
    use std::error::Error;

    type Fallible = Result<(), Box<dyn Error>>;

    #[test]
    fn the_full_device_refuses_a_write_with_enospc() -> Fallible {
        let (fixture, bytes) = disk_full_fixture()?;
        assert_eq!(fixture.device.as_deref(), Some(FULL_DEVICE));
        assert_eq!(fixture.expected, Expected::Notice);

        // The device is a host prerequisite, not a test failure: a kernel without
        // `/dev/full` cannot answer the question and says so.
        if !std::path::Path::new(FULL_DEVICE).exists() {
            return Err(format!("{FULL_DEVICE} is not on this host: cannot run").into());
        }

        let refusal = full_disk(bytes)?;
        assert_eq!(refusal.attempted, bytes);
        assert!(refusal.is_enospc(), "the kernel must answer ENOSPC");
        // 28 spelled out, because the point of the check is that the kernel's
        // code is what was stored: comparing it to `super::ENOSPC` would be the
        // constant agreeing with itself.
        assert_eq!(refusal.errno, 28, "the kernel's refusal must be ENOSPC");
        assert_eq!(refusal.errno, super::ENOSPC);
        assert_eq!(refusal.expected(), Expected::Notice);

        // The recovery: the same bytes to a healthy file land, unchanged. A
        // notice is only honest if the caller can retry somewhere that works.
        let directory = TempDir::new("fault-disk-recover")?;
        let healthy = directory.join("record");
        let payload = vec![b'x'; bytes];
        std::fs::write(&healthy, &payload)?;
        assert_eq!(std::fs::read(&healthy)?, payload);
        Ok(())
    }

    #[test]
    fn the_full_device_is_the_only_device_a_fixture_may_name() -> Fallible {
        // The control: the committed fixture passes the very rule asserted
        // below, so a rule that refused everything would fail here first.
        let fixture = Fixture::load(Fault::DiskFull)?;
        let bytes = fixture.bytes.ok_or("disk-full must name its byte count")?;
        assert_eq!(super::disk_full_params(&fixture)?, bytes);

        // The fault: the same fixture with a device a test changed under it. The
        // rule is handed *this* fixture - not reloaded from disk - so the refusal
        // is the mutation's. The first version of this test called
        // `disk_full_fixture()`, which reads `fixture.json` again and never sees
        // `wrong`; deleting the check left it green.
        let mut wrong = fixture.clone();
        wrong.device = Some(String::from("/dev/null"));
        let error = super::disk_full_params(&wrong)
            .err()
            .map(|error| error.to_string());
        let message = error.ok_or("a fixture naming /dev/null must be refused")?;
        assert!(
            message.contains(FULL_DEVICE),
            "the refusal names the device the fault needs: {message}"
        );
        assert!(
            message.contains("/dev/null"),
            "the refusal names the device it found instead: {message}"
        );

        // A fixture that names no device at all is refused too: absent is not
        // "somewhere the kernel happens to refuse".
        let mut absent = fixture;
        absent.device = None;
        assert!(
            super::disk_full_params(&absent).is_err(),
            "a fixture that names no device must be refused"
        );
        Ok(())
    }

    #[test]
    fn a_damaged_artifact_is_damaged_at_the_named_byte_and_restores() -> Fallible {
        let fixture = Fixture::load(Fault::CorruptIndex)?;
        let source = fixture.file(fixture.artifact.as_ref())?;
        let offset = fixture
            .damage_at
            .ok_or("corrupt-index must name the offset it damages")?;
        let byte = fixture
            .damage_byte
            .ok_or("corrupt-index must name the byte it writes")?;

        let directory = TempDir::new("fault-corrupt")?;
        let copy = directory.join("index.bin");
        std::fs::copy(&source, &copy)?;
        let original = std::fs::read(&copy)?;

        let damage = Corrupt::at(&copy, offset, byte)?;
        assert_eq!(damage.offset, offset);
        assert_eq!(damage.after, byte);
        assert_ne!(damage.before, byte, "the flip must change the byte");
        assert_eq!(damage.length, u64::try_from(original.len())?);
        assert!(damage.verify()?, "the damage must be the one the test made");
        assert_ne!(std::fs::read(&copy)?, original, "the file must have moved");

        // The recovery: restoring the byte makes the file the committed one
        // again, byte for byte. That is what a rebuild-from-source can rely on.
        damage.restore()?;
        assert_eq!(std::fs::read(&copy)?, original);
        assert_eq!(damage.expected(), Expected::Notice);
        Ok(())
    }

    #[test]
    fn damaging_past_the_end_is_refused_rather_than_growing_the_file() -> Fallible {
        let directory = TempDir::new("fault-corrupt-past")?;
        let file = directory.join("small.bin");
        std::fs::write(&file, b"abc")?;
        let error = Corrupt::at(&file, 9, 0)
            .err()
            .map(|error| error.to_string());
        let message = error.ok_or("an offset past the end is not a damage")?;
        assert!(
            message.contains("there is no offset 9"),
            "the refusal names the offset it could not reach: {message}"
        );
        assert_eq!(
            std::fs::read(&file)?,
            b"abc",
            "a refused damage must not extend the file"
        );
        Ok(())
    }

    #[test]
    fn a_storm_leaves_every_path_at_its_last_write() -> Fallible {
        let fixture = Fixture::load(Fault::WatcherStorm)?;
        fixture.check(Fault::WatcherStorm)?;
        let burst = fixture.burst.ok_or("watcher-storm must name its burst")?;
        let paths = fixture.paths.ok_or("watcher-storm must name its paths")?;

        let directory = TempDir::new("fault-storm")?;
        let written = storm(directory.path(), burst, paths)?;

        // The observation, read back from the filesystem: one file per path, and
        // the write each one actually ends at. The expected last write is
        // recomputed here from the burst and the path count rather than taken
        // from `written`, so the assertion is not the return value agreeing with
        // itself.
        assert_eq!(written.paths(), paths, "one landed file per path, no more");
        assert_eq!(written.writes, burst, "every write the burst made was made");
        for (index, landed) in written.landed.iter().enumerate() {
            assert_eq!(landed.path, format!("storm-{index}.txt"));
            let expected = (0..burst)
                .rev()
                .find(|write| write % paths == index)
                .ok_or("every path received at least one write")?;
            assert_eq!(
                landed.last_write, expected,
                "{} must end at the last write that named it",
                landed.path
            );
            let contents = std::fs::read_to_string(directory.path().join(&landed.path))?;
            assert_eq!(
                contents.lines().next_back(),
                Some(format!("write {expected}").as_str()),
                "{} is read back at its last write",
                landed.path
            );
        }
        let entries = std::fs::read_dir(directory.path())?.count();
        assert_eq!(entries, paths, "one file per path, no more");

        // What this test does not observe, said out loud rather than implied by a
        // `const fn`: no watcher is attached, so no event is delivered and no
        // coalescing happens here. The storm's *outcome* - one coalesced unit per
        // path - is `replen-index`'s `Coalescer`, proved by that crate's tests. The
        // fixture's `recovery` records the gap.

        // The refusal: a burst smaller than its path count cannot spread, and the
        // refusal says so rather than writing a tree that looks like a storm.
        let error = storm(directory.path(), 2, 4)
            .err()
            .map(|error| error.to_string());
        let message = error.ok_or("a burst below its path count is not a storm")?;
        assert!(
            message.contains("cannot spread"),
            "the refusal names the burst and the path count: {message}"
        );
        Ok(())
    }

    #[test]
    fn a_disk_full_that_was_not_enospc_is_not_a_pass() {
        // The control for the errno: the refusal reads the kernel's code, and 28
        // is `ENOSPC` on this platform. A struct that called any code `ENOSPC`
        // would pass the test above for the wrong reason.
        assert_eq!(super::ENOSPC, 28);
        assert!(
            DiskFull {
                attempted: 1,
                errno: super::ENOSPC
            }
            .is_enospc()
        );
        assert!(
            !DiskFull {
                attempted: 1,
                errno: 0
            }
            .is_enospc()
        );
    }
}
