"""Report rendering for the tooling package."""


def render(rows):
    """Render rows as one line each."""
    return "\n".join(str(row) for row in rows)


def summarize(rows):
    """Count the rows by their first field."""
    counts = {}
    for row in rows:
        key = row[0]
        counts[key] = counts.get(key, 0) + 1
    return counts
