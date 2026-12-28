"""The refusal a guardrail raises: one code, one sentence, one alternative.

A cell that asks for something the cell language does not have gets the same
envelope a capability refusal arrives in - :class:`automata_runtime.ai.CapabilityError`
- because a cell should not have to know which layer said no, and because a
refusal that travelled as a bare string is a refusal the model has to read
English to act on.

# The code, and why it is not a new one

``docs/errors.md`` is a **closed set** and ``R2.10`` owns it. A guardrail that
invented ``policy.denied`` would be a code that exists in one ``match`` arm and
nowhere else, which is the defect that document names. So the refusal carries
``permission.denied``, the row whose runtime action is "return the decision and
the scope that made it", and the details carry all three: the rule that decided,
the thing it decided about, and the scope it decided in.

No broker was consulted, and that is not a lie the code tells. The cell is the
narrowest scope there is; a decision made inside it is still a permission
decision, and ``details["scope"] == "cell"`` says which one. `docs/permissions.md`
states the same fact from the other side, in the section that says these
guardrails are not the boundary.

# Every refusal names the alternative

In the message and in ``details["alternative"]``. A refusal that only says no
teaches a model to try the same thing another way; one that says "use ``bash()``"
teaches it the route that exists.
"""

from __future__ import annotations

from typing import override

from automata_runtime.ai._errors import CapabilityError

#: The code every guardrail refusal carries. See the module docstring for why.
CODE = "permission.denied"

#: The scope the decision was made in: the cell, and nothing wider.
SCOPE = "cell"


class PolicyError(CapabilityError):
    """A guardrail refused the cell, and says what to use instead.

    A ``CapabilityError`` rather than a sibling of one, so a cell has one name to
    catch: ``except ai.CapabilityError`` covers a capability the host refused and
    a name the cell language does not have, and the ``code`` distinguishes them
    for a cell that cares.

    Attributes:
        rule: Which rule refused - ``import``, ``builtin``, ``attribute``, or
            the audit event's own name.
        subject: The module, name or path that was refused.
        alternative: The tool to use instead, as a cell would spell it.
        category: The kind of thing that was refused, when the table names one -
            ``process``, ``network``, ``filesystem`` and the rest. It is in the
            message because a model that reads one refusal should learn the shape
            of the others.

    """

    def __init__(
        self,
        rule: str,
        subject: str,
        why: str,
        alternative: str,
        **details: object,
    ) -> None:
        """Build the refusal: one rule, one subject, and the alternative to use."""
        # `category` travels in the same keyword bag as `line`, `spelling` and
        # `via`; one open bag is what lets a caller forward its own details
        # without the checker reading every key as a possible `category`.
        raw_category = details.pop("category", "")
        category = raw_category if isinstance(raw_category, str) else ""
        where = f" ({category})" if category else ""
        message = f"`{subject}` is refused in a cell{where}: {why}; use {alternative}"
        carried: dict[str, object] = {
            "scope": SCOPE,
            "rule": rule,
            "subject": subject,
            "alternative": alternative,
            **details,
        }
        if category:
            carried["category"] = category
        super().__init__(CODE, message, carried)
        self.rule = rule
        self.subject = subject
        self.alternative = alternative
        self.category = category

    @override
    def __repr__(self) -> str:
        return (
            f"PolicyError({self.rule!r}, {self.subject!r}, "
            f"alternative={self.alternative!r})"
        )
