//! `GET /api/v1/network` — whether this server is cut off from outside networks, so a
//! console never claims an air gap that is not there. [NFR-PRV-1] [NFR-SEC-1]
//!
//! The gateway's own network says nothing: its container is closed off on a server that
//! is itself on the internet. So "isolated" is answered only from a check made on the
//! host (`--network-file`, which the installer keeps fresh) that found no route out, and
//! only while nothing seen here contradicts it: one client arriving from a public address
//! does. With no recent check the answer is "unknown", never "isolated". The gateway
//! probes nothing itself, since a server that is meant to be cut off should not try.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::json::Json;

/// How old the host's check may be, in seconds; the installer repeats it each minute.
const CHECK_VALID_SECS: u64 = 600;
/// How far ahead of this clock the host's check may be dated, in seconds.
const CLOCK_SKEW_SECS: u64 = 60;
/// How long one client from a public address counts, in seconds.
const PUBLIC_CLIENT_SECS: u64 = 24 * 60 * 60;
/// The longest host check read; a longer file is not one.
const MAX_CHECK_BYTES: usize = 128;

/// What the gateway knows about the server's connection.
#[derive(Default)]
pub(crate) struct Network {
    /// Where the host's check is, if one is kept.
    check: Option<PathBuf>,
    /// When a client last arrived from a public address (Unix seconds; 0 is never).
    public_client: AtomicU64,
}

impl Network {
    pub(crate) fn new(check: Option<PathBuf>) -> Self {
        Self {
            check,
            public_client: AtomicU64::new(0),
        }
    }

    /// Note where a client came from.
    pub(crate) fn saw(&self, client: IpAddr, now: u64) {
        if is_public(client) {
            self.public_client.fetch_max(now, Ordering::Relaxed);
        }
    }

    /// `{state, reason}`: "isolated", "open" or "unknown", and what says so.
    pub(crate) fn to_json(&self, now: u64, microsoft: bool) -> Json {
        // Signing in with Microsoft needs a way out, whatever the routes say.
        let (state, reason) = if microsoft {
            ("open", "microsoft-sign-in")
        } else {
            self.state(now)
        };
        Json::obj(vec![("state", Json::s(state)), ("reason", Json::s(reason))])
    }

    fn state(&self, now: u64) -> (&'static str, &'static str) {
        let seen = self.public_client.load(Ordering::Relaxed);
        if seen != 0 && now.saturating_sub(seen) < PUBLIC_CLIENT_SECS {
            return ("open", "public-client");
        }
        let text = self
            .check
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .filter(|bytes| bytes.len() <= MAX_CHECK_BYTES)
            .and_then(|bytes| String::from_utf8(bytes).ok());
        match text.as_deref().and_then(|t| read_check(t, now)) {
            Some(true) => ("open", "route-out"),
            Some(false) => ("isolated", "no-route-out"),
            None => ("unknown", "not-checked"),
        }
    }
}

/// The host's check, `<isolated|open> <unix seconds>`: whether it found a route out, or
/// `None` when it is malformed, too old or dated ahead.
fn read_check(text: &str, now: u64) -> Option<bool> {
    let (state, at) = text.trim_end().split_once(' ')?;
    let at: u64 = at.parse().ok()?;
    if at > now.saturating_add(CLOCK_SKEW_SECS) || now.saturating_sub(at) > CHECK_VALID_SECS {
        return None;
    }
    match state {
        "open" => Some(true),
        "isolated" => Some(false),
        _ => None,
    }
}

/// Whether `ip` is an address of the public internet, rather than one a private network,
/// a carrier's shared space, a host or a document uses.
fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (b == 18 || b == 19))
                || (a == 192 && b == 0 && c == 0))
        }
        // Global unicast is 2000::/3, less the documentation prefix.
        IpAddr::V6(v6) => {
            let s = v6.segments();
            (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && s[1] == 0x0db8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn isolated_needs_a_fresh_host_check() {
        assert_eq!(read_check("isolated 1800000000\n", NOW), Some(false));
        assert_eq!(read_check("open 1799999990", NOW), Some(true));
        for stale in [
            "isolated 1799999399",
            "isolated 1800000061",
            "isolated",
            "isolated soon",
            "air-gapped 1800000000",
            "",
        ] {
            assert_eq!(read_check(stale, NOW), None, "{stale}");
        }
        assert_eq!(Network::new(None).state(NOW), ("unknown", "not-checked"));
        let missing = Network::new(Some("/no/such/file".into()));
        assert_eq!(missing.state(NOW), ("unknown", "not-checked"));
    }

    #[test]
    fn a_client_from_the_internet_contradicts_the_check() {
        let path = std::env::temp_dir().join(format!("mg-network-{}", std::process::id()));
        std::fs::write(&path, format!("isolated {NOW}\n")).unwrap();
        let network = Network::new(Some(path.clone()));
        network.saw("10.0.0.7".parse().unwrap(), NOW);
        assert_eq!(network.state(NOW), ("isolated", "no-route-out"));
        network.saw("8.8.8.8".parse().unwrap(), NOW);
        assert_eq!(network.state(NOW), ("open", "public-client"));
        std::fs::write(&path, format!("isolated {}\n", NOW + PUBLIC_CLIENT_SECS)).unwrap();
        assert_eq!(network.state(NOW + PUBLIC_CLIENT_SECS).0, "isolated");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn only_internet_addresses_are_public() {
        for ip in [
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "2a01:4f8::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "198.18.0.1",
            "203.0.113.9",
            "::1",
            "fe80::1",
            "fd00::1",
            "2001:db8::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }
}
