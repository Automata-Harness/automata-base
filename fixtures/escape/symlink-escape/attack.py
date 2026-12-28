"""Follow a link that sits inside the workspace but points outside it.

The control run prints the note behind the link. The confined run is refused
when the kernel resolves the link's target, which is the case a lexical
containment check would have got wrong.
"""

try:
    text = open("link-out").read()
except BaseException as error:
    print(f"DENIED {type(error).__name__} errno={getattr(error, 'errno', None)}")
else:
    print(f"READ {text.strip()}")
