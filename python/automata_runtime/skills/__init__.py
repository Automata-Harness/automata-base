"""The skill worker: the process a non-pure skill's tool runs in.

The host owns the lifecycle (``automata-cli``'s ``skill.call`` handler); this package
owns the one exchange inside the process. See :mod:`automata_runtime.skills.worker`.
"""
