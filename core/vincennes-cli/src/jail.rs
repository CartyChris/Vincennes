//! Runs a command so that it can only do what the person agreed to.
//!
//! On a Mac this is Apple's own sandbox, through `sandbox-exec`. A command reads the system, its tools
//! and its folder; it writes in its folder and a temporary one; it has no network but this Mac itself;
//! and it can't ask other apps to act for it. Anywhere else commands are refused.

use crate::place::Place;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Jail {
    /// Apple's sandbox.
    Seatbelt,
    /// Nothing can be contained here, so nothing is run.
    None,
    /// For tests on other systems.
    #[cfg(test)]
    Open,
}

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Later rules win over earlier ones, but only within one operation: a rule for `file-read-data` beats any
/// rule for `file-read*`. So what opens a folder again names the same operation as what closed it.
/// Going out is judged by where it goes: the near end of a new connection has no address yet, and matches anything.
/// Paths come in as parameters, so a name can't break the rules.
const RULES: &str = r#"(version 1)
(deny default)
(allow process-exec*)
(allow process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow ipc-posix-sem)
(allow ipc-posix-shm*)
(allow pseudo-tty)
(allow mach-lookup
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.system.opendirectoryd.membership")
  (global-name "com.apple.system.logger")
  (global-name "com.apple.system.notification_center")
  (global-name "com.apple.logd")
  (global-name "com.apple.diagnosticd")
  (global-name "com.apple.PowerManagement.control"))
