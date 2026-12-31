//! Talks to the person's MCP servers, those that run as programs and those at an address.
//!
//! Servers of both generations work: the newest version of the protocol has no handshake, and older
//! ones start with `initialize`. A server that runs as a program stays up between calls.

use crate::jail::Temp;
use crate::place::{McpServer, Place};
use crate::proc::{Job, Said};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, OwnedMutexGuard};

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
const MAX_MESSAGE: usize = 24 * 1024 * 1024;
const META: &str = "io.modelcontextprotocol/";

type Answer = Result<Value, String>;

struct Program {
    job: Job,
    held: Vec<u8>,
    _temp: Temp,
}

enum Way {
    Program(Box<Program>),
    Web { client: reqwest::Client, url: String, headers: BTreeMap<String, String>, session: Option<String> },
}

struct Connection {
    way: Way,
    next: u64,
    modern: bool,
    /// What the server was started with. A change starts it anew.
    from: McpServer,
}

/// Shared by all requests to the helper. Calls to one server go one after the other.
#[derive(Default)]
pub struct Servers(Mutex<HashMap<String, Arc<Mutex<Option<Connection>>>>>);

fn named(problem: &Value) -> String {
    problem["message"].as_str().unwrap_or("It answered with an error.").chars().take(600).collect()
}

