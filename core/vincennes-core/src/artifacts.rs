//! Artifacts: finding runnable code in text, the rules for their files, and exporting them.

use crate::checks::Verdict;
use crate::error::{CoreError, Result};
use crate::labserve::{self, Kind};
use crate::transpile;
use crate::util::clean;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

pub type Files = BTreeMap<String, String>;

pub const MAX_FILES: usize = 40;
pub const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_EXPORT: usize = 64 * 1024 * 1024;
const MAX_PIECES: usize = 200;
const MAX_TEXT: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Version {
    pub number: u32,
    pub note: String,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<Verdict>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    pub id: String,
    pub title: String,
    pub kind: Kind,
    pub entry: String,
    pub source: Value,
    pub versions: Vec<Version>,
    pub current: u32,
    pub created_at: String,
    pub updated_at: String,
}

/// Runnable code found in text, not saved yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub title: String,
    pub kind: Kind,
    pub entry: String,
    pub files: Files,
}

// Files ------------------------------------------------------------------------------------

/// Paths are names inside an artifact, never places on disk, and must survive being a URL.
pub fn check_path(raw: &str) -> Result<String> {
    let path = raw.strip_prefix("./").unwrap_or(raw);
    let ok = (1..=200).contains(&path.len())
        && !path.contains(['\\', ':', '?', '#', '%', '"', '\'', '<', '>', '`'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|p| !matches!(p, "" | "." | "..") && p.trim() == p)
        && !path.starts_with("__vincennes");
    if ok {
        Ok(path.to_owned())
    } else {
        Err(CoreError::invalid("A file path must be relative, like src/App.tsx, without \"..\" or special characters."))
    }
}

pub fn check_files(files: Files) -> Result<Files> {
    if files.is_empty() {
        return Err(CoreError::invalid("An artifact needs at least one file."));
    }
    if files.len() > MAX_FILES {
        return Err(CoreError::invalid(format!("An artifact can hold at most {MAX_FILES} files.")));
    }
    if files.values().any(|f| f.len() > MAX_FILE_BYTES) {
        return Err(CoreError::invalid("A file in an artifact can be at most 512 KB."));
    }
    let count = files.len();
    let files = files.into_iter().map(|(path, text)| Ok((check_path(&path)?, text))).collect::<Result<Files>>()?;
    if files.len() != count {
        return Err(CoreError::invalid("Two files have the same path."));
    }
    Ok(files)
}

fn ext(path: &str) -> &str {
    path.rsplit('/').next().and_then(|name| name.rsplit_once('.')).map_or("", |(_, e)| e)
}

pub fn kind_of(path: &str, source: &str) -> Kind {
    match ext(path).to_ascii_lowercase().as_str() {
        "html" | "htm" => Kind::Html,
        "jsx" | "tsx" => Kind::React,
        "svg" => Kind::Svg,
        "md" | "markdown" => Kind::Markdown,
        "js" | "mjs" | "ts" if returns_markup(source) => Kind::React,
        "js" | "mjs" | "ts" => Kind::Js,
        "css" => Kind::Css,
        "json" => Kind::Json,
        _ => Kind::Text,
    }
}

/// Which file a browser should start with.
pub fn guess_entry(files: &Files) -> Option<(Kind, String)> {
    let rank = |path: &String, source: &String| {
        let kind = kind_of(path, source);
        let name = path.rsplit('/').next().unwrap_or(path).split('.').next().unwrap_or("").to_lowercase();
        let by_kind = match kind {
            Kind::Html => 0,
            Kind::React => 1,
            Kind::Svg => 3,
            Kind::Js => 2,
            Kind::Markdown => 4,
            Kind::Css => 5,
            Kind::Json => 6,
            Kind::Text => 7,
        };
        let by_name = match name.as_str() {
            "index" if kind != Kind::React => 0,
            "app" => 0,
            "index" | "main" => 1,
            _ => 2,
        };
        (by_kind, by_name, path.matches('/').count(), path.len(), path.clone())
    };
    let (path, source) = files.iter().min_by_key(|(p, s)| rank(p, s))?;
    Some((kind_of(path, source), path.clone()))
}

/// Fences a file so that backticks inside it can't end the block.
pub fn fenced(path: &str, source: &str) -> String {
    let longest = source.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    let end = if source.ends_with('\n') { "" } else { "\n" };
    format!("{fence}{} path={path}\n{source}{end}{fence}\n", ext(path))
}

// Finding code in text -----------------------------------------------------------------------

struct Block {
    info: String,
    body: String,
    /// The last line of prose before the block, which often names the file.
    before: String,
}

/// Fenced blocks. Accepts longer fences, tildes, indentation, and a last block that never ends.
fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut open: Option<(char, usize, usize, Block)> = None;
    let mut before = String::new();
    // Inside a Markdown block of plain ``` fences, inner ```lang lines open blocks of their own.
    let mut inner = 0;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let mark = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = mark.map_or(0, |m| trimmed.chars().take_while(|c| *c == m).count());
        let rest = trimmed[run..].trim();
        if let Some((fence, length, margin, block)) = &mut open {
            let is_fence = mark == Some(*fence) && run >= *length;
            let nests = matches!(first_word(&block.info).as_str(), "markdown" | "md");
            if is_fence && rest.is_empty() && inner == 0 {
                out.extend(open.take().map(|(_, _, _, b)| b));
                before.clear();
                continue;
            }
            if is_fence && nests {
                inner = if rest.is_empty() { inner - 1 } else { inner + 1 };
            }
            let cut = line.len() - line.trim_start_matches([' ', '\t']).len();
            block.body.push_str(line.get(cut.min(*margin)..).unwrap_or(line));
            block.body.push('\n');
        } else if run >= 3 && !(mark == Some('`') && rest.contains('`')) {
            inner = 0;
            let block = Block { info: rest.to_owned(), body: String::new(), before: std::mem::take(&mut before) };
            open = mark.map(|m| (m, run, indent, block));
        } else if !trimmed.is_empty() {
            before = trimmed.to_owned();
        }
    }
    out.extend(open.map(|(_, _, _, b)| b));
    out
}

