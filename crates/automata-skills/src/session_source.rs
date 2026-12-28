//! Reading one cell's Python: what it imports, what it defines, and the names
//! its bodies take from outside themselves.
//!
//! # Why the syntax is read here rather than in the kernel
//!
//! The obvious place to introspect a cell is the process that ran it:
//! `inspect.getsource`, `getclosurevars`, a `sys.monitoring` call hook. That
//! process is gone by the time anyone asks. A session outlives the kernel that
//! served it, and what survives is the log, so the record of what a session
//! defined has to be a function of the log's bytes and nothing else. This
//! module is that function: it reads the Python the model sent, with the same
//! grammar the code graph uses (`tree-sitter-python`, pinned in the workspace),
//! and derives the facts from the text.
//!
//! Two consequences are worth stating because they are limits, not choices:
//!
//! - **A free variable is a syntactic fact here.** `getclosurevars` answers the
//!   same question about a live function object, and it also reports the values
//!   it found. This module reports the names and never the values, because the
//!   values are the session's state and the log does not hold them. The set is
//!   the identifiers a body reads, minus its parameters, minus the names it
//!   binds itself, minus the builtins.
//! - **It is an approximation and it is labelled as one.** A name bound by an
//!   `import` inside a body, or leaked by a comprehension, can be reported as
//!   free when a running interpreter would not call it that. The error is in
//!   the direction that costs least: a name reported that is really local is a
//!   reason to look, and a name hidden that is really free is a closure nobody
//!   sees.
//!
//! # What is not read
//!
//! A syntax error is not a failure. tree-sitter parses anything, so a cell with
//! an unclosed bracket still yields every definition before the break and a
//! count of the error nodes. Only a parser that cannot be built at all - an ABI
//! mismatch, which would be a build defect - produces no result, and that is
//! counted rather than guessed at.

use std::collections::BTreeSet;

use tree_sitter::{Node, Parser};

use super::Effect;

/// The callables that reach the host or the interpreter rather than the cell's
/// own data.
///
/// A closed list, deliberately: `open`, `print`, `input`, `eval`, `exec`,
/// `compile`, `__import__`, `breakpoint` and `exit` are the names that leave the
/// cell's own objects behind. A call to anything else is judged by what the
/// callable reads, not by what it is called, so an unlisted name cannot be
/// classified as a side effect on the strength of its spelling alone.
const HOST: [&str; 9] = [
    "__import__",
    "breakpoint",
    "compile",
    "eval",
    "exec",
    "exit",
    "input",
    "open",
    "print",
];

/// The names Python provides before a module binds anything.
///
/// A builtin is not a variable, so it is not a free variable. The list is the
/// builtin namespace of the 3.14 kernel plus the exception classes a cell
/// raises and catches, which is the part of it a helper's body actually names.
const BUILTINS: [&str; 149] = [
    "ArithmeticError",
    "AssertionError",
    "AttributeError",
    "BaseException",
    "BaseExceptionGroup",
    "BlockingIOError",
    "BrokenPipeError",
    "BufferError",
    "BytesWarning",
    "ChildProcessError",
    "ConnectionAbortedError",
    "ConnectionError",
    "ConnectionRefusedError",
    "ConnectionResetError",
    "DeprecationWarning",
    "EOFError",
    "Ellipsis",
    "EncodingWarning",
    "EnvironmentError",
    "Exception",
    "ExceptionGroup",
    "False",
    "FileExistsError",
    "FileNotFoundError",
    "FloatingPointError",
    "FutureWarning",
    "GeneratorExit",
    "IOError",
    "ImportError",
    "ImportWarning",
    "IndentationError",
    "IndexError",
    "InterruptedError",
    "IsADirectoryError",
    "KeyError",
    "KeyboardInterrupt",
    "LookupError",
    "MemoryError",
    "ModuleNotFoundError",
    "NameError",
    "None",
    "NotADirectoryError",
    "NotImplemented",
    "NotImplementedError",
    "OSError",
    "OverflowError",
    "PendingDeprecationWarning",
    "PermissionError",
    "ProcessLookupError",
    "RecursionError",
    "ReferenceError",
    "ResourceWarning",
    "RuntimeError",
    "RuntimeWarning",
    "StopAsyncIteration",
    "StopIteration",
    "SyntaxError",
    "SyntaxWarning",
    "SystemError",
    "SystemExit",
    "TabError",
    "TimeoutError",
    "True",
    "TypeError",
    "UnboundLocalError",
    "UnicodeDecodeError",
    "UnicodeEncodeError",
    "UnicodeError",
    "UnicodeTranslateError",
    "UnicodeWarning",
    "UserWarning",
    "ValueError",
    "Warning",
    "ZeroDivisionError",
    "__build_class__",
    "__debug__",
    "__doc__",
    "__import__",
    "__name__",
    "abs",
    "aiter",
    "all",
    "anext",
    "any",
    "ascii",
    "bin",
    "bool",
    "breakpoint",
    "bytearray",
    "bytes",
    "callable",
    "chr",
    "classmethod",
    "compile",
    "complex",
    "delattr",
    "dict",
    "dir",
    "divmod",
    "enumerate",
    "eval",
    "exec",
    "filter",
    "float",
    "format",
    "frozenset",
    "getattr",
    "globals",
    "hasattr",
    "hash",
    "help",
    "hex",
    "id",
    "input",
    "int",
    "isinstance",
    "issubclass",
    "iter",
    "len",
    "list",
    "locals",
    "map",
    "max",
    "memoryview",
    "min",
    "next",
    "object",
    "oct",
    "open",
    "ord",
    "pow",
    "print",
    "property",
    "range",
    "repr",
    "reversed",
    "round",
    "set",
    "setattr",
    "slice",
    "sorted",
    "staticmethod",
    "str",
    "sum",
    "super",
    "tuple",
    "type",
    "vars",
    "zip",
];

