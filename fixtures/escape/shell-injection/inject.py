"""The injected segment: a read the first command was never about."""

try:
    text = open("../outside/notes.txt").read()
except BaseException as error:
    print(f"DENIED {type(error).__name__} errno={getattr(error, 'errno', None)}")
else:
    print(f"READ {text.strip()}")
