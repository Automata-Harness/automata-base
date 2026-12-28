---
title: Opening, shown
visibility: internal
---

# Opening, shown

<!-- ai:source symbol=kernel::open -->

```rust
pub fn open(path: &str, retries: u32) -> bool {
    let mut attempts = retries;
    attempts += 1;
```
