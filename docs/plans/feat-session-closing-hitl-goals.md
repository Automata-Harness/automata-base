# Working plan: session closing, HITL ask, stop/continuation + Goal mode, layered file permissions

**Status:** COMPLETE - worktree `feat/session-closing-hitl-goals` implemented and verified.
**Scope:** harness behaviour and the permission config system. FINDINGS.md and the
findings inside it are owned by someone else; do not edit or act on that file.

## Proposed Angular git identity

- Branch: `feat/session-closing-hitl-goals` (Angular type/scope style; scope `session`)
- Worktree: `.worktrees/feat-session-closing-hitl-goals`
- Base: `main` (integration branch from workflow config)
- Commit subjects: Angular convention `type(scope): lowercase imperative description`
  under 72 chars, body wrapped at 80 (see AGENTS.md).
- Proposed commits:
  - `feat(session): split session and dispatched prompt contracts`
  - `fix(session): preserve prose around closing blocks`
  - `feat(operator): complete ask options and free-text answers`
  - `feat(loop): bound length continuation and closing retries`
  - `feat(goal): add durable session goals`
  - `feat(permissions): add child directory permission layers`
  - `docs(permissions): document layered file permissions`

## Locked user decisions

1. **Site-aware session contract** (proper session prompt/role variant, `asks_user`
   authority at the Main site) **plus** a file permission config system with global,
   workspace and child propagation.
2. **Closing delivery:** interim extractor + prose preservation now; terminal
   `closing` tool as the follow-up architecture epic.
3. **Prompt-back:** complete the `operator.ask` UI/API path (options, free text,
   decline, timeout) and allow the session agent to use it.
4. **Continuation:** both bounded `stop.length` continuation + validation retry
   **and** an explicit durable Goal mode for long-running work.

## Research constraints that drive the plan

- Prompt-only JSON is a known failure mode; industry harnesses validate and re-prompt
  with the exact error (Claude Agent SDK structured outputs, Haystack hook, Docker
  Agent tool mode, Spring AI validation advisor) or use native schema/tool calls.
- Structured output validity is not semantic correctness (When JSON Is Not Enough);
  forcing JSON on every interactive answer can hurt reasoning (Let Me Speak Freely?).
- HITL questions should be a paused run with a resumable answer (Claude
  AskUserQuestion, OpenAI Agents SDK HITL), not a report field; subagents should not
  be able to ask the user.
- Auto-continuation must be bounded and stop-reason aware (Claude stop reasons, Codex
  Goals): `stop.length` is truncation; `stop.answer` is completion; `stop.limit.*`
  and `stop.budget` are ceilings/budgets; loops need guards (infinite agentic loops,
  LoopTrap, resource amplification).

## 0. Worktree bootstrap (blocked by Plan mode)

- [x] `git worktree add -b feat/session-closing-hitl-goals .worktrees/feat-session-closing-hitl-goals main`
- [x] Confirm `git status --short` in the new worktree is clean; do not touch `FINDINGS.md` or `.automata/worktrees/`.
- [x] Record baseline: `bash scripts/gates/offline.sh` (or at minimum targeted tests before edits).
- [x] Add this plan file to the worktree if the implementation agent keeps plans in-tree; otherwise keep it here and reference it in the PR/commit body.

## 1. Site-aware session vs dispatched contract (Decision 1)

- [x] Add a site-aware prompt selection path: dispatched implementer keeps `prompts/implementer.md` (machine closing/report contract); the Main/session site gets a session prompt variant (new file or site-composed section) that says:
  - answer the user in normal prose; do not end with a JSON closing by default;
  - use `ai.operator.ask` for a blocking decision or clarification;
  - closing `questions` are only for non-blocking notes if a closing is emitted.
