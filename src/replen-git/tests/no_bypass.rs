//! The source never bypasses git's guard or forces a removal.
//!
//! Retiring a lane and removing a reviewer checkout are the two operations that
//! destroy work, and git offers flags that make them succeed when they should
//! not. The item's checklist says retirement never removes by force and a
//! branch stays checked out in exactly one worktree, so this test reads `src`
//! and fails if those flags appear at all. It is a source check on purpose: a
//! runtime test can only exercise the paths somebody remembered to call, and
//! these flags are dangerous exactly on the path nobody remembered.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

type Fallible = Result<(), Box<dyn Error + Send + Sync>>;

#[test]
fn the_lane_source_never_bypasses_gits_guards() -> Fallible {
    let source = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-git")).join("src");
    let mut checked = 0;
    walk(&source, &mut checked)?;
    assert!(checked > 0, "no source files were checked");
    Ok(())
}

fn walk(directory: &Path, checked: &mut usize) -> Fallible {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            walk(&path, checked)?;
            continue;
        }
        if path.extension().and_then(|extension| extension.to_str()) != Some("rs") {
            continue;
        }
        *checked += 1;
        let text = fs::read_to_string(&path)?;
        assert!(
            !text.contains("--force"),
            "{} asks git to bypass its guard",
            path.display()
        );
        assert!(
            !text.contains("\"-D\""),
            "{} deletes a branch without the ancestor check",
            path.display()
        );
    }
    Ok(())
}
