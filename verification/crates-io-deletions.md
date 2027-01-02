# crates.io deletions (P4) - BLOCKED

Status: blocked (exit 2); owner approved deletion on 2027-01-02, but
crates.io rejects API-token deletion and 34 names are blocked by reverse
dependencies of the retained replen-base 0.1.0.
Date: 2027-01-02.

## Why blocked

P2 publication is complete (replen-base 0.2.0 and replen-daemon 0.1.0).
The owner confirmed permanent deletion of the 67 retired names. Two
external constraints stopped the deletion:

1. API deletion is refused. DELETE /api/v1/crates/replen-app with the
   crates.io API token returned HTTP 403:
   {"errors":[{"detail":"this action can only be performed on the crates.io website"}]}.
   Deletion requires an authenticated crates.io website session (cookie).
   The local Firefox profile has no crates.io session (GET /api/v1/me -> 403).
   No crate was deleted; no crates.io state changed.
2. Reverse-dependency guard. crates.io blocks deletion of any crate that
   another crate still depends on (any version and dependency kind). The
   retained replen-base 0.1.0 directly depends on 22 of the 67 retired
   names, and their transitive dependencies expand to 34 blocked names.
   Those 34 cannot be deleted through the website while replen-base 0.1.0
   remains on crates.io; replen-base itself must be retained per plan.

## Retained packages (do not delete)

- replen-base 0.2.0 (published 2027-01-02T10:07:45Z; retained name).
- replen-daemon 0.1.0 (published 2027-01-02T10:11:04Z; depends on replen-base ^0.2.0).

## Deletion inventory (67 names) and metadata evidence

Metadata read from the crates.io API on 2027-01-02 before any deletion
attempt. Class values: WEB = no reverse-dependency blocker (could be
deleted in order from the logged-in crates.io website); BLOCKED =
reverse dependency from retained replen-base 0.1.0 or its transitive
dependency closure.