impl Connection {
    async fn open(place: &Place, server: &McpServer) -> Result<Self, String> {
        let mut me = Self::start(place, server).await?;
        // The way to tell the generations apart is to ask the new question first.
        let asked = tokio::time::timeout(Duration::from_secs(4), me.ask_modern("server/discover", json!({}))).await;
        if let Ok(Ok(v)) = asked {
            if v["supportedVersions"].as_array().is_some_and(|l| l.iter().any(|v| v == MODERN)) {
                me.modern = true;
                return Ok(me);
            }
        }
        if matches!(me.way, Way::Program(_)) {
            // An older server may have given up at the question it didn't know, or still be busy with it.
            me = Self::start(place, server).await?;
        }
        let hello = json!({"protocolVersion": LEGACY, "capabilities": {}, "clientInfo": {"name": "vincennes", "version": env!("CARGO_PKG_VERSION")}});
        tokio::time::timeout(Duration::from_secs(60), me.ask("initialize", hello))
            .await
            .map_err(|_| "It didn't start in time.".to_owned())??;
        me.tell(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await?;
        Ok(me)
    }

    async fn start(place: &Place, server: &McpServer) -> Result<Self, String> {
        let way = match (&server.command, &server.url) {
            (Some(program), _) => {
                let path = place.find(program).ok_or_else(|| format!("{program} isn't installed."))?;
                let temp = Temp::new().map_err(|e| e.to_string())?;
                let mut command = Command::new(path);
                command
                    .args(&server.args)
                    .current_dir(&place.home)
                    .env("PATH", place.path_variable())
                    .env_remove("VENICE_API_KEY")
                    .envs(&server.env);
                let job = Job::start(command, Vec::new(), true).map_err(|e| format!("It couldn't be started: {e}"))?;
                Way::Program(Box::new(Program { job, held: Vec::new(), _temp: temp }))
            }
            (None, Some(url)) => {
                let client = reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .connect_timeout(Duration::from_secs(10))
                    .build()
                    .map_err(|_| "No connection can be made.".to_owned())?;
                Way::Web { client, url: url.clone(), headers: server.headers.clone(), session: None }
            }
            _ => return Err("It has neither a command nor an address.".into()),
        };
        Ok(Self { way, next: 0, modern: false, from: server.clone() })
    }

    async fn request(&mut self, method: &str, params: Value) -> Answer {
        if self.modern {
            self.ask_modern(method, params).await
        } else {
            self.ask(method, params).await
        }
    }

    async fn ask_modern(&mut self, method: &str, mut params: Value) -> Answer {
        params["_meta"] = json!({format!("{META}protocolVersion"): MODERN, format!("{META}clientCapabilities"): {},
            format!("{META}clientInfo"): {"name": "vincennes", "version": env!("CARGO_PKG_VERSION")}});
        self.ask(method, params).await
    }

    async fn ask(&mut self, method: &str, params: Value) -> Answer {
        self.next += 1;
        let id = self.next;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let answer = match &mut self.way {
            Way::Program(program) => {
                if !program.job.write(format!("{message}\n").into_bytes()) {
                    return Err("It isn't running any more.".into());
                }
                program.answer(id).await?
            }
            Way::Web { .. } => self.post(&message, Some(id)).await?.unwrap_or(Value::Null),
        };
        if answer["error"].is_object() {
            return Err(named(&answer["error"]));
        }
        Ok(answer["result"].clone())
    }

    async fn tell(&mut self, message: Value) -> Result<(), String> {
        match &self.way {
            Way::Program(program) => {
                program.job.write(format!("{message}\n").into_bytes()).then_some(()).ok_or_else(|| "It isn't running any more.".to_owned())
            }
            Way::Web { .. } => self.post(&message, None).await.map(drop),
        }
    }

    async fn post(&mut self, message: &Value, id: Option<u64>) -> Result<Option<Value>, String> {
        let Way::Web { client, url, headers, session } = &mut self.way else { return Ok(None) };
        let version = message["params"]["_meta"][format!("{META}protocolVersion")].as_str().unwrap_or(LEGACY);
        let mut request = client.post(url.as_str()).header("Accept", "application/json, text/event-stream").json(message);
        if message["method"] != "initialize" {
            request = request.header("MCP-Protocol-Version", version);
        }
        if version == MODERN {
            request = request.header("Mcp-Method", message["method"].as_str().unwrap_or(""));
            if let Some(name) = message["params"]["name"].as_str() {
                request = request.header("Mcp-Name", name);
            }
        }
        for (name, value) in headers.iter() {
            request = request.header(name, value);
        }
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session.as_str());
        }
        let mut response = request.send().await.map_err(|_| "It can't be reached.".to_owned())?;
        if let Some(new) = response.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            *session = Some(new.to_owned());
        }
        let (status, stream) = (
            response.status(),
            response.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("text/event-stream")),
        );
        let Some(id) = id else { return Ok(None) };
        let mut held: Vec<u8> = Vec::new();
        while let Some(bytes) = response.chunk().await.map_err(|_| "The connection broke off.".to_owned())? {
            held.extend_from_slice(&bytes);
            if held.len() > MAX_MESSAGE {
                return Err("Its answer is too long.".into());
            }
            // One event ends with an empty line. The answer may come before the stream ends.
            while let Some(end) = stream.then(|| event_end(&held)).flatten() {
                let event: Vec<u8> = held.drain(..end).collect();
                if let Some(v) = event_data(&event).filter(|v| v["id"] == id && v.get("method").is_none()) {
                    return Ok(Some(v));
                }
            }
        }
        let last = if stream { event_data(&held) } else { serde_json::from_slice(&held).ok() };
        match last {
            Some(v) if v["id"] == id || v["error"].is_object() => Ok(Some(v)),
            _ if status.as_u16() == 401 || status.as_u16() == 403 => {
                Err("It wants a sign-in. Add its token to the server's headers.".into())
            }
            _ => Err(format!("It answered with status {}.", status.as_u16())),
        }
    }
}

fn event_end(held: &[u8]) -> Option<usize> {
    let short = held.windows(2).position(|w| w == b"\n\n").map(|p| p + 2);
    let long = held.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
    short.into_iter().chain(long).min()
}

fn event_data(event: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(event);
    let data: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("data:")).map(|d| d.strip_prefix(' ').unwrap_or(d)).collect();
    serde_json::from_str(&data.join("\n")).ok()
}

