//! SSRF: the refusal happens on the address, before the request leaves.
//!
//! Every test here asserts two things: the refusal, and that the scripted
//! transport was called **zero** times. The second assertion is the one that
//! matters. A client that refused a response would also pass a test that only
//! looked at the error, and it would be a client that had already sent the
//! request.

#[path = "support/ssrf.rs"]
pub mod support;

use std::sync::Arc;

use replen_base::replen_net::{IpClass, IpPolicy, NetError, NetworkMode, Policy, Request};
use replen_base::replen_testkit::TempDir;

use support::{ScriptedResolver, ScriptedTransport, https_for, sa, sa6, scripted_client};

type Fallible = Result<(), Box<dyn std::error::Error>>;

#[test]
fn private_address_denied() -> Fallible {
    let dir = TempDir::new("net-ssrf-private")?;
    let cases = [
        ("files.example.com", sa(10, 0, 0, 1, 443)),
        ("intranet.example.com", sa(192, 168, 1, 10, 443)),
        ("corp.example.com", sa(172, 16, 5, 4, 443)),
    ];
    for (host, address) in cases {
        let resolver = Arc::new(ScriptedResolver::new().answer(host, vec![address]));
        let transport = Arc::new(ScriptedTransport::new());
        let log = Arc::new(support::CapturingLog::new());
        let client = scripted_client(
            https_for(&[host]),
            Arc::clone(&resolver),
            Arc::clone(&transport),
            log,
            dir.path(),
        )?;
        let url = format!("https://{host}/index");
        let refused = client.send(&Request::get(&url)).err();
        assert!(
            matches!(
                refused,
                Some(NetError::AddressDenied {
                    class: IpClass::Private,
                    ..
                })
            ),
            "{host}: {refused:?}"
        );
        assert_eq!(
            transport.calls(),
            0,
            "{host}: a private address must be refused before the request leaves"
        );
        assert_eq!(resolver.calls(), 1, "{host}: the name is resolved once");
    }
    Ok(())
}

#[test]
fn the_metadata_address_is_refused_by_name() -> Fallible {
    let dir = TempDir::new("net-ssrf-metadata")?;
    // The host is allowlisted and the address is the one the classic attack
    // wants. Only the address check can refuse this.
    let resolver = Arc::new(
        ScriptedResolver::new().answer("metadata.example.com", vec![sa(169, 254, 169, 254, 443)]),
    );
    let transport = Arc::new(ScriptedTransport::new());
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        https_for(&["metadata.example.com"]),
        resolver,
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get(
            "https://metadata.example.com/latest/meta-data/",
        ))
        .err();
    match refused {
        Some(NetError::AddressDenied {
            class: IpClass::Metadata,
            address,
            ..
        }) => {
            assert_eq!(address.to_string(), "169.254.169.254");
        }
        other => return Err(format!("expected a metadata refusal, got {other:?}").into()),
    }
    let rendered = client
        .send(&Request::get(
            "https://metadata.example.com/latest/meta-data/",
        ))
        .err()
        .map_or_default(|error| error.to_string());
    assert!(rendered.contains("169.254.169.254"), "{rendered}");
    assert!(rendered.contains("metadata"), "{rendered}");
    assert_eq!(transport.calls(), 0);
    Ok(())
}

