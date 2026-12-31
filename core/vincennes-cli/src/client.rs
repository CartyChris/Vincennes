//! Asks Vincennes from Terminal: the open app when its door is open, or a core of our own.
//!
//! Every command goes through the same MCP tools that other programs use, so both ways behave alike.

use crate::helper::{APP, FILE};
use crate::place::Place;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use vincennes_core::Core;

pub enum Way {
    /// The app is open and lets other programs in.
    App {
        client: reqwest::Client,
        url: String,
        token: String,
    },
    Own(Box<Own>),
}

pub struct Own {
    /// Only empty while it is being dropped.
    core: Option<Core>,
    events: Mutex<mpsc::Receiver<Value>>,
}

type Answer = Result<Value, String>;

impl Own {
    pub fn start(place: &Place) -> Result<Self, String> {
        place.prepare().map_err(|e| e.to_string())?;
        let (send, events) = mpsc::channel();
        let send = Mutex::new(send);
        // The key stays in memory. This program never touches the app's keychain entry.
        let config = json!({"data_dir": place.dir.join("core"), "memory_secrets": true}).to_string();
        let core = Core::new(&config, move |event| {
            if let (Ok(v), Ok(send)) = (serde_json::from_str(event), send.lock()) {
                let _ = send.send(v);
            }
        })
        .map_err(|e| e.message)?;
        let me = Self { core: Some(core), events: Mutex::new(events) };
        if let Some(key) = std::env::var("VENICE_API_KEY").ok().filter(|k| !k.trim().is_empty()) {
            me.call("key.set", json!({"key": key.trim()}))?;
            if me.call("models.list", json!({"kind": "text"}))?.as_array().is_none_or(Vec::is_empty) {
                me.wait("models.refresh", json!({}))?;
            }
        }
        let saved = place.read(FILE);
        let code = saved
            .as_ref()
            .and_then(|v| Some(vincennes_core::link::pairing_code(u16::try_from(v["port"].as_u64()?).ok()?, v["token"].as_str()?)));
        // The command-line tools are there only while the helper runs, and all else works without it.
        if code.is_none_or(|code| me.wait("helper.link", json!({"code": code})).is_err()) {
            me.wait("engines.refresh", json!({}))?;
        }
        Ok(me)
    }

    fn core(&self) -> Result<&Core, String> {
        self.core.as_ref().ok_or_else(|| "It stopped.".to_owned())
    }

    pub fn call(&self, cmd: &str, args: Value) -> Answer {
        self.send(cmd, args, "")
    }

    fn send(&self, cmd: &str, args: Value, op: &str) -> Answer {
        let mut v: Value = serde_json::from_str(&self.core()?.call(&json!({"cmd": cmd, "args": args, "op": op}).to_string()))
            .map_err(|e| e.to_string())?;
        if v["ok"] == true {
            return Ok(v["value"].take());
        }
        Err(said(&v["error"]))
    }

    /// For commands that answer later.
    pub fn wait(&self, cmd: &str, args: Value) -> Answer {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let op = format!("op-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.send(cmd, args, &op)?;
        let events = self.events.lock().map_err(|_| "It stopped.".to_owned())?;
        loop {
            let mut event = events.recv_timeout(Duration::from_secs(90)).map_err(|_| "It took too long.".to_owned())?;
            if event["op"] == op.as_str() {
                return if event["event"] == "op.done" { Ok(event["value"].take()) } else { Err(said(&event["error"])) };
            }
        }
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        // A core waits for its own runtime when it goes, and a thread of ours that runs tasks may not wait.
        let core = self.core.take();
        let _ = std::thread::spawn(move || drop(core)).join();
    }
}

fn said(error: &Value) -> String {
    let message = error["message"].as_str().unwrap_or("That didn't work.");
    match error["hint"].as_str() {
        Some(hint) => format!("{message} {hint}"),
        None => message.to_owned(),
    }
}

impl Way {
    /// The app when it answers, otherwise a core of our own.
    pub async fn open(place: &Place) -> Result<Self, String> {
        if let Some(app) = Self::app(place).await {
            return Ok(app);
        }
        let place = place.clone();
        tokio::task::spawn_blocking(move || Own::start(&place)).await.map_err(|e| e.to_string())?.map(|own| Self::Own(Box::new(own)))
    }