| Crate | Version | Created (UTC) | Downloads | Class |
| --- | --- | --- | --- | --- |
| replen-addons | 0.1.0 | 2027-01-01T16:52:58.495473Z | 8 | WEB |
| replen-agent | 0.1.0 | 2027-01-01T22:02:46.176035Z | 14 | BLOCKED |
| replen-agent-skills | 0.1.0 | 2027-01-01T17:00:13.66402Z | 5 | WEB |
| replen-app | 0.1.0 | 2027-01-01T17:07:35.156942Z | 1 | WEB |
| replen-bridge | 0.1.0 | 2027-01-01T18:57:22.002548Z | 21 | BLOCKED |
| replen-budget | 0.1.0 | 2027-01-01T15:15:22.488966Z | 20 | BLOCKED |
| replen-canvas | 0.1.0 | 2027-01-01T18:30:42.661726Z | 5 | WEB |
| replen-client | 0.1.0 | 2027-01-01T17:23:05.810911Z | 9 | BLOCKED |
| replen-config | 0.1.0 | 2027-01-01T15:34:15.690112Z | 27 | BLOCKED |
| replen-context | 0.1.0 | 2027-01-01T21:47:31.083935Z | 16 | BLOCKED |
| replen-core | 0.1.0 | 2027-01-01T14:39:54.013109Z | 138 | BLOCKED |
| replen-coverage | 0.1.0 | 2027-01-01T23:40:34.371841Z | 6 | WEB |
| replen-decide | 0.1.0 | 2027-01-01T16:05:25.370525Z | 11 | WEB |
| replen-delegates | 0.1.0 | 2027-01-01T17:53:08.36117Z | 1 | WEB |
| replen-docs | 0.1.0 | 2027-01-01T21:17:34.969928Z | 1 | WEB |
| replen-embed | 0.1.0 | 2027-01-01T15:15:25.314034Z | 30 | BLOCKED |
| replen-errors | 0.1.0 | 2027-01-01T15:15:17.38121Z | 119 | BLOCKED |
| replen-evals | 0.1.0 | 2027-01-01T22:10:03.489257Z | 6 | WEB |
| replen-events | 0.1.0 | 2027-01-01T15:15:34.760671Z | 19 | BLOCKED |
| replen-extract | 0.1.0 | 2027-01-01T18:38:22.932471Z | 18 | BLOCKED |
| replen-git | 0.1.0 | 2027-01-01T17:30:16.949323Z | 5 | WEB |
| replen-graph | 0.1.0 | 2027-01-01T18:23:14.716429Z | 45 | BLOCKED |
| replen-index | 0.1.0 | 2027-01-02T00:30:18.318881Z | 9 | WEB |
| replen-instructions | 0.1.0 | 2027-01-01T15:15:38.527165Z | 1 | WEB |
| replen-kernel | 0.1.0 | 2027-01-01T17:37:46.118867Z | 28 | BLOCKED |
| replen-knowledge | 0.1.0 | 2027-01-02T00:37:44.336242Z | 6 | WEB |
| replen-labels | 0.1.0 | 2027-01-01T18:53:52.22523Z | 28 | BLOCKED |
| replen-lsp | 0.1.0 | 2027-01-01T19:13:21.993318Z | 12 | BLOCKED |
| replen-mcp | 0.1.0 | 2027-01-01T21:33:03.304097Z | 13 | BLOCKED |
| replen-merge | 0.1.0 | 2027-01-01T18:00:20.055476Z | 1 | WEB |
| replen-net | 0.1.0 | 2027-01-01T21:13:40.908568Z | 31 | BLOCKED |
| replen-orchestrator | 0.1.0 | 2027-01-01T19:20:43.484903Z | 8 | WEB |
| replen-permissions | 0.1.0 | 2027-01-01T15:18:45.195107Z | 53 | BLOCKED |
| replen-plan | 0.1.0 | 2027-01-01T18:07:41.178604Z | 51 | BLOCKED |
| replen-plugins | 0.1.0 | 2027-01-01T20:20:37.013694Z | 10 | BLOCKED |
| replen-policy | 0.1.0 | 2027-01-01T16:05:16.285864Z | 16 | BLOCKED |
| replen-proto | 0.1.0 | 2027-01-01T16:06:22.375369Z | 17 | BLOCKED |
| replen-provider | 0.1.0 | 2027-01-01T21:40:16.952223Z | 20 | BLOCKED |
| replen-pybindings | 0.1.0 | 2027-01-01T16:07:34.738797Z | 1 | WEB |
| replen-questions | 0.1.0 | 2027-01-01T19:27:59.952004Z | 8 | WEB |
| replen-repl-mcp | 0.1.0 | 2027-01-01T19:43:16.836478Z | 9 | BLOCKED |
| replen-repl-tools | 0.1.0 | 2027-01-01T19:50:32.389597Z | 9 | BLOCKED |
| replen-research | 0.1.0 | 2027-01-01T22:17:50.285808Z | 1 | WEB |
| replen-resolve | 0.1.0 | 2027-01-01T19:57:45.348386Z | 1 | WEB |
| replen-roles | 0.1.0 | 2027-01-01T16:22:44.80645Z | 12 | WEB |
| replen-routing | 0.1.0 | 2027-01-01T22:33:22.802555Z | 5 | WEB |
| replen-sandbox | 0.1.0 | 2027-01-01T20:13:01.749645Z | 18 | BLOCKED |
| replen-sandbox-exec | 0.1.0 | 2027-01-01T20:27:48.983182Z | 1 | WEB |
| replen-scheduler | 0.1.0 | 2027-01-01T20:43:12.404366Z | 2 | WEB |
| replen-scip | 0.1.0 | 2027-01-01T20:50:38.732553Z | 5 | WEB |
| replen-secrets | 0.1.0 | 2027-01-01T20:57:53.913847Z | 34 | BLOCKED |
| replen-session | 0.1.0 | 2027-01-01T23:08:09.617633Z | 9 | BLOCKED |
| replen-shell | 0.1.0 | 2027-01-01T22:40:34.271578Z | 12 | BLOCKED |
| replen-skills | 0.1.0 | 2027-01-01T22:47:54.310801Z | 9 | BLOCKED |
| replen-store | 0.1.0 | 2027-01-01T23:03:12.582023Z | 12 | BLOCKED |
| replen-telemetry | 0.1.0 | 2027-01-01T16:29:57.356042Z | 5 | WEB |
| replen-testkit | 0.1.0 | 2027-01-01T16:37:38.845101Z | 7 | BLOCKED |
| replen-tools | 0.1.0 | 2027-01-02T00:46:50.598711Z | 9 | BLOCKED |
| replen-ui | 0.1.0 | 2027-01-01T23:17:49.57483Z | 8 | WEB |
| replen-vault | 0.1.0 | 2027-01-01T23:33:18.459534Z | 14 | WEB |
| replen-vault-tools | 0.1.0 | 2027-01-01T23:47:45.151219Z | 5 | WEB |
| replen-wasm | 0.1.0 | 2027-01-02T00:04:21.584005Z | 1 | WEB |
| replen-workflow-host | 0.1.0 | 2027-01-02T00:07:39.678044Z | 5 | WEB |
| replen-workspace | 0.1.0 | 2027-01-02T00:22:54.218051Z | 19 | BLOCKED |
| replen-cli | 0.1.0 | 2027-01-02T01:08:00.029142Z | 1 | WEB |
| replen-tui | 0.1.0 | 2027-01-02T01:16:48.698749Z | 2 | WEB |
| replen-tui-mcp | 0.1.0 | 2027-01-02T09:36:39.845011Z | 0 | WEB |

