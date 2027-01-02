//! The network mode is obeyed, not decided.
//!
//! `off` means no request at all, `proxy` means through the proxy, `on` means
//! direct with the host policy still applied. The scripted transport records the
//! route it was handed, so "the client obeyed the mode" is an assertion about
//! what the client built rather than about what a log said.

#[path = "support/mode.rs"]
pub mod support;

use std::sync::Arc;

use replen_base::replen_net::{Client, IpClass, NetError, NetworkMode, ProxyEndpoint, Request};
use replen_base::replen_testkit::TempDir;

use support::{ScriptedResolver, ScriptedTransport, https_for, sa, scripted_client};

type Fallible = Result<(), Box<dyn std::error::Error>>;

fn resolver() -> ScriptedResolver {
    ScriptedResolver::new()
        .answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)])
        .answer("private.example.com", vec![sa(10, 0, 0, 5, 443)])
}

#[test]
fn off_mode_sends_nothing() -> Fallible {
    let dir = TempDir::new("net-mode-off")?;
    let resolver = Arc::new(resolver());
    let transport = Arc::new(ScriptedTransport::new());
    let client = Client::new(
        https_for(&["docs.example.com"]),
        NetworkMode::Off,
        dir.path(),
    )?
    .with_resolver(Arc::clone(&resolver))
    .with_transport(Arc::clone(&transport));
    assert_eq!(client.mode(), &NetworkMode::Off);
    let refused = client
        .send(&Request::get("https://docs.example.com/x"))
        .err();
    assert!(matches!(refused, Some(NetError::NetworkOff)), "{refused:?}");
    assert_eq!(resolver.calls(), 0, "off resolves nothing");
    assert_eq!(transport.calls(), 0, "off sends nothing");
    Ok(())
}

#[test]
fn proxy_mode_routes_through_the_proxy() -> Fallible {
    let dir = TempDir::new("net-mode-proxy")?;
    let transport = Arc::new(ScriptedTransport::new());
    let endpoint = ProxyEndpoint::parse("127.0.0.1:3128")?;
    let mode = NetworkMode::Proxy(endpoint.clone());
    let client = Client::new(https_for(&["docs.example.com"]), mode, dir.path())?
        .with_resolver(Arc::new(resolver()))
        .with_transport(Arc::clone(&transport));
    let answer = client.send(&Request::get("https://docs.example.com/x"));
    assert!(answer.is_ok(), "{answer:?}");
    let seen = transport.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].route,
        replen_base::replen_net::Route::Proxy(endpoint),
        "proxy mode must hand the request to the proxy, not dial it"
    );
    assert_eq!(
        seen[0].addresses,
        vec![sa(93, 184, 216, 34, 443)],
        "the target is still resolved and checked before the handover"
    );
    Ok(())
}

#[test]
fn on_mode_is_direct() -> Fallible {
    let dir = TempDir::new("net-mode-on")?;
    let transport = Arc::new(ScriptedTransport::new());
    let client = scripted_client(
        https_for(&["docs.example.com"]),
        Arc::new(resolver()),
        Arc::clone(&transport),
        Arc::new(support::CapturingLog::new()),
        dir.path(),
    )?;
    let answer = client.send(&Request::get("https://docs.example.com/x"));
    assert!(answer.is_ok(), "{answer:?}");
    let seen = transport.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].route, replen_base::replen_net::Route::Direct);
    Ok(())
}

#[test]
fn proxy_mode_still_refuses_a_private_address() -> Fallible {
    let dir = TempDir::new("net-mode-proxy-private")?;
    let transport = Arc::new(ScriptedTransport::new());
    let mode = NetworkMode::Proxy(ProxyEndpoint::parse("127.0.0.1:3128")?);
    let client = Client::new(https_for(&["private.example.com"]), mode, dir.path())?
        .with_resolver(Arc::new(resolver()))
        .with_transport(Arc::clone(&transport));
    let refused = client
        .send(&Request::get("https://private.example.com/x"))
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
    assert_eq!(
        transport.calls(),
        0,
        "the proxy is never asked about a target the address check refused"
    );
    Ok(())
}

#[test]
fn a_mode_written_by_the_sandbox_is_understood_here() -> Fallible {
    // The wire form is the boundary between `replen-sandbox` and this crate, so
    // the three strings it writes are the three strings that must parse, and a
    // remote proxy must be refused by both.
    for text in ["off", "on", "proxy:127.0.0.1:3128"] {
        let mode = NetworkMode::parse(text)?;
        assert_eq!(mode.wire(), text);
    }
    assert!(matches!(
        NetworkMode::parse("proxy:10.0.0.1:3128"),
        Err(NetError::ProxyNotLoopback { .. })
    ));
    assert!(matches!(
        NetworkMode::parse("proxy:127.0.0.1:3128"),
        Ok(NetworkMode::Proxy(_))
    ));
    Ok(())
}

#[test]
fn the_default_mode_is_off() {
    assert_eq!(NetworkMode::default_for_client(), NetworkMode::Off);
}
