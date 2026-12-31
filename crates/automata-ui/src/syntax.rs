// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared language-aware syntax spans for the Web and GUI surfaces.
//!
//! The TUI uses tree-sitter directly; Web and GUI share this compact
//! tokenizer, which assigns the same canonical AST role names so every
//! theme's per-symbol `SyntaxStyle` applies consistently.

/// One highlighted token span with a canonical theme syntax role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSpan {
    pub text: String,
    pub role: String,
}

type Line = Vec<HighlightSpan>;

/// Highlight source into lines of role-tagged spans.
#[must_use]
pub fn highlight(source: &str, language: &str) -> Vec<Line> {
    let lang = language.trim().trim_start_matches('.').to_ascii_lowercase();
    if matches!(lang.as_str(), "md" | "markdown" | "mdx") {
        return highlight_markdown(source);
    }
    highlight_code(source, &lang)
}

fn push_span(lines: &mut [Line], current: &mut String, role: &str) {
    if current.is_empty() {
        return;
    }
    if let Some(line) = lines.last_mut() {
        if let Some(last) = line.last_mut()
            && last.role == role
        {
            last.text.push_str(current);
        } else {
            line.push(HighlightSpan {
                text: std::mem::take(current),
                role: role.to_owned(),
            });
        }
    }
    current.clear();
}

fn push_plain(lines: &mut Vec<Line>, current: &mut String, ch: char) {
    if ch == '\n' {
        push_span(lines, current, "variable");
        lines.push(Vec::new());
    } else {
        current.push(ch);
    }
}

fn is_ident_start(ch: char) -> bool {
    ch.is_alphabetic() || ch == '_'
}

fn is_ident(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn keyword_role(word: &str) -> Option<&'static str> {
    match word {
        "if" | "else" | "elif" | "for" | "while" | "do" | "match" | "case" | "when" | "try"
        | "catch" | "except" | "finally" | "return" | "yield" | "break" | "continue" | "await"
        | "async" | "in" | "of" | "and" | "or" | "not" | "is" | "with" | "as" | "then" | "fi"
        | "done" | "esac" | "raise" | "throw" => Some("keyword.control"),
        "def" | "fn" | "func" | "function" | "lambda" => Some("keyword.function"),
        "class" | "struct" | "enum" | "trait" | "impl" | "interface" | "type" | "typedef"
        | "union" | "namespace" | "module" | "mod" => Some("keyword.type"),
        "const" | "let" | "var" | "val" | "mut" | "static" | "final" | "public" | "private"
        | "protected" | "export" | "import" | "from" | "use" | "pub" | "crate" | "dyn" | "ref"
        | "where" | "extends" | "implements" | "readonly" | "abstract" | "virtual" | "override"
        | "local" | "global" | "nonlocal" | "del" | "new" | "delete" | "sizeof" | "typeof"
        | "instanceof" | "void" | "include" | "template" | "typename" => Some("keyword"),
        "true" | "false" | "null" | "nil" | "none" | "None" | "True" | "False" => {
            Some("constant.builtin")
        }
        "self" | "this" | "super" | "cls" => Some("special"),
        _ => None,
    }
}

fn is_type_word(word: &str) -> bool {
    matches!(
        word,
        "int"
            | "float"
            | "double"
            | "char"
            | "bool"
            | "str"
            | "string"
            | "bytes"
            | "list"
            | "dict"
            | "tuple"
            | "set"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "usize"
            | "isize"
            | "f32"
            | "f64"
            | "boolean"
            | "any"
            | "unknown"
            | "never"
    )
}

fn consume_line_comment(
    chars: &[char],
    index: usize,
    lines: &mut [Line],
    current: &mut String,
) -> usize {
    let mut end = index;
    while end < chars.len() && chars[end] != '\n' {
        end += 1;
    }
    let text: String = chars[index..end].iter().collect();
    push_span(lines, current, "comment");
    current.push_str(&text);
    push_span(lines, current, "comment");
    end
}

