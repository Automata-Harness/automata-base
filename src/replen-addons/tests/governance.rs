//! The properties a review of this item turns on, exercised through the public
//! API only.
//!
//! 1. an addon whose manifest names a capability this build does not know fails
//!    to load, naming the addon and the capability;
//! 2. the lockfile is reproducible: load twice, the pins are identical, and a
//!    changed version shows up in the pin for that addon;
//! 3. a malformed manifest is refused by file and key;
//! 4. disabling an addon removes it from the grant set and from the load order.
//!
//! Every fixture is built under `/tmp/opencode` with
//! [`replen_base::replen_testkit::TempDir`], so nothing here depends on the working directory,
//! on a clock or on the machine.

use std::fs;
use std::path::{Path, PathBuf};

use replen_base::replen_addons::{
    AddonError, AddonName, Capability, Digest, Kind, Lockfile, MANIFEST, Manifest, Pin, Registry,
    State, addons_dir, registry_file,
};
use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_testkit::TempDir;

/// A workspace with an empty marker directory.
fn workspace(label: &str) -> Result<TempDir, Box<dyn std::error::Error>> {
    let root = TempDir::new(label)?;
    fs::create_dir_all(root.path().join(WORKSPACE_MARKER))?;
    Ok(root)
}

/// A vendored addon, written by hand under the addons directory.
fn vendor(
    root: &Path,
    id: &str,
    version: &str,
    capabilities: &str,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let directory = root.join(addons_dir()).join(id);
    fs::create_dir_all(&directory)?;
    fs::write(
        directory.join(MANIFEST),
        format!(
            "id = \"{id}\"\n\
             version = \"{version}\"\n\
             api = \"1.0\"\n\
             kind = \"wasm\"\n\
             entry = \"component.wasm\"\n\
             capabilities = {capabilities}\n"
        ),
    )?;
    fs::write(directory.join("component.wasm"), b"wasm bytes")?;
    Ok(directory)
}

/// Pin an addon at the bytes on disk, the way `install` does.
fn pin(root: &Path, id: &str, version: &str) -> Result<(), Box<dyn std::error::Error>> {
    let directory = root.join(addons_dir()).join(id);
    let text = fs::read_to_string(directory.join(MANIFEST))?;
    let bytes = fs::read(directory.join("component.wasm"))?;
    let mut lock = Lockfile::load(root)?;
    lock.insert(Pin::new(
        AddonName::parse(id)?,
        version.to_owned(),
        Digest::of_addon(text.as_bytes(), &bytes),
        State::Enabled,
        None,
    ));
    lock.write(root)?;
    Ok(())
}

/// The message a refusal carries, or a panic naming what happened instead.
fn refusal(result: Result<Registry, AddonError>) -> String {
    match result {
        Err(error) => error.to_string(),
        Ok(registry) => panic!("the registry loaded with {} addons", registry.len()),
    }
}

#[test]
fn capability_refused_at_load_when_undeclared() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace("addons-governance-capability")?;
    vendor(
        root.path(),
        "triage",
        "0.1.0",
        "[\"plan:read\", \"net:fetch\"]",
    )?;
    pin(root.path(), "triage", "0.1.0")?;

    // The manifest is pinned at the bytes that carry the unknown capability, so
    // the refusal is the capability and not the pin.
    let message = refusal(Registry::load(root.path()));
    assert!(message.contains("addon `triage`"), "{message}");
    assert!(message.contains("`net:fetch`"), "{message}");
    assert!(
        message.contains(&registry_file().display().to_string()) || message.contains(MANIFEST),
        "{message}"
    );

    // Not at first use: nothing was loaded, so there is no half-working addon
    // whose first call fails.
    assert!(Registry::load(root.path()).is_err());
    Ok(())
}

