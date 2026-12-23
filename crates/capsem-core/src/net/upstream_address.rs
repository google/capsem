//! The address a guest-named upstream really is.
//!
//! Security rules are written against names, but a socket reaches an
//! address, and the guest chooses the name: one that resolves to loopback,
//! link-local or a private range, or one whose answer changes between the
//! check and the dial (DNS rebinding). Every host-side dial on the guest's
//! behalf therefore resolves first, judges what it resolved, and connects to
//! exactly those addresses -- never to the name again.
//!
//! Names resolve through the host's system resolver, the one these dials
//! always went through: it honours `/etc/hosts`, split-horizon corp DNS and
//! the cloud metadata names a guest would aim for.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

/// True for an address on the public Internet; false for loopback, private,
/// link-local, shared, protocol-assigned, documentation, benchmark,
/// multicast, broadcast and unspecified space, and for an IPv6 address that
/// carries an IPv4 one of those.
///
/// This is the one classifier: rules read it as `ip.public`, and the built-in
/// tools and repository discovery call it. IPv6 is an allow list, because
/// only `2000::/3` is assigned as global unicast; anything outside it --
/// site-local, IPv4-compatible, discard-only, ranges not assigned yet -- is
/// not public without being named here.
pub fn is_public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    let embedded = |high: u16, low: u16| is_public_v4(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)));
    match address.segments() {
        [0, 0, 0, 0, 0, 0xffff, high, low] => embedded(high, low), // ::ffff:0:0/96 mapped
        [0x0064, 0xff9b, 0, 0, 0, 0, high, low] => embedded(high, low), // 64:ff9b::/96 NAT64
        [0x2002, high, low, ..] => embedded(high, low),            // 2002::/16 6to4
        // 2001::/32 Teredo: the relay's address, and the client's, inverted.
        [0x2001, 0, relay_high, relay_low, _, _, high, low] => embedded(relay_high, relay_low) && embedded(!high, !low),
        [0x2001, 0..=0x01ff, ..] => false, // 2001::/23 protocol assignments
        [0x2001, 0x0db8, ..] => false,     // 2001:db8::/32 documentation
        [0x3fff, 0..=0x0fff, ..] => false, // 3fff::/20 documentation
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(address.is_loopback()
        || address.is_private()
        || address.is_link_local()
        || address.is_multicast()
        || address.is_documentation()
        || a == 0 // 0.0.0.0/8 "this network"
        || (a == 100 && (64..=127).contains(&b)) // 100.64.0.0/10 shared address space
        || (a == 192 && b == 0 && c == 0) // 192.0.0.0/24 protocol assignments
        || (a == 192 && b == 88 && c == 99) // 192.88.99.0/24 retired 6to4 relays
        || (a == 198 && (b == 18 || b == 19)) // 198.18.0.0/15 benchmarking
        || a >= 240) // 240.0.0.0/4 reserved, incl. broadcast
}

/// Resolve `host:port` through the system resolver. An IP literal resolves
/// to itself. An IPv4-mapped IPv6 answer is reported as the IPv4 address it
/// reaches, so `::ffff:127.0.0.1` is judged as the loopback it is.
pub async fn resolve_upstream(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let canonical = |address: SocketAddr| SocketAddr::new(address.ip().to_canonical(), address.port());
    if let Ok(address) = host.parse::<IpAddr>() {
        return Ok(vec![canonical(SocketAddr::new(address, port))]);
    }
    let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|error| format!("could not resolve {host}: {error}"))?
        .map(canonical)
        .collect();
    if addresses.is_empty() {
        return Err(format!("could not resolve {host}: no addresses"));
    }
    Ok(addresses)
}

/// Where guest-named upstreams resolve. The system resolver unless a name
/// carries a fixed answer -- a deterministic stand-in for a DNS record, so a
/// test can point a public-looking name at loopback without touching DNS.
#[derive(Clone, Debug)]
pub struct UpstreamResolver {
    fixed: BTreeMap<String, Vec<IpAddr>>,
    system: bool,
}

impl Default for UpstreamResolver {
    fn default() -> Self {
        Self::system()
    }
}

impl UpstreamResolver {
    /// Resolve every name through the host's system resolver.
    pub fn system() -> Self {
        Self {
            fixed: BTreeMap::new(),
            system: true,
        }
    }

    /// Carry no host resolution authority.  Confined workers use connected
    /// descriptor grants instead, so even an accidental direct selection
    /// must fail closed before consulting DNS.
    pub fn disabled() -> Self {
        Self {
            fixed: BTreeMap::new(),
            system: false,
        }
    }

    /// Answer `name` with `addresses` instead of asking the system resolver.
    pub fn with_fixed_answer(mut self, name: &str, addresses: Vec<IpAddr>) -> Self {
        self.fixed.insert(name.to_ascii_lowercase(), addresses);
        self
    }

    /// The addresses `host:port` reaches, in the order to try them.
    pub async fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
        match self.fixed.get(host) {
            Some(addresses) if addresses.is_empty() => Err(format!("could not resolve {host}: no addresses")),
            Some(addresses) => Ok(addresses
                .iter()
                .map(|address| SocketAddr::new(address.to_canonical(), port))
                .collect()),
            None if self.system => resolve_upstream(host, port).await,
            None => Err("upstream resolution is disabled in this process".to_owned()),
        }
    }
}

/// Answers for the one host policy judged, with the addresses it judged.
/// Any other name is an error, never a system lookup: `resolve_to_addrs`
/// alone falls back to DNS when the names differ by so much as a trailing
/// dot, and dials an address nothing judged.
pub struct PinnedResolver {
    host: String,
    addresses: Vec<SocketAddr>,
}

impl PinnedResolver {
    pub fn new(host: &str, addresses: &[SocketAddr]) -> Arc<Self> {
        Arc::new(Self {
            host: host.to_owned(),
            addresses: addresses.to_vec(),
        })
    }
}

impl Resolve for PinnedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let answer = if name.as_str().eq_ignore_ascii_case(&self.host) {
            Ok(Box::new(self.addresses.clone().into_iter()) as Addrs)
        } else {
            Err(format!("{} is not the host this connection was authorized for", name.as_str()).into())
        };
        Box::pin(std::future::ready(answer))
    }
}

/// The one address that speaks for a resolved set when rules see a single
/// `ip.value`: the first non-public address if there is one, else the first.
/// It fails closed -- a name that resolves to anything local or private is
/// judged as local or private, whatever else it resolves to.
pub fn judged_address(addresses: &[SocketAddr]) -> Option<IpAddr> {
    addresses
        .iter()
        .map(SocketAddr::ip)
        .find(|address| !is_public_address(*address))
        .or_else(|| addresses.first().map(SocketAddr::ip))
}

#[cfg(test)]
pub(crate) mod tests;
