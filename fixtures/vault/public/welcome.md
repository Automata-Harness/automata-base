---
title: Welcome to the vault
visibility: public
tags:
  - fixtures
  - vault
summary: The note every other fixture links to, so the report has something to resolve.
---

# Welcome to the vault

This note exists so the parser has something ordinary to read: a heading, a
paragraph, a link and a tag. It is not a document anyone should edit; the
fixtures are inputs to the round-trip test, and changing one changes what that
test proves.

See [[wikilinks]] for every form a link can take, and [[index]] for the list of
notes. #fixtures

## What this is

A fixture vault: ten notes, each one carrying a shape that a parser which
normalises would damage. The shapes are deliberately awkward - trailing spaces,
a missing final newline, frontmatter keys out of order - because an awkward
input is what separates a parser that slices from one that rebuilds.
