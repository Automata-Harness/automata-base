// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lightweight LaTeX-to-text conversion shared by every UI surface.
//!
//! Terminals and the egui/web surfaces render a linear Unicode approximation
//! of common math constructs. Unsupported commands keep their source text
//! instead of failing.

/// Render a LaTeX math expression as readable Unicode/linear text.
#[must_use]
pub fn render_latex(source: &str) -> String {
    let source = source.trim();
    let source = source
        .strip_prefix("$$")
        .and_then(|rest| rest.strip_suffix("$$"))
        .unwrap_or(source);
    let source = source
        .strip_prefix('$')
        .and_then(|rest| rest.strip_suffix('$'))
        .unwrap_or(source);
    let lines: Vec<String> = source
        .lines()
        .map(|line| {
            let mut parser = Parser::new(line);
            let mut out = String::new();
            parser.render_into(&mut out, BraceStop::End);
            out.split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .collect();
    lines.join("\n").trim().to_owned()
}

/// Replace dollar-delimited inline and display math spans in prose.
#[must_use]
pub fn render_math_in_text(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] != '$' {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        let display = chars.get(index + 1) == Some(&'$');
        let start = index + if display { 2 } else { 1 };
        let mut cursor = start;
        let mut found = None;
        while cursor < chars.len() {
            if chars[cursor] == '$' && (!display || chars.get(cursor + 1) == Some(&'$')) {
                found = Some(cursor);
                break;
            }
            cursor += 1;
        }
        let Some(end) = found else {
            out.push(chars[index]);
            index += 1;
            continue;
        };
        let inner: String = chars[start..end].iter().collect();
        if inner.trim().is_empty() || inner.starts_with(' ') || inner.ends_with(' ') {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        out.push_str(&render_latex(&inner));
        index = end + if display { 2 } else { 1 };
    }
    out
}

struct Parser {
    chars: Vec<char>,
    index: usize,
    depth: usize,
}

impl Parser {
    fn new(source: &str) -> Self {
        Self {
            chars: source.chars().collect(),
            index: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.index).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.index += 1;
        Some(ch)
    }

    fn skip_spaces(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.index += 1;
        }
    }

    fn render_into(&mut self, out: &mut String, stop: BraceStop) {
        if self.depth > 32 {
            while let Some(ch) = self.bump() {
                out.push(ch);
            }
            return;
        }
        self.depth += 1;
        let mut chunks: Vec<String> = Vec::new();
        while let Some(ch) = self.bump() {
            match ch {
                '}' if matches!(stop, BraceStop::Brace) => break,
                '{' => {
                    let mut inner = String::new();
                    self.render_into(&mut inner, BraceStop::Brace);
                    chunks.push(inner);
                }
                '\\' => {
                    let name = self.read_command();
                    let mut rendered = String::new();
                    self.render_command(&name, &mut rendered);
                    chunks.push(rendered);
                }
                '^' | '_' => {
                    let script = self.parse_argument();
                    let position = if ch == '^' {
                        ScriptPosition::Superscript
                    } else {
                        ScriptPosition::Subscript
                    };
                    let rendered =
                        map_script(&script, position).unwrap_or_else(|| format!("{ch}({script})"));
                    if let Some(last) = chunks.last_mut() {
                        last.push_str(&rendered);
                    } else {
                        chunks.push(rendered);
                    }
                }
                '$' | '&' => {}
                '~' => chunks.push(String::from(" ")),
                other => chunks.push(other.to_string()),
            }
        }
        self.depth -= 1;
        for chunk in chunks {
            out.push_str(&chunk);
        }
    }

    fn parse_raw_argument(&mut self) -> String {
        self.skip_spaces();
        if self.peek() != Some('{') {
            return self.bump().map_or_default(String::from);
        }
        self.bump();
        let mut depth = 1usize;
        let mut out = String::new();
        while let Some(ch) = self.bump() {
            match ch {
                '{' => {
                    depth += 1;
                    out.push(ch);
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push(ch);
                }
                _ => out.push(ch),
            }
        }
        out
    }

    fn parse_argument(&mut self) -> String {
        self.skip_spaces();
        match self.peek() {
            Some('{') => {
                self.bump();
                let mut inner = String::new();
                self.render_into(&mut inner, BraceStop::Brace);
                inner
            }
            Some('\\') => {
                self.bump();
                let name = self.read_command();
                let mut inner = String::new();
                self.render_command(&name, &mut inner);
                inner
            }
            Some(_) => self.bump().map_or_default(String::from),
            None => String::new(),
        }
    }

    fn parse_bracket(&mut self) -> Option<String> {
        if self.peek() != Some('[') {
            return None;
        }
        self.bump();
        let mut out = String::new();
        while let Some(ch) = self.bump() {
            if ch == ']' {
                break;
            }
            out.push(ch);
        }
        Some(out)
    }

    fn read_command(&mut self) -> String {
        let mut name = String::new();
        while let Some(ch) = self.peek() {
            if ch.is_ascii_alphabetic() {
                name.push(ch);
                self.index += 1;
            } else {
                break;
            }
        }
        if name.is_empty()
            && let Some(ch) = self.bump()
        {
            name.push(ch);
        }
        name
    }

    fn render_command(&mut self, name: &str, out: &mut String) {
        match name {
            "frac" | "dfrac" | "tfrac" => {
                let numerator = self.parse_argument();
                let denominator = self.parse_argument();
                out.push_str(&fraction_part(&numerator));
                out.push('/');
                out.push_str(&fraction_part(&denominator));
            }
            "sqrt" => {
                let index = self.parse_bracket();
                let body = self.parse_argument();
                if let Some(index) = index {
                    let mapped = map_script(&render_latex(&index), ScriptPosition::Superscript)
                        .unwrap_or_else(|| format!("^({index})"));
                    out.push_str(&mapped);
                }
                out.push('\u{221a}');
                out.push('(');
                out.push_str(&body);
                out.push(')');
            }
            "text" | "textrm" | "textit" | "textbf" | "mathrm" | "mathbf" | "mathit"
            | "mathcal" | "mathbb" | "mathsf" | "mathtt" | "operatorname" => {
                let raw = self.parse_raw_argument();
                if matches!(name, "mathbf" | "textbf" | "mathbb") {
                    out.push_str(&raw.to_uppercase());
                } else {
                    out.push_str(&raw);
                }
            }
            "left" | "right" | "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl"
            | "Bigr" => {
                self.skip_spaces();
                if self.peek() == Some('\\') {
                    self.bump();
                    let delimiter = self.read_command();
                    if let Some(symbol) = latex_symbol(&delimiter) {
                        out.push_str(symbol);
                    }
                } else if let Some(ch) = self.bump()
                    && ch != '.'
                {
                    out.push(ch);
                }
            }
            "limits" | "nolimits" | "displaystyle" | "textstyle" | "scriptstyle" | "!" => {}
            "," | ";" | ":" | " " | ">" => out.push(' '),
            "quad" => out.push_str("  "),
            "qquad" => out.push_str("    "),
            "\\" => out.push('\n'),
            _ => {
                if let Some(symbol) = latex_symbol(name) {
                    out.push_str(symbol);
                    if matches!(
                        name,
                        "sin"
                            | "cos"
                            | "tan"
                            | "log"
                            | "ln"
                            | "exp"
                            | "lim"
                            | "max"
                            | "min"
                            | "det"
                            | "gcd"
                            | "mod"
                    ) {
                        out.push(' ');
                    }
                } else {
                    out.push('\\');
                    out.push_str(name);
                }
            }
        }
    }
}

fn fraction_part(value: &str) -> String {
    let simple = value.chars().count() <= 2
        && value
            .chars()
            .all(|ch| ch.is_alphanumeric() || is_script_char(ch));
    if simple {
        value.to_owned()
    } else {
        format!("({value})")
    }
}

fn is_script_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '+' | '-' | '=' | '(' | ')' | '.')
}

