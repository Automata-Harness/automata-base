---
title: Vault index
visibility: meta
tags: [fixtures, index]
---

# Vault index

The vault's own scaffolding lives in `_meta/`, and its visibility is `meta`
because it is not knowledge about the code: it is a list of the knowledge that
is. An exporter skips this folder.

- [[welcome]] - the ordinary note
- [[wikilinks]] - every link form
- [[callouts]] - block quotes with a type
- [[fences]] - code that is not Markdown
- [[frontmatter-order]] - keys no normaliser would produce
- [[trailing-space]] - whitespace a renderer must not strip
- [[no-final-newline]] - a file that ends mid-line
- [[block-ids]] - anchors and slugs
- [[inline-syntax]] - code spans, escapes and tags
