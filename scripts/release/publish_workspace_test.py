#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Self-tests for the paced crates.io publisher using a fake cargo stub."""

from __future__ import annotations

import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
SCRIPT = HERE / "publish-workspace.sh"
sys.path.insert(0, str(HERE))
import publish_workspace as publisher  # noqa: E402

STUB = """#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
import json
import os
import pathlib
import sys

log = pathlib.Path(os.environ["FAKE_CARGO_LOG"])
args = sys.argv[1:]
with log.open("a", encoding="utf-8") as handle:
    handle.write(json.dumps({"cwd": os.getcwd(), "args": args}) + "\\n")

if args and args[0] == "metadata":
    metadata_dir = pathlib.Path(os.environ["FAKE_CARGO_METADATA"])
    name = pathlib.Path.cwd().name
    print((metadata_dir / (name + ".json")).read_text(encoding="utf-8"))
    sys.exit(0)

if args and args[0] == "publish":
    crate = args[args.index("-p") + 1]
    state_path = pathlib.Path(os.environ["FAKE_CARGO_STATE"])
    state = json.loads(state_path.read_text(encoding="utf-8")) if state_path.exists() else {}
    attempt = state.get(crate, 0)
    state[crate] = attempt + 1
    state_path.write_text(json.dumps(state), encoding="utf-8")
    behavior_path = pathlib.Path(os.environ["FAKE_CARGO_BEHAVIOR"])
    behavior = json.loads(behavior_path.read_text(encoding="utf-8"))
    responses = behavior.get(crate)
    if not responses:
        sys.exit(0)
    index = min(attempt, len(responses) - 1)
    response = responses[index]
    if response.get("stdout"):
        sys.stdout.write(response["stdout"])
    if response.get("stderr"):
        sys.stderr.write(response["stderr"])
    sys.exit(int(response.get("exit", 0)))

sys.stderr.write("fake cargo: unsupported args " + " ".join(args) + "\\n")
sys.exit(2)
"""

PACKAGES = {
    "base": [("replen-base", [])],
    "daemon": [("replen-daemon", [("replen-base", None)])],
}
EXPECTED_ORDER = ["replen-base", "replen-daemon"]
WORKSPACE_GROUPS = {
    "replen-base": "base",
    "replen-daemon": "daemon",
}


