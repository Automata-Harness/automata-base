# History split runbook

Frozen source HEAD and working-tree snapshot are recorded in `~/workspace/replen/MIGRATION.md`.

Planned extraction: clone the frozen source repo to a new local repo, run `git filter-repo --path ...` (using the path sets in `assets-and-tests.tsv` and the crate list in `crate-to-repo.tsv`), then overlay working-tree snapshot files so uncommitted owner changes are preserved. Untracked `plugins/goal/` has no history and starts as its own initial commit. The original checkout is never rewritten. Verify commit counts, tags, and file sets in each new repo before baseline tagging.