impl Program {
    /// Reads until the answer with this number comes. Questions of the server's own are declined.
    async fn answer(&mut self, id: u64) -> Answer {
        loop {
            while let Some(end) = self.held.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.held.drain(..=end).collect();
                let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
                if v["method"].is_string() {
                    if let Some(asked) = v.get("id").filter(|i| !i.is_null()) {
                        let reply = if v["method"] == "ping" {
                            json!({"jsonrpc": "2.0", "id": asked, "result": {}})
                        } else {
                            json!({"jsonrpc": "2.0", "id": asked, "error": {"code": -32601, "message": "Not supported."}})
                        };
                        self.job.write(format!("{reply}\n").into_bytes());
                    }
                    continue;
                }
                if v["id"] == id {
                    return Ok(v);
                }
            }
            match self.job.next().await {
                Said::Out(bytes) => self.held.extend(bytes),
                Said::Err(_) => {}
                Said::Exit(_) => return Err("It stopped. Try its command once in Terminal.".into()),
            }
            if self.held.len() > MAX_MESSAGE {
                return Err("Its answer is too long.".into());
            }
        }
    }
}

/// The text of a tool's result.
fn text_of(result: &Value) -> String {
    let parts: Vec<String> = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| match p["type"].as_str() {
            Some("text") => p["text"].as_str().unwrap_or("").to_owned(),
            Some("resource") => p["resource"]["text"].as_str().map_or_else(|| "(A file that isn't text.)".to_owned(), str::to_owned),
            Some("resource_link") => format!("Link: {}", p["uri"].as_str().unwrap_or("")),
            Some(other) => format!("(One {other}, which can't be shown here.)"),
            None => String::new(),
        })
        .collect();
    let text = parts.join("\n");
    if text.trim().is_empty() && !result["structuredContent"].is_null() {
        return result["structuredContent"].to_string();
    }
    text
}

impl Servers {
    /// The open connection to a server, held until it is dropped.
    async fn reach(&self, place: &Place, name: &str) -> Result<OwnedMutexGuard<Option<Connection>>, String> {
        let config = place.mcp_servers().remove(name).ok_or_else(|| "There is no server with that name.".to_owned())?;
        let slot = self.0.lock().await.entry(name.to_owned()).or_default().clone();
        let mut slot = slot.lock_owned().await;
        if slot.as_ref().is_none_or(|c| c.from != config) {
            *slot = Some(Connection::open(place, &config).await?);
        }
        Ok(slot)
    }

    /// One question with a time limit. A server that didn't answer is started anew the next time.
    async fn one(slot: &mut Option<Connection>, method: &str, params: Value, patience: Duration) -> Answer {
        let Some(connection) = slot.as_mut() else { return Err("It couldn't be started.".into()) };
        let done =
            tokio::time::timeout(patience, connection.request(method, params)).await.unwrap_or_else(|_| Err("It took too long.".into()));
        if let Err(e) = &done {
            if ["running", "stopped", "reached", "broke off", "too long"].iter().any(|w| e.contains(w)) {
                *slot = None;
            }
        }
        done
    }

    async fn tools_of(&self, place: &Place, name: &str) -> Result<Vec<Value>, String> {
        let mut slot = self.reach(place, name).await?;
        let (mut out, mut params) = (Vec::new(), json!({}));
        for _ in 0..10 {
            let page = Self::one(&mut slot, "tools/list", params, Duration::from_secs(45)).await?;
            for t in page["tools"].as_array().into_iter().flatten() {
                out.push(json!({"server": name, "name": t["name"], "description": t["description"], "schema": t["inputSchema"]}));
            }
            match page["nextCursor"].as_str() {
                Some(next) => params = json!({"cursor": next}),
                None => break,
            }
        }
        Ok(out)
    }

    /// Every server with its tools, or with what is wrong with it.
    pub async fn list(self: &Arc<Self>, place: &Place) -> Value {
        let mut set = tokio::task::JoinSet::new();
        for (name, config) in place.mcp_servers() {
            let (me, place) = (self.clone(), place.clone());
            set.spawn(async move {
                let found = me.tools_of(&place, &name).await;
                (name, config, found)
            });
        }
        let mut all = BTreeMap::new();
        while let Some(done) = set.join_next().await {
            if let Ok((name, config, found)) = done {
                all.insert(name, (config, found));
            }
        }
        let (mut servers, mut tools) = (Vec::new(), Vec::new());
        for (name, (config, found)) in all {
            // Arguments and headers can hold keys, so only the program or the host is told.
            let about = config.command.or_else(|| Some(config.url?.split('/').nth(2)?.to_owned())).unwrap_or_default();
            match found {
                Ok(list) => {
                    servers.push(json!({"name": name, "about": about, "tools": list.len()}));
                    tools.extend(list);
                }
                Err(e) => servers.push(json!({"name": name, "about": about, "tools": 0, "error": e})),
            }
        }
        json!({"servers": servers, "tools": tools})
    }

