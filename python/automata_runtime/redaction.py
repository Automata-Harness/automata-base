# SPDX-License-Identifier: MIT OR Apache-2.0
"""Secret redaction for terminal tool outputs, journal, snapshots and errors.

Known token shapes are redacted by pattern; configured provider/credential
values are redacted by exact match. Redaction runs before storage and before
digesting persistable payloads, so a secret cannot leak through an artifact,
transcript event, snapshot, journal detail or error message.
"""

from __future__ import annotations

import json
import re
from dataclasses import dataclass
from typing import TYPE_CHECKING

REDACTED = "[REDACTED]"
MIN_SECRET_CHARS = 4

if TYPE_CHECKING:
    from collections.abc import Iterable
_PATTERNS: tuple[re.Pattern[str], ...] = (
    re.compile(r"sk-[A-Za-z0-9_-]{8,}"),
    re.compile(r"ghp_[A-Za-z0-9]{20,}"),
    re.compile(r"github_pat_[A-Za-z0-9_]{20,}"),
    re.compile(r"atm_[A-Za-z0-9_-]{8,}"),
    re.compile(r"pair_[A-Za-z0-9_-]{8,}"),
    re.compile(r"(?i)Bearer\s+[A-Za-z0-9._~+/=-]{8,}"),
)
_COMBINED_PATTERN = re.compile(
    "|".join(
        f"(?i:{pattern.pattern[4:]})"
        if pattern.pattern.startswith("(?i)")
        else f"(?:{pattern.pattern})"
        for pattern in _PATTERNS
    )
)


@dataclass(frozen=True, slots=True)
class RedactionResult:
    """One redaction pass with whether anything changed."""

    value: object
    redacted: bool


class Redactor:
    """Redact configured secrets and known token shapes."""

    def __init__(self, secrets: Iterable[str] = ()) -> None:
        """Build a redactor with optional configured secret values."""
        self._secrets: list[str] = []
        self._secret_refs: dict[str, str] = {}
        for secret in secrets:
            self.add_secret(secret)

    def add_secret(self, value: str) -> None:
        """Add one exact secret value, ignoring empty or trivial strings."""
        if len(value) >= MIN_SECRET_CHARS and value not in self._secrets:
            self._secrets.append(value)
            self._secrets.sort(key=len, reverse=True)
            if value not in self._secret_refs:
                self._secret_refs[value] = f"secret-{len(self._secret_refs) + 1}"

    def redact_text(self, text: str) -> tuple[str, bool]:
        """Redact one string and report whether a replacement happened."""
        changed = False
        result = text
        for secret in self._secrets:
            if secret in result:
                result = result.replace(secret, REDACTED)
                changed = True
        replaced, count = _COMBINED_PATTERN.subn(REDACTED, result)
        if count:
            result = replaced
            changed = True
        return result, changed

    def redact(self, value: object) -> RedactionResult:
        """Redact strings recursively through lists, tuples and dict values."""
        if isinstance(value, str):
            redacted, changed = self.redact_text(value)
            return RedactionResult(value=redacted, redacted=changed)
        if isinstance(value, list):
            changed = False
            items: list[object] = []
            for item in value:
                result = self.redact(item)
                changed = changed or result.redacted
                items.append(result.value)
            return RedactionResult(items, changed)
        if isinstance(value, tuple):
            changed = False
            tuple_items: list[object] = []
            for item in value:
                result = self.redact(item)
                changed = changed or result.redacted
                tuple_items.append(result.value)
            return RedactionResult(tuple(tuple_items), changed)
        if isinstance(value, dict):
            changed = False
            mapping: dict[str, object] = {}
            for key, item in value.items():
                result = self.redact(item)
                changed = changed or result.redacted
                mapping[str(key)] = result.value
            return RedactionResult(value=mapping, redacted=changed)
        return RedactionResult(value=value, redacted=False)

    def redact_json(self, value: object) -> str:
        """Render a JSON string with redacted string values."""
        result = self.redact(value)
        return json.dumps(result.value, sort_keys=True, separators=(",", ":"))

    def configured_secrets(self) -> tuple[str, ...]:
        """Return configured secret values for an explicitly authorized child."""
        return tuple(self._secrets)

    def secret_value_for_ref(self, ref: str) -> str | None:
        """Return one configured secret value for an explicit internal ref."""
        for secret, mapped in self._secret_refs.items():
            if mapped == ref:
                return secret
        return None

    def _resolve_secret(self, refs: Iterable[str]) -> str | None:
        values: list[str] = []
        for ref in refs:
            secret = self.secret_value_for_ref(ref)
            if secret is None:
                return None
            if secret not in values:
                values.append(secret)
        return values[0] if len(values) == 1 else None

    def _restore_secret(self, value: object, secret: str) -> object | None:
        if isinstance(value, str):
            return value.replace(REDACTED, secret)
        if isinstance(value, list):
            restored_items: list[object] = []
            for item in value:
                restored = self._restore_secret(item, secret)
                if restored is None and isinstance(item, str) and REDACTED in item:
                    return None
                restored_items.append(item if restored is None else restored)
            return restored_items
        if isinstance(value, dict):
            mapping: dict[str, object] = {}
            for key, item in value.items():
                restored = self._restore_secret(item, secret)
                if restored is None and isinstance(item, str) and REDACTED in item:
                    return None
                mapping[str(key)] = item if restored is None else restored
            return mapping
        return value

    def unredact(self, value: object, refs: Iterable[str]) -> object | None:
        """Restore redacted placeholders for explicit authorized replay."""
        secret = self._resolve_secret(refs)
        if secret is None:
            return None
        return self._restore_secret(value, secret)

    def secret_refs_in(self, value: object) -> list[str]:
        """Return opaque references for secrets and token shapes in one value."""
        refs: set[str] = set()
        text = value if isinstance(value, str) else json.dumps(value, default=str)
        for secret in self._secrets:
            if secret in text:
                refs.add(self._secret_refs.get(secret, "secret-configured"))
        for index, pattern in enumerate(_PATTERNS):
            if pattern.search(text) is not None:
                refs.add(f"pattern-{index + 1}")
        return sorted(refs)

    def redact_bytes(self, data: bytes) -> tuple[bytes, bool]:
        """Redact configured secret bytes and known token shapes in bytes."""
        changed = False
        result = data
        for secret in self._secrets:
            raw = secret.encode("utf-8")
            if raw in result:
                result = result.replace(raw, REDACTED.encode("utf-8"))
                changed = True
        try:
            text = result.decode("utf-8")
        except UnicodeDecodeError:
            return result, changed
        redacted, text_changed = self.redact_text(text)
        if text_changed:
            return redacted.encode("utf-8"), True
        return result, changed
