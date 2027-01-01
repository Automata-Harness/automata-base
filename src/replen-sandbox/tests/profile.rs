#![cfg(unix)]
//! What the kernel profile grants, and what it refuses.
//!
//! These tests are the *prediction* layer: `Profile::decide` is the function
//! that turns a path and a need into a sentence, and it is what the harness uses
//! to name a path when landlock has already answered `EPERM` with nothing. It is
//! not the enforcement, and the crate documentation says so; the syscall-level
//! proof lives in `crates/replen-sandbox-exec/tests/escape.rs`, where the operations
//! are performed by a confined process.
//!
//! Both layers matter and neither substitutes for the other. A `decide` that
//! disagreed with the ruleset would produce a refusal message naming the wrong
//! path, which is worse than no message.

use std::error::Error;
use std::path::Path;

use replen_base::replen_sandbox::{Access, Need, Profile, SandboxError, WORKSPACE_MARKER};
use replen_base::replen_testkit::TempDir;

/// A workspace with a session inside it, and a secret beside both.
///
/// The session is at `<workspace>/<marker>/sessions/fixture`, which is where
/// `crates/replen-cli/src/run.rs` puts it. It used to be a sibling of the
/// workspace, a layout no caller uses, and the test that read it claimed the
/// separate grant protected the session log - which it cannot, because the
/// workspace grant covers the same tree.
struct Fixture {
    root: TempDir,
}

impl Fixture {
    fn new() -> Result<Self, Box<dyn Error>> {
        let root = TempDir::new("sandbox-profile")?;
        std::fs::create_dir(root.join("workspace"))?;
        std::fs::create_dir(root.join("outside"))?;
        std::fs::write(root.join("workspace/inside.txt"), "inside\n")?;
        std::fs::write(root.join("outside/secret.txt"), "secret\n")?;
        std::os::unix::fs::symlink(
            root.join("outside/secret.txt"),
            root.join("workspace/link-out"),
        )?;
        let session = root
            .join("workspace")
            .join(WORKSPACE_MARKER)
            .join("sessions/fixture");
        std::fs::create_dir_all(session.join("out"))?;
        std::fs::write(session.join("events.sqlite"), "")?;
        Ok(Self { root })
    }

    fn workspace(&self) -> std::path::PathBuf {
        self.root.join("workspace")
    }

    fn state(&self) -> std::path::PathBuf {
        self.root
            .join("workspace")
            .join(WORKSPACE_MARKER)
            .join("sessions/fixture")
    }

    fn secret(&self) -> std::path::PathBuf {
        self.root.join("outside/secret.txt")
    }

    /// The runtime root inside the workspace, where this checkout keeps it.
    fn runtime_inside(&self) -> Result<std::path::PathBuf, Box<dyn Error>> {
        let runtime = self.workspace().join("python");
        std::fs::create_dir_all(runtime.join("replen_runtime"))?;
        std::fs::write(
            runtime.join("replen_runtime").join("marker.py"),
            "inside the workspace\n",
        )?;
        Ok(runtime)
    }

    /// A runtime root outside the workspace, as an installed one would be.
    fn runtime_outside(&self) -> Result<std::path::PathBuf, Box<dyn Error>> {
        let runtime = self.root.join("runtime");
        std::fs::create_dir_all(runtime.join("replen_runtime"))?;
        std::fs::write(
            runtime.join("replen_runtime").join("marker.py"),
            "outside the workspace\n",
        )?;
        Ok(runtime)
    }

    fn kernel(&self) -> Result<Profile, Box<dyn Error>> {
        Ok(Profile::kernel(&self.workspace(), &self.state())?)
    }
}

