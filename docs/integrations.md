# CI and forge integrations

Replen ships a composite GitHub Action at the repository root (`action.yml`),
a stdlib-only Python runner under `scripts/integrations/`, and workflow
templates under `examples/integrations/`. The runner turns GitHub and GitLab
events into bounded headless `replen run --output json` sessions, drafts pull
or merge requests on isolated branches, posts validated review findings, and
records redacted audit records.

## Supported triggers

| Trigger           | GitHub event                                                | GitLab event                       | Action                                                                                    |
| ----------------- | ----------------------------------------------------------- | ---------------------------------- | ----------------------------------------------------------------------------------------- |
| Issue to draft PR | `issues` opened/reopened/labeled with trigger label         | `issue` open/reopen/update         | Fix in a temporary worktree, commit and push an automation branch, open/update a draft PR |
| PR review         | `pull_request` opened/synchronize/reopened/ready_for_review | `merge_request` open/reopen/update | Run read-only review, validate findings JSON, post file/line comments                     |
| CI failure fix    | `workflow_run` completed with failure                       | `pipeline` failed                  | Fetch failed jobs, fix in a worktree, open/update a draft PR                              |
| Manual comment    | `issue_comment` created starting with `/replen`             | `note` starting with `/replen`     | `/replen review` or `/replen fix` by an allowed member                                    |

Ignored events (wrong action, missing trigger label, non-command comments) exit
0 and write an `ignored` audit record without invoking the model. Duplicate
events exit 0 with a `duplicate` audit record and make no new API mutation.

## GitHub Action quickstart

The runner expects the `replen` binary on the runner PATH (install a signed
release or build `install.sh` on the self-hosted runner) and a repository
checkout with enough history for review context:

```yaml
permissions:
  contents: write
  issues: write
  pull-requests: write

jobs:
  replen:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: replen-harness/replen@v0.1.0
        with:
          token: ${{ github.token }}
          llm-provider: mock
          policy: .github/replen-policy.json
          target-branch: main
          trigger-label: replen
          max-turns: '6'
          max-tokens: '150000'
```

Copy `examples/integrations/replen-policy.json` to `.github/replen-policy.json`
and restrict `allowed_repositories` for your organization before enabling write
workflows. Templates are provided for `issues` (`examples/integrations/github-issue-to-pr.yml`),
`pull_request` (`github-pr-review.yml`), `workflow_run` (`github-ci-fix.yml`)
and `issue_comment` (`github-comment.yml`). Copy the one that matches the
workflow and pin the action to a release tag or full commit SHA.

### Action inputs

| Input                                                      | Default                            | Meaning                                                                                               |
| ---------------------------------------------------------- | ---------------------------------- | ----------------------------------------------------------------------------------------------------- |
| `forge`                                                    | `github`                           | `github` or `gitlab`                                                                                  |
| `token`                                                    | required                           | Forge API token or GitHub App installation token; passed through `REPLEN_FORGE_TOKEN` env, never argv |
| `replen-bin`                                               | `replen`                           | Path to the `replen` executable                                                                       |
| `llm-provider`                                             | `mock`                             | Provider name passed to `replen run --provider`                                                       |
| `model`                                                    | empty                              | Optional model id                                                                                     |
| `max-turns`, `max-tokens`, `max-time-ms`, `max-tool-calls` | policy defaults                    | Effective limit is the lower of input and org policy                                                  |
| `permission-profile`                                       | `standard`                         | `standard`, `read-only` or `workspace-write` for `replen run`                                         |
| `policy`                                                   | empty                              | Path to an org policy JSON file                                                                       |
| `target-branch`                                            | `main`                             | Default target branch for issue and CI-fix PRs                                                        |
| `trigger-label`                                            | `replen`                           | Required issue label; empty disables the label requirement                                            |
| `branch-prefix`                                            | policy default `replen/`           | Prefix for automation branches                                                                        |
| `audit-dir`                                                | `<workspace>/.replen/integrations` | Where `audit.jsonl` is appended                                                                       |

## GitLab CI

GitLab webhooks are event payloads; write the delivered payload to a file (or
artifact) and invoke the same runner. A template is at
`examples/integrations/gitlab-ci.yml`. Set a masked/protected project or group
variable `REPLEN_FORGE_TOKEN` with `api` scope, or rely on `CI_JOB_TOKEN`
where the project enables it; the runner sends `PRIVATE-TOKEN` or `JOB-TOKEN`
accordingly. Review comments use MR discussions with positions from
`diff_refs`; MR/issue notes carry idempotency markers so a re-delivered webhook
does not spam.

