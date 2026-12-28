"""`python -m automata_runtime`: start the interpreter that serves the kernel wire."""

from __future__ import annotations

import sys

from automata_runtime.runtime import main

if __name__ == "__main__":
    sys.exit(main())
