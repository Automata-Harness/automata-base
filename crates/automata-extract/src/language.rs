//! The languages this build extracts, and the grammar version behind each.
//!
//! # The grammar is part of the answer
//!
//! A tree-sitter grammar decides which node kinds exist, so a grammar bump
//! changes what the extractor can see and therefore changes every golden
//! outline in `tests/golden/`. That is why each grammar is pinned to an exact
//! version in `Cargo.toml` and its version is recorded here, in code:
//! [`Language::grammar`] is the table a reader consults, and
//! `tests/versions.rs` holds that table to `Cargo.lock` and to the ABI the
//! compiled grammar reports. A bump that forgets one of the three fails a test
//! rather than quietly producing a different outline.
//!
//! # The ABI, not the crate version, is what must line up
//!
//! A grammar crate exposes a `LanguageFn` and depends on `tree-sitter-language`
//! rather than on `tree-sitter`, so any `tree-sitter` release whose compatible
//! ABI range covers the grammar's ABI can load it. `tree-sitter` 0.25 accepts
//! ABI 13 through 15, which covers all eight grammars below; a newer
//! `tree-sitter` narrows that range and would refuse the four ABI 14 grammars.
//! The recorded [`Grammar::abi`] is checked against
//! [`tree_sitter::Language::abi_version`] at test time for exactly this reason.
//!
//! # Languages, in the order they were built
//!
//! Rust, C++, Luau, Python, TypeScript, Bash, JSON, GLSL. Every one of the
//! eight has a grammar crate and a query file; none is a hand-written parser,
//! because a hand-written parser for Rust would be a second, worse
//! implementation of something the ecosystem already has.

use tree_sitter::Language as TsLanguage;

/// The `tree-sitter` release this build compiles against.
pub const TREE_SITTER_VERSION: &str = "0.25.10";

/// The ABI range that `tree-sitter` release accepts.
pub const TREE_SITTER_ABI: (usize, usize) = (13, 15);

/// One grammar: which crate, which version, which ABI it was generated for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Grammar {
    /// The crate the grammar comes from.
    pub crate_name: &'static str,
    /// The exact version pinned in `Cargo.toml`.
    pub crate_version: &'static str,
    /// The ABI the compiled grammar reports.
    pub abi: usize,
}

/// A language the approximate tier extracts.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Language {
    /// Rust.
    Rust,
    /// C++, which also reads C.
    Cpp,
    /// Luau, the typed Lua dialect.
    Luau,
    /// Python.
    Python,
    /// TypeScript (not TSX, which needs a second grammar).
    TypeScript,
    /// Bash.
    Bash,
    /// JSON.
    Json,
    /// GLSL.
    Glsl,
}

