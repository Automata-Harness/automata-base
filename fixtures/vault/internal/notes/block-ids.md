---
title: Block ids and heading slugs
visibility: internal
tags: [fixtures, anchors]
---

# Block ids and heading slugs

A paragraph can declare a block id on its last line, which is what
`[[note#^first-block]]` resolves to. ^first-block

A second paragraph, with a second id, so a link has a choice. ^second-block

## Notes

## Notes

Two headings with the same text cannot share an anchor, so the second one is
`notes-1`. The numbering is in document order, which is the only order there is.

## Punctuation: is, tricky!

The anchor of this heading is `punctuation-is-tricky`, because runs of anything
that is not a letter or a digit collapse to one dash.

## Use `code` in a heading

Backticks are not letters either, so the anchor is `use-code-in-a-heading`.
