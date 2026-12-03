//! Client-address resolution.
//!
//! The client address of a request is the TCP peer — unless the peer is one of the configured
//! `server.trusted_proxies`, in which case it is taken from `X-Forwarded-For`: the right-most
//! entry that is not itself a trusted proxy. With no trusted proxy configured the header is
//! never read, so a client cannot choose the address it is rate-limited under.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    str::FromStr,
};

use axum::extract::{ConnectInfo, FromRequestParts};
use http::{HeaderMap, request::Parts};

/// The forwarding header honoured from trusted proxies.
pub const FORWARDED_FOR: &str = "x-forwarded-for";

/// An IP network: an address and a prefix length (an exact address is a full-length prefix).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNet {
    addr: IpAddr,
    prefix: u8,
}

/// A string is not an IP address or CIDR block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not an IP address or CIDR block")]
pub struct IpNetParseError;

impl FromStr for IpNet {
    type Err = IpNetParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        let (addr, prefix) = match text.split_once('/') {
            Some((addr, prefix)) => (addr, Some(prefix)),
            None => (text, None),
        };
        let addr: IpAddr = addr.parse().map_err(|_| IpNetParseError)?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(prefix) => prefix.parse::<u8>().map_err(|_| IpNetParseError)?,
            None => max,
        };
        if prefix > max {
            return Err(IpNetParseError);
        }
        Ok(Self { addr, prefix })
    }
}

/// An IPv4-mapped IPv6 address as the IPv4 address it stands for.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

impl IpNet {
    /// Whether `ip` is inside this network.
    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (canonical(self.addr), canonical(ip)) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix.min(32)))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// The parsed `server.trusted_proxies`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies(Vec<IpNet>);

impl TrustedProxies {
    /// Parses the configured list (entries that do not parse are skipped; configuration
    /// validation refuses them before this is called).
    #[must_use]
    pub fn parse(entries: &[String]) -> Self {
        Self(entries.iter().filter_map(|e| e.parse().ok()).collect())
    }

    fn trusts(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|net| net.contains(ip))
    }

    /// The client address of a request that arrived from `peer` with `headers`.
    #[must_use]
    pub fn client_ip(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let peer = canonical(peer);
        if self.0.is_empty() || !self.trusts(peer) {
            return peer;
        }
        // Right to left: each trusted hop vouches for the entry before it. The first entry
        // that is not a trusted proxy is the client; anything further left is client-supplied.
        let mut client = peer;
        let entries = headers
            .get_all(FORWARDED_FOR)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .collect::<Vec<_>>();
        for entry in entries.into_iter().rev() {
            let Ok(ip) = entry.parse::<IpAddr>() else {
                break;
            };
            client = canonical(ip);
            if !self.trusts(client) {
                break;
            }
        }
        client
    }
}

/// The resolved client address of a request, stored in the request extensions by the
/// client-address middleware (`None` when the server was not started with connect info —
/// router-level tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub Option<IpAddr>);

impl ClientIp {
    /// A stable key for per-client accounting: IPv6 clients are keyed by their /64.
    #[must_use]
    pub fn key(&self) -> Option<IpAddr> {
        self.0.map(rate_key)
    }
}

/// The address a client is accounted under: itself for IPv4, its /64 for IPv6 (one
/// subscriber commonly holds a whole /64).
#[must_use]
pub fn rate_key(ip: IpAddr) -> IpAddr {
    match canonical(ip) {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => {
            let masked = u128::from(v6) & (u128::MAX << 64);
            IpAddr::V6(Ipv6Addr::from(masked))
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(parts.extensions.get::<Self>().copied().unwrap_or_else(|| {
            // No middleware in front (a bare router): fall back to the TCP peer.
            Self(
                parts
                    .extensions
                    .get::<ConnectInfo<SocketAddr>>()
                    .map(|info| canonical(info.0.ip())),
            )
        }))
    }
}

/// Unspecified placeholder used where an address is required but unknown.
pub const UNKNOWN_IP: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("ip")
    }

    fn xff(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(FORWARDED_FOR, HeaderValue::from_str(value).expect("header"));
        headers
    }

    #[test]
    fn networks_parse_and_match() {
        let net: IpNet = "10.0.0.0/8".parse().expect("cidr");
        assert!(net.contains(ip("10.200.3.4")));
        assert!(!net.contains(ip("11.0.0.1")));
        let exact: IpNet = "192.168.1.7".parse().expect("exact");
        assert!(exact.contains(ip("192.168.1.7")));
        assert!(!exact.contains(ip("192.168.1.8")));
        let v6: IpNet = "fd00::/8".parse().expect("v6");
        assert!(v6.contains(ip("fd12:3456::1")));
        assert!(!v6.contains(ip("fe80::1")));
        assert!(
            "0.0.0.0/0"
                .parse::<IpNet>()
                .expect("any")
                .contains(ip("8.8.8.8"))
        );
        // An IPv4-mapped peer matches an IPv4 network.
        assert!(net.contains(ip("::ffff:10.1.2.3")));
        for bad in [
            "",
            "10.0.0.0/33",
            "fd00::/129",
            "example.com",
            "10.0.0.0/x",
            "1.2.3",
        ] {
            assert!(bad.parse::<IpNet>().is_err(), "{bad}");
        }
    }

    #[test]
    fn forwarded_for_is_ignored_unless_the_peer_is_a_trusted_proxy() {
        let none = TrustedProxies::default();
        assert_eq!(
            none.client_ip(ip("203.0.113.9"), &xff("1.2.3.4")),
            ip("203.0.113.9"),
            "no trusted proxy configured: the header is never read"
        );
        let trusted = TrustedProxies::parse(&["10.0.0.0/8".to_owned()]);
        assert_eq!(
            trusted.client_ip(ip("203.0.113.9"), &xff("1.2.3.4")),
            ip("203.0.113.9"),
            "an untrusted peer cannot choose its address"
        );
        assert_eq!(
            trusted.client_ip(ip("10.0.0.5"), &xff("1.2.3.4")),
            ip("1.2.3.4")
        );
    }

    #[test]
    fn the_rightmost_untrusted_entry_wins_so_a_client_cannot_spoof_a_prefix() {
        let trusted = TrustedProxies::parse(&["10.0.0.0/8".to_owned()]);
        // The client sent "X-Forwarded-For: 9.9.9.9"; the proxies appended the real hops.
        assert_eq!(
            trusted.client_ip(ip("10.0.0.5"), &xff("9.9.9.9, 198.51.100.7, 10.0.0.9")),
            ip("198.51.100.7")
        );
        // Garbage stops the walk at the last good hop.
        assert_eq!(
            trusted.client_ip(ip("10.0.0.5"), &xff("not-an-ip, 10.0.0.9")),
            ip("10.0.0.9")
        );
        assert_eq!(
            trusted.client_ip(ip("10.0.0.5"), &HeaderMap::new()),
            ip("10.0.0.5")
        );
    }

    #[test]
    fn ipv6_clients_are_keyed_by_their_slash_64() {
        assert_eq!(
            rate_key(ip("2001:db8:1:2:aaaa:bbbb:cccc:dddd")),
            ip("2001:db8:1:2::")
        );
        assert_eq!(rate_key(ip("198.51.100.7")), ip("198.51.100.7"));
        assert_eq!(rate_key(ip("::ffff:198.51.100.7")), ip("198.51.100.7"));
    }
}