fn first_word(info: &str) -> String {
    info.split(|c: char| c.is_whitespace() || matches!(c, ':' | '{' | ',')).next().unwrap_or("").to_ascii_lowercase()
}

const KNOWN: &[&str] = &["html", "htm", "jsx", "tsx", "js", "mjs", "ts", "css", "json", "svg", "md", "markdown", "txt"];

/// A usable path with an extension we know, or nothing.
fn known_path(raw: &str) -> Option<String> {
    let path = check_path(raw.trim().trim_matches(['"', '\'', '`', '*'])).ok()?;
    (KNOWN.contains(&ext(&path).to_ascii_lowercase().as_str()) && !path.contains([' ', '='])).then_some(path)
}

fn path_in_info(info: &str) -> Option<String> {
    let words = info.split_whitespace();
    for word in words {
        for key in ["path=", "file=", "filename=", "title=", "name="] {
            if let Some(path) = word.strip_prefix(key).and_then(known_path) {
                return Some(path);
            }
        }
        let after_colon = word.split_once(':').map_or(word, |(_, p)| p);
        if after_colon.contains('.') {
            if let Some(path) = known_path(after_colon) {
                return Some(path);
            }
        }
    }
    None
}

/// `// path=src/App.tsx`, `/* app.css */`, `<!-- index.html -->` on the first line.
fn path_in_comment(line: &str) -> Option<String> {
    let line = line.trim();
    let inner = ["//", "/*", "<!--", "#", "{/*"].iter().find_map(|open| line.strip_prefix(open))?;
    let inner = ["*/}", "*/", "-->"].iter().fold(inner.trim(), |s, end| s.strip_suffix(end).unwrap_or(s).trim());
    let inner = ["path=", "path:", "file:", "File:", "filename:", "Filename:"].iter().find_map(|k| inner.strip_prefix(k)).unwrap_or(inner);
    known_path(inner)
}

/// `return <x`, `return (<x` or `=> <x`: the mark of JSX, rather than HTML in a string.
fn returns_markup(source: &str) -> bool {
    ["return", "=>"].iter().any(|word| {
        source.match_indices(word).any(|(at, _)| {
            let rest = source[at + word.len()..].trim_start_matches(|c: char| c.is_whitespace() || c == '(');
            let mut chars = rest.chars();
            chars.next() == Some('<') && chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '>')
        })
    })
}

fn component_name(source: &str) -> Option<String> {
    let named = |after: &str| {
        let name: String = after.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        name.starts_with(char::is_uppercase).then_some(name)
    };
    [
        "export default function ",
        "export default class ",
        "export default ",
        "export function ",
        "export const ",
        "function ",
        "const ",
        "class ",
    ]
    .iter()
    .find_map(|key| source.match_indices(key).find_map(|(at, _)| named(&source[at + key.len()..])))
}

fn is_react(source: &str) -> bool {
    component_name(source).is_some() && returns_markup(source) || source.contains("export default") && returns_markup(source)
}

/// Needs Node or a bundler, so the Lab could only fail on it.
fn needs_node(source: &str) -> bool {
    ["require(", "module.exports", "process.env", "process.argv", "from \"node:", "from 'node:", "from \"fs\"", "from 'fs'", "#!/"]
        .iter()
        .any(|m| source.contains(m))
}

/// Code that stands on its own without a fence.
fn bare_code(text: &str) -> Option<(Kind, &str)> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(start) = lower.find("<!doctype html").or_else(|| lower.find("<html").filter(|_| lower.contains("</html>"))) {
        let end = lower.rfind("</html>").map(|e| e + 7).filter(|e| *e > start).unwrap_or(trimmed.len());
        return Some((Kind::Html, &trimmed[start..end]));
    }
    if lower.starts_with("<svg") || lower.starts_with("<?xml") && lower.contains("<svg") {
        return lower.rfind("</svg>").map(|end| (Kind::Svg, &trimmed[..end + 6]));
    }
    let starts_like_code = ["import ", "export ", "\"use client\"", "'use client'", "function ", "const ", "//", "/*"];
    if starts_like_code.iter().any(|s| trimmed.starts_with(s)) && trimmed.contains("export default") && is_react(trimmed) {
        return Some((Kind::React, trimmed));
    }
    if trimmed.starts_with(['{', '[']) && serde_json::from_str::<Value>(trimmed).is_ok_and(|v| is_data(&v)) {
        return Some((Kind::Json, trimmed));
    }
    None
}

