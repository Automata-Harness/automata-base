# Skills (legacy compatibility bridge)

> **Split notice (2026-12-20).** The single REPL-Module/`module.toml` design is
> withdrawn. The forward contract is [`docs/extensions.md`](extensions.md):
> standard Agent Skills (`SKILL.md`), REPL-Tools (`tool.toml`) and REPL-MCP
> (`.automata/repl-mcp.toml`) are independent extension surfaces. The
> `SKILL.toml` format described on this page is kept only as the legacy
> compatibility bridge for the existing runtime; new extensions use
> `automata extensions`, and a legacy skill can be split with
> `automata extensions migrate <legacy-skill-dir>`.

Status (legacy): the format is decided (ADR-0004) and implemented by `crates/automata-skills`
(S5.1), and the Python overlay is implemented by the same crate (S5.2). `automata
skills list|show|validate` reads it today; `automata run` and the daemon start the
overlay at kernel start. `S5.6` owns the trust lifecycle and the install/remove
verbs, `S5.11` the SEP-2640 render, and `R2.11` the worker and the `skill.tool`
proxy. Level 3 is named as `skill:<name>/references/...` and
`skill:<name>/assets/...`, and `ai.fs` reads it on demand (S5.3d).

What this is: the shape of `SKILL.toml`, the rules the parser enforces, and one
worked example, so an author can write a skill that validates. The parser is the
contract; this document follows it, and a disagreement between the two is a bug
in this document.

What it is not: a security boundary. `[permissions]` is a _declaration of need_.
What a skill actually gets is the intersection of that declaration with the
calling agent's profile (ADR-0003, rule 1). A skill that declares
`filesystem = ["write:/"]` gets nothing extra.

## Layout

```
.automata/skills/<skill-name>/
  SKILL.toml          the whole declaration, one file
  <module>.py         the Python the skill ships, if it ships any
  references/         optional level-3 prose, listed by path and read through ai.fs
  assets/             optional level-3 data, the same rule
```

`SKILL.toml` is the only skill format. A `SKILL.md` is never read at runtime:
not beside a manifest, not instead of one. A directory holding only a `SKILL.md`
is refused, and the refusal names the format it wanted.

A skill's name is its directory's name. Discovery reads
`<skills>/<name>/SKILL.toml`, so the two spellings are checked to be the same
fact.

Vendored and pinned: a skill does not fetch code at runtime, and a requirement
that is not `distribution==version` is refused rather than resolved.

## The shape

The six tables a `SKILL.toml` may have are `[skill]`, `[python]`,
`[tools.<name>]`, `[[mcp]]`, `[permissions]` and `[cleanroom]`. Every key below
is the one the parser reads, and an unknown key anywhere in the document is an
error.

```toml
# document: reference
# Every key at once. `pure = true`, so it declares no `[permissions]` and no
# `[[mcp]]`: rule 7 is why the variant below exists.
[skill]
name = "changelog-guard"        # required: a kebab-case slug, equal to the directory name
version = "0.1.0"               # required: major.minor.patch, optional -pre / +build suffix
description = "Check that a crate change carries a changelog entry before it is committed."
                                # required: ONE sentence, one line, at most 200 characters,
                                # ending in `.`, `?` or `!` - this is the whole catalog entry
category = "review"             # required: a slug
visibility = "public"           # required: internal | public
activation = "auto"             # required: auto | manual
triggers = ["changelog", "release note"]
                                # an `auto` skill needs at least one; `manual` may have none
license = "MIT"                 # optional
# dependencies = ["rust-workspace-layout"]
#                               optional: skills that must be installed with this one.
#                               Shown commented out because this block is copied on its own,
#                               and rule 10 refuses a dependency no layer installs.
override = true                 # optional: this declaration shadows a lower layer's
instructions = """
Call needs_entry with the paths you are about to commit.
"""
                                # required: non-empty, and under 500 lines

[python]                        # optional: the module the tools live in
module = "changelog_guard"      # dotted, and it must resolve to a file inside this directory
pure = true                     # required: JSON in, JSON out, no host access
requirements = ["tomli==2.0.1"] # optional: pinned distributions only
# `pure = true` and a `[permissions]` table are mutually exclusive (rule 7
# below). This block declares neither permissions nor MCP; the variant that
# needs them is in its own block after it.

[tools.needs_entry]             # one table per tool; the key is the tool's name
entry = "changelog_guard:needs_entry"
                                # required: module:attribute, and the module must resolve
description = "Whether a set of changed paths requires a changelog entry."

```

The variant that cannot appear beside `pure = true`: a skill whose module needs
the host. It is a complete document with its own `[skill]` table, because a pure
skill has no host access and an MCP server is a process:

