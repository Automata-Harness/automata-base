"""Whether a set of changed paths requires a changelog entry.

Pure JSON in, JSON out. The caller passes the paths it is about to commit and
gets back the crates whose public behaviour they touch.
"""


def needs_entry(args):
    """Return the crates that need an entry, and whether any does."""
    paths = args.get("paths", [])
    crates = {
        path.split("/")[1]
        for path in paths
        if path.startswith("crates/") and len(path.split("/")) > 2
    }
    return {"needs_entry": bool(crates), "crates": sorted(crates)}
