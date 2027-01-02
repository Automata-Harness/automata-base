# crates.io deletions (P4) - PARTIAL / BLOCKED

Status: 33 of 67 retired names permanently deleted; the remaining 34 are
blocked from deletion by the crates.io reverse-dependency guard (exit 2) and
all 34 are yanked.
Date: 2027-01-02.

## Result

The owner confirmed permanent deletion on 2027-01-02. The crates.io API
token is refused for deletion (HTTP 403, website session required), so
the owner crates.io website session for account `flouffy0` was used to
send `DELETE /api/v1/crates/<name>` for the 33 website-deletable names in
dependency order. All 33 returned HTTP 204 No Content; post-deletion
API checks at 2027-01-02T11:12:06Z returned HTTP 404 for every one of the 33.

Deletion window: 2027-01-02T11:10:45Z to 2027-01-02T11:11:22Z.

The remaining 34 names still return HTTP 200. `DELETE` on each returned
HTTP 422:

```text
only crates without reverse dependencies can be deleted
(e.g. replen-base@0.1.0 depends on this crate)
```

The retained `replen-base` 0.1.0 directly depends on 22 of the retired
names, and their transitive dependency closure covers 34 of the retired
names. crates.io blocks deletion of any crate that any published crate
version still depends on. `replen-base` is retained by plan and owner
instruction (`0.2.0` is the published restructure release), and crates.io
offers owners no API or UI to delete a single old version: only whole-crate
deletion and version yank. Deleting the whole `replen-base` crate would
also remove `0.2.0` and block reuse of the name for 24 hours, so it was
not attempted. The 34 blocked deletion attempts changed nothing; the owner
then requested yanking, recorded below.

## Yanked names (34)

The owner requested yanking all 34 remaining names. Using the crates.io API
token, `DELETE /api/v1/crates/<name>/0.1.0/yank` returned HTTP 200
`{"ok":true}` for every one of the 34 names; the window was
2027-01-02T11:22:50Z to 2027-01-02T11:23:12Z. A post-yank API check at
2027-01-02T11:23:18Z confirmed all 34 still exist (HTTP 200) and each has
its single version 0.1.0 marked `yanked: true`. Yanking hides these versions
from normal Cargo resolution but does not delete the crate names.

The retained `replen-base` 0.2.0 and `replen-daemon` 0.1.0 remain unyanked
(`yanked: false`); `replen-base` 0.1.0 is yanked (pre-existing state).

## Retained packages (do not delete)

- `replen-base` 0.2.0 (published 2027-01-02T10:07:45Z; retained name).
- `replen-daemon` 0.1.0 (published 2027-01-02T10:11:04Z; depends on
  `replen-base` ^0.2.0).

Both crates and their versions were confirmed present in the post-deletion
API check (`replen-base`: 0.2.0, 0.1.0; `replen-daemon`: 0.1.0). In the
post-yank check, `replen-base` 0.2.0 and `replen-daemon` 0.1.0 are unyanked
and `replen-base` 0.1.0 is yanked.

## Deleted names (33)

Each `DELETE /api/v1/crates/<name>` returned HTTP 204 and each subsequent
`GET /api/v1/crates/<name>` returned HTTP 404.

| Crate                | Deleted at (UTC)     | Status |
| -------------------- | -------------------- | ------ |
| replen-app           | 2027-01-02T11:10:45Z | 204    |
| replen-cli           | 2027-01-02T11:10:46Z | 204    |
| replen-delegates     | 2027-01-02T11:10:48Z | 204    |
| replen-docs          | 2027-01-02T11:10:49Z | 204    |
| replen-instructions  | 2027-01-02T11:10:50Z | 204    |
| replen-merge         | 2027-01-02T11:10:51Z | 204    |
| replen-pybindings    | 2027-01-02T11:10:52Z | 204    |
| replen-research      | 2027-01-02T11:10:53Z | 204    |
| replen-resolve       | 2027-01-02T11:10:54Z | 204    |
| replen-sandbox-exec  | 2027-01-02T11:10:56Z | 204    |
| replen-scheduler     | 2027-01-02T11:10:57Z | 204    |
| replen-tui           | 2027-01-02T11:10:58Z | 204    |
| replen-tui-mcp       | 2027-01-02T11:10:59Z | 204    |
| replen-wasm          | 2027-01-02T11:11:00Z | 204    |
| replen-addons        | 2027-01-02T11:11:01Z | 204    |
| replen-agent-skills  | 2027-01-02T11:11:02Z | 204    |
| replen-canvas        | 2027-01-02T11:11:03Z | 204    |
| replen-coverage      | 2027-01-02T11:11:05Z | 204    |
| replen-evals         | 2027-01-02T11:11:06Z | 204    |
| replen-git           | 2027-01-02T11:11:07Z | 204    |
| replen-knowledge     | 2027-01-02T11:11:08Z | 204    |
| replen-routing       | 2027-01-02T11:11:09Z | 204    |
| replen-scip          | 2027-01-02T11:11:11Z | 204    |
| replen-telemetry     | 2027-01-02T11:11:11Z | 204    |
| replen-ui            | 2027-01-02T11:11:13Z | 204    |
| replen-vault-tools   | 2027-01-02T11:11:14Z | 204    |
| replen-workflow-host | 2027-01-02T11:11:15Z | 204    |
| replen-index         | 2027-01-02T11:11:16Z | 204    |
| replen-orchestrator  | 2027-01-02T11:11:17Z | 204    |
| replen-questions     | 2027-01-02T11:11:18Z | 204    |
| replen-vault         | 2027-01-02T11:11:19Z | 204    |
| replen-decide        | 2027-01-02T11:11:20Z | 204    |
| replen-roles         | 2027-01-02T11:11:22Z | 204    |