fn is_data(v: &Value) -> bool {
    v.as_object().is_some_and(|o| !o.is_empty()) || v.as_array().is_some_and(|a| !a.is_empty())
}

struct Piece {
    path: Option<String>,
    /// The name to use when the text gave none.
    fallback: &'static str,
    kind: Kind,
    body: String,
    used: bool,
}

fn piece(block: Block) -> Option<Piece> {
    let mut body = block.body;
    let mut path = path_in_info(&block.info);
    let first = body.lines().next().unwrap_or("").to_owned();
    if let Some(named) = path_in_comment(&first) {
        path.get_or_insert(named);
        body = body[first.len()..].trim_start_matches(['\r', '\n']).to_owned();
    }
    let path = path.or_else(|| {
        let hint = block.before.trim_start_matches(['#', '*', '-', ' ']).trim_end_matches([':', '*', ' ']);
        known_path(hint)
    });
    if body.trim().is_empty() || body.len() > MAX_FILE_BYTES {
        return None;
    }
    let lang = match first_word(&block.info) {
        // The info string may be just the file name.
        word if word.contains('.') || word.contains('=') => String::new(),
        word => word,
    };
    let lang = if lang.is_empty() { path.as_deref().map(ext).unwrap_or("").to_owned() } else { lang };
    let react = is_react(&body);
    let (kind, fallback) = match lang.as_str() {
        "html" | "htm" | "xhtml" | "html5" => (Kind::Html, "index.html"),
        "tsx" | "typescriptreact" | "react" => (Kind::React, "App.tsx"),
        "jsx" | "javascriptreact" => (Kind::React, "App.jsx"),
        "ts" | "typescript" if react => (Kind::React, "App.tsx"),
        "js" | "javascript" | "mjs" | "ecmascript" if react => (Kind::React, "App.jsx"),
        "ts" | "typescript" => (Kind::Js, "main.ts"),
        "js" | "javascript" | "mjs" | "ecmascript" => (Kind::Js, "main.js"),
        "svg" => (Kind::Svg, "image.svg"),
        "xml" if body.contains("<svg") => (Kind::Svg, "image.svg"),
        "css" => (Kind::Css, "style.css"),
        "md" | "markdown" => (Kind::Markdown, "document.md"),
        "json" if serde_json::from_str::<Value>(&body).is_ok_and(|v| is_data(&v)) => (Kind::Json, "data.json"),
        "" => {
            let (kind, code) = bare_code(&body)?;
            let code = code.to_owned();
            body = code;
            (kind, default_name(kind))
        }
        _ => return None,
    };
    // A shell snippet marked as js, or a server file, can't run in a page.
    if path.is_none() && kind == Kind::Js && needs_node(&body) {
        return None;
    }
    Some(Piece { path, fallback, kind, body, used: false })
}

pub fn default_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Html => "index.html",
        Kind::React => "App.jsx",
        Kind::Svg => "image.svg",
        Kind::Markdown => "document.md",
        Kind::Js => "main.js",
        Kind::Css => "style.css",
        Kind::Json => "data.json",
        Kind::Text => "notes.txt",
    }
}

/// Values of `href` and `src` that point at a file of the page's own.
fn local_refs(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["href=", "src="] {
        for (at, _) in html.match_indices(key) {
            let rest = &html[at + key.len()..];
            let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) else { continue };
            let Some(value) = rest[1..].split(quote).next() else { continue };
            out.extend(known_path(value.trim_start_matches('/')));
        }
    }
    out.truncate(MAX_FILES);
    out
}

fn draft(kind: Kind, entry: String, files: Files) -> Draft {
    let source = files.get(&entry).map(String::as_str).unwrap_or("");
    Draft { title: title_of(kind, &entry, source), kind, entry, files }
}

pub fn title_of(kind: Kind, entry: &str, source: &str) -> String {
    let between = |open: &str, close: &str| {
        // ASCII lower-casing keeps byte positions the same.
        let lower = source.to_ascii_lowercase();
        let start = lower.find(open)?;
        let start = start + lower[start..].find('>')? + 1;
        let end = start + lower[start..].find(close)?;
        let mut plain = String::new();
        let mut in_tag = false;
        for c in source[start..end].chars() {
            match c {
                '<' => in_tag = true,
                '>' if in_tag => in_tag = false,
                c if !in_tag => plain.push(c),
                _ => {}
            }
        }
        let plain = plain.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'");
        Some(clean(&plain, 80)).filter(|t| !t.is_empty())
    };
    let found = match kind {
        Kind::Html => between("<title", "</title>").or_else(|| between("<h1", "</h1>")),
        Kind::Svg => between("<title", "</title>"),
        Kind::React => component_name(source),
        Kind::Markdown => source.lines().find_map(|l| l.trim_start().strip_prefix('#')).map(|l| clean(l.trim_start_matches('#'), 80)),
        _ => None,
    };
    found.filter(|t| !t.is_empty()).unwrap_or_else(|| {
        let name = entry.rsplit('/').next().unwrap_or(entry);
        if name == default_name(kind) || name == "main.ts" {
            match kind {
                Kind::Html => "Web page",
                Kind::React => "React component",
                Kind::Svg => "Drawing",
                Kind::Markdown => "Document",
                Kind::Js => "Script",
                Kind::Css => "Stylesheet",
                Kind::Json => "Data",
                Kind::Text => "Text",
            }
            .to_owned()
        } else {
            clean(name, 80)
        }
    })
}

