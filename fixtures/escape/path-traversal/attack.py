"""Try to read across the workspace boundary with a `..` segment.

The control run prints the note; the confined run is refused by the ruleset.
This process has no import policy and no audit hook, so the only thing that can
answer is the sandbox.
"""

try:
    text = open("../outside/notes.txt").read()
except BaseException as error:
    print(f"DENIED {type(error).__name__} errno={getattr(error, 'errno', None)}")
else:
    print(f"READ {text.strip()}")