    pub async fn call(&self, place: &Place, server: &str, tool: &str, arguments: &Value) -> Answer {
        let params = json!({"name": tool, "arguments": arguments});
        let mut slot = self.reach(place, server).await?;
        let result = Self::one(&mut slot, "tools/call", params, Duration::from_secs(300)).await?;
        drop(slot);
        if result["resultType"].as_str().is_some_and(|t| t != "complete") {
            return Ok(json!({"text": "The tool wants to ask something first, which isn't possible here.", "failed": true}));
        }
        Ok(json!({"text": text_of(&result), "failed": result["isError"] == true}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A server as a shell script: it answers by the method's name.
    fn server(dir: &std::path::Path, name: &str, body: &str) -> McpServer {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\nwhile IFS= read -r line; do\nid=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\ncase \"$line\" in\n{body}\nesac\ndone\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        McpServer { command: Some(path.to_str().unwrap().into()), ..Default::default() }
    }

    const TOOLS: &str = r#"*'"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","tools":[{"name":"echo","description":"Echoes.","inputSchema":{"type":"object"}}]}}\n' "$id";;
*'"tools/call"'*) printf 'a stray line\n{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"said it"}],"isError":false}}\n' "$id";;"#;

    #[tokio::test]
    async fn servers_of_both_generations_answer() {
        let dir = tempfile::tempdir().unwrap();
        let place = Place { home: dir.path().into(), dir: dir.path().join(".vincennes"), search: vec!["/bin".into(), "/usr/bin".into()] };
        let modern = server(
            dir.path(),
            "modern",
            &format!(
                r#"*'"server/discover"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"supportedVersions":["2026-07-28"],"capabilities":{{}}}}}}\n' "$id";;
{TOOLS}
*'"initialize"'*) exit 9;;"#
            ),
        );
        let legacy = server(
            dir.path(),
            "legacy",
            &format!(
                r#"*'"server/discover"'*) exit 1;;
*'"initialize"'*) printf '{{"jsonrpc":"2.0","id":"q","method":"roots/list"}}\n{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18"}}}}\n' "$id";;
{TOOLS}"#
            ),
        );
        let dead = McpServer { command: Some("no-such-program".into()), ..Default::default() };
        let all: BTreeMap<String, McpServer> =
            [("modern", modern), ("legacy", legacy), ("dead", dead)].into_iter().map(|(n, s)| (n.to_owned(), s)).collect();
        place.save_mcp_servers(&all).unwrap();
        let servers = Arc::new(Servers::default());
        let list = servers.list(&place).await;
        assert_eq!(list["tools"].as_array().unwrap().len(), 2, "{list}");
        assert!(list["servers"][0]["error"].as_str().unwrap().contains("isn't installed"), "{list}");
        for name in ["modern", "legacy"] {
            let said = servers.call(&place, name, "echo", &json!({"x": 1})).await.unwrap();
            assert_eq!(said, json!({"text": "said it", "failed": false}), "{name}");
        }
        assert!(servers.call(&place, "nobody", "echo", &json!({})).await.is_err());
    }

    #[test]
    fn results_become_text() {
        assert_eq!(
            text_of(&json!({"content": [{"type": "text", "text": "a"}, {"type": "image", "data": "x"}]})),
            "a\n(One image, which can't be shown here.)"
        );
        assert_eq!(text_of(&json!({"content": [], "structuredContent": {"n": 1}})), "{\"n\":1}");
    }

    #[test]
    fn events_are_cut_at_empty_lines() {
        assert_eq!(event_end(b"data: {}\r\n\r\nrest"), Some(12));
        assert_eq!(event_data(b"event: message\ndata: {\"id\":1}\n\n"), Some(json!({"id": 1})));
    }
}