```toml
# document: host
# A skill whose module needs the host: `pure = false`, and permissions declared.
[skill]
name = "changelog-guard"
version = "0.1.0"
description = "Check that a crate change carries a changelog entry before it is committed."
category = "review"
visibility = "public"
activation = "manual"
instructions = """
Call needs_entry with the paths you are about to commit, and report a missing
entry as a finding.
"""

[python]
module = "changelog_guard"
pure = false                    # JSON out, but it may reach the host it declared

[permissions]                   # optional; absent means nothing is declared
filesystem = ["read:.", "write:crates/**"]
                                # each entry is `read:<path>` or `write:<path>`;
                                # the capability half is checked, so `execute:.` is refused
network = true                  # required by rule 8 for the `http` server below
subprocess = true               # required by rule 8 for the `stdio` server below

[[mcp]]                         # optional, one table per server
name = "obsidian"               # required: a slug, unique in the document
transport = "stdio"             # required: stdio | http
command = "obsidian-mcp"        # required for stdio
args = ["--vault", "notes"]     # optional: the argv the program is started with
env = ["HOME"]                  # optional: the *names* the child may see, never values
tools = ["read_note", "search"] # optional: the tools the skill intends to use, by the name
                                # the server lists them under

[[mcp]]                         # a second table: an `http` server, which this harness never starts
name = "notes"                  # required: a slug, unique in the document
transport = "http"              # required: stdio | http
url = "https://notes.example/mcp"
                                # required for http, in place of `command` and `args`
credential = "mcp.notes"        # optional: the broker key the token comes from, never the token
tools = ["search"]              # optional: the same rule as the `stdio` table above
```

The third variant is a skill that injects input into an application. It needs a
`[cleanroom]` table, because the input grant may only be trusted after the
skill has replayed a cassette flow in a room without the session that wrote it:

```toml
# document: interactive
# A skill that drives one application: a ui.inject grant and the cassette its
# clean-room pass replays. `[cleanroom]` is what makes the grant promotable.
[skill]
name = "interactive-app"
version = "0.1.0"
description = "Use when a desktop application must be driven, so every step names a role and a name and checks a typed postcondition."
category = "application"
visibility = "internal"
activation = "manual"
instructions = """
Locate by role and name, never by pixel. One action carries one typed
postcondition, the tree is bounded, and wait_for is the only wait. The cassette
in assets/ is the fixture flow this adapter is proven against.
"""

[python]
module = "interactive_app"
pure = false

[tools.run_flow]
entry = "interactive_app:run_flow"
description = "Run the fixture flow: find by role and name, type, click, assert the value."

[permissions]
ui = ["inject:fixture"]         # one entry per application target
                                # the capability half is checked, so `drive:fixture` is refused

[cleanroom]
cassette = "assets/desktop.cassette.json"
                                # a file inside the skill directory; the room replays it
                                # before promotion, and a changed draft cannot reuse the pass
```

A fourth variant drives a browser. It declares the network it needs and the
cassette its clean-room pass replays; the operator's host allowlist is a
per-call grant, not a constant in the declaration:

```toml
# document: browser
# A skill that drives a browser: it declares the network it needs and the
# cassette its clean-room pass replays. `browser.net` is the adapter's separate
# class, so driving a page never implies a reach the declaration did not name.
[skill]
name = "browser"
version = "0.1.0"
description = "Use when a browser page must be driven, so every step reads the page tree before the pixels and checks a typed postcondition."
category = "application"
visibility = "internal"
activation = "manual"
instructions = """
Read the page tree before the pixels, select by role and accessible name, and
check one typed postcondition per action. The cassette in assets/ is the fixture
flow this skill is proven against.
"""

[python]
module = "browser"
pure = false

[tools.inspect_page]
entry = "browser:inspect_page"
description = "Read the bounded page tree, or name the fallback a canvas or frame needs."

[permissions]
network = true                  # the browser reaches the network, so the skill declares it
                                # the operator's hosts are [browser] net_allow; navigate's
                                # `allow` is the caller's pre-check, not the boundary

[cleanroom]
cassette = "assets/browser.cassette.json"
                                # a file inside the skill directory; the room replays it
                                # before promotion, and a changed draft cannot reuse the pass
```

The `allow` list `navigate` takes is the caller's **pre-check** of the requested
URL. The operator's allowlist is the adapter's configured `[browser] net_allow`,
and the adapter's `NetworkPolicy`/`NetworkGuard`
(`crates/automata-app/src/browser/policy.rs`, `crates/automata-app/src/browser/session.rs`)
is the boundary: it fails an unlisted document, subresource or redirect hop
before the page loads it. A skill declaration cannot move that boundary.

Rules the parser enforces, all of them errors rather than warnings. Each one
names the file and the key, so `automata skills validate` says which line to change:

1. An unknown key is refused, at the top level and inside every table. A skill
   cannot smuggle a field a future version might interpret.
2. `name` is a slug and is the directory's name; `version` is
   `major.minor.patch`; `category` is a slug.
3. `description` is one line, one sentence, at most 200 characters, ending in
   `.`, `?` or `!`. It is the ~100-token-per-skill catalog budget, so a second
   sentence is a second catalog entry.
4. `instructions` is non-empty and under 500 lines. Progressive disclosure
   depends on the body staying small: the instructions are loaded whole when the
   skill activates.
5. `activation` is `auto` or `manual`, and an `auto` skill declares at least one
   trigger. A skill nothing can activate is dead weight in the catalog.
6. A tool's name is a Python identifier, its `entry` is `module:attribute`, and
   its module resolves to a `.py` file inside the skill directory after symlink
   resolution. A module outside it is refused even when it exists: a skill may
   not reach code it does not ship.
7. `[python].pure = true` means JSON in, JSON out, so a pure skill may not
   declare anything in `[permissions]`. The contradiction is refused rather than
   resolved in either direction.
8. A `stdio` server is a process the harness spawns, so the skill must declare
   `permissions.subprocess = true`; an `http` server opens a socket, so it must
   declare `permissions.network = true`. A `stdio` server has a `command` and no
   `url`; an `http` server has an `http`/`https` `url` and no `command` or
   `args`.
9. `requirements` are `distribution==version`. A URL, a path or an unpinned name
   is a runtime fetch, which no layer may do (ADR-0003, rule 3).
10. `dependencies` name skills, and a skill cannot depend on itself. That the
    dependency is _installed_ is a question about the catalog, answered by
    discovery: a skill whose dependency is missing is not installed either.
11. `[[mcp]].env` is a list of variable **names**, not values, and it belongs to
    a `stdio` server, which is the only kind this harness starts. `*` is
    refused, because it is the ambient environment with a longer spelling; a
    name carrying `=` or a NUL is refused, because a value in a committed file
    is a secret in a committed file, and a name a process cannot be given is not
    a name. Each name is trimmed once, so the name the declaration shows is the
    name the child is given.
12. `[[mcp]].credential` is a **broker key**, lowercase and dotted as in
    `mcp.notes`, resolved per request, and never the token itself. It belongs to
    an `http` server; a `stdio` server names its variables in `env` instead. A
    `url` carrying userinfo (`https://user:pass@host/`) or a query parameter that
    names a credential (`?token=`, `?api-key=`) is refused for the same reason:
    the supported way to give a server a secret is the broker, which never writes
    it down.
13. `[[mcp]].tools` is the set the skill intends to use, each entry an
    identifier, which is the name the server lists. It is a declaration and not
    a grant: what a session exposes is `declared ∩ listed ∩ profile`, so a tool
    the server does not list, or one the caller's profile answers `deny` for, is
    not offered - and a destructive tool the profile says nothing about is a
    question, not a release.
14. `permissions.ui` is a list of `inject:<app>` grants. `inject` is the only
    capability; an application target is letters, digits, `.`, `_` and `-`. A
    `ui.inject` grant without a `[cleanroom]` cassette is refused, because an
    input injection the operator granted is exactly the capability a cassette
    flow has to prove. The caller's profile intersects the application set, so
    a target the operator did not grant is removed and named in `narrowings`;
    the broker's `app.control` is the enforcement, and its missing action row
    is the open gap `docs/app-adapter.md` records.
15. `[cleanroom].cassette` is a path inside the skill directory, and it must
    resolve to a file the skill ships. It is the cassette the promotion's
    clean-room pass replays: the `[tools.*]` module is loaded in a fresh
    interpreter with no session namespace, the skill's own tests replay the
    cassette from its directory, and a pass is bound to the draft's content
    digest. A skill that only drives the application its cassette names says so
    in its instructions; a new application is a new declaration and a new
    recording.

## What a worker actually gets

`[permissions]` is met with the caller's own permissions, so a worker never
holds more than the cell that called it: a `write:` the caller may not make is
removed, and a `network` or `subprocess` boolean is granted only when the
caller's policy allows every action in that class (`net.http` and `net.raw`;
`proc.exec` and `proc.spawn`) with no `ask` or `deny`. A `ui.inject` grant is
met with the caller's application set: a target the caller did not grant is
removed, and the `narrowings` list names it. The application itself is still
gated by the broker's `app.control`, whose missing action row is
`docs/app-adapter.md`'s open gap. The `skill.call` result
carries a `narrowings` list naming the declarations that were reduced or
removed, at most one per declaration; a long list ends with a `truncated` entry
naming how many were omitted. A refusal carries the same list in its details.

