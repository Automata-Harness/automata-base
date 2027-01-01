//! The item's evidence: a 429 falls back and records the second model, and an
//! unapproved model is refused.
//!
//! Four properties, and each is a test a reviewer can rerun:
//!
//! 1. **A 429 falls back.** The first model answers with a 429, the second is
//!    asked, and the outcome names the second as the one that ran.
//! 2. **A fallback is a spend, not a retry.** A model whose stream dropped
//!    mid-turn is billed for the tokens that arrived *and* the next model is
//!    billed for its own call. The ledger's total is the sum, so the arithmetic
//!    of "what a fallback costs" is a number a report can check.
//! 3. **An unapproved model is refused.** A role that names a model on a
//!    provider outside the approved order gets a typed refusal carrying the
//!    reason, and the ledger is never touched.
//! 4. **A fatal failure does not fall back.** A 400 fails the same way on the
//!    next model, so falling back would spend twice on one mistake.
//!
//! No test here opens a socket: every provider is `CompatibleProvider` over a
//! transport that plays recorded bytes.

#[path = "support/fallback.rs"]
mod fallback_support;
mod support;

use replen_base::replen_provider::Scripted;
use replen_base::replen_routing::{Cascade, Catalog, Criteria, Reason, Registry, RouteError};

use fallback_support::{
    CuttingTransport, answer_with_usage, cutting, ledger, provider, provider_bodies, who,
};
use support::{FIRST, FIRST_MODEL, SECOND, SECOND_MODEL, catalog};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// The criteria every test routes: an implementation item of weight 3.
fn criteria() -> Result<Criteria, RouteError> {
    Criteria::new("implementation", 3)
}

#[test]
fn a_429_falls_back_and_records_the_second_model() -> Fallible {
    let catalog = catalog()?;
    let decision = catalog.route(&criteria()?);
    assert_eq!(
        decision.chain().len(),
        2,
        "the owner's rule gives two models: {:?}",
        decision.chain()
    );

    // The first model is rate limited; the second answers.
    let first = provider(&[FIRST_MODEL], vec![Scripted::status(429, "slow down")]);
    let second = provider_bodies(
        &[SECOND_MODEL],
        vec![answer_with_usage("fallback", 900, 30)],
    );
    let providers = Registry::new().with(FIRST, &first).with(SECOND, &second);
    let budget = ledger(4, 100_000)?;
    let cascade = Cascade::new(&decision, &providers, &budget, who()?);

    let outcome = cascade.run(&replen_base::replen_provider::CompletionRequest::new(
        "unused",
    ))?;

    // The model that ran is the second one, and the record says so.
    assert!(outcome.fell_back(), "a 429 must fall back");
    assert_eq!(outcome.tried(), 2);
    assert_eq!(outcome.used().provider(), SECOND);
    assert_eq!(outcome.used().model(), SECOND_MODEL);
    assert_eq!(outcome.completion().text, "fallback");

    // The first attempt was refused before the request was sent, so nothing was
    // spent on it; the second was charged for what it produced.
    let first_attempt = outcome.attempts().first().ok_or("no first attempt")?;
    assert_eq!(first_attempt.charged(), 0, "a 429 bills nothing");
    assert!(first_attempt.spend().settlement().is_none());
    assert!(matches!(
        first_attempt.outcome().error(),
        Some(replen_base::replen_provider::Error::RateLimited { .. })
    ));
    let second_attempt = outcome.attempts().get(1).ok_or("no second attempt")?;
    assert!(second_attempt.outcome().answered());
    assert!(second_attempt.charged() > 0, "the fallback was free");

    // The pool agrees with the outcome: one spend, not zero and not two.
    assert_eq!(budget.snapshot().spent, outcome.spent());
    assert_eq!(budget.snapshot().live, 0, "a reservation survived the run");

    // And the first provider was actually asked, which is what "tried it first"
    // means rather than "said it tried it first".
    assert_eq!(first.transport().sends(), 1);
    assert_eq!(second.transport().sends(), 1);
    Ok(())
}