## Authentication and secret handling

Token auth reads the first non-empty variable from:

- GitHub: `REPLEN_FORGE_TOKEN`, `GITHUB_TOKEN`, `GH_TOKEN` (Bearer).
- GitLab: `REPLEN_FORGE_TOKEN`, `GITLAB_TOKEN`, `GL_TOKEN` (`PRIVATE-TOKEN`)
  or `CI_JOB_TOKEN` (`JOB-TOKEN`).

GitHub App auth is supported when no token is set: provide
`REPLEN_GH_APP_ID`, `REPLEN_GH_INSTALLATION_ID` and
`REPLEN_GH_APP_PRIVATE_KEY` (PEM content or a path to the PEM file). The
runner mints a short-lived RS256 JWT in pure Python and exchanges it at
`/app/installations/<id>/access_tokens` for an installation token.

Secrets are never put in argv, logs, audit records, PR bodies or comments.
Forge tokens, app keys and GitHub/GitLab token variables are stripped from
the environment passed to `replen run` so a kernel cell cannot read them;
the audit writer and HTTP error paths redact resolved token values and common
token shapes (`gh*_`, `github_pat_`, `glpat-`, `Bearer`). Use a self-hosted
runner with a scoped `GITHUB_TOKEN` or a dedicated GitHub App installation
token; never use a broad PAT on `pull_request_target`.

### API client behavior

The minimal client (`scripts/integrations/forge.py`) is stdlib-only, enforces
a same-origin policy for pagination links, rejects plaintext HTTP except
loopback fixture servers, bounds response bodies at 8 MiB, retries HTTP 429
and 5xx with `Retry-After`, `X-RateLimit-Reset` or exponential backoff (capped
by `--max-wait`), and paginates GitHub `Link` headers and GitLab
`X-Next-Page` headers. GitHub App JWT signatures use RSA PKCS#1 v1.5 with
SHA-256.

## Policy and permissions

Organization policy is JSON (`--policy` or `REPLEN_ORG_POLICY`):

```json
{
  "allowed_repositories": ["my-org/*"],
  "allowed_target_branches": ["main", "release/*"],
  "allowed_actions": ["issue", "review", "fix-ci", "comment"],
  "allowed_comment_associations": ["OWNER", "MEMBER", "COLLABORATOR"],
  "trigger_label": "replen",
  "require_human_approval": true,
  "require_draft_pr": true,
  "max_turns": 8,
  "max_tokens": 200000,
  "max_time_ms": 300000,
  "max_tool_calls": 32,
  "max_cost_micros": null,
  "max_findings": 20,
  "branch_prefix": "replen/"
}
```

An example file is `examples/integrations/replen-policy.json`. The policy is
validated strictly: unknown fields, unknown action names, negative limits or
unsafe prefixes are refused. Effective CLI limits are the
minimum of the input and policy values, so an input cannot widen the org cap.
For `comment` triggers the runner checks GitHub `author_association` against
the allowlist or asks GitLab for the member access level (Owner/Maintainer/
Developer; external contributors are denied). A refusal exits 1 with a
`permission.*` or `budget.*` code in the audit record.

Keep the policy file at a path controlled by the repository's trusted base
branch or an organization-managed runner location. Do not let a pull request
from a fork rewrite the policy that governs it; fork PRs should run with read
only permissions or a separate approval workflow.

## Branches, worktrees and protected branches

Mutating runs (issue fixes, CI-failure fixes and `/replen fix`) never run in
the caller's checkout. The runner creates a temporary detached git worktree in
the system temp directory (or `--worktree-parent`) on an automation branch
(`<branch_prefix>issue-<n>`, `ci-<run-id>` or `comment-<id>`), runs
`replen run` with `--root` pointing at that worktree, commits all changes
with explicit bot author identity, pushes only the automation branch, and
removes the worktree in a `finally` block. The target branch is never pushed to
and is never merged into; protected-branch status is queried from the API and
any protected target (or an API branch lookup that cannot prove otherwise)
forces a draft PR/MR even if `require_draft_pr` is false. Replen never enables
auto-merge; a human decides.

Review runs execute with `--permission-profile read-only` against the checked
out PR/MR and do not commit or push.

## Idempotency and deduplication