The host also grants a **baseline** that is not a skill grant and is not
counted against the caller: the interpreter, the Python runtime, read-write
access to the worker's private scratch directory under the session root, read
access to `/usr` and `/etc`, the dynamic-loader directories under `/usr/lib`,
`/usr/lib64`, `/lib` and `/lib64`, and `/dev/null`, `/dev/zero`, `/dev/urandom`
and `/dev/random`. The directory is the worker's own place to write, outside
the workspace; it is removed when the call ends, and the session root when the
run ends. Everything else in the list is what CPython needs to start at all.
`subprocess = true` adds the executable directories (`/usr/bin`, `/usr/sbin`,
`/usr/local`, `/bin`, `/sbin`).

The worker reads a **pinned copy** of the skill directory taken into the
worker's scratch root, not the project skill directory a cell can write. A
symlink to a file inside the tree is copied as that file; a symlink that points
outside the tree or at a directory is refused.

## Worked example

The committed fixture is `fixtures/skills/example`, which is what an author
copies. It declares two skills and validates in the test suite:
`fixtures/skills/example/.automata/skills/changelog-guard/SKILL.toml` is

```toml
# document: worked-example
# fixtures/skills/example/.automata/skills/changelog-guard/SKILL.toml, copied verbatim.
[skill]
name = "changelog-guard"
version = "0.1.0"
description = "Check that a crate change carries a changelog entry before it is committed."
category = "review"
visibility = "public"
activation = "auto"
triggers = ["changelog", "release note", "does this need a changelog entry"]
license = "MIT"
instructions = """
Call needs_entry with the paths you are about to commit. If it returns true,
read CHANGELOG.md with your own file tools and check that the entry names the
affected crate.

Report a missing entry as a finding. Do not edit CHANGELOG.md unless the caller
asked you to: a changelog entry is prose about a change, and prose the caller
did not ask for is prose they will have to rewrite.
"""

[python]
module = "changelog_guard"
pure = true

[tools.needs_entry]
entry = "changelog_guard:needs_entry"
description = "Whether a set of changed paths requires a changelog entry."
```

`changelog_guard.py` sits beside it, and a pure tool is a function over JSON with
no host access:

```python
def needs_entry(args):
    paths = args.get("paths", [])
    crates = {p.split("/")[1] for p in paths if p.startswith("crates/")}
    return {"needs_entry": bool(crates), "crates": sorted(crates)}
```

## What activates a skill

A skill's level-1 line is in every prompt; its body is not. Level 1 is the
compiler's skills section, not the daemon's: the session hands its catalog to
`automata_agent::Context::with_skills` and `automata_context::skills_lines` fits it to the
section's budget, so a catalog that does not fit ends with `<n> more elided`
naming exactly how many entries were dropped. There is one renderer, one budget
and one count.

Four triggers promote an entry to level 2, strongest first:

| Trigger       | What fires it                                                                          |
| ------------- | -------------------------------------------------------------------------------------- |
| `slash`       | `/skill <name>` in the task text                                                       |
| `task-item`   | the work item's `skills:` field, or the task prose naming the skill at a word boundary |
| `description` | one of the skill's `triggers` phrases appearing in the task prose                      |
| `manual`      | `ai.skills.activate` from a cell                                                       |

The first three are per-turn: the match is rebuilt from that turn's text and
nothing is written to the session, so the next prompt without that text does not
carry the body. `manual` is the session's until `ai.skills.deactivate`, because
a person asked once and did not ask to be asked again.

The body rides the compiler's volatile tail, in the `activated skills` section
beside retrieval and artifacts, not the system message. The system message holds
the role's instructions and the catalog, and both stay byte-identical whether or
not a skill activated: a body in the system message would move the cached
prefix and miss the provider's prompt cache on every activating turn. The
section is fenced like the rest of the tail, and a deactivation removes it and
frees its budget.

**A daemon session's prompt is prose only.** The protocol's `session.prompt`
carries one text field and no `skills:` list, so the field half of the
`task-item` trigger has no carrier on the wire: what fires in a daemon session
is the prose naming the skill, `/skill <name>`, a declared trigger, or a manual
activation. `Task::with_named_skills` exists for a caller that does carry the
field, and its unit test is its only caller until the protocol grows one. The
prose match is the whole trigger a client can reach today.

## Does the set cover the work?

A catalog says what exists, never what was needed and was not there. The
coverage matrix answers the second question, and it is generated:
`docs/_meta/skill-coverage.md` for the reader and
`docs/_meta/skill-coverage.json` for the gate, both computed by
`automata_skills::coverage` from four inputs - the trace set
`docs/_meta/skill-traces.jsonl`, the class rules, the installed catalog and the
clean-room material. `scripts/coord/skill_coverage.py --write` refreshes the
snapshot and the report; `--check` fails when the committed report is not what
the committed inputs render, and the workspace test suite runs the same
comparison, so a drift is a red gate.

