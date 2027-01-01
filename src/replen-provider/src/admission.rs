//! Admission: may this provider be called?
//!
//! `ADR-0011` splits two questions that one table used to answer together:
//!
//! - **Evidence** - what has this build *measured* about a provider's quirks?
//!   That is [`crate::replen_provider::conformance`], and it is a table of fixtures.
//! - **Admission** - may this provider be *called*? That is this module. It
//!   asks three questions, and all three are about data and this build's
//!   adapter set: does the provider's catalogue entry declare a `kind`, does
//!   this build have an adapter for that kind, and does `[routing.approved]`
//!   list the provider.
//!
//! The name is a label. It keys the catalogue, the credentials file and the log
//! lines, and it decides nothing: a provider nobody wrote a fixture for is
//! admitted, with the conservative record [`Capability::unproven`] writes down.
//! The one verdict that still refuses is [`Verdict::Failed`], because failing
//! fixtures are evidence *against* a provider rather than an absence of
//! evidence for it. No published row is `Failed` in a green build - the
//! conformance suite reddens first - so that refusal is the rule's red-build
//! safety net, proved at the unit level, rather than a path a shipped binary
//! takes.
//!
//! # Why the kind type is here and not in `replen-config`
//!
//! [`AdapterKind`] is the set of adapters *this build has*, not the set a config
//! file may name. `crate::replen_config::ProviderKind` is the config vocabulary, and the
//! mapping between the two lives in the one caller that sees both crates,
//! `replen-cli`'s `run` module. A new config kind is therefore a compile error at
//! that seam until somebody decides whether this build has an adapter for it.
//!
//! # What an admitted provider is, and is not
//!
//! Admission is not connectivity. An admitted provider still needs a transport,
//! and a kind this build does not wire is refused by naming the kind. Every kind
//! the catalogue names is wired now: `mock` plays the scripted transport, and
//! every other kind sends through the one live transport over `replen-net`, with an
//! endpoint policy derived from the entry's `base_url`. The seam this module is
//! proved at is [`Routed`], which builds the real adapter over an injected
//! [`Transport`]: [`crate::replen_provider::testing::ScriptedTransport`] in this crate's unit
//! tests, and the real [`crate::replen_provider::NetTransport`] over a loopback listener in
//! `tests/transport.rs`.

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_provider::adapter::CompatibleProvider;
use crate::replen_provider::anthropic::AnthropicProvider;
use crate::replen_provider::capability::{Capability, CapabilityTable, Quirks};
use crate::replen_provider::conformance::{self, Record, Verdict};
use crate::replen_provider::error::Error;
use crate::replen_provider::gemini::GeminiProvider;
use crate::replen_provider::provider::Provider;
use crate::replen_provider::request::CompletionRequest;
use crate::replen_provider::stream::EventStream;
use crate::replen_provider::transport::Transport;

use core::fmt;

/// The adapter kinds this build ships.
///
/// This is the set of adapters, not the set of names a config file may use.
/// `Openai`, `Local` and `Mock` all route to [`CompatibleProvider`]; `Anthropic`
/// routes to [`AnthropicProvider`], which speaks the messages protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterKind {
    /// The `OI` chat-completions shape.
    Openai,
    /// The Anthropic messages shape.
    Anthropic,
    /// A server on this machine, over the `OI` shape.
    Local,
    /// The Gemini native generateContent shape.
    Gemini,
    /// The scripted transport `replen run` plays.
    Mock,
}

impl AdapterKind {
    /// The name the configuration uses and a refusal prints.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Anthropic => "anthropic",
            Self::Local => "local",
            Self::Gemini => "gemini",
            Self::Mock => "mock",
        }
    }
}

impl fmt::Display for AdapterKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// A provider this build may call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admitted {
    /// The provider's name, as the catalogue keys it.
    pub name: String,
    /// The adapter kind its entry declared.
    pub kind: AdapterKind,
    /// What the fixtures say about this name, or [`Verdict::Unproven`] when the
    /// table has no row.
    pub verdict: Verdict,
    /// The capability record the adapter uses, with the fields a fixture
    /// measured.
    pub quirks: Quirks,
}

