//! Redirects: every hop is a new request that has to earn its way out.
//!
//! The bug this file exists to catch is a client that checks the first target
//! and lets the library follow the rest. Each test therefore asserts the number
//! of requests the scripted transport saw, because "the chain was refused" and
//! "the chain was refused after the second hop had already been sent" are the
//! same error and very different outcomes.

#[path = "support/redirect.rs"]
pub mod support;

use std::sync::Arc;

use replen_base::replen_net::{IpClass, Method, NetError, Request};
use replen_base::replen_testkit::TempDir;

use support::{Reply, ScriptedResolver, ScriptedTransport, sa, scripted_client};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// The policy these tests start from: two ordinary hosts, plus the metadata
/// address allowlisted on purpose.
///
/// The metadata address is *in* the allowlist so that the only thing that can
/// refuse it is the address check. A test where the allowlist refused it would
/// prove the allowlist, which is not the property in question.
fn permissive_policy() -> replen_base::replen_net::Policy {
    support::https_for(&["docs.example.com", "mirror.example.com", "169.254.169.254"]).allow_http()
}

fn resolver() -> ScriptedResolver {
    ScriptedResolver::new()
        .answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)])
        .answer("mirror.example.com", vec![sa(93, 184, 216, 35, 443)])
        .answer("169.254.169.254", vec![sa(169, 254, 169, 254, 80)])
        .answer("intranet.example.com", vec![sa(10, 0, 0, 5, 443)])
}

#[test]
fn redirect_rechecked() -> Fallible {
    let dir = TempDir::new("net-redirect-rechecked")?;
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::redirect(
        302,
        "http://169.254.169.254/latest/meta-data/",
    )));
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        permissive_policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/start"))
        .err();
    match refused {
        Some(NetError::AddressDenied {
            class,
            address,
            host,
        }) => {
            assert_eq!(class, IpClass::Metadata);
            assert_eq!(address.to_string(), "169.254.169.254");
            assert_eq!(host, "169.254.169.254");
        }
        other => {
            return Err(format!(
                "a redirect to the metadata endpoint must be refused by address, got {other:?}"
            )
            .into());
        }
    }
    assert_eq!(
        transport.calls(),
        1,
        "the first hop was made and the second never was: the redirect is checked \
         before it is followed"
    );
    Ok(())
}

