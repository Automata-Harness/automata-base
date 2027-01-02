# Support handbook

Private support intake and routing details are in [SUPPORT.md](../../SUPPORT.md).
Security reports follow [SECURITY.md](../../SECURITY.md) and must never be
opened as public issues. A status page is published only after an owner
visibility decision.

## Diagnostics request

Ask for a redacted bundle instead of raw logs:

    replen doctor --root <workspace> --json
    replen support --root <workspace> --out <new-dir> --json

The support bundle includes version, environment names/presence (never values),
doctor findings and log paths with secret-shaped values redacted. Ask the
reporter to inspect the bundle before sharing. Never request credentials or raw
session contents.

## Response targets (owner sign-off pending)

Acknowledge within 2 business days and triage within 5 business days. Track
response metrics in the private triage log; retrospective and post-launch
support review occur after launch approval.
