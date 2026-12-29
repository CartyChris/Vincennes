//! Serves one artifact to one Lab web view, and nothing else.
//!
//! An artifact is untrusted code. It gets its own origin (`vincennes-lab://<random session>`),
//! a policy that closes the network, and only the files of its own version plus the bundled
//! libraries. Sessions are unguessable and the shell binds each Lab view to a single one.

use crate::error::{Code, CoreError, Result};
use crate::transpile;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

pub const SCHEME: &str = "vincennes-lab";
const MAX_SESSIONS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Network {
    /// Nothing leaves the page.
    #[default]
    None,
    /// Code, styles and fonts from the listed public CDNs. Still no fetch, images or sockets.
    Cdn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Html,
    React,
    Svg,
    Markdown,
    Js,
    Css,
    Json,
    Text,
}

pub struct LabDoc {
    pub title: String,
    pub kind: Kind,
    pub entry: String,
    pub files: BTreeMap<String, String>,
    pub network: Network,
}

#[derive(Debug, Clone)]
pub struct LabResponse {
    pub status: u16,
    pub mime: String,
    pub csp: String,
    pub body: Vec<u8>,
}

/// Hosts whose only job is to serve public packages and fonts.
pub const CDN_HOSTS: &[&str] = &[
    "cdn.jsdelivr.net",
    "unpkg.com",
    "esm.sh",
    "cdnjs.cloudflare.com",
    "cdn.tailwindcss.com",
    "fonts.googleapis.com",
    "fonts.gstatic.com",
];

pub fn csp(network: Network) -> String {
    let own = format!("'self' {SCHEME}: data: blob:");
    let cdn = match network {
        Network::None => String::new(),
        Network::Cdn => CDN_HOSTS.iter().map(|h| format!(" https://{h}")).collect(),
    };
    [
        "default-src 'none'".to_owned(),
        // Generated pages rely on inline code and eval. That is fine: the page is the untrusted
        // party, and what matters is what it can reach, not how its code is written.
        format!("script-src {own} 'unsafe-inline' 'unsafe-eval'{cdn}"),
        format!("style-src {own} 'unsafe-inline'{cdn}"),
        format!("font-src {own}{cdn}"),
        format!("img-src {own}"),
        format!("media-src {own}"),
        format!("connect-src {own}"),
        format!("worker-src {own}"),
        format!("frame-src {own}"),
        "object-src 'none'".to_owned(),
        format!("base-uri 'self' {SCHEME}:"),
        format!("form-action 'self' {SCHEME}:"),
    ]
    .join("; ")
}

struct Vendored {
    path: &'static str,
    body: &'static [u8],
}

macro_rules! vendored {
    ($($name:literal),* $(,)?) => {
        &[$(Vendored {
            path: concat!("__vincennes/", $name),
            body: include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../lab/vendor/", $name)),
        }),*]
    };
}

/// Libraries that generated code asks for most, bundled so that the Lab works offline.
/// Licences: lab/vendor/LICENSES.md.
const VENDORED: &[Vendored] =
    vendored!["react.js", "react-dom.js", "react-dom-client.js", "react-jsx-runtime.js", "lucide-react.js", "recharts.js", "tailwind.js",];

/// The source of a bundled library, for exports that must work without the Lab.
pub fn vendored(name: &str) -> &'static [u8] {
    VENDORED.iter().find(|v| v.path.strip_prefix("__vincennes/") == Some(name)).map_or(&[], |v| v.body)
}

const IMPORT_MAP: &str = r#"<script type="importmap">{"imports":{"react":"/__vincennes/react.js","react-dom":"/__vincennes/react-dom.js","react-dom/client":"/__vincennes/react-dom-client.js","react/jsx-runtime":"/__vincennes/react-jsx-runtime.js","react/jsx-dev-runtime":"/__vincennes/react-jsx-runtime.js","lucide-react":"/__vincennes/lucide-react.js","recharts":"/__vincennes/recharts.js"}}</script>"#;

#[derive(Default)]
pub struct LabServer {
    sessions: Mutex<HashMap<String, (u64, Arc<LabDoc>)>>,
    counter: std::sync::atomic::AtomicU64,
}

impl LabServer {
    pub fn open(&self, doc: LabDoc) -> Result<String> {
        if !doc.files.contains_key(&doc.entry) {
            return Err(CoreError::invalid("This artifact has no starting file."));
        }
        let mut raw = [0u8; 16];
        getrandom::fill(&mut raw).map_err(|_| CoreError::internal("No randomness available."))?;
        let session: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let order = self.counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if sessions.len() >= MAX_SESSIONS {
            if let Some(oldest) = sessions.iter().min_by_key(|(_, (n, _))| *n).map(|(k, _)| k.clone()) {
                sessions.remove(&oldest);
            }
        }
        sessions.insert(session.clone(), (order, Arc::new(doc)));
        Ok(session)
    }

