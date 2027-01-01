//! The skill documents are claims, so they are parsed here.
//!
//! Two documents make the same claim about the same format: `docs/skills.md`,
//! which an author reads first, and the module documentation of
//! [`replen_base::replen_skills::manifest`], which is where the reader of the crate starts. Both
//! carried a block the parser refused - `pure = true` beside a `[permissions]`
//! table and a `stdio` server, which rules 7 and 8 of the same document forbid -
//! and nothing noticed, because rustdoc does not run `toml` fences and no test
//! read either one. A doc is a claim, and a claim nobody checks is the defect
//! class this repository keeps producing.
//!
//! # Every block says what it is
//!
//! The first version of this test kept the blocks that declared `[skill]` and
//! dropped the rest. That is the same defect one level up: removing `[skill]`
//! from a block made it vanish from the test instead of failing it, and a block
//! the document calls "what an author copies" could lose its declaration and
//! stay green while `replen skills validate` refused the file. A filter that hides
//! is not a check.
//!
//! So a block is classified by a marker on its first line, and there are only
//! two answers:
//!
//! - `# document: <role>` - a whole document. It is parsed exactly as an author
//!   copies it, and `<role>` is a kebab-case name the second test looks it up
//!   by. Roles are unique, so a block inserted above the reference cannot
//!   silently become the reference.
//! - `# fragment: <reason>` - an illustration, not a document. The reason is
//!   printed in the document itself, so the allowlist a reader audits is the
//!   document they are reading.
//!
//! A `toml` block with neither marker fails: it is a block no test would read.
//! A fragment that declares `[skill]` fails too, because that is a document
//! wearing the marker that skips it.
//!
//! # Nothing is rewritten
//!
//! [`parse_block`] writes the block into a directory named after the `name` it
//! declares, so `skill.name` and the directory agree without an edit. It strips
//! nothing: a block that declares `dependencies` is a block that cannot be
//! copied on its own, because no layer installs them, and the test says so
//! rather than deleting the line and passing.

use std::error::Error;

/// The marker a whole document carries on its first line.
const DOCUMENT_MARKER: &str = "# document:";

/// The marker an illustration carries on its first line.
const FRAGMENT_MARKER: &str = "# fragment:";

/// One fenced block, and the heading it sits under.
struct Block {
    /// The last heading before the fence, without its `#` marks.
    heading: String,
    /// What follows the opening fence: `toml`, `python`, or nothing.
    language: String,
    /// Everything between the fences, with its trailing newline.
    body: String,
}

/// What a block's first line says it is.
enum Role {
    /// A whole document, named so a test can look it up.
    Document(String),
    /// An illustration, whose reason is printed in the document beside it.
    Fragment,
}

/// One block that must parse, and the role it is found by.
struct Document {
    /// The kebab-case name after `# document:`.
    role: String,
    /// The heading it sits under, for the failure message.
    heading: String,
    /// The block itself.
    body: String,
}

/// Every fenced block in a Markdown document, in document order.
///
/// A fence that is never closed is an error rather than a block that swallows
/// the rest of the file: a document whose last block is unterminated must fail
/// here, not silently shorten.
fn blocks(document: &str) -> Result<Vec<Block>, String> {
    let mut out = Vec::new();
    let mut heading = String::new();
    let mut lines = document.lines();

    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();

        if let Some(rest) = trimmed.strip_prefix('#') {
            // A heading is `#` marks, one space, then the title. A `#` line
            // without the space is a comment, and a comment is not a heading.
            if let Some(title) = rest.trim_start_matches('#').strip_prefix(' ') {
                title.trim().clone_into(&mut heading);
                continue;
            }
        }

        let Some(info) = trimmed.strip_prefix("```") else {
            continue;
        };
        let language = info.trim().to_owned();

        let mut body = String::new();
        let mut closed = false;
        for line in lines.by_ref() {
            if line.trim_start().starts_with("```") {
                closed = true;
                break;
            }
            body.push_str(line);
            body.push('\n');
        }
        if !closed {
            return Err(format!(
                "the ```{language} block under `## {heading}` is never closed, so the rest of \
                 the document is inside it"
            ));
        }

        out.push(Block {
            heading: heading.clone(),
            language,
            body,
        });
    }

    Ok(out)
}