#[derive(Clone, Copy)]
enum BraceStop {
    End,
    Brace,
}

#[derive(Clone, Copy)]
enum ScriptPosition {
    Superscript,
    Subscript,
}

fn map_script(value: &str, position: ScriptPosition) -> Option<String> {
    let mut out = String::new();
    for ch in value.chars() {
        let mapped = match position {
            ScriptPosition::Superscript => match ch {
                '0' => '\u{2070}',
                '1' => '\u{00b9}',
                '2' => '\u{00b2}',
                '3' => '\u{00b3}',
                '4' => '\u{2074}',
                '5' => '\u{2075}',
                '6' => '\u{2076}',
                '7' => '\u{2077}',
                '8' => '\u{2078}',
                '9' => '\u{2079}',
                '+' => '\u{207a}',
                '-' => '\u{207b}',
                '=' => '\u{207c}',
                '(' => '\u{207d}',
                ')' => '\u{207e}',
                'n' => '\u{207f}',
                'i' => '\u{2071}',
                'a' => '\u{1d43}',
                'b' => '\u{1d47}',
                'c' => '\u{1d9c}',
                'd' => '\u{1d48}',
                'e' => '\u{1d49}',
                'f' => '\u{1da0}',
                'g' => '\u{1d4d}',
                'h' => '\u{02b0}',
                'j' => '\u{02b2}',
                'k' => '\u{1d4f}',
                'l' => '\u{02e1}',
                'm' => '\u{1d50}',
                'o' => '\u{1d52}',
                'p' => '\u{1d56}',
                'r' => '\u{02b3}',
                's' => '\u{02e2}',
                't' => '\u{1d57}',
                'u' => '\u{1d58}',
                'v' => '\u{1d5b}',
                'w' => '\u{02b7}',
                'x' => '\u{02e3}',
                'y' => '\u{02b8}',
                'z' => '\u{1dbb}',
                _ => return None,
            },
            ScriptPosition::Subscript => match ch {
                '0' => '\u{2080}',
                '1' => '\u{2081}',
                '2' => '\u{2082}',
                '3' => '\u{2083}',
                '4' => '\u{2084}',
                '5' => '\u{2085}',
                '6' => '\u{2086}',
                '7' => '\u{2087}',
                '8' => '\u{2088}',
                '9' => '\u{2089}',
                '+' => '\u{208a}',
                '-' => '\u{208b}',
                '=' => '\u{208c}',
                '(' => '\u{208d}',
                ')' => '\u{208e}',
                'a' => '\u{2090}',
                'e' => '\u{2091}',
                'h' => '\u{2095}',
                'i' => '\u{1d62}',
                'j' => '\u{2c7c}',
                'k' => '\u{2096}',
                'l' => '\u{2097}',
                'm' => '\u{2098}',
                'n' => '\u{2099}',
                'o' => '\u{2092}',
                'p' => '\u{209a}',
                'r' => '\u{1d63}',
                's' => '\u{209b}',
                't' => '\u{209c}',
                'u' => '\u{1d64}',
                'v' => '\u{1d65}',
                'x' => '\u{2093}',
                _ => return None,
            },
        };
        out.push(mapped);
    }
    (!out.is_empty()).then_some(out)
}

