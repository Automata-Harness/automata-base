//! The language-specific hints: names, signatures, doc comments, visibility,
//! and which captures are symbols at all.
//!
//! Everything here answers a question the query cannot, because the answer is
//! in the shape of the surrounding tree rather than in one node: whether an
//! assignment is a constant or a local, whether an export keyword two levels up
//! makes a declaration public, whether the comments above a definition are its
//! documentation. A query says "this node is a definition"; this module says
//! what kind, how visible, and what it is called.
//!
//! None of it resolves a name to a target. Deciding that `Counter::new` means
//! this `impl` block's `new` is the resolver's job (K3.6); here a qualified name
//! is spelled from the tree the file itself contains.

use tree_sitter::Node;

use crate::replen_graph::{SymbolKind, Visibility};

use crate::replen_extract::language::Language;
use crate::replen_extract::span::Span;

/// The longest signature kept, in bytes.
const SIGNATURE_LIMIT: usize = 200;

/// The node's text.
///
/// `None`-safe: a byte range that is not on a character boundary yields the
/// empty string rather than a panic, because a reader of a file has no business
/// aborting over one.
#[must_use]
pub fn text<'a>(node: &Node, source: &'a str) -> &'a str {
    source.get(node.byte_range()).unwrap_or("")
}

/// The span a node covers.
#[must_use]
pub fn span_of(node: &Node) -> Span {
    Span::new(node.start_byte(), node.end_byte())
}

/// The last segment of a written name: `Counter::new` is `new`, `a.b.c` is `c`.
///
/// Generic arguments are dropped first, so `HashMap<String, u64>` is
/// `HashMap` rather than `HashMap<String, u64>`.
#[must_use]
pub fn simple_name(written: &str) -> String {
    let trimmed = written.trim();
    let cut = trimmed
        .find(['<', '[', '('])
        .map_or(trimmed, |at| &trimmed[..at]);
    let last = cut
        .rsplit("::")
        .next()
        .unwrap_or(cut)
        .rsplit('.')
        .next()
        .unwrap_or(cut);
    last.trim().to_owned()
}

/// The node kinds a declaration's body can have, across the grammars.
///
/// A body is where a signature stops and where a nested definition starts, so
/// both [`signature`] and [`parameters`] need the same list.
const BODY: &[&str] = &[
    "block",
    "declaration_list",
    "field_declaration_list",
    "enum_variant_list",
    "token_tree_pattern",
    "statement_block",
    "compound_statement",
    "class_body",
    "interface_body",
    "enum_body",
    "do_group",
    "object_type",
    "table_constructor",
    "field_initializer_list",
];

/// The declaration text: everything before the body, or the first line.
///
/// A signature is the part of a declaration a reader recognises it by, so the
/// body is cut off where the grammar says it starts, and the result is capped
/// so one very long declaration cannot dominate a golden outline.
#[must_use]
pub fn signature(node: &Node, source: &str) -> Option<String> {
    let full = text(node, source);
    let mut walk = node.walk();
    let body = node
        .children(&mut walk)
        .find(|child| BODY.contains(&child.kind()));
    // A macro rule's body is a grandchild, not a child, so the generic cut
    // cannot find it; the opening brace of the rule list is the same place.
    let head = if node.kind() == "macro_definition" {
        full.find('{').map_or(full, |at| &full[..at])
    } else {
        body.map_or(full, |body| {
            source
                .get(node.start_byte()..body.start_byte())
                .unwrap_or(full)
        })
    };
    let head = head.trim().trim_end_matches(['{', ':']).trim_end();
    if head.is_empty() {
        return None;
    }
    Some(capped(head, SIGNATURE_LIMIT))
}

/// Cut `text` to at most `limit` bytes, on a character boundary.
fn capped(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", text.get(..end).unwrap_or(text))
}

/// The declaration's parameter list, as a key's disambiguator spells it.
///
/// This is the one thing a qualified name cannot say and an identity needs: two
/// overloads of one name have the same qualified name, so a key built from the
/// name alone gives them one row. A SCIP descriptor carries the same information
/// in the same parentheses (`load(int).`), so both tiers know which definition
/// they mean - in spellings that differ, which is why `replen-scip` reconciles them
/// by position and not by text.
///
/// `None` when the declaration has no parameter list at all - a field, a type, a
/// macro - and `Some("")` for a callable that takes nothing, because `f()` and
/// `f(int)` are two definitions and the empty list is one of them.
///
/// The text is taken as written with whitespace runs collapsed. It is *not*
/// truncated: a cut parameter list is exactly the collision this string exists
/// to prevent, and a long key is cheaper than a merged definition.
///
/// It is also not canonicalised. A declaration and its definition that spell
/// their parameters differently - `int f(int)` against `int f(int a)` - yield
/// two keys, and the precise tier is what settles that. Guessing which
/// identifier in `unsigned long` is a name would merge `unsigned long` with
/// `unsigned int`, which is worse than a duplicate row a compiler can correct.
#[must_use]
pub fn parameters(node: &Node, name: &Node, source: &str) -> Option<String> {
    let list = find_parameter_list(node, name)?;
    let raw = text(&list, source);
    let inner = raw
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or(raw);
    Some(collapse_whitespace(inner))
}