/// A block is a document when it declares `[skill]`; a fragment is not.
fn is_document(block: &str) -> bool {
    block.lines().any(|line| line.trim() == "[skill]")
}

/// The refusal for a block that does not say what it is.
fn unmarked(block: &Block, what: &str) -> String {
    format!(
        "the ```{} block under `## {}` does not say what it is: {what}.\n  Every `toml` block \
         in this document opens with `# document: <role>` when it is a whole document, or \
         `# fragment: <reason>` when it is an illustration. A block that says nothing is a \
         block no test reads, which is how the reference block disagreed with the parser for a \
         milestone.",
        block.language, block.heading
    )
}

/// What a block declares itself to be, from its first line.
fn role(block: &Block) -> Result<Role, String> {
    let first = block.body.lines().next().unwrap_or_default().trim();

    if let Some(label) = first.strip_prefix(DOCUMENT_MARKER) {
        let label = label.trim();
        if label.is_empty() {
            return Err(unmarked(block, "its `# document:` marker names no role"));
        }
        if !label.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        }) {
            return Err(unmarked(
                block,
                &format!(
                    "`{label}` is not a role; a role is a kebab-case name, and the sentence that \
                     explains the block goes on the lines after it"
                ),
            ));
        }
        return Ok(Role::Document(label.to_owned()));
    }

    if let Some(reason) = first.strip_prefix(FRAGMENT_MARKER) {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(unmarked(
                block,
                "its `# fragment:` marker gives no reason, and a fragment without a reason is a \
                 document hiding from the test",
            ));
        }
        if is_document(&block.body) {
            return Err(unmarked(
                block,
                "it is marked a fragment and declares `[skill]`, so it is a document: mark it \
                 `# document: <role>` and let it be parsed",
            ));
        }
        return Ok(Role::Fragment);
    }

    Err(unmarked(
        block,
        "its first line is neither `# document: <role>` nor `# fragment: <reason>`",
    ))
}

