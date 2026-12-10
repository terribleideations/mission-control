//! The page shell. These are the only tokenless GETs; they carry no work data. The page
//! fetches everything else with its token.
//!
//! The shell is made once, when the hub starts, from the settings ([`crate::config`]): the
//! app's and the agent's names go into `index.html`, the manifest and the phone's refusal
//! page; the accent into `/theme.css` and the built-in mark; the settings' pictures (`face`,
//! `icon`, `icon_maskable`) are read then. After a change to the settings, restart the hub.

use std::sync::Arc;

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::Hub;
use crate::config::{Rgb, Settings, Theme, palette};
use crate::error::{Error, Result};

pub const INDEX_HTML: &str = include_str!("../../page/index.html");
pub const APP_JS: &str = include_str!("../../page/app.js");
pub const APP_CSS: &str = include_str!("../../page/app.css");
/// highlight.js, the official "common" build, vendored unmodified (docs/impl-notes.md, Crates).
pub const HL_JS: &str = include_str!("../../page/vendor/highlight-11.12.0/highlight.min.js");
/// Inter 4.1, the release's upright variable font (`web/InterVariable.woff2`), vendored
/// unmodified with its licence (docs/impl-notes.md, Crates).
pub const INTER_WOFF2: &[u8] = include_bytes!("../../page/vendor/inter-4.1/InterVariable.woff2");
/// What the phone host shows instead of the page when the request is not from the user's own
/// tailnet login: plain words, no script, no style (the shell's assets are refused too).
pub const FORBIDDEN_HTML: &str = include_str!("../../page/forbidden.html");

/// The built-in phone icons: the plain mark in its fixed colour (`page/img/mark.svg`).
const MARK_192: &[u8] = include_bytes!("../../page/img/mark-192.png");
const MARK_512: &[u8] = include_bytes!("../../page/img/mark-512.png");
const MARK_MASKABLE_512: &[u8] = include_bytes!("../../page/img/mark-maskable-512.png");

/// The shell's paths besides `/`: each a tokenless GET ([`super::guard::is_public`]).
pub const PATHS: &[&str] = &[
    "/app.js",
    "/app.css",
    // highlight.js, for code blocks in messages and docs.
    "/hl.js",
    // Inter, the page's font.
    "/fonts/InterVariable.woff2",
    "/theme.css",
    "/manifest.webmanifest",
    // The avatar: the face, or the mark in the accent. Also the favicon.
    "/img/avatar",
    // The picture on an empty screen: the icon, or the mark in the accent.
    "/img/empty",
    // The manifest's icons.
    "/img/icon-192.png",
    "/img/icon-512.png",
    "/img/icon-maskable-512.png",
];

/// One file of the shell: its content type and bytes.
#[derive(Debug, Clone)]
pub struct Asset {
    pub content_type: &'static str,
    pub body: Arc<[u8]>,
}

impl Asset {
    fn new(content_type: &'static str, body: impl Into<Arc<[u8]>>) -> Asset {
        Asset {
            content_type,
            body: body.into(),
        }
    }
}

/// The shell as these settings make it.
#[derive(Debug, Clone)]
pub struct Shell {
    pub agent_name: String,
    pub app_name: String,
    pub link_hosts: Vec<String>,
    pub index: String,
    pub forbidden: String,
    pub manifest: String,
    pub theme_css: String,
    pub avatar: Asset,
    pub empty: Asset,
    pub icon_192: Asset,
    pub icon_512: Asset,
    /// None: the settings give an icon but no maskable one, so the manifest lists none.
    pub icon_maskable: Option<Asset>,
}

