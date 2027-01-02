# Runbook: rollback a migration/phase change

- Never rewrite shared history or force-push. Revert the commit on `dev` with an
  Angular `revert(...)` commit (or open a revert PR), then land the fix.
- Do not delete repositories or change visibility. If a pin is wrong, revert the
  umbrella gitlink/`versions.toml` commit.
- The original private monorepo checkout remains untouched as a read-only
  reference until acceptance; never run destructive git commands in it.