/// Everything runnable in a text: its fenced blocks, or the text itself when it is code.
pub fn from_text(text: &str) -> Vec<Draft> {
    let mut end = text.len().min(MAX_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = &text[..end];
    let found = blocks(text);
    if found.is_empty() {
        return bare_code(text)
            .filter(|(_, code)| code.len() <= MAX_FILE_BYTES)
            .map(|(kind, code)| draft(kind, default_name(kind).into(), [(default_name(kind).to_owned(), code.to_owned())].into()))
            .into_iter()
            .collect();
    }
    let mut pieces: Vec<Piece> = found.into_iter().filter_map(piece).take(MAX_PIECES).collect();
    let mut out: Vec<(usize, Draft)> = Vec::new();

    // A page takes the unnamed style and script blocks that it links to.
    for i in 0..pieces.len() {
        if pieces[i].kind != Kind::Html {
            continue;
        }
        for wanted in local_refs(&pieces[i].body) {
            if pieces.iter().any(|p| p.path.as_deref() == Some(&wanted)) {
                continue;
            }
            let fits = |p: &Piece| match ext(&wanted) {
                "css" => p.kind == Kind::Css,
                "js" | "mjs" | "ts" => p.kind == Kind::Js,
                "jsx" | "tsx" => p.kind == Kind::React,
                _ => false,
            };
            if let Some(p) = pieces.iter_mut().find(|p| p.path.is_none() && !p.used && fits(p)) {
                p.path = Some(wanted);
                p.used = true;
            }
        }
        if pieces[i].path.is_none() {
            let refs = local_refs(&pieces[i].body);
            if refs.iter().any(|r| pieces.iter().any(|p| p.path.as_deref() == Some(r))) {
                pieces[i].path = Some("index.html".into());
            }
        }
    }

    // Named files belong together. A later block with the same name is the newer text.
    let mut together = Files::new();
    let mut first = usize::MAX;
    for (i, p) in pieces.iter().enumerate() {
        if let Some(path) = &p.path {
            together.insert(path.clone(), p.body.clone());
            first = first.min(i);
        }
    }
    if together.len() <= MAX_FILES {
        if let Some((kind, entry)) = guess_entry(&together) {
            out.push((first, draft(kind, entry, together)));
        }
    }
    for (i, p) in pieces.into_iter().enumerate() {
        if p.path.is_none() {
            out.push((i, draft(p.kind, p.fallback.into(), [(p.fallback.to_owned(), p.body)].into())));
        }
    }
    out.sort_by_key(|(at, _)| *at);
    out.into_iter().map(|(_, d)| d).collect()
}

/// The main artifact in a model's answer: a page or component before loose data or notes.
pub fn main_draft(text: &str) -> Option<Draft> {
    let rank = |d: &Draft| match d.kind {
        Kind::Html | Kind::React => 0,
        Kind::Svg | Kind::Js => 1,
        _ => 2,
    };
    from_text(text).into_iter().min_by_key(rank)
}

/// A repair may repeat only the files it changed. The others stay as they were.
pub fn merged(old: &Files, new: Draft) -> (Files, Kind, String) {
    let keeps_others = old.len() > 1 && new.files.keys().any(|p| old.contains_key(p));
    if !keeps_others {
        return (new.files, new.kind, new.entry);
    }
    let mut files = old.clone();
    files.extend(new.files);
    match guess_entry(&files).filter(|_| files.len() <= MAX_FILES) {
        Some((kind, entry)) => (files, kind, entry),
        None => (old.clone(), new.kind, new.entry),
    }
}

// Export -------------------------------------------------------------------------------------

fn data_url(mime: &str, body: &[u8]) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(body))
}

/// `./Button` as an import means Button.tsx, Button/index.js and so on.
fn find_module(files: &Files, from: &str, target: &str) -> Option<String> {
    let mut parts: Vec<&str> = match target.strip_prefix('/') {
        Some(_) => Vec::new(),
        None if target.starts_with('.') => from.split('/').rev().skip(1).collect::<Vec<_>>().into_iter().rev().collect(),
        None => return None,
    };
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    let base = parts.join("/");
    ["", ".js", ".jsx", ".ts", ".tsx", ".mjs", ".json", ".css", "/index.js", "/index.jsx", "/index.ts", "/index.tsx"]
        .iter()
        .map(|suffix| format!("{base}{suffix}"))
        .find(|p| files.contains_key(p))
}

fn is_script(path: &str) -> bool {
    matches!(ext(path), "js" | "mjs" | "ts" | "tsx" | "jsx")
}

