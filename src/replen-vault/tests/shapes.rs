//! What the parser reads out of the fixtures, shape by shape.
//!
//! The round-trip tests prove the bytes survive. These prove the parser
//! *understood* them: a parser that returns every line as prose round-trips
//! perfectly and is useless. Each assertion names one of the shapes the item
//! asked for - aliases, heading anchors, block anchors, embeds, tags, callout
//! kinds, fence languages, stable slugs, block ids, frontmatter value shapes -
//! so a regression says which shape broke rather than "the parser changed".

#[path = "common/shapes.rs"]
mod common;

use std::error::Error;

use replen_base::replen_vault::parse::{Block, Document, Inline, Value, Wikilink};
use replen_base::replen_vault::{Note, Vault};

/// Read one fixture note.
fn note(name: &str) -> Result<Note, Box<dyn Error>> {
    let vault = Vault::open(&common::fixture_vault())?;
    Ok(vault.read(&replen_base::replen_vault::NotePath::parse(name)?)?)
}

/// Every link and embed in a document, in order.
fn links(document: &Document) -> Vec<Wikilink> {
    document
        .inlines()
        .into_iter()
        .filter_map(|site| site.link().cloned())
        .collect()
}

/// One link's parts, as the test compares them.
type Shape<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);

#[test]
fn wikilinks_are_read_in_every_form() -> Result<(), Box<dyn Error>> {
    let document = note("public/guide/wikilinks.md")?;
    let found = links(document.document());

    let shapes: Vec<Shape<'_>> = found
        .iter()
        .map(|link| (link.target(), link.heading(), link.block(), link.alias()))
        .collect();

    assert_eq!(
        shapes,
        vec![
            ("welcome", None, None, None),
            ("welcome", None, None, Some("the welcome note")),
            ("welcome", Some("What this is"), None, None),
            ("block-ids", None, Some("first-block"), None),
            ("", Some("Local heading"), None, None),
            ("", None, Some("local-block"), None),
            ("welcome", None, None, None),
            ("welcome", None, None, Some("a#b")),
        ],
        "the link forms changed"
    );

    // The seventh link is the embed; the eighth is not.
    let embeds: Vec<&Wikilink> = document
        .document()
        .inlines()
        .into_iter()
        .filter_map(|site| match &site.inline {
            Inline::Embed(link) => Some(link),
            _ => None,
        })
        .collect();
    assert_eq!(embeds.len(), 1);
    assert_eq!(embeds[0].target(), "welcome");

    Ok(())
}