impl Shell {
    /// Reads the settings' pictures (checked when the settings were read; a file that has
    /// gone since stops the hub).
    pub fn new(s: &Settings) -> Result<Shell> {
        let read = |p: &std::path::Path, field: &str| {
            std::fs::read(p).map_err(|e| {
                Error::other(format!(
                    "{field} {} cannot be read ({e}); fix the settings file",
                    p.display()
                ))
            })
        };
        let theme = s.theme();
        let mark = Asset::new("image/svg+xml", mark_svg(&theme).into_bytes());
        let avatar = match &s.face {
            Some(p) => Asset::new("image/png", read(p, "face")?),
            None => mark.clone(),
        };
        let icon = match s.icon() {
            Some(p) => Some(Asset::new("image/png", read(p, "icon")?)),
            None => None,
        };
        let icon_maskable = match (&s.icon_maskable, &icon) {
            (Some(p), _) => Some(Asset::new("image/png", read(p, "icon_maskable")?)),
            // The built-in mark has its own maskable picture.
            (None, None) => Some(Asset::new("image/png", MARK_MASKABLE_512)),
            (None, Some(_)) => None,
        };
        let (icon_192, icon_512) = match &icon {
            Some(a) => (a.clone(), a.clone()),
            None => (
                Asset::new("image/png", MARK_192),
                Asset::new("image/png", MARK_512),
            ),
        };
        let mut shell = Shell {
            agent_name: s.agent_name.clone(),
            app_name: s.app_name.clone(),
            link_hosts: s.link_hosts.clone(),
            index: String::new(),
            forbidden: String::new(),
            manifest: String::new(),
            theme_css: theme.css(),
            avatar,
            empty: icon.unwrap_or(mark),
            icon_192,
            icon_512,
            icon_maskable,
        };
        shell.index = shell.render(INDEX_HTML);
        shell.forbidden = shell.render(FORBIDDEN_HTML);
        shell.manifest = shell.manifest_json();
        Ok(shell)
    }

    /// A page with `{{app_name}}`, `{{agent_name}}` and `{{link_hosts}}` filled in, escaped
    /// for HTML text and attributes.
    pub fn render(&self, template: &str) -> String {
        template
            .replace("{{app_name}}", &escape_html(&self.app_name))
            .replace("{{agent_name}}", &escape_html(&self.agent_name))
            .replace("{{link_hosts}}", &escape_html(&self.link_hosts.join(" ")))
    }

    fn manifest_json(&self) -> String {
        let bg = palette::BG.hex();
        let mut icons = vec![
            json!({ "src": "/img/icon-192.png", "sizes": "192x192", "type": "image/png", "purpose": "any" }),
            json!({ "src": "/img/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "any" }),
        ];
        if self.icon_maskable.is_some() {
            icons.push(json!({
                "src": "/img/icon-maskable-512.png",
                "sizes": "512x512",
                "type": "image/png",
                "purpose": "maskable",
            }));
        }
        json!({
            "name": self.app_name,
            "short_name": self.app_name,
            "start_url": "/",
            "scope": "/",
            "display": "standalone",
            "theme_color": bg,
            "background_color": bg,
            "icons": icons,
        })
        .to_string()
    }

    /// One of [`PATHS`].
    fn asset(&self, path: &str) -> Option<Asset> {
        let text = |t: &'static str, s: &str| Some(Asset::new(t, s.as_bytes().to_vec()));
        match path {
            "/theme.css" => text("text/css; charset=utf-8", &self.theme_css),
            "/manifest.webmanifest" => text("application/manifest+json", &self.manifest),
            "/img/avatar" => Some(self.avatar.clone()),
            "/img/empty" => Some(self.empty.clone()),
            "/img/icon-192.png" => Some(self.icon_192.clone()),
            "/img/icon-512.png" => Some(self.icon_512.clone()),
            "/img/icon-maskable-512.png" => self.icon_maskable.clone(),
            _ => None,
        }
    }
}

/// The plain mark in the accent: a dot with a tilted orbit and a small satellite, on a disc of
/// the accent's tint (`avatar-plain.svg` in the design).
pub fn mark_svg(theme: &Theme) -> String {
    mark(theme.tint, theme.accent, palette::INK)
}

/// The mark in any three colours: the disc, the dot and orbit, the satellite.
pub fn mark(disc: Rgb, ink: Rgb, satellite: Rgb) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\" width=\"64\" height=\"64\">\
<circle cx=\"32\" cy=\"32\" r=\"32\" fill=\"{d}\"/>\
<ellipse cx=\"32\" cy=\"32\" rx=\"23\" ry=\"9.5\" transform=\"rotate(-30 32 32)\" fill=\"none\" stroke=\"{i}\" stroke-width=\"3.5\"/>\
<circle cx=\"32\" cy=\"32\" r=\"8\" fill=\"{i}\"/>\
<circle cx=\"44.2\" cy=\"18\" r=\"4.2\" fill=\"{s}\"/></svg>\n",
        d = disc.hex(),
        i = ink.hex(),
        s = satellite.hex(),
    )
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn asset(content_type: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, content_type)], body).into_response()
}

/// Debug builds only: with `MC_DEV_PAGE_DIR` set, the page's own three files are read from that
/// folder on every request, so a design edit shows on reload with no rebuild (index.html is
/// filled in as the hub does). Release builds (the live hub) always serve the embedded copies.
#[cfg(debug_assertions)]
fn dev_file(name: &str) -> Option<String> {
    let dir = std::env::var_os("MC_DEV_PAGE_DIR")?;
    std::fs::read_to_string(std::path::Path::new(&dir).join(name)).ok()
}

