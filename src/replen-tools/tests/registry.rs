//! The registry's contract, from outside the crate.
//!
//! These tests use only the public API, because that is what a capability in
//! another crate sees. Two of them are the item's evidence:
//!
//! - `switching_a_backend_in_config_changes_which_backend_is_selected` is
//!   "switching a backend in config changes behaviour without a rebuild": the
//!   same call, a different file, a different backend, and nothing compiled.
//! - `a_missing_backend_is_a_typed_error_naming_its_fields` is "a missing
//!   backend is a typed error, not a panic": every field of the refusal is
//!   asserted, including the code, so a `match` on the code in the model-facing
//!   layer keeps working.
//!
//! Nothing here probes the machine. A backend's health is what the backend
//! says it is, so the tests are the same on a laptop with ripgrep installed and
//! on a container with nothing.

use replen_base::replen_testkit::TempDir;
use replen_base::replen_tools::backend::{Backend, Health};
use replen_base::replen_tools::config::Backends;
use replen_base::replen_tools::{Capability, ErrorClass, ErrorCode, Registry, Source, ToolError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A backend a test controls completely.
struct Fake {
    name: &'static str,
    capability: Capability,
    health: Health,
}

impl Fake {
    const fn ready(name: &'static str, capability: Capability) -> Self {
        Self {
            name,
            capability,
            health: Health::Ready,
        }
    }

    fn missing(name: &'static str, capability: Capability) -> Self {
        Self {
            name,
            capability,
            health: Health::Missing {
                reason: "not installed on this machine".to_owned(),
            },
        }
    }
}

impl Backend for Fake {
    fn name(&self) -> &'static str {
        self.name
    }

    fn capability(&self) -> Capability {
        self.capability
    }

    fn health(&self) -> Health {
        self.health.clone()
    }
}

/// A configuration document naming one capability.
fn config(capability: &str, backend: &str) -> String {
    format!("version = \"1.0\"\n[tools.backends]\n{capability} = \"{backend}\"\n")
}

#[test]
fn the_builtin_registry_resolves_every_capability_to_its_default() -> TestResult {
    let registry = Registry::builtin()?;
    for capability in Capability::ALL {
        let backend = registry.backend(capability)?;
        assert_eq!(backend.name(), capability.default_backend());
        assert_eq!(backend.capability(), capability);

        let explanation = registry.explain(capability)?;
        assert_eq!(explanation.backend, capability.default_backend());
        assert_eq!(explanation.source, Source::Default);
        assert_eq!(explanation.key, capability.key());
    }
    Ok(())
}

#[test]
fn switching_a_backend_in_config_changes_which_backend_is_selected() -> TestResult {
    let before = Registry::builtin()?;
    assert_eq!(before.backend(Capability::Search)?.name(), "ripgrep");
    assert_eq!(before.explain(Capability::Search)?.source, Source::Default);

    let switched = Registry::builtin()?.with_config(Backends::parse(&config("search", "ugrep"))?);
    let after = switched.backend(Capability::Search)?;

    assert_eq!(after.name(), "ugrep");
    let explanation = switched.explain(Capability::Search)?;
    assert_eq!(explanation.backend, "ugrep");
    assert_eq!(explanation.source, Source::Config);
    assert_eq!(explanation.alternatives, ["ripgrep"]);

    // The default registry is untouched: the switch is data, not state.
    assert_eq!(before.backend(Capability::Search)?.name(), "ripgrep");

    // A capability the file does not name still answers from the defaults, so
    // one override does not mean the file has to restate everything.
    assert_eq!(switched.backend(Capability::Diff)?.name(), "imara");
    assert_eq!(switched.explain(Capability::Diff)?.source, Source::Default);
    Ok(())
}

#[test]
fn a_missing_backend_is_a_typed_error_naming_its_fields() -> TestResult {
    let registry = Registry::builtin()?.with_config(Backends::parse(&config("search", "katana"))?);

    let Err(error) = registry.backend(Capability::Search) else {
        panic!("a backend this build does not know must be refused");
    };

    assert_eq!(error.code(), ErrorCode::ToolUnknown);
    assert_eq!(error.class(), ErrorClass::Terminal);
    assert_eq!(error.key(), Some("tools.backends.search"));
    assert_eq!(error.requested(), Some("katana"));
    let alternatives: Vec<&str> = error.alternatives().iter().map(String::as_str).collect();
    assert_eq!(alternatives, ["ripgrep", "ugrep"]);
    assert_eq!(error.fallback(), Some("ripgrep"));

    // The same refusal comes out of `explain`, because a report must not be
    // able to hide what a call would refuse.
    let Err(explained) = registry.explain(Capability::Search) else {
        panic!("explain must refuse the same configuration");
    };
    assert_eq!(explained, error);

    // And it renders as one sentence naming the key, the name and the fallback.
    let rendered = error.to_string();
    assert!(rendered.contains("tools.backends.search"), "{rendered}");
    assert!(rendered.contains("katana"), "{rendered}");
    assert!(rendered.contains("ripgrep"), "{rendered}");
    assert!(rendered.is_ascii(), "{rendered}");
    Ok(())
}

#[test]
fn a_missing_default_has_no_fallback_and_says_so() {
    // An empty catalogue: the name that is missing is the default itself, so
    // there is nothing to fall back to and the refusal must not pretend there
    // is.
    let registry = Registry::new(Vec::new());
    let Err(error) = registry.backend(Capability::Search) else {
        panic!("an empty catalogue cannot resolve anything");
    };
    assert_eq!(error.code(), ErrorCode::ToolUnknown);
    assert_eq!(error.requested(), Some("ripgrep"));
    assert_eq!(error.fallback(), None);
    assert_eq!(error.alternatives(), &[] as &[String]);
    assert!(error.to_string().contains("no default backend"), "{error}");
}