## Blocked names (34)

Every `DELETE` returned HTTP 422 with detail naming a remaining reverse
dependency; the first blocker reported is shown in the table. All 34
still returned HTTP 200 at the post-state check. All 34 are now yanked as
recorded above.

| Crate              | First reported reverse dependency |
| ------------------ | --------------------------------- |
| replen-agent       | replen-base@0.1.0                 |
| replen-bridge      | replen-tools@0.1.0                |
| replen-budget      | replen-base@0.1.0                 |
| replen-client      | replen-base@0.1.0                 |
| replen-config      | replen-base@0.1.0                 |
| replen-context     | replen-agent@0.1.0                |
| replen-core        | replen-base@0.1.0                 |
| replen-embed       | replen-bridge@0.1.0               |
| replen-errors      | replen-base@0.1.0                 |
| replen-events      | replen-base@0.1.0                 |
| replen-extract     | replen-tools@0.1.0                |
| replen-graph       | replen-bridge@0.1.0               |
| replen-kernel      | replen-base@0.1.0                 |
| replen-labels      | replen-bridge@0.1.0               |
| replen-lsp         | replen-tools@0.1.0                |
| replen-mcp         | replen-tools@0.1.0                |
| replen-net         | replen-tools@0.1.0                |
| replen-permissions | replen-base@0.1.0                 |
| replen-plan        | replen-graph@0.1.0                |
| replen-plugins     | replen-base@0.1.0                 |
| replen-policy      | replen-base@0.1.0                 |
| replen-proto       | replen-base@0.1.0                 |
| replen-provider    | replen-base@0.1.0                 |
| replen-repl-mcp    | replen-base@0.1.0                 |
| replen-repl-tools  | replen-base@0.1.0                 |
| replen-sandbox     | replen-base@0.1.0                 |
| replen-secrets     | replen-tools@0.1.0                |
| replen-session     | replen-base@0.1.0                 |
| replen-shell       | replen-tools@0.1.0                |
| replen-skills      | replen-base@0.1.0                 |
| replen-store       | replen-base@0.1.0                 |
| replen-testkit     | replen-base@0.1.0                 |
| replen-tools       | replen-base@0.1.0                 |
| replen-workspace   | replen-base@0.1.0                 |

## Direct reverse dependencies from retained replen-base 0.1.0 (22)

replen-agent, replen-budget, replen-client, replen-config, replen-core, replen-errors, replen-events, replen-kernel, replen-permissions, replen-plugins, replen-policy, replen-proto, replen-provider, replen-repl-mcp, replen-repl-tools, replen-sandbox, replen-session, replen-skills, replen-store, replen-testkit, replen-tools, replen-workspace.

## All blocked names (34)

replen-agent, replen-bridge, replen-budget, replen-client, replen-config, replen-context, replen-core, replen-embed, replen-errors, replen-events, replen-extract, replen-graph, replen-kernel, replen-labels, replen-lsp, replen-mcp, replen-net, replen-permissions, replen-plan, replen-plugins, replen-policy, replen-proto, replen-provider, replen-repl-mcp, replen-repl-tools, replen-sandbox, replen-secrets, replen-session, replen-shell, replen-skills, replen-store, replen-testkit, replen-tools, replen-workspace.

## Metadata evidence (67 names)

Metadata read from the crates.io API on 2027-01-02 before deletion.
Final result is `DELETED` (API 404 after site deletion) or `BLOCKED`
(API 200 after HTTP 422 reverse-dependency refusal).