A **class** is a group of recorded sessions, selected by an ordered rule over
their paths, labels and words; a session no rule selects is counted as
unclassified and stays in the denominator. Each class gets one status:

| Status     | When                                                                                                                                                            |
| ---------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `covered`  | a skill the class named is installed, its declaration still reaches **that class's own** sessions, and its code passed the clean room and has not changed since |
| `stale`    | that skill exists, but its files changed after the pass that recorded their digest, or its triggers no longer reach the class that used to activate it          |
| `missing`  | the class's sessions named no installed skill                                                                                                                   |
| `unknown`  | too little evidence: fewer than two sessions, or a skill that ships code with no clean-room pass to read                                                        |
| `orphaned` | an installed skill no recorded class names                                                                                                                      |

A class carries one of the first four; `orphaned` is the fifth status in the
matrix and belongs to a skill, never to a class, because a class exists only
because sessions ran.

The trigger half of `stale` is **per class**. The reach set is the class's own
sessions, so a skill whose trigger still matches one class says nothing about
another class that names it; a reach set taken over the whole trace set would
let one session cover every class that ever named the skill. On this tree the
difference is large: the global rule reported 12 of 12 classes covered at
100.0%, and the per-class rule reports 8 of 12 `stale` at 53.1%.

The target is the share of recorded sessions in a `covered` class, reported as
a number with the `stale` and `missing` classes named beside it, the skills
whose triggers drifted listed by class, and the five largest gaps ranked by
session count.

The evidence is a work item's `skills:` field, which is the `task-item` trigger
recorded. A use case nobody named is invisible to the matrix rather than
counted, and that limit is stated in the report itself. The material half of
`stale` has no trust record on this tree today: no shipped skill ships code, so
every `stale` here is the trigger half, and the report says so.

## Level 3: references and assets are read on demand

A skill may ship two directories beside its manifest: `references/` for prose,
examples and checklists, and `assets/` for templates and other data files. When
the skill is active, the prompt names every file under those two directories as
a **skill resource**:

```
level 3 (read on demand through ai.fs): skill:alpha/references/guide.md, skill:alpha/assets/template.txt
```

The path is not workspace-relative, and that is deliberate. `ai.fs` is rooted at
the workspace, while a skill may be installed in the project, workspace or
global layer; a global skill lies outside the workspace entirely. Naming
`.automata/skills/<name>/references/guide.md` would read the workspace copy and miss
the global one, and opening the workspace root to the global directory would
widen every read in the session. Instead `ai.fs` resolves a `skill:<name>/...`
spec against that skill's own root: the same `fs.read` capability, one
read-only root per installed skill, and the workspace root unchanged.

Only `references/` and `assets/` are reachable, and a resource path must name a
file under one of them: `skill:alpha/references` is refused, because a file the
skill root happens to name `references` is not the directory. The kind directory
itself must be exactly `<skill>/references` or `<skill>/assets`; a `references/`
that is a symlink is malformed and `resources()` refuses it, so the prompt never
names a path `ai.fs` would reject. A file that has a second hardlink name is not
listed either: `ai.fs.read` refuses such a file by its single-name rule, so
naming it would hand the model a path the read refuses. The rest of the
directory stays disclosed; only the inode with another name is left out. A path
elsewhere in the skill, a `..` that leaves the directory, or a symlink that
resolves outside it is refused with `path.invalid`, and an uninstalled name is
`path.not_found`.

`fs.read`, `fs.list` and `fs.stat` are the read-class actions that accept the
scheme; every mutating action (`fs.write`, `fs.edit`, `fs.remove`, ...) refuses
it. The broker is asked for `fs.read` (`fs.stat` asks the same) or `fs.list` on
the path relative to the skill directory, so a policy denial still refuses the
call; a skill's `[permissions]` is a declaration of need, not a grant, and adds
no rule here.

Activation never copies a byte. Level 3 is a list of paths, and `ai.fs.read` is
the one read path: that is what makes a large reference free until the model
asks for it.

## Discovery

Native `.automata/skills` roots are searched in layered order: workspace,
parent directories from nearest to farthest, then the global
`$XDG_CONFIG_HOME/automata/skills` directory. Cross-client roots keep their
existing precedence. See `docs/extensions.md` for the shared layer table.

Three layers, highest precedence first:

| Layer     | Directory                                                          |
| --------- | ------------------------------------------------------------------ |
| project   | `<project>/.automata/skills`                                       |
| workspace | `<workspace>/.automata/skills`                                     |
| global    | `$XDG_CONFIG_HOME/automata/skills`, or `~/.config/automata/skills` |