#[test]
fn one_unusable_capability_does_not_hide_the_others() -> TestResult {
    let registry = Registry::builtin()?.with_config(Backends::parse(&config("ast", "katana"))?);

    let reports = registry.explain_all();
    assert_eq!(reports.len(), Capability::ALL.len());

    let mut failures = 0;
    for (report, capability) in reports.iter().zip(Capability::ALL) {
        match report {
            Ok(explanation) => {
                assert_eq!(explanation.capability, capability);
                assert_ne!(capability, Capability::Ast);
            }
            Err(error) => {
                failures += 1;
                assert_eq!(error.key(), Some("tools.backends.ast"));
            }
        }
    }
    assert_eq!(failures, 1, "exactly one row is wrong");
    Ok(())
}

#[test]
fn health_is_reported_and_never_used_to_pick_a_backend() -> TestResult {
    let catalogue: Vec<Box<dyn Backend>> = vec![
        Box::new(Fake::ready("ripgrep", Capability::Search)),
        Box::new(Fake::missing("ugrep", Capability::Search)),
    ];
    let registry =
        Registry::new(catalogue).with_config(Backends::parse(&config("search", "ugrep"))?);

    // `ugrep` says it is missing, and it is still what the file asked for: a
    // substitution here would make the file a suggestion.
    let backend = registry.backend(Capability::Search)?;
    assert_eq!(backend.name(), "ugrep");
    assert!(!backend.available());

    let explanation = registry.explain(Capability::Search)?;
    assert_eq!(explanation.backend, "ugrep");
    assert_eq!(explanation.health, backend.health());
    assert!(!explanation.health.is_available());
    assert_eq!(explanation.alternatives, ["ripgrep"]);
    assert!(
        explanation.to_string().contains("missing:"),
        "{explanation}"
    );

    let healthy_catalogue: Vec<Box<dyn Backend>> =
        vec![Box::new(Fake::ready("ripgrep", Capability::Search))];
    let healthy = Registry::new(healthy_catalogue);
    let explanation = healthy.explain(Capability::Search)?;
    assert_eq!(explanation.health, Health::Ready);
    assert_eq!(explanation.source, Source::Default);
    Ok(())
}

#[test]
fn the_catalogue_offers_the_backends_the_item_names() -> TestResult {
    // Read through the registry rather than the catalogue: the catalogue is
    // crate-private, which is what makes "no capability calls a backend
    // directly" structural instead of a promise.
    let registry = Registry::builtin()?;
    let mut names: Vec<String> = Vec::new();
    for capability in Capability::ALL {
        let explanation = registry.explain(capability)?;
        names.push(format!("{capability}/{}", explanation.backend));
        for alternative in &explanation.alternatives {
            names.push(format!("{capability}/{alternative}"));
        }
    }
    names.sort();
    assert_eq!(
        names,
        [
            "ast/ast-grep",
            "diff/imara",
            "diff/similar",
            "graph-layout/force",
            "graph-layout/none",
            "graph-layout/sugiyama",
            "markdown/comrak",
            "markdown/pulldown-cmark",
            "search/ripgrep",
            "search/ugrep",
        ]
    );
    Ok(())
}

#[test]
fn an_explanation_serialises_for_the_event_log() -> TestResult {
    let registry = Registry::builtin()?;
    let explanation = registry.explain(Capability::GraphLayout)?;
    let json = serde_json::to_string(&explanation)?;
    assert!(json.contains("\"capability\":\"graph-layout\""), "{json}");
    assert!(json.contains("\"backend\":\"sugiyama\""), "{json}");
    assert!(json.contains("\"source\":\"default\""), "{json}");
    assert!(
        json.contains("\"key\":\"tools.backends.graph-layout\""),
        "{json}"
    );
    Ok(())
}

#[test]
fn a_workspace_file_is_what_changes_the_behaviour() -> TestResult {
    let root = TempDir::new("tools-registry")?;
    let directory = root.join(replen_base::replen_core::WORKSPACE_MARKER);
    std::fs::create_dir_all(&directory)?;
    std::fs::write(directory.join("tools.toml"), config("markdown", "comrak"))?;

    let registry = Registry::load(&root)?;

    assert_eq!(registry.backend(Capability::Markdown)?.name(), "comrak");
    assert_eq!(
        registry.explain(Capability::Markdown)?.source,
        Source::Config
    );
    assert_eq!(registry.backend(Capability::Search)?.name(), "ripgrep");
    Ok(())
}

#[test]
fn a_workspace_file_that_does_not_parse_is_refused_not_ignored() -> TestResult {
    let root = TempDir::new("tools-bad")?;
    let directory = root.join(replen_base::replen_core::WORKSPACE_MARKER);
    std::fs::create_dir_all(&directory)?;
    std::fs::write(
        directory.join("tools.toml"),
        "version = \"1.0\"\n[tools.backends]\nserch = \"ripgrep\"\n",
    )?;

    let outcome = Registry::load(&root);

    let Err(ToolError::Config { line, message }) = outcome else {
        panic!("a malformed file must be refused");
    };
    assert_eq!(line, Some(3));
    assert!(message.contains("serch"), "{message}");
    Ok(())
}
