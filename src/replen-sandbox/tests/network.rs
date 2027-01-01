//! The three network modes, and why there is no fourth.
//!
//! A boolean would be one value that means "we could not apply the restriction"
//! and "nothing is restricted" at the same time. These tests pin the three
//! values, the refusal that keeps `proxy` loopback, and the one property a
//! reader has to be able to trust: `off` permits no port at all.

use replen_base::replen_sandbox::{Endpoint, NetworkMode};

#[test]
fn the_three_modes_are_distinct_values() {
    let off = NetworkMode::Off;
    let on = NetworkMode::On;
    let proxy = NetworkMode::parse("proxy:127.0.0.1:3128");
    assert!(proxy.is_ok(), "a loopback proxy is a mode");
    let Ok(proxy) = proxy else { return };
    assert_ne!(off, on);
    assert_ne!(off, proxy);
    assert_ne!(on, proxy);
}

#[test]
fn off_permits_no_port_and_on_permits_every_port() {
    assert!(!NetworkMode::Off.allows_port(80));
    assert!(!NetworkMode::Off.allows_port(3128));
    assert!(NetworkMode::On.allows_port(80));
    assert!(NetworkMode::On.allows_port(3128));
}

#[test]
fn proxy_permits_one_port_and_only_that_port() {
    let proxy = NetworkMode::parse("proxy:127.0.0.1:3128");
    let proxy = match proxy {
        Ok(proxy) => proxy,
        Err(error) => panic!("a loopback proxy must parse: {error}"),
    };
    assert!(proxy.allows_port(3128));
    assert!(!proxy.allows_port(3129));
    assert!(!proxy.allows_port(80));
}

#[test]
fn only_off_needs_a_network_namespace() {
    assert!(NetworkMode::Off.needs_namespace());
    assert!(!NetworkMode::On.needs_namespace());
    let proxy = NetworkMode::parse("proxy:127.0.0.1:3128");
    if let Ok(proxy) = proxy {
        assert!(
            !proxy.needs_namespace(),
            "proxy narrows TCP with a ruleset; a namespace would also cut it off from the proxy"
        );
    }
}

#[test]
fn a_proxy_that_is_not_loopback_is_refused_and_named() {
    let error = NetworkMode::parse("proxy:10.1.2.3:3128");
    let refusal = match error {
        Ok(mode) => panic!("a remote proxy must be refused, got {mode}"),
        Err(refusal) => refusal.to_string(),
    };
    assert!(
        refusal.contains("10.1.2.3"),
        "the refusal must name the endpoint: {refusal}"
    );
    assert!(
        refusal.contains("loopback"),
        "the refusal must say what the rule is: {refusal}"
    );
}

#[test]
fn a_name_that_is_not_a_mode_is_refused() {
    let error = NetworkMode::parse("sometimes");
    let refusal = match error {
        Ok(mode) => panic!("`sometimes` must not parse, got {mode}"),
        Err(refusal) => refusal.to_string(),
    };
    assert!(
        refusal.contains("off") && refusal.contains("proxy"),
        "the refusal must name the three modes: {refusal}"
    );
}

#[test]
fn the_wire_form_round_trips() {
    for text in ["off", "on", "proxy:127.0.0.1:3128", "proxy:[::1]:8080"] {
        let mode = NetworkMode::parse(text);
        let mode = match mode {
            Ok(mode) => mode,
            Err(error) => panic!("{text} must parse: {error}"),
        };
        assert_eq!(mode.wire(), text, "the wire form must round trip");
    }
}

#[test]
fn an_endpoint_knows_what_loopback_is() {
    for text in [
        "127.0.0.1:1",
        "localhost:65535",
        "[::1]:3128",
        "127.5.5.5:9",
        "ip6-localhost:3128",
    ] {
        let endpoint = Endpoint::parse(text);
        match endpoint {
            Ok(endpoint) => assert!(endpoint.is_loopback(), "{text} must be loopback"),
            Err(error) => panic!("{text} must parse: {error}"),
        }
    }
    match Endpoint::parse("example.com:80") {
        Ok(endpoint) => assert!(!endpoint.is_loopback(), "example.com is not loopback"),
        Err(error) => panic!("example.com:80 must parse: {error}"),
    }
}

#[test]
fn an_endpoint_url_brackets_an_ipv6_literal() {
    for (text, expected) in [
        ("127.0.0.1:3128", "http://127.0.0.1:3128"),
        ("[::1]:3128", "http://[::1]:3128"),
    ] {
        let endpoint = Endpoint::parse(text);
        match endpoint {
            Ok(endpoint) => assert_eq!(endpoint.url(), expected, "{text}"),
            Err(error) => panic!("{text} must parse: {error}"),
        }
    }
}

#[test]
fn a_port_that_is_not_a_port_is_refused() {
    assert!(Endpoint::parse("127.0.0.1:0").is_err());
    assert!(Endpoint::parse("127.0.0.1:http").is_err());
    assert!(Endpoint::parse("127.0.0.1").is_err());
    assert!(Endpoint::parse(":3128").is_err());
}

#[test]
fn the_kernel_default_is_off() {
    assert_eq!(NetworkMode::default_for_kernel(), NetworkMode::Off);
}
