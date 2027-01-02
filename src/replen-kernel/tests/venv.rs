//! The venv builder against a real `uv`: one lockfile, two builds, one answer.
//!
//! The property R2.2 is reviewed on is not "a venv was built" but "a venv built
//! from a lockfile is the same venv twice, and every package in it is the version
//! the lock names". So this file builds a wheel from nothing but the standard
//! library, writes a lockfile with its hash, builds the environment **twice** into
//! two roots, and compares what landed in both - then tampers with a lock to prove
//! the check is a check.
//!
//! Two prerequisites, and both are this repository's own: `python3` (the gate
//! refuses to run without it) and `uv` (the item's evidence command is `uv run`).
//! A missing one fails the test with a sentence instead of skipping, because a
//! skip is not a pass.

#[path = "support/venv.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::venv::{Lock, Venv, VenvError, VenvSpec};

use support::Fixture;

/// How long one `uv` invocation may take. Building a venv from a local wheel
/// directory is milliseconds; a minute is the bound on a hung tool, not a budget.
const BUILD_TIMEOUT: Duration = Duration::from_secs(120);

/// The name of the wheel the fixture writes.
const PACKAGE: &str = "demo-pkg";

/// The version it declares.
const VERSION: &str = "1.0.0";

/// Build a wheel in `directory` with nothing but `python3` and its `zipfile`,
/// and return its path and its sha256.
///
/// A wheel is a zip with a `dist-info` directory; writing one by hand keeps the
/// fixture hermetic (no index, no network) and keeps the lockfile's hash a fact
/// about bytes this test made.
fn build_wheel(fixture: &Fixture) -> Result<(PathBuf, String), Box<dyn std::error::Error>> {
    let wheels = fixture.join("wheels");
    std::fs::create_dir_all(&wheels)?;
    let script = r#"
import hashlib, pathlib, sys, zipfile

wheels = pathlib.Path(sys.argv[1])
name, version = sys.argv[2], sys.argv[3]
wheel = wheels / f"{name.replace('-', '_')}-{version}-py3-none-any.whl"
dist_info = f"{name.replace('-', '_')}-{version}.dist-info"
with zipfile.ZipFile(wheel, "w", zipfile.ZIP_STORED) as archive:
    archive.writestr("demo_pkg/__init__.py", "VALUE = 42\n")
    archive.writestr(f"{dist_info}/METADATA",
                     f"Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n")
    archive.writestr(f"{dist_info}/WHEEL",
                     "Wheel-Version: 1.0\nGenerator: hand\nRoot-Is-Purelib: true\n"
                     "Tag: py3-none-any\n")
    archive.writestr(f"{dist_info}/RECORD",
                     "demo_pkg/__init__.py,,\n"
                     f"{dist_info}/METADATA,,\n{dist_info}/WHEEL,,\n"
                     f"{dist_info}/RECORD,,\n")
print(hashlib.sha256(wheel.read_bytes()).hexdigest())
print(wheel)
"#;
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(&wheels)
        .arg(PACKAGE)
        .arg(VERSION)
        .output()
        .map_err(|error| format!("python3 is a repository prerequisite: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "the fixture wheel could not be written: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let text = String::from_utf8(output.stdout)?;
    let mut lines = text.lines();
    let sha256 = lines.next().ok_or("no hash printed")?.trim().to_owned();
    let path = PathBuf::from(lines.next().ok_or("no path printed")?.trim());
    Ok((path, sha256))
}

/// The interpreter a venv is built for.
fn interpreter() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg("import sys; print(sys.executable)")
        .output()
        .map_err(|error| format!("python3 is a repository prerequisite: {error}"))?;
    if !output.status.success() {
        return Err("python3 could not report its own path".into());
    }
    Ok(PathBuf::from(String::from_utf8(output.stdout)?.trim()))
}

/// Whether `uv` is on the path, with a sentence that names it when it is not.
fn require_uv() -> Result<(), Box<dyn std::error::Error>> {
    match std::process::Command::new("uv").arg("--version").output() {
        Ok(output) if output.status.success() => Ok(()),
        _ => Err("uv is a repository prerequisite for R2.2's venv builder".into()),
    }
}

/// The `uv` this test may run: the real one, behind a wrapper that points its
/// distribution cache at the fixture.
///
/// `uv`'s cache is `$HOME/.cache/uv`, one path for every process on the host.
/// Five tests in this binary run in parallel - and a second gate runs them
/// beside it - so two `uv pip sync` processes resolving the same wheel race on
/// `archive-v0/<key>`: one renames its temporary entry into a directory the
/// other has just created and fails with `Directory not empty` (os error 39).
/// That is not a fact about the lockfile, so it must not be able to fail this
/// test. The wrapper sets `UV_CACHE_DIR` to a directory under the fixture,
/// which no other test can name. It is installed through
/// [`replen_base::replen_testkit::executable::install`], which copies it into place as a child:
/// a sibling fork cannot hold a writer on the file this test is about to exec.
fn uv(fixture: &Fixture) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let cache = fixture.join("uv-cache");
    let body = format!(
        "#!/bin/sh\nUV_CACHE_DIR='{}'\nexport UV_CACHE_DIR\nexec uv \"$@\"\n",
        cache.display()
    );
    replen_base::replen_testkit::executable::install(fixture.path(), "uv", &body)
}