A name declared in two layers is a conflict, and it refuses the whole catalog:
nothing in the two files decides which one is installed. The higher layer must
say `override = true` to shadow the lower one, and only the higher one may:
`override = true` in a lower layer is not a promotion.

A _malformed_ skill is not a conflict. It is dropped from the installed set and
reported, so one bad file does not take the catalog with it - and so
`automata skills list` can still print everything else.

## The Python overlay

A skill's `[python]` block installs into an overlay of its own,
`<session>/skills/<name>`, at **kernel start**. Nothing installs mid-session: a
skill added or changed on disk is picked up by the next start, and a changed
fingerprint is reported as a notice. The one command is

```
uv pip install --python <interpreter> --target <session>/skills/<name> \
    <distribution==version>...
```

The interpreter is read, never written; `--target` is the only install
destination. This is the _install_ half of "the venv is never written": a cell
still holds the workspace `rw`, and in this build `<workspace>/.automata/venv` is
inside that grant, so a cell can write the venv it will use next run. That
residual belongs to R2.9/R2.17 and `docs/permissions.md` states it; the skill
install never targets it.

After `uv` exits, each pinned distribution's `.dist-info` is read and its
`METADATA` compared with the pin, and its `RECORD` must be present, because a
zero exit is not proof the pins landed. The `RECORD` file's own hashes are not
verified: the manifest pins `distribution==version` but carries no hashes to
compare them with (R2.2's venv lock does, and verifies each one). A failure
names the skill and carries `uv`'s output, and it is a notice rather than a
failed boot: the session continues without that skill's tools.

A fingerprint over the skill directory (paths, bytes and link targets, with
`__pycache__` and `.pyc`/`.pyo` skipped) is written into the overlay as
`.automata-fingerprint`. An unchanged skill costs a directory walk and no `uv`
process; a changed one is reinstalled and says so.

The install target is still inside the workspace, so a cell can write a file
into it after a successful install. A second digest covers the **installed
overlay**, byte for byte, and is kept in a trusted record under the operator's
state home, beside the private root and outside the workspace. A start compares
both the skill fingerprint and the overlay digest with that record; a missing,
malformed or different record rebuilds the overlay. A digest stored inside the
overlay would be a digest the cell could rewrite, which is why the record is not
there. The two-start proof is the CLI test: run 1's cell writes
`<session>/skills/<name>/planted.py`, run 2 rebuilds the overlay and the import
fails.

### The overlay is not put on sys.path from the workspace

The session directory is inside the workspace a cell holds `rw`, so the install
target and the skill directory are both paths a cell can write. The kernel makes
a private copy of each bound skill's directory and overlay, grants that root
`--ro` with landlock, and passes the copy to the runtime in `AUTOMATA_SKILLS`. The
workspace paths are never on `sys.path`.

The runtime removes the working directory from `sys.path`, prepends the private
roots, and builds each cell's `__import__` from a wrapper that resolves a
module's file before the loader runs. An origin outside the private roots,
including a module the cell planted in `<session>/skills/<name>`, is refused
before its top level executes. `--ro` is the boundary; the import wrapper is the
guardrail, and `docs/permissions.md` draws that line.

The wrapper is not the only check. The runtime installs an audit hook that sees
every `import` and every `exec`. The import event's `filename` is `None` for a
Python module in CPython 3.14, so the hook resolves the name with the same path
finder the import system uses; that closes
`sys.modules['builtins'].__import__('planted')`, which never reaches the
cell-side wrapper. `importlib`'s loader raises `exec` rather than `import`, so
the hook checks the code object's `co_filename` too; that closes
`spec.loader.exec_module` on a planted file. A cell still executes its own code
(`<cell>`, `<string>`, frozen modules); the rule is about files outside the
private roots.

A namespace snapshot carries the bound skill names. A restore in a later
process compares them with the skills it was started with and reports a name
that disappeared in `missing_skills` rather than leaving the next cell to find a
`NameError`. No `automata run` or daemon verb calls `Kernel::snapshot`/`restore` yet:
the real-runtime test is the caller that proves the frame, and a later
session-resume or worker item owns a production caller.

`AUTOMATA_UV` names another `uv` (a test or an installed layout); `AUTOMATA_OVERLAY_ROOT`
names the private root exactly and is read by both `automata run` and the daemon.
Neither changes what a cell may write: the private root is granted read-only
whoever chose it.

A skill name is refused when it is one of the runtime's own names (`ai`, `bash`,
`audit`, `ui`) or a name the caller's bridge declares. Both entry points build
the run's bridge before installing skills and pass every namespace it declares -
`automata run` through `capability::reserved(&bridge)`, the daemon through the bridge
`launch_environment` composes - so a skill named `fs` or `vault` is refused in
either one rather than shadowing the native namespace. The set is read from the
bridge, never restated: `fs`, `search`, `proc`, `knowledge`, `lsp`, `skills`,
`vault` when the workspace has a vault, and the capability surface's own names
(`capability`, `error`, `labels`) are in both; `mcp` and `operator` are the
daemon's, and `skill` is `automata run`'s alone. A namespace a host does not declare
is not reserved there, so `vault` is free in a workspace with no `.automata/vault` -
the same workspace where a `vault.*` call is `tool.unknown`.

