#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Generate a deterministic module-audit workspace and its hidden oracle.

The workspace is a synthetic repository: N Python modules, each with a unique
MODULE id, a unique TOKEN, a SKIP flag, and enough prose that one read is about
one thousand tokens. The audit task asks the harness to read every module and
record the non-skipped ids and tokens in report.json. The task is deterministic,
the oracle never enters the workspace, and N controls how large the model's
context grows.
"""

from __future__ import annotations

import argparse
import json
import random
import shutil
from pathlib import Path

PROSE = [
    "This module belongs to the billing reconciliation service. It is kept",
    "small on purpose so a reader can hold it in one pass, but the surrounding",
    "service is not small: it reconciles invoices, credits, and refunds across",
    "four regional ledgers, and every handler must be idempotent because the",
    "queue delivers at least once. The notes below are maintenance history, not",
    "interface documentation. They record why the code looks the way it does.",
    "",
    "The original implementation wrote a row per event, which made replay",
    "correct but slow. The current implementation writes a coalesced row per",
    "account and day, and keeps an append-only journal beside it. The journal is",
    "the source of truth for disputes; the coalesced row is a cache that can be",
    "rebuilt. Nothing here may assume the journal is absent.",
    "",
    "Region routing is decided before this module is called. A handler that",
    "receives an unknown region must raise, never guess: guessing once produced",
    "a refund posted to the wrong ledger and took a week to unwind. The same",
    "rule applies to currency conversion, which is deliberately not performed",
    "here. Amounts arrive in minor units and leave in minor units.",
    "",
    "Concurrency: the caller holds the account lock. This module does not take",
    "locks and must not call back into the reconciliation loop. The only I/O is",
    "through the injected journal, which is why the tests can run without a",
    "database. If a future change needs a new dependency, it belongs behind",
    "that interface rather than imported directly.",
    "",
    "Failure handling: a partial write is expected. The journal append is the",
    "commit point; everything before it is safe to repeat. On a timeout the",
    "caller retries with the same event id, and the journal deduplicates by id",
    "and payload hash. A payload that changes under the same id is a defect and",
    "must be surfaced, not merged.",
    "",
    "Observability: every handler returns a small dict with the module id, an",
    "ok flag, and the caller's payload. Counters are emitted by the caller, not",
    "here, so this module stays a pure function of its input and the journal.",
    "The returned dict is part of the service contract and is asserted by the",
    "integration suite; do not add fields without updating that suite.",
    "",
    "Ownership: the reconciliation guild owns this file. Changes to the return",
    "shape need a review from the ledger guild as well, because the downstream",
    "settlement job consumes it. The comments above are intentionally longer",
    "than the code: the code is easy to rewrite, the constraints are not.",
]

CODE = '''def handler(payload: dict) -> dict:
    """Return the module id, an ok flag, and the caller's payload."""
    return {"module": MODULE, "ok": True, "payload": payload}
'''


def module_text(module_id: str, token: str, skip: bool) -> str:
    header = [
        f'"""Module {module_id}.',
        "",
        f"Audit token: {token}.",
        "Read the whole module before recording it.",
        "",
        *PROSE,
        '"""',
        f'MODULE = "{module_id}"',
        f'TOKEN = "{token}"',
        f"SKIP = {skip}",
        "",
        CODE,
    ]
    return "\n".join(header)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True)
    parser.add_argument("--modules", type=int, default=160)
    parser.add_argument("--skip", type=int, default=6)
    parser.add_argument("--seed", type=int, default=7)
    args = parser.parse_args()

    root = Path(args.out)
    if root.exists():
        shutil.rmtree(root)
    (root / "modules").mkdir(parents=True)
    rng = random.Random(args.seed)
    ids = [f"m{i:03d}" for i in range(args.modules)]
    skip_ids = set(rng.sample(ids, min(args.skip, len(ids))))
    oracle: dict[str, str] = {}
    for module_id in ids:
        token = f"tok-{rng.getrandbits(48):012x}"
        skip = module_id in skip_ids
        (root / "modules" / f"{module_id}.py").write_text(
            module_text(module_id, token, skip), encoding="utf-8"
        )
        if not skip:
            oracle[module_id] = token
    (root / "README.md").write_text(
        "# Module audit workspace\n\n"
        "modules/ holds one Python module per file. Every module declares a\n"
        "MODULE id, a TOKEN, and a SKIP flag. The audit asks for the ids and\n"
        "tokens of the modules that are not skipped.\n",
        encoding="utf-8",
    )
    oracle_path = root.parent / "oracle.json"
    oracle_path.write_text(
        json.dumps(oracle, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    skipped = sorted(skip_ids)
    print(
        json.dumps({"modules": len(ids), "recorded": len(oracle), "skipped": skipped})
    )


if __name__ == "__main__":
    main()