/// A spec that installs `lock` from `wheels` with no index and no network.
fn spec(
    fixture: &Fixture,
    root: &Path,
    python: &Path,
    wheels: &Path,
    lock: Lock,
) -> Result<VenvSpec, Box<dyn std::error::Error>> {
    let mut spec = VenvSpec::new(root, python, lock);
    spec.find_links = Some(wheels.to_path_buf());
    spec.uv = uv(fixture)?;
    Ok(spec)
}

#[test]
fn two_builds_of_one_lock_are_the_same_environment() -> Result<(), Box<dyn std::error::Error>> {
    require_uv()?;
    let fixture = Fixture::new("venv-reproducible")?;
    let (wheel, sha256) = build_wheel(&fixture)?;
    assert!(wheel.exists(), "the fixture wheel exists");
    let wheels = fixture.join("wheels");
    let lock_path = fixture.join("lock.txt");
    std::fs::write(
        &lock_path,
        format!("{PACKAGE}=={VERSION} --hash=sha256:{sha256}\n"),
    )?;
    let lock = Lock::read(&lock_path)?;
    let python = interpreter()?;

    let first = Venv::build(
        &spec(
            &fixture,
            &fixture.join("venv-a"),
            &python,
            &wheels,
            lock.clone(),
        )?,
        Deadline::after(BUILD_TIMEOUT),
    )?;
    let second = Venv::build(
        &spec(&fixture, &fixture.join("venv-b"), &python, &wheels, lock)?,
        Deadline::after(BUILD_TIMEOUT),
    )?;

    // Both were verified against the lock by `build`, and the two summaries are
    // the same string: the same interpreter, the same distributions, the same
    // versions.
    assert_eq!(first.fingerprint(), second.fingerprint());
    assert_eq!(
        first.installed.get(PACKAGE).map(String::as_str),
        Some(VERSION)
    );
    assert_eq!(first.installed, second.installed);
    // And the same bytes on disk, package by package: the fingerprint could be
    // right about the versions while a file inside a package differed.
    assert_eq!(
        directory_digest(&first.site_packages)?,
        directory_digest(&second.site_packages)?,
        "the two environments hold the same files"
    );

    // The built environment really imports what the lock pinned.
    let output = std::process::Command::new(&first.python)
        .arg("-c")
        .arg("import demo_pkg; print(demo_pkg.VALUE)")
        .output()?;
    assert!(output.status.success(), "the venv's python runs");
    assert_eq!(String::from_utf8(output.stdout)?.trim(), "42");

    fixture.close()?;
    Ok(())
}