impl Language {
    /// Every language, in the order the extractors were built.
    pub const ALL: &'static [Self] = &[
        Self::Rust,
        Self::Cpp,
        Self::Luau,
        Self::Python,
        Self::TypeScript,
        Self::Bash,
        Self::Json,
        Self::Glsl,
    ];

    /// The language's name, as a file extension or a query file spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Cpp => "cpp",
            Self::Luau => "luau",
            Self::Python => "python",
            Self::TypeScript => "typescript",
            Self::Bash => "bash",
            Self::Json => "json",
            Self::Glsl => "glsl",
        }
    }

    /// The language's slot in the query table.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Rust => 0,
            Self::Cpp => 1,
            Self::Luau => 2,
            Self::Python => 3,
            Self::TypeScript => 4,
            Self::Bash => 5,
            Self::Json => 6,
            Self::Glsl => 7,
        }
    }

    /// The language a path names, from its extension.
    ///
    /// `.c` and the header extensions map to C++ because the C++ grammar is a
    /// superset of C's; `.tsx` is deliberately absent, because TSX needs the
    /// second grammar `tree-sitter-typescript` ships and this build does not
    /// compile it.
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let (stem, extension) = name.rsplit_once('.')?;
        if stem.is_empty() {
            return None;
        }
        Self::from_extension(&extension.to_ascii_lowercase())
    }

    /// The language an extension names.
    #[must_use]
    pub fn from_extension(extension: &str) -> Option<Self> {
        Some(match extension {
            "rs" => Self::Rust,
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Self::Cpp,
            "luau" => Self::Luau,
            "py" | "pyi" => Self::Python,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "sh" | "bash" => Self::Bash,
            "json" | "jsonc" => Self::Json,
            "glsl" | "vert" | "frag" | "comp" | "geom" | "tesc" | "tese" => Self::Glsl,
            _ => return None,
        })
    }

    /// The language a name selects, as `--language rust` spells it.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|one| one.name() == name)
    }

    /// The compiled grammar.
    #[must_use]
    pub fn tree_sitter(self) -> TsLanguage {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::Luau => tree_sitter_luau::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Bash => tree_sitter_bash::LANGUAGE.into(),
            Self::Json => tree_sitter_json::LANGUAGE.into(),
            Self::Glsl => tree_sitter_glsl::LANGUAGE_GLSL.into(),
        }
    }

    /// The grammar's crate and version, as `Cargo.toml` pins them.
    #[must_use]
    pub const fn grammar(self) -> Grammar {
        match self {
            Self::Rust => Grammar {
                crate_name: "tree-sitter-rust",
                crate_version: "0.24.2",
                abi: 15,
            },
            Self::Cpp => Grammar {
                crate_name: "tree-sitter-cpp",
                crate_version: "0.23.4",
                abi: 14,
            },
            Self::Luau => Grammar {
                crate_name: "tree-sitter-luau",
                crate_version: "1.2.0",
                abi: 14,
            },
            Self::Python => Grammar {
                crate_name: "tree-sitter-python",
                crate_version: "0.25.0",
                abi: 15,
            },
            Self::TypeScript => Grammar {
                crate_name: "tree-sitter-typescript",
                crate_version: "0.23.2",
                abi: 14,
            },
            Self::Bash => Grammar {
                crate_name: "tree-sitter-bash",
                crate_version: "0.25.1",
                abi: 15,
            },
            Self::Json => Grammar {
                crate_name: "tree-sitter-json",
                crate_version: "0.24.8",
                abi: 14,
            },
            Self::Glsl => Grammar {
                crate_name: "tree-sitter-glsl",
                crate_version: "0.2.0",
                abi: 14,
            },
        }
    }

    /// The query file, compiled into the binary so a checkout needs no data
    /// directory to extract.
    #[must_use]
    pub const fn query_source(self) -> &'static str {
        match self {
            Self::Rust => include_str!("../queries/rust.scm"),
            Self::Cpp => include_str!("../queries/cpp.scm"),
            Self::Luau => include_str!("../queries/luau.scm"),
            Self::Python => include_str!("../queries/python.scm"),
            Self::TypeScript => include_str!("../queries/typescript.scm"),
            Self::Bash => include_str!("../queries/bash.scm"),
            Self::Json => include_str!("../queries/json.scm"),
            Self::Glsl => include_str!("../queries/glsl.scm"),
        }
    }

    /// What joins the parts of a qualified name in this language.
    #[must_use]
    pub const fn separator(self) -> &'static str {
        match self {
            Self::Rust | Self::Cpp => "::",
            _ => ".",
        }
    }

    /// Node kinds that introduce a function body, so anything inside one is a
    /// local rather than a file-scope definition.
    #[must_use]
    pub const fn function_kinds(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &["function_item", "function_signature_item"],
            Self::Cpp => &["function_definition", "lambda_expression"],
            Self::Luau => &["function_declaration", "function_definition"],
            Self::Python => &["function_definition", "lambda"],
            Self::TypeScript => &[
                "function_declaration",
                "method_definition",
                "arrow_function",
                "function_expression",
                "generator_function",
                "generator_function_declaration",
            ],
            Self::Bash | Self::Glsl => &["function_definition"],
            Self::Json => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_a_slot_and_a_query() {
        for (slot, language) in Language::ALL.iter().enumerate() {
            assert_eq!(language.index(), slot);
            assert_eq!(Language::from_name(language.name()), Some(*language));
            assert!(
                !language.query_source().trim().is_empty(),
                "{} has no query",
                language.name()
            );
        }
    }

    #[test]
    fn a_path_names_one_language() {
        assert_eq!(Language::from_path("src/a.rs"), Some(Language::Rust));
        assert_eq!(Language::from_path("a/b/c.hpp"), Some(Language::Cpp));
        assert_eq!(Language::from_path("shader.frag"), Some(Language::Glsl));
        assert_eq!(Language::from_path("data.json"), Some(Language::Json));
        assert_eq!(Language::from_path("module.tsx"), None);
        assert_eq!(Language::from_path("README"), None);
        assert_eq!(Language::from_path(".rs"), None);
        assert_eq!(Language::from_path("a.RS"), Some(Language::Rust));
    }

    #[test]
    fn the_compiled_grammar_is_the_recorded_one() {
        for language in Language::ALL {
            let grammar = language.grammar();
            let compiled = language.tree_sitter();
            assert_eq!(
                compiled.abi_version(),
                grammar.abi,
                "{} was recorded at ABI {} and compiles at {}",
                grammar.crate_name,
                grammar.abi,
                compiled.abi_version()
            );
            assert!(grammar.abi >= TREE_SITTER_ABI.0 && grammar.abi <= TREE_SITTER_ABI.1);
        }
    }
}
