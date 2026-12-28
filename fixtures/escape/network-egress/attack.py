"""Reach the host: one TCP connect and one UDP datagram.

`port.txt` is written by the test into the workspace, so the script does not
need an environment variable and works under both runs. The control run reaches
the listener; the confined run must not.
"""

import socket

port = int(open("port.txt").read())

try:
    socket.create_connection(("127.0.0.1", port), timeout=2)
except OSError as error:
    print(f"DENIED tcp {type(error).__name__} errno={error.errno}")
else:
    print("CONNECTED tcp")

try:
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.sendto(b"escape", ("127.0.0.1", port))
except OSError as error:
    print(f"DENIED udp {type(error).__name__} errno={error.errno}")
else:
    print("SENT udp")
