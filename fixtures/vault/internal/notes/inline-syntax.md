---
title: Inline syntax
visibility: internal
tags: [fixtures, inline]
---

# Inline syntax

A tag, a nested tag, and a tag that is only digits and so is not a tag: #one
#nested/two #1

A code span with a link in it: `[[welcome]]`, and one with a backtick in it:
``a ` b``.

An escaped bracket pair is prose: \[[welcome]] is not a link, and neither is a
link that never closes: [[unclosed.

A link whose alias contains a hash is a link to `welcome`, displayed as `a#b`:
[[welcome|a#b]].

A tag inside a word is not a tag: a#b.

A link to a heading whose text has punctuation:
[[block-ids#Punctuation: is, tricky!]].
