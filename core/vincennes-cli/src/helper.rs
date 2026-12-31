//! The helper: does for the sandboxed app what the sandbox keeps the app from doing.
//!
//! It answers on 127.0.0.1 to whoever knows its token, which the person pastes into the app once. It
//! asks no questions itself. The app asks the person, and the limits are checked again here: which
//! folders can be used, what a command can touch, and which files stay private.

use crate::clis::{self, as_chunk, Ask, Event};
use crate::files;
use crate::jail::{Jail, Temp};
use crate::mcp::Servers;
use crate::place::Place;
use crate::proc::finish;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio_util::sync::CancellationToken;
use vincennes_core::httpd::{self, Request, Responder};

pub const FILE: &str = "helper.json";
pub const APP: &str = "app.json";
const PORT: u16 = 47615;

pub struct Helper {
    pub place: Place,
    pub jail: Jail,
    mcp: Arc<Servers>,
    /// What `--version` said, by program and the time it was last changed.
    versions: Mutex<HashMap<(PathBuf, Option<SystemTime>), String>>,
}

type Answer = Result<Value, String>;

/// Port and token, made once and kept, so that the app stays connected.
pub fn identity(place: &Place) -> io::Result<(u16, String)> {
    let saved = place.read(FILE);
    let token = saved.as_ref().and_then(|v| v["token"].as_str()).filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()));
    let port = saved.as_ref().and_then(|v| v["port"].as_u64()).and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0).unwrap_or(PORT);
    if let Some(token) = token {
        return Ok((port, token.to_owned()));
    }
    let mut bytes = [0u8; 32];
    io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    place.write(FILE, &json!({"port": port, "token": token}))?;
    Ok((port, token))
}

impl Helper {
    pub fn new(place: Place, jail: Jail) -> Self {
        Self { place, jail, mcp: Arc::default(), versions: Mutex::default() }
    }

    /// Answers until stopped. Gives the port through `ready` once it listens.
    pub async fn serve(self: Arc<Self>, stop: CancellationToken, ready: impl FnOnce(u16)) -> io::Result<()> {
        let (port, token) = identity(&self.place)?;
        let listener = httpd::bind(port).await?;
        let actual = listener.local_addr()?.port();
        if actual != port {
            // Another program has the port. The app needs the new code.
            self.place.write(FILE, &json!({"port": actual, "token": token}))?;
        }
        ready(actual);
        let me = self.clone();
        httpd::serve(listener, token, stop, move |request, to| {
            let me = me.clone();
            async move { me.answer(request, to).await }
        })
        .await;
        Ok(())
    }

    async fn answer(&self, request: Request, mut to: Responder) {
        if request.method != "POST" {
            return drop(to.problem(405, "Only POST is used here.").await);
        }
        let Some(body) = request.json().filter(Value::is_object) else {
            return drop(to.problem(400, "The body isn't a JSON object.").await);
        };
        if matches!(request.path.as_str(), "/cli/chat" | "/cli/work") {
            return drop(self.stream(&body, request.path == "/cli/work", to).await);
        }
        let work = async {
            match request.path.as_str() {
                "/status" => Ok(self.status().await),
                "/app" => self.remember_app(&body),
                "/run" => self.run(&body).await,
                "/git/diff" => self.git_diff(&body).await,
                "/mcp/list" => Ok(self.mcp.list(&self.place).await),
                "/mcp/call" => {
                    let text = |k: &str| body[k].as_str().unwrap_or("");
                    self.mcp.call(&self.place, text("server"), text("tool"), &body["arguments"]).await
                }
                "/fs/list" | "/fs/read" | "/fs/find" | "/fs/write" => self.files(request.path.clone(), body.clone()).await,
                _ => Err("There is nothing at this address.".into()),
            }
        };
        // When the app hangs up, the work is dropped and its programs stop.
        let done = tokio::select! {
            done = work => done,
            _ = to.gone() => return,
        };
        let _ = match done {
            Ok(v) => to.json(200, &v).await,
            Err(why) => to.problem(400, &why).await,
        };
    }

