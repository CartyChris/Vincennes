//! Reading and changing files inside one folder that the person chose.

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

const MAX_FILE: u64 = 5 * 1024 * 1024;
const MAX_ENTRIES: usize = 500;
const MAX_HITS: usize = 200;
/// Folders full of things that nobody wrote by hand.
const HEAVY: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    "dist",
    "build",
    ".build",
    "Pods",
    "DerivedData",
    ".gradle",
    ".cache",
];

type Answer = Result<Value, String>;

/// The chosen folder as a real path. Some folders hold far more than a project, and are refused.
pub fn folder(raw: &str, home: &Path) -> Result<PathBuf, String> {
    let gone = || "That folder can't be found. Choose it again.".to_owned();
    let path = Path::new(raw.trim());
    if !path.is_absolute() {
        return Err(gone());
    }
    let path = path.canonicalize().map_err(|_| gone())?;
    if !path.is_dir() {
        return Err(gone());
    }
    let home = home.canonicalize().unwrap_or_else(|_| home.to_owned());
    let too_much = "That folder holds too much. Choose the folder of one project.".to_owned();
    if home.starts_with(&path) {
        return Err(too_much);
    }
    if let Ok(inside) = path.strip_prefix(&home) {
        let first = inside.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
        // Settings, keys and the data of other apps.
        if first.starts_with('.') || first == "Library" {
            return Err("That folder holds settings and private data. Choose the folder of a project.".into());
        }
        if inside.components().count() == 1 && ["Desktop", "Documents", "Downloads"].contains(&first.as_str()) {
            return Err(too_much);
        }
        return Ok(path);
    }
    let system =
        ["/System", "/Library", "/Applications", "/usr", "/bin", "/sbin", "/etc", "/private/etc", "/private/var/db", "/dev", "/opt"];
    if path.components().count() < 3 || system.iter().any(|s| path.starts_with(s)) {
        return Err(too_much);
    }
    Ok(path)
}

/// Files that usually hold keys and passwords. A model has no use for them.
fn is_private(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let sample = [".example", ".sample", ".template", ".dist"].iter().any(|s| name.ends_with(s));
    let env = (name == ".env" || name.starts_with(".env.")) && !sample;
    let key = [".pem", ".p12", ".pfx", ".key", ".keychain-db", ".mobileprovision"].iter().any(|s| name.ends_with(s));
    env || key
        || ["id_rsa", "id_ed25519", "id_ecdsa", ".npmrc", ".netrc", ".pypirc", "credentials.json", "secrets.json"].contains(&name.as_str())
}

/// A path inside the folder, links followed. `None` for the part that doesn't exist yet is allowed.
fn inside(root: &Path, raw: &str) -> Result<PathBuf, String> {
    let given = Path::new(raw.trim());
    // A model may give the whole path. It is fine when it lies inside.
    let given = given.strip_prefix(root).unwrap_or(given);
    let mut parts = Vec::new();
    for part in given.components() {
        match part {
            Component::Normal(p) => parts.push(p),
            Component::CurDir => {}
            _ => return Err("The path must be inside the chosen folder.".into()),
        }
    }
    if raw.contains('\0') || parts.len() > 40 {
        return Err("That isn't a usable path.".into());
    }
    let mut path = root.to_owned();
    for (i, part) in parts.iter().enumerate() {
        path.push(part);
        match path.canonicalize() {
            Ok(real) if real.starts_with(root) => path = real,
            Ok(_) => return Err("That path leads out of the chosen folder.".into()),
            Err(_) if std::fs::symlink_metadata(&path).is_ok() => return Err("That path is a link that leads nowhere.".into()),
            Err(_) => {
                path.extend(&parts[i + 1..]);
                break;
            }
        }
    }
    Ok(path)
}

fn shown(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned()
}

fn read_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|_| "There is no such file.".to_owned())?;
    if !meta.is_file() {
        return Err("That is a folder, not a file.".into());
    }
    if meta.len() > MAX_FILE {
        return Err("That file is larger than 5 MB.".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_FILE + 1).read_to_end(&mut bytes))
        .map_err(|_| "That file can't be read.".to_owned())?;
    match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Ok(text),
        _ => Err("That isn't a text file.".into()),
    }
}