#[cfg(not(debug_assertions))]
fn dev_file(_name: &str) -> Option<String> {
    None
}

fn page_file(content_type: &'static str, name: &str, embedded: &'static str) -> Response {
    match dev_file(name) {
        Some(body) => (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response(),
        None => asset(content_type, embedded),
    }
}

pub(super) async fn index(State(hub): State<Arc<Hub>>) -> Response {
    let body = match dev_file("index.html") {
        Some(t) => hub.shell.render(&t),
        None => hub.shell.index.clone(),
    };
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

/// 403 with the refusal page.
pub(super) fn forbidden_page(hub: &Hub) -> Response {
    (
        axum::http::StatusCode::FORBIDDEN,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        hub.shell.forbidden.clone(),
    )
        .into_response()
}

pub(super) async fn app_js() -> Response {
    page_file("text/javascript; charset=utf-8", "app.js", APP_JS)
}

pub(super) async fn hl_js() -> Response {
    asset("text/javascript; charset=utf-8", HL_JS)
}

pub(super) async fn inter_woff2() -> Response {
    ([(header::CONTENT_TYPE, "font/woff2")], INTER_WOFF2).into_response()
}

pub(super) async fn app_css() -> Response {
    page_file("text/css; charset=utf-8", "app.css", APP_CSS)
}

/// One of the shell's made files ([`PATHS`] past the embedded four), by path.
pub(super) fn shell_file(hub: &Hub, path: &str) -> Response {
    match hub.shell.asset(path) {
        Some(a) => ([(header::CONTENT_TYPE, a.content_type)], a.body.to_vec()).into_response(),
        None => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The vendored highlight.js is the release file as published, byte for byte
    /// (docs/impl-notes.md, Crates: the version and its SHA-256).
    #[test]
    fn the_vendored_highlighter_is_the_published_file() {
        use sha2::{Digest, Sha256};
        let hex: String = Sha256::digest(HL_JS.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            hex,
            "8ab71eb09c51f501e5e25157d9cff100e46cc29bcbfc744d0b746d451fca7f53"
        );
        assert!(HL_JS.starts_with("/*!\n  Highlight.js v11.12.0 "));
    }

    /// The vendored Inter is the release file as published, byte for byte
    /// (docs/impl-notes.md, Crates: the version and its SHA-256).
    #[test]
    fn the_vendored_font_is_the_published_file() {
        use sha2::{Digest, Sha256};
        let hex: String = Sha256::digest(INTER_WOFF2)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            hex,
            "693b77d4f32ee9b8bfc995589b5fad5e99adf2832738661f5402f9978429a8e3"
        );
        assert!(INTER_WOFF2.starts_with(b"wOF2"));
    }

    #[test]
    fn the_shell_fills_in_the_names_escaped() {
        let mut s = Settings::builtin("/tmp/x".into());
        s.agent_name = "Gil <&> \"G\"".into();
        s.app_name = "Work's".into();
        let shell = Shell::new(&s).unwrap();
        assert!(
            shell.index.contains("<title>Work&#39;s</title>"),
            "{}",
            shell.index
        );
        assert!(
            shell
                .index
                .contains("Gil &lt;&amp;&gt; &quot;G&quot;: unknown")
        );
        assert!(!shell.index.contains("{{"), "every placeholder filled");
        assert!(!shell.forbidden.contains("{{"));
        let m: serde_json::Value = serde_json::from_str(&shell.manifest).unwrap();
        assert_eq!(m["name"], "Work's");
        assert_eq!(m["short_name"], "Work's");
    }

    #[test]
    fn the_built_in_mark_is_drawn_in_the_accent() {
        let s = Settings::builtin("/tmp/x".into());
        let shell = Shell::new(&s).unwrap();
        assert_eq!(shell.avatar.content_type, "image/svg+xml");
        let svg = String::from_utf8(shell.avatar.body.to_vec()).unwrap();
        assert!(
            svg.contains("fill=\"#11382e\"") && svg.contains("stroke=\"#3ee08f\""),
            "{svg}"
        );
        assert_eq!(shell.empty.content_type, "image/svg+xml");
        assert!(
            shell.icon_maskable.is_some(),
            "the mark has its maskable icon"
        );
        assert_eq!(&shell.icon_512.body[..], MARK_512);
    }
}
