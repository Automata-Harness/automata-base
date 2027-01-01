//! The policy reads the C++ header list and makes the manifest from it.
//!
//! V4.8b named `[manifest.cpp] headers = [...]` as the one C++ header input and
//! V4.8c documented a caller-side join, but nothing read the key: V4.8a's strict
//! reader refused the table. These tests are that wire. The list reaches the
//! manifest through `Manifest::from_cpp_headers`, so no caller joins the array,
//! and a C++ claim with no usable list is a typed refusal rather than an empty
//! manifest.

use std::error::Error;
use std::path::Path;

use replen_base::replen_coverage::hash::Language;
use replen_base::replen_coverage::manifest::ManifestErrorKind;
use replen_base::replen_coverage::policy::{Policy, PolicyErrorKind};
use replen_base::replen_graph::{ProjectKey, SymbolRef};

type Test = Result<(), Box<dyn Error>>;

/// The policy fixtures.
const ROOT: &str = concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"),
    "/../../fixtures/coverage/policy"
);

/// One committed policy fixture, parsed with its own fixture name.
fn policy(name: &str) -> Result<(String, Policy), Box<dyn Error>> {
    let path = Path::new(ROOT).join(name);
    let text =
        std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let policy = Policy::parse(&text, format!("fixtures/coverage/policy/{name}"))?;
    Ok((text, policy))
}

/// The project a fixture manifest belongs to.
fn project() -> Result<ProjectKey, Box<dyn Error>> {
    Ok(ProjectKey::parse("kernel")?)
}

/// A symbol in the fixture project.
fn symbol(path: &str, qualified: &str) -> Result<SymbolRef, Box<dyn Error>> {
    let project = project()?;
    Ok(SymbolRef::new(&project, format!("{path}#{qualified}"))?)
}

/// The line `needle` appears on, 1-based.
fn line_of(text: &str, needle: &str) -> usize {
    text.lines()
        .position(|line| line.trim() == needle)
        .map_or(0, |index| index + 1)
}

#[test]
fn manifest_cpp_headers_are_read_in_file_order() -> Test {
    let (_, policy) = policy("manifest-cpp.toml")?;
    let headers: Vec<&str> = policy
        .cpp_headers()
        .ok_or("the policy read no `[manifest.cpp]` table")?
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        headers,
        [
            "include/zeta.hpp",
            "include/alpha.hpp",
            "src/internal/mid.hpp"
        ],
        "the list is read as written, not sorted"
    );
    let manifest = policy.cpp_manifest(&project()?)?;
    assert_eq!(manifest.language(), Language::Cpp);
    assert_eq!(manifest.len(), 3);
    assert!(manifest.contains(&symbol("include/alpha.hpp", "kernel::open")?));
    assert!(manifest.contains(&symbol("src/internal/mid.hpp", "kernel::detail")?));
    assert!(!manifest.contains(&symbol("src/other.hpp", "kernel::open")?));
    Ok(())
}

#[test]
fn manifest_cpp_a_claim_with_no_header_list_refuses() -> Test {
    // No `[manifest.cpp]` table at all: the project has no header list, so the
    // C++ claim has nothing to read. It is a missing table, not an empty list.
    let (_, policy) = policy("valid.toml")?;
    assert_eq!(policy.cpp_headers(), None);
    let Err(error) = policy.cpp_manifest(&project()?) else {
        return Err("a C++ claim with no header list produced a manifest".into());
    };
    assert!(
        matches!(
            error.kind(),
            PolicyErrorKind::MissingTable(name) if name == "manifest.cpp"
        ),
        "{error}"
    );
    assert_eq!(error.line(), None);
    assert_eq!(
        error.file().to_string_lossy().as_ref(),
        "fixtures/coverage/policy/valid.toml"
    );

    // The table exists but names no `headers` key: the same refusal, at the
    // table's line, because the table is the claim.
    let path = Path::new(ROOT).join("manifest-cpp-no-headers.toml");
    let text =
        std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let Err(error) = Policy::parse(
        &text,
        "fixtures/coverage/policy/manifest-cpp-no-headers.toml",
    ) else {
        return Err("a `[manifest.cpp]` table with no `headers` key was accepted".into());
    };
    assert!(
        matches!(error.kind(), PolicyErrorKind::MissingKey(key) if key == "headers"),
        "{error}"
    );
    assert_eq!(
        error.line(),
        Some(line_of(&text, "[manifest.cpp]")),
        "{error}"
    );
    Ok(())
}

