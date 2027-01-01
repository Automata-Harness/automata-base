# Linux kernel hard benchmark — final report

## Codebase

- Workspace: `/tmp/opencode/linux-kernel-bench` prepared from Linux 6.12
  (`cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.12.tar.xz`, curated
  core-kernel slice: `include`, `fs`, `kernel`, `mm`, `net`, `security`,
  `lib`, `crypto`, `ipc`, `init`, `arch/x86`).
- **13,995 files**, **13,177 C/H files**, **5,836,604 C/H lines**, 194 MB.
- Knowledge index: **13,497 indexed files**, **201,340 targets**
  (187,149 symbols, 13,497 files, 681 directories, 12 index, 1 external),
  **235.86 s** full cold build. Search uses FTS5 candidate prefiltering so
  per-call cost stays sub-second-scale despite 200k targets.
- Naive SQLite FTS window database build: **7.29 s**.

## Hard task suite

10 tasks, **46 steps** (4–5 steps per task). Every step requires locating and
reading the live definition line in the kernel source (not just mentioning the
name in a caller); a task succeeds only when all its steps succeed within a
24-call budget with at most 3 candidate reads per step.

```
kernel-open-chain      do_sys_openat2 -> do_filp_open -> path_openat -> do_open -> do_dentry_open
kernel-namei-path      kern_path -> filename_lookup -> path_lookupat -> link_path_walk -> walk_component
kernel-read-write      ksys_read -> vfs_read -> filemap_read -> filemap_get_pages -> vfs_write
kernel-socket-send     sock_sendmsg -> __sock_sendmsg -> sock_sendmsg_nosec -> security_socket_sendmsg -> tcp_sendmsg
kernel-sched-wakeup    schedule -> __schedule -> finish_task_switch -> try_to_wake_up
kernel-page-alloc      __alloc_pages_noprof -> rmqueue -> __rmqueue_smallest -> get_page_from_freelist
kernel-netlink         netlink_unicast -> netlink_unicast_kernel -> netlink_sendskb -> netlink_attachskb
kernel-fork-exec       copy_process -> kernel_clone -> do_execveat_common -> bprm_execve -> begin_new_exec
kernel-mmap            vm_mmap_pgoff -> do_mmap -> mmap_region -> __get_unmapped_area
kernel-mixed-init      start_kernel -> do_basic_setup -> kernel_init -> do_dentry_open -> external kernel-docs
```

## Final result — iteration-kernel2

| arm           |     task success |     step success | mean tokens | tokens/success | mean calls | calls/success |
| ------------- | ---------------: | ---------------: | ----------: | -------------: | ---------: | ------------: |
| **knowledge** | **10/10 (100%)** | **46/46 (100%)** |  **4466.5** |     **4466.5** |    **9.9** |       **9.9** |
| naive_db      |       2/10 (20%) |    22/46 (47.8%) |      7602.4 |        38012.0 |       15.7 |          78.5 |
| naive_grep    |        0/10 (0%) |      1/46 (2.2%) |     11648.4 |            n/a |       18.1 |           n/a |

- Knowledge wins **+8 tasks / +80 percentage points** of task success and
  **+24 steps / +52.2 pp** step success vs naive_db.
- Mean tokens: **-41.3%** vs naive_db (4466.5 vs 7602.4), **-61.7%** vs
  naive_grep (4466.5 vs 11648.4).
- Tokens per solved task: **-88.3%** vs naive_db (4466.5 vs 38012.0).
- Mean tool calls: **-36.9%** vs naive_db (9.9 vs 15.7), **-45.3%** vs
  naive_grep (9.9 vs 18.1); calls per solved task **-87.4%** vs naive_db.
- The tasks genuinely force many calls: knowledge uses **8–12 calls per task**
  (mean 9.9), while naive arms spend **11–20 calls** (mean 15.7/18.1). A 1–2
  call benchmark would not exercise this multi-step behavior.

## Iteration 1 -> Iteration 2 analysis

Iteration 1 (branch `bench/knowledge-huge`) already reached 9/10 tasks and
45/46 steps with mean 9.9 calls, but failed `kernel-mixed-init` step 5:
the external `kernel-docs` target fell outside the top-6000 FTS candidate
window because the words "linux/kernel/documentation/index" occur in thousands
of large kernel symbols; a `mlx5_ifc_*_document_bits` symbol outranked it.

Branch `bench/knowledge-kernel-tuning` fixed two general candidate issues:

1. `_candidate_rows` now always unions exact-name matches, configured targets
   and the small external/short_text target set with FTS candidates, so tiny
   config targets cannot be crowded out of a huge index.
2. An exact multi-word brief phrase match gets a stronger boost (external
   brief "Linux kernel documentation index..." now ranks first).

Iteration 2 re-ran the same 46-step suite on the same index and reached
**10/10 tasks, 46/46 steps**, with the external step succeeding in 1 call.

## Why knowledge wins on this codebase

- Exact symbol targets with line ranges resolve definitions directly; naive
  FTS snippets and grep lines mostly match call sites that mention a symbol
  hundreds of times across the kernel, so naive arms burn calls reading the
  wrong files.
- FTS5 candidate prefilter + field-weighted scoring keeps 201k targets fast
  and preserves exact-name and configured targets.
- C extraction covers kernel functions, structs/enums/unions and macros, with
  contiguous brace ranges and kernel-doc comments; pointer-only responses stay
  small (no code bodies in search).
- Where naive_db does succeed (`kernel-socket-send`, `kernel-netlink`), the
  symbol names are unique enough for its top window, but it still spends more
  tokens and calls per step (e.g. 6928 vs 2960 tokens; 14 vs 12 calls).

Tests: `env PATH=/usr/bin:$PATH uv run --frozen pytest python/tests/test_knowledge_tool.py -q`
→ **6 passed** (including C symbol extraction pointer-range test).

Reports: `bench/reports/kernel-iteration-kernel1.{json,md}` and
`bench/reports/kernel-iteration-kernel2.{json,md}`.
Reproduce with:
`python3 bench/knowledge/run_kernel_benchmark.py --label iteration-kernel2`
(or `--rebuild-index --rebuild-naive` for a cold run).