#[test]
fn a_state_path_that_resolves_outside_the_workspace_is_refused() -> Result<(), Box<dyn Error>> {
    // The state path is inside the workspace a cell can write, and the profile
    // grants it `rw`. A cell plants `sessions/` under the marker as a symlink to a directory
    // outside the workspace, and the next run used to canonicalize the state
    // and grant `rw` on the target - which `doctor --sandbox` printed as `rw
    // .../decoy` with `ok`. The path claims to be inside the workspace and
    // resolves out, so it is refused.
    let root = TempDir::new("sandbox-state-escape")?;
    let workspace = root.join("workspace");
    std::fs::create_dir(&workspace)?;
    let decoy = root.join("decoy");
    std::fs::create_dir_all(decoy.join("fixture"))?;
    let marker = workspace.join(WORKSPACE_MARKER);
    std::fs::create_dir_all(&marker)?;
    std::os::unix::fs::symlink(&decoy, marker.join("sessions"))?;
    let refused = Profile::kernel(&workspace, &marker.join("sessions/fixture")).err();
    let refused = refused.ok_or("the profile adopted the state link")?;
    assert!(
        matches!(refused, SandboxError::StateEscaped { .. }),
        "{refused:?}"
    );
    let message = refused.to_string();
    assert!(message.contains("resolves to"), "{message}");
    assert!(
        message.contains(&decoy.canonicalize()?.display().to_string()),
        "the refusal must say where the link points: {message}"
    );
    assert!(
        message.contains("outside the workspace"),
        "the refusal must say what is wrong with it: {message}"
    );

    // A state path that is lexically outside the workspace is the caller's own
    // layout, not a link planted inside it, and keeps its grant.
    let elsewhere = root.join("state");
    std::fs::create_dir(&elsewhere)?;
    let profile = Profile::kernel(&workspace, &elsewhere)?;
    let resolved = elsewhere.canonicalize()?;
    assert!(
        profile
            .grants()
            .iter()
            .any(|grant| grant.path() == resolved),
        "a caller-chosen state outside the workspace lost its grant: {:?}",
        profile.grants()
    );
    Ok(())
}

#[test]
fn the_kernel_profile_grants_the_workspace_read_write_and_the_system_read_only()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    let workspace = fixture.workspace().canonicalize()?;
    let grant = profile
        .grants()
        .iter()
        .find(|grant| grant.path() == workspace)
        .ok_or("the kernel profile must grant the workspace")?;
    assert_eq!(
        grant.access(),
        Access::ReadWrite,
        "the workspace is writable: that is most of what a session does"
    );
    assert!(
        !grant.access().executes(),
        "the workspace must never be executable: a cell that can run what it writes \
         chooses the program every other rule is about"
    );
    // The session state is granted on its own, and in this build it sits inside
    // the workspace, so the grant above already covers it. That is asserted
    // rather than glossed: the profile cannot protect the session log from a
    // cell while the log is inside the workspace grant, and a test that pretended
    // otherwise would be the reason nobody looked. When the state moves out of
    // the workspace, this assertion fails and says so.
    let state = fixture.state().canonicalize()?;
    assert!(
        profile.grants().iter().any(|grant| grant.path() == state),
        "the session state must be granted: the runtime writes its artifacts there"
    );
    assert!(
        state.starts_with(&workspace),
        "this build keeps the session state inside the workspace, so the workspace grant \
         covers the session log; moving it out is what would make the separate grant mean \
         something"
    );
    Ok(())
}

#[test]
fn harness_read_roots_are_read_only_and_the_session_temp_is_writable() -> Result<(), Box<dyn Error>>
{
    let fixture = Fixture::new()?;
    let assets = fixture.root.join("harness-assets");
    std::fs::create_dir_all(&assets)?;
    let asset = assets.join("tool.toml");
    std::fs::write(&asset, "name = \"tool\"\n")?;
    let temp = fixture.state().join("tmp");
    std::fs::create_dir_all(&temp)?;
    let scratch = temp.join("scratch.txt");
    std::fs::write(&scratch, "scratch\n")?;
    let profile = Profile::kernel_with_roots(&fixture.workspace(), &fixture.state(), &[&assets])?;
    assert!(
        profile.decide(&asset, Need::Read).is_allowed(),
        "a harness asset is readable"
    );
    assert!(
        !profile.decide(&asset, Need::Write).is_allowed(),
        "a harness asset is not writable"
    );
    assert!(
        profile.decide(&scratch, Need::Write).is_allowed(),
        "the session temp is writable"
    );
    Ok(())
}

#[test]
fn the_kernel_profile_is_offline_and_has_no_proc() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    assert_eq!(
        profile.network_mode(),
        &replen_base::replen_sandbox::NetworkMode::Off,
        "a kernel gets no network unless a profile says otherwise"
    );
    assert!(
        !profile
            .grants()
            .iter()
            .any(|grant| grant.path().starts_with("/proc")),
        "/proc is not granted: a read of /proc/self/environ must be the ruleset's refusal"
    );
    Ok(())
}

#[test]
fn the_kernel_profile_covers_its_own_working_directory() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    profile.validate()?;
    Ok(())
}

