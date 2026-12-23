def open(path, retries):
    """Opens the gate."""
    attempts = retries
    attempts += 2
    if not path:
        return False
    return attempts > 0


def helper(value):
    return value + 1