## The command line

```
automata skills list              one line per active skill: name, layer, description
automata skills show <name>       one active skill in full: its declaration and instructions
automata skills validate          every refusal with its file and its key; exit 1 if any
automata skills install <path>    copy a validated package into .automata/skills/<name> and promote it
automata skills remove <name>     deprecate an active skill, delete its package, keep the history
```

`validate` exits 0 when every declaration the layers hold is installed, 1 when at
least one was refused, and 2 when a layer cannot be read at all.

`list` and `show` read the lifecycle as well as the catalog: only an `active`
skill is reported, so a removed, quarantined or drafted skill is neither listed
nor shown even while its declaration parses. A malformed declaration is still
counted by `list` and reported by `validate`.

`install <path>` copies a validated package into `<root>/.automata/skills/<name>/` and
asks the trust lifecycle to promote it. The lifecycle is the decision: the
record must be `reviewed`, its trust material must still match the bytes, and a
project-local first activation needs the operator's approval, which the install
invocation supplies. A refused promotion removes the copy, so a failed install
leaves no half-installed skill. `install` refuses a name that already exists
rather than overwriting it; a patch update is not this verb.

`remove <name>` deprecates an active skill with a `Deprecation::Removed` cause
and deletes the package directory from the layer. Every earlier journal line is
kept, so the history outlives the package. Removing frees the name: a later
observation of the same name starts a new life in the journal, and a reviewed
package can be installed again under it.

## Authoring from a cell

A cell writes a skill through four verbs in the `skills` namespace. They are
declared by the headless host (`crates/automata-cli/src/capability.rs`) and reached
through the dynamic namespace, like any capability with no generated stub:

| Verb                 | Arguments             | What it does                                                                     |
| -------------------- | --------------------- | -------------------------------------------------------------------------------- |
| `ai.skills.scaffold` | `name`, `description` | writes `.automata/skill-drafts/<name>/` with a `SKILL.toml`, a module and a test |
| `ai.skills.validate` | `name`                | runs the static checks over one draft and reports every finding                  |
| `ai.skills.promote`  | `name`                | renames a clean, unrejected draft into `.automata/skills/<name>/`                |
| `ai.skills.reject`   | `name`, `reason`      | records a reason and leaves the draft unlisted                                   |

The draft lives at `.automata/skill-drafts/<name>/`, beside the catalog and not
inside it, so no session lists it: a valid `SKILL.toml` under `.automata/skills/`
_is_ an installed skill. `automata_skills::Author` owns that directory and the
ledger at `.automata/skill-drafts/ledger.toml`; the handler decides only the order of
the lookup, the broker question and the call, and adds no authoring rule.

A rejection is durable. `skills.promote` refuses a rejected draft until
`skills.scaffold` replaces it with a new one - the replacement is what "a new
draft exists" means, and it is the only way back. A rejected draft can still be
validated, because the report is what the next draft has to fix.

A promotion is visible at the next kernel start, never mid-session. The worker
catalog is read when the bridge is built, so a bridge built before the promote
still answers the old lookup; nothing installs into a live kernel. This is the
same rule "The Python overlay" states for a skill changed on disk.

A draft that declares `[cleanroom] cassette` is promoted only after
`Author::attest` has run the draft's tests in a clean room, where they replay
that cassette from the copied directory. The attestation is bound to the
draft's content digest, and the pass is refused when the session asking for it
is the session that scaffolded the draft; `promote` refuses while that writer
session is live. A draft edited after its pass is
stale and cannot promote until it is attested again. The authoring verbs in this
table are the four S5.5 ships; the cell-level verb that calls `attest` is not
among them yet, and adding it is the CLI host's work, not this crate's.

All four verbs ask the broker's `skill.call` action for the skill name before
they write anything (`docs/permissions.md`, "Action vocabulary"): a policy that
denies that action refuses each of them with `permission.denied`, and a
headless `ask` settles to `permission.ask_timeout`, so no verb is a silent
allow.

The daemon's `capability_bridge` declares neither `skill.call` nor these
authoring verbs, so a cell in a daemon session cannot reach them yet. That
parity is the daemon host item's, not this surface's.