| Crate                | Version | Created (UTC)               | Downloads | Final result |
| -------------------- | ------- | --------------------------- | --------- | ------------ |
| replen-addons        | 0.1.0   | 2027-01-01T16:52:58.495473Z | 8         | DELETED      |
| replen-agent         | 0.1.0   | 2027-01-01T22:02:46.176035Z | 14        | BLOCKED      |
| replen-agent-skills  | 0.1.0   | 2027-01-01T17:00:13.66402Z  | 5         | DELETED      |
| replen-app           | 0.1.0   | 2027-01-01T17:07:35.156942Z | 1         | DELETED      |
| replen-bridge        | 0.1.0   | 2027-01-01T18:57:22.002548Z | 21        | BLOCKED      |
| replen-budget        | 0.1.0   | 2027-01-01T15:15:22.488966Z | 20        | BLOCKED      |
| replen-canvas        | 0.1.0   | 2027-01-01T18:30:42.661726Z | 5         | DELETED      |
| replen-client        | 0.1.0   | 2027-01-01T17:23:05.810911Z | 9         | BLOCKED      |
| replen-config        | 0.1.0   | 2027-01-01T15:34:15.690112Z | 27        | BLOCKED      |
| replen-context       | 0.1.0   | 2027-01-01T21:47:31.083935Z | 16        | BLOCKED      |
| replen-core          | 0.1.0   | 2027-01-01T14:39:54.013109Z | 138       | BLOCKED      |
| replen-coverage      | 0.1.0   | 2027-01-01T23:40:34.371841Z | 6         | DELETED      |
| replen-decide        | 0.1.0   | 2027-01-01T16:05:25.370525Z | 11        | DELETED      |
| replen-delegates     | 0.1.0   | 2027-01-01T17:53:08.36117Z  | 1         | DELETED      |
| replen-docs          | 0.1.0   | 2027-01-01T21:17:34.969928Z | 1         | DELETED      |
| replen-embed         | 0.1.0   | 2027-01-01T15:15:25.314034Z | 30        | BLOCKED      |
| replen-errors        | 0.1.0   | 2027-01-01T15:15:17.38121Z  | 119       | BLOCKED      |
| replen-evals         | 0.1.0   | 2027-01-01T22:10:03.489257Z | 6         | DELETED      |
| replen-events        | 0.1.0   | 2027-01-01T15:15:34.760671Z | 19        | BLOCKED      |
| replen-extract       | 0.1.0   | 2027-01-01T18:38:22.932471Z | 18        | BLOCKED      |
| replen-git           | 0.1.0   | 2027-01-01T17:30:16.949323Z | 5         | DELETED      |
| replen-graph         | 0.1.0   | 2027-01-01T18:23:14.716429Z | 45        | BLOCKED      |
| replen-index         | 0.1.0   | 2027-01-02T00:30:18.318881Z | 9         | DELETED      |
| replen-instructions  | 0.1.0   | 2027-01-01T15:15:38.527165Z | 1         | DELETED      |
| replen-kernel        | 0.1.0   | 2027-01-01T17:37:46.118867Z | 28        | BLOCKED      |
| replen-knowledge     | 0.1.0   | 2027-01-02T00:37:44.336242Z | 6         | DELETED      |
| replen-labels        | 0.1.0   | 2027-01-01T18:53:52.22523Z  | 28        | BLOCKED      |
| replen-lsp           | 0.1.0   | 2027-01-01T19:13:21.993318Z | 12        | BLOCKED      |
| replen-mcp           | 0.1.0   | 2027-01-01T21:33:03.304097Z | 13        | BLOCKED      |
| replen-merge         | 0.1.0   | 2027-01-01T18:00:20.055476Z | 1         | DELETED      |
| replen-net           | 0.1.0   | 2027-01-01T21:13:40.908568Z | 31        | BLOCKED      |
| replen-orchestrator  | 0.1.0   | 2027-01-01T19:20:43.484903Z | 8         | DELETED      |
| replen-permissions   | 0.1.0   | 2027-01-01T15:18:45.195107Z | 53        | BLOCKED      |
| replen-plan          | 0.1.0   | 2027-01-01T18:07:41.178604Z | 51        | BLOCKED      |
| replen-plugins       | 0.1.0   | 2027-01-01T20:20:37.013694Z | 10        | BLOCKED      |
| replen-policy        | 0.1.0   | 2027-01-01T16:05:16.285864Z | 16        | BLOCKED      |
| replen-proto         | 0.1.0   | 2027-01-01T16:06:22.375369Z | 17        | BLOCKED      |
| replen-provider      | 0.1.0   | 2027-01-01T21:40:16.952223Z | 20        | BLOCKED      |
| replen-pybindings    | 0.1.0   | 2027-01-01T16:07:34.738797Z | 1         | DELETED      |
| replen-questions     | 0.1.0   | 2027-01-01T19:27:59.952004Z | 8         | DELETED      |
| replen-repl-mcp      | 0.1.0   | 2027-01-01T19:43:16.836478Z | 9         | BLOCKED      |
| replen-repl-tools    | 0.1.0   | 2027-01-01T19:50:32.389597Z | 9         | BLOCKED      |
| replen-research      | 0.1.0   | 2027-01-01T22:17:50.285808Z | 1         | DELETED      |
| replen-resolve       | 0.1.0   | 2027-01-01T19:57:45.348386Z | 1         | DELETED      |
| replen-roles         | 0.1.0   | 2027-01-01T16:22:44.80645Z  | 12        | DELETED      |
| replen-routing       | 0.1.0   | 2027-01-01T22:33:22.802555Z | 5         | DELETED      |
| replen-sandbox       | 0.1.0   | 2027-01-01T20:13:01.749645Z | 18        | BLOCKED      |
| replen-sandbox-exec  | 0.1.0   | 2027-01-01T20:27:48.983182Z | 1         | DELETED      |
| replen-scheduler     | 0.1.0   | 2027-01-01T20:43:12.404366Z | 2         | DELETED      |
| replen-scip          | 0.1.0   | 2027-01-01T20:50:38.732553Z | 5         | DELETED      |
| replen-secrets       | 0.1.0   | 2027-01-01T20:57:53.913847Z | 34        | BLOCKED      |
| replen-session       | 0.1.0   | 2027-01-01T23:08:09.617633Z | 9         | BLOCKED      |
| replen-shell         | 0.1.0   | 2027-01-01T22:40:34.271578Z | 12        | BLOCKED      |
| replen-skills        | 0.1.0   | 2027-01-01T22:47:54.310801Z | 9         | BLOCKED      |
| replen-store         | 0.1.0   | 2027-01-01T23:03:12.582023Z | 12        | BLOCKED      |
| replen-telemetry     | 0.1.0   | 2027-01-01T16:29:57.356042Z | 5         | DELETED      |
| replen-testkit       | 0.1.0   | 2027-01-01T16:37:38.845101Z | 7         | BLOCKED      |
| replen-tools         | 0.1.0   | 2027-01-02T00:46:50.598711Z | 9         | BLOCKED      |
| replen-ui            | 0.1.0   | 2027-01-01T23:17:49.57483Z  | 8         | DELETED      |
| replen-vault         | 0.1.0   | 2027-01-01T23:33:18.459534Z | 14        | DELETED      |
| replen-vault-tools   | 0.1.0   | 2027-01-01T23:47:45.151219Z | 5         | DELETED      |
| replen-wasm          | 0.1.0   | 2027-01-02T00:04:21.584005Z | 1         | DELETED      |
| replen-workflow-host | 0.1.0   | 2027-01-02T00:07:39.678044Z | 5         | DELETED      |
| replen-workspace     | 0.1.0   | 2027-01-02T00:22:54.218051Z | 19        | BLOCKED      |
| replen-cli           | 0.1.0   | 2027-01-02T01:08:00.029142Z | 1         | DELETED      |
| replen-tui           | 0.1.0   | 2027-01-02T01:16:48.698749Z | 2         | DELETED      |
| replen-tui-mcp       | 0.1.0   | 2027-01-02T09:36:39.845011Z | 0         | DELETED      |

## What remains

1. The 34 blocked names cannot be permanently deleted through the
   crates.io website while retained `replen-base` 0.1.0 remains published.
   The 34 names are yanked. For permanent deletion, ask the crates.io team
   at help@crates.io to remove the old `replen-base` 0.1.0 version (or
   force-delete the blocked names), then delete the remaining names in
   dependency order, or accept them as retained yanked names.
2. No single-version deletion exists in the crates.io owner API or UI;
   the crates.io admin tool has a `delete_version` command, so a support
   request is the only path to clear the blocks without removing the
   retained `replen-base` crate.
3. If the remaining names are deleted later, update this report and run
   post-deletion API checks.

## Evidence

- verification/crates-io-delete-attempt.json (API token 403, website
  session 204/422 results, yank 200 results, post-state checks)
- Crates.io API metadata captured before deletion under
  /tmp/opencode/p4-evidence/

Owner confirmation: given 2027-01-02. Deletion completion sign-off:
pending for the 34 blocked names.
