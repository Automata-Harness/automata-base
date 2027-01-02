"""Verify the typed Python module manifest and Rust extension boundary."""

import importlib
import inspect
import sys
import tomllib
from pathlib import Path

root = Path(__file__).resolve().parents[2]
base = root / "components" / "base"
manifest_path = (
    base if base.is_dir() else root
) / "fixtures/modules/rust-echo/module.toml"
manifest = tomllib.loads(manifest_path.read_text())
module = manifest["module"]
assert module["name"] == "rust-echo"
assert module["description"].endswith(".")
assert len(module["description"]) <= 200
assert module["instructions"]
assert isinstance(module["persistent"], bool)
python = manifest["python"]
assert python["module"] == "rust_echo"
assert "entry" in manifest["tools"]["echo"]
assert manifest["permissions"]["network"] is False
assert manifest["permissions"]["subprocess"] is False

sys.path.insert(0, str(manifest_path.parent))
rust_echo = importlib.import_module("rust_echo")
assert rust_echo.echo("replen") == "echo:replen"
assert rust_echo.add(20, 22) == 42
sig = inspect.signature(rust_echo.echo)
assert list(sig.parameters) == ["text"]
assert sig.parameters["text"].annotation in (str, "str")
assert sig.return_annotation in (str, "str")
assert hasattr(importlib.import_module("replen_native"), "echo")
print("python-repl-module: Rust extension behind typed Python API verified")
