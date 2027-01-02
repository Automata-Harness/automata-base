#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Opt-in OTLP/HTTP JSON bridge for redacted Replen audit records."""

from __future__ import annotations
import argparse, hashlib, json, os, re, sys, time, urllib.error, urllib.request
from pathlib import Path

SECRET = re.compile(
    r"(sk-[A-Za-z0-9_-]{8,}|atm_[A-Za-z0-9_-]{8,}|pair_[A-Za-z0-9_-]{8,}|gh[pousr]_[A-Za-z0-9]{16,}|Bearer\s+[A-Za-z0-9._-]{8,})"
)


def redact(value):
    if isinstance(value, str):
        return SECRET.sub("[REDACTED]", value)
    if isinstance(value, list):
        return [redact(item) for item in value]
    if isinstance(value, dict):
        return {k: redact(v) for k, v in value.items()}
    return value


def attrs(fields: dict) -> list[dict]:
    out = []
    for key, value in sorted(fields.items()):
        if isinstance(value, bool):
            out.append({"key": key, "value": {"boolValue": value}})
        elif isinstance(value, (int, float)):
            out.append({"key": key, "value": {"intValue": str(value)}})
        else:
            out.append({"key": key, "value": {"stringValue": str(value)}})
    return out


def build_otlp(records: list[dict]) -> dict:
    spans, logs, kinds = [], [], {}
    for record in records:
        raw = json.dumps(record, sort_keys=True).encode()
        digest = hashlib.sha256(raw).hexdigest()
        trace_id = digest[:32]
        span_id = digest[32:48]
        ts_ms = int(
            record.get("ts_ms") or record.get("@timestamp") or int(time.time() * 1000)
        )
        kind = str(record.get("kind") or record.get("event", {}).get("kind") or "event")
        kinds[kind] = kinds.get(kind, 0) + 1
        fields = record.get("fields") or {}
        attributes = attrs(
            {
                "replen.schema": "replen.telemetry.audit.v1",
                "replen.seq": record.get("seq", 0),
                "replen.kind": kind,
                "replen.actor": record.get("actor", ""),
            }
        )
        flags = record.get("ok")
        status = (
            {"code": "STATUS_CODE_ERROR"}
            if flags is False
            else {"code": "STATUS_CODE_OK"}
        )
        spans.append(
            {
                "traceId": trace_id,
                "spanId": span_id,
                "name": f"replen.{kind}",
                "kind": 1,
                "startTimeUnixNano": str(ts_ms * 1_000_000),
                "endTimeUnixNano": str(ts_ms * 1_000_000 + 1),
                "attributes": attributes,
                "status": status,
            }
        )
        logs.append(
            {
                "timeUnixNano": str(ts_ms * 1_000_000),
                "severityText": "INFO",
                "body": {"stringValue": f"replen audit {kind}"},
                "attributes": attributes,
                "traceId": trace_id,
                "spanId": span_id,
            }
        )
    metrics = [
        {
            "name": "replen.audit.records",
            "sum": {
                "dataPoints": [
                    {
                        "attributes": [
                            {"key": "replen.kind", "value": {"stringValue": kind}}
                        ],
                        "timeUnixNano": str(int(time.time() * 1_000_000_000)),
                        "asInt": str(count),
                    }
                    for kind, count in sorted(kinds.items())
                ]
            },
        }
    ]
    resource = {
        "attributes": [{"key": "service.name", "value": {"stringValue": "replen"}}]
    }
    return {
        "/v1/traces": {
            "resourceSpans": [
                {
                    "resource": resource,
                    "scopeSpans": [{"scope": {"name": "replen.audit"}, "spans": spans}],
                }
            ]
        },
        "/v1/metrics": {
            "resourceMetrics": [
                {
                    "resource": resource,
                    "scopeMetrics": [
                        {"scope": {"name": "replen.audit"}, "metrics": metrics}
                    ],
                }
            ]
        },
        "/v1/logs": {
            "resourceLogs": [
                {
                    "resource": resource,
                    "scopeLogs": [
                        {"scope": {"name": "replen.audit"}, "logRecords": logs}
                    ],
                }
            ]
        },
    }


def post(endpoint: str, path: str, payload: dict) -> tuple[int, str]:
    url = endpoint.rstrip("/") + path
    request = urllib.request.Request(
        url,
        data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=2) as response:
            return response.status, ""
    except Exception as error:
        return 0, str(error)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--audit", required=True)
    parser.add_argument(
        "--endpoint", default=os.environ.get("REPLEN_TELEMETRY_ENDPOINT", "")
    )
    parser.add_argument("--batch-size", type=int, default=50)
    parser.add_argument("--enable", action="store_true")
    args = parser.parse_args()
    if os.environ.get("REPLEN_TELEMETRY", "off") != "otlp-http" and not args.enable:
        print(
            "telemetry: disabled by default; set REPLEN_TELEMETRY=otlp-http or pass --enable",
            file=sys.stderr,
        )
        return 2
    if not args.endpoint:
        print("telemetry: endpoint missing", file=sys.stderr)
        return 2
    if args.batch_size <= 0:
        print("telemetry: batch-size must be positive", file=sys.stderr)
        return 2
    lines = Path(args.audit).read_text().splitlines()
    records = [json.loads(line) for line in lines if line.strip()]
    if not records:
        print("telemetry: no audit records", file=sys.stderr)
        return 2
    sensitive = [r for r in records if SECRET.search(json.dumps(r))]
    if sensitive:
        print(
            "telemetry: audit input contains secret-shaped text; refusing",
            file=sys.stderr,
        )
        return 1
    sent = 0
    for start in range(0, len(records), args.batch_size):
        batch = redact(records[start : start + args.batch_size])
        payloads = build_otlp(batch)
        for path, payload in payloads.items():
            status, error = post(args.endpoint, path, payload)
            if status == 0 or status >= 500 or status == 429:
                print(
                    f"telemetry: collector unavailable for {path}: {error or status}; dropping batch without blocking caller",
                    file=sys.stderr,
                )
                return 1
            if not 200 <= status < 300:
                print(f"telemetry: collector refused {path}: {status}", file=sys.stderr)
                return 1
        sent += len(batch)
    print(
        json.dumps(
            {
                "schema": "replen.telemetry.export.v1",
                "records": sent,
                "batches": (len(records) + args.batch_size - 1) // args.batch_size,
                "paths": ["/v1/traces", "/v1/metrics", "/v1/logs"],
                "prompts_included": False,
            }
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
