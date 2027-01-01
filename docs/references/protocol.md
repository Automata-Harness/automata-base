# Protocol reference

Generated from components/base/crates/replen-proto/src/method.rs and the
protocol method table in docs/protocol.md. Do not edit by hand; run
`python3 scripts/docs/generate_references.py`.

| Method | Params | Result |
| --- | --- | --- |
| `hello` | protocol, client, features | protocol, server, features |
| `session.create` | title?, agent? | session |
| `session.ensure` | none | session, title?, last_seq |
| `session.prompt` | session, text | session, run |
| `session.repl` | session, code, rerun_of? | session, run |
| `session.queue` | session, action, text?, id?, reason?, finished?, mode? | session, items[], paused?, taken? |
| `session.rewind` | session, action, kept_id?, hidden?, expected_revision? | session, kept_id?, hidden, rewound_at_ms?, revision |
| `session.attachment` | session, action, name?, data?, id?, upload_id?, offset?, expected_id? | session, items[], attachment?, data? |
| `kernel.status` | session | session, state, pid?, error?, restarts, crashed, generation |
| `session.cancel` | session, run?, job? | cancelled |
| `effort` | session, level? | session, level?, model, offered[], note? |
| `session.model` | session, model? | session, model, provider?, offered[]: id, provider, context?, efforts[], vision |
| `session.agent` | session, agent? | session, agent, label, offered[]: id, label, description |
| `session.goal` | session, action?, objective?, tokens?, turns?, evidence? | session, goal?: objective, status, tokens_used, token_budget, turns_used, turn_budget, evidence? |
| `session.pause` | session, paused? | session, paused |
| `session.list` | none | sessions[]: session, title?, last_seq |
| `session.resume` | session | session, title?, last_seq |
| `plan.get` | session | session, plan? (owned by replen-plan) |
| `board.status` | none | running, ready, held_by_cap, weight, cap, available, reason?, cores, load, memory_gib, free_memory_gib, age_seconds |
| `run.list` | session | runs[]: run, session, state |
| `run.get` | run | run, session, state |
| `budget.get` | session | session, pool, totals, models[], agents[], turns[], turns_total, turns_dropped, routes[], context?, providers[], money?, notes[] |
| `agent.card` | session, role? | role, mode, description, prompt_file, prompt_version, prompt_hash, instructions, model?, tools[], permissions[], task?, brief? |
| `workflow.graph` | session | workflow, hash, sealed, layer, entry, run?, nodes[], edges[], total_nodes, total_edges, cut |
| `graph.overview` | filters?, limit? | the map's Overview document |
| `graph.view` | cluster, filters?, limit? | the map's ClusterView document |
| `graph.node` | node, filters?, path_to?, impact? | the map's NodeDetail document, with dossier, path? and impact? |
| `graph.rebuild` | none | discovered, parsed, skipped, failed[]: file, reason; symbols, edges, labels, unresolved, commit? |
| `tests` | paths[] | changed[], direct[], transitive[], unattributed[], unknown[], graph_commit?, depth, clamped, suite, cut?, warn?, claim |
| `symbols` | test, depth? | test, reached[], unattributed, unknown[], graph_commit?, depth, claim |
| `replay` | session | session, events, head, first, second, identical, divergence?: line, first, second |
| `improve` | none | path, entries, ledger |
| `finish` | session, promote? | session, report_path, prompt_path, requests, commands[]: name, calls; failures[]: command, code, seq; verdicts[]/disagreements[]: label, claim, check, evidence; preference?: left, right, chosen; proposal?: kind, name, target, version?, directory, body |
| `vault.report` | none | out, cards, files, manifest, commit? |
| `plan.edit` | item, content | item, written |
| `config.explain` | key | key, value, layer, overrides_workspace, overrode[], hash? |
| `config.set` | key, value, layer, hash? | key, path, hash, value, layer, overrides_workspace, overrode[] |
| `config.check` | none | origins[], keys, valid, detail |
| `diagnostics.doctor` | none | checks[]: check, status, detail; summary, failed |
| `diagnostics.records` | none | rows[]: id, name, status, verdict, detail; summary, malformed, total |
| `models.explain` | role?, size?, entry? | mode, size?, chosen, report, rejected[]: name, reason |
| `credential.list` | none | credentials[]: provider, last_four, source; file |
| `credential.set` | provider, value | provider, last_four |
| `credential.remove` | provider | provider, removed, file |
| `skills.validate` | none | clean, text, refusals[] |
| `skills.install` | path | name, destination |
| `skills.remove` | name | name, package, history_kept |
| `addons.list` | none | addons[]: id, version, kind, state, order?, digest, capabilities[], requires[] |
| `addons.install` | path | id, version, state, digest |
| `addons.remove` | id | id, remaining |
| `addons.doctor` | none | findings[]: id, status, detail, version, state, digest; failed |
| `permissions.explain` | action, resource | decision, rule?, scope?, action, resource, refusal?, authority? |
| `workspace.trust.request` | answers[]? | workspace, delta[], refused[]?, restricted (workflows, skills, prompts, servers), pending, expired, timeout_ms, expires_in_ms? |
| `session.workflow` | session, item, workflow? | session, run, workflow, hash, sealed |
| `session.question` | session, question?, answer? | question?, accepted |
| `ask.answer` | session, question, answer | accepted, state, answer? |
| `app.list` | none | targets[]: target, kind, step_mode, capabilities[] |
| `app.describe` | target | target, hello, actions[], observations[], permissions[] |
| `app.inspect` | target, path?, filter?, depth? | target, level, nodes[], truncated, absent? |
| `app.act` | target, action, args? | target, action, ok, via, post |
| `app.observe` | target, what | target, what, level, artifact?, value? |
| `app.step` | target, ticks | target, tick, digest |
| `app.snapshot` | target | target, artifact |
| `app.wait_for` | target, predicate, deadline_ms | target, satisfied, waited_ms, level |
| `subscribe` | from?, sessions? | cursor, more |