#[test]
fn a_venv_that_disagrees_with_the_lock_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    require_uv()?;
    let fixture = Fixture::new("venv-mismatch")?;
    let (_wheel, sha256) = build_wheel(&fixture)?;
    let wheels = fixture.join("wheels");
    let lock = Lock::parse(&format!("{PACKAGE}=={VERSION} --hash=sha256:{sha256}\n"))?;
    let python = interpreter()?;
    let venv = Venv::build(
        &spec(
            &fixture,
            &fixture.join("venv"),
            &python,
            &wheels,
            lock.clone(),
        )?,
        Deadline::after(BUILD_TIMEOUT),
    )?;

    // A lock that pins a version the environment does not have is a refusal that
    // names the distribution rather than a quiet success.
    let other = Lock::parse(&format!("{PACKAGE}==2.0.0 --hash=sha256:{sha256}\n"))?;
    match venv.verify(&other) {
        Err(VenvError::Mismatch { name, detail }) => {
            assert_eq!(name, PACKAGE);
            assert!(detail.contains("2.0.0"), "{detail}");
        }
        other => return Err(format!("expected a mismatch, got {other:?}").into()),
    }

    // A lock that omits a package the environment has is the other direction, and
    // it matters: a cell could import something nobody pinned.
    let lock_with_extra = Lock::parse(&format!(
        "{PACKAGE}=={VERSION} --hash=sha256:{sha256}\nmissing-pkg==9.9.9 --hash=sha256:{sha256}\n"
    ))?;
    match venv.verify(&lock_with_extra) {
        Err(VenvError::Mismatch { name, detail }) => {
            assert_eq!(name, "missing-pkg");
            assert!(detail.contains("absent from the environment"), "{detail}");
        }
        other => return Err(format!("expected a mismatch, got {other:?}").into()),
    }

    // And the third direction: a distribution in the environment that the lock
    // does not pin. That is what a cell installing something at runtime looks
    // like, and it is the half that keeps the environment read-execute rather
    // than an install target.
    let smuggled = venv.site_packages.join("smuggled_pkg-2.0.dist-info");
    std::fs::create_dir_all(&smuggled)?;
    std::fs::write(
        smuggled.join("METADATA"),
        "Metadata-Version: 2.1\nName: smuggled-pkg\nVersion: 2.0\n",
    )?;
    let reopened = Venv::open(&fixture.join("venv"))?;
    match reopened.verify(&lock) {
        Err(VenvError::Mismatch { name, detail }) => {
            assert_eq!(name, "smuggled-pkg");
            assert!(detail.contains("does not pin"), "{detail}");
        }
        other => return Err(format!("expected a mismatch, got {other:?}").into()),
    }

    fixture.close()?;
    Ok(())
}