/// The parameter list the declarator carrying `name` owns.
///
/// Two walks, because a grammar puts the list in one of two places and neither
/// walk finds both.
///
/// **Up**, from the name to the declaration: this is the one that is right for
/// C++ and Rust, where the list is a child of the declarator the name sits in.
/// It is a walk and not a depth-first descent of the declaration because a
/// declaration's return type can carry a parenthesised function type of its own
/// (`std::function<void(int)> g(double d)`) and a generic bound can carry
/// parentheses too (`fn load<T: Fn(u8)>(a: T)`). In a C++ declaration the return
/// type is the first child, so a depth-first descent meets the return type's
/// argument list before the declarator's and hands back the wrong one: `g(int)`
/// for a function whose parameter is `double d`, which names a declaration that
/// does not exist. The parameter list is a *sibling* of the name, so the nearest
/// ancestor of the name that owns one is the declarator's, by construction
/// rather than by traversal order. The walk stops at `node`, the declaration the
/// name was captured in, so a nested definition never borrows its enclosing
/// function's parameters.
///
/// **Down**, from the declarator to its value: this is the one that is right for
/// a *function-valued variable*, where the list is a descendant of a sibling of
/// the name rather than of an ancestor. `var f = (a: number) => a` is a
/// `variable_declarator` with the name and the arrow function as siblings, and
/// the arrow function's `formal_parameters` hangs off the second; `local f =
/// function(a) end` and `f = lambda a: a` have the same shape one level further
/// down. The upward walk reaches the declaration without passing a list, so
/// without this second walk both declarations of `f` would have no list, share
/// one shape, and collapse into one row - the defect this module exists to
/// prevent, in three of the languages it names.
///
/// The descent starts at the *declarator*, not at the declaration, and that is
/// what keeps it from meeting the return type: a return type is a sibling of the
/// declarator, so it is not in the subtree being searched. The one exception is
/// a grammar where the name is itself a direct child of the declaration (a
/// Python `assignment`), and there is no return type to meet either.
fn find_parameter_list<'tree>(node: &Node<'tree>, name: &Node<'tree>) -> Option<Node<'tree>> {
    let mut current = Some(*name);
    while let Some(ancestor) = current {
        if let Some(list) = owned_list(&ancestor, name) {
            return Some(list);
        }
        if ancestor.id() == node.id() {
            break;
        }
        current = ancestor.parent();
    }
    // Nothing on the way up owned a list. `node` is the last ancestor the loop
    // asked - it is checked before the loop breaks - so the declaration itself
    // has already answered, and there is nothing left to ask. Either the list is
    // in the declarator's value, or there is none.
    value_list(node, name)
}

/// The node kinds that are a function literal, and own their parameter list.
///
/// A whitelist rather than "any node that holds a list", because the general
/// form is wrong: a Rust type item's trait bound (`pub type Load<T: Fn(u8)> =
/// T;`) carries a `parameters` node of its own, and it is a sibling of the name,
/// so a descent from the declaration would find the bound and call it the
/// parameters - the same mistake the upward walk exists to avoid, one node over.
const FUNCTION_VALUES: &[&str] = &[
    "arrow_function",
    "function_expression",
    "function_definition",
    "lambda",
];

/// The parameter list of a function literal the declarator carries as its value.
///
/// The search starts at the declarator that holds the name - the nearest
/// ancestor of the name still inside the declaration - so the name's own branch
/// is skipped and everything else in that declarator is searched in document
/// order. A function literal's list is its first child, so it is found before
/// anything nested inside its body, and bodies are skipped outright so a
/// definition nested in a value can never lend its parameters to the variable.
///
/// When the name is itself a direct child of the declaration - a Python
/// `assignment`, whose name and value are siblings of the assignment - there is
/// no declarator below the declaration to start from, and the declaration is the
/// node whose children are searched. Skipping the name's branch is what makes
/// that the value's list and not the name's.
fn value_list<'tree>(node: &Node<'tree>, name: &Node<'tree>) -> Option<Node<'tree>> {
    let mut declarator = *name;
    while let Some(parent) = declarator.parent() {
        if parent.id() == node.id() {
            break;
        }
        declarator = parent;
    }
    let root = if declarator.id() == name.id() {
        *node
    } else {
        declarator
    };
    first_list(&root, name)
}

/// The first function literal in `node`'s subtree, and its parameter list.
///
/// Only a [`FUNCTION_VALUES`] node can answer: the walk passes through the
/// wrappers a value is spelled with (`expression_list` for Luau) and stops at a
/// body, so the list of a function nested inside the value's own body is never
/// borrowed for the variable.
///
/// It does not require the literal to *be* the value, so `var f = wrap(function
/// (a) {})` records `(a)` for `f`. That is a spurious disambiguator at worst: it
/// can only give a name a second shape, and a name with one shape keeps its key
/// without a list. It can never merge two definitions, which is the failure this
/// module exists to prevent.
fn first_list<'tree>(node: &Node<'tree>, name: &Node<'tree>) -> Option<Node<'tree>> {
    let mut walk = node.walk();
    for child in node.children(&mut walk) {
        if holds(&child, name) || BODY.contains(&child.kind()) {
            continue;
        }
        if FUNCTION_VALUES.contains(&child.kind())
            && let Some(list) = owned_list(&child, name)
        {
            return Some(list);
        }
        if let Some(list) = first_list(&child, name) {
            return Some(list);
        }
    }
    None
}

/// Whether a node's span contains `name`.
fn holds(node: &Node<'_>, name: &Node<'_>) -> bool {
    node.start_byte() <= name.start_byte() && name.end_byte() <= node.end_byte()
}