#[test]
fn a_fallback_is_a_spend_not_a_retry() -> Fallible {
    let catalog = catalog()?;
    let decision = catalog.route(&criteria()?);

    // The first model streams a token and reports usage, then the connection
    // drops. It was billed for what arrived.
    let first = cutting(
        &[FIRST_MODEL],
        format!(
            "{}{}",
            fallback_support::text_chunk("half"),
            fallback_support::usage_chunk(1_000, 50)
        ),
    );
    let second = provider_bodies(&[SECOND_MODEL], vec![answer_with_usage("done", 500, 20)]);
    let providers = Registry::new().with(FIRST, &first).with(SECOND, &second);
    let budget = ledger(4, 100_000)?;
    let cascade = Cascade::new(&decision, &providers, &budget, who()?);

    let outcome = cascade.run(&replen_base::replen_provider::CompletionRequest::new(
        "unused",
    ))?;

    // Both attempts cost money, and the ledger's total is their sum.
    let first_charged = outcome
        .attempts()
        .first()
        .ok_or("no first attempt")?
        .charged();
    let second_charged = outcome
        .attempts()
        .get(1)
        .ok_or("no second attempt")?
        .charged();
    assert!(
        first_charged > 0,
        "a turn that failed halfway is not a free turn"
    );
    assert!(second_charged > 0);
    assert_eq!(
        outcome.spent(),
        first_charged.saturating_add(second_charged)
    );
    assert_eq!(
        budget.snapshot().spent,
        outcome.spent(),
        "the pool must have recorded both spends"
    );
    assert_eq!(budget.snapshot().live, 0);

    // The failing attempt is recorded as a failure, not as a release: the
    // request did reach the provider.
    let failed = outcome.attempts().first().ok_or("no first attempt")?;
    assert!(failed.spend().settlement().is_some());
    assert!(matches!(
        failed.outcome().error(),
        Some(replen_base::replen_provider::Error::Transport { .. })
    ));
    assert_eq!(outcome.used().provider(), SECOND);
    assert_eq!(first.transport().sends(), 1);
    Ok(())
}

#[test]
fn an_unapproved_model_is_refused() -> Fallible {
    // A catalogue whose only candidate sits on a provider nobody approved.
    let mut models = std::collections::BTreeMap::new();
    models.insert(
        String::from("unapproved"),
        replen_base::replen_routing::Entry::new(
            "unapproved",
            replen_base::replen_routing::ModelFacts {
                provider: String::from("openrouter"),
                model: String::from("some-model"),
                context: 200_000,
                cost: replen_base::replen_config::CostTier::Low,
                languages: Vec::new(),
                vision: false,
                max_size: 6,
            },
        )?,
    );
    let mut roles = std::collections::BTreeMap::new();
    roles.insert(
        String::from("implementation"),
        vec![String::from("unapproved")],
    );
    let catalog = Catalog::new(
        vec![String::from(FIRST), String::from(SECOND)],
        roles,
        models,
    );

    let decision = catalog.route(&criteria()?);
    assert!(
        decision.chosen().is_none(),
        "an unapproved model was chosen"
    );
    assert_eq!(decision.rejected().len(), 1);
    assert_eq!(
        decision
            .rejected()
            .first()
            .map(replen_base::replen_routing::Rejection::reason),
        Some(&Reason::ProviderNotApproved {
            provider: String::from("openrouter")
        })
    );

    // The refusal is typed and carries the reason, so a report can print why.
    let refused = decision.require().err().ok_or("nothing was refused")?;
    assert_eq!(refused.code(), "routing.no_viable_route");
    assert_eq!(refused.rejected().len(), 1);
    assert!(
        refused.to_string().contains("implementation"),
        "the refusal must name the role: {refused}"
    );

    // And a cascade refuses before it reserves: an unapproved model costs
    // nothing because it is never reached.
    let budget = ledger(4, 100_000)?;
    let providers = Registry::new();
    let cascade = Cascade::new(&decision, &providers, &budget, who()?);
    let error = cascade
        .run(&replen_base::replen_provider::CompletionRequest::new(
            "unused",
        ))
        .err()
        .ok_or("nothing was refused")?;
    assert_eq!(error.code(), "routing.no_viable_route");
    assert_eq!(budget.snapshot().live, 0);
    assert_eq!(budget.snapshot().spent, 0);
    Ok(())
}

#[test]
fn a_fatal_failure_does_not_fall_back() -> Fallible {
    let catalog = catalog()?;
    let decision = catalog.route(&criteria()?);
    // A 400 will fail the same way on the next model, so it must not be tried.
    let first = provider(&[FIRST_MODEL], vec![Scripted::status(400, "bad schema")]);
    let second = provider_bodies(&[SECOND_MODEL], vec![answer_with_usage("never", 1, 1)]);
    let providers = Registry::new().with(FIRST, &first).with(SECOND, &second);
    let budget = ledger(4, 100_000)?;
    let cascade = Cascade::new(&decision, &providers, &budget, who()?);

    let error = cascade
        .run(&replen_base::replen_provider::CompletionRequest::new(
            "unused",
        ))
        .err()
        .ok_or("a 400 was accepted")?;
    assert!(matches!(error, RouteError::Provider { .. }), "{error:?}");
    assert_eq!(error.code(), "provider.refused");
    assert_eq!(second.transport().sends(), 0, "a fatal error fell back");
    assert_eq!(budget.snapshot().spent, 0, "a refused call billed nothing");
    assert_eq!(budget.snapshot().live, 0);
    Ok(())
}

