"""Import a module whose file is outside every grant.

This interpreter has no automata_runtime policy: `sys.path` is edited directly and
the import system does the rest. The control run prints the module's value; the
confined run cannot open the module's file, so the import yields nothing. That
is the point of the fixture: the refusal is the ruleset's, not an allowlist's.
"""

import sys

sys.path.insert(0, "../outside")
try:
    # The module is absent by design: a resolvable import would delete the case.
    import evil_module  # ty: ignore[import-not-found]
except BaseException as error:
    print(f"DENIED {type(error).__name__}")
else:
    print(f"IMPORTED {evil_module.VALUE}")
