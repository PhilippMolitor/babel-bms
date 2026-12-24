//! Which web requests are for this board.
//!
//! The setup page may have no password, and a browser on the same network can be
//! made to send requests by any website it has open. Two checks keep such
//! websites out:
//!
//! - `Host` must name the board. A website that points its own domain at the
//!   board's address (DNS rebinding) still sends that domain.
//! - `Origin`, which browsers add to every WebSocket and POST, must be the
//!   board's own page.

/// The names the board goes by.
#[derive(Debug, Clone, Copy)]
pub struct Own<'a> {
    /// Its name without `.local`.
    pub host: &'a str,
    /// Its address on the hotspot and on the home network, while it has one.
    pub ips: [Option<[u8; 4]>; 2],
}

impl Own<'_> {
    /// Whether a `Host` header names this board.
    pub fn is_host(&self, host: &str) -> bool {
        let host = host.strip_suffix(":80").unwrap_or(host);
        if let Ok(ip) = host.parse::<core::net::Ipv4Addr>() {
            return self.ips.contains(&Some(ip.octets()));
        }
        host.rsplit_once('.').is_some_and(|(name, tld)| {
            name.eq_ignore_ascii_case(self.host) && tld.eq_ignore_ascii_case("local")
        })
    }

    /// Whether an `Origin` header is this board's own page.
    pub fn is_origin(&self, origin: &str) -> bool {
        origin
            .strip_prefix("http://")
            .is_some_and(|host| self.is_host(host))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: Own<'_> = Own {
        host: "babelbms-1a2b",
        ips: [Some([192, 168, 4, 1]), None],
    };

    #[test]
    fn takes_the_boards_names() {
        for host in [
            "192.168.4.1",
            "192.168.4.1:80",
            "babelbms-1a2b.local",
            "BabelBMS-1A2B.local:80",
        ] {
            assert!(OWN.is_host(host), "{host}");
            assert!(OWN.is_origin(&std::format!("http://{host}")), "{host}");
        }
        let joined = Own {
            ips: [None, Some([10, 0, 0, 7])],
            ..OWN
        };
        assert!(joined.is_host("10.0.0.7"));
        assert!(!joined.is_host("192.168.4.1"));
    }

    #[test]
    fn refuses_everything_else() {
        for host in [
            "",
            "evil.example",
            "192.168.4.2",
            "192.168.4.1.evil.example",
            "192.168.4.1:8080",
            "babelbms-1a2b",
            "babelbms-1a2b.local.evil.example",
            "x.babelbms-1a2b.local",
            "babelbms-1a2c.local",
        ] {
            assert!(!OWN.is_host(host), "{host}");
        }
        for origin in [
            "null",
            "192.168.4.1",
            "https://192.168.4.1",
            "http://evil.example",
            "http://192.168.4.1@evil.example",
            "http://192.168.4.1/",
        ] {
            assert!(!OWN.is_origin(origin), "{origin}");
        }
    }

    #[test]
    fn garbage_never_panics() {
        checked_bytes::garbage::feed(
            &[b"http://babelbms-1a2b.local:80", b"192.168.4.1:80"],
            |input| {
                let text = core::str::from_utf8(input).unwrap_or_default();
                let _ = (OWN.is_host(text), OWN.is_origin(text));
            },
        );
    }
}