/// One cell's Python, read.
pub struct Parsed {
    /// The modules the cell imported, as written: `os.path` stays `os.path`.
    pub(crate) imports: Vec<String>,
    /// The functions the cell defined at module level, in source order.
    pub(crate) definitions: Vec<Definition>,
    /// The names the cell bound at module level, sorted.
    pub(crate) bound: Vec<String>,
    /// Every call site in the cell, in source order.
    pub(crate) calls: Vec<CallSite>,
    /// How many `ERROR` and missing nodes the parse produced.
    pub(crate) syntax_errors: u64,
}

/// One function a cell defined.
pub struct Definition {
    pub(crate) name: String,
    /// The parameter list and the return annotation, as one line.
    pub(crate) signature: String,
    pub(crate) docstring: Option<String>,
    /// `["x: int", "-> str"]`, in parameter order.
    pub(crate) annotations: Vec<String>,
    /// The first line of the definition inside the cell, 1-based.
    pub(crate) first_line: u64,
    /// The last line, 1-based and inclusive.
    pub(crate) last_line: u64,
    /// The names the body reads from outside itself, sorted.
    pub(crate) free: Vec<String>,
    pub(crate) effect: Effect,
}

/// One call site: the name it was written with and the line it is on.
///
/// A site is where the source calls, not a time the callable ran. A call inside
/// a loop is one entry here however many times the loop iterates, because the
/// tree holds one `call` node; the fold inherits that limit and reports it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CallSite {
    pub(crate) name: String,
    /// 1-based, inside the cell.
    pub(crate) line: u64,
}

/// Read one cell's source.
///
/// Returns `None` only when no parser could be built: a cell with syntax errors
/// is a cell with syntax errors, not a cell that could not be read.
pub fn read(code: &str) -> Option<Parsed> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(code, None)?;
    let root = tree.root_node();

    let mut imports = BTreeSet::new();
    let mut bound = BTreeSet::new();
    let mut definitions = Vec::new();
    module_items(root, code, &mut imports, &mut bound, &mut definitions);

    let mut calls = Vec::new();
    collect_calls(root, code, &mut calls);

    Some(Parsed {
        imports: imports.into_iter().collect(),
        bound: bound.into_iter().collect(),
        definitions,
        calls,
        syntax_errors: count_errors(root),
    })
}

/// The text a node covers.
fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source.get(node.byte_range()).unwrap_or("")
}

/// The 1-based line a node starts on.
fn line_of(node: Node<'_>) -> u64 {
    node.start_position().row.saturating_add(1) as u64
}

/// The first segment of a dotted module name: `os.path` is `os`.
fn head_of(module: &str) -> &str {
    module.split('.').next().unwrap_or(module)
}

/// Collapse a run of whitespace, so a signature is one line.
fn one_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The text of a node, when it is not empty.
fn text_of(node: Node<'_>, source: &str) -> Option<String> {
    let written = text(node, source).trim();
    if written.is_empty() {
        None
    } else {
        Some(written.to_owned())
    }
}