fn latex_greek_symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" => "\u{03b1}",
        "beta" => "\u{03b2}",
        "gamma" => "\u{03b3}",
        "delta" => "\u{03b4}",
        "epsilon" | "varepsilon" => "\u{03b5}",
        "zeta" => "\u{03b6}",
        "eta" => "\u{03b7}",
        "theta" | "vartheta" => "\u{03b8}",
        "iota" => "\u{03b9}",
        "kappa" => "\u{03ba}",
        "lambda" => "\u{03bb}",
        "mu" => "\u{03bc}",
        "nu" => "\u{03bd}",
        "xi" => "\u{03be}",
        "pi" => "\u{03c0}",
        "rho" | "varrho" => "\u{03c1}",
        "sigma" | "varsigma" => "\u{03c3}",
        "tau" => "\u{03c4}",
        "upsilon" => "\u{03c5}",
        "phi" | "varphi" => "\u{03c6}",
        "chi" => "\u{03c7}",
        "psi" => "\u{03c8}",
        "omega" => "\u{03c9}",
        "Gamma" => "\u{0393}",
        "Delta" => "\u{0394}",
        "Theta" => "\u{0398}",
        "Lambda" => "\u{039b}",
        "Xi" => "\u{039e}",
        "Pi" => "\u{03a0}",
        "Sigma" => "\u{03a3}",
        "Upsilon" => "\u{03a5}",
        "Phi" => "\u{03a6}",
        "Psi" => "\u{03a8}",
        "Omega" => "\u{03a9}",
        _ => return None,
    })
}