/// The node kinds that hold a parameter list, across the grammars.
///
/// `lambda_parameters` is Python's, and it is the one spelling that is not
/// parenthesised: a lambda's text is `a, b` rather than `(a, b)`, which
/// [`parameters`] handles by stripping the parentheses when they are there.
const LISTS: &[&str] = &[
    "parameter_list",
    "parameters",
    "formal_parameters",
    "lambda_parameters",
];

/// The first parameter list that is a direct child of `node` and does not hold
/// `name`.
///
/// The second condition is what makes this the *declaration's* list rather than
/// a list the name happens to sit inside: a parameter that is itself a callable
/// owns a list too, and that one belongs to the parameter, not to the
/// declaration being extracted.
fn owned_list<'tree>(node: &Node<'tree>, name: &Node<'tree>) -> Option<Node<'tree>> {
    let mut walk = node.walk();
    node.children(&mut walk)
        .find(|child| LISTS.contains(&child.kind()) && !holds(child, name))
}

/// Whitespace runs collapsed to one space, ends trimmed.
fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<&str>>().join(" ")
}

/// The doc comment above a definition, when the language has one.
#[must_use]
pub fn doc(language: Language, node: &Node, source: &str) -> Option<String> {
    match language {
        Language::Json => None,
        Language::Python => python_doc(node, source),
        _ => preceding_doc(language, node, source),
    }
}

/// Whether a node kind is a comment of some spelling.
fn is_comment(kind: &str) -> bool {
    matches!(
        kind,
        "comment" | "line_comment" | "block_comment" | "doc_comment"
    )
}

/// Whether a comment's text is a doc comment rather than a plain one.
fn is_doc_marker(language: Language, raw: &str) -> bool {
    let raw = raw.trim_start();
    match language {
        // Rust's `//` is a note to the reader, not documentation: only `///`,
        // `//!` and their block spellings attach to an item.
        Language::Rust | Language::Cpp | Language::Glsl | Language::TypeScript => {
            raw.starts_with("///")
                || raw.starts_with("//!")
                || raw.starts_with("/**")
                || raw.starts_with("/*!")
        }
        // Luau's documentation comment is `---`; `--!` is a mode directive.
        Language::Luau => raw.starts_with("---"),
        // A shell script has only `#`; the shebang is not documentation.
        Language::Bash => raw.starts_with('#') && !raw.starts_with("#!"),
        Language::Python | Language::Json => false,
    }
}

/// The contiguous doc comments immediately above a definition.
fn preceding_doc(language: Language, node: &Node, source: &str) -> Option<String> {
    // A declaration wrapped in an `export` or a decorator is still documented
    // by the comment above the wrapper, so start from the outermost wrapper.
    let mut start = *node;
    while start.prev_named_sibling().is_none() {
        match start.parent() {
            Some(parent)
                if matches!(
                    parent.kind(),
                    "export_statement" | "decorated_definition" | "ambient_declaration"
                ) =>
            {
                start = parent;
            }
            _ => break,
        }
    }
    let mut collected: Vec<&str> = Vec::new();
    let mut cursor = start.prev_named_sibling();
    while let Some(sibling) = cursor {
        let kind = sibling.kind();
        // An attribute or a decorator sits between the documentation and the
        // declaration it documents; step over it rather than losing the doc.
        if matches!(
            kind,
            "attribute_item" | "inner_attribute_item" | "decorator"
        ) {
            cursor = sibling.prev_named_sibling();
            continue;
        }
        if !is_comment(kind) {
            break;
        }
        let raw = text(&sibling, source);
        if !is_doc_marker(language, raw) {
            break;
        }
        collected.push(raw);
        cursor = sibling.prev_named_sibling();
    }
    if collected.is_empty() {
        return None;
    }
    collected.reverse();
    let joined = collected.join("\n");
    cleaned_doc(&joined)
}

/// Python's docstring: the first statement of the body, when it is a string.
fn python_doc(node: &Node, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let first = body.named_child(0)?;
    if first.kind() != "expression_statement" {
        return None;
    }
    let string = first.named_child(0)?;
    if string.kind() != "string" {
        return None;
    }
    let raw = text(&string, source);
    let unquoted = raw
        .trim()
        .trim_start_matches('"')
        .trim_start_matches('\'')
        .trim_end_matches('"')
        .trim_end_matches('\'');
    cleaned_doc(unquoted)
}

/// Strip comment markers from each line and trim the result.
fn cleaned_doc(raw: &str) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        let stripped = strip_marker(trimmed);
        // A block comment's closing marker is the last thing on its last line.
        let stripped = stripped.trim_end();
        let stripped = stripped.strip_suffix("*/").unwrap_or(stripped);
        lines.push(stripped.trim_end().to_owned());
    }
    while lines.first().is_some_and(String::is_empty) {
        lines.remove(0);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    if lines.is_empty() {
        return None;
    }
    Some(lines.join("\n"))
}

/// Remove one comment marker from the front of a line.
fn strip_marker(line: &str) -> &str {
    for marker in [
        "///", "//!", "/**", "/*!", "*/", "//", "---", "--!", "--", "#", "*",
    ] {
        if let Some(rest) = line.strip_prefix(marker) {
            return rest.trim_start();
        }
    }
    line
}

