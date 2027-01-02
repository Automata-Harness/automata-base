//! The argv format, pinned as text.
//!
//! `replen-sandbox-exec` reads this format with its own parser, because it has no
//! dependencies: it is the process that applies the ruleset, and a launcher that
//! linked a library to decide what to confine would be trusting that library with
//! the boundary. Two parsers of one format drift, so the format is a literal in
//! this test and the launcher's side is a literal in its own.

use std::error::Error;
use std::ffi::OsString;

use replen_base::replen_sandbox::{Access, NetworkMode, Profile};
use replen_base::replen_testkit::TempDir;

fn fixture() -> Result<(TempDir, std::path::PathBuf, std::path::PathBuf), Box<dyn Error>> {
    let root = TempDir::new("sandbox-wire")?;
    std::fs::create_dir(root.join("workspace"))?;
    std::fs::create_dir(root.join("state"))?;
    let workspace = root.join("workspace");
    let state = root.join("state");
    Ok((root, workspace, state))
}

fn texts(args: &[OsString]) -> Vec<String> {
    args.iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn the_argv_is_the_documented_shape() -> Result<(), Box<dyn Error>> {
    let (_root, workspace, _state) = fixture()?;
    let profile = Profile::new("wire", &workspace)?
        .grant(&workspace, Access::ReadWrite)?
        .network(NetworkMode::parse("proxy:127.0.0.1:3128").map_err(|error| error.to_string())?);
    let args = texts(&profile.launcher_args());
    let expected = vec![
        "--cwd".to_owned(),
        workspace.canonicalize()?.display().to_string(),
        "--net".to_owned(),
        "proxy:127.0.0.1:3128".to_owned(),
        "--rw".to_owned(),
        workspace.canonicalize()?.display().to_string(),
        "--".to_owned(),
    ];
    assert_eq!(args, expected);
    Ok(())
}

#[test]
fn the_separator_is_the_last_element() -> Result<(), Box<dyn Error>> {
    let (_root, workspace, _state) = fixture()?;
    let profile = Profile::kernel(&workspace, &workspace)?;
    let args = texts(&profile.launcher_args());
    assert_eq!(
        args.last().map(String::as_str),
        Some("--"),
        "the launcher's separator must be last: the program follows it"
    );
    Ok(())
}

#[test]
fn the_argv_round_trips_through_the_reader() -> Result<(), Box<dyn Error>> {
    let (_root, workspace, state) = fixture()?;
    let profile = Profile::kernel(&workspace, &state)?;
    let read_back = Profile::from_launcher_args(&profile.launcher_args())?;
    assert_eq!(read_back.grants(), profile.grants());
    assert_eq!(read_back.cwd(), profile.cwd());
    assert_eq!(read_back.network_mode(), profile.network_mode());
    Ok(())
}

#[test]
fn an_argv_with_no_separator_is_refused() -> Result<(), Box<dyn Error>> {
    let (_root, workspace, _state) = fixture()?;
    let profile = Profile::new("wire", &workspace)?.grant(&workspace, Access::Read)?;
    let mut args = profile.launcher_args();
    // Drop the `--`.
    args.pop();
    let error = Profile::from_launcher_args(&args);
    let refusal = match error {
        Ok(profile) => panic!(
            "a missing separator must be refused, got {}",
            profile.name()
        ),
        Err(error) => error.to_string(),
    };
    assert!(
        refusal.contains("`--`"),
        "the refusal must name the missing separator: {refusal}"
    );
    Ok(())
}

#[test]
fn a_flag_that_is_not_a_launcher_flag_is_refused_and_named() -> Result<(), Box<dyn Error>> {
    let (_root, workspace, _state) = fixture()?;
    let profile = Profile::new("wire", &workspace)?.grant(&workspace, Access::Read)?;
    let mut args = profile.launcher_args();
    // Before the separator, which is where a flag belongs.
    let separator = args.len().saturating_sub(1);
    args.insert(separator, OsString::from("--read-everything"));
    args.insert(separator + 1, OsString::from("/"));
    let error = Profile::from_launcher_args(&args);
    let refusal = match error {
        Ok(profile) => panic!("an unknown flag must be refused, got {}", profile.name()),
        Err(error) => error.to_string(),
    };
    assert!(
        refusal.contains("--read-everything"),
        "the refusal must name the flag: {refusal}"
    );
    Ok(())
}

#[test]
fn an_argv_with_no_working_directory_is_refused() -> Result<(), Box<dyn Error>> {
    let args = vec![
        OsString::from("--net"),
        OsString::from("off"),
        OsString::from("--"),
    ];
    let error = Profile::from_launcher_args(&args);
    assert!(error.is_err(), "a profile with no cwd must be refused");
    Ok(())
}

#[test]
fn an_argv_with_no_network_mode_still_reads_as_off() -> Result<(), Box<dyn Error>> {
    let (_root, workspace, _state) = fixture()?;
    let profile = Profile::new("wire", &workspace)?.grant(&workspace, Access::Read)?;
    let args: Vec<OsString> = profile
        .launcher_args()
        .into_iter()
        .filter(|arg| arg != "--net" && arg != "off")
        .collect();
    // Dropping `--net` leaves the default, which is `off`: the reader does not
    // invent a mode, and the default is the one that reaches nothing.
    let read_back = Profile::from_launcher_args(&args)?;
    assert_eq!(read_back.network_mode(), &NetworkMode::Off);
    Ok(())
}