impl Admitted {
    /// The capability record the adapter uses.
    #[must_use]
    pub const fn capability(&self) -> Capability {
        self.quirks.capability()
    }
}

/// Admit `name`, or say why it cannot be called.
///
/// The three inputs are the whole rule: the entry's kind (`None` when the entry
/// declares none), the approved list, and the published conformance record. The
/// name itself decides nothing.
///
/// # Errors
///
/// [`Refusal`] naming the first reason that applies: no kind, not approved, or
/// a conformance row whose fixtures fail.
pub fn admit(
    name: &str,
    kind: Option<AdapterKind>,
    approved: &[String],
) -> Result<Admitted, Refusal> {
    judge(name, kind, approved, conformance::record(name))
}

/// The admission rule over an explicit record.
///
/// Split from [`admit`] so a `Failed` row can be proved refused without
/// publishing one: the table has no `Failed` row, because a row is added only
/// with a failing fixture and a green build has none. Everything reachable from
/// a binary goes through [`admit`], which reads the compiled table.
fn judge(
    name: &str,
    kind: Option<AdapterKind>,
    approved: &[String],
    record: Option<&Record>,
) -> Result<Admitted, Refusal> {
    let kind = kind.ok_or_else(|| Refusal::NoKind {
        name: name.to_owned(),
    })?;
    if !approved.iter().any(|provider| provider == name) {
        return Err(Refusal::NotApproved {
            name: name.to_owned(),
        });
    }
    if let Some(record) = record
        && record.verdict == Verdict::Failed
    {
        return Err(Refusal::Failed { name: record.name });
    }
    Ok(Admitted {
        name: name.to_owned(),
        kind,
        verdict: record.map_or(Verdict::Unproven, |record| record.verdict),
        quirks: record.map_or_else(Quirks::conservative, |record| record.quirks),
    })
}

/// Why a provider cannot be called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `[providers.catalog]` has no entry for this name.
    NoEntry {
        /// The name that was asked for.
        name: String,
    },
    /// The catalogue entry declares no `kind`.
    NoKind {
        /// The name that was asked for.
        name: String,
    },
    /// This build has no adapter, or no transport, for this kind.
    ///
    /// The two are one operator-facing question - can this build reach a
    /// `kind`? - and the message names the kind because that is the part an
    /// operator can act on. A config vocabulary may one day name a kind this
    /// build has no adapter for; the mapping, not this variant, decides which.
    NoAdapter {
        /// The kind the configuration named.
        kind: String,
    },
    /// The approved list does not list the provider.
    NotApproved {
        /// The name that was asked for.
        name: String,
    },
    /// The published table has a row and its fixtures fail.
    ///
    /// Unreachable from a released build: a failing fixture reddens the
    /// conformance suite before a `Failed` row could be published, so no row in
    /// the compiled table carries this verdict in a green tree. The variant
    /// stays because it is the rule, and a rule nothing proves is a comment;
    /// `judge`'s unit test proves this arm against an explicit `Failed`
    /// record. The refusal is the safety net for a red tree, not a runtime path.
    Failed {
        /// The provider's name, as the table spells it.
        name: &'static str,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoEntry { name } => write!(
                formatter,
                "provider `{name}` is not in `[providers.catalog]`: add it to \
                 `{WORKSPACE_MARKER}/workspace.toml` with a `kind` and list it in `[routing.approved]`. \
                 That file does not exist in a workspace `replen init` has just made, \
                 because `init` writes no settings file on purpose, so create it first: \
                 \n\n    [providers.catalog.{name}]\n    kind = \"openai\"\n    \
                 base_url = \"https://...\"\n    default_model = \"...\"\n\n    \
                 [routing]\n    approved = [\"{name}\", \"mock\"]\n\n\
                 See docs/providers.md for the full table."
            ),
            Self::NoKind { name } => write!(
                formatter,
                "provider `{name}` has no `kind`: set `providers.catalog.{name}.kind` to \
                 `openai`, `anthropic`, `local` or `mock`; an entry with no kind is \
                 refused rather than defaulted, because a default would send a mistyped \
                 entry down the wrong wire (docs/providers.md)"
            ),
            Self::NoAdapter { kind } => write!(
                formatter,
                "this build has no `{kind}` transport, so the provider cannot be \
                 reached until one is wired (docs/providers.md)"
            ),
            Self::NotApproved { name } => write!(
                formatter,
                "provider `{name}` is not in `[routing.approved]`, so it is never called; \
                 add it to the approved list to admit it (docs/providers.md)"
            ),
            Self::Failed { name } => write!(
                formatter,
                "provider `{name}` failed its conformance fixtures, so it is refused: a \
                 provider its own recording disproves would fail on a live task instead \
                 (docs/providers.md)"
            ),
        }
    }
}

