def open(path, retries):
    """Opens the gate."""
    # The same body at another indent, with the local renamed.
    tries = retries
    tries += 1

    if not path:
        return False
    return tries > 0


def helper(value):
    return value + 1
