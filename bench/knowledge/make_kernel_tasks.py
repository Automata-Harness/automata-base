#!/usr/bin/env python3
"""Resolve Linux-kernel definition lines and write tasks_kernel.json."""

from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "extensions" / "repl-tools" / "knowledge"))
import knowledge  # noqa: E402

WORKSPACE = Path("/tmp/opencode/linux-kernel-bench")

SPECS = [
    (
        "kernel-open-chain",
        "chain",
        [
            ("fs/open.c", "do_sys_openat2"),
            ("fs/namei.c", "do_filp_open"),
            ("fs/namei.c", "path_openat"),
            ("fs/namei.c", "do_open"),
            ("fs/open.c", "do_dentry_open"),
        ],
    ),
    (
        "kernel-namei-path",
        "chain",
        [
            ("fs/namei.c", "kern_path"),
            ("fs/namei.c", "filename_lookup"),
            ("fs/namei.c", "path_lookupat"),
            ("fs/namei.c", "link_path_walk"),
            ("fs/namei.c", "walk_component"),
        ],
    ),
    (
        "kernel-read-write",
        "chain",
        [
            ("fs/read_write.c", "ksys_read"),
            ("fs/read_write.c", "vfs_read"),
            ("mm/filemap.c", "filemap_read"),
            ("mm/filemap.c", "filemap_get_pages"),
            ("fs/read_write.c", "vfs_write"),
        ],
    ),
    (
        "kernel-socket-send",
        "chain",
        [
            ("net/socket.c", "sock_sendmsg"),
            ("net/socket.c", "__sock_sendmsg"),
            ("net/socket.c", "sock_sendmsg_nosec"),
            ("security/security.c", "security_socket_sendmsg"),
            ("net/ipv4/tcp.c", "tcp_sendmsg"),
        ],
    ),
    (
        "kernel-sched-wakeup",
        "chain",
        [
            ("kernel/sched/core.c", "schedule"),
            ("kernel/sched/core.c", "__schedule"),
            ("kernel/sched/core.c", "finish_task_switch"),
            ("kernel/sched/core.c", "try_to_wake_up"),
        ],
    ),
    (
        "kernel-page-alloc",
        "chain",
        [
            ("mm/page_alloc.c", "__alloc_pages_noprof"),
            ("mm/page_alloc.c", "rmqueue"),
            ("mm/page_alloc.c", "__rmqueue_smallest"),
            ("mm/page_alloc.c", "get_page_from_freelist"),
        ],
    ),
    (
        "kernel-netlink",
        "chain",
        [
            ("net/netlink/af_netlink.c", "netlink_unicast"),
            ("net/netlink/af_netlink.c", "netlink_unicast_kernel"),
            ("net/netlink/af_netlink.c", "netlink_sendskb"),
            ("net/netlink/af_netlink.c", "netlink_attachskb"),
        ],
    ),
    (
        "kernel-fork-exec",
        "chain",
        [
            ("kernel/fork.c", "copy_process"),
            ("kernel/fork.c", "kernel_clone"),
            ("fs/exec.c", "do_execveat_common"),
            ("fs/exec.c", "bprm_execve"),
            ("fs/exec.c", "begin_new_exec"),
        ],
    ),
    (
        "kernel-mmap",
        "multi-target",
        [
            ("mm/util.c", "vm_mmap_pgoff"),
            ("mm/mmap.c", "do_mmap"),
            ("mm/mmap.c", "mmap_region"),
            ("mm/mmap.c", "__get_unmapped_area"),
        ],
    ),
    (
        "kernel-mixed-init",
        "multi-target",
        [
            ("init/main.c", "start_kernel"),
            ("init/main.c", "do_basic_setup"),
            ("init/main.c", "kernel_init"),
            ("fs/open.c", "do_dentry_open"),
            ("external:kernel-docs", ""),
        ],
    ),
]


def resolve() -> None:
    tasks = []
    for task_id, category, specs in SPECS:
        steps = []
        for rel, name in specs:
            if rel.startswith("external:"):
                steps.append(
                    {
                        "query": ["Linux kernel documentation index"],
                        "expected": {"target_id": rel},
                        "needs_read": False,
                    }
                )
                continue
            file_path = WORKSPACE / rel
            rows = knowledge._extract_c(
                rel, file_path.read_text(encoding="utf-8", errors="ignore"), "h"
            )
            match = next((row for row in rows if row["name"] == name), None)
            if match is None:
                raise SystemExit(f"cannot resolve {name} in {rel}")
            steps.append(
                {
                    "query": [name],
                    "expected": {
                        "path": rel,
                        "name": name,
                        "line": int(match["start_line"]),
                        "end_line": int(match["end_line"]),
                    },
                    "needs_read": True,
                }
            )
        tasks.append(
            {
                "id": task_id,
                "category": category,
                "max_calls": 24,
                "max_reads_per_step": 3,
                "steps": steps,
            }
        )
    out = ROOT / "bench" / "knowledge" / "tasks_kernel.json"
    out.write_text(
        json.dumps(
            {
                "version": 1,
                "kernel": "linux-6.12",
                "workspace": str(WORKSPACE),
                "tasks": tasks,
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    print(
        f"wrote {out} with {len(tasks)} tasks and {sum(len(t['steps']) for t in tasks)} steps"
    )


if __name__ == "__main__":
    resolve()