/// How widely a symbol can be named, as far as the declaration says.
#[must_use]
pub fn visibility(language: Language, node: &Node, name: &str, source: &str) -> Visibility {
    match language {
        Language::Rust => match child_of_kind(node, "visibility_modifier") {
            Some(modifier) if text(&modifier, source).trim() == "pub" => Visibility::Public,
            Some(_) => {
                // `pub(crate)`, `pub(super)`, `pub(in path)`: named inside
                // the project and not outside it.
                Visibility::Internal
            }
            None => {
                if enclosed_by_function(language, node) {
                    Visibility::Private
                } else {
                    // A private Rust item is visible through its module subtree,
                    // which is what `internal` means here.
                    Visibility::Internal
                }
            }
        },
        Language::Cpp => cpp_visibility(node, source),
        Language::Luau => {
            if luau_is_local(node) {
                Visibility::Private
            } else {
                Visibility::Public
            }
        }
        Language::Python => python_visibility(name),
        Language::TypeScript => typescript_visibility(node, source),
        Language::Bash => {
            if node.kind() == "function_definition" {
                Visibility::Public
            } else {
                Visibility::Internal
            }
        }
        Language::Json | Language::Glsl => Visibility::Public,
    }
}

/// The first direct child of a kind.
fn child_of_kind<'tree>(node: &Node<'tree>, kind: &str) -> Option<Node<'tree>> {
    let mut walk = node.walk();
    node.children(&mut walk).find(|child| child.kind() == kind)
}

/// Whether a function body encloses the node.
fn enclosed_by_function(language: Language, node: &Node) -> bool {
    let kinds = language.function_kinds();
    let mut cursor = node.parent();
    while let Some(parent) = cursor {
        if kinds.contains(&parent.kind()) {
            return true;
        }
        cursor = parent.parent();
    }
    false
}

/// A C++ member's visibility: the last access specifier above it, else the
/// default its class kind implies.
fn cpp_visibility(node: &Node, source: &str) -> Visibility {
    let Some(body) = node.parent() else {
        return Visibility::Public;
    };
    if body.kind() != "field_declaration_list" {
        return Visibility::Public;
    }
    let mut cursor = node.prev_named_sibling();
    while let Some(sibling) = cursor {
        if sibling.kind() == "access_specifier" {
            return match text(&sibling, source).trim().trim_end_matches(':') {
                "public" => Visibility::Public,
                "protected" => Visibility::Internal,
                _ => Visibility::Private,
            };
        }
        cursor = sibling.prev_named_sibling();
    }
    match body.parent().map(|owner| owner.kind()) {
        Some("class_specifier") => Visibility::Private,
        _ => Visibility::Public,
    }
}

/// Whether a Luau declaration is one of the `local` forms.
fn luau_is_local(node: &Node) -> bool {
    let mut current = *node;
    while let Some(parent) = current.parent() {
        match parent.kind() {
            "chunk" => return field_name(&parent, &current) == Some("local_declaration"),
            "block" => return true,
            _ => current = parent,
        }
    }
    false
}

/// The field name a parent gives one of its children.
fn field_name(parent: &Node, child: &Node) -> Option<&'static str> {
    let mut walk = parent.walk();
    for (index, candidate) in parent.children(&mut walk).enumerate() {
        if candidate.id() == child.id() {
            return parent.field_name_for_child(u32::try_from(index).ok()?);
        }
    }
    None
}

/// Python's underscore convention: `_x` is module-private, `__x` is name-mangled,
/// and a dunder is neither.
fn python_visibility(name: &str) -> Visibility {
    if name.starts_with("__") && !name.ends_with("__") {
        Visibility::Private
    } else if name.starts_with('_') && !(name.starts_with("__") && name.ends_with("__")) {
        Visibility::Internal
    } else {
        Visibility::Public
    }
}

/// TypeScript: a member's modifier decides, then `export`, then the class's
/// default of public.
fn typescript_visibility(node: &Node, source: &str) -> Visibility {
    // The modifier comes first: `export` makes the class public, not its
    // private fields.
    if let Some(modifier) = child_of_kind(node, "accessibility_modifier") {
        return match text(&modifier, source).trim() {
            "private" => Visibility::Private,
            "protected" => Visibility::Internal,
            _ => Visibility::Public,
        };
    }
    if has_ancestor(node, "export_statement") {
        return Visibility::Public;
    }
    if has_ancestor(node, "class_body") {
        return Visibility::Public;
    }
    Visibility::Internal
}

/// Whether any ancestor is of `kind`.
fn has_ancestor(node: &Node, kind: &str) -> bool {
    let mut cursor = node.parent();
    while let Some(parent) = cursor {
        if parent.kind() == kind {
            return true;
        }
        cursor = parent.parent();
    }
    false
}

/// What a declaration turned out to be once the test conventions were applied.
///
/// A test is a symbol like any other, so the answer changes the symbol's kind
/// rather than adding a second vocabulary: `SymbolKind::Test` is what the graph
/// reader collects, and the runner is derived from the file's language.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TestMark {
    /// A test case the runner collects.
    Case,
    /// Not a test.
    No,
}

/// Whether a Rust item carries `#[test]` or `#[cfg(test)]`.
///
/// The attributes sit before the item as `attribute_item` siblings, and a
/// non-test attribute between them is stepped over rather than ending the walk:
/// `#[allow(...)] #[test] fn` is one test. A `#[cfg(not(test))]` is not a test
/// attribute, and neither is a helper inside a `#[cfg(test)] mod`: the item has
/// to carry the attribute itself to be a case.
#[must_use]
pub fn rust_test_attribute(node: &Node, source: &str) -> bool {
    let mut cursor = node.prev_named_sibling();
    while let Some(sibling) = cursor {
        if sibling.kind() != "attribute_item" && sibling.kind() != "inner_attribute_item" {
            break;
        }
        if is_test_attribute(text(&sibling, source)) {
            return true;
        }
        cursor = sibling.prev_named_sibling();
    }
    false
}