#[test]
fn link_local_and_loopback_and_shared_are_each_refused_by_class() -> Fallible {
    let dir = TempDir::new("net-ssrf-classes")?;
    let cases = [
        (
            "link.example.com",
            sa(169, 254, 1, 1, 443),
            IpClass::LinkLocal,
        ),
        ("loop.example.com", sa(127, 0, 0, 1, 443), IpClass::Loopback),
        ("cgnat.example.com", sa(100, 64, 0, 1, 443), IpClass::Shared),
        (
            "ula.example.com",
            sa6("fd00::1".parse()?, 443),
            IpClass::UniqueLocal,
        ),
        (
            "v6loop.example.com",
            sa6(std::net::Ipv6Addr::LOCALHOST, 443),
            IpClass::Loopback,
        ),
    ];
    for (host, address, expected) in cases {
        let resolver = Arc::new(ScriptedResolver::new().answer(host, vec![address]));
        let transport = Arc::new(ScriptedTransport::new());
        let log = Arc::new(support::CapturingLog::new());
        let client = scripted_client(
            https_for(&[host]),
            resolver,
            Arc::clone(&transport),
            log,
            dir.path(),
        )?;
        let url = format!("https://{host}/x");
        let refused = client.send(&Request::get(&url)).err();
        assert!(
            matches!(
                refused,
                Some(NetError::AddressDenied { class, .. }) if class == expected
            ),
            "{host}: expected {expected}, got {refused:?}"
        );
        assert_eq!(transport.calls(), 0, "{host}");
    }
    Ok(())
}

#[test]
fn an_ipv4_mapped_metadata_address_is_refused() -> Fallible {
    let dir = TempDir::new("net-ssrf-mapped")?;
    // ::ffff:169.254.169.254 is the metadata endpoint spelled in IPv6. A filter
    // that read only the IPv6 prefix would let this through.
    let mapped = std::net::Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0xa9fe, 0xa9fe);
    let resolver =
        Arc::new(ScriptedResolver::new().answer("mapped.example.com", vec![sa6(mapped, 443)]));
    let transport = Arc::new(ScriptedTransport::new());
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        https_for(&["mapped.example.com"]),
        resolver,
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://mapped.example.com/x"))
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
    assert_eq!(transport.calls(), 0);
    Ok(())
}

#[test]
fn one_denied_address_refuses_the_whole_name() -> Fallible {
    let dir = TempDir::new("net-ssrf-mixed")?;
    let resolver = Arc::new(ScriptedResolver::new().answer(
        "mixed.example.com",
        vec![sa(93, 184, 216, 34, 443), sa(10, 0, 0, 5, 443)],
    ));
    let transport = Arc::new(ScriptedTransport::new());
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        https_for(&["mixed.example.com"]),
        resolver,
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://mixed.example.com/x"))
        .err();
    assert!(
        matches!(refused, Some(NetError::AddressDenied { .. })),
        "a name answering with one allowed and one denied address must be refused: {refused:?}"
    );
    assert_eq!(transport.calls(), 0);
    Ok(())
}

#[test]
fn a_file_url_is_refused_by_name() -> Fallible {
    let dir = TempDir::new("net-ssrf-file")?;
    let resolver = Arc::new(ScriptedResolver::new());
    let transport = Arc::new(ScriptedTransport::new());
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        https_for(&["example.com"]),
        Arc::clone(&resolver),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client.send(&Request::get("file:///etc/passwd")).err();
    assert!(
        matches!(refused, Some(NetError::SchemeDenied { ref scheme }) if scheme == "file"),
        "{refused:?}"
    );
    assert_eq!(transport.calls(), 0);
    assert_eq!(
        resolver.calls(),
        0,
        "a refused scheme is refused before anything is resolved"
    );
    Ok(())
}

