// SPDX-License-Identifier: MIT OR Apache-2.0
//! Print CSS custom properties and AST syntax classes for bundled tinty themes.

use replen_base::replen_ui::{SYNTAX_ROLE_NAMES, ThemeCatalog};

fn main() {
    let catalog = ThemeCatalog::bundled();
    for theme in catalog.themes() {
        print!(
            "{}",
            replen_base::replen_ui::tokens::css_custom_properties(theme)
        );
    }
    for theme in catalog.themes() {
        for role in SYNTAX_ROLE_NAMES {
            let style = theme.syntax_style(role);
            let class = role.replace(['.', '-'], "_");
            print!(
                "[data-theme='{}'] .tok-{class} {{ color: {};",
                theme.name, style.fg
            );
            if let Some(bg) = &style.bg {
                print!(" background-color: {bg};");
            }
            if style.bold {
                print!(" font-weight: 700;");
            }
            if style.italic {
                print!(" font-style: italic;");
            }
            if style.underline {
                print!(" text-decoration: underline;");
            }
            if style.dim {
                print!(" opacity: 0.72;");
            }
            if style.reverse {
                print!(
                    " color: {}; background-color: {};",
                    theme.tokens.bg, style.fg
                );
            }
            println!(" }}");
        }
    }
}