fn latex_operator_symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "cdot" => "\u{00b7}",
        "times" => "\u{00d7}",
        "div" => "\u{00f7}",
        "pm" => "\u{00b1}",
        "mp" => "\u{2213}",
        "le" | "leq" => "\u{2264}",
        "ge" | "geq" => "\u{2265}",
        "ne" | "neq" => "\u{2260}",
        "approx" => "\u{2248}",
        "equiv" => "\u{2261}",
        "sim" => "\u{223c}",
        "propto" => "\u{221d}",
        "infty" => "\u{221e}",
        "partial" => "\u{2202}",
        "nabla" => "\u{2207}",
        "sum" => "\u{2211}",
        "prod" => "\u{220f}",
        "int" => "\u{222b}",
        "iint" => "\u{222c}",
        "oint" => "\u{222e}",
        "to" | "rightarrow" => "\u{2192}",
        "leftarrow" => "\u{2190}",
        "leftrightarrow" => "\u{2194}",
        "Rightarrow" => "\u{21d2}",
        "Leftarrow" => "\u{21d0}",
        "Leftrightarrow" => "\u{21d4}",
        "mapsto" => "\u{21a6}",
        "in" => "\u{2208}",
        "notin" => "\u{2209}",
        "subset" => "\u{2282}",
        "subseteq" => "\u{2286}",
        "supset" => "\u{2283}",
        "supseteq" => "\u{2287}",
        "cup" => "\u{222a}",
        "cap" => "\u{2229}",
        "forall" => "\u{2200}",
        "exists" => "\u{2203}",
        "emptyset" | "varnothing" => "\u{2205}",
        "neg" | "lnot" => "\u{00ac}",
        "land" | "wedge" => "\u{2227}",
        "lor" | "vee" => "\u{2228}",
        "ldots" | "dots" => "\u{2026}",
        "cdots" => "\u{22ef}",
        "vdots" => "\u{22ee}",
        "ddots" => "\u{22f1}",
        "langle" => "\u{27e8}",
        "rangle" => "\u{27e9}",
        "lvert" | "rvert" | "vert" => "|",
        "lVert" | "rVert" | "Vert" => "\u{2016}",
        "lfloor" => "\u{230a}",
        "rfloor" => "\u{230b}",
        "lceil" => "\u{2308}",
        "rceil" => "\u{2309}",
        _ => return None,
    })
}

fn latex_function_symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "{" => "{",
        "}" => "}",
        "_" => "_",
        "%" => "%",
        "&" => "&",
        "$" => "$",
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "cot" => "cot",
        "sec" => "sec",
        "csc" => "csc",
        "log" => "log",
        "ln" => "ln",
        "exp" => "exp",
        "lim" => "lim",
        "max" => "max",
        "min" => "min",
        "det" => "det",
        "gcd" => "gcd",
        "mod" => "mod",
        _ => return None,
    })
}

fn latex_symbol(name: &str) -> Option<&'static str> {
    latex_greek_symbol(name)
        .or_else(|| latex_operator_symbol(name))
        .or_else(|| latex_function_symbol(name))
}

#[cfg(test)]
mod tests {
    use super::{render_latex, render_math_in_text};

    #[test]
    fn renders_common_latex_to_unicode() {
        assert_eq!(render_latex("\\frac{1}{3}"), "1/3");
        assert_eq!(
            render_latex("\\int_0^1 x^2 \\, dx = \\frac{1}{3}"),
            "\u{222b}\u{2080}\u{00b9} x\u{00b2} dx = 1/3"
        );
        assert_eq!(
            render_latex("\\nabla \\cdot \\mathbf{E} = \\frac{\\rho}{\\varepsilon_0}"),
            "\u{2207} \u{00b7} E = \u{03c1}/\u{03b5}\u{2080}"
        );
        assert_eq!(
            render_latex("\\sqrt{x^2 + y^2}"),
            "\u{221a}(x\u{00b2} + y\u{00b2})"
        );
        assert_eq!(render_latex("\\unknown{abc}"), "\\unknownabc");
    }

    #[test]
    fn renders_math_spans_in_prose() {
        assert_eq!(
            render_math_in_text("value $x^2$ and $$\\frac{1}{2}$$"),
            "value x\u{00b2} and 1/2"
        );
        assert_eq!(render_math_in_text("cost $5"), "cost $5");
    }
}
