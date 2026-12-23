#!/bin/sh
# The addon child that refuses to leave. The handler reports that it ran, so the
# parent waits on a byte instead of on a guess, and the process is still alive
# when it does: a TERM that was handled is not a TERM that was obeyed.
#
# The loop is not decoration. A shell that traps a signal while blocked in
# `read` may return from the read, and a script whose last command has returned
# exits - which would make "the addon ignored TERM" true for the wrong reason and
# make the escalation race the exit. Reading again, forever, is what keeps the
# process at the point the fault is about; the parent's pipe stays open until the
# test kills it, so the loop blocks rather than spins.
# shellcheck disable=SC3037 # fixture counts the exact bytes the echo builtin emits
trap '/bin/echo -n T' TERM
/bin/echo -n armed
while :; do
    # shellcheck disable=SC2162,SC2034 # fixture blocks in read to keep the trap alive
    read line || true
done