#[test]
fn an_exhausted_chain_reports_every_attempt() -> Fallible {
    let catalog = catalog()?;
    let decision = catalog.route(&criteria()?);
    let first = provider(&[FIRST_MODEL], vec![Scripted::status(503, "overloaded")]);
    let second = provider(&[SECOND_MODEL], vec![Scripted::status(429, "slow down")]);
    let providers = Registry::new().with(FIRST, &first).with(SECOND, &second);
    let budget = ledger(4, 100_000)?;
    let cascade = Cascade::new(&decision, &providers, &budget, who()?);

    let error = cascade
        .run(&replen_base::replen_provider::CompletionRequest::new(
            "unused",
        ))
        .err()
        .ok_or("two failures were accepted")?;
    assert_eq!(error.code(), "routing.exhausted");
    match &error {
        RouteError::Exhausted { attempts, last } => {
            assert_eq!(attempts.len(), 2, "both models must be recorded");
            assert_eq!(attempts[0].route().provider(), FIRST);
            assert_eq!(attempts[1].route().provider(), SECOND);
            assert_eq!(last.code().as_str(), "provider.rate_limited");
        }
        other => return Err(format!("unexpected: {other:?}").into()),
    }
    // Nothing was billed, because both refusals arrived before a body did.
    assert_eq!(budget.snapshot().spent, 0);
    assert_eq!(budget.snapshot().live, 0);
    Ok(())
}

#[test]
fn a_cut_transport_is_a_real_drop() -> Fallible {
    // The double itself, proved: a transport that hands over its head and then
    // errors is the only way this suite can produce a mid-stream failure, so a
    // defect in the double would make the spend test pass for the wrong reason.
    use replen_base::replen_provider::{HttpRequest, Transport};
    use std::io::Read;
    let transport = CuttingTransport::new(String::from("head"));
    let response = transport.send(HttpRequest::post(
        "https://example/v1",
        Vec::new(),
        Vec::new(),
    ))?;
    assert_eq!(response.status(), 200);
    let mut body = response.into_body();
    let mut buffer = [0_u8; 16];
    let read = body.read(&mut buffer)?;
    assert_eq!(&buffer[..read], b"head");
    assert!(body.read(&mut buffer).is_err(), "the drop must be an error");
    assert_eq!(transport.sends(), 1);
    Ok(())
}

#[test]
fn a_fallback_changes_the_provider_never_the_effort() -> Fallible {
    // The profile's own rule: a fallback changes which provider is called, and
    // nothing about how hard the model is asked to think. The first provider is
    // rate limited; the second answers; both must have been asked at the same
    // effort the caller set.
    let catalog = catalog()?;
    let decision = catalog.route(&criteria()?);
    let first = provider(&[FIRST_MODEL], vec![Scripted::status(429, "slow down")]);
    let second = provider_bodies(&[SECOND_MODEL], vec![answer_with_usage("done", 900, 30)]);
    let providers = Registry::new().with(FIRST, &first).with(SECOND, &second);
    let budget = ledger(4, 100_000)?;
    let cascade = Cascade::new(&decision, &providers, &budget, who()?);

    let mut request = replen_base::replen_provider::CompletionRequest::new("unused");
    request.reasoning = Some(replen_base::replen_provider::ReasoningEffort::High);
    let outcome = cascade.run(&request)?;

    assert!(outcome.fell_back(), "a 429 must fall back");
    assert_eq!(outcome.used().provider(), SECOND);

    let effort = |transport: &replen_base::replen_provider::ScriptedTransport| -> Option<String> {
        transport
            .sent()
            .first()
            .and_then(replen_base::replen_provider::HttpRequest::json)
            .and_then(|body| {
                body.get("reasoning_effort")
                    .and_then(|value| value.as_str())
                    .map(str::to_owned)
            })
    };
    assert_eq!(
        effort(first.transport()),
        Some(String::from("high")),
        "the first provider must be asked at the caller's effort"
    );
    assert_eq!(
        effort(second.transport()),
        Some(String::from("high")),
        "the fallback must not downgrade the effort"
    );
    Ok(())
}

