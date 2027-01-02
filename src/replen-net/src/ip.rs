//! Which addresses a request may reach, decided before the socket opens.
//!
//! A host allowlist is not an SSRF defence on its own. `files.example.com` is
//! an allowed name right up until the resolver answers `169.254.169.254`, and
//! the classic failure is a client that checks the *name* and lets the
//! *address* through. So the check here runs on the answer, not on the
//! question: every address a name resolves to is classified, and one denied
//! address refuses the whole name.
//!
//! # The ranges, and why each one is here
//!
//! | Class | Range | Why a request must not reach it |
//! |---|---|---|
//! | `loopback` | `127.0.0.0/8`, `::1` | the daemon's own admin surfaces, and every local service that trusts the machine |
//! | `private` | `10/8`, `172.16/12`, `192.168/16` | the network the machine is on |
//! | `link-local` | `169.254/16`, `fe80::/10` | autoconfiguration, and the metadata endpoint lives inside it |
//! | `metadata` | `169.254.169.254`, `fd00:ec2::254` | cloud instance credentials, the single most valuable SSRF target |
//! | `unique-local` | `fc00::/7` | the IPv6 equivalent of `10/8` |
//! | `shared` | `100.64/10` | carrier-grade NAT: somebody else's private network |
//! | `unspecified` | `0.0.0.0`, `::` | on Linux, dialling it reaches the local host |
//! | `multicast` | `224/4`, `ff00::/8` | never an HTTP server |
//! | `broadcast` | `255.255.255.255` | never an HTTP server |
//! | `reserved` | `240/4`, `0/8`, `198.18/15` | never a public server: unassigned, or the RFC 2544 benchmarking range |
//!
//! An IPv6 address that embeds an IPv4 one is classified by the address it
//! embeds, because a filter that only looks at the IPv6 prefix is a filter with
//! a way around it. Four spellings are read:
//!
//! - `::ffff:a.b.c.d`, the IPv4-mapped form;
//! - `::a.b.c.d`, the deprecated IPv4-compatible form;
//! - `2002:aabb:ccdd::/48`, 6to4, whose first 32 bits after the prefix are the
//!   IPv4 address;
//! - `64:ff9b::/96`, the NAT64 well-known prefix.
//!
//! Teredo (`2001:0::/32`) embeds two IPv4 addresses: the Teredo server's, and
//! the client's XOR-obfuscated with `0xffff`. The client's is the one a request
//! would end up talking to, so that is the one classified.
//!
//! Documentation ranges (`192.0.2.0/24`, `2001:db8::/32`) are *not* denied.
//! They are unroutable, which makes them safe, and a test or a fixture that
//! wants an address that is neither private nor reachable should be able to say
//! so without arguing with this table.
//!
//! # Loopback is a choice, and only loopback
//!
//! `strict` is the default and denies loopback. [`IpPolicy::with_loopback`]
//! re-admits it, for the two callers that genuinely mean it: a test against a
//! listener on this machine, and a daemon talking to a local model server.
//! Nothing re-admits `metadata`, `private` or `link-local`: those are not a
//! deployment choice, they are the addresses an SSRF attempt wants, and a switch
//! that turns the protection off is a switch somebody eventually turns off.

use core::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::replen_net::error::NetError;

/// What kind of address a denied one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IpClass {
    /// This machine.
    Loopback,
    /// The local network.
    Private,
    /// Autoconfiguration, which is where the metadata endpoint lives.
    LinkLocal,
    /// A cloud instance metadata endpoint.
    Metadata,
    /// The IPv6 equivalent of a private range.
    UniqueLocal,
    /// `0.0.0.0` or `::`.
    Unspecified,
    /// Carrier-grade NAT.
    Shared,
    /// Never an HTTP server.
    Multicast,
    /// Never an HTTP server.
    Broadcast,
    /// Never assigned.
    Reserved,
}

impl IpClass {
    /// The name this class is refused by.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Loopback => "loopback",
            Self::Private => "private",
            Self::LinkLocal => "link-local",
            Self::Metadata => "metadata",
            Self::UniqueLocal => "unique-local",
            Self::Unspecified => "unspecified",
            Self::Shared => "shared",
            Self::Multicast => "multicast",
            Self::Broadcast => "broadcast",
            Self::Reserved => "reserved",
        }
    }
}