#[test]
fn manifest_cpp_an_empty_list_is_a_typed_refusal() -> Test {
    // The committed config carries the real list, which for this workspace is
    // empty: every crate is Rust and the only C++ is test input. The empty list
    // must refuse as a manifest, never read as "no public API".
    let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-coverage"))
        .join("..")
        .join("..")
        .join(replen_base::replen_coverage::policy_path());
    let text = std::fs::read_to_string(&path)?;
    let policy = Policy::parse(&text, replen_base::replen_coverage::policy_path())?;
    assert!(
        policy.cpp_headers().is_some_and(<[String]>::is_empty),
        "the committed `[manifest.cpp] headers` is not the empty list"
    );
    let Err(error) = policy.cpp_manifest(&project()?) else {
        return Err("the empty committed header list produced a manifest".into());
    };
    let PolicyErrorKind::CppManifest(manifest) = error.kind() else {
        return Err(format!("the refusal was not the manifest's: {error}").into());
    };
    assert!(
        matches!(manifest.kind(), ManifestErrorKind::Unsupported { .. }),
        "{manifest}"
    );
    assert_eq!(manifest.exit_code(), 2, "an absent manifest cannot run");
    assert!(
        error.to_string().contains("does not make a manifest"),
        "{error}"
    );
    Ok(())
}

#[test]
fn manifest_cpp_a_header_outside_the_repository_refuses() -> Test {
    let (text, _) = policy("manifest-cpp.toml")?;
    let text = text.replacen("include/zeta.hpp", "/absolute/zeta.hpp", 1);
    let policy = Policy::parse(&text, "fixtures/coverage/policy/manifest-cpp.toml")?;
    let Err(error) = policy.cpp_manifest(&project()?) else {
        return Err("an absolute header path produced a manifest".into());
    };
    let PolicyErrorKind::CppManifest(manifest) = error.kind() else {
        return Err(format!("the refusal was not the manifest's: {error}").into());
    };
    assert!(
        matches!(
            manifest.kind(),
            ManifestErrorKind::Malformed { line: Some(1), .. }
        ),
        "{manifest}"
    );
    assert_eq!(manifest.exit_code(), 1);
    Ok(())
}

#[test]
fn manifest_cpp_unknown_key_in_the_table_is_refused() -> Test {
    let (text, _) = policy("manifest-cpp.toml")?;
    let text = text.replacen(
        "[manifest.cpp]\n",
        "[manifest.cpp]\nlanguage = \"cpp\"\n",
        1,
    );
    let Err(error) = Policy::parse(&text, "fixtures/coverage/policy/manifest-cpp.toml") else {
        return Err("an unknown key in `[manifest.cpp]` was accepted".into());
    };
    assert!(
        matches!(error.kind(), PolicyErrorKind::UnknownKey(key) if key == "language"),
        "{error}"
    );
    assert_eq!(
        error.line(),
        Some(line_of(&text, "language = \"cpp\"")),
        "{error}"
    );
    Ok(())
}

#[test]
fn manifest_cpp_only_the_named_table_carries_the_list() -> Test {
    // The dotted spelling is not a nesting rule: `[manifest]` and any other
    // `manifest.*` table are unknown tables, refused like every other table.
    let (text, _) = policy("manifest-cpp.toml")?;
    for (replacement, expected) in [
        ("[manifest]", "manifest"),
        ("[manifest.rust]", "manifest.rust"),
        ("[manifest.cpp.extra]", "manifest.cpp.extra"),
    ] {
        let text = text.replacen(
            "[manifest.cpp]\nheaders",
            &format!("{replacement}\nheaders"),
            1,
        );
        let Err(error) = Policy::parse(&text, "fixtures/coverage/policy/manifest-cpp.toml") else {
            return Err(format!("`{replacement}` was accepted as a policy table").into());
        };
        assert!(
            matches!(error.kind(), PolicyErrorKind::UnknownTable(name) if name == expected),
            "{error}"
        );
    }
    Ok(())
}