(allow network-bind (local ip "localhost:*"))
(allow network-inbound (local ip "localhost:*"))
(allow network-outbound (remote ip "localhost:*"))
(allow network* (local unix-socket (subpath (param "TEMP"))))
(allow network* (remote unix-socket (subpath (param "TEMP"))))
(allow file-read*)
(allow file-ioctl)
(deny file-read-data (subpath (param "HOME")))
(deny file-read-data (subpath "/Volumes"))
(deny file-read-data (subpath "/private/var/folders"))
TOOLS
(deny file-read-data (regex #"/\.cargo/credentials"))
(allow file-read-data (subpath (param "TEMP")))
(allow file-read-data (subpath (param "FOLDER")))
(allow file-write* (subpath (param "TEMP")))
(allow file-write* (subpath (param "FOLDER")))
(allow file-write* (literal "/dev/null") (literal "/dev/tty") (literal "/dev/zero") (literal "/dev/dtracehelper") (regex #"^/dev/ttys[0-9]+$") (regex #"^/dev/fd/"))
(deny file-write* (subpath (param "HOOKS")))
(deny file-write* (literal (param "GITCONFIG")))
"#;

/// Folders of the home folder that hold programs and not the person's things.
const TOOLS: &[&str] = &[
    ".asdf",
    ".bun",
    ".cargo",
    ".deno",
    ".gem",
    ".local/bin",
    ".local/lib",
    ".local/pipx",
    ".local/share/fnm",
    ".local/share/mise",
    ".local/share/uv",
    ".local/state/fnm_multishells",
    ".npm-global",
    ".nvm",
    ".pyenv",
    ".rbenv",
    ".rustup",
    ".sdkman",
    ".swiftpm",
    ".volta",
    "Library/Developer",
    "Library/Python",
    "Library/pnpm",
    "go",
];

impl Jail {
    pub fn here() -> Self {
        if cfg!(target_os = "macos") && Path::new(SANDBOX_EXEC).exists() {
            Self::Seatbelt
        } else {
            Self::None
        }
    }

    pub fn contains(self) -> bool {
        self != Self::None
    }

    /// Prepares a command. `folder` and `temp` must be real paths, without links.
    pub fn command(self, place: &Place, program: &Path, args: &[String], folder: &Path, temp: &Path) -> io::Result<Command> {
        let home = place.home.canonicalize()?;
        let mut command = match self {
            Self::None => return Err(io::Error::other("Commands can be run only on a Mac, where they can be contained.")),
            #[cfg(test)]
            Self::Open => {
                let mut c = Command::new(program);
                c.args(args);
                c
            }
            Self::Seatbelt => {
                let mut rules = String::new();
                let mut c = Command::new(SANDBOX_EXEC);
                for (i, dir) in TOOLS.iter().enumerate() {
                    c.arg("-D").arg(define(&format!("TOOL{i}"), &home.join(dir)));
                    rules.push_str(&format!("(allow file-read-data (subpath (param \"TOOL{i}\")))\n"));
                }
                let git = folder.join(".git");
                for (name, path) in [
                    ("HOME", home.as_path()),
                    ("TEMP", temp),
                    ("FOLDER", folder),
                    ("HOOKS", &git.join("hooks")),
                    ("GITCONFIG", &git.join("config")),
                ] {
                    c.arg("-D").arg(define(name, path));
                }
                c.arg("-p").arg(RULES.replace("TOOLS\n", &rules)).arg(program).args(args);
                c
            }
        };
        command.current_dir(folder).env_clear();
        // Nothing of the person's own environment, which often holds keys.
        for name in ["USER", "LOGNAME", "LANG", "LC_ALL", "SHELL"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .env("HOME", &home)
            .env("PATH", place.path_variable())
            .env("TMPDIR", temp)
            .env("TERM", "dumb")
            .env("NO_COLOR", "1")
            .env("CI", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("npm_config_cache", temp.join("npm"))
            .env("npm_config_userconfig", "/dev/null")
            .env("CARGO_NET_OFFLINE", "true")
            .env("PYTHONDONTWRITEBYTECODE", "1");
        Ok(command)
    }
}

fn define(name: &str, path: &Path) -> std::ffi::OsString {
    let mut out = std::ffi::OsString::from(name);
    out.push("=");
    out.push(path);
    out
}

/// A folder for one command, gone when it is dropped.
pub struct Temp(PathBuf);

impl Temp {
    pub fn new() -> io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let base = std::env::temp_dir().canonicalize()?;
        for _ in 0..100 {
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
            let dir = base.join(format!("vincennes-{}-{n}-{time:x}", std::process::id()));
            // Made new, so that nobody else can have put something there.
            if std::fs::DirBuilder::new().mode(0o700).create(&dir).is_ok() {
                return Ok(Self(dir));
            }
        }
        Err(io::Error::other("No temporary folder could be made."))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_temporary_folder_goes_away() {
        let temp = Temp::new().unwrap();
        let path = temp.path().to_owned();
        std::fs::write(path.join("x"), "x").unwrap();
        drop(temp);
        assert!(!path.exists());
    }

    #[test]
    fn nothing_runs_where_nothing_is_contained() {
        let dir = tempfile::tempdir().unwrap();
        let place = Place { home: dir.path().into(), dir: dir.path().into(), search: vec![] };
        assert!(Jail::None.command(&place, Path::new("/bin/echo"), &[], dir.path(), dir.path()).is_err());
    }

    /// The real sandbox, on a Mac: what must work, and what must not.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_sandbox_holds() {
        use crate::proc::finish;
        use std::time::Duration;
        assert_eq!(Jail::here(), Jail::Seatbelt);
        let outer = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
        let outer = outer.path().canonicalize().unwrap();
        let folder = outer.join("project");
        std::fs::create_dir_all(folder.join(".git/hooks")).unwrap();
        std::fs::write(outer.join("secret.txt"), "TOPSECRET").unwrap();
        std::fs::write(folder.join("open.txt"), "fine").unwrap();
        let place = Place { home: outer.clone(), dir: outer.join(".vincennes"), search: vec!["/usr/bin".into(), "/bin".into()] };
        let temp = Temp::new().unwrap();
        let run = |script: String| {
            let c = Jail::Seatbelt.command(&place, Path::new("/bin/sh"), &["-c".into(), script], &folder, temp.path()).unwrap();
            finish(c, Vec::new(), Duration::from_secs(30))
        };
        let works = run("cat open.txt && echo made > new.txt && cat new.txt && echo t > \"$TMPDIR/t\" && ls /usr/bin | head -1".into())
            .await
            .unwrap();
        assert_eq!(works.code, Some(0), "{works:?}");
        assert!(works.out.contains("fine") && works.out.contains("made"), "{works:?}");

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let near = run(format!("/usr/bin/nc -z -w 3 127.0.0.1 {port}")).await.unwrap();
        assert_eq!(near.code, Some(0), "this Mac itself can be reached: {near:?}");

        let serves = run("/usr/bin/nc -l 127.0.0.1 47999 > /dev/null & sleep 1; /usr/bin/nc -z -w 3 127.0.0.1 47999".into()).await.unwrap();
        assert_eq!(serves.code, Some(0), "a test can start a server and talk to it: {serves:?}");

        for (what, script) in [
            ("reads outside the folder", format!("cat {}/secret.txt", outer.display())),
            ("follows a link outside", format!("ln -s {}/secret.txt link.txt; cat link.txt", outer.display())),
            ("writes outside the folder", format!("echo x > {}/out.txt", outer.display())),
            ("writes to the shared temporary folder", "echo x > /tmp/vincennes-escape.txt".into()),
            ("plants a git hook", "echo x > .git/hooks/pre-commit".into()),
            ("changes git's settings", "echo x > .git/config".into()),
            ("reaches the internet", "/usr/bin/nc -z -w 3 1.1.1.1 443".into()),
            ("asks a name server", "/usr/bin/dig +time=2 +tries=1 @1.1.1.1 example.com".into()),
            ("looks up a name", "/usr/bin/curl -sS -m 5 https://example.com".into()),
            ("opens an app", "/usr/bin/open -a Calculator".into()),
            ("asks another app to act", "/usr/bin/osascript -e 'tell application \"Finder\" to get name of startup disk'".into()),
            ("starts something outside", "/bin/launchctl submit -l vincennes.escape -- /usr/bin/touch /tmp/vincennes-escape.txt && test -e /tmp/vincennes-escape.txt".into()),
        ] {
            let e = run(script).await.unwrap();
            assert_ne!(e.code, Some(0), "it {what}: {e:?}");
            assert!(!e.out.contains("TOPSECRET"), "it {what}: {e:?}");
        }
        assert!(!outer.join("out.txt").exists() && !Path::new("/tmp/vincennes-escape.txt").exists());
    }
}