class PublishWorkspaceTest(unittest.TestCase):
    def setUp(self) -> None:
        base = pathlib.Path("/tmp/opencode")
        base.mkdir(parents=True, exist_ok=True)
        self.temp = pathlib.Path(
            tempfile.mkdtemp(prefix="replen-publish-test-", dir=base)
        )
        self.addCleanup(lambda: shutil.rmtree(self.temp, ignore_errors=True))
        self.bin = self.temp / "bin"
        self.bin.mkdir()
        self.stub = self.bin / "cargo"
        self.stub.write_text(STUB, encoding="utf-8")
        self.stub.chmod(0o755)
        self.metadata_dir = self.temp / "metadata"
        self.metadata_dir.mkdir()
        self.log = self.temp / "cargo.log"
        self.state = self.temp / "cargo-state.json"
        self.behavior = self.temp / "cargo-behavior.json"
        self.behavior.write_text("{}", encoding="utf-8")
        self.checkpoint = self.temp / "checkpoints" / "publish.json"
        self.workspaces: dict[str, pathlib.Path] = {}
        for group, packages in PACKAGES.items():
            workspace = self.temp / group
            workspace.mkdir()
            (workspace / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
            self.workspaces[group] = workspace
            entries = []
            for name, dependencies in packages:
                entries.append(
                    {
                        "name": name,
                        "version": "0.1.0",
                        "manifest_path": str(
                            workspace / "crates" / name / "Cargo.toml"
                        ),
                        "dependencies": [
                            {
                                "name": dependency,
                                "kind": kind,
                                "req": "*" if kind == "dev" else "^0.1.0",
                                "path": str(self.temp / dependency),
                            }
                            for dependency, kind in dependencies
                        ],
                    }
                )
            (self.metadata_dir / f"{group}.json").write_text(
                json.dumps({"packages": entries}), encoding="utf-8"
            )

    def set_behavior(self, behavior: dict[str, list[dict[str, object]]]) -> None:
        self.behavior.write_text(json.dumps(behavior), encoding="utf-8")

    def reset_log(self) -> None:
        if self.log.exists():
            self.log.unlink()

    def invocations(self) -> list[dict[str, object]]:
        if not self.log.exists():
            return []
        return [
            json.loads(line)
            for line in self.log.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]

    def publishes(self) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.invocations()
            if entry["args"] and entry["args"][0] == "publish"
        ]

    def published_crates(self) -> list[str]:
        crates: list[str] = []
        for entry in self.publishes():
            args = entry["args"]
            crates.append(args[args.index("-p") + 1])
        return crates

    def run_script(
        self,
        *args: str,
        token: bool = True,
        checkpoint: pathlib.Path | None = None,
    ) -> subprocess.CompletedProcess[str]:
        environment = dict(os.environ)
        environment["PATH"] = f"{self.bin}:{environment.get('PATH', '')}"
        environment["FAKE_CARGO_LOG"] = str(self.log)
        environment["FAKE_CARGO_METADATA"] = str(self.metadata_dir)
        environment["FAKE_CARGO_STATE"] = str(self.state)
        environment["FAKE_CARGO_BEHAVIOR"] = str(self.behavior)
        if token:
            environment["CARGO_REGISTRY_TOKEN"] = "stub-token"
        else:
            environment.pop("CARGO_REGISTRY_TOKEN", None)
        command = ["bash", str(SCRIPT)]
        for workspace in self.workspaces.values():
            command.extend(["--workspace", str(workspace)])
        command.extend(
            ["--checkpoint", str(self.checkpoint if checkpoint is None else checkpoint)]
        )
        command.extend(args)
        return subprocess.run(
            command,
            cwd=self.temp,
            env=environment,
            capture_output=True,
            text=True,
            check=False,
        )

    def test_topological_order_and_base_first(self) -> None:
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.published_crates(), EXPECTED_ORDER)
        for entry in self.publishes():
            args = entry["args"]
            crate = args[args.index("-p") + 1]
            self.assertEqual(args, ["publish", "-p", crate, "--locked"])
            self.assertTrue(entry["cwd"].endswith(WORKSPACE_GROUPS[crate]))
        data = json.loads(self.checkpoint.read_text(encoding="utf-8"))
        self.assertEqual(data["schema"], publisher.SCHEMA)
        self.assertEqual(sorted(data["crates"]), sorted(EXPECTED_ORDER))
        self.assertTrue(
            all(record["status"] == "published" for record in data["crates"].values())
        )

    def test_versioned_dev_dependency_orders_before_dependent(self) -> None:
        metadata_path = self.metadata_dir / "base.json"
        data = json.loads(metadata_path.read_text(encoding="utf-8"))
        data["packages"].append(
            {
                "name": "replen-zzz-testkit",
                "version": "0.1.0",
                "manifest_path": str(
                    self.temp / "base" / "crates" / "replen-zzz-testkit" / "Cargo.toml"
                ),
                "dependencies": [],
            }
        )
        beta = next(
            package for package in data["packages"] if package["name"] == "replen-base"
        )
        beta["dependencies"].append(
            {
                "name": "replen-zzz-testkit",
                "kind": "dev",
                "req": "^0.1.0",
                "path": str(self.temp / "replen-zzz-testkit"),
            }
        )
        metadata_path.write_text(json.dumps(data), encoding="utf-8")

        result = self.run_script("--dry-run", token=False)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertLess(
            result.stdout.index("replen-zzz-testkit"),
            result.stdout.index("replen-base"),
        )

    def test_unresolved_internal_path_dependency_is_rejected(self) -> None:
        metadata_path = self.metadata_dir / "base.json"
        data = json.loads(metadata_path.read_text(encoding="utf-8"))
        alpha = next(
            package for package in data["packages"] if package["name"] == "replen-base"
        )
        alpha["dependencies"].append(
            {
                "name": "replen-missing",
                "kind": None,
                "req": "^0.1.0",
                "path": str(self.temp / "replen-missing"),
            }
        )
        metadata_path.write_text(json.dumps(data), encoding="utf-8")

        result = self.run_script("--dry-run", token=False)

        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("unresolved internal path dependency", result.stderr)
        self.assertIn("replen-missing", result.stderr)

    def test_path_only_cycle_between_publishable_crates_is_ignored(self) -> None:
        metadata_path = self.metadata_dir / "base.json"
        data = json.loads(metadata_path.read_text(encoding="utf-8"))
        for name, dependency in (
            ("replen-cycle-a", "replen-cycle-b"),
            ("replen-cycle-b", "replen-cycle-a"),
        ):
            data["packages"].append(
                {
                    "name": name,
                    "version": "0.1.0",
                    "manifest_path": str(
                        self.temp / "base" / "crates" / name / "Cargo.toml"
                    ),
                    "dependencies": [
                        {
                            "name": dependency,
                            "kind": "dev",
                            "req": "*",
                            "path": str(self.temp / dependency),
                        }
                    ],
                }
            )
        metadata_path.write_text(json.dumps(data), encoding="utf-8")

        result = self.run_script("--dry-run", token=False)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("replen-cycle-a", result.stdout)
        self.assertIn("replen-cycle-b", result.stdout)

    def test_dry_run_prints_plan_without_token_or_checkpoint(self) -> None:
        result = self.run_script("--dry-run", token=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.publishes(), [])
        self.assertFalse(self.checkpoint.exists())
        self.assertIn("2 crate(s)", result.stdout)
        positions = [result.stdout.index(crate) for crate in EXPECTED_ORDER]
        self.assertEqual(positions, sorted(positions))

    def test_canary_selects_only_replen_base(self) -> None:
        dry = self.run_script("--canary", "--dry-run", token=False)
        self.assertEqual(dry.returncode, 0, dry.stderr)
        self.assertIn("1 crate(s)", dry.stdout)
        self.assertIn("replen-base", dry.stdout)
        self.assertNotIn("replen-daemon", dry.stdout)
        result = self.run_script("--canary")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.published_crates(), ["replen-base"])
        data = json.loads(self.checkpoint.read_text(encoding="utf-8"))
        self.assertEqual(sorted(data["crates"]), ["replen-base"])

    def test_checkpoint_resume_skips_completed_crates(self) -> None:
        self.checkpoint.parent.mkdir(parents=True, exist_ok=True)
        self.checkpoint.write_text(
            json.dumps(
                {
                    "schema": publisher.SCHEMA,
                    "crates": {
                        "replen-base": {"status": "published", "version": "0.1.0"},
                        "replen-daemon": {
                            "status": "already-exists",
                            "version": "0.1.0",
                        },
                    },
                }
            ),
            encoding="utf-8",
        )
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.published_crates(), [])
        data = json.loads(self.checkpoint.read_text(encoding="utf-8"))
        self.assertEqual(sorted(data["crates"]), sorted(EXPECTED_ORDER))
        self.assertEqual(data["crates"]["replen-daemon"]["status"], "already-exists")
        leftovers = list(self.checkpoint.parent.glob("*.tmp"))
        self.assertEqual(leftovers, [])
        self.reset_log()
        again = self.run_script()
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertEqual(self.publishes(), [])
        self.assertIn("skip replen-base", again.stdout)

    def test_from_starts_at_requested_crate(self) -> None:
        result = self.run_script("--from", "replen-daemon")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.published_crates(), ["replen-daemon"])
        self.reset_log()
        unknown = self.run_script("--from", "replen-missing")
        self.assertEqual(unknown.returncode, 2)
        self.assertEqual(self.publishes(), [])
        self.assertIn("replen-missing", unknown.stderr)

    def test_rate_limit_parsers(self) -> None:
        self.assertTrue(
            publisher.is_rate_limited(
                "error: the remote server responded with an error "
                "(status 429 Too Many Requests)"
            )
        )
        self.assertTrue(publisher.is_rate_limited("HTTP 429 Too Many Requests"))
        self.assertFalse(publisher.is_rate_limited("error: server returned 500"))
        self.assertEqual(publisher.parse_retry_after("Retry-After: 600"), 600.0)
        self.assertEqual(publisher.parse_retry_after('{"retry_after": 42}'), 42.0)
        self.assertIsNone(publisher.parse_retry_after("no header here"))
        self.assertEqual(
            publisher.retry_delay("Retry-After: 600", 3, 60.0),
            600.0,
        )
        self.assertEqual(publisher.retry_delay("no header here", 2, 60.0), 240.0)
        self.assertTrue(
            publisher.is_already_exists(
                "error: crate `replen-base@0.1.0` already exists on crates.io index"
            )
        )
        self.assertFalse(
            publisher.is_already_exists("error: failed to verify package tarball")
        )

    def test_429_retries_then_succeeds(self) -> None:
        self.set_behavior(
            {
                "replen-base": [
                    {
                        "exit": 101,
                        "stderr": "error: failed to publish to registry at https://crates.io\n"
                        "  the remote server responded with an error "
                        "(status 429 Too Many Requests)\nRetry-After: 0\n",
                    },
                    {"exit": 0},
                ]
            }
        )
        result = self.run_script("--canary", "--backoff-seconds", "0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.published_crates(), ["replen-base", "replen-base"])
        self.assertIn("HTTP 429", result.stdout)
        self.assertIn("waiting 0s", result.stdout)
        data = json.loads(self.checkpoint.read_text(encoding="utf-8"))
        self.assertEqual(data["crates"]["replen-base"]["status"], "published")

    def test_429_retries_are_bounded(self) -> None:
        self.set_behavior(
            {
                "replen-base": [
                    {
                        "exit": 101,
                        "stderr": "HTTP 429 Too Many Requests\nRetry-After: 0\n",
                    }
                ]
            }
        )
        result = self.run_script(
            "--canary", "--max-attempts", "2", "--backoff-seconds", "0"
        )
        self.assertEqual(result.returncode, 1)
        self.assertEqual(self.published_crates(), ["replen-base", "replen-base"])
        self.assertIn("rate limited (HTTP 429) after 2 attempt(s)", result.stderr)
        self.assertFalse(self.checkpoint.exists())

    def test_non_429_failure_stops_and_preserves_checkpoint(self) -> None:
        self.set_behavior(
            {
                "replen-daemon": [
                    {"exit": 101, "stderr": "error: failed to verify package tarball\n"}
                ]
            }
        )
        result = self.run_script()
        self.assertEqual(result.returncode, 1)
        self.assertEqual(
            self.published_crates(),
            ["replen-base", "replen-daemon"],
        )
        self.assertIn("replen-daemon", result.stderr)
        self.assertIn("cargo publish failed", result.stderr)
        data = json.loads(self.checkpoint.read_text(encoding="utf-8"))
        self.assertEqual(sorted(data["crates"]), ["replen-base"])

    def test_already_exists_is_idempotent(self) -> None:
        self.set_behavior(
            {
                "replen-base": [
                    {
                        "exit": 101,
                        "stderr": "error: crate `replen-base@0.1.0` already exists "
                        "on crates.io index\n",
                    }
                ]
            }
        )
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.published_crates(), EXPECTED_ORDER)
        data = json.loads(self.checkpoint.read_text(encoding="utf-8"))
        self.assertEqual(data["crates"]["replen-base"]["status"], "already-exists")
        self.assertEqual(data["crates"]["replen-daemon"]["status"], "published")
        self.assertIn("already exists on crates.io", result.stdout)

    def test_missing_token_exits_2(self) -> None:
        result = self.run_script(token=False)
        self.assertEqual(result.returncode, 2)
        self.assertEqual(self.publishes(), [])
        self.assertIn("CARGO_REGISTRY_TOKEN", result.stderr)

    def test_help_documents_flags(self) -> None:
        result = self.run_script("--help", token=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        for flag in (
            "--canary",
            "--dry-run",
            "--from",
            "--checkpoint",
            "--workspace",
            "--max-attempts",
            "--backoff-seconds",
            "CARGO_REGISTRY_TOKEN",
        ):
            self.assertIn(flag, result.stdout)


if __name__ == "__main__":
    unittest.main()