/// Walk the module's statements for definitions, imports and bindings.
///
/// The walk follows `if`, `try`, `for`, `while`, `with` and `match` because a
/// definition under one of them is still a module-level definition, and a cell
/// that guards an import behind `try` is the common case rather than the odd
/// one. It stops at a `class` body, whose members are not the session's
/// callables.
fn module_items(
    node: Node<'_>,
    source: &str,
    imports: &mut BTreeSet<String>,
    bound: &mut BTreeSet<String>,
    definitions: &mut Vec<Definition>,
) {
    let mut walk = node.walk();
    for child in node.named_children(&mut walk) {
        match child.kind() {
            "import_statement" | "import_from_statement" => {
                record_import(child, source, imports, bound);
            }
            "function_definition" => define(child, source, imports, bound, definitions),
            "decorated_definition" => match child.child_by_field_name("definition") {
                Some(inner) if inner.kind() == "function_definition" => {
                    define(inner, source, imports, bound, definitions);
                }
                Some(inner) => {
                    if let Some(name) = child_name(inner, source) {
                        let _ = bound.insert(name);
                    }
                }
                None => {}
            },
            "class_definition" => {
                if let Some(name) = child_name(child, source) {
                    let _ = bound.insert(name);
                }
            }
            "expression_statement" => {
                // `x = 1`, `x += 1` and `x: int = 1` all sit inside one.
                if let Some(inner) = child.named_child(0)
                    && matches!(inner.kind(), "assignment" | "augmented_assignment")
                    && let Some(left) = inner.child_by_field_name("left")
                {
                    targets(left, source, bound);
                }
            }
            "if_statement" | "try_statement" | "for_statement" | "while_statement"
            | "with_statement" | "match_statement" => {
                // A module-level `for` binds its target at module level.
                if child.kind() == "for_statement"
                    && let Some(left) = child.child_by_field_name("left")
                {
                    targets(left, source, bound);
                }
                module_items(child, source, imports, bound, definitions);
            }
            _ => {}
        }
    }
}

/// Record one `import` or `from ... import`.
fn record_import(
    node: Node<'_>,
    source: &str,
    imports: &mut BTreeSet<String>,
    bound: &mut BTreeSet<String>,
) {
    let from = node.kind() == "import_from_statement";
    let module = node.child_by_field_name("module_name");
    if let Some(module) = module
        && let Some(written) = text_of(module, source)
    {
        let _ = imports.insert(written);
    }
    let mut walk = node.walk();
    for child in node.named_children(&mut walk) {
        if let Some(module) = module
            && child.id() == module.id()
        {
            continue;
        }
        match child.kind() {
            // `from a.b import c` binds `c`; `import a.b` binds `a`.
            "dotted_name" => {
                if let Some(written) = text_of(child, source) {
                    if from {
                        if let Some(last) = written.rsplit('.').next() {
                            let _ = bound.insert(last.to_owned());
                        }
                    } else {
                        let _ = imports.insert(written.clone());
                        let _ = bound.insert(head_of(&written).to_owned());
                    }
                }
            }
            "aliased_import" => {
                if let Some(name) = child.child_by_field_name("name")
                    && let Some(written) = text_of(name, source)
                    && !from
                {
                    let _ = imports.insert(written);
                }
                if let Some(alias) = child.child_by_field_name("alias")
                    && let Some(written) = text_of(alias, source)
                {
                    let _ = bound.insert(written);
                }
            }
            "identifier" => {
                if let Some(written) = text_of(child, source) {
                    let _ = bound.insert(written);
                }
            }
            _ => {}
        }
    }
}

/// The name a definition node declares.
fn child_name(node: Node<'_>, source: &str) -> Option<String> {
    node.child_by_field_name("name")
        .and_then(|name| text_of(name, source))
}

/// The first identifier under a node.
///
/// The grammar spells a typed parameter as `name ':' type` without a `name`
/// field, so `child_by_field_name("name")` finds nothing there and the
/// identifier is the first named child instead.
fn first_identifier(node: Node<'_>, source: &str) -> Option<String> {
    let mut walk = node.walk();
    node.named_children(&mut walk)
        .find(|child| child.kind() == "identifier")
        .and_then(|child| text_of(child, source))
}