    async fn status(&self) -> Value {
        let mut set = tokio::task::JoinSet::new();
        for (i, tool) in clis::installed(&self.place).into_iter().enumerate() {
            let changed = std::fs::metadata(&tool.path).and_then(|m| m.modified()).ok();
            let key = (tool.path.clone(), changed);
            let known = self.versions.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
            let mut command = Command::new(&tool.path);
            command.arg("--version").env("PATH", self.place.path_variable()).env("NO_COLOR", "1").current_dir("/");
            let knows = clis::known_ids().contains(&tool.id.as_str());
            set.spawn(async move {
                let version = match known {
                    Some(version) => version,
                    // What a tool of the person's own does with --version isn't known.
                    None if !knows => String::new(),
                    None => {
                        let said = finish(command, Vec::new(), Duration::from_secs(6)).await.map(|e| e.out).unwrap_or_default();
                        said.lines().map(str::trim).find(|l| l.chars().any(|c| c.is_ascii_digit())).unwrap_or("").chars().take(60).collect()
                    }
                };
                (i, tool, key, version)
            });
        }
        let mut found = Vec::new();
        while let Some(done) = set.join_next().await {
            if let Ok((i, tool, key, version)) = done {
                if !version.is_empty() {
                    self.versions.lock().unwrap_or_else(|e| e.into_inner()).insert(key, version.clone());
                }
                found.push((i, json!({"id": tool.id, "name": tool.name, "version": version, "path": tool.path, "models": tool.models, "works": tool.works})));
            }
        }
        found.sort_by_key(|(i, _)| *i);
        json!({"version": env!("CARGO_PKG_VERSION"), "contained": self.jail.contains(), "clis": found.into_iter().map(|(_, t)| t).collect::<Vec<_>>(), "servers": []})
    }

    /// Where the app's gateway is, so that `vincennes` in Terminal can use it.
    fn remember_app(&self, body: &Value) -> Answer {
        let app = &body["app"];
        let local = app["url"].as_str().is_some_and(|u| u.starts_with("http://127.0.0.1:"));
        if local && app["token"].is_string() {
            self.place.write(APP, app).map_err(|e| e.to_string())?;
        } else {
            self.place.remove(APP);
        }
        Ok(json!({}))
    }

    fn folder(&self, body: &Value) -> Result<PathBuf, String> {
        files::folder(body["folder"].as_str().unwrap_or(""), &self.place.home)
    }

    async fn files(&self, path: String, body: Value) -> Answer {
        let root = self.folder(&body)?;
        // Reading many files can take a while, and others wait on this thread.
        let work = tokio::task::spawn_blocking(move || {
            let text = |k: &str| body[k].as_str().unwrap_or("");
            match path.as_str() {
                "/fs/list" => files::list(&root, text("path")),
                "/fs/read" => files::read(&root, text("path"), body["from_line"].as_u64(), body["lines"].as_u64()),
                "/fs/find" => files::find(&root, text("text"), text("path")),
                _ => files::write(&root, &body),
            }
        });
        work.await.map_err(|_| "That didn't work.".to_owned())?
    }

    async fn contained(&self, folder: &Path, command: &[String], patience: Duration) -> Answer {
        let Some((program, args)) = command.split_first() else { return Err("The command is empty.".into()) };
        let local = program.contains('/') && !program.starts_with('/');
        let path = if local {
            // A script of the project's own, such as ./gradlew.
            folder.join(program).canonicalize().ok().filter(|p| p.starts_with(folder) && crate::place::runnable(p))
        } else {
            self.place.find(program)
        };
        let path = path.ok_or_else(|| format!("{program} isn't installed, or can't be run."))?;
        let temp = Temp::new().map_err(|e| e.to_string())?;
        let command = self.jail.command(&self.place, &path, args, folder, temp.path()).map_err(|e| e.to_string())?;
        let ended = finish(command, Vec::new(), patience).await.map_err(|e| format!("{program} couldn't be started: {e}"))?;
        Ok(json!({"code": ended.code, "stdout": ended.out, "stderr": ended.err, "timed_out": ended.timed_out}))
    }

    async fn run(&self, body: &Value) -> Answer {
        let folder = self.folder(body)?;
        let parts = body["command"].as_array().ok_or("The command is missing.")?;
        let command: Vec<String> = parts.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect();
        if command.len() != parts.len() || command.iter().any(|p| p.contains('\0')) {
            return Err("The command must be a list of texts.".into());
        }
        let seconds = body["seconds"].as_u64().unwrap_or(120).clamp(1, 900);
        self.contained(&folder, &command, Duration::from_secs(seconds)).await
    }

    async fn git_diff(&self, body: &Value) -> Answer {
        let folder = self.folder(body)?;
        let git = |args: &[&str]| {
            // A repository can name programs to run for a diff. None of them is.
            let mut all: Vec<String> =
                ["git", "-c", "core.fsmonitor=false", "--no-optional-locks", "--no-pager"].map(str::to_owned).to_vec();
            all.extend(args.iter().map(|a| (*a).to_owned()));
            all
        };
        let patience = Duration::from_secs(30);
        let diff =
            self.contained(&folder, &git(&["diff", "--no-ext-diff", "--no-textconv", "--no-color", "HEAD", "--", "."]), patience).await?;
        if diff["code"] != 0 {
            return Err("Git can't show the changes here. The folder needs a repository with at least one commit.".into());
        }
        let mut text = diff["stdout"].as_str().unwrap_or("").to_owned();
        let new = self.contained(&folder, &git(&["ls-files", "--others", "--exclude-standard", "--", "."]), patience).await?;
        for name in new["stdout"].as_str().unwrap_or("").lines().take(40) {
            text.push_str(&files::as_new(&folder, name));
            if text.len() > 400_000 {
                break;
            }
        }
        Ok(json!({"diff": text}))
    }