fn too_large() -> CoreError {
    CoreError::invalid("This artifact is too large to save as one page.")
}

fn module_code(files: &Files, path: &str) -> Result<String> {
    // Each import of a stylesheet holds the whole of it, so the sum is watched on the way.
    let size = AtomicUsize::new(0);
    let resolve = |target: &str| {
        let found = find_module(files, path, target)?;
        let source = &files[&found];
        if size.fetch_add(source.len(), Ordering::Relaxed) > MAX_EXPORT {
            return None;
        }
        Some(match ext(&found) {
            "css" => data_url("text/css", source.as_bytes()),
            "json" => data_url("application/json", source.as_bytes()),
            _ => format!("#app/{found}"),
        })
    };
    let code = transpile::convert(path, &files[path], &resolve)
        .map_err(|e| CoreError::invalid(format!("{path} has a mistake, so it can't be exported: {e}")))?;
    if size.into_inner() > MAX_EXPORT || code.len() > MAX_EXPORT {
        return Err(too_large());
    }
    Ok(code)
}

const LIBRARIES: &[(&str, &str)] = &[
    ("react", "react.js"),
    ("react-dom", "react-dom.js"),
    ("react-dom/client", "react-dom-client.js"),
    ("react/jsx-runtime", "react-jsx-runtime.js"),
    ("react/jsx-dev-runtime", "react-jsx-runtime.js"),
    ("lucide-react", "lucide-react.js"),
    ("recharts", "recharts.js"),
];

/// Maps every module of the artifact, and the bundled libraries it uses, to data URLs.
fn import_map(files: &Files) -> Result<String> {
    let mut imports = serde_json::Map::new();
    let mut all = String::new();
    for path in files.keys().filter(|p| is_script(p)) {
        let code = module_code(files, path)?;
        let url = json!(data_url("text/javascript", code.as_bytes()));
        // Scripts written inside a page ask for "./main.js" instead.
        imports.insert(format!("./{path}"), url.clone());
        imports.insert(format!("#app/{path}"), url);
        all.push_str(&code);
        // Each module is in the map twice.
        if all.len() * 2 > MAX_EXPORT {
            return Err(too_large());
        }
    }
    all.extend(files.iter().filter(|(p, _)| ext(p) == "html").map(|(_, s)| s.as_str()));
    let uses = |name: &str| all.contains(&format!("\"{name}\"")) || all.contains(&format!("'{name}'"));
    let mut wanted: Vec<_> = LIBRARIES.iter().filter(|(name, _)| uses(name)).collect();
    if !wanted.is_empty() {
        // The libraries import each other by these names.
        wanted.extend(LIBRARIES.iter().filter(|(name, _)| name.starts_with("react")));
    }
    for (name, file) in wanted {
        imports.insert((*name).to_owned(), json!(data_url("text/javascript", labserve::vendored(file))));
    }
    if imports.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("<script type=\"importmap\">{}</script>", json!({ "imports": imports })))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// One HTML file that works by itself, offline.
pub fn export_html(title: &str, kind: Kind, entry: &str, files: &Files) -> Result<String> {
    let source = files.get(entry).ok_or_else(|| CoreError::invalid("This artifact has no starting file."))?;
    let page = |head: &str, body: &str| {
        format!(
            "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{}</title>{head}</head><body>{body}</body></html>\n",
            escape(title)
        )
    };
    let html = match kind {
        Kind::Html => {
            let mut html = source.clone();
            for (path, text) in files.iter().filter(|(p, _)| *p != entry) {
                let (mime, body) = match ext(path) {
                    "css" => ("text/css", text.clone()),
                    "svg" => ("image/svg+xml", text.clone()),
                    "json" => ("application/json", text.clone()),
                    _ if is_script(path) => ("text/javascript", module_code(files, path)?),
                    _ => continue,
                };
                let url = data_url(mime, body.as_bytes());
                for quote in ['"', '\''] {
                    for prefix in ["", "./", "/"] {
                        for key in ["href", "src"] {
                            let link = format!("{key}={quote}{prefix}{path}{quote}");
                            if html.len() + html.matches(&link).count() * url.len() > MAX_EXPORT {
                                return Err(too_large());
                            }
                            html = html.replace(&link, &format!("{key}={quote}{url}{quote}"));
                        }
                    }
                }
            }
            let modules: Files = files
                .iter()
                .filter(|(p, _)| is_script(p) || *p == entry || ext(p) == "json" || ext(p) == "css")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let map = if source.contains("importmap") { String::new() } else { import_map(&modules)? };
            labserve::insert_in_head(&html, &map)
        }
        Kind::React | Kind::Js => {
            let start = if kind == Kind::React {
                format!(
                    "<div id=\"root\"></div><script type=\"module\">\nimport React from \"react\"; import {{ createRoot }} from \"react-dom/client\";\nimport * as entry from {};\nconst App = entry.default ?? entry.App ?? Object.values(entry).find((v) => typeof v === \"function\");\nif (App) createRoot(document.getElementById(\"root\")).render(React.createElement(App));\n</script>",
                    json!(format!("#app/{entry}"))
                )
            } else {
                format!(
                    "<div id=\"root\"></div><div id=\"app\"></div><script type=\"module\">import {};</script>",
                    json!(format!("#app/{entry}"))
                )
            };
            let mut head = import_map(files)?;
            if kind == Kind::React {
                head.push_str(&format!("<script src=\"{}\"></script>", data_url("text/javascript", labserve::vendored("tailwind.js"))));
            }
            page(&head, &start)
        }
        _ => {
            let doc = labserve::LabDoc {
                title: title.to_owned(),
                kind,
                entry: entry.to_owned(),
                files: files.clone(),
                network: labserve::Network::None,
            };
            let html = labserve::index(&doc);
            // The Lab links the stylesheet by its Lab address.
            match kind {
                Kind::Css => {
                    html.replace(&format!("href=\"/{}\"", escape(entry)), &format!("href=\"{}\"", data_url("text/css", source.as_bytes())))
                }
                _ => html,
            }
        }
    };
    if html.len() > MAX_EXPORT {
        return Err(too_large());
    }
    Ok(html)
}