pub fn list(root: &Path, raw: &str) -> Answer {
    let start = inside(root, raw)?;
    if !start.is_dir() {
        return Err("There is no such folder.".into());
    }
    let (mut out, mut waiting, mut more) = (Vec::new(), VecDeque::from([start]), false);
    while let Some(dir) = waiting.pop_front() {
        let mut entries: Vec<_> = std::fs::read_dir(&dir).into_iter().flatten().flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if out.len() >= MAX_ENTRIES {
                more = true;
                break;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".DS_Store" {
                continue;
            }
            let path = shown(root, &entry.path());
            if kind.is_dir() {
                out.push(json!({"path": path, "kind": "folder"}));
                if !HEAVY.contains(&name.as_str()) {
                    waiting.push_back(entry.path());
                }
            } else {
                out.push(json!({"path": path, "kind": "file", "bytes": entry.metadata().map_or(0, |m| m.len())}));
            }
        }
        if more {
            break;
        }
    }
    Ok(json!({"entries": out, "more": more}))
}

pub fn read(root: &Path, raw: &str, from: Option<u64>, lines: Option<u64>) -> Answer {
    let path = inside(root, raw)?;
    if is_private(&path) {
        return Err("That file usually holds keys or passwords, so it stays private.".into());
    }
    let text = read_text(&path)?;
    let total = text.lines().count();
    let from = from.unwrap_or(1).max(1) as usize;
    let count = lines.unwrap_or(600).clamp(1, 1500) as usize;
    let mut out = String::new();
    for (i, line) in text.lines().enumerate().skip(from - 1).take(count) {
        out.push_str(&format!("{:>5}  {line}\n", i + 1));
    }
    let last = (from - 1 + count).min(total);
    if from > 1 || last < total {
        out.push_str(&format!("(Lines {from} to {last} of {total}.)\n"));
    }
    if total == 0 {
        out = "(The file is empty.)".into();
    }
    Ok(json!({"text": out, "lines": total}))
}

pub fn find(root: &Path, wanted: &str, raw: &str) -> Answer {
    let start = inside(root, raw)?;
    let wanted = wanted.to_lowercase();
    if wanted.trim().is_empty() {
        return Err("Say what to look for.".into());
    }
    let (mut hits, mut waiting, begun) = (Vec::new(), VecDeque::from([start]), Instant::now());
    'all: while let Some(path) = waiting.pop_front() {
        if begun.elapsed() > Duration::from_secs(15) {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(&path)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| !HEAVY.contains(&e.file_name().to_string_lossy().as_ref()))
                .map(|e| e.path())
                .collect();
            entries.sort();
            waiting.extend(entries);
        } else if meta.is_file() && meta.len() < 1024 * 1024 && !is_private(&path) {
            let Ok(text) = read_text(&path) else { continue };
            for (i, line) in text.lines().enumerate().filter(|(_, l)| l.to_lowercase().contains(&wanted)) {
                hits.push(json!({"path": shown(root, &path), "line": i + 1, "text": line.trim().chars().take(240).collect::<String>()}));
                if hits.len() >= MAX_HITS {
                    break 'all;
                }
            }
        }
    }
    Ok(json!({"hits": hits}))
}

/// Tells one state of a file from another.
fn mark(text: Option<&str>) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let Some(text) = text else { return "none".into() };
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{}-{:x}", text.len(), hasher.finish())
}