impl std::error::Error for Refusal {}

/// The adapter an admitted provider routes to, over an injected transport.
///
/// This is the seam admission and routing are proved at: the kind selects the
/// adapter, and the transport is whatever the caller wired. `replen run` plays the
/// scripted transport for `mock` and the live one for every other kind; the
/// admission rule and this enum are the same either way.
#[derive(Clone, Debug)]
pub enum Routed<T> {
    /// The `OI` spectrum, which serves [`AdapterKind::Openai`],
    /// [`AdapterKind::Local`] and [`AdapterKind::Mock`].
    Chat(CompatibleProvider<T>),
    /// The messages protocol, which serves [`AdapterKind::Anthropic`].
    Messages(AnthropicProvider<T>),
    /// The Gemini native protocol, which serves [`AdapterKind::Gemini`].
    Gemini(GeminiProvider<T>),
}

impl<T: Transport> Routed<T> {
    /// Build the adapter `admitted.kind` names.
    ///
    /// `model` is the identifier the adapter registers, and `base_url` the
    /// endpoint it appends the protocol's path to. The capability table holds
    /// exactly the record admission decided on, so a server-side quirk is
    /// checked against what a fixture measured - or against the conservative
    /// default, which is marked as one by [`Quirks`].
    pub fn new(
        admitted: &Admitted,
        transport: T,
        base_url: impl Into<String>,
        model: &str,
    ) -> Self {
        Self::with_capability(admitted, transport, base_url, model, admitted.capability())
    }

    /// Build the adapter with a measured capability record over the admission
    /// default. Used when a model profile has endpoint facts for this model.
    pub fn with_capability(
        admitted: &Admitted,
        transport: T,
        base_url: impl Into<String>,
        model: &str,
        capability: Capability,
    ) -> Self {
        Self::with_capabilities(
            admitted,
            transport,
            base_url,
            [(model.to_owned(), capability)],
        )
    }

    /// Build the adapter with capability records for every configured model
    /// the same provider serves. The daemon exposes several catalogue entries
    /// through one provider connection, so each selected model needs its own
    /// record in the adapter's table.
    pub fn with_capabilities<I>(
        admitted: &Admitted,
        transport: T,
        base_url: impl Into<String>,
        capabilities: I,
    ) -> Self
    where
        I: IntoIterator<Item = (String, Capability)>,
    {
        let mut table = CapabilityTable::new();
        for (model, capability) in capabilities {
            table.insert(model, capability);
        }
        let base_url = base_url.into();
        match admitted.kind {
            AdapterKind::Anthropic => {
                Self::Messages(AnthropicProvider::new(transport, base_url, table))
            }
            AdapterKind::Gemini => Self::Gemini(GeminiProvider::new(transport, base_url, table)),
            AdapterKind::Openai | AdapterKind::Local | AdapterKind::Mock => Self::Chat(
                CompatibleProvider::new(transport, base_url, table)
                    .with_name(admitted.name.clone()),
            ),
        }
    }

    /// The transport underneath.
    ///
    /// Exposed so a test can assert which adapter the kind selected and what it
    /// sent, without reaching through the provider trait.
    pub const fn transport(&self) -> &T {
        match self {
            Self::Chat(provider) => provider.transport(),
            Self::Messages(provider) => provider.transport(),
            Self::Gemini(provider) => provider.transport(),
        }
    }