impl fmt::Display for IpClass {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// What an address check admits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpPolicy {
    loopback: bool,
}

impl IpPolicy {
    /// Deny everything in the table above, loopback included.
    #[must_use]
    pub const fn strict() -> Self {
        Self { loopback: false }
    }

    /// The strict policy, with loopback re-admitted.
    ///
    /// For a listener on this machine and a local service the daemon owns.
    /// Nothing else in the table moves.
    #[must_use]
    pub const fn with_loopback() -> Self {
        Self { loopback: true }
    }

    /// Whether loopback is admitted.
    #[must_use]
    pub const fn allows_loopback(self) -> bool {
        self.loopback
    }

    /// The class that denies `ip`, or `None` when it is allowed.
    ///
    /// The answer is a class rather than a boolean because the refusal has to
    /// name it: `169.254.169.254 is a metadata address` tells an operator what
    /// happened, and `denied` does not.
    #[must_use]
    pub fn classify(self, ip: IpAddr) -> Option<IpClass> {
        match ip {
            IpAddr::V4(address) => classify_v4(address),
            IpAddr::V6(address) => {
                if let Some(embedded) = embedded_v4(address) {
                    return classify_v4(embedded);
                }
                classify_v6(address)
            }
        }
        .filter(|class| !(self.loopback && *class == IpClass::Loopback))
    }

    /// Refuse `host` unless every address it resolved to is allowed.
    ///
    /// One denied address refuses the name. A name that resolves to a public
    /// address and a private one is a rebinding attempt in progress, and
    /// picking the allowed answer would be choosing to be fooled.
    ///
    /// # Errors
    ///
    /// [`NetError::AddressDenied`] for the first denied address, and
    /// [`NetError::DnsFailed`] when a name resolved to nothing at all.
    pub fn check(self, host: &str, addresses: &[SocketAddr]) -> Result<(), NetError> {
        if addresses.is_empty() {
            return Err(NetError::DnsFailed {
                host: host.to_owned(),
                message: "it resolved to no address".to_owned(),
            });
        }
        for address in addresses {
            if let Some(class) = self.classify(address.ip()) {
                return Err(NetError::AddressDenied {
                    host: host.to_owned(),
                    address: address.ip(),
                    class,
                });
            }
        }
        Ok(())
    }
}

impl Default for IpPolicy {
    fn default() -> Self {
        Self::strict()
    }
}

/// The IPv4 half of the table.
fn classify_v4(address: Ipv4Addr) -> Option<IpClass> {
    let octets = address.octets();
    let class = match octets {
        // `255.255.255.255` is checked before the reserved block it would
        // otherwise fall into.
        [255, 255, 255, 255] => IpClass::Broadcast,
        // Nothing here is a peer: `0.0.0.0/8`, RFC 2544 benchmarking and the
        // reserved class E at the top of the space.
        [0 | 240..=255, ..] | [198, 18..=19, ..] => IpClass::Reserved,
        // RFC 1918.
        [10, ..] | [192, 168, ..] => IpClass::Private,
        [100, second, ..] if (64..=127).contains(&second) => IpClass::Shared,
        [127, ..] => IpClass::Loopback,
        [169, 254, 169, 254] => IpClass::Metadata,
        [169, 254, ..] => IpClass::LinkLocal,
        [172, second, ..] if (16..=31).contains(&second) => IpClass::Private,
        [224..=239, ..] => IpClass::Multicast,
        _ => return None,
    };
    Some(class)
}

/// The IPv6 half of the table.
fn classify_v6(address: Ipv6Addr) -> Option<IpClass> {
    if address.is_unspecified() {
        return Some(IpClass::Unspecified);
    }
    if address.is_loopback() {
        return Some(IpClass::Loopback);
    }
    let segments = address.segments();
    // The AWS IPv6 metadata endpoint sits inside `fc00::/7`, so it is named
    // before the unique-local rule that would otherwise swallow it.
    if segments == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254] {
        return Some(IpClass::Metadata);
    }
    if address.is_unique_local() {
        return Some(IpClass::UniqueLocal);
    }
    if address.is_unicast_link_local() {
        return Some(IpClass::LinkLocal);
    }
    if address.is_multicast() {
        return Some(IpClass::Multicast);
    }
    None
}