/// The block with its comments removed.
///
/// A comment that *names* a table is not that table, and the reference block's
/// comment says `[permissions]` is mutually exclusive with `pure = true` - which
/// is the rule, written beside the block that obeys it. Matching on the raw text
/// would fail on the explanation.
fn uncommented(block: &str) -> String {
    block
        .lines()
        .map(|line| match line.find('#') {
            // A `#` inside a string is part of the value; none of the document's
            // examples has one, and refusing to guess keeps this honest.
            Some(index) if !line[..index].contains('"') => &line[..index],
            _ => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The blocks that must parse, in document order.
///
/// Every `toml` block is either returned here or marked a fragment with its
/// reason, so no block can be skipped without the document saying so.
fn documents(document: &str) -> Result<Vec<Document>, String> {
    let mut out: Vec<Document> = Vec::new();

    for block in blocks(document)? {
        if block.language != "toml" {
            continue;
        }
        match role(&block)? {
            Role::Document(role) => {
                if let Some(existing) = out.iter().find(|document| document.role == role) {
                    return Err(format!(
                        "two `toml` blocks are both `# document: {role}`; the first is under \
                         `## {}` and the second under `## {}`, and a role names one block so a \
                         test cannot read the wrong one",
                        existing.heading, block.heading
                    ));
                }
                out.push(Document {
                    role,
                    heading: block.heading,
                    body: block.body,
                });
            }
            // A fragment is an illustration, and the reason it is not parsed is
            // printed beside it in the document. Nothing to collect: what
            // matters is that it said so.
            Role::Fragment => {}
        }
    }

    Ok(out)
}

/// One document block, found by the role it declares.
fn named<'a>(documents: &'a [Document], role: &str) -> Result<&'a Document, String> {
    documents
        .iter()
        .find(|document| document.role == role)
        .ok_or_else(|| {
            let found: Vec<&str> = documents
                .iter()
                .map(|document| document.role.as_str())
                .collect();
            format!("the document has no `# document: {role}` block; it has {found:?}")
        })
}

/// The value of `key = "..."` in a block, when the block declares one.
fn declared(block: &str, key: &str) -> Option<String> {
    block.lines().find_map(|line| {
        let rest = line
            .trim()
            .strip_prefix(key)?
            .trim_start()
            .strip_prefix('=')?
            .trim();
        rest.strip_prefix('"')?.split('"').next().map(str::to_owned)
    })
}

/// Parse one document block exactly as an author copies it.
///
/// The block is written verbatim into a directory named after the `name` it
/// declares, and the module it names is written beside it, because
/// `python.module` must resolve to a file inside the skill directory: that is
/// what the document says a skill does, and it is not something a test may fake
/// away. Nothing else is adjusted - a block that needs an edit to parse is a
/// block that will be refused when it is copied.
///
/// `replen_base::replen_testkit::TempDir` is the only way to make a fixture: the tmpdir gate
/// counts uses of the process temporary directory and allows exactly one,
/// inside the helper. This test tripped it on the first run, and then tripped
/// it again by naming the call in a comment - which is the gate doing its job
/// twice.
///
/// The error is a rendered message rather than a `SkillError` because the
/// fixture is gone by the time a caller prints it: what a reader needs is the
/// refusal and the block, and a path to a deleted directory is neither.
fn parse_block(block: &str) -> Result<replen_base::replen_skills::Skill, String> {
    let name = declared(block, "name").ok_or_else(|| {
        format!("the block declares no `name`, so no directory can hold it:\n\n{block}")
    })?;

    let directory = replen_base::replen_testkit::TempDir::new("skills-doc")
        .map_err(|error| error.to_string())?;
    let skill_dir = directory.join(&name);
    std::fs::create_dir_all(&skill_dir).map_err(|error| error.to_string())?;

    let path = skill_dir.join("SKILL.toml");
    std::fs::write(&path, block).map_err(|error| error.to_string())?;

    if let Some(module) = declared(block, "module") {
        let file = skill_dir.join(format!("{}.py", module.replace('.', "/")));
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(&file, "def needs_entry(paths):\n    return {}\n")
            .map_err(|error| error.to_string())?;
    }

    // A `[cleanroom] cassette` is a file the skill ships; the parser resolves
    // it, so a document block that declares one must carry it too.
    if let Some(cassette) = declared(block, "cassette") {
        let file = skill_dir.join(&cassette);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(&file, "{}\n").map_err(|error| error.to_string())?;
    }

    replen_base::replen_skills::parse(&path, replen_base::replen_skills::Layer::Workspace)
        .map_err(|error| format!("{error}\n\n{block}"))
}

/// The `//!` lines of a source file, as the Markdown rustdoc renders.
fn module_doc(source: &str) -> String {
    source
        .lines()
        .take_while(|line| line.starts_with("//!") || line.is_empty())
        .filter_map(|line| line.strip_prefix("//!"))
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn every_toml_block_in_the_skill_document_parses() -> Result<(), Box<dyn Error>> {
    let document = include_str!("fixtures/skills.md");
    let documents = documents(document)?;
    assert!(
        !documents.is_empty(),
        "the document has no `# document:` block, so this test proves nothing"
    );

    for block in &documents {
        if let Err(message) = parse_block(&block.body) {
            return Err(format!(
                "the `# document: {}` block under `## {}` in docs/skills.md does not parse:\n{}",
                block.role, block.heading, message
            )
            .into());
        }

        // A block copied on its own has no layer to install a dependency from,
        // so `replen skills validate` refuses it even though this parse succeeds.
        // The rule lives in the test rather than in a silent `dependencies`
        // filter: a block that declares one is a block that cannot be copied.
        for line in block.body.lines() {
            let line = line.trim_start();
            assert!(
                !line.starts_with("dependencies"),
                "the `# document: {}` block declares `dependencies`, so it is not copyable on \
                 its own: rule 10 refuses a dependency no layer installs. Show the key in a \
                 comment instead.",
                block.role
            );
        }
    }

    Ok(())
}

#[test]
fn the_named_variants_parse_as_separate_documents() -> Result<(), Box<dyn Error>> {
    let document = include_str!("fixtures/skills.md");
    let documents = documents(document)?;

    // The reference block: pure, so it declares no capability at all. Both
    // assertions are about the block as written, not about the parse.
    let reference = &named(&documents, "reference")?.body;
    assert!(
        !uncommented(reference).contains("[permissions]"),
        "a pure skill may not declare [permissions]; the reference must not show them beside \
         `pure = true`"
    );
    assert!(
        !uncommented(reference).contains("[[mcp]]"),
        "a pure skill has no host access, so the reference declares no MCP server"
    );
    let parsed = parse_block(reference)?;
    assert_eq!(
        parsed
            .python()
            .map(replen_base::replen_skills::Python::pure),
        Some(true),
        "the reference block is the pure example"
    );
    assert!(parsed.permissions().is_empty());
    assert_eq!(parsed.mcp().len(), 0);

    // The host variant: not pure, so it declares what it reaches. Rule 8 needs
    // `subprocess = true` for the `stdio` server it also declares, and this is
    // the assertion that holds the two together: flip either one and the parse
    // fails here.
    let host = &named(&documents, "host")?.body;
    let parsed = parse_block(host)?;
    assert_eq!(
        parsed
            .python()
            .map(replen_base::replen_skills::Python::pure),
        Some(false),
        "the host variant is the non-pure example"
    );
    assert!(
        parsed.permissions().subprocess(),
        "a `stdio` server is a process the harness spawns, so the host variant declares \
         `permissions.subprocess = true`"
    );
    assert!(
        parsed.permissions().network(),
        "the host variant also shows the `http` shape, and rule 8 requires \
         `permissions.network = true` for it"
    );
    assert_eq!(
        parsed.permissions().filesystem().len(),
        2,
        "the host variant shows both a read and a write grant"
    );
    // Two tables, because one `[[mcp]]` cannot carry both shapes: `stdio` has a
    // `command` and an `http` server has a `url`, and rule 8 refuses the mix.
    // Both are live keys rather than comments, so an author copying the block
    // can discover `url`, `credential` and `args` from it.
    assert_eq!(parsed.mcp().len(), 2);
    assert_eq!(
        parsed.mcp()[0].transport(),
        replen_base::replen_skills::Transport::Stdio
    );
    assert_eq!(parsed.mcp()[0].command(), Some("obsidian-mcp"));
    assert_eq!(parsed.mcp()[0].args(), ["--vault", "notes"]);
    assert_eq!(
        parsed.mcp()[1].transport(),
        replen_base::replen_skills::Transport::Http
    );
    assert_eq!(
        parsed.mcp()[1].credential(),
        Some("mcp.notes"),
        "the `http` table names its broker key, and never the token"
    );

    // The interactive variant is the one that injects input, so it declares the
    // application set and the cassette that proves it. Both are live keys, so
    // an author copying the block discovers them.
    let interactive = &named(&documents, "interactive")?.body;
    let parsed = parse_block(interactive)?;
    assert_eq!(
        parsed
            .python()
            .map(replen_base::replen_skills::Python::pure),
        Some(false),
        "an adapter reaches the host, so it is not a pure skill"
    );
    assert_eq!(parsed.permissions().ui().len(), 1);
    assert_eq!(parsed.permissions().ui()[0].app(), "fixture");
    assert!(
        parsed.cleanroom().is_some(),
        "a ui.inject grant requires the cassette its clean-room pass replays"
    );

    // The browser variant is the one that reaches the network, so it declares
    // `network = true` and the cassette its clean-room pass replays.
    let browser = &named(&documents, "browser")?.body;
    let parsed = parse_block(browser)?;
    assert_eq!(
        parsed
            .python()
            .map(replen_base::replen_skills::Python::pure),
        Some(false),
        "a browser skill reaches the host, so it is not a pure skill"
    );
    assert!(
        parsed.permissions().network(),
        "a browser skill declares the network it reaches"
    );
    assert!(
        parsed.cleanroom().is_some(),
        "the browser variant carries the cassette its clean-room pass replays"
    );

    // The worked example is the block the document calls "what an author
    // copies", so it is a document too - and it is the one that used to be
    // reachable only by a `contains("pure = true")` search that this very block
    // also matched.
    let example = &named(&documents, "worked-example")?.body;
    let parsed = parse_block(example)?;
    assert_eq!(parsed.name().as_str(), "changelog-guard");
    assert_eq!(
        parsed
            .python()
            .map(replen_base::replen_skills::Python::pure),
        Some(true),
        "the worked example is a pure skill with no permissions"
    );
    assert!(parsed.permissions().is_empty());

    Ok(())
}

#[test]
fn the_manifest_module_example_parses() -> Result<(), Box<dyn Error>> {
    let document = module_doc(include_str!("../src/manifest.rs"));
    let blocks = blocks(&document)?;
    let toml: Vec<&Block> = blocks
        .iter()
        .filter(|block| block.language == "toml")
        .collect();
    assert_eq!(
        toml.len(),
        1,
        "the module documentation shows one `toml` block; found {}",
        toml.len()
    );

    let parsed = parse_block(&toml[0].body)?;
    assert_eq!(
        parsed
            .python()
            .map(replen_base::replen_skills::Python::pure),
        Some(false),
        "the module example is the host shape: `pure = false`, because it declares \
         `[permissions]` and a `stdio` server"
    );
    assert!(
        parsed.permissions().subprocess(),
        "the example declares a `stdio` server, so rule 8 requires `permissions.subprocess = true`"
    );
    assert_eq!(parsed.mcp().len(), 1);
    assert_eq!(
        parsed.mcp()[0].transport(),
        replen_base::replen_skills::Transport::Stdio
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// The classifier, on documents written for it. The test above is only as good
// as the rule that a block cannot be skipped, so the rule has its own cases.
// ---------------------------------------------------------------------------

#[test]
fn a_toml_block_without_a_marker_is_refused() {
    let document = "## Shape\n\n```toml\n[skill]\nname = \"x\"\n```\n";
    let error = documents(document).err().unwrap_or_default();
    assert!(error.contains("does not say what it is"), "{error}");
    assert!(
        error.contains("Shape"),
        "the message names the heading: {error}"
    );
}

#[test]
fn a_fragment_must_give_a_reason_and_must_not_be_a_document() {
    let no_reason = "## Shape\n\n```toml\n# fragment:\nnetwork = false\n```\n";
    let error = documents(no_reason).err().unwrap_or_default();
    assert!(error.contains("gives no reason"), "{error}");

    let document_in_disguise =
        "## Shape\n\n```toml\n# fragment: it looks like a fragment\n[skill]\nname = \"x\"\n```\n";
    let error = documents(document_in_disguise).err().unwrap_or_default();
    assert!(error.contains("so it is a document"), "{error}");

    let fragment = "## Shape\n\n```toml\n# fragment: a permissions table on its own\n\
                    [permissions]\nnetwork = false\n```\n";
    assert!(
        documents(fragment).is_ok(),
        "a fragment with a reason is the allowlist, not an error"
    );
}

#[test]
fn two_blocks_may_not_share_a_role() {
    let document = "## Shape\n\n```toml\n# document: reference\n[skill]\nname = \"x\"\n```\n\n\
                    ## Again\n\n```toml\n# document: reference\n[skill]\nname = \"y\"\n```\n";
    let error = documents(document).err().unwrap_or_default();
    assert!(error.contains("both `# document: reference`"), "{error}");
}

#[test]
fn an_unclosed_fence_is_refused() {
    let document = "## Shape\n\n```toml\n# document: reference\n[skill]\n";
    let error = documents(document).err().unwrap_or_default();
    assert!(error.contains("never closed"), "{error}");
}

#[test]
fn a_role_is_a_name_not_a_sentence() {
    let document = "## Shape\n\n```toml\n# document: the reference block\n[skill]\n```\n";
    let error = documents(document).err().unwrap_or_default();
    assert!(error.contains("is not a role"), "{error}");
}
