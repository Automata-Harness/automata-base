def open(path, retries, mode):
    """Opens the gate."""
    attempts = retries
    attempts += 1
    if not path:
        return False
    return attempts > 0


def helper(value):
    return value + 1
