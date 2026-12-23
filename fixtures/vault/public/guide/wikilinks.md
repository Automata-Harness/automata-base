---
title: Every form of a wikilink
visibility: public
tags: [fixtures, links]
---

# Every form of a wikilink

A link to a note by name: [[welcome]].

A link with a display text: [[welcome|the welcome note]].

A link to a heading: [[welcome#What this is]].

A link to a block id in another note: [[block-ids#^first-block]].

A link to a heading in this note: [[#Local heading]].

A link to a block in this note: [[#^local-block]].

An embed, which shows the note rather than naming it: ![[welcome]].

An alias that contains a hash, which is an alias and not an anchor:
[[welcome|a#b]].

An escaped link, which is prose: \[[not a link]].

A code span, which is code and not a link: `[[welcome]]`.

## Local heading

A paragraph that declares a block id, so the local block link above resolves.
^local-block