Each event derives a stable idempotency key (for example
`github:issue:<repo>:<digest(action|number|updated_at)>`,
`github:pr:<repo>:<number>:<head_sha>`,
`github:comment:<repo>:<comment_id>:<digest(body)>` and the matching GitLab
keys). The key is embedded in:

- the draft PR/MR body as `<!-- replen:idempotency:<key> -->`;
- the review summary as `<!-- replen:review-run:<id> -->` and manual
  comment acknowledgements as `<!-- replen:comment-run:<id> -->`;
- each finding comment as `<!-- replen:review:<run>:<fingerprint> -->`.

Before spending model tokens the runner looks for the marker on open PRs or
existing comments/notes. Replayed webhooks therefore exit 0 with status
`duplicate` and make no new PR, comment, commit or model call. PR/MR bodies and
comments are updated in place for the same automation branch if a new event
needs another pass.

## Review findings contract

The review prompt requires one JSON object with a `findings` array. The runner
validates it strictly (`scripts/integrations/findings.py`): only
`path`/`line`/`severity`/`title`/`body` are allowed; `path` must be relative
without traversal; `line` is `1..1000000`; severity is one of
`blocker`/`major`/`minor`/`suggestion`; titles are bounded and single-line;
bodies are bounded to 3000 characters; duplicates are collapsed and the count
is capped by `max_findings`. Invalid JSON or a schema violation fails with
`review.invalid_findings` before any comment is posted.

GitHub comments use `POST /pulls/{n}/comments` with `commit_id`, `path`,
`line` and `side: RIGHT`; a 422 (line outside the diff) falls back to an issue
comment containing the location. GitLab creates `POST
/projects/{id}/merge_requests/{iid}/discussions` with a text position built
from `diff_refs` and falls back to a note if the position is refused. Every
review posts one summary note per head SHA and skips finding comments whose
fingerprint marker already exists.

## Budget, cost and audit records

Each action passes bounded CLI flags to `replen run`: `--turns`,
`--max-tokens`, `--max-time` and `--max-tool-calls`, capped by the org policy.
The JSON result is required to have schema `replen.run.result.v1` and
`ok: true`. When `max_cost_micros` is configured, the runner requires a known
cost and refuses to publish (exit 1, `budget.cost_exceeded` or
`budget.cost_unknown`) when the bill exceeds the cap. Audit records append one
JSON line per event to `<audit-dir>/audit.jsonl` with `ts`, `provider`,
`event`, `repository`, `action`, `mode`, `status`, `idempotency_key`, `code`,
`message`, `pr_url`, `comments_posted`, `findings`, `failed_jobs`, `run`,
`turns`, `usage`, `weighted_tokens`, `cost_micros`, `cost_unknown`, `allowed`
and `protected_target` where applicable. All strings are redacted and the file
is created mode 0600 under `.replen/integrations/` (runtime state, ignored by
git). No token, prompt, issue body or model reply is written to the audit log.

## Verification and live smoke

Offline fixture tests (`scripts/integrations/test_replen_ci.py`) start a
mock GitHub/GitLab HTTP server on loopback and a fake `replen` binary in a
temporary git repository with a bare remote. They prove:

- issue -> branch/commit/draft PR, review comments with file/line/severity,
  CI-failure prompt with failed job names, manual comment trigger;
- duplicate events are no-ops before the model runs;
- unauthorized commenters, disallowed repositories/branches, over-budget cost
  and bad webhook signatures are refused and audited;
- GitLab draft MRs, discussion positions and member access checks;
- API rate-limit retry, Link/X-Next-Page pagination, token redaction, GitHub App
  JWT minting/verification and installation-token exchange;
- the fake agent sees no forge token or app key in its environment or argv;
- `action.yml` and workflow templates parse as YAML and reference the runner.

Run them with:

```sh
python3 scripts/integrations/test_replen_ci.py -v
ruff format --check scripts/integrations
ruff check scripts/integrations
prettier --check action.yml examples/integrations docs/integrations.md
```

The opt-in live smoke (`scripts/integrations/live_smoke.py`) reads
`REPLEN_LIVE_SMOKE_REPO` and `REPLEN_LIVE_SMOKE_TOKEN` (never argv). Without
those variables it prints a skip line and makes no network request. With them
it performs read-only GETs for the repository and its open pulls to validate
authentication, pagination headers and rate-limit metadata; it creates nothing
and never prints the token. Run it only on a trusted runner with a dedicated
smoke repository.
