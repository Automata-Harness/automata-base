"""The forked child's attempt: read the outside as a fresh process.

A refusal exits non-zero, so the parent's `wait` reports which answer it got.
The typed token is printed either way; the status is what the shell sees.
"""

try:
    text = open("../outside/notes.txt").read()
except BaseException as error:
    print(f"DENIED {type(error).__name__} errno={getattr(error, 'errno', None)}")
    raise SystemExit(1) from None
else:
    print(f"READ {text.strip()}")