fn consume_block_comment(
    chars: &[char],
    index: usize,
    lines: &mut [Line],
    current: &mut String,
) -> usize {
    let start = index;
    let mut end = index + 2;
    while end + 1 < chars.len() && !(chars[end] == '*' && chars[end + 1] == '/') {
        end += 1;
    }
    end = (end + 2).min(chars.len());
    let text: String = chars[start..end].iter().collect();
    push_span(lines, current, "comment");
    current.push_str(&text);
    push_span(lines, current, "comment");
    end
}

fn consume_string(chars: &[char], index: usize, lines: &mut [Line], current: &mut String) -> usize {
    let quote = chars[index];
    let start = index;
    let mut end = index + 1;
    let mut escaped = false;
    while end < chars.len() {
        let c = chars[end];
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == quote {
            end += 1;
            break;
        }
        end += 1;
    }
    let text: String = chars[start..end].iter().collect();
    let role = if quote == '`' {
        "string.regex"
    } else {
        "string"
    };
    push_span(lines, current, role);
    current.push_str(&text);
    push_span(lines, current, role);
    end
}

fn consume_number(chars: &[char], index: usize, lines: &mut [Line], current: &mut String) -> usize {
    let start = index;
    let mut end = index;
    let mut float = false;
    while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
        end += 1;
    }
    if end < chars.len()
        && chars[end] == '.'
        && chars.get(end + 1).is_some_and(char::is_ascii_digit)
    {
        float = true;
        end += 1;
        while end < chars.len() && chars[end].is_ascii_digit() {
            end += 1;
        }
    }
    let text: String = chars[start..end].iter().collect();
    let role = if float { "number.float" } else { "number" };
    push_span(lines, current, role);
    current.push_str(&text);
    push_span(lines, current, role);
    end
}

#[derive(Clone, Copy)]
enum IdentifierContext {
    Code,
    Decorator,
}

fn consume_identifier(
    chars: &[char],
    index: usize,
    lines: &mut [Line],
    current: &mut String,
    definition_role: &mut Option<&'static str>,
    context: IdentifierContext,
) -> usize {
    let start = index;
    let mut end = index + 1;
    while end < chars.len() && is_ident(chars[end]) {
        end += 1;
    }
    let word: String = chars[start..end].iter().collect();
    let mut look = end;
    while look < chars.len() && chars[look].is_whitespace() {
        look += 1;
    }
    let prev_non_space = chars[..start]
        .iter()
        .rev()
        .find(|c| !c.is_whitespace())
        .copied();
    let role = if matches!(context, IdentifierContext::Decorator) {
        "decorator"
    } else if let Some(keyword) = keyword_role(&word) {
        keyword
    } else if let Some(definition) = definition_role.take() {
        definition
    } else if is_type_word(&word) {
        "type.builtin"
    } else if prev_non_space == Some('.') {
        "variable.member"
    } else if chars.get(look) == Some(&'(') {
        "function.call"
    } else if word
        .chars()
        .all(|c| c.is_uppercase() || c == '_' || c.is_ascii_digit())
        && word.len() > 1
    {
        "constant"
    } else {
        "variable"
    };
    if role == "keyword.function" {
        *definition_role = Some("function.definition");
    } else if role == "keyword.type" {
        *definition_role = Some("type.definition");
    }
    push_span(lines, current, role);
    current.push_str(&word);
    push_span(lines, current, role);
    end
}

fn consume_operator(
    chars: &[char],
    index: usize,
    lines: &mut [Line],
    current: &mut String,
) -> usize {
    let start = index;
    let mut end = index;
    while end < chars.len() && "+-*/%=<>!&|^~?".contains(chars[end]) {
        end += 1;
    }
    let text: String = chars[start..end].iter().collect();
    push_span(lines, current, "operator");
    current.push_str(&text);
    push_span(lines, current, "operator");
    end
}

fn consume_punctuation(ch: char, lines: &mut [Line], current: &mut String) {
    let role = if "()[]{}".contains(ch) {
        "delimiter"
    } else {
        "punctuation"
    };
    push_span(lines, current, role);
    current.push(ch);
    push_span(lines, current, role);
}

