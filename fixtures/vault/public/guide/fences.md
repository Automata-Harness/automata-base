---
title: Fenced code
visibility: public
tags: [fixtures, fences]
---

# Fenced code

A fence with a language. Nothing inside it is Markdown, so the `#` below is a
comment and the brackets are code:

```rust
// # not a tag, and [[not a link]]
fn main() {
    println!("hello");
}
```

A tilde fence with a language and a trailing space on the opening line:

~~~python
# a comment, not a heading
print("hello")
~~~

A fence with no language:

```
plain text
```

A fence whose content ends with whitespace, which is part of the code:

```text
trailing spaces here   
```

A fence indented past the three spaces a fence may have is not a fence at all,
and renders as prose:

    ```sh
    echo hi
    ```