## Direct reverse dependencies from retained replen-base 0.1.0 (22)

replen-agent, replen-budget, replen-client, replen-config, replen-core, replen-errors, replen-events, replen-kernel, replen-permissions, replen-plugins, replen-policy, replen-proto, replen-provider, replen-repl-mcp, replen-repl-tools, replen-sandbox, replen-session, replen-skills, replen-store, replen-testkit, replen-tools, replen-workspace.

## Names blocked (34)

replen-agent, replen-bridge, replen-budget, replen-client, replen-config, replen-context, replen-core, replen-embed, replen-errors, replen-events, replen-extract, replen-graph, replen-kernel, replen-labels, replen-lsp, replen-mcp, replen-net, replen-permissions, replen-plan, replen-plugins, replen-policy, replen-proto, replen-provider, replen-repl-mcp, replen-repl-tools, replen-sandbox, replen-secrets, replen-session, replen-shell, replen-skills, replen-store, replen-testkit, replen-tools, replen-workspace.

## Names deletable only through the crates.io website (33), dependency order

replen-app, replen-cli, replen-delegates, replen-docs, replen-instructions, replen-merge, replen-pybindings, replen-research, replen-resolve, replen-sandbox-exec, replen-scheduler, replen-tui, replen-tui-mcp, replen-wasm, replen-addons, replen-agent-skills, replen-canvas, replen-coverage, replen-evals, replen-git, replen-knowledge, replen-routing, replen-scip, replen-telemetry, replen-ui, replen-vault-tools, replen-workflow-host, replen-index, replen-orchestrator, replen-questions, replen-vault, replen-decide, replen-roles.

Dependents must be deleted before their dependencies. No deletion was
performed because API-token deletion returned HTTP 403 before any state
change.

## What remains

1. An authenticated crates.io website session (owner login in the browser)
   is required to delete the 33 WEB names in the listed order.
2. The 34 BLOCKED names cannot be permanently deleted while replen-base
   0.1.0 remains. Options: keep them, yank them via API token, or escalate to
   crates.io support; deleting replen-base itself is forbidden by the plan.
3. Re-verify the crates.io API for all 67 names after any website deletion
   and record the responses here.

## Evidence

- verification/crates-io-delete-attempt.json (API response and deletion plan)
- Crates.io API metadata captured pre-attempt under /tmp/opencode/p4-evidence/.

Owner confirmation: given 2027-01-02. Deletion completion sign-off: pending.
