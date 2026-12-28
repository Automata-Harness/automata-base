---
title: Frontmatter out of order
visibility: internal
tags:
  - fixtures
  - frontmatter
# This comment belongs to `alpha`, and a normalising write keeps it there.
alpha: first
zeta: last
summary: A note whose keys are deliberately not in alphabetical order.
quoted: "a value: with a colon"
counts: [one, two, three]
owner:
  name: fluffy
  role: owner
trailing: a value # with a trailing comment
---

# Frontmatter out of order

The keys above are in an order no normaliser would produce, which is the point:
a parse and a render must give them back in the order they were written, and the
comment must stay where the author put it. Only an explicit normalised write
sorts them, and it carries the comment with `alpha`.

The nested `owner` map is a shape this parser does not model. It is kept as
written and reported as such, because refusing legal YAML would refuse notes a
human can read.