/// Whether one attribute's text is a test marker.
///
/// Three spellings are a test: `#[test]`, a namespaced one ending in `::test`
/// (`#[tokio::test]`, `#[async_std::test]`), and a `#[cfg(...)]` whose argument
/// names `test` in a positive position. `#[cfg(not(test))]` is excluded because
/// it says the opposite.
fn is_test_attribute(attribute: &str) -> bool {
    let inner = attribute.trim();
    let inner = inner
        .strip_prefix("#[")
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(inner)
        .trim();
    let path = inner.split('(').next().unwrap_or(inner).trim();
    if path == "test" || path.ends_with("::test") {
        return true;
    }
    if path != "cfg" {
        return false;
    }
    let argument = inner.strip_prefix("cfg").unwrap_or(inner).trim();
    let argument = argument
        .trim_start_matches('(')
        .trim_end_matches(')')
        .trim();
    cfg_names_test(argument)
}

/// Whether a `cfg(...)` argument names `test` as one of its predicates.
///
/// A bare predicate (`test`, `all(test, unix)`, `any(unix, test)`) counts; a
/// negated one (`not(test)`) does not, and neither does a feature whose value
/// happens to be the word (`feature = "test"`), because that is a build flag and
/// not the test configuration.
fn cfg_names_test(argument: &str) -> bool {
    let inner = argument.trim();
    if inner.starts_with("not(") {
        return false;
    }
    inner == "test"
        || inner.starts_with("test,")
        || inner.starts_with("test)")
        || inner.contains(", test")
        || inner.contains("(test")
}

/// Whether a path is a module pytest collects tests from.
///
/// The default collection pattern, narrowed to the one that matters: `test_*.py`
/// and `*_test.py`. A `test_*` function in any other file is not a test pytest
/// runs, and marking it one would put a suite row in the graph that no runner
/// would execute.
#[must_use]
pub fn pytest_module(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    // The last dot's suffix is the extension, and splitting rather than using
    // `Path::extension` keeps the exact suffix rule: a file literally called
    // `.py` is collected here just as `ends_with(".py")` collected it before.
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    extension == "py" && (name.starts_with("test_") || name.ends_with("_test.py"))
}

/// Whether a Python function's name is one pytest collects.
#[must_use]
pub fn python_test_name(name: &str) -> bool {
    name.starts_with("test")
}

/// Whether a Python definition is a pytest fixture.
///
/// A fixture is setup, not a case: it is not a `SymbolKind::Test`, and it is the
/// destination of the `fixture` edge a test's parameter draws. The decorator
/// lives on the `decorated_definition` wrapper the grammar puts around the
/// function, so the wrapper is where this looks.
#[must_use]
pub fn python_fixture(node: &Node, source: &str) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    if parent.kind() != "decorated_definition" {
        return false;
    }
    let mut walk = parent.walk();
    parent
        .children(&mut walk)
        .any(|child| child.kind() == "decorator" && is_fixture_decorator(text(&child, source)))
}

/// Whether one decorator's text is `@pytest.fixture`, `@fixture` or a call of
/// one of them.
fn is_fixture_decorator(decorator: &str) -> bool {
    let head = decorator.trim().split('(').next().unwrap_or(decorator);
    head.rsplit(['.', '@'])
        .next()
        .is_some_and(|name| name.trim() == "fixture")
}

/// The names a callable's parameter list binds, as written.
///
/// This is how a pytest fixture is reached: a test asks for it by naming it in
/// its signature, not by calling it. Only Python is read here, because only
/// pytest passes a dependency this way; every other language answers an empty
/// list and draws no fixture edge.
#[must_use]
pub fn parameter_names(node: &Node, name: &Node, source: &str) -> Vec<String> {
    let Some(list) = find_parameter_list(node, name) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    let mut walk = list.walk();
    for child in list.named_children(&mut walk) {
        let found = match child.kind() {
            "identifier" => Some(child),
            "typed_parameter" | "default_parameter" | "typed_default_parameter" => child
                .child_by_field_name("name")
                .or_else(|| child.named_child(0)),
            "list_splat_pattern" | "dictionary_splat_pattern" => child.named_child(0),
            _ => None,
        };
        if let Some(node) = found {
            let written = text(&node, source).trim();
            if !written.is_empty() {
                names.push(written.to_owned());
            }
        }
    }
    names
}

/// A string literal's content, with one pair of quotes removed.
///
/// A Node test is named by a string argument, and the quotes are punctuation
/// rather than part of the name. A template literal and a single-quoted string
/// are stripped the same way.
#[must_use]
pub fn unquote(written: &str) -> &str {
    let trimmed = written.trim();
    for (open, close) in [("\"", "\""), ("'", "'"), ("`", "`")] {
        if let Some(rest) = trimmed.strip_prefix(open)
            && let Some(inner) = rest.strip_suffix(close)
        {
            return inner.trim();
        }
    }
    trimmed
}

/// A name as a symbol is called by: unquoted, reduced to its last segment.
#[must_use]
pub fn clean_name(written: &str) -> String {
    simple_name(unquote(written))
}

/// What a function is, once the test conventions are applied.
///
/// The conventions are the runners' own, kept here because each is a fact about
/// the language rather than about one query: Rust marks a case with an
/// attribute, pytest with a name and a file pattern, and a Node case is a call
/// block the tree walk in `extract` finds.
#[must_use]
pub fn test_mark(
    language: Language,
    path: &str,
    node: &Node,
    name: &str,
    kind: SymbolKind,
    source: &str,
) -> TestMark {
    if !matches!(kind, SymbolKind::Function | SymbolKind::Method) {
        return TestMark::No;
    }
    match language {
        Language::Rust if rust_test_attribute(node, source) => TestMark::Case,
        Language::Python
            if pytest_module(path) && python_test_name(name) && !python_fixture(node, source) =>
        {
            TestMark::Case
        }
        _ => TestMark::No,
    }
}

