---
title: Callouts
visibility: public
tags:
  - fixtures
  - callouts
---

# Callouts

A callout is a block quote whose first line names a type. The type is free
text: Obsidian knows a dozen of them, and a note may use one it does not know.

> [!note] A note
> The body of the callout is a block quote one level deeper, so the parser
> reads it at depth one and the renderer never has to re-prefix a line.

> [!warning]- Folded shut
> The minus sign means the callout starts collapsed.

> [!tip]+ Folded open
> The plus sign means it starts expanded.

> [!note]
> A callout with no title at all.

> [!note] A callout holding a fence
> ```rust
> let depth = 1;
> ```
> The fence inside a callout is still a fence.

> [!note] An outer callout
> > [!tip] An inner callout
> > Nested, which is one more level of quote marker and one more level of depth.

A paragraph after the callouts, so the last callout has a boundary.