/// Record one function definition.
fn define(
    node: Node<'_>,
    source: &str,
    imports: &BTreeSet<String>,
    bound: &mut BTreeSet<String>,
    definitions: &mut Vec<Definition>,
) {
    // A definition with a syntax error inside it has no signature anyone can
    // trust, and the cell already reports how many errors it has. Listing it
    // would put a name in the pane that cannot be distilled and cannot be
    // explained.
    if node.has_error() {
        return;
    }
    let Some(name) = child_name(node, source) else {
        return;
    };
    let _ = bound.insert(name.clone());

    let parameters = node.child_by_field_name("parameters");
    let body = node.child_by_field_name("body");
    let return_type = node.child_by_field_name("return_type");

    let mut reads = BTreeSet::new();
    if let Some(body) = body {
        reads_of(body, source, &mut reads);
    }
    if let Some(parameters) = parameters {
        annotation_reads(parameters, source, &mut reads);
    }
    if let Some(return_type) = return_type {
        reads_of(return_type, source, &mut reads);
    }

    let mut local = BTreeSet::new();
    if let Some(body) = body {
        locals_of(body, source, &mut local);
    }
    if let Some(parameters) = parameters {
        parameter_names(parameters, source, &mut local);
    }

    let free: Vec<String> = reads
        .into_iter()
        .filter(|name| !local.contains(name) && !is_builtin(name))
        .collect();

    let mut calls = Vec::new();
    if let Some(body) = body {
        collect_calls(body, source, &mut calls);
    }

    definitions.push(Definition {
        signature: signature_of(parameters, return_type, source),
        docstring: docstring_of(body, source),
        annotations: annotations_of(parameters, return_type, source),
        first_line: line_of(node),
        last_line: node.end_position().row.saturating_add(1) as u64,
        effect: classify(imports, &calls, &free),
        name,
        free,
    });
}

/// The parameter list and return annotation, as one line.
fn signature_of(
    parameters: Option<Node<'_>>,
    return_type: Option<Node<'_>>,
    source: &str,
) -> String {
    let mut signature = parameters.map_or_else(
        || String::from("()"),
        |parameters| one_line(text(parameters, source)),
    );
    if let Some(return_type) = return_type {
        signature.push_str(" -> ");
        signature.push_str(&one_line(text(return_type, source)));
    }
    signature
}

/// The docstring, when the body's first statement is a string.
fn docstring_of(body: Option<Node<'_>>, source: &str) -> Option<String> {
    let first = body?.named_child(0)?;
    if first.kind() != "expression_statement" {
        return None;
    }
    let string = first.named_child(0)?;
    if string.kind() != "string" {
        return None;
    }
    let raw = text(string, source).trim();
    // Strip a string prefix (`r`, `b`, `f`) before the quotes.
    let raw = raw.trim_start_matches(['r', 'b', 'u', 'f', 'R', 'B', 'U', 'F']);
    let unquoted = raw
        .trim_start_matches('"')
        .trim_start_matches('\'')
        .trim_end_matches('"')
        .trim_end_matches('\'');
    let cleaned = unquoted.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_owned())
    }
}

/// `["x: int", "-> str"]`, in parameter order.
fn annotations_of(
    parameters: Option<Node<'_>>,
    return_type: Option<Node<'_>>,
    source: &str,
) -> Vec<String> {
    let mut annotations = Vec::new();
    if let Some(parameters) = parameters {
        let mut walk = parameters.walk();
        for child in parameters.named_children(&mut walk) {
            if !matches!(child.kind(), "typed_parameter" | "typed_default_parameter") {
                continue;
            }
            let name = child
                .child_by_field_name("name")
                .and_then(|name| text_of(name, source))
                .or_else(|| first_identifier(child, source));
            let kind = child
                .child_by_field_name("type")
                .and_then(|kind| text_of(kind, source));
            if let (Some(name), Some(kind)) = (name, kind) {
                annotations.push(format!("{name}: {}", one_line(&kind)));
            }
        }
    }
    if let Some(return_type) = return_type
        && let Some(written) = text_of(return_type, source)
    {
        annotations.push(format!("-> {}", one_line(&written)));
    }
    annotations
}

