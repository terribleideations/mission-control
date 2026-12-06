//! Phone access through `tailscale serve` (TDD section 9, impl-notes "Phone access").
//!
//! `tailscale serve` is an HTTPS reverse proxy inside the user's tailnet: it forwards
//! `https://<MC_PHONE_HOST>/…` to the hub on 127.0.0.1 and adds a `Tailscale-User-Login`
//! header naming the tailnet user. Phone access exists only when both the phone host and the
//! tailnet login are set ([`crate::config`]); with neither, the hub behaves exactly as before.
//!
//! The hub serves the phone on its own port, `phone_port` (default 8741), which is where
//! `tailscale serve` forwards. Every request there is a phone request whatever its `Host`
//! says; the Mac's port never serves the phone.
//!
//! The header is never proof on its own: any local program can send it. A phone request
//! needs the header to be the user's login AND (outside the page shell and the pairing
//! exchange) a token of a `phone` session. See `hub::guard`.

use qrcode::QrCode;
use qrcode::render::{svg, unicode};

use crate::error::{Error, Result};

/// The header `tailscale serve` adds: the tailnet login of the user making the request.
pub const LOGIN_HEADER: &str = "tailscale-user-login";

/// The phone port when neither `MC_PHONE_PORT` nor `phone_port` is set.
pub const DEFAULT_PHONE_PORT: u16 = crate::config::DEFAULT_PHONE_PORT;

/// Where the phone reaches the hub, and whose tailnet identity it must carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phone {
    /// The tailnet name the phone uses, lowercase, no port (`macbook.tail1234.ts.net`).
    pub host: String,
    /// The user's tailnet login, as `Tailscale-User-Login` carries it.
    pub login: String,
    /// The 127.0.0.1 port the hub serves the phone on, and `tailscale serve` forwards to.
    pub port: u16,
}

impl Phone {
    /// Checks and normalises the two settings, with the phone port at its default. The host
    /// must be a Tailscale MagicDNS name ([`is_tailnet_name`]); the login one token of visible
    /// ASCII.
    pub fn new(host: &str, login: &str) -> Result<Phone> {
        let host = host.trim().to_ascii_lowercase();
        if !is_tailnet_name(&host) {
            return Err(Error::other(
                "MC_PHONE_HOST must be the Mac's tailnet name only, like \
                 macbook.tail1234.ts.net (ending in .ts.net; no scheme, port or path)",
            ));
        }
        let login = login.trim();
        if login.is_empty() || login.len() > 256 || !login.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::other(
                "MC_TAILSCALE_LOGIN must be the tailnet login, like someone@example.com",
            ));
        }
        Ok(Phone {
            host,
            login: login.to_string(),
            port: DEFAULT_PHONE_PORT,
        })
    }

    /// Whether a `Host` header names the phone host: the name alone, or with `:443`.
    pub fn is_host(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        host == self.host || host.strip_suffix(":443") == Some(self.host.as_str())
    }

    /// The only `Origin` a phone request may carry.
    pub fn origin(&self) -> String {
        format!("https://{}", self.host)
    }

    /// The page on the phone host, with a pairing code in the fragment.
    pub fn pair_url(&self, code: &str) -> String {
        format!("https://{}/#pair={code}", self.host)
    }

    /// Whether a `Tailscale-User-Login` value is the user's.
    pub fn is_login(&self, value: &str) -> bool {
        value.eq_ignore_ascii_case(&self.login)
    }
}

/// A Tailscale MagicDNS name: lowercase DNS labels (1 to 63 of `a-z`, `0-9` and `-`, not
/// starting or ending with `-`), at least the machine's and the tailnet's, then `ts.net`.
/// Nothing else: no scheme, port, path, trailing dot or other domain.
pub fn is_tailnet_name(host: &str) -> bool {
    let Some(names) = host.strip_suffix(".ts.net") else {
        return false;
    };
    let labels: Vec<&str> = names.split('.').collect();
    host.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| {
            (1..=63).contains(&l.len())
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        })
}

fn code_for(url: &str) -> Result<QrCode> {
    QrCode::new(url.as_bytes()).map_err(|e| Error::other(format!("QR code: {e}")))
}

/// `url` as a QR code for a terminal: two rows per line in Unicode half blocks. Drawn for a
/// dark terminal theme: the light modules and the quiet zone are the blocks, so the code reads
/// dark on light as a scanner expects.
pub fn qr_terminal(url: &str) -> Result<String> {
    Ok(code_for(url)?
        .render::<unicode::Dense1x2>()
        .dark_color(unicode::Dense1x2::Light)
        .light_color(unicode::Dense1x2::Dark)
        .quiet_zone(true)
        .build())
}

/// `url` as a QR code in SVG, black on white with its quiet zone.
pub fn qr_svg(url: &str) -> Result<String> {
    Ok(code_for(url)?
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .quiet_zone(true)
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_are_checked_and_normalised() {
        let p = Phone::new(" MacBook.Tail1234.ts.net ", "me@example.com").unwrap();
        assert_eq!(p.host, "macbook.tail1234.ts.net");
        assert!(p.is_host("macbook.tail1234.ts.net"));
        assert!(p.is_host("MACBOOK.tail1234.ts.net:443"));
        assert!(!p.is_host("macbook.tail1234.ts.net:8740"));
        assert!(!p.is_host("evil.macbook.tail1234.ts.net"));
        assert_eq!(p.origin(), "https://macbook.tail1234.ts.net");
        assert_eq!(
            p.pair_url("ab12"),
            "https://macbook.tail1234.ts.net/#pair=ab12"
        );
        assert_eq!(p.port, DEFAULT_PHONE_PORT);
        assert!(Phone::new("my-macbook-pro.tail1234.ts.net", "me@example.com").is_ok());
        for bad in [
            "",
            "https://macbook.tail1234.ts.net",
            "macbook.tail1234.ts.net:443",
            "macbook.tail1234.ts.net/x",
            "macbook.tail1234.ts.net.",
            "macbook.ts.net",
            ".ts.net",
            "ts.net",
            "macbook..tail1234.ts.net",
            "-macbook.tail1234.ts.net",
            "macbook-.tail1234.ts.net",
            "mac_book.tail1234.ts.net",
            "macbook.example.com",
            "macbook.tail1234.ts.net.evil.com",
            "evil.com/x.ts.net",
            "127.0.0.1",
            "localhost",
        ] {
            assert!(Phone::new(bad, "me@example.com").is_err(), "{bad}");
        }
        assert!(Phone::new("macbook.tail1234.ts.net", "two words").is_err());
        assert!(Phone::new("macbook.tail1234.ts.net", "").is_err());
    }

    #[test]
    fn the_qr_codes_render() {
        let url = "https://macbook.tail1234.ts.net/#pair=0123456789abcdef0123456789abcdef";
        let t = qr_terminal(url).unwrap();
        assert!(t.lines().count() > 10, "{t}");
        assert!(t.contains('▀') || t.contains('▄') || t.contains('█'), "{t}");
        let s = qr_svg(url).unwrap();
        assert!(s.contains("<svg"), "{s}");
        assert!(!s.contains("<script"), "{s}");
    }
}
