//! Admission and routing, through the public surface.
//!
//! The claims this file makes falsifiable:
//!
//! - a provider the conformance table has never heard of is admitted, with the
//!   conservative record, when its kind and the approved list admit it;
//! - the admitted kind selects the adapter, and the adapter sends through the
//!   transport it was handed - [`ScriptedTransport`] here, which is the seam an
//!   injected transport occupies;
//! - a proven row supplies the record its fixtures measured, and an unproven
//!   one supplies defaults marked as defaults.
//!
//! The config-only half of the claim - a provider that exists only in a temp
//! workspace's `[providers.catalog]` - lives in `crates/replen-cli`, because that
//! is the crate that sees both `replen-config` and this one. This crate cannot read
//! a config file, by design: the settings layer sits above the seam.

use replen_base::replen_provider::{
    AdapterKind, Capability, CompletionRequest, Field, Provenance, Provider as _, Routed,
    ScriptedTransport, admit,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// An approved list holding one name.
fn approved(name: &str) -> Vec<String> {
    vec![name.to_owned()]
}

/// The one-turn chat body every routing test answers with.
const ANSWER: &str = concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

#[test]
fn admission_a_provider_with_no_row_is_admitted_and_routed() -> Fallible {
    // `groq` appears nowhere in the compiled conformance table. It is admitted
    // by its kind, not by its name, and the adapter its kind names sends the
    // request through the transport the caller injected.
    let admitted = admit("groq", Some(AdapterKind::Openai), &approved("groq"))?;
    assert_eq!(
        admitted.verdict,
        replen_base::replen_provider::conformance::Verdict::Unproven
    );
    assert_eq!(admitted.capability(), Capability::unproven());

    let transport = ScriptedTransport::once(ANSWER);
    let routed = Routed::new(&admitted, transport, "https://api.groq.test/v1", "llama");

    let completion = routed.complete(&CompletionRequest::new("llama"))?;
    assert_eq!(completion.text, "hello");
    assert_eq!(routed.transport().sends(), 1);
    assert_eq!(
        routed
            .transport()
            .sent()
            .first()
            .map(|request| request.url().to_owned()),
        Some(String::from("https://api.groq.test/v1/chat/completions"))
    );
    Ok(())
}

#[test]
fn admission_a_missing_kind_is_refused_naming_the_config_key() {
    let message = admit("groq", None, &approved("groq"))
        .err()
        .map_or_default(|refusal| refusal.to_string());
    assert!(message.contains("providers.catalog.groq.kind"), "{message}");
    assert!(
        message.contains("refused rather than defaulted"),
        "{message}"
    );
}

#[test]
fn admission_an_unapproved_provider_is_refused_by_name() {
    let message = admit("groq", Some(AdapterKind::Openai), &approved("other"))
        .err()
        .map_or_default(|refusal| refusal.to_string());
    assert!(message.contains("routing.approved"), "{message}");
    assert!(message.contains("groq"), "{message}");
}

#[test]
fn admission_a_proven_row_supplies_what_its_fixtures_measured() -> Fallible {
    let admitted = admit(
        "Anthropic",
        Some(AdapterKind::Anthropic),
        &approved("Anthropic"),
    )?;
    assert_eq!(
        admitted.verdict,
        replen_base::replen_provider::conformance::Verdict::Proven
    );
    assert_eq!(
        admitted.quirks.provenance(Field::Reasoning),
        Provenance::Measured
    );
    assert_eq!(
        admitted.quirks.provenance(Field::MaxOutput),
        Provenance::Default,
        "no fixture measured an output length, so the floor must stay a default"
    );
    assert_eq!(admitted.capability().max_output, 4_096);
    Ok(())
}

#[test]
fn admission_an_unproven_row_supplies_defaults_everywhere() -> Fallible {
    let admitted = admit("Groq", Some(AdapterKind::Local), &approved("Groq"))?;
    for field in Field::ALL {
        assert_eq!(
            admitted.quirks.provenance(*field),
            Provenance::Default,
            "{} is marked measured on an unproven provider",
            field.label()
        );
    }
    Ok(())
}