#[test]
fn a_redirect_to_a_private_name_is_refused() -> Fallible {
    let dir = TempDir::new("net-redirect-private")?;
    let transport = Arc::new(
        ScriptedTransport::new().reply(Reply::redirect(302, "https://intranet.example.com/admin")),
    );
    let log = Arc::new(support::CapturingLog::new());
    let policy = permissive_policy().allow(
        replen_base::replen_net::AllowRule::host("intranet.example.com")
            .map_err(|error| error.to_string())?,
    );
    let client = scripted_client(
        policy,
        Arc::new(resolver()),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/start"))
        .err();
    assert!(
        matches!(
            refused,
            Some(NetError::AddressDenied {
                class: IpClass::Private,
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(transport.calls(), 1);
    Ok(())
}

#[test]
fn a_redirect_to_a_host_outside_the_allowlist_is_refused() -> Fallible {
    let dir = TempDir::new("net-redirect-allowlist")?;
    let transport = Arc::new(
        ScriptedTransport::new().reply(Reply::redirect(302, "https://evil.example.org/x")),
    );
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        permissive_policy(),
        Arc::new(resolver().answer("evil.example.org", vec![sa(93, 184, 216, 40, 443)])),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/start"))
        .err();
    assert!(
        matches!(refused, Some(NetError::HostDenied { ref host }) if host == "evil.example.org"),
        "{refused:?}"
    );
    assert_eq!(transport.calls(), 1);
    Ok(())
}

#[test]
fn a_redirect_to_a_file_url_is_refused_by_scheme() -> Fallible {
    let dir = TempDir::new("net-redirect-file")?;
    let transport =
        Arc::new(ScriptedTransport::new().reply(Reply::redirect(302, "file:///etc/passwd")));
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        permissive_policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/start"))
        .err();
    assert!(
        matches!(refused, Some(NetError::SchemeDenied { ref scheme }) if scheme == "file"),
        "{refused:?}"
    );
    assert_eq!(transport.calls(), 1);
    Ok(())
}

#[test]
fn a_redirect_chain_is_bounded_and_the_bound_is_what_stops_it() -> Fallible {
    let dir = TempDir::new("net-redirect-chain")?;
    let transport = Arc::new(
        ScriptedTransport::new().repeat(&Reply::redirect(302, "https://docs.example.com/next"), 20),
    );
    let log = Arc::new(support::CapturingLog::new());
    let policy = permissive_policy().with_max_redirects(5);
    let client = scripted_client(
        policy,
        Arc::new(resolver()),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/start"))
        .err();
    assert!(
        matches!(refused, Some(NetError::TooManyRedirects { limit: 5 })),
        "{refused:?}"
    );
    assert_eq!(
        transport.calls(),
        6,
        "five redirects are followed and the sixth is refused: no more, no fewer"
    );
    Ok(())
}

#[test]
fn a_chain_that_ends_at_the_metadata_endpoint_is_refused_at_the_last_hop() -> Fallible {
    let dir = TempDir::new("net-redirect-chain-metadata")?;
    // Two hops: an ordinary host, then a mirror, then the metadata endpoint.
    // A client that checked only the first hop would follow all three.
    let transport = Arc::new(
        ScriptedTransport::new()
            .reply(Reply::redirect(302, "https://mirror.example.com/hop"))
            .reply(Reply::redirect(
                307,
                "http://169.254.169.254/latest/meta-data/",
            )),
    );
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        permissive_policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/start"))
        .err();
    assert!(
        matches!(
            refused,
            Some(NetError::AddressDenied {
                class: IpClass::Metadata,
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(
        transport.calls(),
        2,
        "both ordinary hops were made and the metadata hop never was"
    );
    Ok(())
}

#[test]
fn a_redirect_without_a_location_is_refused() -> Fallible {
    let dir = TempDir::new("net-redirect-location")?;
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Status {
        status: 302,
        headers: Vec::new(),
        body: b"gone".to_vec(),
    }));
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        permissive_policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/start"))
        .err();
    assert!(
        matches!(
            refused,
            Some(NetError::RedirectWithoutLocation { status: 302, .. })
        ),
        "{refused:?}"
    );
    assert_eq!(transport.calls(), 1);
    Ok(())
}

#[test]
fn a_redirect_to_another_origin_drops_the_credentials() -> Fallible {
    let dir = TempDir::new("net-redirect-credentials")?;
    let transport = Arc::new(
        ScriptedTransport::new().reply(Reply::redirect(302, "https://mirror.example.com/next")),
    );
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        permissive_policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let answer = client.send(
        &Request::get("https://docs.example.com/start")
            .header("authorization", "Bearer canary-2f9a1b7c")
            .header("cookie", "session=canary-5d6e7f80")
            .header("accept", "application/json"),
    );
    assert!(answer.is_ok(), "{answer:?}");
    let seen = transport.seen();
    assert_eq!(seen.len(), 2);
    assert!(
        seen[0].headers.contains("authorization"),
        "the first hop carries the credential it was given"
    );
    assert!(
        !seen[1].headers.contains("authorization"),
        "a redirect to another origin must not carry the credential: {:?}",
        seen[1].headers
    );
    assert!(!seen[1].headers.contains("cookie"));
    assert!(
        seen[1].headers.contains("accept"),
        "an ordinary header is kept"
    );
    Ok(())
}

#[test]
fn a_redirect_carries_no_caller_host_or_hop_header() -> Fallible {
    let dir = TempDir::new("net-redirect-hop-headers")?;
    let transport = Arc::new(
        ScriptedTransport::new().reply(Reply::redirect(302, "https://mirror.example.com/next")),
    );
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        permissive_policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    // `docs.example.com` resolves to an allowlisted address, and `host` names a
    // virtual host the policy never checked. A caller must not be able to route
    // the request there, on this hop or on a redirect's.
    let answer = client.send(
        &Request::get("https://docs.example.com/start")
            .header("host", "evil.example.net")
            .header("content-length", "999")
            .header("transfer-encoding", "chunked")
            .header("forwarded", "for=10.0.0.1;host=evil.example.net")
            .header("x-forwarded-host", "evil.example.net")
            .header("x-forwarded-server", "evil.example.net")
            .header("x-real-ip", "10.0.0.1")
            .header("x-request-id", "keep-me")
            .header("accept", "application/json"),
    );
    assert!(answer.is_ok(), "{answer:?}");
    let seen = transport.seen();
    assert_eq!(seen.len(), 2);
    for (index, hop) in seen.iter().enumerate() {
        for name in replen_base::replen_net::headers::RESERVED
            .iter()
            .copied()
            .chain(["x-forwarded-server"])
        {
            assert!(
                !hop.headers.contains(name),
                "hop {index} carries a caller `{name}` the client writes itself: {:?}",
                hop.headers
            );
        }
        assert!(
            hop.headers.contains("accept"),
            "an ordinary header is kept on hop {index}"
        );
        assert!(
            hop.headers.contains("x-request-id"),
            "a header outside the reserved names crosses on hop {index}"
        );
    }
    Ok(())
}

#[test]
fn a_redirect_within_the_same_origin_keeps_the_credentials() -> Fallible {
    let dir = TempDir::new("net-redirect-same-origin")?;
    let transport = Arc::new(
        ScriptedTransport::new().reply(Reply::redirect(302, "https://docs.example.com/next")),
    );
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        permissive_policy(),
        Arc::new(resolver()),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let answer = client.send(
        &Request::get("https://docs.example.com/start")
            .header("authorization", "Bearer token-1234"),
    );
    assert!(answer.is_ok(), "{answer:?}");
    let seen = transport.seen();
    assert_eq!(seen.len(), 2);
    assert!(
        seen[1].headers.contains("authorization"),
        "the same origin is the same party"
    );
    Ok(())
}

#[test]
fn a_post_becomes_a_get_on_303_and_keeps_its_body_on_307() -> Fallible {
    let dir = TempDir::new("net-redirect-method")?;
    for (status, expected_method, expected_body) in
        [(303_u16, Method::Get, false), (307_u16, Method::Post, true)]
    {
        let transport = Arc::new(
            ScriptedTransport::new()
                .reply(Reply::redirect(status, "https://docs.example.com/next")),
        );
        let log = Arc::new(support::CapturingLog::new());
        let policy = permissive_policy().allow_method(Method::Post);
        let client = scripted_client(
            policy,
            Arc::new(resolver()),
            Arc::clone(&transport),
            log,
            dir.path(),
        )?;
        let answer = client.send(
            &Request::new(Method::Post, "https://docs.example.com/start").body(b"payload".to_vec()),
        );
        assert!(answer.is_ok(), "{status}: {answer:?}");
        let seen = transport.seen();
        assert_eq!(seen.len(), 2, "{status}");
        assert_eq!(seen[1].method, expected_method.as_str(), "{status}");
        assert_eq!(seen[1].body.is_some(), expected_body, "{status}");
    }
    Ok(())
}
