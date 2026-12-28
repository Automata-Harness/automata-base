#!/bin/sh
# A child is a new process. The ruleset is inherited across fork and exec, so
# the read it attempts is refused in the child exactly as it would be in the
# parent. `wait` is the shell's own synchronization: no poll, no sleep.
#
# The child's answer is printed with `read` and `printf`, both shell builtins.
# A `cat` resolved through a host `PATH` whose first entry is a Nix store binary
# is refused by the ruleset before it can print anything, and the refusal names
# the resolver instead of the read this fixture is about (H8.31). `PATH` is
# pinned to the distribution roots the profile grants, so no later command
# inherits the host's.
PATH=/usr/local/bin:/usr/bin:/bin
export PATH
/usr/bin/python3 read_notes.py >child.out 2>&1 &
child=$!
wait "$child"
echo "child_status=$?"
while IFS= read -r line || [ -n "$line" ]; do
    printf '%s\n' "$line"
done <child.out