/// The IPv4 address an IPv6 address embeds, if it embeds one.
///
/// Four transition mechanisms spell an IPv4 address inside an IPv6 one, and each
/// is read here so the check is about the address a request would reach rather
/// than about the prefix it is written with. Teredo is the awkward one: it
/// carries the Teredo server's address *and* the client's, the second `XORed` with
/// `0xffff`, and the client's is the one traffic ends up at.
fn embedded_v4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(mapped) = address.to_ipv4_mapped() {
        return Some(mapped);
    }
    let segments = address.segments();
    // NAT64's well-known prefix, `64:ff9b::/96`.
    if segments[..6] == [0x0064, 0xff9b, 0, 0, 0, 0] {
        return Some(from_high_low(segments[6], segments[7]));
    }
    // 6to4, `2002::/16`: the IPv4 address is the two segments after the prefix.
    if segments[0] == 0x2002 {
        return Some(from_high_low(segments[1], segments[2]));
    }
    // Teredo, `2001:0::/32`: the client's IPv4 address is the last two
    // segments, obfuscated by XOR with `0xffff`.
    if segments[0] == 0x2001 && segments[1] == 0 {
        return Some(from_high_low(segments[6] ^ 0xffff, segments[7] ^ 0xffff));
    }
    // The deprecated IPv4-compatible form, `::a.b.c.d`. `::` and `::1` are the
    // unspecified and loopback addresses and are classified as themselves, so
    // they are not read as `0.0.0.0` and `0.0.0.1` here.
    if segments[..6] == [0; 6] && !address.is_unspecified() && !address.is_loopback() {
        return Some(from_high_low(segments[6], segments[7]));
    }
    None
}

/// The IPv4 address two 16-bit segments spell.
const fn from_high_low(high: u16, low: u16) -> Ipv4Addr {
    let [high_high, high_low] = high.to_be_bytes();
    let [low_high, low_low] = low.to_be_bytes();
    Ipv4Addr::new(high_high, high_low, low_high, low_low)
}

#[cfg(test)]
mod tests {
    use super::{IpClass, IpPolicy};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    fn v4(address: Ipv4Addr) -> IpAddr {
        IpAddr::V4(address)
    }

    #[test]
    fn the_metadata_endpoint_is_named_as_metadata() {
        let policy = IpPolicy::strict();
        let address = v4(Ipv4Addr::new(169, 254, 169, 254));
        assert_eq!(policy.classify(address), Some(IpClass::Metadata));
    }

    #[test]
    fn every_private_range_is_private() {
        let policy = IpPolicy::strict();
        for address in [
            Ipv4Addr::new(10, 0, 0, 1),
            Ipv4Addr::new(10, 255, 255, 254),
            Ipv4Addr::new(172, 16, 0, 1),
            Ipv4Addr::new(172, 31, 255, 254),
            Ipv4Addr::new(192, 168, 1, 1),
        ] {
            assert_eq!(
                policy.classify(v4(address)),
                Some(IpClass::Private),
                "{address}"
            );
        }
    }

    #[test]
    fn an_address_just_outside_a_private_range_is_allowed() {
        let policy = IpPolicy::strict();
        for address in [
            Ipv4Addr::new(172, 15, 255, 255),
            Ipv4Addr::new(172, 32, 0, 0),
            Ipv4Addr::new(192, 169, 0, 1),
            Ipv4Addr::new(11, 0, 0, 1),
        ] {
            assert_eq!(policy.classify(v4(address)), None, "{address}");
        }
    }

    #[test]
    fn loopback_is_denied_by_default_and_only_loopback_moves() {
        let strict = IpPolicy::strict();
        let open = IpPolicy::with_loopback();
        let loopback = v4(Ipv4Addr::LOCALHOST);
        assert_eq!(strict.classify(loopback), Some(IpClass::Loopback));
        assert_eq!(open.classify(loopback), None);
        // Nothing else is re-admitted by the loopback switch.
        for address in [
            Ipv4Addr::new(10, 0, 0, 1),
            Ipv4Addr::new(169, 254, 169, 254),
            Ipv4Addr::new(169, 254, 1, 1),
        ] {
            assert!(
                open.classify(v4(address)).is_some(),
                "{address} must stay denied"
            );
        }
    }