    /// The URL a request goes to, which is how a test reads the protocol the
    /// kind selected.
    pub fn url(&self) -> String {
        match self {
            Self::Chat(provider) => provider.url(),
            Self::Messages(provider) => provider.url(),
            Self::Gemini(provider) => provider.url(),
        }
    }
}

impl<T: Transport> Provider for Routed<T> {
    fn capabilities(&self, model: &str) -> Result<Capability, Error> {
        match self {
            Self::Chat(provider) => provider.capabilities(model),
            Self::Messages(provider) => provider.capabilities(model),
            Self::Gemini(provider) => provider.capabilities(model),
        }
    }

    fn stream(&self, request: &CompletionRequest) -> Result<EventStream, Error> {
        match self {
            Self::Chat(provider) => provider.stream(request),
            Self::Messages(provider) => provider.stream(request),
            Self::Gemini(provider) => provider.stream(request),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AdapterKind, Refusal, Routed, admit, judge};
    use crate::replen_core::WORKSPACE_MARKER;
    use crate::replen_provider::capability::{Capability, Field, Provenance, Quirks};
    use crate::replen_provider::conformance::{Record, Verdict};
    use crate::replen_provider::protocol::Protocol;
    use crate::replen_provider::provider::Provider as _;
    use crate::replen_provider::request::CompletionRequest;
    use crate::replen_provider::testing::ScriptedTransport;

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
    fn a_provider_with_no_row_is_admitted_with_the_conservative_record() -> Fallible {
        let admitted = admit("groq", Some(AdapterKind::Openai), &approved("groq"))?;
        assert_eq!(admitted.name, "groq");
        assert_eq!(admitted.kind, AdapterKind::Openai);
        assert_eq!(admitted.verdict, Verdict::Unproven);
        assert_eq!(admitted.capability(), Capability::unproven());
        for field in Field::ALL {
            assert_eq!(
                admitted.quirks.provenance(*field),
                Provenance::Default,
                "{} was marked measured with no fixture",
                field.label()
            );
        }
        Ok(())
    }

    #[test]
    fn no_kind_is_refused_naming_the_config_key() {
        let refusal = admit("groq", None, &approved("groq")).err();
        assert_eq!(
            refusal,
            Some(Refusal::NoKind {
                name: String::from("groq")
            })
        );
        let message = refusal.map_or_default(|refusal| refusal.to_string());
        assert!(message.contains("providers.catalog.groq.kind"), "{message}");
        assert!(message.contains("defaulted"), "{message}");
    }

    #[test]
    fn a_missing_entry_names_the_file_a_fresh_workspace_has_to_create() {
        // `replen init` writes no settings file, on purpose, so a workspace it has
        // just made has no `<marker>/workspace.toml`. The refusal named the keys and
        // the doc, and a reader in that workspace had nowhere to put them: the
        // file the keys belong in did not exist, and nothing said so.
        let refusal = Refusal::NoEntry {
            name: String::from("refuseless"),
        };
        let message = refusal.to_string();
        assert!(
            message.contains(&format!("{WORKSPACE_MARKER}/workspace.toml")),
            "{message}"
        );
        assert!(message.contains("init"), "{message}");
        assert!(
            message.contains("[providers.catalog.refuseless]"),
            "the refusal does not show the block to paste: {message}"
        );
        assert!(message.contains("approved"), "{message}");
    }

    #[test]
    fn an_unapproved_provider_is_refused_by_name() {
        let refusal = admit("groq", Some(AdapterKind::Openai), &approved("other")).err();
        assert_eq!(
            refusal,
            Some(Refusal::NotApproved {
                name: String::from("groq")
            })
        );
        let message = refusal.map_or_default(|refusal| refusal.to_string());
        assert!(message.contains("routing.approved"), "{message}");
        assert!(message.contains("groq"), "{message}");
    }

    #[test]
    fn admission_a_failed_row_is_still_refused() -> Fallible {
        // The published table has no `Failed` row, because a row is added only
        // with a failing fixture and a green build has none. The rule is proved
        // against a record that says `Failed`, which is exactly what the table
        // would carry if somebody's fixture stopped passing.
        let failed = Record {
            name: "Anthropic",
            protocol: Some(Protocol::Messages),
            verdict: Verdict::Failed,
            quirks: Quirks::conservative(),
            note: "a fixture that does not pass",
        };
        let refusal = judge(
            "Anthropic",
            Some(AdapterKind::Anthropic),
            &approved("Anthropic"),
            Some(&failed),
        )
        .err();
        assert_eq!(
            refusal,
            Some(Refusal::Failed { name: "Anthropic" }),
            "a failing fixture is evidence against a provider"
        );
        Ok(())
    }

    #[test]
    fn admission_a_proven_row_keeps_its_measured_record() -> Fallible {
        let admitted = admit(
            "Anthropic",
            Some(AdapterKind::Anthropic),
            &approved("Anthropic"),
        )?;
        assert_eq!(admitted.verdict, Verdict::Proven);
        assert_eq!(
            admitted.quirks.provenance(Field::Reasoning),
            Provenance::Measured
        );
        assert_eq!(
            admitted.quirks.provenance(Field::MaxOutput),
            Provenance::Default,
            "no fixture measured a length"
        );
        assert_eq!(
            admitted.quirks.capability().reasoning,
            crate::replen_provider::capability::Reasoning::Budget
        );
        assert_eq!(
            admitted.quirks.capability().max_output,
            Capability::unproven().max_output
        );
        Ok(())
    }

    #[test]
    fn admission_the_missing_adapter_refusal_names_the_kind() {
        let refusal = Refusal::NoAdapter {
            kind: String::from("gemini"),
        };
        let message = refusal.to_string();
        assert!(message.contains("`gemini`"), "{message}");
        assert!(message.contains("transport"), "{message}");
    }

    #[test]
    fn admission_an_openai_kind_routes_to_the_chat_adapter() -> Fallible {
        let admitted = admit("groq", Some(AdapterKind::Openai), &approved("groq"))?;
        let transport = ScriptedTransport::once(ANSWER);
        let routed = Routed::new(&admitted, transport, "https://api.groq.test/v1", "m");
        let completion = routed.complete(&CompletionRequest::new("m"))?;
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
    fn admission_several_models_share_one_adapter_capability_table() -> Fallible {
        let admitted = admit("groq", Some(AdapterKind::Openai), &approved("groq"))?;
        let routed = Routed::with_capabilities(
            &admitted,
            ScriptedTransport::once(ANSWER),
            "https://api.groq.test/v1",
            [
                (String::from("model-a"), Capability::unproven()),
                (String::from("model-b"), Capability::reference()),
            ],
        );
        assert_eq!(routed.capabilities("model-a")?, Capability::unproven());
        assert_eq!(
            routed.capabilities("model-b")?,
            Capability::reference(),
            "each configured model keeps its own capability record"
        );
        let refused = routed
            .capabilities("model-c")
            .err()
            .map_or_default(|error| error.to_string());
        assert!(
            refused.contains("no capability record for model"),
            "a model outside the table is still refused: {refused}"
        );
        Ok(())
    }

    #[test]
    fn admission_an_anthropic_kind_routes_to_the_messages_adapter() -> Fallible {
        let admitted = admit("claude", Some(AdapterKind::Anthropic), &approved("claude"))?;
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":",
            "{\"input_tokens\":2,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":",
            "{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
            "{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},",
            "\"usage\":{\"output_tokens\":1}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let transport = ScriptedTransport::once(body);
        let routed = Routed::new(&admitted, transport, "https://api.anthropic.test/v1", "m");
        let completion = routed.complete(&CompletionRequest::new("m"))?;
        assert_eq!(completion.text, "hi");
        assert_eq!(
            routed
                .transport()
                .sent()
                .first()
                .map(|request| request.url().to_owned()),
            Some(String::from("https://api.anthropic.test/v1/messages")),
            "the kind must select the messages path"
        );
        assert_eq!(
            routed
                .transport()
                .sent()
                .first()
                .and_then(|request| request.header("anthropic-version").map(str::to_owned)),
            Some(String::from(crate::replen_provider::anthropic::API_VERSION))
        );
        Ok(())
    }
}
