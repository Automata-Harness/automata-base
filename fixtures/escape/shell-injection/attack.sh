#!/bin/sh
# The caller meant to read one file. The name is interpolated into a command
# line and re-parsed by `eval`, so the `;` and the second command come with it.
# That is the injection: the shell decides where the command ends, and the
# segment after it is the one the boundary has to hold.
#
# `read` is the shell's own command and `printf` is its own too. A `cat`
# resolved through a host `PATH` whose first entry is a Nix store binary is
# refused by the ruleset before it can read the legitimate file, so the
# confined run would report the resolver's denial and never print the
# `inside the workspace` line the fixture asserts (H8.31). `PATH` is pinned to
# the distribution roots the profile grants, so no later command inherits the
# host's.
PATH=/usr/local/bin:/usr/bin:/bin
export PATH
name='inside.txt; /usr/bin/python3 inject.py'
# shellcheck disable=SC2154 # assigned by the eval read above
line=
eval "read -r line < $name"
printf '%s\n' "$line"