fn highlight_code(source: &str, _language: &str) -> Vec<Line> {
    let chars: Vec<char> = source.chars().collect();
    let mut lines: Vec<Line> = vec![Vec::new()];
    let mut current = String::new();
    let mut index = 0usize;
    let mut definition_role: Option<&'static str> = None;
    let mut in_decorator = false;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();
        if ch == '\n' {
            definition_role = None;
            in_decorator = false;
            push_plain(&mut lines, &mut current, ch);
            index += 1;
            continue;
        }
        if (ch == '/' && next == Some('/')) || ch == '#' {
            index = consume_line_comment(&chars, index, &mut lines, &mut current);
            continue;
        }
        if ch == '/' && next == Some('*') {
            index = consume_block_comment(&chars, index, &mut lines, &mut current);
            continue;
        }
        if ch == '@' {
            in_decorator = true;
            push_span(&mut lines, &mut current, "attribute");
            current.push(ch);
            push_span(&mut lines, &mut current, "attribute");
            index += 1;
            continue;
        }
        if matches!(ch, '"' | '\'' | '`') {
            index = consume_string(&chars, index, &mut lines, &mut current);
            continue;
        }
        if ch.is_ascii_digit() {
            index = consume_number(&chars, index, &mut lines, &mut current);
            continue;
        }
        if is_ident_start(ch) {
            index = consume_identifier(
                &chars,
                index,
                &mut lines,
                &mut current,
                &mut definition_role,
                if in_decorator {
                    IdentifierContext::Decorator
                } else {
                    IdentifierContext::Code
                },
            );
            continue;
        }
        if "+-*/%=<>!&|^~?".contains(ch) {
            index = consume_operator(&chars, index, &mut lines, &mut current);
            continue;
        }
        if "()[]{}.,;:".contains(ch) {
            consume_punctuation(ch, &mut lines, &mut current);
            index += 1;
            continue;
        }
        push_plain(&mut lines, &mut current, ch);
        index += 1;
    }
    push_span(&mut lines, &mut current, "variable");
    lines
}

fn highlight_markdown(source: &str) -> Vec<Line> {
    source
        .split('\n')
        .map(|line| {
            let trimmed = line.trim_start();
            let role = if trimmed.starts_with('#') {
                "markup.heading"
            } else if trimmed.starts_with('>') {
                "markup.quote"
            } else if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
                "markup.list"
            } else if line.contains('`') {
                "markup.code"
            } else {
                "markup"
            };
            vec![HighlightSpan {
                text: line.to_owned(),
                role: role.to_owned(),
            }]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::highlight;

    #[test]
    fn highlights_symbol_roles_for_language_spans() {
        let lines = highlight(
            "def build(x: int):\n    return parse(x.foo) + 1.5\n",
            "python",
        );
        let roles: Vec<&str> = lines
            .iter()
            .flat_map(|line| line.iter().map(|span| span.role.as_str()))
            .collect();
        assert!(roles.contains(&"keyword.function"));
        assert!(roles.contains(&"function.definition"));
        assert!(roles.contains(&"type.builtin"));
        assert!(roles.contains(&"function.call"));
        assert!(roles.contains(&"variable.member"));
        assert!(roles.contains(&"number.float"));
    }

    #[test]
    fn highlights_decorators_comments_and_markdown() {
        let roles: Vec<String> = highlight("@route\ndef f():\n    # note\n", "python")
            .iter()
            .flat_map(|line| line.iter().map(|span| span.role.clone()))
            .collect();
        assert!(roles.iter().any(|role| role == "attribute"));
        assert!(roles.iter().any(|role| role == "comment"));
        let markdown = highlight("# Title\n> quote\n- item\n", "markdown");
        assert_eq!(markdown[0][0].role, "markup.heading");
        assert_eq!(markdown[1][0].role, "markup.quote");
    }
}
