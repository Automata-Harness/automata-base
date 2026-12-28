"""The typed refusal a capability crosses the boundary as.

`docs/errors.md` is the contract and this module is the Python half of it: a
refusal carries a stable ``code`` the model branches on, one sentence, structured
``details``, a ``retryable`` derived from the code's class, and a
``correlation_id`` naming the call this refusal answers. The exception is the
envelope, field for field: it carries no artifact handle, and the wider
``ErrorReport`` record names the file holding the full detail in its
``artifact`` field. A refusal that arrived as a string would be a refusal the
model has to read English to act on.

A cell catches it by name::

    try:
        ai.fs.read(path="/etc/hosts")
    except ai.CapabilityError as error:
        print(error.code, error.details)

``str(error)`` is ``code: message``, so a traceback that reaches the model shows
the code even when nothing caught it. A usage refusal also carries the tool's
documentation in ``details["documentation"]`` (signature, summary, arguments
and returns). ``str(error)`` keeps the sentence short and points to
``ai.capability.describe`` for that full contract, rather than pasting a long
docstring into every error the model sees.
"""

from __future__ import annotations

from typing import override

#: The codes the runtime raises itself, and whether a retry may help.
#:
#: Two, and both are about the process rather than about a capability: the frame
#: stream closed, or the cell ran out of time. Everything else a cell sees was
#: decided by the host, which sends `retryable` in the envelope; this table is
#: what a refusal raised *without* a host is classed as. It is a copy of the two
#: rows in `docs/errors.md` that a local refusal can be, and the host's answer
#: always wins over it.
_RETRYABLE = {
    "kernel.crashed": True,
    "kernel.timeout": True,
}


def retryable_for(code: str) -> bool:
    """Whether the class of ``code`` says a retry may help."""
    return _RETRYABLE.get(code, False)


class CapabilityError(Exception):
    """A capability refused the call, with the code that says why.

    Attributes:
        code: The stable machine-readable code, `namespace.reason`.
        message: One sentence: what failed, why, what to do next.
        details: Structured detail. Never a secret.
        retryable: Whether the same call may succeed later.
        correlation_id: The call this refusal answers; never an artifact handle.

    """

    def __init__(
        self,
        code: str,
        message: str,
        details: object = None,
        *,
        retryable: bool | None = None,
        correlation_id: str = "",
    ) -> None:
        super().__init__(message)
        self.code = code
        self.message = message
        self.details = details if isinstance(details, dict) else {}
        self.retryable = retryable_for(code) if retryable is None else retryable
        self.correlation_id = correlation_id

    @classmethod
    def from_frame(cls, error: object, correlation_id: str = "") -> CapabilityError:
        """Build the exception from the `return` frame's `error` object.

        A frame that does not carry an envelope is not trusted to be one: the
        exception still arrives with a code, because a cell that gets a bare
        sentence back has nothing to branch on.
        """
        if not isinstance(error, dict):
            return cls(
                "internal.unexpected",
                "a capability refused the call without an envelope",
                {},
                correlation_id=correlation_id,
            )
        code = error.get("code")
        if not isinstance(code, str) or not code:
            code = "internal.unexpected"
        message = error.get("message")
        if not isinstance(message, str) or not message:
            message = "a capability refused the call"
        retryable = error.get("retryable")
        return cls(
            code,
            message,
            error.get("details"),
            retryable=retryable if isinstance(retryable, bool) else None,
            correlation_id=str(error.get("correlation_id") or correlation_id),
        )

    @override
    def __str__(self) -> str:
        documentation = self.details.get("documentation")
        if isinstance(documentation, str) and documentation:
            capability = self.details.get("capability")
            if isinstance(capability, str) and capability:
                return (
                    f"{self.code}: {self.message}\n"
                    f"Call ai.capability.describe(name={capability!r}) for the full "
                    "signature and arguments."
                )
        return f"{self.code}: {self.message}"

    @override
    def __repr__(self) -> str:
        return (
            f"CapabilityError({self.code!r}, {self.message!r}, "
            f"retryable={self.retryable!r})"
        )