#[test]
fn a_host_outside_the_allowlist_is_refused_before_it_is_resolved() -> Fallible {
    let dir = TempDir::new("net-ssrf-allowlist")?;
    let resolver = Arc::new(
        ScriptedResolver::new().answer("other.example.com", vec![sa(93, 184, 216, 34, 443)]),
    );
    let transport = Arc::new(ScriptedTransport::new());
    let log = Arc::new(support::CapturingLog::new());
    let client = scripted_client(
        https_for(&["example.com"]),
        Arc::clone(&resolver),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://other.example.com/x"))
        .err();
    assert!(
        matches!(refused, Some(NetError::HostDenied { .. })),
        "{refused:?}"
    );
    assert_eq!(transport.calls(), 0);
    assert_eq!(
        resolver.calls(),
        0,
        "an unlisted host must not even be resolved"
    );
    Ok(())
}

#[test]
fn loopback_is_admitted_only_by_an_explicit_policy() -> Fallible {
    let dir = TempDir::new("net-ssrf-loopback-policy")?;
    let resolver =
        Arc::new(ScriptedResolver::new().answer("local.example.com", vec![sa(127, 0, 0, 1, 443)]));
    let transport = Arc::new(ScriptedTransport::new());
    let log = Arc::new(support::CapturingLog::new());
    let policy = https_for(&["local.example.com"]);
    let strict = scripted_client(
        policy.clone(),
        Arc::clone(&resolver),
        Arc::clone(&transport),
        Arc::clone(&log),
        dir.path(),
    )?;
    assert!(
        matches!(
            strict
                .send(&Request::get("https://local.example.com/x"))
                .err(),
            Some(NetError::AddressDenied {
                class: IpClass::Loopback,
                ..
            })
        ),
        "loopback is denied by default"
    );

    let open = scripted_client(policy, resolver, Arc::clone(&transport), log, dir.path())?
        .with_ip_policy(IpPolicy::with_loopback());
    let answer = open.send(&Request::get("https://local.example.com/x"));
    assert!(answer.is_ok(), "{answer:?}");
    assert_eq!(transport.calls(), 1, "the request is allowed and is made");
    Ok(())
}

#[test]
fn a_deadline_of_zero_refuses_before_the_first_request() -> Fallible {
    let dir = TempDir::new("net-ssrf-deadline")?;
    let resolver =
        Arc::new(ScriptedResolver::new().answer("example.com", vec![sa(93, 184, 216, 34, 443)]));
    let transport = Arc::new(ScriptedTransport::new());
    let log = Arc::new(support::CapturingLog::new());
    let policy = https_for(&["example.com"]).with_deadline(std::time::Duration::ZERO);
    let client = scripted_client(policy, resolver, Arc::clone(&transport), log, dir.path())?;
    let refused = client.send(&Request::get("https://example.com/x")).err();
    assert!(
        matches!(refused, Some(NetError::Timeout { .. })),
        "{refused:?}"
    );
    assert_eq!(
        transport.calls(),
        0,
        "a deadline that has already run out must not send anything"
    );
    Ok(())
}

#[test]
fn a_request_over_the_cap_is_refused_before_the_request_is_built() -> Fallible {
    let dir = TempDir::new("net-ssrf-request-cap")?;
    let resolver = Arc::new(ScriptedResolver::new());
    let transport = Arc::new(ScriptedTransport::new());
    let log = Arc::new(support::CapturingLog::new());
    let policy: Policy = https_for(&["example.com"]).with_max_request_bytes(16);
    let client = scripted_client(
        policy,
        Arc::clone(&resolver),
        Arc::clone(&transport),
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://example.com/x").body(vec![b'a'; 64]))
        .err();
    assert!(
        matches!(refused, Some(NetError::RequestTooLarge { .. })),
        "{refused:?}"
    );
    assert_eq!(transport.calls(), 0);
    assert_eq!(
        resolver.calls(),
        0,
        "the cap is checked before the target is parsed and resolved, so a request \
         that is too large is never even built"
    );
    Ok(())
}

#[test]
fn the_off_mode_resolves_and_sends_nothing() -> Fallible {
    let dir = TempDir::new("net-ssrf-off")?;
    let resolver =
        Arc::new(ScriptedResolver::new().answer("example.com", vec![sa(93, 184, 216, 34, 443)]));
    let transport = Arc::new(ScriptedTransport::new());
    let client = replen_base::replen_net::Client::new(
        https_for(&["example.com"]),
        NetworkMode::Off,
        dir.path(),
    )?
    .with_resolver(Arc::clone(&resolver))
    .with_transport(Arc::clone(&transport));
    let refused = client.send(&Request::get("https://example.com/x")).err();
    assert!(matches!(refused, Some(NetError::NetworkOff)), "{refused:?}");
    assert_eq!(resolver.calls(), 0, "off resolves nothing");
    assert_eq!(transport.calls(), 0, "off sends nothing");
    Ok(())
}