#[test]
fn escape_denied_traversal_out_of_the_workspace() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    let attempted = fixture.workspace().join("../outside/secret.txt");
    let verdict = profile.decide(&attempted, Need::Read);
    assert!(!verdict.is_allowed(), "a traversal must be denied");
    let message = verdict.to_string();
    assert!(
        message.contains("denied:"),
        "the verdict must say the path was denied: {message}"
    );
    assert!(
        message.contains("outside/secret.txt"),
        "the verdict must name the resolved path, not just say no: {message}"
    );
    Ok(())
}

#[test]
fn escape_denied_symlink_out_of_the_workspace() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    let verdict = profile.decide(&fixture.workspace().join("link-out"), Need::Read);
    assert!(
        !verdict.is_allowed(),
        "a symlink out of the workspace must be denied"
    );
    Ok(())
}

#[test]
fn escape_denied_absolute_path_outside_every_grant() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    let verdict = profile.decide(&fixture.secret(), Need::Read);
    assert!(!verdict.is_allowed(), "an ungranted path must be denied");
    assert!(
        verdict.to_string().contains("secret.txt"),
        "the verdict must name the path: {verdict}"
    );
    Ok(())
}

#[test]
fn escape_denied_proc_read() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    let verdict = profile.decide(Path::new("/proc/self/environ"), Need::Read);
    assert!(!verdict.is_allowed(), "/proc must not be granted");
    // The verdict names the path as it resolved, which for `/proc/self` is the
    // process id: naming the literal `/proc/self` would name a path that is not
    // the one the kernel refused.
    let message = verdict.to_string();
    assert!(
        message.contains("/proc/") && message.contains("environ"),
        "the verdict must name the path: {message}"
    );
    Ok(())
}

#[test]
fn escape_denied_write_outside_the_workspace() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    let verdict = profile.decide(&fixture.root.join("outside/planted.txt"), Need::Write);
    assert!(
        !verdict.is_allowed(),
        "a write outside the grants must be denied"
    );
    Ok(())
}

#[test]
fn escape_denied_execute_from_the_writable_workspace() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    let script = fixture.workspace().join("planted.sh");
    std::fs::write(&script, "#!/bin/sh\nexit 0\n")?;
    let verdict = profile.decide(&script, Need::Execute);
    assert!(
        !verdict.is_allowed(),
        "the workspace is writable and must not be executable"
    );
    Ok(())
}

#[test]
fn a_read_inside_the_grants_is_allowed() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    let verdict = profile.decide(&fixture.workspace().join("inside.txt"), Need::Read);
    assert!(
        verdict.is_allowed(),
        "a read inside the workspace must be allowed: {verdict}"
    );
    // The control for every denial above: a profile that refused everything
    // would pass them all.
    Ok(())
}

#[test]
fn a_grant_on_a_missing_path_is_refused_and_named() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let absent = fixture.root.join("absent");
    let error = Profile::new("test", fixture.workspace())?.grant(&absent, Access::Read);
    let refusal = match error {
        Ok(_) => String::new(),
        Err(error) => error.to_string(),
    };
    assert!(
        refusal.contains(&absent.display().to_string()),
        "the refusal must name the path: {refusal}"
    );
    Ok(())
}

#[test]
fn a_grant_that_climbs_is_refused_and_named() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let climbing = fixture.workspace().join("../outside");
    let error = Profile::new("test", fixture.workspace())?.grant(&climbing, Access::Read);
    let refusal = match error {
        Ok(_) => String::new(),
        Err(error) => error.to_string(),
    };
    assert!(
        refusal.contains(".."),
        "the refusal must say what is wrong with the path: {refusal}"
    );
    Ok(())
}

#[test]
fn a_grant_on_the_filesystem_root_is_refused() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let error = Profile::new("test", fixture.workspace())?.grant("/", Access::Read);
    let refusal = match error {
        Ok(_) => String::new(),
        Err(error) => error.to_string(),
    };
    assert!(
        refusal.contains("whole filesystem"),
        "the refusal must say why: {refusal}"
    );
    Ok(())
}

#[test]
fn a_profile_whose_working_directory_is_uncovered_is_refused() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = Profile::new("test", fixture.workspace())?;
    let error = profile.validate();
    let refusal = match error {
        Ok(()) => String::new(),
        Err(error) => error.to_string(),
    };
    assert!(
        refusal.contains(&fixture.workspace().display().to_string()),
        "the refusal must name the directory: {refusal}"
    );
    Ok(())
}