/// The kind a capture stands for in this language, or `None` when the capture
/// is not a symbol after all.
///
/// This is where a query's coarse answer is refined by the surrounding tree: an
/// assignment is a constant at module scope, a field in a class body and
/// nothing at all inside a function. `node` is the captured declaration and
/// `name` the node the query says the symbol is called by, because some
/// grammars put the surrounding context on one and some on the other.
#[must_use]
pub fn refine_kind(
    language: Language,
    node: &Node,
    name: &Node,
    kind: SymbolKind,
    source: &str,
) -> Option<SymbolKind> {
    match language {
        Language::Python if kind == SymbolKind::Variable => python_kind(node),
        Language::TypeScript if kind == SymbolKind::Variable => typescript_kind(name, source),
        Language::Luau if kind == SymbolKind::Variable => luau_kind(name),
        Language::Bash if kind == SymbolKind::Variable => bash_kind(name),
        Language::Glsl if kind == SymbolKind::Variable => glsl_kind(node),
        _ => Some(kind),
    }
}

/// Python: a module-level assignment is a constant, a class-body one is a field,
/// and anything else is a local.
fn python_kind(node: &Node) -> Option<SymbolKind> {
    let left = node.child_by_field_name("left")?;
    if left.kind() != "identifier" {
        return None;
    }
    let statement = node.parent()?;
    let holder = statement.parent()?;
    match holder.kind() {
        "module" => Some(SymbolKind::Constant),
        "block" if holder.parent().map(|owner| owner.kind()) == Some("class_definition") => {
            Some(SymbolKind::Field)
        }
        _ => None,
    }
}

/// TypeScript: a file-scope `const` is a constant, a file-scope `let` is a
/// variable, and anything inside a function is a local.
fn typescript_kind(node: &Node, source: &str) -> Option<SymbolKind> {
    let declarator = node.parent()?;
    let declaration = declarator.parent()?;
    if declaration.kind() != "lexical_declaration" && declaration.kind() != "variable_declaration" {
        return None;
    }
    let holder = declaration.parent()?;
    let at_file_scope = holder.kind() == "program"
        || (holder.kind() == "export_statement"
            && holder.parent().map(|owner| owner.kind()) == Some("program"));
    if !at_file_scope {
        return None;
    }
    if text(&declaration, source).trim_start().starts_with("const") {
        Some(SymbolKind::Constant)
    } else {
        Some(SymbolKind::Variable)
    }
}

/// Luau: a file-scope local bound to a table is a module, one bound to a
/// literal is a constant, and anything else is a variable.
fn luau_kind(node: &Node) -> Option<SymbolKind> {
    let list = node.parent()?;
    if list.kind() != "variable_list" {
        return None;
    }
    let assignment = list.parent()?;
    let declaration = assignment.parent()?;
    if declaration.kind() != "variable_declaration"
        || declaration.parent().map(|owner| owner.kind()) != Some("chunk")
    {
        return None;
    }
    let value = assignment
        .named_child(1)
        .and_then(|list| list.named_child(0));
    Some(match value.map(|value| value.kind()) {
        Some("table_constructor") => SymbolKind::Module,
        Some("number" | "string" | "true" | "false" | "nil") => SymbolKind::Constant,
        _ => SymbolKind::Variable,
    })
}

/// Bash: a file-scope assignment is a variable; one inside a function is local.
fn bash_kind(node: &Node) -> Option<SymbolKind> {
    let assignment = node.parent()?;
    if assignment.kind() != "variable_assignment" {
        return None;
    }
    match assignment.parent().map(|owner| owner.kind()) {
        Some("program") => Some(SymbolKind::Variable),
        _ => None,
    }
}