#[test]
fn the_lockfile_is_reproducible() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace("addons-governance-lock")?;
    vendor(root.path(), "alpha", "0.1.0", "[]")?;
    vendor(root.path(), "beta", "0.1.0", "[]")?;
    pin(root.path(), "alpha", "0.1.0")?;
    pin(root.path(), "beta", "0.1.0")?;

    let first = Registry::load(root.path())?;
    let second = Registry::load(root.path())?;
    assert_eq!(first.lock(), second.lock(), "two loads disagree");
    assert_eq!(first.lock().render(), second.lock().render());
    assert_eq!(
        fs::read_to_string(root.path().join(registry_file()))?,
        first.lock().render(),
        "the file on disk is not what the registry renders"
    );

    // A version bump is a changed manifest, so the pin for that addon moves in
    // two places and not one: `version` names the new version and `digest` is
    // the hash of the bytes the version lives in. Asserting that one line
    // mentions the new version would pass for any single-addon lockfile and
    // prove nothing, so the diff itself is asserted.
    let directory = root.path().join(addons_dir()).join("alpha");
    fs::write(
        directory.join(MANIFEST),
        "id = \"alpha\"\nversion = \"0.2.0\"\napi = \"1.0\"\nkind = \"wasm\"\n\
         entry = \"component.wasm\"\n",
    )?;
    // The bytes moved, so the pin refuses before the version is even read; that
    // is the order the checks run in and it is the stricter one.
    let message = refusal(Registry::load(root.path()));
    assert!(message.contains("`alpha`"), "{message}");

    pin(root.path(), "alpha", "0.2.0")?;
    let bumped = Registry::load(root.path())?;
    assert_eq!(
        bumped.find("alpha").map(|addon| addon.version().to_owned()),
        Some(String::from("0.2.0"))
    );
    let before = first.lock().render();
    let after = bumped.lock().render();
    let changed: Vec<(&str, &str)> = before
        .lines()
        .zip(after.lines())
        .filter(|(left, right)| left != right)
        .collect();
    assert_eq!(
        changed.len(),
        2,
        "a version bump moved {} line(s): {changed:?}",
        changed.len()
    );
    let (was_version, is_version) = changed[0];
    assert!(
        was_version.starts_with("version = ") && is_version.contains("0.2.0"),
        "{changed:?}"
    );
    let (was_digest, is_digest) = changed[1];
    assert!(
        was_digest.starts_with("digest = ") && is_digest.starts_with("digest = "),
        "{changed:?}"
    );
    // And the beta pin, whose bytes did not move, is untouched by the bump.
    assert!(after.contains("[addon.beta]"), "{after}");
    assert_eq!(
        before
            .lines()
            .filter(|line| line.starts_with("digest = "))
            .count(),
        after
            .lines()
            .filter(|line| line.starts_with("digest = "))
            .count()
    );
    Ok(())
}

#[test]
fn a_malformed_manifest_is_refused_by_file_and_key() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace("addons-governance-malformed")?;
    let directory = vendor(root.path(), "triage", "0.1.0", "[]")?;
    let manifest = directory.join(MANIFEST);
    fs::write(
        &manifest,
        "id = \"triage\"\nversion = \"0.1.0\"\napi = \"1.0\"\nkind = \"wasm\"\n\
         entry = \"component.wasm\"\ncapabilities = []\ncolour = \"red\"\n",
    )?;

    let Err(error) = Manifest::load(&manifest) else {
        panic!("a manifest with an unknown key was accepted");
    };
    let message = error.to_string();
    assert!(message.contains("addon.toml"), "{message}");
    assert!(message.contains("key `colour`"), "{message}");
    assert_eq!(error.code(), "schema.invalid");

    // The refusal names the file it came from, so a workspace with three addons
    // has an answer and not a puzzle.
    assert_eq!(error.path(), &manifest);
    Ok(())
}

#[test]
fn a_disabled_addon_leaves_the_grant_set() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace("addons-governance-disabled")?;
    vendor(
        root.path(),
        "triage",
        "0.1.0",
        "[\"plan:read\", \"tool:register\"]",
    )?;
    pin(root.path(), "triage", "0.1.0")?;

    let enabled = Registry::load(root.path())?;
    assert_eq!(
        enabled.granted().into_iter().collect::<Vec<Capability>>(),
        [Capability::PlanRead, Capability::ToolRegister]
    );
    assert_eq!(enabled.activation_order().len(), 1);

    let disabled = Registry::set_state(root.path(), "triage", State::Disabled, None)?;
    assert!(disabled.granted().is_empty());
    assert_eq!(disabled.activation_order().len(), 0);
    assert!(!disabled.is_empty(), "a disabled addon stays installed");
    assert_eq!(disabled.len(), 1);

    // And the file says so, so a reload is not a surprise.
    let reloaded = Registry::load(root.path())?;
    assert_eq!(reloaded.granted(), disabled.granted());
    assert_eq!(reloaded.activation_order().len(), 0);
    Ok(())
}

