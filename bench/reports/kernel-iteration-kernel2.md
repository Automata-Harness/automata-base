# Linux kernel hard benchmark — iteration-kernel2

Curated Linux 6.12 core-kernel workspace: {"index_kinds": {"directory": 681, "external": 1, "file": 13497, "index": 12, "symbol": 187149}, "index_seconds": 5.41, "indexed_files": 13497, "kernel": "linux-6.12", "naive_build_seconds": 7.44, "naive_corpus_files": 13497, "refresh": {"config_targets": 1, "indexed_files": 13497, "ok": true, "removed_files": 0, "revision": 2, "targets": 201340, "unchanged_files": 13497, "updated_files": 0}, "target_count": 201340, "workspace": "/tmp/opencode/linux-kernel-bench"}

Each task has 4-5 steps; every step requires reading the live definition line.
Arms process every step (up to 3 reads per step), budget 24 calls per task.
Tokens = ceil(chars/4) of all tool outputs; calls include search/grep and reads.

## Overall

| arm        | success |   step success | mean tokens | tokens/success | mean calls | calls/success |
| ---------- | ------: | -------------: | ----------: | -------------: | ---------: | ------------: |
| knowledge  |   10/10 | 46/46 (100.0%) |      4466.5 |         4466.5 |        9.9 |           9.9 |
| naive_db   |    2/10 |  22/46 (47.8%) |      7602.4 |        38012.0 |       15.7 |          78.5 |
| naive_grep |    0/10 |    1/46 (2.2%) |     11648.4 |           None |       18.1 |          None |

## Per task

| task                | category     | steps | knowledge success/steps/tokens/calls | naive_db success/steps/tokens/calls | naive_grep success/steps/tokens/calls |
| ------------------- | ------------ | ----- | ------------------------------------ | ----------------------------------- | ------------------------------------- |
| kernel-fork-exec    | chain        | 5     | PASS / 5/5 / 8697 / 10               | FAIL / 2/5 / 7882 / 17              | FAIL / 0/5 / 12304 / 20               |
| kernel-mixed-init   | multi-target | 5     | PASS / 5/5 / 4990 / 9                | FAIL / 1/5 / 7640 / 18              | FAIL / 0/5 / 12719 / 20               |
| kernel-mmap         | multi-target | 4     | PASS / 4/4 / 4053 / 9                | FAIL / 2/4 / 6208 / 13              | FAIL / 0/4 / 10213 / 16               |
| kernel-namei-path   | chain        | 5     | PASS / 5/5 / 3539 / 10               | FAIL / 2/5 / 8186 / 17              | FAIL / 0/5 / 12997 / 20               |
| kernel-netlink      | chain        | 4     | PASS / 4/4 / 2580 / 8                | PASS / 4/4 / 4720 / 11              | FAIL / 0/4 / 8988 / 16                |
| kernel-open-chain   | chain        | 5     | PASS / 5/5 / 4067 / 12               | FAIL / 2/5 / 10535 / 20             | FAIL / 0/5 / 13696 / 20               |
| kernel-page-alloc   | chain        | 4     | PASS / 4/4 / 4193 / 10               | FAIL / 2/4 / 7764 / 14              | FAIL / 1/4 / 8871 / 13                |
| kernel-read-write   | chain        | 5     | PASS / 5/5 / 4218 / 10               | FAIL / 1/5 / 9175 / 19              | FAIL / 0/5 / 12579 / 20               |
| kernel-sched-wakeup | chain        | 4     | PASS / 4/4 / 5368 / 9                | FAIL / 1/4 / 6986 / 14              | FAIL / 0/4 / 10990 / 16               |
| kernel-socket-send  | chain        | 5     | PASS / 5/5 / 2960 / 12               | PASS / 5/5 / 6928 / 14              | FAIL / 0/5 / 13127 / 20               |

## Knowledge vs naive_db

- Task success: knowledge 10/10 vs naive_db 2/10
- Step success: knowledge 46/46 vs naive_db 22/46
- Mean tokens: knowledge 4466.5 vs naive_db 7602.4
- Mean calls: knowledge 9.9 vs naive_db 15.7
- Tokens/success: knowledge 4466.5 vs naive_db 38012.0
- Calls/success: knowledge 9.9 vs naive_db 78.5

## Knowledge vs naive_grep

- Task success: knowledge 10/10 vs naive_grep 0/10
- Step success: knowledge 46/46 vs naive_grep 1/46
- Mean tokens: knowledge 4466.5 vs naive_grep 11648.4
- Mean calls: knowledge 9.9 vs naive_grep 18.1
- Tokens/success: knowledge 4466.5 vs naive_grep None
- Calls/success: knowledge 9.9 vs naive_grep None