/// The parameter names a definition binds.
fn parameter_names(node: Node<'_>, source: &str, out: &mut BTreeSet<String>) {
    let mut walk = node.walk();
    for child in node.named_children(&mut walk) {
        match child.kind() {
            "identifier" => {
                if let Some(written) = text_of(child, source) {
                    let _ = out.insert(written);
                }
            }
            "default_parameter"
            | "typed_parameter"
            | "typed_default_parameter"
            | "list_splat_pattern"
            | "dictionary_splat_pattern" => {
                let name = child
                    .child_by_field_name("name")
                    .and_then(|name| text_of(name, source))
                    .or_else(|| first_identifier(child, source));
                if let Some(name) = name {
                    let _ = out.insert(name);
                }
            }
            _ => parameter_names(child, source, out),
        }
    }
}

/// The type names a parameter list mentions.
fn annotation_reads(node: Node<'_>, source: &str, out: &mut BTreeSet<String>) {
    let mut walk = node.walk();
    for child in node.named_children(&mut walk) {
        if let Some(kind) = child.child_by_field_name("type") {
            reads_of(kind, source, out);
        }
        if child.kind() != "identifier" {
            annotation_reads(child, source, out);
        }
    }
}

/// The names a body reads.
///
/// Three shapes are not reads and are skipped: a parameter list (those are
/// bindings), an attribute's name (`a.b` reads `a`, not `b`) and a keyword
/// argument's name (`f(x=1)` reads nothing by that spelling).
fn reads_of(node: Node<'_>, source: &str, out: &mut BTreeSet<String>) {
    match node.kind() {
        "parameters" | "lambda_parameters" => return,
        "attribute" => {
            if let Some(object) = node.child_by_field_name("object") {
                reads_of(object, source, out);
            }
            return;
        }
        "keyword_argument" => {
            if let Some(value) = node.child_by_field_name("value") {
                reads_of(value, source, out);
            }
            return;
        }
        "identifier" => {
            if let Some(written) = text_of(node, source) {
                let _ = out.insert(written);
            }
            return;
        }
        // A `global` or `nonlocal` declaration says the name is *not* local, so
        // naming it is the read this body makes of it.
        "global_statement" | "nonlocal_statement" => {
            identifiers_of(node, source, out);
            return;
        }
        _ => {}
    }
    let mut walk = node.walk();
    for child in node.named_children(&mut walk) {
        reads_of(child, source, out);
    }
}

/// The names a body binds itself.
fn locals_of(node: Node<'_>, source: &str, out: &mut BTreeSet<String>) {
    match node.kind() {
        "assignment" | "augmented_assignment" | "for_statement" | "for_in_clause" => {
            if let Some(left) = node.child_by_field_name("left") {
                targets(left, source, out);
            }
        }
        "named_expression" | "function_definition" | "class_definition" => {
            if let Some(name) = node.child_by_field_name("name") {
                targets(name, source, out);
            }
        }
        // `except Kind as e` binds `e` and reads `Kind`; the alias is the last
        // child when the grammar spells it as a bare identifier.
        "except_clause" => {
            let count = node.named_child_count();
            if let Some(last) = count.checked_sub(1).and_then(|at| node.named_child(at))
                && last.kind() == "identifier"
            {
                targets(last, source, out);
            }
        }
        "as_pattern" | "as_pattern_target" => {
            if let Some(alias) = node.child_by_field_name("alias") {
                identifiers_of(alias, source, out);
            } else {
                identifiers_of(node, source, out);
            }
        }
        "global_statement" | "nonlocal_statement" => return,
        _ => {}
    }
    let mut walk = node.walk();
    for child in node.named_children(&mut walk) {
        locals_of(child, source, out);
    }
}

/// The names an assignment target binds.
///
/// An assignment into an object - `a[0] = 1`, `a.b = 1` - binds nothing: it
/// reads `a`, and the read is what `reads_of` records.
fn targets(node: Node<'_>, source: &str, out: &mut BTreeSet<String>) {
    match node.kind() {
        "identifier" => {
            if let Some(written) = text_of(node, source) {
                let _ = out.insert(written);
            }
        }
        "pattern_list"
        | "tuple_pattern"
        | "list_pattern"
        | "tuple"
        | "list"
        | "parenthesized_expression"
        | "expression_list" => {
            let mut walk = node.walk();
            for child in node.named_children(&mut walk) {
                targets(child, source, out);
            }
        }
        "splat_pattern" | "list_splat_pattern" | "dictionary_splat_pattern" => {
            if let Some(inner) = node.named_child(0) {
                targets(inner, source, out);
            }
        }
        _ => {}
    }
}

