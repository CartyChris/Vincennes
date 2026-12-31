//! Where the helper keeps its few files, and where programs are found.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Place {
    pub home: PathBuf,
    /// `~/.vincennes`
    pub dir: PathBuf,
    /// Folders that hold programs, in the order they are searched.
    pub search: Vec<PathBuf>,
}

/// A command-line tool that the person added, or changes to a known one.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Custom {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The program and its arguments. `{prompt}`, `{system}` and `{model}` are filled in.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}

/// An MCP server, in the shape that Claude and most editors use.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpServer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

/// Programs started at login get a short PATH, so the usual places are added.
const USUAL: &[&str] = &[
    ".local/bin",
    ".claude/local",
    ".bun/bin",
    ".npm-global/bin",
    ".volta/bin",
    ".cargo/bin",
    ".deno/bin",
    ".opencode/bin",
    ".grok/bin",
    ".asdf/shims",
    ".local/share/mise/shims",
    "Library/pnpm",
    "go/bin",
    "bin",
];

impl Place {
    pub fn of_this_user() -> io::Result<Self> {
        let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute());
        let home = home.ok_or_else(|| io::Error::other("HOME isn't set."))?;
        let mut search: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        search.extend(USUAL.iter().map(|d| home.join(d)));
        // Node versions kept by nvm, the newest first.
        let mut versions: Vec<PathBuf> =
            std::fs::read_dir(home.join(".nvm/versions/node")).into_iter().flatten().flatten().map(|e| e.path().join("bin")).collect();
        versions.sort_by_key(|p| std::cmp::Reverse(version_of(p)));
        search.extend(versions);
        search.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
        let mut seen = std::collections::HashSet::new();
        search.retain(|p| p.is_absolute() && seen.insert(p.clone()));
        let dir =
            std::env::var_os("VINCENNES_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".vincennes"));
        Ok(Self { dir, home, search })
    }

    pub fn find(&self, program: &str) -> Option<PathBuf> {
        if program.contains('/') {
            let path = PathBuf::from(program);
            return (path.is_absolute() && runnable(&path)).then_some(path);
        }
        self.search.iter().map(|d| d.join(program)).find(|p| runnable(p))
    }

    pub fn path_variable(&self) -> std::ffi::OsString {
        std::env::join_paths(self.search.iter().filter(|p| p.is_dir())).unwrap_or_default()
    }

    /// Makes the folder, readable by this user only.
    pub fn prepare(&self) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))
    }

    pub fn read(&self, name: &str) -> Option<Value> {
        serde_json::from_slice(&std::fs::read(self.dir.join(name)).ok()?).ok()
    }

    /// Replaces a file in one step. It may hold a secret, so only this user can read it.
    pub fn write(&self, name: &str, value: &Value) -> io::Result<()> {
        self.prepare()?;
        let (path, next) = (self.dir.join(name), self.dir.join(format!("{name}.{}.new", std::process::id())));
        let text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
        let _ = std::fs::remove_file(&next);
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&next)?;
        io::Write::write_all(&mut file, text.as_bytes())?;
        std::fs::rename(&next, path)
    }

    pub fn remove(&self, name: &str) {
        let _ = std::fs::remove_file(self.dir.join(name));
    }

    pub fn customs(&self) -> BTreeMap<String, Custom> {
        self.read("clis.json").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
    }

    pub fn save_customs(&self, all: &BTreeMap<String, Custom>) -> io::Result<()> {
        self.write("clis.json", &json!(all))
    }

    pub fn mcp_servers(&self) -> BTreeMap<String, McpServer> {
        self.read("mcp.json").and_then(|v| serde_json::from_value(v["mcpServers"].clone()).ok()).unwrap_or_default()
    }

    pub fn save_mcp_servers(&self, all: &BTreeMap<String, McpServer>) -> io::Result<()> {
        self.write("mcp.json", &json!({"mcpServers": all}))
    }
}

fn version_of(path: &Path) -> Vec<u32> {
    let name = path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    name.trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

pub fn runnable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// A name that is safe in ids, file names and tool names.
pub fn is_id(name: &str) -> bool {
    (1..=24).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn place(dir: &Path) -> Place {
        Place { home: dir.to_owned(), dir: dir.join(".vincennes"), search: vec![dir.join("bin")] }
    }

    #[test]
    fn files_are_private_and_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let p = place(dir.path());
        assert!(p.customs().is_empty() && p.mcp_servers().is_empty());
        let mut all = BTreeMap::new();
        all.insert("mine".to_owned(), Custom { name: "Mine".into(), command: vec!["mine".into(), "{prompt}".into()], models: vec![] });
        p.save_customs(&all).unwrap();
        p.save_customs(&all).unwrap();
        assert_eq!(p.customs(), all);
        let mode = |f: &Path| std::fs::metadata(f).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&p.dir), mode(&p.dir.join("clis.json"))), (0o700, 0o600));
        assert_eq!(std::fs::read_dir(&p.dir).unwrap().count(), 1);
    }

    #[test]
    fn only_programs_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let p = place(dir.path());
        std::fs::create_dir_all(dir.path().join("bin/folder")).unwrap();
        std::fs::write(dir.path().join("bin/notes"), "x").unwrap();
        std::fs::write(dir.path().join("bin/tool"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(dir.path().join("bin/tool"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(p.find("tool").is_some());
        for no in ["folder", "notes", "missing", "bin/tool", "../bin/tool"] {
            assert!(p.find(no).is_none(), "{no}");
        }
    }

    #[test]
    fn ids_are_simple() {
        assert!(is_id("claude") && is_id("my-tool2"));
        assert!(!is_id("") && !is_id("A") && !is_id("a b") && !is_id("a/b") && !is_id("-x") && !is_id(&"a".repeat(25)));
    }
}
