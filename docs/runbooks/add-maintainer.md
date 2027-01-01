# Runbook: add or remove a maintainer

1. Only the owner changes org teams: `maintainers` gets write access (never
   admin bypass); `triage` gets read; `owners` stays owner-only.
2. Update CODEOWNERS/MAINTAINERS.md in affected repositories through PRs.
3. Verify rulesets still have an empty bypass list, every PR requires one
   owner/maintainer approval via CODEOWNERS, and `main` still requires
   `source-is-release` + `ci-required` + security checks.