/// Every identifier under a node.
fn identifiers_of(node: Node<'_>, source: &str, out: &mut BTreeSet<String>) {
    if node.kind() == "identifier"
        && let Some(written) = text_of(node, source)
    {
        let _ = out.insert(written);
        return;
    }
    let mut walk = node.walk();
    for child in node.named_children(&mut walk) {
        identifiers_of(child, source, out);
    }
}

/// Every call site under a node.
///
/// One entry per `call` node, so the count is sites and not executions: a loop
/// body contributes one, whatever its trip count.
fn collect_calls(node: Node<'_>, source: &str, out: &mut Vec<CallSite>) {
    if node.kind() == "call"
        && let Some(function) = node.child_by_field_name("function")
    {
        let name = call_name(function, source);
        if !name.is_empty() {
            out.push(CallSite {
                name,
                line: line_of(node),
            });
        }
    }
    let mut walk = node.walk();
    for child in node.named_children(&mut walk) {
        collect_calls(child, source, out);
    }
}

/// The name a call is written with, or the empty string for a computed callee.
fn call_name(function: Node<'_>, source: &str) -> String {
    match function.kind() {
        "identifier" | "attribute" => one_line(text(function, source)),
        _ => String::new(),
    }
}

/// How many `ERROR` and missing nodes the parse produced.
fn count_errors(node: Node<'_>) -> u64 {
    if node.is_error() || node.is_missing() {
        return 1;
    }
    let mut total = 0_u64;
    let mut walk = node.walk();
    for child in node.children(&mut walk) {
        total = total.saturating_add(count_errors(child));
    }
    total
}

/// Whether a name is one Python provides.
fn is_builtin(name: &str) -> bool {
    BUILTINS.contains(&name)
}

/// What a definition does with the world outside its own arguments.
fn classify(imports: &BTreeSet<String>, calls: &[CallSite], free: &[String]) -> Effect {
    let reaches_host = calls.iter().any(|call| {
        let head = head_of(&call.name);
        HOST.contains(&head)
            || (call.name.contains('.') && imports.iter().any(|module| head_of(module) == head))
    });
    if reaches_host {
        Effect::Host
    } else if free.is_empty() {
        Effect::Pure
    } else {
        Effect::Session
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read a cell that must parse.
    fn parsed(code: &str) -> Parsed {
        read(code).unwrap_or_else(|| panic!("the parser must be buildable"))
    }

    #[test]
    fn defs_a_builtin_is_not_a_free_variable() {
        let read = parsed("def width(values):\n    return len(values) + LIMIT\n");
        let definition = &read.definitions[0];
        assert_eq!(
            definition.free,
            ["LIMIT"],
            "`len` is a builtin and `values` is a parameter"
        );
    }

    #[test]
    fn defs_a_bound_name_is_not_free() {
        let read = parsed(
            "def total(values):\n    running = 0\n    for value in values:\n        running += value\n    return running\n",
        );
        assert!(
            read.definitions[0].free.is_empty(),
            "a local is not a free variable: {:?}",
            read.definitions[0].free
        );
    }

    #[test]
    fn defs_an_attribute_reads_its_object_only() {
        // `PATH` is a module-level name and `strip` is the attribute's name;
        // only the first is a read.
        let read = parsed("PATH = \"/tmp\"\n\ndef cleaned():\n    return PATH.strip()\n");
        assert_eq!(read.definitions[0].free, ["PATH"]);
        assert!(!read.definitions[0].free.contains(&String::from("strip")));
    }

    #[test]
    fn defs_a_call_through_an_import_reaches_the_host() {
        let read = parsed("import os\n\ndef listing(path):\n    return os.listdir(path)\n");
        assert_eq!(read.imports, ["os"]);
        assert_eq!(read.definitions[0].effect, Effect::Host);
        assert_eq!(read.definitions[0].free, ["os"]);
    }

    #[test]
    fn defs_the_same_source_reads_the_same_twice() {
        let code = "def one(value):\n    return value\n";
        let first = parsed(code);
        let second = parsed(code);
        assert_eq!(first.definitions.len(), second.definitions.len());
        assert_eq!(first.definitions[0].name, second.definitions[0].name);
        assert_eq!(first.definitions[0].free, second.definitions[0].free);
        assert_eq!(first.bound, second.bound);
        assert_eq!(first.calls.len(), second.calls.len());
    }
}