- [x] Keep the dispatched prompt's closing contract and "may not ask the user" rule unchanged in substance; remove the session-mode ambiguity from `prompts/implementer.md` or keep a short pointer to the site variant.
- [x] Make `asks_user` site-aware (e.g. `Role::asks_user_at(Invocation)` or a run-site grant) so:
  - session/Main implementer may call `operator.ask`;
  - subagent/dispatched implementer is refused by capability admission with a typed error, not only by prompt text.
- [x] Update `agent.card` permissions output and `RoleRecord.can_ask_user` to reflect the site.
- [x] Update prompt version/header and `crates/automata-roles/src/prompt.rs` pinned hashes; update `scripts/gates/prompts.py` budgets/pins if a new prompt file is added; update prompt tests (implementer asks for closing; session prompt does not; forbidden fields remain absent).
- [x] Add tests: session prompt content; dispatched prompt content; subagent `operator.ask` refusal; session `operator.ask` admission.

## 2. Closing display: strict report parser + display extractor + prose preservation (Decision 2)

- [x] Keep `Closing::parse` strict for the report/coordinator path.
- [x] Add a display-only extractor (e.g. `Closing::extract_answer` / daemon helper) that accepts:
  - whole-answer JSON;
  - whole-answer fenced `json` block;
  - a trailing fenced `json` block after prose (this session's exact failure case);
  - optionally a trailing bare JSON object.
    Reject arbitrary `{...}` in code examples; require exact closing keys and validation.
- [x] Restrict fence language to `json`/`jsonc` (or document why any fence is accepted); add test for a fake closing in a code example before the real closing.
- [x] Preserve prose: either carry `prose` in the `display {kind: "closing"}` fact or split the say block in `apply_closing_display`. Never replace a prose+closing block with only the Closing block.
- [x] Update all renderers: `automata-tui/src/render.rs`, `automata-web/src/daemon.rs`, `automata-ui-web/src/lib.rs`, `automata-gui/src/lib.rs`; update `docs/protocol.md` and `docs/tui.md`; add golden frame/test for prose + Closing.
- [x] Bounded validation retry for required closings: on `ClosingError`, re-prompt with the exact error, max 2 attempts, count toward turns/tokens; session mode falls back to plain text. Tests with fake provider.
- [x] Add regression test using the exact transcript text from session `sess_01mad6mdjp4c17ryg00000000s` block `delta-830`: prose preserved, Closing block rendered, raw JSON gone.
- [x] Follow-up architecture epic recorded for a later change: terminal `closing` tool with JSON schema was not implemented in this slice; the interim extractor + bounded validation retry cover the current contract.

## 3. Complete `operator.ask` (Decision 3)

- [x] Fix `ask.asked` payload handling in `automata-web/src/daemon.rs`: keep `options`, `timeout_ms`, `expires_in_ms`; render a question block, not a generic permission.
- [x] Complete client answer path: option selection, "Other" free text, decline, expiry/timeout state; send `AskAnswerReply { index | text | decline }` via `Method::AskAnswer`; surface errors instead of discarding the result.
- [x] Fix the current approve→`index: Some(0)` bug for open questions; add regression test that a free-text ask cannot be answered as index 0 and can be answered with text.
- [x] Implement question UI in TUI (`automata-tui/src/interactive.rs`/`render.rs`), web (`automata-web`), GUI (`automata-gui`), UI-web (`automata-ui-web`); add golden/fixture tests.
- [x] Verify daemon paused-run behaviour with an integration test: model calls `operator.ask` -> client answers -> answer appended as user turn -> model called again automatically; timeout/cancel/decline paths covered.
- [x] Session prompt instructs `operator.ask` for blocking questions; closing questions remain non-blocking only.
- [x] Do not make post-hoc conversion of closing questions to asks the primary path; if added later, make it an explicit user action with bounded new turns.

## 4. Stop/continuation policy + durable Goal mode (Decision 4: both)

- [x] Document the stop matrix in `docs/protocol.md` (and reference it from prompts/runbook):
  - `stop.answer`: end run; no auto-prompt in normal sessions;
  - `stop.length`: bounded continuation (max 2) with "continue from where you left off, more briefly"; count turns/tokens; error breaker; surface if still truncated;
  - `stop.limit.turns/tokens/wall_clock/tool_calls` and `stop.budget`: no silent auto-continue; typed stop surfaced; manual continue or explicit Goal mode;
  - `stop.cancelled`/`stop.filtered`: stop; refusal: no blind retry.
- [x] Implement bounded `stop.length` continuation in the daemon/agent loop; tests for continuation, cap, accounting, and no continuation on `stop.answer` or limits.
- [x] Implement closing validation retry per section 2; tests for max attempts and exact error feedback.
- [x] Implement durable Goal state (session-scoped): objective, status (`active`, `paused`, `complete`, `budget_limited`), budget (tokens/turns), progress/evidence, origin; persistence and protocol methods/events; user pause/resume/clear.
- [x] Implement event-driven continuation dispatcher: continue only when goal active, thread idle, no queued user input, budget remains; require evidence-based completion; suppress next automatic continuation when a continuation turn makes no tool call; interruptions pause; limit/budget stops transition to budget_limited rather than spinning.
- [x] Add loop guards and tests: no auto-continue without goal; no spin after no-tool continuation; budget/turn exhaustion; user input preempts continuation; pause/resume/clear; crash/restart restores goal state.
- [x] Add Goal UI/status surface in TUI/web (at minimum status line and commands), with tests.

## 5. File permission config system: global, workspace, child propagation (Decision 1 extra)

- [x] Write/restore `docs/permissions.md` (currently referenced by code but absent from `docs/`) describing the action vocabulary, scopes, file rule grammar, deny-wins/meet semantics, and the new global/workspace/child layers.
- [x] Reuse existing layered `[permissions]` table and broker meet semantics; do not create a second rule engine.
- [x] Define child layer files: a child directory `<dir>/.automata/permissions.toml` (or a single documented filename) discovered along the ancestor chain from the target directory to the workspace root; rules apply only to that child's subtree.
- [x] Parent propagation: global -> workspace -> ancestor child layers -> target child; parent rules apply to all descendants; child rules can only narrow (deny/ask), never widen; sibling subtrees unaffected.
- [x] Prefix child file rule resources with the child's workspace-relative path when building policies; handle exact directory vs descendants correctly (`dir` and `dir/**`).
- [x] Restrict child files to filesystem actions (`fs.read`, `fs.list`, `fs.write`, `fs.edit`, `fs.delete`, `fs.move`); refuse other actions in child files; child `mode` applies only to those actions in the subtree.
- [x] Add a `Scope::Child` (or Directory) scope with a documented rank; update `Scope::ALL`, ranks, display, and tests; keep `Combined` meet semantics.
- [x] Add config resolution support for child permission layers (`automata-config` `Layers`/`Resolved`/`PermissionLayer`), with origin path provenance; ensure malformed child files name file/line/key; skip `.git`/state/cache directories as documented; reject symlink/.. escapes.
- [x] Wire daemon `automata-daemon/src/permissions.rs::policies` to load child layers and prefix rules; ensure `permissions.explain` names the child file and winning rule.
- [x] Add tests: global allow + workspace deny; workspace allow + child deny; child allow cannot lift parent deny/ask; nested child chain; sibling unaffected; directory exact/descendant matching; malformed file; symlink escape; non-fs action refused in child file; mode semantics; explain provenance; integration through daemon/kernel broker.
- [x] Document trust posture: child configs are repo-controlled and monotonic (can only restrict), so no widening; state that explicitly in `docs/security.md`/`docs/permissions.md`.

## 6. Verification, docs, and commit checklist

- [x] Targeted tests:
  - `cargo test -p automata-roles -p automata-config -p automata-permissions`
  - `cargo test -p automata-agent -p automata-daemon -p automata-web`
  - `cargo test -p automata-tui -p automata-ui-web -p automata-gui`
- [x] Prompt gate: `python3 scripts/gates/prompts.py` (update versions/pins/budgets; no banned phrases).
- [x] Full offline gate: `bash scripts/gates/offline.sh` (exit 0; attach log paths and tail output).
- [x] Docs updated: `docs/protocol.md`, `docs/tui.md`, `docs/permissions.md`, `docs/runbook-coordinator.md` display-kind checklist; any new events/methods documented.
- [x] Git status clean except intended files; commit per Angular subject above; no `--no-verify`; no worktree merge until coordinator/owner asks.
- [x] Final evidence note: commands run, test counts, gate exit codes, file list, any deviations.

## 7. Discovered bugs/improvements to keep on the list

- [x] `Closing::parse` rejects prose + fenced JSON (this session's raw JSON screenshot).
- [x] `apply_closing_display` replaces the entire say block; naive parser fix would delete prose.
- [x] `Closing::strip_fence` accepts any fence language; tests cover only pure JSON/whole fence.
- [x] `operator.ask` `ask.asked` drops options/timeout/expires_in_ms.
- [x] `permission_answer` maps approve→index 0 and deny→decline for operator.ask; open/free-text asks fail.
- [x] `ask.answer` result is discarded in `automata-web/src/daemon.rs`; failures are silent.
- [x] `asks_user` is not enforced in capability admission; `operator.ask` is declared for every run.
- [x] No `stop.length` continuation; no validation retry with exact `ClosingError`.
- [x] `docs/permissions.md` is referenced by code but absent from the tree.
- [x] Fixed the pre-existing ui-panels/todo control-document merge bug (ui-panels owns the shell label; todo merges its sidebar/keybindings) so the full gate is green.
- [x] Fixed a latent pin-root race in `automata-skills::overlay` (`default_pin_root` now creates its roots atomically) that could make parallel kernel tests lose their pinned skill directory.
- [x] Fixed the baseline drift between the Rust skill namespace/blocked tables and the Python runtime (`show` bindings and `pprint`) exposed by the offline gate.

## 8. Done when

- [x] Worktree exists at `.worktrees/feat-session-closing-hitl-goals` on `feat/session-closing-hitl-goals` (or the implementation agent's equivalent Angular name).
- [x] Session mode no longer forces a machine closing JSON; session can ask via `operator.ask` and be prompted back automatically with the answer.
- [x] Dispatched implementer still has strict closing/report contract; required closing failures retry boundedly with exact errors.
- [x] Prose + fenced closing renders prose + Closing block, with no raw JSON and no lost text.
- [x] `operator.ask` supports options, free text, decline and timeout in TUI/web/GUI/UI-web.
- [x] `stop.length` continuation and explicit Goal mode are implemented and tested; `stop.answer`/limits do not silently auto-continue.
- [x] Global/workspace/child file permission config propagates downward, can only narrow, and is explained by `permissions.explain`.
- [x] `bash scripts/gates/offline.sh` is green and every checkbox above is ticked with evidence.

## 9. Final verification evidence

- Offline gate: `bash scripts/gates/offline.sh` exit 0, ending
  `OK  offline gate clean   (logs: target/gates/)`; every step from census
  through v0.1 self-test and MCP retired controls printed `ok`.
- Targeted suites: `cargo test -p automata-roles -p automata-config -p automata-permissions`,
  `cargo test -p automata-agent -p automata-daemon -p automata-web`,
  `cargo test -p automata-tui -p automata-ui-web -p automata-gui` all pass.
- Workspace: `cargo clippy --workspace --all-targets --locked -- -D warnings`
  passes, `cargo test --workspace --locked --quiet` passes once `automatad`
  is built, and `git status --short` is clean on
  `feat/session-closing-hitl-goals`.
- Plan status: every checkbox in sections 0 through 8 is ticked.
