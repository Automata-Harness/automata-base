extends Node
## The engine side of the automata bridge: a closed command surface.
##
## This is the reference plugin `crates/automata-app/src/engine` ships against. It
## speaks one line of JSON per request and one line per answer over a loopback
## socket, and it dispatches over a **closed** set of verbs and commands: there is
## no call that takes a name and reaches an object by it, which is what keeps
## "arbitrary reflection" out of the surface.
##
## What it must never expose, and does not:
##
## - the file system: this file opens no file and reads no resource, so no save
##   file is reachable through any verb here (the README names the classes that
##   would be a violation, and `crates/automata-app/tests/engine_flow.rs` checks this
##   file for them);
## - the operating system: no process, no environment, no clock the caller can set;
## - arbitrary reflection: every field a command may write is named in
##   `COMPONENTS`, and every command is a branch of `_dispatch` or `_command`.
##
## It is loaded as an autoload in the headless automation run
## (`godot --headless --path examples/engine-adapter`), bound to `127.0.0.1` only,
## and it accepts one client at a time. A desktop run never loads it.
##
## The deterministic state is integer: a position is whole units, an axis is
## thousandths of a unit, and the generator advances once per tick. That is what
## makes the adapter's snapshot replayable, and an engine that cannot hold its
## state that way owes its caller a tolerance instead.

const PORT := 9080
const SPEED := 8
const BOUND := 64
const HISTORY := 128

## Every component and field a `set_component` may name, and its type.
## The type words are `crates/automata-app/src/engine/mod.rs`'s `FieldType`, which is
## the one owner of this document's spelling. `Account` holds a credential, so it
## is listed here for `inspect` to redact and for `set_component` to refuse.
const COMPONENTS := {
	"Transform": {"x": "int", "y": "int"},
	"Health": {"alive": "bool", "hp": "int"},
	"Account": {"user": "text", "password": "text"},
}

## The input axes a `set_input` may name.
const AXES := ["move_x", "move_y"]

## The dialogue lines a `say` may trigger.
const LINES := ["bye", "hello"]

## The actions this project allows, a subset of the adapter's closed set.
const ACTIONS := ["say", "set_component", "set_input", "spawn"]

var _world: Dictionary = {}
var _history: Array = []
var _pending: Array = []
var _server: TCPServer = null
var _peer: StreamPeerTCP = null
var _buffer: String = ""


func _ready() -> void:
	_world = _initial_world()
	_server = TCPServer.new()
	if _server.listen(PORT, "127.0.0.1") != OK:
		push_error("engine_bridge: cannot listen on 127.0.0.1:%d" % PORT)


func _process(_delta: float) -> void:
	if _server == null:
		return
	if _peer == null or _peer.get_status() != StreamPeerTCP.STATUS_CONNECTED:
		if _server.is_connection_available():
			_peer = _server.take_connection()
		return
	var available: int = _peer.get_available_bytes()
	if available > 0:
		_buffer += _peer.get_utf8_string(available)
	while _buffer.contains("\n"):
		var split: int = _buffer.find("\n")
		var line: String = _buffer.substr(0, split)
		_buffer = _buffer.substr(split + 1)
		_peer.put_data((JSON.stringify(_answer(line)) + "\n").to_utf8_buffer())


## One request in, one answer out.
func _answer(line: String) -> Dictionary:
	var parsed: Variant = JSON.parse_string(line)
	if typeof(parsed) != TYPE_DICTIONARY:
		return {"ok": false, "reason": "a request is one JSON object"}
	return _dispatch(parsed)


func _dispatch(request: Dictionary) -> Dictionary:
	if not request.has("verb"):
		return {"ok": false, "reason": "a request names a verb"}
	var verb: String = request["verb"]
	match verb:
		"info":
			return {"ok": true, "value": _info()}
		"schema":
			return {"ok": true, "value": _schema()}
		"world":
			return {"ok": true, "value": _world}
		"ui":
			return {"ok": true, "value": _ui()}
		"command":
			return _command(request)
		"advance":
			return _advance(request)
		"trace":
			return {"ok": true, "value": _trace(request)}
		"screenshot":
			return {"ok": false, "reason": "a headless run has no framebuffer"}
		_:
			return {"ok": false, "reason": "`%s` is not a verb this bridge speaks" % verb}