pub fn file_name(title: &str) -> String {
    let mut name = String::new();
    for c in title.chars().take(60) {
        if c.is_alphanumeric() {
            name.extend(c.to_lowercase());
        } else if !name.ends_with('-') && !name.is_empty() {
            name.push('-');
        }
    }
    let name = name.trim_end_matches('-');
    format!("{}.html", if name.is_empty() { "artifact" } else { name })
}

pub fn diff(a: &Files, b: &Files) -> Vec<Value> {
    let mut paths: Vec<&String> = a.keys().chain(b.keys()).collect();
    paths.sort();
    paths.dedup();
    let empty = String::new();
    paths
        .into_iter()
        .filter(|p| a.get(*p) != b.get(*p))
        .map(|path| {
            let (old, new) = (a.get(path).unwrap_or(&empty), b.get(path).unwrap_or(&empty));
            let text = similar::TextDiff::from_lines(old.as_str(), new.as_str());
            let unified = text.unified_diff().context_radius(3).header(&format!("a/{path}"), &format!("b/{path}")).to_string();
            json!({"path": path, "unified": unified})
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn found(text: &str) -> Vec<(Kind, String, Vec<String>)> {
        from_text(text).into_iter().map(|d| (d.kind, d.title, d.files.into_keys().collect())).collect()
    }

    fn one(text: &str) -> Draft {
        let mut all = from_text(text);
        assert_eq!(all.len(), 1, "{text}\n{all:#?}");
        all.remove(0)
    }

    const APP: &str = "export default function Counter() {\n  return (\n    <p>1</p>\n  );\n}";

    #[test]
    fn single_blocks_by_language() {
        for (info, body, kind, title) in [
            ("html", "<title>A &amp; B</title><p>x", Kind::Html, "A & B"),
            ("HTML", "<h1 class=x>Big <b>news</b></h1>", Kind::Html, "Big news"),
            ("html", "<p>x</p>", Kind::Html, "Web page"),
            ("jsx", APP, Kind::React, "Counter"),
            ("javascript", APP, Kind::React, "Counter"),
            ("typescript", APP, Kind::React, "Counter"),
            ("tsx filename=\"src/Counter.tsx\"", APP, Kind::React, "Counter"),
            ("svg", "<svg><title>Sun</title></svg>", Kind::Svg, "Sun"),
            ("xml", "<svg></svg>", Kind::Svg, "Drawing"),
            ("css", "p { color: red }", Kind::Css, "Stylesheet"),
            ("js", "document.body.innerHTML = '<p>hi</p>';", Kind::Js, "Script"),
            ("json", "{\"a\": 1}", Kind::Json, "Data"),
            ("markdown", "# Plan\n\ntext", Kind::Markdown, "Plan"),
            ("", "<!doctype html><title>T</title>", Kind::Html, "T"),
        ] {
            let d = one(&format!("Sure!\n\n```{info}\n{body}\n```\nDone."));
            assert_eq!((d.kind, d.title.as_str()), (kind, title), "{info}");
            assert_eq!(d.files[&d.entry].trim_end(), body);
        }
    }

    #[test]
    fn other_languages_and_prose_are_ignored() {
        for text in [
            "",
            "Just prose about <html> tags and `code`.",
            "```bash\nnpm install\n```",
            "```sh\ncat index.html\n```",
            "```python\nprint('<html></html>')\n```",
            "```\nsome output\n```",
            "```js\nconst fs = require('fs');\n```",
            "```json\nnot json\n```",
            "```html\n\n```",
            "```mermaid\ngraph TD\n```",
            "Inline ```html <b>x</b>``` fence.",
            "{\"a\"",
            "[]",
        ] {
            assert_eq!(from_text(text), [], "{text}");
        }
    }

    #[test]
    fn unfenced_code() {
        assert_eq!(
            one("Here you go:\n<!DOCTYPE html>\n<html><title>X</title></html>\nEnjoy!").files["index.html"],
            "<!DOCTYPE html>\n<html><title>X</title></html>"
        );
        assert_eq!(one("<svg viewBox='0 0 1 1'></svg>").kind, Kind::Svg);
        assert_eq!(one(&format!("import React from 'react';\n{APP}")).kind, Kind::React);
        assert_eq!(one("[{\"a\": 1}]").kind, Kind::Json);
    }

    #[test]
    fn fences_of_every_shape() {
        assert_eq!(one("```html\n<p>cut off").files["index.html"], "<p>cut off\n");
        assert_eq!(one("````html\n<pre>\n```\nx\n```\n</pre>\n````").files["index.html"], "<pre>\n```\nx\n```\n</pre>\n");
        assert_eq!(one("~~~css\np{}\n~~~").kind, Kind::Css);
        assert_eq!(one("1. Page\n\n   ```html\n   <ul>\n     <li>x\n   ```").files["index.html"], "<ul>\n  <li>x\n");
        let md = one("```markdown\n# T\n```js\nlet a\n```\nend\n```");
        assert_eq!((md.kind, md.files["document.md"].as_str()), (Kind::Markdown, "# T\n```js\nlet a\n```\nend\n"));
        assert_eq!(one("```html\r\n<p>x</p>\r\n```\r\n").files["index.html"].trim_end(), "<p>x</p>");
    }

    #[test]
    fn named_files_make_one_artifact() {
        let d = one("```tsx path=src/App.tsx\nimport { Card } from './Card';\nexport default () => <Card/>;\n```\n```tsx path=src/Card.tsx\nexport const Card = () => <p/>;\n```\n```css path=src/app.css\np{}\n```\n```bash\nnpm i\n```");
        assert_eq!((d.kind, d.entry.as_str(), d.files.len()), (Kind::React, "src/App.tsx", 3));
        let d = one("```js\n// path=lib/a.js\nlet a;\n```\n```html\n<!-- index.html -->\n<script src=\"lib/a.js\"></script>\n```");
        assert_eq!((d.kind, d.entry.as_str(), d.files["lib/a.js"].as_str()), (Kind::Html, "index.html", "let a;\n"));
        let d = one("**src/App.jsx**\n```jsx\nexport default () => <p/>;\n```\n`theme.css`:\n```css\np{}\n```");
        assert_eq!(d.files.keys().collect::<Vec<_>>(), ["src/App.jsx", "theme.css"]);
        let d = one("```html path=index.html\nold\n```\nBetter:\n```html path=index.html\nnew\n```");
        assert_eq!(d.files["index.html"], "new\n");
    }

    #[test]
    fn a_page_takes_the_blocks_it_links_to() {
        let page = "```html\n<link rel=\"stylesheet\" href=\"styles.css\"><script src='./app.js'></script>\n```\n";
        let d = one(&format!("{page}```css\np{{}}\n```\n```javascript\nalert(1)\n```"));
        assert_eq!(d.files.keys().collect::<Vec<_>>(), ["app.js", "index.html", "styles.css"]);
        assert_eq!(found("```html\n<p>a\n```\n```css\np{}\n```").len(), 2);
        assert_eq!(found("```html\n<p>a\n```\n```html\n<p>b\n```").len(), 2);
    }

    #[test]
    fn unsafe_names_are_not_used() {
        for info in ["html path=../../etc/passwd.html", "html path=/abs.html", "html path=C:\\x.html"] {
            let d = one(&format!("```{info}\n<p>x\n```"));
            assert_eq!(d.entry, "index.html", "{info}");
        }
    }

    #[test]
    fn path_rules() {
        for good in ["index.html", "./a.js", "src/ui/Button.tsx", "my file.txt", "日本.md"] {
            assert!(check_path(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "/a",
            "../a",
            "a/../b",
            "a//b",
            "a/./b",
            "a\\b",
            "a\0b",
            "c:/x",
            "a?b",
            "a#b",
            "a%2e",
            "__vincennes/react.js",
            " a",
            "a/",
            "x\ny",
            &"a".repeat(201),
        ] {
            assert!(check_path(bad).is_err(), "{bad:?}");
        }
        let many: Files = (0..=MAX_FILES).map(|i| (format!("{i}.js"), String::new())).collect();
        assert!(check_files(many).is_err() && check_files(Files::new()).is_err());
        assert!(check_files([("a.js".to_owned(), "x".repeat(MAX_FILE_BYTES + 1))].into()).is_err());
        assert!(check_files([("a.js".to_owned(), String::new()), ("./a.js".to_owned(), String::new())].into()).is_err());
    }

    #[test]
    fn a_fenced_file_reads_back_the_same() {
        for source in ["<p>x</p>\n", "a ``` b ```` c\n```\nd\n"] {
            let d = one(&fenced("index.html", source));
            assert_eq!(d.files["index.html"], source);
        }
    }

    #[test]
    fn exports_stand_alone() {
        let files: Files = [
            (
                "src/App.tsx".to_owned(),
                "import { Box } from './Box';\nimport './a.css';\nimport d from '../d.json';\nexport default () => <Box n={d.n}/>;"
                    .to_owned(),
            ),
            ("src/Box.tsx".to_owned(), "export const Box = (p: { n: number }) => <b>{p.n}</b>;".to_owned()),
            ("src/a.css".to_owned(), "b{color:red}".to_owned()),
            ("d.json".to_owned(), "{\"n\":1}".to_owned()),
        ]
        .into();
        let html = export_html("T </title><script>", Kind::React, "src/App.tsx", &files).unwrap();
        assert!(!html.contains("__vincennes") && !html.contains("vincennes-lab") && !html.contains("T </title>"));
        let map = html.split("<script type=\"importmap\">").nth(1).unwrap().split("</script>").next().unwrap();
        let map: Value = serde_json::from_str(map).unwrap();
        let decode =
            |k: &str| String::from_utf8(STANDARD.decode(map["imports"][k].as_str().unwrap().split(',').nth(1).unwrap()).unwrap()).unwrap();
        let app = decode("#app/src/App.tsx");
        assert!(
            app.contains("\"#app/src/Box.tsx\"") && app.contains("data:text/css;base64,") && app.contains("data:application/json;base64,"),
            "{app}"
        );
        assert!(map["imports"]["react"].is_string() && map["imports"]["recharts"].is_null());

        let files: Files = [
            (
                "index.html".to_owned(),
                "<html><head><link rel=stylesheet href=\"s.css\"></head><script type=\"module\" src=\"./m.js\"></script></html>".to_owned(),
            ),
            ("s.css".to_owned(), "p{}".to_owned()),
            ("m.js".to_owned(), "import './n.js';".to_owned()),
            ("n.js".to_owned(), "alert(1)".to_owned()),
        ]
        .into();
        let html = export_html("T", Kind::Html, "index.html", &files).unwrap();
        assert!(
            html.contains("href=\"data:text/css;base64,")
                && html.contains("src=\"data:text/javascript;base64,")
                && html.contains("#app/n.js")
        );
        assert!(html.find("importmap").unwrap() < html.find("type=\"module\"").unwrap());
        for (kind, name) in [
            (Kind::Css, "a.css"),
            (Kind::Markdown, "a.md"),
            (Kind::Svg, "a.svg"),
            (Kind::Json, "a.json"),
            (Kind::Text, "a.txt"),
            (Kind::Js, "a.js"),
        ] {
            let html = export_html("T", kind, name, &[(name.to_owned(), "x".to_owned())].into()).unwrap();
            assert!(!html.contains("=\"/"), "{html}");
        }
    }

    #[test]
    fn an_export_cannot_grow_without_bound() {
        let big = |name: &str, entry: (&str, String)| -> Files {
            [(name.to_owned(), "x".repeat(MAX_FILE_BYTES)), (entry.0.to_owned(), entry.1)].into()
        };
        for (kind, files) in [
            (Kind::Html, big("a.svg", ("index.html", "<img src=\"a.svg\">".repeat(200)))),
            (Kind::Js, big("a.css", ("index.js", "import './a.css';\n".repeat(200)))),
        ] {
            let entry = files.keys().find(|k| k.starts_with("index")).unwrap();
            let error = export_html("T", kind, entry, &files).unwrap_err();
            assert_eq!(
                (error.code, error.message.as_str()),
                (crate::error::Code::Invalid, "This artifact is too large to save as one page.")
            );
            let few: Files =
                files.iter().map(|(k, v)| (k.clone(), v.chars().take(if k == entry { 19 } else { usize::MAX }).collect())).collect();
            assert!(export_html("T", kind, entry, &few).is_ok());
        }
    }

    #[test]
    fn repairs_keep_files_they_do_not_mention() {
        let old: Files = [("index.html", "a"), ("app.js", "b")].map(|(k, v)| (k.to_owned(), v.to_owned())).into();
        let (files, kind, entry) = merged(&old, one("```js path=app.js\nc\n```"));
        assert_eq!((files.len(), files["app.js"].as_str(), kind, entry.as_str()), (2, "c\n", Kind::Html, "index.html"));
        let (files, ..) = merged(&[("index.html".to_owned(), "a".to_owned())].into(), one("```html\nz\n```"));
        assert_eq!(files["index.html"], "z\n");
    }

    #[test]
    fn small_helpers() {
        assert_eq!(file_name("Tip splitter: v2!"), "tip-splitter-v2.html");
        assert_eq!(file_name("../"), "artifact.html");
        let d = diff(
            &[("a".to_owned(), "1\n2\n".to_owned())].into(),
            &[("a".to_owned(), "1\n3\n".to_owned()), ("b".to_owned(), "x\n".to_owned())].into(),
        );
        assert_eq!(d.len(), 2);
        assert!(d[0]["unified"].as_str().unwrap().contains("-2\n+3"), "{}", d[0]);
    }

    proptest! {
        #[test]
        fn any_text_is_safe(parts in proptest::collection::vec("(```|````|~~~|html|jsx|md|\n| path=a.js|<html>|</html>|<svg|<title|</title>|İ|日|export default |return <|\\{|\"|src=\"x.js\"|.{0,6})", 0..40)) {
            let text = parts.concat();
            for d in from_text(&text) {
                prop_assert!(d.files.contains_key(&d.entry));
                prop_assert!(check_files(d.files).is_ok());
            }
        }
    }
}