    pub fn close(&self, session: &str) {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(session);
    }

    /// `path` is the URL path as the web view gives it, still percent-encoded.
    pub fn fetch(&self, session: &str, path: &str) -> Result<LabResponse> {
        let doc = {
            let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            sessions.get(session).map(|(_, d)| d.clone())
        }
        .ok_or_else(|| CoreError::new(Code::NotFound, "This Lab session is closed."))?;
        let policy = csp(doc.network);
        let respond = |status: u16, mime: &str, body: Vec<u8>| LabResponse { status, mime: mime.to_owned(), csp: policy.clone(), body };

        let Some(path) = clean_path(path) else {
            return Ok(respond(400, "text/plain", b"Bad path".to_vec()));
        };
        if path.is_empty() || path == "index.html" && !matches!(doc.kind, Kind::Html) {
            return Ok(respond(200, "text/html", index(&doc).into_bytes()));
        }
        if let Some(v) = VENDORED.iter().find(|v| v.path == path) {
            return Ok(respond(200, "text/javascript", v.body.to_vec()));
        }
        // `import "./Button"` means Button.tsx, Button/index.js and so on, as bundlers read it.
        let candidates = ["", ".js", ".jsx", ".ts", ".tsx", ".mjs", ".json", ".css", "/index.js", "/index.jsx", "/index.ts", "/index.tsx"];
        for suffix in candidates {
            let name = format!("{path}{suffix}");
            if let Some(source) = doc.files.get(&name) {
                if name == doc.entry && doc.kind == Kind::Html {
                    return Ok(respond(200, "text/html", index(&doc).into_bytes()));
                }
                let (mime, body) = render(&name, source);
                return Ok(respond(200, mime, body));
            }
        }
        Ok(respond(404, "text/plain", b"Not in this artifact".to_vec()))
    }
}

/// Decodes and normalises. `None` for anything that climbs out or hides a separator.
fn clean_path(raw: &str) -> Option<String> {
    let raw = raw.split(['?', '#']).next().unwrap_or("");
    let decoded = percent_encoding::percent_decode_str(raw).decode_utf8().ok()?;
    if decoded.contains(['\\', '\0']) {
        return None;
    }
    let mut parts = Vec::new();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

fn ext(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, e)| e)
}

fn render(name: &str, source: &str) -> (&'static str, Vec<u8>) {
    match ext(name) {
        "tsx" | "ts" | "jsx" | "js" | "mjs" => ("text/javascript", transpile_or_throw(name, source).into_bytes()),
        // A stylesheet reached through `import "./app.css"` is asked for as a script by the page,
        // so the transpiler rewrites such imports; a direct request is a normal stylesheet.
        "css" => ("text/css", source.as_bytes().to_vec()),
        "json" => ("application/json", source.as_bytes().to_vec()),
        "svg" => ("image/svg+xml", source.as_bytes().to_vec()),
        "html" | "htm" => ("text/html", source.as_bytes().to_vec()),
        _ => ("text/plain", source.as_bytes().to_vec()),
    }
}