func _info() -> Dictionary:
	return {
		"target": "yard",
		"engine": "godot",
		"version": Engine.get_version_info()["string"],
		"step_mode": "pause",
		"timestep_ms": 16,
	}


func _schema() -> Dictionary:
	return {
		"actions": ACTIONS,
		"components": COMPONENTS,
		"axes": AXES,
		"lines": LINES,
	}


## One command, from the adapter's closed set and no other.
func _command(request: Dictionary) -> Dictionary:
	if not request.has("command"):
		return {"ok": false, "reason": "a command request names a command"}
	var command: Dictionary = request["command"]
	if not command.has("action"):
		return {"ok": false, "reason": "a command names an action"}
	var action: String = command["action"]
	match action:
		"spawn":
			return _spawn(command)
		"set_component":
			return _set_component(command)
		"set_input":
			return _set_input(command)
		"say":
			return _say(command)
		_:
			return {"ok": false, "reason": "`%s` is not an action this project allows" % action}


func _spawn(command: Dictionary) -> Dictionary:
	var entity_id: String = command["name"]
	if not _entity(entity_id).is_empty():
		return {"ok": false, "reason": "an entity `%s` is already in the scene" % entity_id}
	var entity := {
		"id": entity_id,
		"tag": command["tag"],
		"name": entity_id,
		"active": true,
		"components": [
			{
				"name": "Transform",
				"fields": {
					"x": {"int": int(command["x"])},
					"y": {"int": int(command["y"])},
				},
			},
		],
	}
	_world["entities"].append(entity)
	_pending.append("spawn %s %s" % [command["tag"], entity_id])
	return {"ok": true}


func _set_component(command: Dictionary) -> Dictionary:
	var component: String = command["component"]
	var field: String = command["field"]
	if not COMPONENTS.has(component):
		return {"ok": false, "reason": "`%s` is not a component this project declares" % component}
	if not COMPONENTS[component].has(field):
		return {
			"ok": false,
			"reason": "`%s.%s` is not a field this project declares" % [component, field],
		}
	var entity := _entity(command["entity"])
	if entity.is_empty():
		return {"ok": false, "reason": "`%s` is not an entity in the scene" % command["entity"]}
	var held: Array = entity["components"]
	for index in range(held.size()):
		if held[index]["name"] != component:
			continue
		var fields: Dictionary = held[index]["fields"]
		if not fields.has(field):
			return {
				"ok": false,
				"reason": "`%s` carries no `%s` field" % [component, field],
			}
		fields[field] = _typed(component, field, command["value"])
		_pending.append("set_component %s %s.%s" % [command["entity"], component, field])
		return {"ok": true}
	return {"ok": false, "reason": "`%s` carries no `%s` component" % [command["entity"], component]}


func _set_input(command: Dictionary) -> Dictionary:
	var axis: String = command["axis"]
	if not AXES.has(axis):
		return {"ok": false, "reason": "`%s` is not an input axis this project declares" % axis}
	var value: int = int(command["value"])
	if value < -1000 or value > 1000:
		return {"ok": false, "reason": "`%s` runs from -1000 to 1000" % axis}
	_world["inputs"][axis] = value
	_pending.append("set_input %s" % axis)
	return {"ok": true}


func _say(command: Dictionary) -> Dictionary:
	var line: String = command["line"]
	if not LINES.has(line):
		return {"ok": false, "reason": "`%s` is not a dialogue line this project declares" % line}
	_world["dialogue"] = {"speaker": "Guard", "line": line}
	_pending.append("say %s" % line)
	return {"ok": true}


func _advance(request: Dictionary) -> Dictionary:
	var ticks: int = int(request["ticks"])
	for _tick in range(ticks):
		_step_once()
	return {"ok": true, "value": _world["tick"]}


func _trace(request: Dictionary) -> Array:
	var count: int = int(request["ticks"])
	var start: int = max(0, _history.size() - count)
	return _history.slice(start)