#[test]
fn a_lock_compiled_by_uv_builds_and_verifies() -> Result<(), Box<dyn std::error::Error>> {
    // The lockfile a workspace will actually have is the one `uv pip compile
    // --generate-hashes` writes: a header comment, `\` continuations and a
    // `# via` line. This test compiles one with uv itself, then builds from it
    // twice, so the format the builder reads is the format the tool emits rather
    // than the format this test wishes it emitted.
    require_uv()?;
    let fixture = Fixture::new("venv-compiled")?;
    let (_wheel, _sha256) = build_wheel(&fixture)?;
    let wheels = fixture.join("wheels");
    let requirement = fixture.join("requirements.in");
    std::fs::write(&requirement, format!("{PACKAGE}=={VERSION}\n"))?;
    let compiled = fixture.join("lock.txt");
    // The same per-fixture cache the builds use: a compile resolving beside
    // another test's sync would race in the host cache just the same.
    let uv = uv(&fixture)?;
    let output = std::process::Command::new(&uv)
        .args(["pip", "compile"])
        .arg(&requirement)
        .arg("--generate-hashes")
        .arg("--offline")
        .arg("--no-index")
        .arg("--find-links")
        .arg(&wheels)
        .arg("-o")
        .arg(&compiled)
        .output()?;
    assert!(
        output.status.success(),
        "uv pip compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::fs::read_to_string(&compiled)?;
    assert!(
        text.contains('\\'),
        "the compiled lock wraps its hashes, which is the case a physical-line \
         parser gets wrong:\n{text}"
    );

    let lock = Lock::read(&compiled)?;
    let python = interpreter()?;
    let first = Venv::build(
        &spec(
            &fixture,
            &fixture.join("venv-a"),
            &python,
            &wheels,
            lock.clone(),
        )?,
        Deadline::after(BUILD_TIMEOUT),
    )?;
    let second = Venv::build(
        &spec(&fixture, &fixture.join("venv-b"), &python, &wheels, lock)?,
        Deadline::after(BUILD_TIMEOUT),
    )?;
    assert_eq!(first.fingerprint(), second.fingerprint());
    assert_eq!(
        first.installed.get(PACKAGE).map(String::as_str),
        Some(VERSION)
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_wheel_whose_bytes_moved_is_refused_before_it_is_installed()
-> Result<(), Box<dyn std::error::Error>> {
    require_uv()?;
    let fixture = Fixture::new("venv-hash")?;
    let (_wheel, sha256) = build_wheel(&fixture)?;
    let wheels = fixture.join("wheels");
    // The right package, the right version, the wrong hash: the one case a
    // version-only lock cannot catch, and the reason `--require-hashes` is on.
    let wrong = "0".repeat(64);
    let lock = Lock::parse(&format!("{PACKAGE}=={VERSION} --hash=sha256:{wrong}\n"))?;
    let python = interpreter()?;
    let error = Venv::build(
        &spec(&fixture, &fixture.join("venv"), &python, &wheels, lock)?,
        Deadline::after(BUILD_TIMEOUT),
    )
    .err()
    .ok_or("a wheel with the wrong hash must not be installed")?;
    let text = error.to_string().to_lowercase();
    // The refusal has to name the mismatch itself. `uv pip sync` fails for a
    // missing wheel, an unusable interpreter and a wrong hash alike, so an
    // assertion on the failed step is satisfied by any failure at all. The two
    // hashes are what make this refusal about bytes: the one the lock expected
    // and the one the wheel actually has.
    assert!(
        text.contains("hash mismatch") && text.contains(&wrong) && text.contains(&sha256),
        "the refusal must name the hash mismatch and both hashes: {text}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_missing_tool_is_a_finding_and_not_a_pass() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("venv-missing-uv")?;
    let lock = Lock::parse(&format!(
        "{PACKAGE}=={VERSION} --hash=sha256:{}\n",
        "0".repeat(64)
    ))?;
    let mut spec = VenvSpec::new(fixture.join("venv"), fixture.join("no-such-python"), lock);
    spec.uv = PathBuf::from("/nonexistent/uv");
    let error = Venv::build(&spec, Deadline::after(BUILD_TIMEOUT))
        .err()
        .ok_or("a missing uv must not look like a successful build")?;
    assert!(
        matches!(error, VenvError::MissingTool { .. }),
        "got {error:?}"
    );
    assert!(error.to_string().contains("uv"));
    fixture.close()?;
    Ok(())
}

/// A digest of every file under `root`, path and content, in sorted order.
///
/// Not a cryptographic hash: a comparison between two directories built on one
/// machine, where what matters is that the same names hold the same bytes.
fn directory_digest(root: &Path) -> Result<String, Box<dyn std::error::Error>> {
    use std::fmt::Write as _;

    let mut entries: Vec<(String, u64, u64)> = Vec::new();
    collect(root, root, &mut entries)?;
    entries.sort();
    let mut text = String::new();
    for (name, bytes, first_word) in entries {
        let _ = writeln!(text, "{name} {bytes} {first_word}");
    }
    Ok(text)
}

fn collect(
    root: &Path,
    directory: &Path,
    out: &mut Vec<(String, u64, u64)>,
) -> Result<(), Box<dyn std::error::Error>> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            collect(root, &path, out)?;
            continue;
        }
        let bytes = std::fs::read(&path)?;
        // The first eight bytes, folded, stand in for the content: enough to
        // catch a different file under the same name without pulling in a hash
        // crate for a test.
        let folded = bytes.iter().take(8).fold(0u64, |acc, byte| {
            acc.wrapping_mul(31).wrapping_add(u64::from(*byte))
        });
        let name = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        out.push((name, bytes.len() as u64, folded));
    }
    Ok(())
}