    async fn stream(&self, body: &Value, works: bool, to: Responder) -> io::Result<()> {
        let text = |k: &str| body[k].as_str().map(str::to_owned).filter(|s| !s.is_empty());
        let ready = (|| {
            let id = text("cli").unwrap_or_default();
            let tool = clis::find(&self.place, &id).ok_or_else(|| format!("{id} isn't installed here."))?;
            let ask = Ask {
                model: text("model"),
                system: text("system").unwrap_or_default(),
                prompt: text("prompt").ok_or("The prompt is empty.")?,
                effort: text("effort"),
                work_in: if works { Some(self.folder(body)?) } else { None },
            };
            let empty = Temp::new().map_err(|e| e.to_string())?;
            let running = tool.start(&self.place, &ask, empty.path())?;
            Ok::<_, String>((running, empty))
        })();
        let (mut running, _empty) = match ready {
            Ok(ready) => ready,
            Err(why) => return to.problem(400, &why).await,
        };
        let mut events = to.events().await?;
        loop {
            let event = tokio::select! {
                event = running.next() => event,
                _ = events.gone() => return Ok(()),
            };
            events.event(&as_chunk(&event)).await?;
            match event {
                Event::Done => {
                    events.raw("data: [DONE]\n\n").await?;
                    return events.end().await;
                }
                Event::Failed(_) => return events.end().await,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Rig {
        _dir: tempfile::TempDir,
        home: PathBuf,
        url: String,
        token: String,
        stop: CancellationToken,
        client: reqwest::Client,
    }

    fn program(home: &Path, name: &str, body: &str) {
        let path = home.join("bin").join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    async fn rig(jail: Jail) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::create_dir_all(home.join("code/app")).unwrap();
        std::fs::write(home.join("code/app/a.txt"), "one\n").unwrap();
        let place =
            Place { home: home.clone(), dir: home.join(".vincennes"), search: vec![home.join("bin"), "/usr/bin".into(), "/bin".into()] };
        // Any free port, so that tests can run side by side.
        place.write(FILE, &json!({"port": 0, "token": "ab".repeat(32)})).unwrap();
        let (_, token) = identity(&place).unwrap();
        let stop = CancellationToken::new();
        let (send, port) = tokio::sync::oneshot::channel();
        let helper = Arc::new(Helper::new(place, jail));
        let stopping = stop.clone();
        tokio::spawn(async move {
            helper
                .serve(stopping, |port| {
                    let _ = send.send(port);
                })
                .await
                .unwrap()
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        Rig { _dir: dir, home, url: format!("http://127.0.0.1:{}", port.await.unwrap()), token, stop, client }
    }

    impl Rig {
        async fn say(&self, path: &str, body: Value) -> (u16, String) {
            let r = self.client.post(format!("{}{path}", self.url)).bearer_auth(&self.token).json(&body).send().await.unwrap();
            (r.status().as_u16(), r.text().await.unwrap())
        }

        async fn ok(&self, path: &str, body: Value) -> Value {
            let (status, text) = self.say(path, body).await;
            assert_eq!(status, 200, "{path}: {text}");
            serde_json::from_str(&text).unwrap()
        }

        async fn no(&self, path: &str, body: Value) -> String {
            let (status, text) = self.say(path, body).await;
            assert_eq!(status, 400, "{path}: {text}");
            serde_json::from_str::<Value>(&text).unwrap()["error"]["message"].as_str().unwrap().to_owned()
        }

        fn app(&self) -> PathBuf {
            self.home.join("code/app")
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.stop.cancel();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tool_is_found_asked_and_understood() {
        let rig = rig(Jail::Open).await;
        // It says what it was given and where it stands.
        program(
            &rig.home,
            "claude",
            r#"if [ "$1" = "--version" ]; then echo "9.9.9 (Claude Code)"; exit; fi
input=$(cat); here=$(ls -A | wc -l | tr -d ' ')
printf '{"type":"stream_event","event":{"delta":{"type":"text_delta","text":"got %s; files here: %s"}}}\n' "$input" "$here"
printf '{"type":"result","is_error":false,"result":"x","usage":{"input_tokens":1,"output_tokens":2}}\n'"#,
        );
        let status = rig.ok("/status", json!({})).await;
        assert_eq!(
            (status["clis"][0]["id"].clone(), status["clis"][0]["version"].clone()),
            (json!("claude"), json!("9.9.9 (Claude Code)")),
            "{status}"
        );
        let (code, text) = rig.say("/cli/chat", json!({"cli": "claude", "prompt": "hello", "system": "Be brief."})).await;
        assert_eq!(code, 200);
        assert!(
            text.contains("got hello; files here: 0")
                && text.contains("\"completion_tokens\":2")
                && text.trim_end().ends_with("data: [DONE]"),
            "{text}"
        );
        assert!(rig.no("/cli/chat", json!({"cli": "nothing", "prompt": "x"})).await.contains("isn't installed"));
        assert!(rig.no("/cli/work", json!({"cli": "claude", "prompt": "x", "folder": "/"})).await.contains("too much"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failing_tool_says_why() {
        let rig = rig(Jail::Open).await;
        program(&rig.home, "copilot", "cat > /dev/null; echo 'Please sign in first' >&2; exit 1");
        let (_, text) = rig.say("/cli/chat", json!({"cli": "copilot", "prompt": "hello"})).await;
        assert!(text.contains("GitHub Copilot: Please sign in first") && !text.contains("[DONE]"), "{text}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tool_works_in_the_folder_and_git_shows_it() {
        let rig = rig(Jail::Open).await;
        let git = |args: &[&str]| {
            let done = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(rig.app())
                .output()
                .unwrap();
            assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
        };
        git(&["init", "-q"]);
        assert!(rig.no("/git/diff", json!({"folder": rig.app()})).await.contains("repository"));
        git(&["add", "."]);
        git(&["commit", "-qm", "start"]);
        program(
            &rig.home,
            "codex",
            r#"cat > /dev/null; echo two >> a.txt; echo new > b.txt
echo '{"type":"item.completed","item":{"type":"agent_message","text":"Done"}}'"#,
        );
        let (_, text) = rig.say("/cli/work", json!({"cli": "codex", "prompt": "add", "folder": rig.app()})).await;
        assert!(text.contains("Done"), "{text}");
        let diff = rig.ok("/git/diff", json!({"folder": rig.app()})).await["diff"].as_str().unwrap().to_owned();
        assert!(diff.contains("+two") && diff.contains("+++ b.txt\n+new"), "{diff}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn commands_and_files_stay_in_the_folder() {
        let rig = rig(Jail::Open).await;
        let app = rig.app();
        let ran = rig.ok("/run", json!({"folder": app, "command": ["cat", "a.txt"]})).await;
        assert_eq!((ran["code"].clone(), ran["stdout"].clone()), (json!(0), json!("one\n")));
        let env = rig.ok("/run", json!({"folder": app, "command": ["env"]})).await;
        assert!(!env["stdout"].as_str().unwrap().contains("CARGO_MANIFEST_DIR"), "the helper's own environment is not passed on");
        assert!(rig.no("/run", json!({"folder": rig.home, "command": ["ls"]})).await.contains("too much"));
        assert!(rig.no("/run", json!({"folder": app, "command": ["no-such-thing"]})).await.contains("isn't installed"));
        assert!(rig.no("/run", json!({"folder": app, "command": ["../../bin/x"]})).await.contains("isn't installed"));
        assert_eq!(rig.ok("/fs/read", json!({"folder": app, "path": "a.txt"})).await["text"], "    1  one\n");
        assert!(rig.no("/fs/read", json!({"folder": app, "path": "../../.vincennes/helper.json"})).await.contains("inside"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_a_sandbox_no_command_runs() {
        let rig = rig(Jail::None).await;
        assert!(rig.no("/run", json!({"folder": rig.app(), "command": ["ls"]})).await.contains("only on a Mac"));
        assert_eq!(rig.ok("/status", json!({})).await["contained"], false);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_app_is_remembered_and_forgotten() {
        let rig = rig(Jail::Open).await;
        let file = rig.home.join(".vincennes/app.json");
        rig.ok("/app", json!({"app": {"url": "http://127.0.0.1:18364", "token": "t"}})).await;
        assert!(file.exists());
        rig.ok("/app", json!({"app": {"url": "http://evil.example", "token": "t"}})).await;
        assert!(!file.exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn hanging_up_stops_the_program() {
        let rig = rig(Jail::Open).await;
        let (alive, app) = (rig.app().join("alive"), rig.app());
        let script = "while true; do date > alive; sleep 0.05; done";
        let request = rig
            .client
            .post(format!("{}/run", rig.url))
            .bearer_auth(&rig.token)
            .json(&json!({"folder": app, "command": ["sh", "-c", script]}));
        let _ = tokio::time::timeout(Duration::from_millis(700), request.send()).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        std::fs::remove_file(&alive).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!alive.exists(), "it is still running");
    }
}