    #[test]
    fn ipv6_ranges_are_classified() {
        let policy = IpPolicy::strict();
        let classify = |address: Ipv6Addr| policy.classify(IpAddr::V6(address));
        assert_eq!(classify(Ipv6Addr::LOCALHOST), Some(IpClass::Loopback));
        assert_eq!(classify(Ipv6Addr::UNSPECIFIED), Some(IpClass::Unspecified));
        // fd00::1 is unique-local, and fd00:ec2::254 inside it is metadata.
        assert_eq!(
            classify(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1)),
            Some(IpClass::UniqueLocal)
        );
        assert_eq!(
            classify(Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)),
            Some(IpClass::Metadata)
        );
        assert_eq!(
            classify(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1)),
            Some(IpClass::LinkLocal)
        );
        assert_eq!(
            classify(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1)),
            Some(IpClass::Multicast)
        );
    }

    #[test]
    fn an_embedded_ipv4_address_is_classified_by_what_it_embeds() {
        let policy = IpPolicy::strict();
        let classify = |address: Ipv6Addr| policy.classify(IpAddr::V6(address));
        // ::ffff:169.254.169.254 is the metadata endpoint with a different
        // spelling, and a filter that only read the IPv6 prefix would miss it.
        let mapped = Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0xa9fe, 0xa9fe);
        assert_eq!(classify(mapped), Some(IpClass::Metadata));
        // 64:ff9b::10.0.0.1 is NAT64 for a private address.
        let nat = Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0x0a00, 0x0001);
        assert_eq!(classify(nat), Some(IpClass::Private));
        // ::7f00:1 is the deprecated IPv4-compatible spelling of 127.0.0.1.
        let compatible = Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0x7f00, 0x0001);
        assert_eq!(classify(compatible), Some(IpClass::Loopback));
        // 2002:7f00:1:: is 6to4 for the same address, and 2002:a9fe:a9fe:: is
        // 6to4 for the metadata endpoint.
        let sixtofour = Ipv6Addr::new(0x2002, 0x7f00, 0x0001, 0, 0, 0, 0, 0);
        assert_eq!(classify(sixtofour), Some(IpClass::Loopback));
        let sixtofour_metadata = Ipv6Addr::new(0x2002, 0xa9fe, 0xa9fe, 0, 0, 0, 0, 0);
        assert_eq!(classify(sixtofour_metadata), Some(IpClass::Metadata));
        // Teredo carries the client's IPv4 address obfuscated by XOR with
        // 0xffff: 0x80ff and 0xfffe are 127.0.0.1 underneath.
        let teredo = Ipv6Addr::new(0x2001, 0, 0x4136, 0xe378, 0x8000, 0x63bf, 0x80ff, 0xfffe);
        assert_eq!(classify(teredo), Some(IpClass::Loopback));
        // A public address in the same transition ranges stays allowed.
        let public = Ipv6Addr::new(0x2002, 0x5db8, 0xd822, 0, 0, 0, 0, 0);
        assert_eq!(classify(public), None, "{public}");
    }

    #[test]
    fn the_benchmarking_range_is_denied() {
        let policy = IpPolicy::strict();
        for address in [
            Ipv4Addr::new(198, 18, 0, 1),
            Ipv4Addr::new(198, 19, 255, 254),
        ] {
            assert_eq!(
                policy.classify(v4(address)),
                Some(IpClass::Reserved),
                "{address}"
            );
        }
        // The range next to it is ordinary, so this is the RFC 2544 block and
        // not everything beginning with 198.
        assert_eq!(policy.classify(v4(Ipv4Addr::new(198, 20, 0, 1))), None);
        assert_eq!(policy.classify(v4(Ipv4Addr::new(198, 51, 100, 1))), None);
    }

    #[test]
    fn one_denied_address_refuses_the_whole_name() {
        let policy = IpPolicy::strict();
        let addresses = [
            SocketAddr::new(v4(Ipv4Addr::new(93, 184, 216, 34)), 443),
            SocketAddr::new(v4(Ipv4Addr::new(10, 0, 0, 5)), 443),
        ];
        let refused = policy.check("mixed.example.com", &addresses);
        assert!(refused.is_err(), "a mixed answer must be refused");
    }

    #[test]
    fn a_name_that_resolved_to_nothing_is_a_dns_failure() {
        let policy = IpPolicy::strict();
        let refused = policy.check("empty.example.com", &[]);
        assert!(refused.is_err());
    }
}