## One fixed timestep: the player moves by its axes, the guard wanders.
func _step_once() -> void:
	_world["tick"] = int(_world["tick"]) + 1
	var horizontal: int = int(_world["inputs"]["move_x"]) * SPEED / 1000
	var vertical: int = int(_world["inputs"]["move_y"]) * SPEED / 1000
	_move(_world["player"], horizontal, vertical)
	_world["rng"] = (int(_world["rng"]) * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
	var wander: int = int((int(_world["rng"]) >> 33) % 3) - 1
	_move("npc-1", wander, 0)
	_history.append({"tick": _world["tick"], "actions": _pending.duplicate()})
	_pending = []
	while _history.size() > HISTORY:
		_history.pop_front()


func _move(entity_id: String, horizontal: int, vertical: int) -> void:
	var entity := _entity(entity_id)
	if entity.is_empty():
		return
	var held: Array = entity["components"]
	for index in range(held.size()):
		if held[index]["name"] != "Transform":
			continue
		var fields: Dictionary = held[index]["fields"]
		fields["x"] = {"int": clampi(int(fields["x"]["int"]) + horizontal, -BOUND, BOUND)}
		fields["y"] = {"int": clampi(int(fields["y"]["int"]) + vertical, -BOUND, BOUND)}


## One entity by id, or an empty dictionary.
func _entity(entity_id: String) -> Dictionary:
	for entity in _world["entities"]:
		if entity["id"] == entity_id:
			return entity
	return {}


## A value in the shape the adapter reads it: a tagged union, not a bare value.
## The type is the one `COMPONENTS` declares for the field, so a command cannot
## change a field's type by sending a different JSON value.
func _typed(component: String, field: String, value: Variant) -> Dictionary:
	match COMPONENTS[component][field]:
		"int":
			return {"int": int(value)}
		"bool":
			return {"bool": bool(value)}
		_:
			return {"text": str(value)}


## The HUD and the login menu, as the protocol's node shape.
func _ui() -> Dictionary:
	return {
		"node": "ui",
		"role": "control",
		"name": "HUD",
		"states": [],
		"actions": [],
		"redacted": false,
		"children": [
			{
				"node": "ui/ticks",
				"role": "label",
				"name": "Ticks: %d" % _world["tick"],
				"states": [],
				"actions": [],
				"redacted": false,
				"children": [],
			},
			{
				"node": "ui/login",
				"role": "password text",
				"name": _credential(),
				"states": [],
				"actions": [],
				"redacted": false,
				"children": [],
			},
		],
	}


## The login menu's credential. The adapter redacts this node by role before any
## frame carries it; the plugin reports what the widget holds, which is what a
## `Control` tree does.
func _credential() -> String:
	var entity := _entity("login")
	if entity.is_empty():
		return ""
	for component in entity["components"]:
		if component["name"] != "Account":
			continue
		if component["fields"].has("password"):
			return str(component["fields"]["password"]["text"])
	return ""


func _initial_world() -> Dictionary:
	return {
		"level": "yard",
		"tick": 0,
		"timestep_ms": 16,
		"seed": 6840143425043995324,
		"rng": 6840143425043995324,
		"player": "player",
		"inputs": {"move_x": 0, "move_y": 0},
		"entities": [
			{
				"id": "crate-1",
				"tag": "prop",
				"name": "Crate",
				"active": true,
				"components": [
					{"name": "Transform", "fields": {"x": {"int": 4}, "y": {"int": -2}}},
				],
			},
			{
				"id": "login",
				"tag": "npc",
				"name": "Login",
				"active": true,
				"components": [
					{
						"name": "Account",
						"fields": {"user": {"text": "ada"}, "password": {"text": "hunter2"}},
					},
				],
			},
			{
				"id": "npc-1",
				"tag": "npc",
				"name": "Guard",
				"active": true,
				"components": [
					{"name": "Health", "fields": {"alive": {"bool": true}, "hp": {"int": 6}}},
					{"name": "Transform", "fields": {"x": {"int": 12}, "y": {"int": 0}}},
				],
			},
			{
				"id": "player",
				"tag": "player",
				"name": "Player",
				"active": true,
				"components": [
					{"name": "Health", "fields": {"alive": {"bool": true}, "hp": {"int": 10}}},
					{"name": "Transform", "fields": {"x": {"int": 0}, "y": {"int": 0}}},
				],
			},
		],
		"dialogue": null,
	}