#[test]
fn a_failed_addon_carries_its_reason_and_is_not_loaded() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace("addons-governance-failed")?;
    vendor(root.path(), "triage", "0.1.0", "[\"plan:read\"]")?;
    pin(root.path(), "triage", "0.1.0")?;

    let failed = Registry::set_state(
        root.path(),
        "triage",
        State::Failed,
        Some("the component trapped at load"),
    )?;
    let Some(addon) = failed.find("triage") else {
        panic!("the addon disappeared");
    };
    assert_eq!(addon.state(), State::Failed);
    assert_eq!(addon.reason(), Some("the component trapped at load"));
    assert!(failed.granted().is_empty());
    assert_eq!(failed.activation_order().len(), 0);

    // A failed state with no reason is refused by the file reader, because a
    // failure nobody can read is a failure nobody can act on.
    let text = fs::read_to_string(root.path().join(registry_file()))?;
    let without = text
        .lines()
        .filter(|line| !line.starts_with("reason = "))
        .collect::<Vec<&str>>()
        .join("\n");
    assert!(Lockfile::parse(&root.path().join(registry_file()), &without).is_err());
    Ok(())
}

#[test]
fn an_install_is_pinned_and_a_change_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace("addons-governance-install")?;
    let offered = TempDir::new("addons-governance-offered")?;
    fs::write(
        offered.path().join(MANIFEST),
        "id = \"triage\"\nversion = \"0.1.0\"\napi = \"1.0\"\nkind = \"config\"\n\
         entry = \"settings.toml\"\ncapabilities = [\"plan:read\"]\n",
    )?;
    fs::write(
        offered.path().join("settings.toml"),
        b"[tool]\nbackend = \"x\"\n",
    )?;

    let installed = Registry::install(root.path(), offered.path())?;
    assert_eq!(installed.len(), 1);
    let Some(addon) = installed.find("triage") else {
        panic!("nothing was installed");
    };
    assert_eq!(addon.kind(), Kind::Config);
    assert_eq!(
        addon.digest(),
        Digest::of_addon(
            &fs::read(offered.path().join(MANIFEST))?,
            &fs::read(offered.path().join("settings.toml"))?,
        )
    );

    // Editing the installed copy is refused: the pin is the review.
    fs::write(
        root.path().join(addons_dir()).join("triage/settings.toml"),
        b"[tool]\nbackend = \"y\"\n",
    )?;
    let message = refusal(Registry::load(root.path()));
    assert!(message.contains("`triage`"), "{message}");
    assert!(message.contains("hashes to"), "{message}");
    Ok(())
}

#[test]
fn an_addon_that_appears_without_a_pin_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace("addons-governance-unpinned")?;
    vendor(root.path(), "triage", "0.1.0", "[]")?;
    let message = refusal(Registry::load(root.path()));
    assert!(message.contains("`triage`"), "{message}");
    assert!(message.contains("not pinned"), "{message}");
    Ok(())
}

#[test]
fn the_shipped_registry_is_the_render_of_an_empty_one() {
    // The shipped registry is what `Lockfile::new().render()` produces, so the
    // file a workspace ships is a fixed point of the reader and the writer
    // rather than a hand-written third opinion. Its path is built from the
    // marker, so the fixture and the code move together.
    let shipped_path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-addons"))
        .join("..")
        .join("..")
        .join(registry_file());
    let shipped = match fs::read_to_string(&shipped_path) {
        Ok(text) => text,
        Err(error) => panic!("the shipped registry does not read: {error}"),
    };
    let path = registry_file();
    let parsed = match Lockfile::parse(&path, &shipped) {
        Ok(lock) => lock,
        Err(error) => panic!("the shipped registry does not load: {error}"),
    };
    assert!(parsed.is_empty(), "this workspace ships no addons yet");
    assert_eq!(
        parsed.render(),
        shipped,
        "the shipped file is not what the writer would write"
    );
}
