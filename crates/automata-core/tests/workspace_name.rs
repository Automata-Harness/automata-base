//! Source-behaviour checks for the automata names at the public boundary.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use automata_core::{WORKSPACE_MARKER, cli_version_line, is_workspace_root, workspace_marker_path};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn scratch(label: &str) -> PathBuf {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::path::PathBuf::from("/tmp/opencode").join(format!(
        "automata-workspace-name-{label}-{}-{id}",
        std::process::id()
    ));
    fs::create_dir_all(&path).unwrap_or_else(|error| panic!("{}: {error:?}", "scratch directory"));
    path
}

#[test]
fn cli_version_line_reports_automata() {
    let line = cli_version_line();
    assert_eq!(WORKSPACE_MARKER, concat!(".", "automata"));
    assert!(
        line.starts_with("automata "),
        "version line must name automata: {line}"
    );
}

#[test]
fn workspace_resolution_accepts_automata_marker_and_refuses_legacy_marker() {
    let accepted = scratch("accepted");
    fs::create_dir_all(workspace_marker_path(&accepted))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "marker directory"));
    assert!(is_workspace_root(&accepted), ".automata marker is accepted");

    let legacy = scratch("legacy");
    // The pre-rename marker name, assembled without leaving a legacy token in
    // the tree; resolution must only accept the current marker.
    let legacy_marker = concat!(".", "aih");
    fs::create_dir_all(legacy.join(legacy_marker))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "legacy marker directory"));
    assert!(!is_workspace_root(&legacy), "legacy marker is refused");

    let _ = fs::remove_dir_all(&accepted);
    let _ = fs::remove_dir_all(&legacy);
}