#[test]
fn an_escaped_link_and_a_link_in_a_code_span_are_not_links() -> Result<(), Box<dyn Error>> {
    let document = note("public/guide/wikilinks.md")?;
    let rendered: Vec<String> = links(document.document())
        .iter()
        .map(Wikilink::render)
        .collect();
    assert!(
        !rendered.contains(&String::from("[[not a link]]")),
        "an escaped link was parsed: {rendered:?}"
    );

    let codes: Vec<&str> = document
        .document()
        .inlines()
        .into_iter()
        .filter_map(|site| match &site.inline {
            Inline::Code(raw) => Some(raw.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(codes, vec!["`[[welcome]]`"]);

    Ok(())
}

#[test]
fn callouts_carry_their_kind_title_fold_and_nesting() -> Result<(), Box<dyn Error>> {
    let document = note("public/guide/callouts.md")?;

    let mut callouts = Vec::new();
    for block in document.document().blocks() {
        if let Block::Callout(callout) = block {
            callouts.push((
                callout.kind.clone(),
                callout.title.clone(),
                callout.fold,
                callout.children.len(),
            ));
        }
    }

    assert_eq!(
        callouts,
        vec![
            (String::from("note"), String::from("A note"), None, 1),
            (
                String::from("warning"),
                String::from("Folded shut"),
                Some('-'),
                1
            ),
            (
                String::from("tip"),
                String::from("Folded open"),
                Some('+'),
                1
            ),
            (String::from("note"), String::new(), None, 1),
            (
                String::from("note"),
                String::from("A callout holding a fence"),
                None,
                2
            ),
            (
                String::from("note"),
                String::from("An outer callout"),
                None,
                1
            ),
        ]
    );

    // The last one nests a tip inside a note.
    let outer = document
        .document()
        .blocks()
        .iter()
        .filter_map(Block::callout);
    let nested: Vec<String> = outer
        .flat_map(|callout| callout.children.iter())
        .filter_map(Block::callout)
        .map(|callout| callout.kind.clone())
        .collect();
    assert_eq!(nested, vec![String::from("tip")]);

    Ok(())
}

#[test]
fn a_fence_inside_a_callout_is_a_fence() -> Result<(), Box<dyn Error>> {
    let document = note("public/guide/callouts.md")?;
    let languages: Vec<Option<String>> = document
        .document()
        .blocks()
        .iter()
        .filter_map(Block::callout)
        .flat_map(|callout| callout.children.iter())
        .filter_map(Block::fence)
        .map(|fence| fence.language.clone())
        .collect();
    assert_eq!(languages, vec![Some(String::from("rust"))]);
    Ok(())
}

#[test]
fn fences_are_read_with_their_language_and_never_scanned_for_markdown() -> Result<(), Box<dyn Error>>
{
    let document = note("public/guide/fences.md")?;

    let fences: Vec<(Option<String>, usize, bool)> = document
        .document()
        .blocks()
        .iter()
        .filter_map(Block::fence)
        .map(|fence| {
            (
                fence.language.clone(),
                fence.content.len(),
                fence.is_closed(),
            )
        })
        .collect();
    assert_eq!(
        fences,
        vec![
            (Some(String::from("rust")), 4, true),
            (Some(String::from("python")), 2, true),
            (None, 1, true),
            (Some(String::from("text")), 1, true),
        ]
    );

    // `# not a tag` and `[[not a link]]` are inside the first fence, so neither
    // was scanned.
    assert!(
        document.document().tags().is_empty(),
        "a tag was read out of a fence: {:?}",
        document.document().tags()
    );
    let found = links(document.document());
    let targets: Vec<&str> = found.iter().map(Wikilink::target).collect();
    assert!(
        !targets.contains(&"not a link"),
        "a link was read out of a fence: {targets:?}"
    );

    Ok(())
}

#[test]
fn headings_get_stable_unique_slugs() -> Result<(), Box<dyn Error>> {
    let document = note("internal/notes/block-ids.md")?;
    let slugs: Vec<&str> = document
        .document()
        .headings()
        .iter()
        .map(|heading| heading.slug.as_str())
        .collect();
    assert_eq!(
        slugs,
        vec![
            "block-ids-and-heading-slugs",
            "notes",
            "notes-1",
            "punctuation-is-tricky",
            "use-code-in-a-heading",
        ]
    );

    let levels: Vec<u8> = document
        .document()
        .headings()
        .iter()
        .map(|heading| heading.level)
        .collect();
    assert_eq!(levels, vec![1, 2, 2, 2, 2]);

    Ok(())
}

#[test]
fn block_ids_are_read_off_paragraphs() -> Result<(), Box<dyn Error>> {
    let document = note("internal/notes/block-ids.md")?;
    let ids: Vec<&str> = document
        .document()
        .block_ids()
        .iter()
        .map(|id| id.id.as_str())
        .collect();
    assert_eq!(ids, vec!["first-block", "second-block"]);
    Ok(())
}

#[test]
fn inline_tags_are_read_and_non_tags_are_not() -> Result<(), Box<dyn Error>> {
    let document = note("internal/notes/inline-syntax.md")?;
    assert_eq!(document.document().tags(), vec!["one", "nested/two"]);

    let welcome = note("public/welcome.md")?;
    assert_eq!(welcome.document().tags(), vec!["fixtures"]);
    Ok(())
}

#[test]
fn frontmatter_keeps_its_order_and_reports_what_it_models() -> Result<(), Box<dyn Error>> {
    let document = note("internal/notes/frontmatter-order.md")?;
    let frontmatter = document
        .document()
        .frontmatter()
        .ok_or("the fixture has frontmatter")?;

    let keys: Vec<&str> = frontmatter.keys().collect();
    assert_eq!(
        keys,
        vec![
            "title",
            "visibility",
            "tags",
            "alpha",
            "zeta",
            "summary",
            "quoted",
            "counts",
            "owner",
            "trailing",
        ]
    );

    assert_eq!(frontmatter.scalar("visibility"), Some("internal"));
    assert_eq!(frontmatter.list("tags"), vec!["fixtures", "frontmatter"]);
    assert_eq!(frontmatter.list("counts"), vec!["one", "two", "three"]);
    assert_eq!(
        frontmatter.scalar("quoted"),
        Some("a value: with a colon"),
        "the quotes are part of the syntax, not of the value"
    );
    assert_eq!(
        frontmatter.scalar("trailing"),
        Some("a value"),
        "a trailing comment is not part of the value"
    );

    let owner = frontmatter.get("owner").ok_or("owner is declared")?.value();
    assert_eq!(owner, &Value::Other, "a nested map is kept, not modelled");

    Ok(())
}

#[test]
fn a_note_without_a_final_newline_says_so() -> Result<(), Box<dyn Error>> {
    let document = note("internal/notes/no-final-newline.md")?;
    assert!(!document.source().ends_with('\n'));
    assert!(document.render().ends_with("nobody made."));
    Ok(())
}

#[test]
fn a_note_that_holds_only_a_heading_is_still_a_document() -> Result<(), Box<dyn Error>> {
    let parsed = Document::parse("# Only\n")?;
    assert_eq!(parsed.headings().len(), 1);
    assert_eq!(parsed.render(), "# Only\n");
    Ok(())
}