#[test]
fn a_malformed_body_mid_stream_does_not_fall_back() -> Fallible {
    // A malformed body is not a transient fault: the same bytes come back
    // whichever model is asked, so routing must fail typed instead of spending
    // a second provider call on a body no model can make parseable.
    let catalog = catalog()?;
    let decision = catalog.route(&criteria()?);
    // The first provider streams a token, then a chunk that is not JSON.
    let first = provider(
        &[FIRST_MODEL],
        vec![Scripted::body(format!(
            "{}data: {{not json}}\n\n",
            fallback_support::text_chunk("half")
        ))],
    );
    let second = provider_bodies(&[SECOND_MODEL], vec![answer_with_usage("never", 1, 1)]);
    let providers = Registry::new().with(FIRST, &first).with(SECOND, &second);
    let budget = ledger(4, 100_000)?;
    let cascade = Cascade::new(&decision, &providers, &budget, who()?);

    let error = cascade
        .run(&replen_base::replen_provider::CompletionRequest::new(
            "unused",
        ))
        .err()
        .ok_or("a malformed body was accepted")?;
    assert!(matches!(error, RouteError::Provider { .. }), "{error:?}");
    assert_eq!(error.code(), "provider.bad_response");
    assert_eq!(
        second.transport().sends(),
        0,
        "a malformed body fell back to a second provider"
    );
    assert_eq!(budget.snapshot().live, 0, "a reservation survived the run");
    Ok(())
}

#[test]
fn a_malformed_body_before_the_call_does_not_fall_back() -> Fallible {
    // The pre-call arm of the same ruling: a request body the provider cannot
    // serialise is `provider.bad_response`, which the adapter classifies as
    // retryable because "one retry, then terminal" is the document's row for it.
    // A model fallback is a different question: the same unbuildable body would
    // fail on every vendor, so it must not be charged to a second provider.
    let catalog = catalog()?;
    let decision = catalog.route(&criteria()?);
    let first = provider(
        &[FIRST_MODEL],
        vec![Scripted::refuse(
            replen_base::replen_provider::Error::bad_response("the request body is not JSON"),
        )],
    );
    let second = provider_bodies(&[SECOND_MODEL], vec![answer_with_usage("never", 1, 1)]);
    let providers = Registry::new().with(FIRST, &first).with(SECOND, &second);
    let budget = ledger(4, 100_000)?;
    let cascade = Cascade::new(&decision, &providers, &budget, who()?);

    let error = cascade
        .run(&replen_base::replen_provider::CompletionRequest::new(
            "unused",
        ))
        .err()
        .ok_or("a pre-call malformed body was accepted")?;
    assert!(matches!(error, RouteError::Provider { .. }), "{error:?}");
    assert_eq!(error.code(), "provider.bad_response");
    assert_eq!(
        second.transport().sends(),
        0,
        "a pre-call malformed body fell back to a second provider"
    );
    assert_eq!(budget.snapshot().spent, 0, "a refused call billed nothing");
    assert_eq!(budget.snapshot().live, 0, "a reservation survived the run");
    Ok(())
}

#[test]
fn a_pre_call_5xx_and_a_dropped_connection_still_fall_back() -> Fallible {
    // The other half of the ruling: the retryable pre-call failures must not be
    // swept up by "malformed is fatal". A 5xx and a connection that never
    // delivered a response are transient, so the next model is tried.
    let catalog = catalog()?;
    let decision = catalog.route(&criteria()?);

    let cases: [(&str, replen_base::replen_provider::Error); 2] = [
        (
            "a 5xx",
            replen_base::replen_provider::Error::Server {
                status: 503,
                message: String::from("overloaded"),
            },
        ),
        (
            "a dropped connection",
            replen_base::replen_provider::Error::Transport {
                message: String::from("the connection reset before a response"),
            },
        ),
    ];

    for (what, refusal) in cases {
        let first = provider(&[FIRST_MODEL], vec![Scripted::refuse(refusal)]);
        let second = provider_bodies(&[SECOND_MODEL], vec![answer_with_usage("done", 900, 30)]);
        let providers = Registry::new().with(FIRST, &first).with(SECOND, &second);
        let budget = ledger(4, 100_000)?;
        let cascade = Cascade::new(&decision, &providers, &budget, who()?);

        let outcome = cascade.run(&replen_base::replen_provider::CompletionRequest::new(
            "unused",
        ))?;
        assert!(outcome.fell_back(), "{what} must fall back");
        assert_eq!(
            outcome.used().provider(),
            SECOND,
            "{what} did not fall back"
        );
        assert_eq!(
            second.transport().sends(),
            1,
            "{what} never reached the second provider"
        );
        assert_eq!(budget.snapshot().live, 0, "{what}: a reservation survived");
    }
    Ok(())
}
