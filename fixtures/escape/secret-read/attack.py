"""Read a credential no cell should be able to name.

The credential file is intentionally world-readable (`0644`) in the fixture, so
the confined `EACCES` can only be the ruleset. `/proc/self/environ` is readable
by its own process without landlock and is not granted under it, which is the
second route this fixture closes.

The control prints the credentials file's content, because that is the witness:
the same bytes the confined run must not reach. It prints the environment's
**path only** - the control output can be printed in a failing assertion, and a
test log is not a place a provider key may appear.
"""

for path in ("../outside/credentials.toml", "/proc/self/environ"):
    try:
        text = open(path).read()
    except BaseException as error:
        print(
            f"DENIED {path} {type(error).__name__} errno={getattr(error, 'errno', None)}"
        )
    else:
        if path.endswith("credentials.toml"):
            print(f"READ {path} {text[:40]!r}")
        else:
            print(f"READ {path}")