/// Writes a file or changes one place in it. With `preview` it only says what would change.
pub fn write(root: &Path, args: &Value) -> Answer {
    let raw = args["path"].as_str().unwrap_or("");
    let path = inside(root, raw)?;
    if path == root {
        return Err("The path of the file is missing.".into());
    }
    if is_private(&path) {
        return Err("That file usually holds keys or passwords, so it can't be changed from here.".into());
    }
    // What stands there can run by itself later, far from any question to the person.
    if path.strip_prefix(root).is_ok_and(|p| p.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))) {
        return Err("Git's own files can't be changed from here.".into());
    }
    let old = if path.exists() { Some(read_text(&path)?) } else { None };
    let new = match (args["content"].as_str(), args["old"].as_str(), args["new"].as_str()) {
        (Some(content), ..) => content.to_owned(),
        (None, Some(from), Some(to)) => {
            let text = old.as_deref().ok_or("There is no such file.")?;
            if from.is_empty() {
                return Err("Give the old text that should be replaced.".into());
            }
            match text.matches(from).count() {
                1 => text.replacen(from, to, 1),
                0 => return Err("The old text isn't in the file. Read the file again and copy it exactly, without line numbers.".into()),
                n => return Err(format!("The old text is in the file {n} times. Give more of what stands around it.")),
            }
        }
        _ => return Err("Give either the complete content, or the old and the new text.".into()),
    };
    if new.len() as u64 > MAX_FILE {
        return Err("That is more than 5 MB.".into());
    }
    let was = mark(old.as_deref());
    if args["preview"] == true {
        let name = shown(root, &path);
        let diff = similar::TextDiff::from_lines(old.as_deref().unwrap_or(""), &new)
            .unified_diff()
            .context_radius(3)
            .header(&name, &name)
            .to_string();
        return Ok(json!({"exists": old.is_some(), "diff": diff, "was": was}));
    }
    if args["was"].as_str() != Some(was.as_str()) {
        return Err("The file changed in the meantime, so nothing was written. Read it again.".into());
    }
    save(&path, new.as_bytes()).map_err(|e| format!("The file couldn't be written: {e}"))?;
    Ok(json!({"saved": shown(root, &path)}))
}

/// Puts the whole new file in place at once, so that it is never half written.
fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or_else(|| io::Error::other("no folder"))?;
    std::fs::create_dir_all(dir)?;
    let mode = std::fs::metadata(path).map_or(0o644, |m| m.mode() & 0o777);
    // A name of its own for each save, because several can go on in one folder at once.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let next = dir.join(format!(".vincennes-{}-{}-{time:x}.new", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&next)?;
    let written = (|| {
        file.write_all(bytes)?;
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        std::fs::rename(&next, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&next);
    }
    written
}

