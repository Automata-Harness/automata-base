# The reference engine adapter

The engine-side half of the game-engine adapter in `crates/automata-app/src/engine`.
The Rust side is the production code: it parses the protocol's typed commands,
evaluates every postcondition, redacts credentials, and writes the replay
artifact. This directory is the **plugin a project loads**, in the engine's own
language, so the contract is shown against a real engine rather than described.

One engine is chosen and it is Godot 4 with `GDScript`: it has a documented
headless mode (`godot --headless`), its `Control` tree is a UI tree the adapter
can report, and a bridge is one autoload rather than an editor plugin. Unreal's
Remote Control, Unity's ML-Agents socket and a custom engine's command bus take
the same shape, which is why the Rust seam is a trait and not a client for one of
them.

## What the gate runs, and what it does not

The offline gate does **not** run Godot. It runs
`crates/automata-app/src/engine/headless.rs`, a deterministic fixed-timestep world
implementing the same `Bridge` trait, so the adapter's behaviour - step, inspect,
act, postcondition, snapshot, replay - is proven with no GPU, no editor and no
engine installed. This plugin is checked for one thing the gate can check without
a compiler: its **vocabulary**. `crates/automata-app/tests/engine_flow.rs` reads this
directory's `engine_bridge.gd` and reddens if it carries a file-system class, a
directory walker, a resource loader, an `OS` call, or a property read or write by
name. The live tier is the real engine.

## The wire

One JSON object per line in, one per line out, over a loopback socket
(`127.0.0.1:9080`, one client at a time). A request names a verb:

| Verb         | Answer                                                              | Rust counterpart     |
| ------------ | ------------------------------------------------------------------- | -------------------- |
| `info`       | target, engine, version, `step_mode`, `timestep_ms`                 | `Bridge::info`       |
| `schema`     | actions, components and field types, axes, dialogue lines           | `Bridge::schema`     |
| `world`      | the scene: level, tick, seed, generator, entities, inputs, dialogue | `Bridge::world`      |
| `ui`         | the HUD and login menu as protocol nodes                            | `Bridge::ui`         |
| `command`    | applies one typed command                                           | `Bridge::command`    |
| `advance`    | advances `ticks` fixed steps                                        | `Bridge::advance`    |
| `trace`      | the last `ticks` ticks and the commands each one carried            | `Bridge::trace`      |
| `screenshot` | the frame's bytes, or a refusal in a headless run                   | `Bridge::screenshot` |

A command is a closed set - `spawn`, `set_component`, `set_input`, `say` - and
every field it may write is named in `COMPONENTS`. A value is a tagged union
(`{"int": 4}`, `{"bool": true}`, `{"text": "ada"}`) so a command cannot change a
field's type by sending a different JSON value. There is no request that takes a
name and reaches an object by it: that is the "arbitrary reflection" the adapter
must not expose, and it is a property of the dispatch, not of a check.

## What it must never expose

- **The file system.** No `FileAccess`, no `DirAccess`, no `ResourceLoader`, no
  save file. The adapter's action set has no file word, and this plugin opens no
  file at all.
- **The operating system.** No process, no environment, no clock a caller can set.
  The world advances by `advance`, never by wall time.
- **Arbitrary reflection.** No `Object.get`/`Object.set` by name and no
  `get_property_list`. Every command is a branch of a `match`, and every field is
  a row of `COMPONENTS`.
- **A credential.** The `Account` component holds one so `inspect` has something
  to redact and `set_component` has something to refuse. The plugin reports what
  the widget holds - which is what a real `Control` tree does - and the adapter
  redacts it by role before any frame, log or artifact carries it.

## Determinism

A replay is a claim, and this project can make the strong one: the state is
integer. A position is whole units, an input axis is thousandths of a unit
(`-1000..=1000`), and the generator advances once per tick from a seed that is
part of the snapshot. The recording in
`crates/automata-app/tests/fixtures/engine.recording.json` is `(snapshot, actions,
digests)` and replays to the same digests with no GPU.

An engine whose state is floating point cannot make that claim, and the adapter
does not pretend otherwise: the recording names its tolerance, and a recording
that claims anything but `exact` is refused rather than replayed. A realtime-only
engine refuses `step` and `snapshot` outright, which is how a flow is marked
non-reproducible.

## Running it

```sh
godot --headless --path examples/engine-adapter
```

and then a client sends `{"verb": "world"}` on `127.0.0.1:9080`. There is no
client in `automatad` yet: `crates/automata-daemon/src/apps.rs` serves the desktop adapter
over `NoBus` and no engine bridge, which is the daemon item that owns the wiring.
The `Bridge` trait is the seam it will plug into, and this plugin is what a live
client would talk to.
