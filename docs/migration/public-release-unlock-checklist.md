# Public release checklist

Status: executed as part of the public-release plan. ADR-0001 is the owner
decision of 2026-12-31. The remaining gates are the strict Rust gate, the
public flip and crates.io publication. This file is no longer a
"not while private" note.

1. Record the owner decision and date in ADR-0001 and
   `/tmp/opencode/evidence/EX-01/owner-decision.md`.
2. Decide the public set: all 13 component/umbrella repositories; keep
   `replen-staging` private; make every submodule public in the same wave.
3. Review and scrub secrets, personal paths and history with `gitleaks`;
   audit licence headers and dependency licences.
4. Remove `REPLEN_SUBMODULE_TOKEN`; use public HTTPS submodule URLs and the
   least-privilege GitHub App for automation.
5. Configure public rulesets: `ci-required`, `secret-scan`,
   `dependency-review` and `source-is-release` on `main`, one owner/maintainer
   approval through CODEOWNERS, linear `dev` and linear PR branches, release
   merge commits on `main`, protected `v*` tags, no bypass.
6. Enable workflows and security: secret scanning/push protection, CodeQL,
   dependency review, Scorecard, Renovate, release-plz and the protected
   `release` environment.
7. Enable crates.io: 68 crates, scoped bootstrap token, trusted publishing,
   docs.rs metadata and the pacing script. GUI/Web/daemon crates stay
   unpublished.
8. Re-run the full cold-cache gate, install smoke and a public clone without a
   token; record the evidence.