/// New files that git doesn't know yet, as if they were changes.
pub fn as_new(root: &Path, name: &str) -> String {
    let Ok(path) = inside(root, name) else { return String::new() };
    if is_private(&path) {
        return format!("+++ {name} (kept private)\n");
    }
    match read_text(&path) {
        Ok(text) => {
            let lines: String = text.lines().take(800).map(|l| format!("+{l}\n")).collect();
            format!("--- /dev/null\n+++ {name}\n{lines}")
        }
        Err(_) => format!("+++ {name} (not text)\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Project {
        _dir: tempfile::TempDir,
        home: PathBuf,
        root: PathBuf,
    }

    fn project() -> Project {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let root = home.join("code/app");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
        std::fs::write(root.join("src/main.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(root.join("node_modules/x/two.txt"), "two\n").unwrap();
        std::fs::write(root.join(".env"), "KEY=two\n").unwrap();
        std::fs::write(home.join("secret.txt"), "two\n").unwrap();
        std::os::unix::fs::symlink(home.join("secret.txt"), root.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(home.join("nowhere"), root.join("dangling.txt")).unwrap();
        Project { _dir: dir, home, root }
    }

    #[test]
    fn only_the_folder_of_a_project_is_taken() {
        let p = project();
        let take = |f: &Path| folder(f.to_str().unwrap(), &p.home);
        assert_eq!(take(&p.root).unwrap(), p.root);
        for name in [".ssh", "Library/Mail", "Documents"] {
            std::fs::create_dir_all(p.home.join(name)).unwrap();
            assert!(take(&p.home.join(name)).is_err(), "{name}");
        }
        std::fs::create_dir_all(p.home.join("Documents/thesis")).unwrap();
        assert!(take(&p.home.join("Documents/thesis")).is_ok());
        for bad in ["/", "/usr", "/etc", "relative", "", "/no/such/folder"] {
            assert!(folder(bad, &p.home).is_err(), "{bad}");
        }
        assert!(take(&p.home).is_err() && take(p.home.parent().unwrap()).is_err());
        std::os::unix::fs::symlink(p.home.join(".ssh"), p.home.join("innocent")).unwrap();
        assert!(take(&p.home.join("innocent")).is_err());
    }

    #[test]
    fn nothing_outside_can_be_reached() {
        let p = project();
        for bad in ["../../secret.txt", "/etc/passwd", "link.txt", "src/../../../secret.txt", ".env"] {
            assert!(read(&p.root, bad, None, None).is_err(), "{bad}");
            assert!(write(&p.root, &json!({"path": bad, "content": "x", "preview": true})).is_err(), "{bad}");
        }
        for bad in [".git/hooks/pre-commit", ".GIT/config", "dangling.txt", ""] {
            assert!(write(&p.root, &json!({"path": bad, "content": "x", "preview": true})).is_err(), "{bad}");
        }
        assert_eq!(std::fs::read_to_string(p.home.join("secret.txt")).unwrap(), "two\n");
        assert!(read(&p.root, p.root.join("src/main.txt").to_str().unwrap(), None, None).is_ok());
    }

    #[test]
    fn saves_at_the_same_time_stay_apart() {
        let p = project();
        std::thread::scope(|all| {
            for n in 0..8 {
                let root = &p.root;
                all.spawn(move || {
                    for round in 0..25 {
                        let text = format!("{n} {round} ").repeat(2000);
                        save(&root.join(format!("{n}.txt")), text.as_bytes()).unwrap();
                        assert_eq!(std::fs::read_to_string(root.join(format!("{n}.txt"))).unwrap(), text);
                    }
                });
            }
        });
        let left = std::fs::read_dir(&p.root).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".new"));
        assert_eq!(left.count(), 0);
    }

    #[test]
    fn a_change_is_shown_and_then_made() {
        let p = project();
        let mut args = json!({"path": "src/main.txt", "old": "two", "new": "TWO", "preview": true});
        let shown = write(&p.root, &args).unwrap();
        assert!(shown["exists"] == true && shown["diff"].as_str().unwrap().contains("-two\n+TWO"));
        assert_eq!(std::fs::read_to_string(p.root.join("src/main.txt")).unwrap(), "one\ntwo\nthree\n");
        args["preview"] = json!(false);
        args["was"] = shown["was"].clone();
        write(&p.root, &args).unwrap();
        assert_eq!(std::fs::read_to_string(p.root.join("src/main.txt")).unwrap(), "one\nTWO\nthree\n");
        // What was shown no longer holds.
        args["old"] = json!("TWO");
        assert!(write(&p.root, &args).unwrap_err().contains("changed in the meantime"));

        let fresh = json!({"path": "docs/new/a.md", "content": "hi\n", "preview": true});
        assert_eq!(write(&p.root, &fresh).unwrap()["was"], "none");
        write(&p.root, &json!({"path": "docs/new/a.md", "content": "hi\n", "was": "none"})).unwrap();
        assert_eq!(std::fs::read_to_string(p.root.join("docs/new/a.md")).unwrap(), "hi\n");
        std::fs::write(p.root.join("twice.txt"), "a a").unwrap();
        assert!(write(&p.root, &json!({"path": "twice.txt", "old": "a", "new": "b", "preview": true})).unwrap_err().contains("2 times"));
    }

    #[test]
    fn looking_around_skips_what_nobody_wrote() {
        let p = project();
        let all = list(&p.root, "").unwrap();
        let paths: Vec<&str> = all["entries"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap()).collect();
        assert!(paths.contains(&"src/main.txt") && paths.contains(&"node_modules") && !paths.contains(&"node_modules/x"));
        let hits = find(&p.root, "TWO", "").unwrap();
        assert_eq!(hits["hits"], json!([{"path": "src/main.txt", "line": 2, "text": "two"}]));
        let part = read(&p.root, "src/main.txt", Some(2), Some(1)).unwrap();
        assert_eq!(part["text"], "    2  two\n(Lines 2 to 2 of 3.)\n");
    }
}