    pub async fn app(place: &Place) -> Option<Self> {
        let saved = place.read(APP)?;
        let (url, token) = (saved["url"].as_str()?.to_owned(), saved["token"].as_str()?.to_owned());
        if !url.starts_with("http://127.0.0.1:") {
            return None;
        }
        let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().ok()?;
        let answer = client.get(format!("{url}/v1/models")).bearer_auth(&token).timeout(Duration::from_secs(3)).send().await.ok()?;
        answer.status().is_success().then_some(Self::App { client, url, token })
    }

    /// Passes on one MCP message. `None` when there is nothing to answer.
    pub async fn mcp(self: &Arc<Self>, message: Value, stop: &CancellationToken) -> Option<Value> {
        let id = message.get("id").cloned();
        let trouble = |why: String| Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": why}}));
        match self.as_ref() {
            Self::App { client, url, token } => {
                let mut request = client.post(format!("{url}/mcp")).bearer_auth(token).json(&message);
                if let Some(version) = message["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"].as_str() {
                    request = request.header("MCP-Protocol-Version", version);
                }
                let sent = async {
                    let r = request.send().await.ok()?;
                    let status = r.status().as_u16();
                    if status == 202 {
                        Some(None)
                    } else {
                        r.json::<Value>().await.ok().map(Some)
                    }
                };
                tokio::select! {
                    _ = stop.cancelled() => None,
                    answer = sent => match answer {
                        Some(answer) => answer,
                        None if id.is_none() => None,
                        None => trouble("Vincennes was closed. Open it again, or restart this server.".into()),
                    },
                }
            }
            Self::Own(_) => {
                let (me, stop) = (self.clone(), stop.clone());
                let done = tokio::task::spawn_blocking(move || match me.as_ref() {
                    Self::Own(own) => own.core().ok()?.mcp(&message.to_string(), &stop).and_then(|t| serde_json::from_str(&t).ok()),
                    Self::App { .. } => None,
                });
                done.await.unwrap_or(None)
            }
        }
    }

    /// Uses one tool and gives its text.
    pub async fn tool(self: &Arc<Self>, name: &str, arguments: Value) -> Result<String, String> {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
        let answer = self.mcp(message, &CancellationToken::new()).await.ok_or("There was no answer.")?;
        if let Some(why) = answer["error"]["message"].as_str() {
            return Err(why.to_owned());
        }
        let text = answer["result"]["content"][0]["text"].as_str().unwrap_or("").to_owned();
        if answer["result"]["isError"] == true {
            Err(text)
        } else {
            Ok(text)
        }
    }
}

/// An MCP server on standard input and output, for programs that start one themselves.
pub async fn serve_stdio(way: Arc<Way>) -> Result<(), String> {
    let (lines, mut waiting) = tokio::sync::mpsc::unbounded_channel::<String>();
    // Standard input can't be read without blocking, so it gets a thread. It ends with the program.
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let running: Arc<Mutex<std::collections::HashMap<String, CancellationToken>>> = Arc::default();
    let all = CancellationToken::new();
    let mut set = tokio::task::JoinSet::new();
    let say = |v: &Value| {
        let mut out = std::io::stdout().lock();
        writeln!(out, "{v}").and_then(|()| out.flush()).is_ok()
    };
    while let Some(line) = waiting.recv().await {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            say(&json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "That isn't JSON."}}));
            continue;
        };
        if message["method"] == "notifications/cancelled" {
            let key = message["params"]["requestId"].to_string();
            if let Some(stop) = running.lock().ok().and_then(|r| r.get(&key).cloned()) {
                stop.cancel();
            }
            continue;
        }
        let Some(id) = message.get("id").filter(|i| !i.is_null()).map(Value::to_string) else { continue };
        let stop = all.child_token();
        if let Ok(mut r) = running.lock() {
            r.insert(id.clone(), stop.clone());
        }
        let (way, running) = (way.clone(), running.clone());
        set.spawn(async move {
            let answer = way.mcp(message, &stop).await;
            if let Ok(mut r) = running.lock() {
                r.remove(&id);
            }
            if let Some(answer) = answer.filter(|_| !stop.is_cancelled()) {
                say(&answer);
            }
        });
        // Finished answers are let go, so that a long session doesn't collect them.
        while set.try_join_next().is_some() {}
    }
    all.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(2), async { while set.join_next().await.is_some() {} }).await;
    Ok(())
}