## The finish proposal

`/finish` is two documents, and only one of them can change the harness. The
first is a **session report**, folded from the log the session wrote: the
per-command projection (`H9.2a`), the failures with their typed codes, the
context share, and the `H9.2e` verdicts, disagreements and preference. The
second is at most one **proposed diff** - a skill draft, a prompt revision, or a
workflow change - written into the drafts area the four authoring verbs above
already own.

A **skill** proposal _is_ a draft, not a second kind of file the verbs cannot
see. It lives at `.automata/skill-drafts/<name>/`: `scaffold` writes the declaration,
module and test, the proposal's summary is the description (so it names the
situation), its body replaces the generated `instructions` page, and `reject`,
`validate` and `promote` resolve that path through the ledger. `proposal.toml`
and `body.txt` sit beside `SKILL.toml` and record the observations.

The clean room applies to a draft that declares a `[cleanroom]` cassette. A
`/finish` skill proposal is scaffolded with none, so `require_cleanroom` has
nothing to prove and `promote` does not run a clean room over it; that is the
S5.5e rule (no cassette, nothing to prove), not an exemption this item
created. A proposal that needs a clean room must declare its cassette in the
draft first.

A **prompt revision** and a **workflow change** have no authoring verb that
promotes them, so each waits as a proposal document:

```text
.automata/skill-drafts/proposed/<kind>/<name>/
  proposal.toml    schema, kind, target, state = "draft", summary, rationale,
                   before digest, before version (prompt revisions), observations
  body.txt         the proposed text
```

No code reads `proposed/` yet. `H9.2h`'s `improve::land` (`crates/automata-evals`)
applies an `improve::Candidate` - a Config or Agent edit - not this layout,
and no `/finish` verb and no authoring verb promotes a prompt or workflow
proposal. A bridge that reads `proposal.toml`, applies the typed change only on
a `better` verdict, writes the verifier's report, and bumps a prompt's version
and fingerprint is a separate change; until it lands these two kinds wait as
records, and this document says so rather than promising a reader that does
not exist.

`automata_skills::author::observe` is the only producer of the observations the
prompt names, and each is derived from a named datum: a command called three
times where the **registry declares** another capability answers the same
question and that capability was not called; a typed failure code seen three
times; a context section that used at least three quarters of its ceiling in
every request; and every verdict whose claim and check disagree. When the
registry declares no equivalence, the report prints the raw distribution and
says so - it does not call a command overused. A hardcoded equivalence table is
the defect this rule exists to prevent.

A session with no observation produces a report and no diff. A draft offered
anyway is refused with `a proposal with no observation behind it is refused`,
before a draft directory exists, and a `kind` no table row spells is refused by
name (`is not a proposal kind`).

**`/finish` does not promote.** The record captures the target's digest before
the change and, for a prompt, the version its header declares, so the change is
reversible and the promotion step has the version it must bump rather than one
it infers. A skill proposal is promoted through `validate`, `attest` and
`promote` above. A prompt or workflow proposal has no promotion path in this
build: it waits as a record, and the bridge that applies it is the separate
change above. A proposal that fails its evaluation keeps `state = "draft"`;
the numbers that refused it live in the verifier's report at
`.automata/improve/verdicts/round-<n>.json`, not in `proposal.toml`. `--promote` is
refused by the finish verbs by name, and the test
`finish_cannot_take_the_promotion_step` proves that a finish turn leaves the
target prompt and the catalog byte-identical.

## What a skill may not do

- Reach a capability the calling agent does not have. Permissions are
  intersected, never unioned.
- Ship a `SKILL.md` and expect it to be read. There is no Markdown path
  (ADR-0004).
- Ship a module outside its own directory, or call one that is not there.
- Declare a `ui.inject` grant with no `[cleanroom]` cassette, or a cassette the
  skill does not ship: input injection is a capability the operator granted,
  and the cassette flow is what the clean room proves before promotion.
- Read, type or log a password field. The adapter's targets are the elements its
  cassette names; a password role is not one of them.
- Spawn a process without declaring `permissions.subprocess = true`, or open a
  socket without `permissions.network = true`.
- Declare a permission it contradicts: `pure = true` with any `[permissions]` is
  refused.
- Declare a secret. `env` is a list of names, `credential` is a broker key, and a
  `url` carrying userinfo or a credential-named query parameter is refused: a
  declaration is a committed file, and a committed file is never where a token
  lives.

## The SEP-2640 render

When an external MCP client asks for a skill, the daemon renders a `SKILL.md`
**in memory** from the parsed `SKILL.toml`. The render is a pure function of the
declaration, byte-stable for a given input, and never written to disk. It exists
for interoperability, not as a second format.
