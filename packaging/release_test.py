#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Positive and negative tests for release artifacts, signatures and updater."""

from __future__ import annotations

import io
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest
import urllib.parse
from unittest import mock

PACKAGING = pathlib.Path(__file__).resolve().parent
REPO = PACKAGING.parent
sys.path.insert(0, str(PACKAGING))
import release_common as common  # noqa: E402
import updater as updater_module  # noqa: E402


def run(
    args: list[str],
    *,
    env: dict[str, str] | None = None,
    cwd: pathlib.Path | None = None,
) -> subprocess.CompletedProcess[str]:
    merged = dict(os.environ)
    if env:
        merged.update(env)
    return subprocess.run(
        args,
        cwd=cwd or REPO,
        env=merged,
        capture_output=True,
        text=True,
        check=False,
    )


def generate_key(root: pathlib.Path) -> tuple[pathlib.Path, pathlib.Path]:
    root.mkdir(parents=True, exist_ok=True)
    private = root / "signing-key.pem"
    public = root / "signing-pub.pem"
    result = run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(private)])
    if result.returncode != 0:
        raise RuntimeError(result.stderr)
    result = run(
        ["openssl", "pkey", "-in", str(private), "-pubout", "-out", str(public)]
    )
    if result.returncode != 0:
        raise RuntimeError(result.stderr)
    return private, public


def make_prefix(root: pathlib.Path, version: str) -> pathlib.Path:
    root.mkdir(parents=True)
    (root / "bin").mkdir()
    (root / "lib" / "replen" / "licenses").mkdir(parents=True)
    replen = root / "bin" / "replen"
    replen.write_text(f"#!/usr/bin/env sh\necho 'replen {version}'\n", encoding="utf-8")
    replen.chmod(0o755)
    shutil.copy2(PACKAGING / "updater.py", root / "lib" / "replen" / "updater.py")
    shutil.copy2(
        PACKAGING / "release_common.py", root / "lib" / "replen" / "release_common.py"
    )
    (root / "lib" / "replen" / "licenses" / "LICENSE-MIT").write_text(
        "MIT test fixture\n", encoding="utf-8"
    )
    (root / "lib" / "replen" / "license.txt").write_text(
        "MIT OR Apache-2.0 fixture\n", encoding="utf-8"
    )
    (root / "lib" / "replen" / "release-version").write_text(
        f"{version}\n", encoding="utf-8"
    )
    wrapper = root / "bin" / "replen-update"
    wrapper.write_text(
        "#!/usr/bin/env sh\n"
        'here=$(CDPATH=\'\' cd -- "$(dirname -- "$0")" && pwd)\n'
        'PYTHONDONTWRITEBYTECODE=1 exec python3 "$here/../lib/replen/updater.py" "$@"\n',
        encoding="utf-8",
    )
    wrapper.chmod(0o755)
    common.write_manifest(root)
    common.verify_layout(root, require_release_version=version)
    return root


