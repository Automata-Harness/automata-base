# Troubleshooting

Run replen doctor --root <workspace> --json first; each JSON line names a
check, status and actionable detail. Exit code 1 means a check failed, while
warnings and skips do not fail.

## Kernel runtime is missing

Symptom: kernel check reports No module named replen_runtime.

Use an installed prefix, or when running directly from a checkout set
REPLEN_PYTHON_PATH to the checkout python directory outside the workspace:

```sh
export REPLEN_PYTHON_PATH="$PWD/components/base/python"
```

Then rerun replen doctor and replen run.

## Git repository check fails

doctor expects the workspace to be inside a git repository. Run git init in the
workspace, or point --root at the repository root.

## Daemon socket missing

Start the workspace daemon with replend serve --root <workspace> (or the
replen serve front door) and check the socket path printed by doctor. The
daemon refuses to clobber a live or stale socket; stop the old process or remove
a dead socket only after confirming no daemon owns it.

## Provider authentication fails

Check replen auth list (provider and last four only), then configure a
credential with replen auth set <provider> --from-env VAR. Never pass a key on
the command line. See [providers.md](providers.md).

## Sandbox refusal

The host needs an enforceable backend (Linux Landlock, macOS Seatbelt, or WSL2
Landlock). Native Windows and unconfined hosts are refused rather than run
without confinement. See the support matrix in [permissions.md](permissions.md).

## Configuration refuses a key or schema

Use replen config check --root <dir> and replen config explain <key>
--root <dir>. Older split files are migrated with backups under
.replen/state/backups/; a newer schema is refused rather than downgraded.

## Sharing diagnostics safely

Create a fresh bundle with replen support --root <dir> --out <new-dir>
--json and inspect it locally. Do not paste raw session logs, credentials or
personal data into reports. For security defects use the private process in
SECURITY.md.