/// A syntax error becomes a thrown error in the page, so the Lab reports it like any other.
fn transpile_or_throw(name: &str, source: &str) -> String {
    match transpile::to_js(name, source) {
        Ok(js) => js,
        Err(message) => format!("throw new SyntaxError({});", serde_json::Value::String(format!("{name}: {message}"))),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The policy also goes in as a meta tag, so it holds even if a header were ever dropped.
fn head(doc: &LabDoc) -> String {
    format!(r#"<meta http-equiv="Content-Security-Policy" content="{}">"#, escape(&csp(doc.network)))
}

fn page(doc: &LabDoc, extra_head: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">{}<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{}</title>{extra_head}</head><body>{body}</body></html>",
        head(doc),
        escape(&doc.title),
    )
}

pub fn index(doc: &LabDoc) -> String {
    let source = doc.files.get(&doc.entry).map(String::as_str).unwrap_or("");
    match doc.kind {
        Kind::Html => inject_head(source, &format!("{}{}", head(doc), html_helpers(source)), doc.network),
        Kind::React => page(
            doc,
            &format!("{IMPORT_MAP}<script src=\"/__vincennes/tailwind.js\"></script>"),
            &format!(
                r#"<div id="root"></div><script type="module">
import React from "react"; import {{ createRoot }} from "react-dom/client";
import * as entry from {entry};
const App = entry.default ?? entry.App ?? Object.values(entry).find((v) => typeof v === "function");
if (App) createRoot(document.getElementById("root")).render(React.createElement(App));
else if (!document.getElementById("root").childNodes.length) throw new Error("No component is exported from this file.");
</script>"#,
                entry = serde_json::Value::String(format!("/{}", doc.entry)),
            ),
        ),
        Kind::Svg => page(
            doc,
            "<style>body{margin:0;display:grid;place-items:center;min-height:100vh}svg{max-width:100%;height:auto}</style>",
            source,
        ),
        Kind::Markdown => page(doc, DOC_STYLE, &markdown(source)),
        Kind::Js => page(
            doc,
            "",
            &format!("<div id=\"root\"></div><div id=\"app\"></div><script type=\"module\" src=\"/{}\"></script>", escape(&doc.entry)),
        ),
        Kind::Css => page(doc, &format!("<link rel=\"stylesheet\" href=\"/{}\">", escape(&doc.entry)), CSS_SAMPLE),
        Kind::Json => {
            let text = serde_json::from_str::<serde_json::Value>(source)
                .and_then(|v| serde_json::to_string_pretty(&v))
                .unwrap_or_else(|_| source.to_owned());
            page(doc, DOC_STYLE, &format!("<pre>{}</pre>", escape(&text)))
        }
        Kind::Text => page(doc, DOC_STYLE, &format!("<pre>{}</pre>", escape(source))),
    }
}

/// Swaps CDN copies of bundled libraries for the bundled ones, so common pages run offline.
fn html_helpers(source: &str) -> String {
    let bare_import = ["from \"react", "from 'react", "from \"lucide-react", "from \"recharts", "from 'lucide-react", "from 'recharts"]
        .iter()
        .any(|p| source.contains(p));
    if bare_import && !source.contains("importmap") {
        IMPORT_MAP.to_owned()
    } else {
        String::new()
    }
}

/// Puts `extra` before everything but the doctype. The parser then opens the head by itself, and
/// nothing in the page, such as a comment that holds a `<head>`, can come first.
pub fn insert_in_head(source: &str, extra: &str) -> String {
    let page = source.strip_prefix('\u{feff}').unwrap_or(source).trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
    let doctype = page.get(..9).filter(|d| d.eq_ignore_ascii_case("<!doctype")).and_then(|_| page.find('>'));
    let at = source.len() - page.len() + doctype.map_or(0, |end| end + 1);
    let mut html = String::with_capacity(source.len() + extra.len());
    html.push_str(&source[..at]);
    html.push_str(extra);
    html.push_str(&source[at..]);
    html
}

fn inject_head(source: &str, extra: &str, network: Network) -> String {
    let mut html = insert_in_head(source, extra);
    if network == Network::None {
        for from in ["https://cdn.tailwindcss.com/", "https://cdn.tailwindcss.com", "https://cdn.jsdelivr.net/npm/@tailwindcss/browser@4"] {
            html = html.replace(&format!("\"{from}\""), "\"/__vincennes/tailwind.js\"");
        }
    }
    html
}

fn markdown(source: &str) -> String {
    use pulldown_cmark::{html, CowStr, Event, Options, Parser, Tag};
    let safe =
        Parser::new_ext(source, Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH).map(
            |event| match event {
                // Markdown is a document here, not a program: embedded HTML shows as text.
                Event::Html(t) | Event::InlineHtml(t) => Event::Text(t),
                Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
                    let ok = dest_url.starts_with("https:") || dest_url.starts_with('#');
                    Event::Start(Tag::Link { link_type, dest_url: if ok { dest_url } else { CowStr::from("#") }, title, id })
                }
                other => other,
            },
        );
    let mut out = String::new();
    html::push_html(&mut out, safe);
    out
}

const DOC_STYLE: &str = "<style>:root{color-scheme:light dark}body{font:16px/1.6 -apple-system,system-ui,sans-serif;max-width:46rem;margin:2rem auto;padding:0 1.25rem}pre{overflow:auto;padding:1rem;border-radius:8px;background:color-mix(in srgb,currentColor 8%,transparent)}table{border-collapse:collapse}td,th{border:1px solid color-mix(in srgb,currentColor 25%,transparent);padding:.35rem .6rem}</style>";
const CSS_SAMPLE: &str = "<main><h1>Heading</h1><p>Paragraph with a <a href=\"#\">link</a> and <code>code</code>.</p><button type=\"button\">Button</button> <label>Field <input value=\"Text\"></label><ul><li>One</li><li>Two</li></ul></main>";

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(kind: Kind, entry: &str, source: &str) -> LabDoc {
        LabDoc {
            title: "T <x>".into(),
            kind,
            entry: entry.into(),
            files: [(entry.to_owned(), source.to_owned())].into(),
            network: Network::None,
        }
    }

    fn body(server: &LabServer, session: &str, path: &str) -> (u16, String) {
        let r = server.fetch(session, path).unwrap();
        (r.status, String::from_utf8(r.body).unwrap())
    }

    #[test]
    fn closed_network_names_no_host() {
        let policy = csp(Network::None);
        assert!(!policy.contains("http"), "{policy}");
        assert!(policy.starts_with("default-src 'none'"));
        assert!(!policy.contains('*'));
    }

    #[test]
    fn cdn_opens_code_only() {
        for part in csp(Network::Cdn).split("; ") {
            let code = ["script-src", "style-src", "font-src"].iter().any(|d| part.starts_with(d));
            assert_eq!(part.contains("https:"), code, "{part}");
        }
    }

    #[test]
    fn paths_cannot_climb() {
        for p in ["/../x", "/a/../../x", "/%2e%2e/x", "/a%5c..%5cx", "/a\\b", "/%00"] {
            assert_eq!(clean_path(p), None, "{p}");
        }
        assert_eq!(clean_path("/a/./b.js?x=../..").as_deref(), Some("a/b.js"));
        assert_eq!(clean_path("/").as_deref(), Some(""));
    }

    #[test]
    fn sessions_are_separate_and_close() {
        let s = LabServer::default();
        let a = s.open(doc(Kind::Html, "index.html", "<p>A")).unwrap();
        let b = s.open(doc(Kind::Html, "index.html", "<p>B")).unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(body(&s, &a, "/").1.contains("<p>A"));
        assert!(body(&s, &b, "/index.html").1.contains("<p>B"));
        s.close(&a);
        assert!(s.fetch(&a, "/").is_err());
        assert_eq!(body(&s, &b, "/other.js").0, 404);
    }

    #[test]
    fn session_count_is_bounded() {
        let s = LabServer::default();
        let first = s.open(doc(Kind::Html, "index.html", "")).unwrap();
        for _ in 0..MAX_SESSIONS {
            s.open(doc(Kind::Html, "index.html", "")).unwrap();
        }
        assert!(s.fetch(&first, "/").is_err());
        assert_eq!(s.sessions.lock().unwrap().len(), MAX_SESSIONS);
    }

    #[test]
    fn policy_comes_before_any_page_code() {
        for source in [
            "<!doctype html><html><head><script>1</script></head></html>",
            "<html lang=en><body><header>x</header><script>1</script></body></html>",
            "<script>1</script>",
            "<!DOCTYPE html>\n<body><script>1</script>",
            "<header>h</header><script>1</script>",
            "<!--<head>--><script>1</script>",
            "<script>1</script><head></head>",
            "\u{feff} \n<!doctype html><!--<html>--><script>1</script>",
            "<!-- a --><!doctype html><script>1</script>",
            "<!doctype",
        ] {
            let html = index(&doc(Kind::Html, "index.html", source));
            let policy = html.find("<meta http-equiv=\"Content-Security-Policy\"").expect("policy");
            let before = html[..policy].trim_start_matches('\u{feff}').trim().to_ascii_lowercase();
            assert!(before.is_empty() || before == "<!doctype html>", "{html}");
        }
    }

    #[test]
    fn markdown_does_not_run_html() {
        let html = markdown("# Hi\n\n<script>alert(1)</script>\n\n[x](javascript:alert(1)) <img src=x onerror=alert(1)>");
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("<img"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
    }

    #[test]
    fn titles_and_text_are_escaped() {
        let html = index(&doc(Kind::Text, "a.txt", "<script>x</script>"));
        assert!(html.contains("&lt;script&gt;x") && html.contains("T &lt;x&gt;"));
    }

    #[test]
    fn a_syntax_error_is_thrown_in_the_page() {
        let s = LabServer::default();
        let id = s.open(doc(Kind::React, "App.jsx", "export default () => <div>")).unwrap();
        let (status, js) = body(&s, &id, "/App.jsx");
        assert_eq!(status, 200);
        assert!(js.starts_with("throw new SyntaxError("), "{js}");
    }
}