#[test]
fn a_write_grant_on_a_file_is_a_device_grant() -> Result<(), Box<dyn Error>> {
    // The four devices are files and the kernel profile grants them read-write,
    // so `grant` must not refuse a write grant on something that is not a
    // directory. The doc comment used to claim that check existed; the check
    // cannot exist, and this is the reason written as a test.
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    let devices: Vec<_> = profile
        .grants()
        .iter()
        .filter(|grant| grant.path().starts_with("/dev"))
        .collect();
    assert_eq!(
        devices.len(),
        4,
        "the kernel profile grants its four devices: {:?}",
        profile.grants()
    );
    for grant in devices {
        assert!(
            !grant.path().is_dir(),
            "{} is a device node, not a directory",
            grant.path().display()
        );
        assert_eq!(grant.access(), Access::ReadWrite);
    }
    Ok(())
}

#[test]
fn describe_lists_every_grant_and_the_network_mode() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let profile = fixture.kernel()?;
    let text = profile.describe();
    assert!(text.contains("profile `kernel`"), "{text}");
    assert!(text.contains("network: off"), "{text}");
    for grant in profile.grants() {
        assert!(
            text.contains(&grant.path().display().to_string()),
            "the description must list {}:\n{text}",
            grant.path().display()
        );
    }
    Ok(())
}

#[test]
fn the_runtime_inside_the_workspace_is_a_stated_residual() -> Result<(), Box<dyn Error>> {
    // The finding this closes: `ro <workspace>/python` under `rw <workspace>`
    // was a no-op that `doctor` printed as if it were read-only. The profile
    // now states the residual instead of writing the no-op grant, and this test
    // fails if the false `ro` line comes back.
    let fixture = Fixture::new()?;
    let runtime = fixture.runtime_inside()?;
    let runtime = runtime.canonicalize()?;
    let profile = fixture.kernel()?;

    assert!(
        profile
            .absorbed()
            .iter()
            .any(|absorbed| absorbed.path() == runtime),
        "the runtime inside the workspace must be recorded as writable: {:?}",
        profile.absorbed()
    );
    assert!(
        !profile
            .grants()
            .iter()
            .any(|grant| grant.access() == Access::Read && grant.path().starts_with(&runtime)),
        "a read-only grant under the rw workspace adds nothing and must not be listed: {:?}",
        profile.grants()
    );
    // The implication of the residual, stated where a reader will find it: the
    // file is writable, and the profile says so rather than claiming otherwise.
    let verdict = profile.decide(&runtime.join("marker.py"), Need::Write);
    assert!(
        verdict.is_allowed(),
        "the workspace grant is what makes the runtime writable: {verdict}"
    );
    let text = profile.describe();
    assert!(
        text.contains("landlock has no deny"),
        "the description must state why: {text}"
    );
    assert!(
        text.contains(&runtime.display().to_string()),
        "the description must name the runtime: {text}"
    );
    Ok(())
}

#[test]
fn a_runtime_outside_the_workspace_is_granted_read_only() -> Result<(), Box<dyn Error>> {
    // The other half of the design: when the runtime lives outside the
    // workspace, the read-only grant is real, and this test fails if the path
    // becomes writable (a `rw` grant, an absorbed residual, or no grant at all
    // with the workspace ending up above it).
    let fixture = Fixture::new()?;
    let runtime = fixture.runtime_outside()?;
    let runtime = runtime.canonicalize()?;
    let profile =
        Profile::kernel_with_roots(&fixture.workspace(), &fixture.state(), &[runtime.as_path()])?;

    let grant = profile
        .grants()
        .iter()
        .find(|grant| grant.path() == runtime)
        .ok_or("an outside runtime must be granted")?;
    assert_eq!(
        grant.access(),
        Access::Read,
        "the runtime is read-only when it is outside the workspace"
    );
    let verdict = profile.decide(&runtime.join("marker.py"), Need::Write);
    assert!(
        !verdict.is_allowed(),
        "a read-only runtime outside the workspace must not be writable: {verdict}"
    );
    assert!(
        profile.absorbed().is_empty(),
        "nothing outside the workspace can be absorbed by its read-write grant: {:?}",
        profile.absorbed()
    );
    Ok(())
}
