#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Internal security posture checks for policy, workflows and artifacts."""

import hashlib, json, re, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SHA = re.compile(r"^[0-9a-f]{40}$")


def check_file(rel, needles):
    path = ROOT / rel
    problems = []
    if not path.is_file():
        return [f"missing {rel}"]
    text = path.read_text(encoding="utf-8", errors="ignore")
    for needle in needles:
        if needle not in text:
            problems.append(f"{rel} missing {needle}")
    return problems


def check_workflows():
    problems = []
    for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
        text = path.read_text()
        if "pull_request_target" in text:
            problems.append(f"{path.name}: pull_request_target forbidden")
        if "continue-on-error: true" in text:
            problems.append(f"{path.name}: continue-on-error forbidden")
        if "permissions:" not in text:
            problems.append(f"{path.name}: top-level permissions required")
        if "timeout-minutes:" not in text:
            problems.append(f"{path.name}: timeout-minutes required")
        for use in re.findall(r"uses:\s*([^\s#]+)", text):
            if use.startswith("./"):
                continue
            if "@" not in use or not SHA.match(use.rsplit("@", 1)[1]):
                problems.append(f"{path.name}: unpinned action {use}")
    return problems


def main():
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else None
    problems = []
    problems += check_file("SECURITY.md", ["private", "vulnerability"])
    problems += check_file("deny.toml", ["[advisories]", "[licenses]", "[sources]"])
    problems += check_file(
        "docs/security/threat-model.md", ["Trust boundaries", "Residual risks"]
    )
    problems += check_file(
        "docs/security.md", ["Remote access threat model", "Session archives"]
    )
    problems += check_file("scripts/gates/secret_scan.py", ["def main"])
    problems += check_file("packaging/verify_release.py", ["public-key", "SBOM"])
    problems += check_workflows()
    secret = subprocess.run(
        [sys.executable, str(ROOT / "scripts/gates/secret_scan.py")],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    if secret.returncode != 0:
        problems.append("secret_scan failed: " + secret.stderr.strip())
    report = {
        "schema": "replen.security.artifact-audit.v1",
        "scope": "internal policy/workflow/artifact checks; not an independent pen test",
        "checked": [
            "SECURITY.md",
            "deny.toml",
            "docs/security/threat-model.md",
            "docs/security.md",
            "scripts/gates/secret_scan.py",
            "packaging/verify_release.py",
            ".github/workflows/*.yml",
        ],
        "secret_scan_exit": secret.returncode,
        "problems": problems,
        "passed": not problems,
    }
    text = json.dumps(report, indent=2) + "\n"
    if out:
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(text)
        (out.with_suffix(".sha256")).write_text(
            hashlib.sha256(text.encode()).hexdigest() + "  " + out.name + "\n"
        )
    print(text, end="")
    return 0 if not problems else 1


if __name__ == "__main__":
    raise SystemExit(main())