/// GLSL: a file-scope declaration is a global; one inside a body is a local.
fn glsl_kind(node: &Node) -> Option<SymbolKind> {
    match node.parent().map(|owner| owner.kind()) {
        Some("translation_unit") => Some(SymbolKind::Variable),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parse a snippet so a test can look at the tree the grammars really build.
    fn parsed(language: Language, source: &str) -> Option<tree_sitter::Tree> {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language.tree_sitter()).ok()?;
        parser.parse(source, None)
    }

    #[test]
    fn a_parameter_list_belongs_to_the_name_that_owns_it() -> Result<(), Box<dyn std::error::Error>>
    {
        // Rust puts a `parameters` node inside a trait bound, so a function
        // with a bound has two of them and only one is the function's.
        let source = "fn load<T: Fn(u8)>(first: T) {}\n";
        let tree = parsed(Language::Rust, source).ok_or("the snippet parses")?;
        let item = tree.root_node().named_child(0).ok_or("a function item")?;
        let name = item.child_by_field_name("name").ok_or("a name")?;
        let list = find_parameter_list(&item, &name).ok_or("the function's list")?;
        assert_eq!(text(&list, source), "(first: T)");

        // And a declaration whose only parentheses are in a bound has no
        // parameter list at all: the bound does not lend it one. This is the
        // case that tells the two walks apart - descending into the
        // declaration in document order finds `(u8)` here and calls it the
        // parameters.
        let source = "pub type Load<T: Fn(u8)> = T;\n";
        let tree = parsed(Language::Rust, source).ok_or("the snippet parses")?;
        let item = tree.root_node().named_child(0).ok_or("a type item")?;
        let name = item.child_by_field_name("name").ok_or("a name")?;
        assert!(
            find_parameter_list(&item, &name).is_none(),
            "a bound's parentheses are not the declaration's parameter list"
        );
        Ok(())
    }

    #[test]
    fn a_return_type_never_supplies_the_parameter_list() -> Result<(), Box<dyn std::error::Error>> {
        // The C++ shape this walk exists for: the return type is the
        // declaration's first child and carries a parameter list of its own.
        let source = "std::function<void(int)> g(double d);\n";
        let tree = parsed(Language::Cpp, source).ok_or("the snippet parses")?;
        let item = tree.root_node().named_child(0).ok_or("a declaration")?;
        let name = item
            .child_by_field_name("declarator")
            .and_then(|declarator| declarator.child_by_field_name("declarator"))
            .ok_or("a name")?;
        let list = find_parameter_list(&item, &name).ok_or("the declarator's list")?;
        assert_eq!(text(&list, source), "(double d)");
        Ok(())
    }

    #[test]
    fn a_function_valued_variable_owns_its_literals_list() -> Result<(), Box<dyn std::error::Error>>
    {
        // The list hangs off a *sibling* of the name here, not off an ancestor,
        // so the upward walk reaches the declaration with nothing and the
        // descent from the declarator is what finds it. Without this walk every
        // declaration of `f` below has no list, they all share one shape, and
        // `overloaded_names` sees one shape and appends nothing.
        //
        // TypeScript: `variable_declaration` > `variable_declarator`, with the
        // name and the arrow function as its fields.
        let source = "var f = (a: number) => a;\n";
        let tree = parsed(Language::TypeScript, source).ok_or("the snippet parses")?;
        let node = tree.root_node().named_child(0).ok_or("a declaration")?;
        let name = node
            .named_child(0)
            .and_then(|declarator| declarator.child_by_field_name("name"))
            .ok_or("a name")?;
        let list = find_parameter_list(&node, &name).ok_or("the arrow function's list")?;
        assert_eq!(text(&list, source), "(a: number)");

        // Luau: `variable_declaration` > `assignment_statement` > the variable
        // list holding the name, and the `function` as the value beside it.
        let source = "local f = function(a) return a end\n";
        let tree = parsed(Language::Luau, source).ok_or("the snippet parses")?;
        let node = tree.root_node().named_child(0).ok_or("a declaration")?;
        let name = node
            .named_child(0)
            .and_then(|assignment| assignment.named_child(0))
            .and_then(|variables| variables.child_by_field_name("name"))
            .ok_or("a name")?;
        let list = find_parameter_list(&node, &name).ok_or("the function's list")?;
        assert_eq!(text(&list, source), "(a)");

        // Python: the `assignment` itself is the declaration, so the name and
        // the lambda are its direct children and there is no declarator below
        // it to start from.
        let source = "f = lambda a: a\n";
        let tree = parsed(Language::Python, source).ok_or("the snippet parses")?;
        let node = tree
            .root_node()
            .named_child(0)
            .and_then(|statement| statement.named_child(0))
            .ok_or("an assignment")?;
        let name = node.child_by_field_name("left").ok_or("a name")?;
        let list = find_parameter_list(&node, &name).ok_or("the lambda's list")?;
        // A lambda's list is not parenthesised, which is why `parameters` strips
        // the parentheses only when they are there.
        assert_eq!(text(&list, source), "a");
        Ok(())
    }

    #[test]
    fn a_rust_test_is_the_attribute_it_carries() -> Result<(), Box<dyn std::error::Error>> {
        // Every snippet is one function item; the attribute sits before it.
        let cases = [
            ("#[test]\nfn a() {}\n", true),
            ("#[cfg(test)]\nfn b() {}\n", true),
            ("#[allow(dead_code)]\n#[test]\nfn c() {}\n", true),
            ("#[tokio::test]\nasync fn d() {}\n", true),
            ("fn e() {}\n", false),
            ("#[cfg(not(test))]\nfn f() {}\n", false),
            ("#[should_panic]\nfn g() {}\n", false),
        ];
        for (source, expected) in cases {
            let tree = parsed(Language::Rust, source).ok_or("the snippet parses")?;
            let mut walk = tree.root_node().walk();
            let item = tree
                .root_node()
                .named_children(&mut walk)
                .find(|node| !node.kind().ends_with("attribute_item"))
                .ok_or("the item under the attributes")?;
            assert_eq!(
                rust_test_attribute(&item, source),
                expected,
                "{source:?} should be test={expected}"
            );
        }

        // A helper inside a `#[cfg(test)] mod` has no attribute of its own: it
        // is compiled only for tests and it is not one.
        let source = "#[cfg(test)]\nmod tests {\n    fn setup() {}\n}\n";
        let tree = parsed(Language::Rust, source).ok_or("the snippet parses")?;
        let module = tree.root_node().named_child(1).ok_or("the module")?;
        let helper = module
            .child_by_field_name("body")
            .and_then(|body| body.named_child(0))
            .ok_or("the helper")?;
        assert!(!rust_test_attribute(&helper, source));
        Ok(())
    }

    #[test]
    fn a_pytest_case_is_a_name_in_a_collected_module() {
        assert!(pytest_module("tests/test_math.py"));
        assert!(pytest_module("src/pkg/math_test.py"));
        assert!(pytest_module("tests/test_.py"));
        assert!(!pytest_module("math.py"));
        assert!(!pytest_module("conftest.py"));
        assert!(!pytest_module("tests/test_math.rs"));
        // The suffix rule is case-sensitive, as the extension table is.
        assert!(!pytest_module("tests/test_math.PY"));

        assert!(python_test_name("test_reads"));
        assert!(python_test_name("test"));
        assert!(!python_test_name("contest"));
        assert!(!python_test_name("helper_test"));
    }

    #[test]
    fn a_pytest_fixture_is_setup_and_not_a_case() -> Result<(), Box<dyn std::error::Error>> {
        let source = "import pytest\n\n\n@pytest.fixture\ndef database():\n    return {}\n";
        let tree = parsed(Language::Python, source).ok_or("the snippet parses")?;
        let decorated = tree
            .root_node()
            .named_child(1)
            .ok_or("the decorated definition")?;
        let function = decorated
            .child_by_field_name("definition")
            .ok_or("the function")?;
        assert!(python_fixture(&function, source));
        assert_eq!(
            test_mark(
                Language::Python,
                "tests/test_db.py",
                &function,
                "database",
                SymbolKind::Function,
                source,
            ),
            TestMark::No
        );

        // A fixture whose name would be collected is still setup: pytest binds
        // it by name and does not run it as a case.
        let source = "import pytest\n\n\n@pytest.fixture\ndef test_database():\n    return {}\n";
        let tree = parsed(Language::Python, source).ok_or("the snippet parses")?;
        let decorated = tree
            .root_node()
            .named_child(1)
            .ok_or("the decorated definition")?;
        let function = decorated
            .child_by_field_name("definition")
            .ok_or("the function")?;
        assert_eq!(
            test_mark(
                Language::Python,
                "tests/test_db.py",
                &function,
                "test_database",
                SymbolKind::Function,
                source,
            ),
            TestMark::No
        );
        Ok(())
    }

    #[test]
    fn a_pytest_case_carries_the_fixtures_it_names() -> Result<(), Box<dyn std::error::Error>> {
        let source = "def test_reads(database, tmp_path, expected={}):\n    pass\n";
        let tree = parsed(Language::Python, source).ok_or("the snippet parses")?;
        let function = tree.root_node().named_child(0).ok_or("the function")?;
        let name = function.child_by_field_name("name").ok_or("a name")?;
        assert_eq!(
            parameter_names(&function, &name, source),
            vec![
                "database".to_owned(),
                "tmp_path".to_owned(),
                "expected".to_owned()
            ]
        );
        assert_eq!(
            test_mark(
                Language::Python,
                "tests/test_db.py",
                &function,
                "test_reads",
                SymbolKind::Function,
                source,
            ),
            TestMark::Case
        );
        Ok(())
    }

    #[test]
    fn a_string_name_loses_its_quotes() {
        assert_eq!(unquote("\"adds two\""), "adds two");
        assert_eq!(unquote("'single'"), "single");
        assert_eq!(unquote("`back`"), "back");
        assert_eq!(unquote("plain"), "plain");
        assert_eq!(clean_name("describe::\"a suite\""), "\"a suite\"");
        assert_eq!(clean_name("\"a suite\""), "a suite");
    }

    #[test]
    fn a_written_name_is_reduced_to_its_last_segment() {
        assert_eq!(simple_name("Counter::new"), "new");
        assert_eq!(simple_name("a.b.c"), "c");
        assert_eq!(simple_name("HashMap<String, u64>"), "HashMap");
        assert_eq!(simple_name("  add  "), "add");
        assert_eq!(simple_name(""), "");
    }

    #[test]
    fn a_signature_is_capped_on_a_boundary() {
        assert_eq!(capped("short", 10), "short");
        let long = "x".repeat(SIGNATURE_LIMIT + 10);
        let cut = capped(&long, SIGNATURE_LIMIT);
        assert_eq!(cut.len(), SIGNATURE_LIMIT + 3);
        assert!(cut.ends_with("..."));
        // A multi-byte character at the boundary is not split.
        let accented = "é".repeat(SIGNATURE_LIMIT);
        let cut = capped(&accented, SIGNATURE_LIMIT - 1);
        assert!(cut.is_char_boundary(cut.len() - 3));
    }

    #[test]
    fn python_visibility_follows_the_underscore_convention() {
        assert_eq!(python_visibility("add"), Visibility::Public);
        assert_eq!(python_visibility("_helper"), Visibility::Internal);
        assert_eq!(python_visibility("__private"), Visibility::Private);
        assert_eq!(python_visibility("__init__"), Visibility::Public);
    }

    #[test]
    fn a_doc_comment_is_stripped_of_its_markers() {
        assert_eq!(
            cleaned_doc("/// A counter.\n/// It counts."),
            Some("A counter.\nIt counts.".to_owned())
        );
        assert_eq!(cleaned_doc("/**\n * One.\n */"), Some("One.".to_owned()));
        assert_eq!(cleaned_doc(""), None);
    }

    #[test]
    fn a_plain_rust_comment_is_not_documentation() {
        assert!(!is_doc_marker(Language::Rust, "// a note"));
        assert!(is_doc_marker(Language::Rust, "/// documentation"));
        assert!(is_doc_marker(Language::Luau, "--- documentation"));
        assert!(!is_doc_marker(Language::Luau, "-- a note"));
        assert!(!is_doc_marker(Language::Bash, "#!/usr/bin/env bash"));
        assert!(is_doc_marker(Language::Bash, "# a note"));
    }
}
