#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Persistent usage budgets, pre-call reservations, quotas, alerts and rate limits."""

from __future__ import annotations
import argparse, json, os, sys, threading, time
from pathlib import Path

LOCK = threading.Lock()


def default_state() -> dict:
    return {
        "schema": "replen.usage-budget.v1",
        "budgets": {},
        "reservations": {},
        "usage": {},
        "alerts": [],
        "rate": {},
        "unknown_cost": 0,
    }


def load(path: Path) -> dict:
    if not path.is_file():
        return default_state()
    data = json.loads(path.read_text())
    if data.get("schema") != "replen.usage-budget.v1":
        raise ValueError("unsupported usage budget schema")
    return data


def save(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    text = json.dumps(data, indent=2, sort_keys=True) + "\n"
    tmp = path.with_suffix(".tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as handle:
        handle.write(text)
    os.replace(tmp, path)


def window_key(scope: str, now: int, window: str) -> str:
    if window == "day":
        return f"{scope}:{now // 86400}"
    if window == "week":
        return f"{scope}:{now // (7 * 86400)}"
    if window == "month":
        return f"{scope}:{time.gmtime(now).tm_year}-{time.gmtime(now).tm_mon}"
    return scope


def spent(data: dict, scope: str) -> float:
    return sum(
        float(v.get("spent", 0))
        for v in data["usage"].values()
        if v.get("scope") == scope
    )


def reserved(data: dict, scope: str) -> float:
    return sum(
        float(v["amount"]) for v in data["reservations"].values() if v["scope"] == scope
    )


class Ledger:
    def __init__(self, path: Path):
        self.path = path
        self.lock = LOCK

    def transaction(self, fn):
        with self.lock:
            data = load(self.path)
            result = fn(data)
            save(self.path, data)
            return result

    def set_budget(self, scope, limit, window="month", soft=0.8, alert=None):
        def apply(data):
            data["budgets"][scope] = {
                "limit": float(limit),
                "window": window,
                "soft": float(soft),
                "alert": alert,
            }
            return data["budgets"][scope]

        return self.transaction(apply)

    def reserve(self, rid, scope, amount, provider=None, model=None):
        def apply(data):
            budget = data["budgets"].get(scope)
            if not budget:
                raise PermissionError(f"budget_missing:{scope}")
            limit = float(budget["limit"])
            committed = spent(data, scope) + reserved(data, scope)
            remaining = limit - committed
            if float(amount) > remaining + 1e-9:
                raise PermissionError(
                    f"budget.refused: request {amount} exceeds remaining {remaining:.6f}"
                )
            data["reservations"][rid] = {
                "scope": scope,
                "amount": float(amount),
                "provider": provider,
                "model": model,
                "created_at": int(time.time()),
            }
            pct = (committed + float(amount)) / limit if limit else 1.0
            alert = budget.get("alert") or {}
            if pct >= float(budget.get("soft", 0.8)) and not any(
                a.get("scope") == scope and a.get("reservation") == rid
                for a in data["alerts"]
            ):
                data["alerts"].append(
                    {
                        "scope": scope,
                        "reservation": rid,
                        "threshold": pct,
                        "message": f"soft budget threshold reached ({pct:.0%})",
                    }
                )
            return {
                "reservation": rid,
                "remaining": round(remaining - float(amount), 6),
                "alert_threshold_reached": pct >= float(budget.get("soft", 0.8)),
            }

        return self.transaction(apply)

    def settle(self, rid, actual=None, cost_unknown=False):
        def apply(data):
            if rid not in data["reservations"]:
                raise PermissionError(f"unknown_reservation:{rid}")
            reservation = data["reservations"].pop(rid)
            if cost_unknown:
                data["unknown_cost"] += 1
                actual_value = 0.0
            else:
                actual_value = float(
                    reservation["amount"] if actual is None else actual
                )
            key = f"{reservation['scope']}:{reservation.get('provider') or 'unknown'}:{reservation.get('model') or 'unknown'}"
            entry = data["usage"].setdefault(
                key,
                {
                    "scope": reservation["scope"],
                    "provider": reservation.get("provider") or "unknown",
                    "model": reservation.get("model") or "unknown",
                    "spent": 0.0,
                    "calls": 0,
                },
            )
            entry["spent"] = round(float(entry["spent"]) + actual_value, 6)
            entry["calls"] += 1
            return {
                "reservation": rid,
                "settled": actual_value,
                "cost_unknown": cost_unknown,
            }

        return self.transaction(apply)

    def refund(self, rid):
        def apply(data):
            if rid not in data["reservations"]:
                raise PermissionError(f"unknown_reservation:{rid}")
            reservation = data["reservations"].pop(rid)
            return {"reservation": rid, "refunded": reservation["amount"]}

        return self.transaction(apply)

    def check_rate(self, key, limit, window_s, now=None):
        now = int(time.time() if now is None else now)

        def apply(data):
            stamps = [
                int(t) for t in data["rate"].get(key, []) if now - int(t) < window_s
            ]
            if len(stamps) >= limit:
                data["rate"][key] = stamps
                return {
                    "allowed": False,
                    "retry_after_s": max(1, window_s - (now - min(stamps))),
                }
            stamps.append(now)
            data["rate"][key] = stamps
            return {"allowed": True, "retry_after_s": 0}

        return self.transaction(apply)

    def summary(self, now=None):
        now = int(time.time() if now is None else now)

        def apply(data):
            out = {
                "schema": data["schema"],
                "generated_at": now,
                "scopes": {},
                "usage": list(data["usage"].values()),
                "alerts": data["alerts"],
                "unknown_cost_calls": data["unknown_cost"],
                "reservations": list(data["reservations"].values()),
            }
            for scope, budget in data["budgets"].items():
                limit = float(budget["limit"])
                used = spent(data, scope)
                res = reserved(data, scope)
                out["scopes"][scope] = {
                    "limit": limit,
                    "window": budget["window"],
                    "spent": round(used, 6),
                    "reserved": round(res, 6),
                    "remaining": round(limit - used - res, 6),
                    "soft_limit": float(budget.get("soft", 0.8)) * limit,
                }
            return out

        return self.transaction(apply)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--state", default="/tmp/opencode/usage-budget.json")
    sub = parser.add_subparsers(dest="verb", required=True)
    b = sub.add_parser("set-budget")
    b.add_argument("scope")
    b.add_argument("limit", type=float)
    b.add_argument("--window", default="month")
    b.add_argument("--soft", type=float, default=0.8)
    r = sub.add_parser("reserve")
    r.add_argument("reservation")
    r.add_argument("scope")
    r.add_argument("amount", type=float)
    r.add_argument("--provider")
    r.add_argument("--model")
    s = sub.add_parser("settle")
    s.add_argument("reservation")
    s.add_argument("--actual", type=float)
    s.add_argument("--unknown-cost", action="store_true")
    f = sub.add_parser("refund")
    f.add_argument("reservation")
    sub.add_parser("summary")
    c = sub.add_parser("rate-check")
    c.add_argument("key")
    c.add_argument("limit", type=int)
    c.add_argument("window", type=int)
    args = parser.parse_args()
    ledger = Ledger(Path(args.state))
    try:
        if args.verb == "set-budget":
            out = ledger.set_budget(args.scope, args.limit, args.window, args.soft)
        elif args.verb == "reserve":
            out = ledger.reserve(
                args.reservation, args.scope, args.amount, args.provider, args.model
            )
        elif args.verb == "settle":
            out = ledger.settle(args.reservation, args.actual, args.unknown_cost)
        elif args.verb == "refund":
            out = ledger.refund(args.reservation)
        elif args.verb == "summary":
            out = ledger.summary()
        else:
            out = ledger.check_rate(args.key, args.limit, args.window)
    except PermissionError as error:
        print(f"usage-budget: refused: {error}", file=sys.stderr)
        return 1
    print(json.dumps(out, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