class ReleaseTest(unittest.TestCase):
    def setUp(self) -> None:
        base = pathlib.Path("/tmp/opencode")
        base.mkdir(parents=True, exist_ok=True)
        self.temp = pathlib.Path(
            tempfile.mkdtemp(prefix="replen-release-test-", dir=base)
        )
        self.addCleanup(lambda: shutil.rmtree(self.temp, ignore_errors=True))

    def build_release(
        self,
        tag: str,
        version: str,
        prefix: pathlib.Path,
        out_dir: pathlib.Path,
        private: pathlib.Path | None = None,
        *,
        ephemeral: bool = False,
        extra: list[str] | None = None,
    ) -> subprocess.CompletedProcess[str]:
        args = [
            sys.executable,
            str(PACKAGING / "release.py"),
            "build",
            "--tag",
            tag,
            "--target",
            "linux-x86_64",
            "--from-prefix",
            str(prefix),
            "--out-dir",
            str(out_dir),
            "--no-deb",
            "--epoch",
            "1700000000",
            "--dry-run",
        ]
        if ephemeral:
            args.append("--ephemeral-key")
        elif private is not None:
            args.extend(["--signing-key", str(private)])
        if extra:
            args.extend(extra)
        return run(args)

    def verify(
        self, release_dir: pathlib.Path, public: pathlib.Path
    ) -> subprocess.CompletedProcess[str]:
        return run(
            [
                sys.executable,
                str(PACKAGING / "verify_release.py"),
                "--release-dir",
                str(release_dir),
                "--public-key",
                str(public),
                "--allow-dry-run",
                "--require-target",
                "linux-x86_64",
            ]
        )

    def test_verify_positive_tampered_negative_and_reproducible(self) -> None:
        work = self.temp / "work"
        private, public = generate_key(work)
        prefix = make_prefix(work / "prefix", "0.1.0")
        rel_a = work / "rel-a"
        rel_b = work / "rel-b"
        built = self.build_release("v0.1.0", "0.1.0", prefix, rel_a, private)
        self.assertEqual(built.returncode, 0, built.stderr)
        built_b = self.build_release("v0.1.0", "0.1.0", prefix, rel_b, private)
        self.assertEqual(built_b.returncode, 0, built_b.stderr)
        verified = self.verify(rel_a, public)
        self.assertEqual(verified.returncode, 0, verified.stderr)
        self.assertIn(
            "signature, checksums, SBOM and provenance verified", verified.stdout
        )
        # Dry-run markers are refused by default for published-channel checks.
        refused_dry = run(
            [
                sys.executable,
                str(PACKAGING / "verify_release.py"),
                "--release-dir",
                str(rel_a),
                "--public-key",
                str(public),
            ]
        )
        self.assertEqual(refused_dry.returncode, 1)
        self.assertIn("dry_run", refused_dry.stderr)
        # Reproducible artifacts and metadata for the same input and epoch.
        for name in [
            "release.json",
            "SHA256SUMS",
            "SHA256SUMS.sig",
            "replen-v0.1.0-linux-x86_64.tar.gz",
            "replen-v0.1.0-linux-x86_64.cdx.json",
            "replen-v0.1.0-linux-x86_64.provenance.json",
        ]:
            self.assertEqual(
                (rel_a / name).read_bytes(),
                (rel_b / name).read_bytes(),
                f"non-reproducible release file: {name}",
            )
        release = json.loads((rel_a / "release.json").read_text(encoding="utf-8"))
        entry = release["artifacts"]["linux-x86_64"]
        sbom = json.loads((rel_a / entry["sbom"]).read_text(encoding="utf-8"))
        self.assertEqual(sbom["bomFormat"], "CycloneDX")
        names = {component["name"] for component in sbom["components"]}
        self.assertIn("bin/replen", names)
        self.assertIn("lib/replen/release-version", names)
        provenance = json.loads(
            (rel_a / entry["provenance"]).read_text(encoding="utf-8")
        )
        self.assertEqual(provenance["predicateType"], "https://slsa.dev/provenance/v1")
        self.assertEqual(provenance["subject"][0]["name"], entry["file"])
        self.assertEqual(provenance["subject"][0]["digest"]["sha256"], entry["sha256"])
        # Tampered artifact, SBOM, provenance, release index, signature and extras.
        tamper_cases = [
            (
                "artifact",
                entry["file"],
                lambda path: path.write_bytes(path.read_bytes() + b"x"),
            ),
            (
                "sbom",
                entry["sbom"],
                lambda path: path.write_text("{}", encoding="utf-8"),
            ),
            (
                "provenance",
                entry["provenance"],
                lambda path: path.write_text("{}", encoding="utf-8"),
            ),
            (
                "release.json",
                "release.json",
                lambda path: path.write_text("{}", encoding="utf-8"),
            ),
            (
                "signature",
                "SHA256SUMS.sig",
                lambda path: path.write_bytes(
                    path.read_bytes()[:-1] + bytes([path.read_bytes()[-1] ^ 1])
                ),
            ),
        ]
        for label, name, mutate in tamper_cases:
            tampered = self.temp / f"tampered-{label}"
            shutil.copytree(rel_a, tampered)
            mutate(tampered / name)
            result = self.verify(tampered, public)
            self.assertEqual(
                result.returncode, 1, f"{label} was accepted: {result.stdout}"
            )
            self.assertTrue(result.stderr.strip(), label)
        extra = self.temp / "tampered-extra"
        shutil.copytree(rel_a, extra)
        (extra / "unsigned-extra.txt").write_text("extra\n", encoding="utf-8")
        self.assertEqual(self.verify(extra, public).returncode, 1)
        # Wrong key fails verification.
        _other_private, other_public = generate_key(self.temp / "other-key")
        wrong = self.verify(rel_a, other_public)
        self.assertEqual(wrong.returncode, 1)
        self.assertIn("signature", wrong.stderr)

    def test_artifact_install_update_rollback_uninstall(self) -> None:
        work = self.temp / "work"
        work.mkdir()
        scratch = self.temp / "scratch"
        scratch.mkdir()
        private, public = generate_key(self.temp)
        prefix_v1 = make_prefix(self.temp / "build" / "v1", "0.1.0")
        prefix_v2 = make_prefix(self.temp / "build" / "v2", "0.2.0")
        rel1 = self.temp / "rel1"
        rel2 = self.temp / "rel2"
        for tag, version, prefix, out in [
            ("v0.1.0", "0.1.0", prefix_v1, rel1),
            ("v0.2.0", "0.2.0", prefix_v2, rel2),
        ]:
            built = self.build_release(tag, version, prefix, out, private)
            self.assertEqual(built.returncode, 0, built.stderr)
        prefix = work / "prefix"
        env = {"REPLEN_UPDATE_SCRATCH": str(scratch)}
        installed = run(
            [
                "bash",
                str(PACKAGING / "install-release.sh"),
                "--release-dir",
                str(rel1),
                "--public-key",
                str(public),
                "--prefix",
                str(prefix),
                "--target",
                "linux-x86_64",
            ],
            env=env,
        )
        self.assertEqual(installed.returncode, 0, installed.stderr)
        self.assertEqual(
            run([str(prefix / "bin" / "replen")]).stdout.strip(), "replen 0.1.0"
        )
        self.assertEqual(
            (prefix / "lib" / "replen" / "release-version").read_text().strip(),
            "0.1.0",
        )
        self.assertEqual(
            run(
                ["bash", str(REPO / "install.sh"), "--verify", "--prefix", str(prefix)]
            ).returncode,
            0,
        )
        wrapper = prefix / "bin" / "replen-update"
        check = run(
            [
                str(wrapper),
                "check",
                "--release-dir",
                str(rel2),
                "--public-key",
                str(public),
                "--target",
                "linux-x86_64",
                "--json",
            ],
            env=env,
        )
        self.assertEqual(check.returncode, 0, check.stderr)
        report = json.loads(check.stdout)
        self.assertEqual(report["current"], "0.1.0")
        self.assertEqual(report["latest"], "0.2.0")
        self.assertTrue(report["update_available"])
        # http channels are refused.
        http = run(
            [
                str(wrapper),
                "check",
                "--base-url",
                "http://example.invalid/release",
                "--public-key",
                str(public),
            ],
            env=env,
        )
        self.assertEqual(http.returncode, 2)
        # A tampered update artifact is refused and leaves the prefix untouched.
        tampered = self.temp / "rel2-tampered"
        shutil.copytree(rel2, tampered)
        artifact = (
            tampered
            / json.loads((rel2 / "release.json").read_text())["artifacts"][
                "linux-x86_64"
            ]["file"]
        )
        artifact.write_bytes(artifact.read_bytes() + b"tamper")
        bad_update = run(
            [
                str(wrapper),
                "update",
                "--release-dir",
                str(tampered),
                "--public-key",
                str(public),
                "--target",
                "linux-x86_64",
            ],
            env=env,
        )
        self.assertEqual(bad_update.returncode, 1)
        self.assertEqual(
            (prefix / "lib" / "replen" / "release-version").read_text().strip(),
            "0.1.0",
        )
        self.assertEqual(
            run(
                ["bash", str(REPO / "install.sh"), "--verify", "--prefix", str(prefix)]
            ).returncode,
            0,
        )
        # Valid update, verify, rollback, verify.
        updated = run(
            [
                str(wrapper),
                "update",
                "--release-dir",
                str(rel2),
                "--public-key",
                str(public),
                "--target",
                "linux-x86_64",
            ],
            env=env,
        )
        self.assertEqual(updated.returncode, 0, updated.stderr)
        self.assertEqual(
            (prefix / "lib" / "replen" / "release-version").read_text().strip(),
            "0.2.0",
        )
        self.assertEqual(
            run([str(prefix / "bin" / "replen")]).stdout.strip(), "replen 0.2.0"
        )
        self.assertEqual(
            run(
                ["bash", str(REPO / "install.sh"), "--verify", "--prefix", str(prefix)]
            ).returncode,
            0,
        )
        rolled = run([str(wrapper), "rollback"], env=env)
        self.assertEqual(rolled.returncode, 0, rolled.stderr)
        self.assertEqual(
            (prefix / "lib" / "replen" / "release-version").read_text().strip(),
            "0.1.0",
        )
        self.assertEqual(
            run([str(prefix / "bin" / "replen")]).stdout.strip(), "replen 0.1.0"
        )
        self.assertEqual(
            run(
                ["bash", str(REPO / "install.sh"), "--verify", "--prefix", str(prefix)]
            ).returncode,
            0,
        )
        # Reinstall v2 then uninstall: no files remain under the temp prefix and
        # no staging/cache files remain beside it.
        self.assertEqual(
            run(
                [
                    str(wrapper),
                    "update",
                    "--release-dir",
                    str(rel2),
                    "--public-key",
                    str(public),
                    "--target",
                    "linux-x86_64",
                ],
                env=env,
            ).returncode,
            0,
        )
        uninstalled = run(
            ["bash", str(REPO / "install.sh"), "--uninstall", "--prefix", str(prefix)]
        )
        self.assertEqual(uninstalled.returncode, 0, uninstalled.stderr)
        self.assertEqual([path for path in prefix.rglob("*") if path.is_file()], [])
        self.assertEqual(list(work.iterdir()), [prefix])
        self.assertEqual(list(scratch.iterdir()), [])

    def test_existing_unrelated_prefix_files_survive_update(self) -> None:
        work = self.temp / "work"
        work.mkdir()
        private, public = generate_key(self.temp)
        prefix_v1 = make_prefix(self.temp / "build" / "v1", "0.1.0")
        prefix_v2 = make_prefix(self.temp / "build" / "v2", "0.2.0")
        rel1 = self.temp / "rel1"
        rel2 = self.temp / "rel2"
        self.assertEqual(
            self.build_release("v0.1.0", "0.1.0", prefix_v1, rel1, private).returncode,
            0,
        )
        self.assertEqual(
            self.build_release("v0.2.0", "0.2.0", prefix_v2, rel2, private).returncode,
            0,
        )
        prefix = work / "prefix"
        self.assertEqual(
            run(
                [
                    "bash",
                    str(PACKAGING / "install-release.sh"),
                    "--release-dir",
                    str(rel1),
                    "--public-key",
                    str(public),
                    "--prefix",
                    str(prefix),
                    "--target",
                    "linux-x86_64",
                ]
            ).returncode,
            0,
        )
        unrelated = prefix / "bin" / "other-tool"
        unrelated.write_text("keep me\n", encoding="utf-8")
        unrelated.chmod(0o755)
        updated = run(
            [
                str(prefix / "bin" / "replen-update"),
                "update",
                "--release-dir",
                str(rel2),
                "--public-key",
                str(public),
                "--target",
                "linux-x86_64",
            ]
        )
        self.assertEqual(updated.returncode, 0, updated.stderr)
        self.assertEqual(unrelated.read_text(encoding="utf-8"), "keep me\n")
        self.assertEqual(
            run([str(prefix / "bin" / "replen")]).stdout.strip(), "replen 0.2.0"
        )

    def test_remote_download_verifies_and_removes_scratch(self) -> None:
        private, public = generate_key(self.temp)
        prefix_v1 = make_prefix(self.temp / "build" / "v1", "0.1.0")
        rel = self.temp / "rel"
        self.assertEqual(
            self.build_release("v0.1.0", "0.1.0", prefix_v1, rel, private).returncode, 0
        )
        scratch = self.temp / "scratch"
        scratch.mkdir()
        # Plain http is refused before any request.
        result = run(
            [
                sys.executable,
                str(PACKAGING / "updater.py"),
                "check",
                "--base-url",
                "http://127.0.0.1:9/release",
                "--public-key",
                str(public),
                "--json",
            ],
            env={"REPLEN_UPDATE_SCRATCH": str(scratch)},
        )
        self.assertEqual(result.returncode, 2)
        self.assertEqual(list(scratch.iterdir()), [])

        # HTTPS staging path is exercised with a fake URL opener over the local
        # signed release. The fresh scratch directory is removed afterwards.
        class FakeResponse:
            def __init__(self, data: bytes) -> None:
                self.stream = io.BytesIO(data)

            def __enter__(self) -> "FakeResponse":
                return self

            def __exit__(self, *_exc: object) -> None:
                return None

            def read(self, size: int = -1) -> bytes:
                return self.stream.read(size)

        def fake_urlopen(request: object, timeout: int = 0) -> FakeResponse:
            url = getattr(request, "full_url", str(request))
            name = urllib.parse.urlparse(url).path.rsplit("/", 1)[-1]
            return FakeResponse((rel / name).read_bytes())

        prefix = self.temp / "remote-prefix"
        old_scratch = os.environ.get("REPLEN_UPDATE_SCRATCH")
        os.environ["REPLEN_UPDATE_SCRATCH"] = str(scratch)
        try:
            with mock.patch.object(
                updater_module.urllib.request, "urlopen", side_effect=fake_urlopen
            ):
                code = updater_module.main(
                    [
                        "install",
                        "--base-url",
                        "https://releases.example/v0.1.0",
                        "--public-key",
                        str(public),
                        "--prefix",
                        str(prefix),
                        "--target",
                        "linux-x86_64",
                    ]
                )
        finally:
            if old_scratch is None:
                os.environ.pop("REPLEN_UPDATE_SCRATCH", None)
            else:
                os.environ["REPLEN_UPDATE_SCRATCH"] = old_scratch
        self.assertEqual(code, 0)
        self.assertEqual(
            (prefix / "lib" / "replen" / "release-version").read_text().strip(),
            "0.1.0",
        )
        self.assertEqual(list(scratch.iterdir()), [])
        self.assertEqual(
            run(
                ["bash", str(REPO / "install.sh"), "--verify", "--prefix", str(prefix)]
            ).returncode,
            0,
        )

    def test_updater_refuses_nonempty_fresh_prefix(self) -> None:
        work = self.temp / "work"
        work.mkdir()
        private, public = generate_key(self.temp)
        prefix_v1 = make_prefix(self.temp / "build" / "v1", "0.1.0")
        rel = self.temp / "rel"
        self.assertEqual(
            self.build_release("v0.1.0", "0.1.0", prefix_v1, rel, private).returncode, 0
        )
        prefix = work / "prefix"
        prefix.mkdir()
        (prefix / "keep.txt").write_text("user file\n", encoding="utf-8")
        result = run(
            [
                "bash",
                str(PACKAGING / "install-release.sh"),
                "--release-dir",
                str(rel),
                "--public-key",
                str(public),
                "--prefix",
                str(prefix),
                "--target",
                "linux-x86_64",
            ]
        )
        self.assertEqual(result.returncode, 1)
        self.assertEqual((prefix / "keep.txt").read_text(), "user file\n")
        self.assertEqual(updater_module.version_tuple("v1.2.3-beta"), (1, 2, 3))


if __name__ == "__main__":
    unittest.main(verbosity=2)
