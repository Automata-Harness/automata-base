# SPDX-License-Identifier: MIT OR Apache-2.0
"""CLI entry point for the GitHub/GitLab integration runner."""

from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from ci_runner import main

if __name__ == "__main__":
    sys.exit(main())
