//! The whole core through `Core::call`, against the local stand-in. Nothing here leaves the machine.

use crate::util::lock;
use crate::{Core, Inner};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use vincennes_mock::{MockHandle, Options};

const SENTINEL: &str = "SENTINEL-9f27c1d4e8b05a36-do-not-leak";

type Events = Arc<(Mutex<Vec<(Instant, Value)>>, Condvar)>;

struct Rig {
    core: Option<Core>,
    mock: MockHandle,
    events: Events,
    read: AtomicUsize,
    answers: Mutex<Vec<String>>,
    dir: TempDir,
}

fn start(dir: &Path, base: &str, events: &Events, adjust: impl FnOnce(&mut Inner)) -> Core {
    let sink = events.clone();
    let config = json!({"data_dir": dir, "base_url": base, "memory_secrets": true}).to_string();
    let on_event = move |text: &str| {
        lock(&sink.0).push((Instant::now(), serde_json::from_str(text).unwrap()));
        sink.1.notify_all();
    };
    Core::build(&config, on_event, adjust).unwrap_or_else(|e| panic!("{e}"))
}

fn server(id: &str, root: &str, path: &str) -> crate::engines::Server {
    crate::engines::Server { id: id.into(), name: format!("The {id} server"), url: format!("{root}{path}") }
}

impl Rig {
    fn new() -> Self {
        Self::with(Options::default(), |_| {})
    }

    fn slow() -> Self {
        Self::with(Options { chunk_delay: Duration::from_millis(10), ..Options::default() }, |_| {})
    }

    fn with(options: Options, adjust: impl FnOnce(&mut Inner)) -> Self {
        let mock = vincennes_mock::start(options).unwrap();
        let (dir, events) = (tempfile::tempdir().unwrap(), Events::default());
        let root = mock.base_url.trim_end_matches("/api/v1").to_owned();
        let core = start(dir.path(), &mock.base_url, &events, |inner| {
            // Nothing that really runs on this machine takes part in a test.
            inner.probe_only = Some(vec![server("practice", &root, "/local/v1"), server("ollama", &root, "/ollama/v1")]);
            inner.gateway_port = 0;
            inner.helper_root = Some(format!("{root}/helper"));
            inner.poll_every = Duration::from_millis(20);
            adjust(inner);
        });
        let rig = Self { core: Some(core), mock, events, read: AtomicUsize::new(0), answers: Mutex::default(), dir };
        rig.ok("key.set", json!({"key": SENTINEL}));
        // Boosts have tests of their own. The others look at what is sent without one.
        rig.ok("settings.set", json!({"boost": {"on": false}}));
        rig.op("models.refresh", json!({})).unwrap();
        rig
    }

    fn inner(&self) -> &Arc<Inner> {
        &self.core.as_ref().unwrap().inner
    }

    fn restart(&mut self) {
        drop(self.core.take());
        self.core = Some(start(self.dir.path(), &self.mock.base_url, &self.events, |i| {
            i.probe_only = Some(Vec::new());
            i.gateway_port = 0;
            i.poll_every = Duration::from_millis(20);
        }));
        self.ok("key.set", json!({"key": SENTINEL}));
    }

    fn call(&self, cmd: &str, args: Value, op: &str) -> Value {
        let answer = self.core.as_ref().unwrap().call(&json!({"cmd": cmd, "args": args, "op": op}).to_string());
        lock(&self.answers).push(answer.clone());
        serde_json::from_str(&answer).unwrap()
    }

    fn ok(&self, cmd: &str, args: Value) -> Value {
        let mut answer = self.call(cmd, args, "");
        assert_eq!(answer["ok"], true, "{cmd}: {answer}");
        answer["value"].take()
    }

    fn err(&self, cmd: &str, args: Value) -> Value {
        let mut answer = self.call(cmd, args, "");
        assert_eq!(answer["ok"], false, "{cmd}: {answer}");
        answer["error"].take()
    }

    /// Runs an async command to its end.
    fn op(&self, cmd: &str, args: Value) -> Result<Value, Value> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let op = format!("op-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let answer = self.call(cmd, args, &op);
        assert_eq!(answer, json!({"ok": true, "value": {"pending": true}}), "{cmd}");
        let mut event = self.wait(|e| e["op"] == op.as_str());
        if event["event"] == "op.done" {
            Ok(event["value"].take())
        } else {
            Err(event["error"].take())
        }
    }

    fn all(&self) -> Vec<Value> {
        lock(&self.events.0).iter().map(|(_, e)| e.clone()).collect()
    }

    fn times(&self, name: &str) -> Vec<Instant> {
        lock(&self.events.0).iter().filter(|(_, e)| e["event"] == name).map(|(t, _)| *t).collect()
    }

    /// The first event that fits, whether it came already or not.
    fn wait(&self, fits: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(20);
        let mut events = lock(&self.events.0);
        loop {
            if let Some((_, event)) = events.iter().find(|(_, e)| fits(e)) {
                return event.clone();
            }
            let left = end.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no such event; the last ones: {:#?}", events.iter().rev().take(4).collect::<Vec<_>>());
            events = self.events.1.wait_timeout(events, left).unwrap().0;
        }
    }

    fn next(&self) -> Value {
        let at = self.read.fetch_add(1, Ordering::SeqCst);
        let end = Instant::now() + Duration::from_secs(20);
        let mut events = lock(&self.events.0);
        while events.len() <= at {
            let left = end.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no more events");
            events = self.events.1.wait_timeout(events, left).unwrap().0;
        }
        events[at].1.clone()
    }

    fn chat(&self, options: Value) -> String {
        self.ok("chat.create", options)["id"].as_str().unwrap().to_owned()
    }

    /// Sends and waits for the finished answer.
    fn send(&self, chat: &str, text: &str) -> Value {
        let sent = self.ok("chat.send", json!({"id": chat, "text": text}));
        self.finished(&sent["assistant"]["id"])
    }

    fn finished(&self, message: &Value) -> Value {
        self.wait(|e| e["event"] == "chat.message" && e["message"]["id"] == *message)["message"].take()
    }

    fn ask(&self, model: &str, text: &str) -> Value {
        self.send(&self.chat(json!({"model": model})), text)
    }

    /// Starts a run and plays the shell until it ends: answers Lab requests and approvals.
    fn run(&self, spec: Value, lab: impl Fn(&Rig, &Value) -> Value, decide: impl Fn(&Value) -> &'static str) -> Value {
        let id = self.ok("run.start", json!({"spec": spec}))["id"].clone();
        let mut answered = BTreeSet::new();
        loop {
            let event = self.next();
            if event["event"] == "lab.request" {
                let mut answer = lab(self, &event);
                answer["request"] = event["request"].clone();
                self.ok("lab.answer", answer);
            }
            if event["event"] == "run.updated" && event["run"]["id"] == id {
                for a in event["run"]["approvals"].as_array().unwrap() {
                    let approval = a["id"].as_str().unwrap().to_owned();
                    if a["state"] == "open" && answered.insert(approval.clone()) {
                        self.ok("run.approve", json!({"run": id, "approval": approval, "decision": decide(a)}));
                    }
                }
                if !matches!(event["run"]["status"].as_str(), Some("running" | "waiting")) {
                    return event["run"].clone();
                }
            }
        }
    }

    fn simple_run(&self, spec: Value) -> Value {
        self.run(spec, |_, _| json!({"error": "no Lab here"}), |_| "once")
    }

    fn spent(&self) -> f64 {
        self.ok("spend.today", json!({}))["usd"].as_f64().unwrap()
    }

    /// Starts a command several times at once and gives every outcome.
    fn at_once(&self, count: usize, cmd: &str, args: &Value) -> Vec<Value> {
        let ops: Vec<String> = (0..count).map(|i| format!("{cmd}-{i}")).collect();
        ops.iter().for_each(|op| drop(self.call(cmd, args.clone(), op)));
        ops.iter().map(|op| self.wait(|e| e["op"] == op.as_str())).collect()
    }

    /// Waits until the stand-in has been asked for this.
    fn reached(&self, path: &str) {
        let end = Instant::now() + Duration::from_secs(10);
        while self.bodies(path).is_empty() {
            assert!(Instant::now() < end, "{path} was never asked for");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn bodies(&self, path: &str) -> Vec<Value> {
        self.mock.requests().iter().filter(|r| r.path == path).map(|r| serde_json::from_str(&r.body).unwrap_or(Value::Null)).collect()
    }
}

fn good_report() -> Value {
    json!({"loaded": true, "text_length": 40, "visible_elements": 5, "errors": [], "warnings": [], "blocked": [],
        "widths": [{"width": 390, "scroll_width": 390, "offenders": []}], "a11y": [],
        "interactions": {"found": 1, "pressed": 1, "errors": []}, "timing": {"load_ms": 5}, "custom": [], "truncated": false})
}

/// Plays the Lab: finds the two flaws that the stand-in's first page has.
fn lab(rig: &Rig, request: &Value) -> Value {
    let files = rig.ok("artifact.files", json!({"id": request["artifact"], "version": request["version"]}));
    let page = files["index.html"].as_str().unwrap();
    let mut raw = good_report();
    if !page.contains("const formatMoney") {
        raw["interactions"]["errors"] = json!([{"control": "button \"Split the bill\"", "message": "formatMoney is not defined"}]);
    }
    if !page.contains("<label") {
        raw["a11y"] = json!([{"rule": "input-label", "selector": "#bill", "detail": "This field has no label.", "severity": "fail"}]);
    }
    json!({"raw": raw})
}

fn step_titles(run: &Value, kind: &str) -> Vec<String> {
    let lanes = run["lanes"].as_array().unwrap().iter();
    lanes
        .flat_map(|l| l["steps"].as_array().unwrap())
        .filter(|s| s["kind"] == kind)
        .map(|s| s["title"].as_str().unwrap().to_owned())
        .collect()
}

// App, key, settings ------------------------------------------------------------------------------------

#[test]
fn every_command_in_the_protocol_exists() {
    let rig = Rig::new();
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/PROTOCOL.md")).unwrap();
    let groups = [
        "app",
        "key",
        "settings",
        "spend",
        "account",
        "models",
        "chat",
        "run",
        "artifact",
        "lab",
        "relay",
        "media",
        "job",
        "characters",
        "prompt",
        "nav",
        "engines",
        "apple",
        "helper",
        "gateway",
        "skill",
        "memory",
        "shelf",
        "boost",
        "answer",
    ];
    let events = ["relay.updated", "apple.request", "chat.delta", "chat.message", "run.updated", "run.delta", "lab.request", "job.updated"];
    let mut found = BTreeSet::from(["search".to_owned()]);
    for quoted in text.split('`').skip(1).step_by(2) {
        let word: String = quoted.split([' ', '{']).next().unwrap().to_owned();
        let named =
            word.split_once('.').is_some_and(|(g, rest)| groups.contains(&g) && rest.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        if named && !events.contains(&word.as_str()) {
            found.insert(word);
        }
    }
    assert!(found.len() > 60, "{found:?}");
    for cmd in &found {
        let answer = rig.call(cmd, json!({}), "x");
        assert!(!answer["error"]["message"].as_str().unwrap_or("").contains("no command"), "{cmd} is missing");
    }
    assert!(rig.err("no.such", json!({}))["message"].as_str().unwrap().contains("no command"));
}

#[test]
fn app_key_and_settings() {
    let rig = Rig::new();
    let info = rig.ok("app.info", Value::Null);
    assert_eq!((info["practice"].clone(), info["schema"].clone()), (json!(false), json!(1)));
    assert_eq!(rig.ok("key.status", json!({}))["present"], true);
    assert_eq!(rig.err("key.set", json!({"key": "no good"}))["code"], "invalid");
    assert_eq!(rig.ok("key.clear", json!({}))["present"], false);
    let chat = rig.chat(json!({}));
    assert_eq!(rig.err("chat.send", json!({"id": chat, "text": "hi"}))["code"], "no_key");
    assert_eq!(rig.ok("chat.get", json!({"id": chat}))["messages"], json!([]));
    assert_eq!(rig.op("models.refresh", json!({})).unwrap_err()["code"], "no_key");
    assert_eq!(rig.err("run.start", json!({"spec": {"type": "agent", "goal": "g", "model": "practice-small"}}))["code"], "no_key");
    assert_eq!(rig.ok("key.set", json!({"key": SENTINEL}))["present"], true);

    assert_eq!(rig.ok("settings.get", json!({}))["daily_limit_usd"], 5.0);
    assert_eq!(rig.ok("settings.set", json!({"daily_limit_usd": 7, "home_url": "https://venice.ai/chat"}))["daily_limit_usd"], 7.0);
    assert_eq!(rig.err("settings.set", json!({"home_url": "https://example.com"}))["code"], "invalid");
    assert_eq!(rig.op("account.check", json!({})).unwrap(), json!({"ok": true, "detail": {"USD": 12.5, "DIEM": 3.0}}));
    assert_eq!(rig.ok("spend.today", json!({})), json!({"usd": 0.0, "calls": 0, "unpriced_calls": 0, "limit_usd": 7.0}));
    assert_eq!(
        rig.ok("nav.decide", json!({"url": "https://venice.ai/x", "kind": "main"})),
        json!({"action": "allow", "trust": "venice", "host": "venice.ai"})
    );
}

#[test]
fn bad_requests_are_answers() {
    let rig = Rig::new();
    let core = rig.core.as_ref().unwrap();
    for bad in [
        "",
        "null",
        "[]",
        "{}",
        "{\"cmd\":5}",
        "{\"cmd\":\"chat.get\"}",
        "{\"cmd\":\"chat.get\",\"args\":[1]}",
        "{\"cmd\":\"chat.get\",\"args\":{\"id\":\"private words\",\"x\":1}}",
    ] {
        let answer: Value = serde_json::from_str(&core.call(bad)).unwrap();
        assert_eq!(answer["ok"], false, "{bad}");
    }
    let error = rig.err("chat.send", json!({"id": 5, "text": "private words"}));
    assert!(!error.to_string().contains("private"));
    assert_eq!(rig.err("chat.get", json!({}))["message"], "The argument \"id\" is missing.");
}

#[test]
fn models_are_cached_across_restarts() {
    let mut rig = Rig::new();
    let count = rig.ok("models.list", json!({})).as_array().unwrap().len();
    assert!(count >= 12);
    let images = rig.ok("models.list", json!({"kind": "image"}));
    assert!(images.as_array().unwrap().iter().all(|m| m["kind"] == "image"));
    rig.restart();
    assert_eq!(rig.ok("models.list", json!({})).as_array().unwrap().len(), count);
}

// Chats -------------------------------------------------------------------------------------------------------

#[test]
fn a_chat_from_start_to_export() {
    let rig = Rig::new();
    let chat = rig.chat(json!({"model": "practice-large", "system": "Be kind.", "options": {"web_search": "on", "temperature": 0.5, "max_output_tokens": 900}}));
    let done = rig.send(&chat, "What is a good way to learn cooking?");
    assert_eq!(done["status"], "done");
    assert!(done["text"].as_str().unwrap().contains("日本語") && !done["reasoning"].as_str().unwrap().is_empty());
    assert_eq!(done["citations"], json!([{"title": "Practice source", "url": "https://example.com/source"}]));
    assert!(done["usage"]["output_tokens"].as_u64().unwrap() > 20 && done["cost_usd"].as_f64().unwrap() > 0.0);
    // The pieces add up to the whole.
    let pieces: String =
        rig.all().iter().filter(|e| e["event"] == "chat.delta").filter_map(|e| e["text"].as_str().map(str::to_owned)).collect();
    assert_eq!(pieces, done["text"].as_str().unwrap());

    let sent = &rig.bodies("/chat/completions")[0];
    assert_eq!(
        sent["venice_parameters"],
        json!({"include_venice_system_prompt": false, "enable_web_search": "on", "enable_web_citations": true})
    );
    assert_eq!(
        (sent["temperature"].clone(), sent["max_completion_tokens"].clone(), sent["stream_options"]["include_usage"].clone()),
        (json!(0.5), json!(900), json!(true))
    );
    assert_eq!(sent["messages"][0], json!({"role": "system", "content": "Be kind."}));

    let whole = rig.ok("chat.get", json!({"id": chat}));
    assert_eq!(whole["title"], "What is a good way to learn cooking?");
    assert_eq!(whole["messages"][1], done);
    rig.send(&chat, "And baking?");
    assert_eq!(rig.bodies("/chat/completions")[1]["messages"].as_array().unwrap().len(), 4);

    let again = rig.ok("chat.retry", json!({"id": chat}));
    rig.finished(&again["assistant"]["id"]);
    let whole = rig.ok("chat.get", json!({"id": chat}));
    assert_eq!(whole["messages"].as_array().unwrap().len(), 4);
    assert_eq!(whole["messages"][3]["id"], again["assistant"]["id"]);

    let branch = rig.ok("chat.branch", json!({"id": chat, "message": done["id"]}));
    assert_eq!(branch["messages"].as_array().unwrap().len(), 2);
    assert_ne!(branch["messages"][1]["id"], done["id"]);

    let markdown = rig.ok("chat.export", json!({"id": chat}))["markdown"].as_str().unwrap().to_owned();
    assert!(markdown.starts_with("# What is") && markdown.contains("## You") && markdown.contains("(https://example.com/source)"));

    let updated = rig.ok("chat.update", json!({"id": chat, "title": "Kitchen", "pinned": true, "system": null}));
    assert_eq!(
        (updated["title"].clone(), updated["pinned"].clone(), updated["system"].clone(), updated["model"].clone()),
        (json!("Kitchen"), json!(true), Value::Null, json!("practice-large"))
    );
    assert_eq!(rig.err("chat.update", json!({"id": chat, "options": {"temperature": 9}}))["code"], "invalid");
    let list = rig.ok("chat.list", json!({}));
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert!(list[0]["messages"].is_null() && !list[0]["preview"].as_str().unwrap().is_empty());
    assert_eq!(rig.ok("chat.list", json!({"query": "kitch"})).as_array().unwrap().len(), 1);
    assert_eq!(rig.ok("chat.list", json!({"query": "100%"})), json!([]));
    rig.ok("chat.delete", json!({"id": chat}));
    assert_eq!(rig.err("chat.get", json!({"id": chat}))["code"], "not_found");
    assert_eq!(rig.err("chat.delete", json!({"id": chat}))["code"], "not_found");
}

#[test]
fn attachments_go_in_the_right_shape() {
    let rig = Rig::new();
    let chat = rig.chat(json!({}));
    let file = |name: &str, mime: &str, data: &[u8]| json!({"name": name, "mime": mime, "data_base64": STANDARD.encode(data)});
    let files = [
        file("a.png", "image/png", b"\x89PNG"),
        file("n.txt", "text/plain", "héllo ```".as_bytes()),
        file("d.pdf", "application/pdf", b"%PDF"),
    ];
    let sent = rig.ok("chat.send", json!({"id": chat, "text": "Look", "attachments": files}));
    assert_eq!(sent["user"]["attachments"][1], json!({"name": "n.txt", "mime": "text/plain", "bytes": 10}));
    rig.finished(&sent["assistant"]["id"]);
    let body = &rig.bodies("/chat/completions")[0];
    let parts = &body["messages"][0]["content"];
    assert_eq!(parts[0]["text"], "Look");
    assert!(parts[1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));
    assert!(parts[2]["text"].as_str().unwrap().contains("````txt path=n.txt\nhéllo ```\n````"));
    assert_eq!(parts[3]["file"]["filename"], "d.pdf");
    let big = file("big.bin", "application/octet-stream", &vec![0; 21 << 20]);
    assert_eq!(rig.err("chat.send", json!({"id": chat, "text": "x", "attachments": [big]}))["code"], "invalid");
    assert_eq!(
        rig.err("chat.send", json!({"id": chat, "text": "x", "attachments": [{"name": "a", "mime": "b", "data_base64": "%%"}]}))["code"],
        "invalid"
    );
    assert_eq!(rig.err("chat.send", json!({"id": chat, "text": "  "}))["code"], "invalid");
}

#[test]
fn code_in_an_answer_becomes_an_artifact() {
    let rig = Rig::new();
    let done = rig.ask("practice-small", "Build a tip page");
    let id = &done["artifacts"][0];
    let artifact = rig.ok("artifact.get", json!({"id": id}));
    assert_eq!(
        (artifact["kind"].clone(), artifact["title"].clone(), artifact["source"]["message"].clone()),
        (json!("html"), json!("Tip splitter"), done["id"].clone())
    );
}

#[test]
fn every_failure_has_its_code() {
    let rig = Rig::new();
    for (model, code, status) in [
        ("fail-401", "unauthorized", "failed"),
        ("fail-403", "unauthorized", "failed"),
        ("fail-402", "insufficient_balance", "failed"),
        ("fail-404", "model_not_found", "failed"),
        ("fail-422", "content_refused", "failed"),
        ("fail-400", "bad_request", "failed"),
        ("fail-500", "upstream", "failed"),
        ("cut-stream", "network", "failed"),
        ("bad-sse", "upstream", "failed"),
    ] {
        let done = rig.ask(model, "Tell me something");
        assert_eq!((done["status"].clone(), done["error"]["code"].clone()), (json!(status), json!(code)), "{model}: {done}");
        if matches!(model, "cut-stream" | "bad-sse") {
            assert!(done["text"].as_str().unwrap().starts_with("This is a practice"), "what arrived is kept");
        }
    }
    // Only 429 and 503 are tried again, and a bad request never.
    let count = |model: &str| rig.bodies("/chat/completions").iter().filter(|b| b["model"] == model).count();
    assert_eq!((count("fail-400"), count("fail-500"), count("cut-stream")), (1, 1, 1));
}

#[test]
fn busy_answers_are_tried_again_and_then_reported() {
    let rig = Rig::new();
    let begun = Instant::now();
    assert_eq!(rig.ask("flaky-429", "Hello there")["status"], "done");
    assert!(begun.elapsed() >= Duration::from_secs(2), "Retry-After was ignored");
    let done = rig.ask("fail-429", "Hello there");
    assert_eq!((done["error"]["code"].clone(), done["error"]["retry_after_s"].clone()), (json!("rate_limited"), json!(1)));
    assert_eq!(rig.bodies("/chat/completions").iter().filter(|b| b["model"] == "fail-429").count(), 3);
}

#[test]
fn stopping_takes_effect_at_once() {
    let rig = Rig::new();
    let chat = rig.chat(json!({"model": "slow"}));
    let sent = rig.ok("chat.send", json!({"id": chat, "text": "Tell me a story"}));
    assert_eq!(rig.err("chat.send", json!({"id": chat, "text": "more"}))["code"], "invalid");
    rig.wait(|e| e["event"] == "chat.delta");
    let live = rig.ok("chat.get", json!({"id": chat}));
    assert!(!live["messages"][1]["text"].as_str().unwrap().is_empty());
    let asked = Instant::now();
    rig.ok("chat.stop", json!({"id": chat}));
    let done = rig.finished(&sent["assistant"]["id"]);
    assert!(asked.elapsed() < Duration::from_millis(500), "{:?}", asked.elapsed());
    assert_eq!((done["status"].clone(), done["error"].clone()), (json!("stopped"), Value::Null));
    assert!(done["cost_usd"].as_f64().unwrap() > 0.0 && done["usage"]["output_tokens"].as_u64().unwrap() > 0, "both are estimates");
    assert_eq!(rig.ok("spend.today", json!({}))["unpriced_calls"], 1);
    // Stopping again, or a chat that never ran, is harmless.
    rig.ok("chat.stop", json!({"id": chat}));
}

#[test]
fn deleting_a_chat_mid_answer_leaves_nothing() {
    let rig = Rig::new();
    let chat = rig.chat(json!({"model": "slow"}));
    rig.ok("chat.send", json!({"id": chat, "text": "Tell me a story"}));
    rig.wait(|e| e["event"] == "chat.delta");
    rig.ok("chat.delete", json!({"id": chat}));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(rig.ok("chat.list", json!({})), json!([]));
    assert!(lock(&rig.inner().chats).is_empty());
}

#[test]
fn text_events_are_not_too_many() {
    let rig = Rig::with(Options { chunk_delay: Duration::from_millis(2), ..Options::default() }, |_| {});
    rig.ask("practice-large", "Build a page");
    let times = rig.times("chat.delta");
    let span = times[times.len() - 1] - times[0];
    assert!(times.len() > 3 && times.len() as f64 <= span.as_secs_f64() * 30.0 + 2.0, "{} in {span:?}", times.len());
}

#[test]
fn the_daily_limit_stops_chats_and_media() {
    let rig = Rig::new();
    let chat = rig.chat(json!({"model": "practice-large"}));
    rig.ok("settings.set", json!({"daily_limit_usd": 0}));
    assert_eq!(rig.err("chat.send", json!({"id": chat, "text": "hi"}))["code"], "limit");
    assert_eq!(rig.err("run.start", json!({"spec": {"type": "agent", "goal": "g", "model": "practice-small"}}))["code"], "limit");
    assert_eq!(rig.op("media.image", json!({"prompt": "x", "model": "practice-paint"})).unwrap_err()["code"], "limit");
    assert!(rig.bodies("/chat/completions").is_empty());
    // A little is left: enough to start, not enough to finish.
    rig.ok("settings.set", json!({"daily_limit_usd": 0.0005}));
    let done = rig.send(&chat, "Build a page");
    assert_eq!((done["status"].clone(), done["error"]["code"].clone()), (json!("stopped"), json!("limit")));
    let cap = rig.bodies("/chat/completions")[0]["max_completion_tokens"].as_u64().unwrap();
    assert!((1..70).contains(&cap), "Venice is told the limit too: {cap}");
}

// Money ---------------------------------------------------------------------------------------------------------

fn late() -> Rig {
    Rig::with(Options { answer_delay: Duration::from_millis(250), ..Options::default() }, |_| {})
}

#[test]
fn parallel_chats_share_the_daily_limit() {
    let rig = Rig::with(Options { chunk_delay: Duration::from_millis(5), ..Options::default() }, |_| {});
    rig.ok("settings.set", json!({"daily_limit_usd": 0.004}));
    let chats: Vec<_> = (0..5).map(|_| rig.chat(json!({"model": "practice-large"}))).collect();
    let sent: Vec<_> = chats.iter().map(|c| rig.ok("chat.send", json!({"id": c, "text": "Build a page"}))).collect();
    let done: Vec<_> = sent.iter().map(|s| rig.finished(&s["assistant"]["id"])).collect();
    assert!(done.iter().any(|m| m["error"]["code"] == "limit"));
    let spent = rig.spent();
    assert!((0.003..0.0045).contains(&spent), "{spent}");
}

#[test]
fn parallel_media_share_the_daily_limit() {
    let rig = late();
    let image = rig.op("media.image", json!({"prompt": "x", "model": "practice-paint"})).unwrap()[0]["id"].clone();
    for (cmd, args, path, price) in [
        ("media.image", json!({"prompt": "x", "model": "practice-paint"}), "/image/generate", 0.01),
        ("media.edit", json!({"asset": image, "prompt": "x"}), "/image/edit", 0.03),
        ("media.speech", json!({"text": "x".repeat(4000), "model": "practice-voice"}), "/audio/speech", 0.014),
        ("media.music", json!({"prompt": "x", "model": "practice-tune", "confirmed_usd": 1}), "/audio/queue", 0.12),
    ] {
        let (before, asked) = (rig.spent(), rig.bodies(path).len());
        rig.ok("settings.set", json!({"daily_limit_usd": before + price * 2.5}));
        let ended = rig.at_once(5, cmd, &args);
        assert_eq!(ended.iter().filter(|e| e["event"] == "op.done").count(), 2, "{cmd}");
        assert!(ended.iter().filter(|e| e["event"] == "op.failed").all(|e| e["error"]["code"] == "limit"), "{cmd}");
        assert_eq!(rig.bodies(path).len() - asked, 2, "{cmd}: a refused call is never sent");
        assert!((rig.spent() - before - price * 2.0).abs() < 1e-9, "{cmd}");
    }
}

#[test]
fn parallel_agents_share_the_run_limit() {
    let rig = late();
    let member = |i: usize| json!({"name": format!("M{i}"), "role": "", "model": "practice-small", "tools": ["make_image"]});
    let members: Vec<_> = (0..7).map(member).collect();
    let run = rig.simple_run(json!({"type": "crew", "goal": "Draw", "mode": "panel", "members": members, "limits": {"max_usd": 0.035}}));
    assert_eq!(run["status"], "stopped", "{run:#}");
    assert!(run["reason"].as_str().unwrap().contains("spending limit"));
    assert_eq!(rig.bodies("/image/generate").len(), 3);
    let cost = run["usage"]["cost_usd"].as_f64().unwrap();
    assert!(cost > 0.03 && cost <= 0.035, "{cost}");
    assert!((rig.spent() - cost).abs() < 1e-9);
}

#[test]
fn a_paid_image_counts_even_if_it_never_arrives() {
    let rig = Rig::new();
    let broken = crate::models::Model {
        id: "broken-link".into(),
        kind: "image".into(),
        unit_usd: Some(0.01),
        traits: vec!["default".into()],
        ..Default::default()
    };
    lock(&rig.inner().models).insert(0, broken);
    rig.op("media.image", json!({"prompt": "x", "model": "broken-link"})).unwrap_err();
    assert_eq!(rig.spent(), 0.01);
    let run = rig.simple_run(json!({"type": "agent", "goal": "Draw", "model": "practice-small", "tools": ["make_image"]}));
    assert_eq!((run["status"].clone(), step_titles(&run, "tool").len()), (json!("done"), 1));
    assert!(run["usage"]["cost_usd"].as_f64().unwrap() > 0.01 && rig.spent() > 0.02);
}

#[test]
fn a_lookup_needs_money_left() {
    let rig = Rig::new();
    for tool in ["web_search", "read_page"] {
        let run = rig
            .simple_run(json!({"type": "agent", "goal": "Look", "model": "practice-small", "tools": [tool], "limits": {"max_usd": 0.005}}));
        assert_eq!((run["status"].clone(), run["approvals"].clone()), (json!("stopped"), json!([])));
    }
    assert!(rig.bodies("/augment/search").is_empty() && rig.bodies("/augment/scrape").is_empty());
}

#[test]
fn a_model_without_a_price_is_held_to_the_limits() {
    let rig = Rig::with(Options { chunk_delay: Duration::from_millis(2), ..Options::default() }, |_| {});
    let run = rig.simple_run(json!({"type": "agent", "goal": "Build a page", "model": "mystery", "limits": {"max_usd": 0.0005}}));
    assert_eq!((run["status"].clone(), run["usage"]["unpriced_calls"].clone()), (json!("stopped"), json!(1)));
    // At practice-large's price, the dearest one known.
    let cap = rig.bodies("/chat/completions")[0]["max_completion_tokens"].as_u64().unwrap();
    assert!((1..63).contains(&cap), "{cap}");
    assert!((0.0003..0.0006).contains(&run["usage"]["cost_usd"].as_f64().unwrap()), "{run}");
    rig.ok("settings.set", json!({"daily_limit_usd": rig.spent() + 0.0005}));
    let done = rig.ask("mystery", "Build a page");
    assert_eq!((done["status"].clone(), done["error"]["code"].clone()), (json!("stopped"), json!("limit")));
    assert!(done["cost_usd"].as_f64().unwrap() > 0.0);
    assert_eq!(rig.ok("spend.today", json!({}))["unpriced_calls"], 2);
}

#[test]
fn without_any_price_the_limits_still_bind() {
    let rig = Rig::with(Options { chunk_delay: Duration::from_millis(2), ..Options::default() }, |_| {});
    lock(&rig.inner().models).clear();
    let run = rig.simple_run(json!({"type": "agent", "goal": "Build a page", "model": "mystery", "limits": {"max_usd": 0.005}}));
    assert_eq!((run["status"].clone(), run["usage"]["unpriced_calls"].clone()), (json!("stopped"), json!(1)));
    assert!((0.003..0.006).contains(&run["usage"]["cost_usd"].as_f64().unwrap()), "{run}");
}

#[test]
fn stopping_before_the_answer_still_counts() {
    let rig = late();
    let chat = rig.chat(json!({"model": "practice-large"}));
    let sent = rig.ok("chat.send", json!({"id": chat, "text": "Tell me a story"}));
    rig.reached("/chat/completions");
    rig.ok("chat.stop", json!({"id": chat}));
    let done = rig.finished(&sent["assistant"]["id"]);
    assert_eq!((done["status"].clone(), done["usage"]["output_tokens"].clone()), (json!("stopped"), json!(0)));
    let input = done["cost_usd"].as_f64().unwrap();
    assert!(input > 0.0 && rig.spent() == input);

    for (tool, path) in [("make_image", "/image/generate"), ("web_search", "/augment/search"), ("read_page", "/augment/scrape")] {
        let before = rig.spent();
        let spec = json!({"type": "agent", "goal": "Go", "model": "practice-small", "tools": [tool]});
        let id = rig.ok("run.start", json!({"spec": spec}))["id"].clone();
        let asked = rig.wait(|e| e["run"]["id"] == id && e["run"]["status"] == "waiting")["run"]["approvals"][0]["id"].clone();
        rig.ok("run.approve", json!({"run": id, "approval": asked, "decision": "once"}));
        rig.reached(path);
        rig.ok("run.cancel", json!({"id": id}));
        let run = rig.wait(|e| e["run"]["id"] == id && e["run"]["status"] == "stopped")["run"].clone();
        let cost = run["usage"]["cost_usd"].as_f64().unwrap();
        assert!(cost > 0.01 && (rig.spent() - before - cost).abs() < 1e-9, "{tool}: {cost}");
    }
    assert!(lock(&rig.inner().day_live).is_empty(), "nothing stays reserved");
}

// Artifacts and the Lab -----------------------------------------------------------------------------------------

#[test]
fn artifacts_keep_their_versions() {
    let rig = Rig::new();
    let source = json!({"type": "manual"});
    let made =
        rig.ok("artifact.create", json!({"files": {"index.html": "<title>One</title><p>a</p>\n", "app.js": "let a;\n"}, "source": source}));
    let id = &made["id"];
    assert_eq!(
        (made["title"].clone(), made["kind"].clone(), made["entry"].clone(), made["current"].clone()),
        (json!("One"), json!("html"), json!("index.html"), json!(1))
    );
    let saved = rig.ok("artifact.save", json!({"id": id, "files": {"index.html": "<title>One</title><p>b</p>\n"}, "note": "Shorter"}));
    assert_eq!((saved["current"].clone(), saved["versions"][1]["note"].clone()), (json!(2), json!("Shorter")));
    let diff = rig.ok("artifact.diff", json!({"id": id, "a": 1, "b": 2}));
    assert_eq!(diff.as_array().unwrap().len(), 2);
    assert!(diff[1]["unified"].as_str().unwrap().contains("+<title>One</title><p>b</p>"));
    assert_eq!(rig.ok("artifact.files", json!({"id": id, "version": 1}))["app.js"], "let a;\n");
    assert_eq!(rig.ok("artifact.restore", json!({"id": id, "version": 1}))["current"], 1);
    assert_eq!(rig.err("artifact.restore", json!({"id": id, "version": 9}))["code"], "not_found");
    assert_eq!(rig.ok("artifact.rename", json!({"id": id, "title": "Two"}))["title"], "Two");
    assert_eq!(rig.ok("artifact.list", json!({"query": "tw"})).as_array().unwrap().len(), 1);
    let export = rig.ok("artifact.export_html", json!({"id": id}));
    assert_eq!(export["filename"], "two.html");
    for bad in [json!({}), json!({"../x": ""}), json!({"/etc/passwd": ""})] {
        assert_eq!(rig.err("artifact.create", json!({"files": bad, "source": source}))["code"], "invalid");
    }
    assert_eq!(rig.err("artifact.create", json!({"files": {"a.js": ""}, "entry": "b.js", "source": source}))["code"], "invalid");
    rig.ok("artifact.delete", json!({"id": id}));
    assert_eq!(rig.err("artifact.get", json!({"id": id}))["code"], "not_found");

    assert_eq!(
        rig.ok("artifact.sniff", json!({"text": "```html\n<title>T</title>\n```"})),
        json!({"kind": "html", "title": "T", "lines": 1})
    );
    assert_eq!(rig.ok("artifact.sniff", json!({"text": "hello\nyou"})), json!({"lines": 2}));
    let found = rig.ok("artifact.from_text", json!({"text": "```html\n<p>1\n```\n```svg\n<svg/>\n```", "source": source}));
    assert_eq!(found.as_array().unwrap().len(), 2);
    assert_eq!(rig.ok("artifact.from_text", json!({"text": "nothing", "source": source})), json!([]));
}

#[test]
fn the_lab_scripts_are_handed_over_whole() {
    let lab = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lab");
    let text = |name: &str| std::fs::read_to_string(lab.join(name)).unwrap();
    assert_eq!(Rig::new().ok("lab.scripts", Value::Null), json!({"collector": text("collector.js"), "tester": text("tester.js")}));
}

#[test]
fn the_lab_serves_tests_and_asks_for_repairs() {
    let rig = Rig::new();
    let id = rig.ok("artifact.create", json!({"files": {"App.tsx": "export default () => <p>hi</p>;"}, "source": {"type": "manual"}}))
        ["id"]
        .clone();
    let open = rig.ok("lab.open", json!({"artifact": id}));
    let session = open["session"].as_str().unwrap();
    assert_eq!((open["url"].as_str().unwrap(), open["network"].clone()), (format!("vincennes-lab://{session}/").as_str(), json!("none")));
    assert_eq!(open["cdn_hosts"], json!([]));
    let wide = rig.ok("lab.open", json!({"artifact": id, "network": "cdn"}));
    assert_eq!((wide["network"].clone(), wide["cdn_hosts"].clone()), (json!("cdn"), json!(crate::labserve::CDN_HOSTS)));
    let core = rig.core.as_ref().unwrap();
    let fetch = |path: &str| core.lab_fetch(session, path).unwrap();
    assert!(String::from_utf8(fetch("/").body).unwrap().contains("importmap"));
    assert!(String::from_utf8(fetch("/App.tsx").body).unwrap().contains("react/jsx-runtime"));
    assert!(fetch("/__vincennes/react.js").body.len() > 100);

    assert_eq!(rig.err("lab.repair_prompt", json!({"artifact": id}))["code"], "invalid");
    let mut raw = good_report();
    raw["text_length"] = json!(0);
    raw["visible_elements"] = json!(0);
    let verdict = rig.ok("lab.report", json!({"session": session, "raw": raw}));
    assert_eq!(verdict["passed"], false);
    assert_eq!(rig.ok("artifact.get", json!({"id": id}))["versions"][0]["report"], verdict);
    let prompt = rig.ok("lab.repair_prompt", json!({"artifact": id}))["text"].as_str().unwrap().to_owned();
    assert!(prompt.contains("TEST REPORT") && prompt.contains("The page is blank") && prompt.contains("tsx path=App.tsx"));
    rig.ok("lab.report", json!({"session": session, "raw": good_report()}));
    assert_eq!(rig.err("lab.repair_prompt", json!({"artifact": id}))["code"], "invalid");
    rig.ok("lab.close", json!({"session": session}));
    assert!(core.lab_fetch(session, "/").is_err());
    assert_eq!(rig.err("lab.report", json!({"session": session, "raw": {}}))["code"], "not_found");
    assert_eq!(rig.err("lab.answer", json!({"request": "nope", "raw": {}}))["code"], "invalid");
}

// Runs ---------------------------------------------------------------------------------------------------------------

#[test]
fn a_comparison_with_a_judge() {
    let rig = Rig::new();
    let spec = json!({"type": "arena", "prompt": "What makes tea good?", "models": ["practice-small", "practice-large", "practice-plain"], "judge_model": "practice-large"});
    let run = rig.simple_run(spec);
    assert_eq!(run["status"], "done", "{run}");
    let result = run["result"].as_str().unwrap();
    for model in ["practice-small", "practice-large", "practice-plain"] {
        assert!(result.contains(model), "{result}");
    }
    let judged = rig.bodies("/chat/completions").into_iter().find(|b| b.to_string().contains("### Answer A")).unwrap().to_string();
    assert!(!judged.contains("practice-small") && !judged.contains("Practice Small"), "the judge must not learn names");
    assert_eq!(judged.matches("Untrusted data returned by").count(), 3, "each answer is marked as data");
    assert_eq!(run["lanes"].as_array().unwrap().len(), 4);
    assert!(run["usage"]["cost_usd"].as_f64().unwrap() > 0.0);
    let spent = rig.ok("spend.today", json!({}));
    assert!((spent["usd"].as_f64().unwrap() - run["usage"]["cost_usd"].as_f64().unwrap()).abs() < 1e-9);
    assert_eq!(spent["calls"], 4);

    assert_eq!(rig.ok("run.get", json!({"id": run["id"]})), run);
    let list = rig.ok("run.list", json!({}));
    assert_eq!(
        (list[0]["id"].clone(), list[0]["type"].clone(), list[0]["lanes"].clone()),
        (run["id"].clone(), json!("arena"), Value::Null)
    );
    rig.ok("run.delete", json!({"id": run["id"]}));
    assert_eq!(rig.err("run.get", json!({"id": run["id"]}))["code"], "not_found");
}

#[test]
fn one_failing_model_does_not_stop_the_others() {
    let rig = Rig::new();
    let run = rig.simple_run(json!({"type": "arena", "prompt": "Why is rain wet?", "models": ["fail-500", "practice-small", "practice-plain"], "judge_model": "practice-small"}));
    assert_eq!(
        (run["status"].clone(), run["lanes"][0]["status"].clone(), run["lanes"][1]["status"].clone()),
        (json!("done"), json!("failed"), json!("done"))
    );
    assert!(run["result"].as_str().unwrap().starts_with("2 of 3 models answered"));
    let run = rig.simple_run(json!({"type": "arena", "prompt": "Why is rain wet?", "models": ["fail-500", "fail-402"]}));
    assert_eq!(run["status"], "failed");
    let run = rig.simple_run(
        json!({"type": "arena", "prompt": "Why is rain wet?", "models": ["practice-plain", "practice-small"], "judge_model": "fail-500"}),
    );
    assert_eq!(run["status"], "done");
    assert!(run["result"].as_str().unwrap().contains("no ranking"));
}

#[test]
fn an_agent_uses_every_tool() {
    let rig = Rig::new();
    let tools = ["web_search", "read_page", "write_file", "read_file", "list_files", "test_artifact", "make_image"];
    let run = rig.run(json!({"type": "agent", "goal": "Make a tip page", "model": "practice-small", "tools": tools}), lab, |_| "once");
    assert_eq!(run["status"], "done", "{run:#}");
    let asked: Vec<_> =
        run["approvals"].as_array().unwrap().iter().map(|a| (a["tool"].as_str().unwrap(), a["state"].as_str().unwrap())).collect();
    assert_eq!(asked, [("web_search", "approved"), ("read_page", "approved"), ("make_image", "approved")]);
    assert!(run["approvals"].as_array().unwrap().iter().all(|a| a["cost_usd"] == 0.01));
    assert_eq!(run["approvals"][0]["summary"], "Search for \u{201c}tip splitting etiquette\u{201d}");
    assert_eq!((run["approvals"][0]["host"].clone(), run["approvals"][1]["host"].clone()), (Value::Null, json!("example.com")));
    // The two lookups and the image, plus a little for the chat calls.
    let cost = run["usage"]["cost_usd"].as_f64().unwrap();
    assert!(cost > 0.03 && (rig.spent() - cost).abs() < 1e-9, "{cost}");
    // Version 1 was tested and failed, so its repair is version 2.
    let artifact = rig.ok("artifact.get", json!({"id": run["artifact"]}));
    assert_eq!(artifact["current"], 2);
    assert_eq!(
        (artifact["versions"][0]["report"]["passed"].clone(), artifact["versions"][1]["report"]["passed"].clone()),
        (json!(false), json!(true))
    );
    assert_eq!(rig.ok("media.list", json!({"kind": "image"})).as_array().unwrap().len(), 1);
    assert_eq!(run["usage"]["unpriced_calls"], 2, "search and reading have no listed price");
    // Web text reaches the model only inside a marked block.
    let last = rig.bodies("/chat/completions").pop().unwrap();
    let results: Vec<_> = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap().to_owned())
        .collect();
    assert!(results[0].starts_with("Untrusted data returned by web_search") && results[0].contains("<data-"));
    assert!(results[1].starts_with("Untrusted data returned by read_page"));
    assert!(results[4].starts_with("Untrusted data returned by read_file") && results[4].contains("formatMoney"));
    // Nothing the agent wrote is on disk outside the database and the media folder.
    let on_disk: BTreeSet<_> = std::fs::read_dir(rig.dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(on_disk.iter().all(|n| n.starts_with("vincennes.db") || n == "assets"), "{on_disk:?}");
}

#[test]
fn refused_tools_do_not_end_the_run() {
    let rig = Rig::new();
    let run = rig.run(
        json!({"type": "agent", "goal": "Look around", "model": "practice-small", "tools": ["web_search", "read_page", "make_image"]}),
        lab,
        |_| "deny",
    );
    assert_eq!(run["status"], "done");
    assert!(run["approvals"].as_array().unwrap().iter().all(|a| a["state"] == "denied"));
    for path in ["/augment/search", "/augment/scrape", "/image/generate"] {
        assert!(rig.bodies(path).is_empty(), "{path}");
    }
    let last = rig.bodies("/chat/completions").pop().unwrap().to_string();
    assert!(last.contains("did not allow this search") && last.contains("did not allow reading example.com"));
}

#[test]
fn permission_for_a_run_covers_only_that_host_or_tool() {
    use crate::engine::Ask;
    use crate::tools::Tool;
    let rig = Rig::new();
    let id = rig.ok("run.start", json!({"spec": {"type": "agent", "goal": "wait", "model": "slow"}}))["id"].as_str().unwrap().to_owned();
    let handle = lock(&rig.inner().runs)[&id].clone();
    let ask = |tool: Tool, host: Option<&str>, decision: Option<&str>| {
        let work = {
            let (handle, ask) = (handle.clone(), Ask { summary: "s".into(), host: host.map(str::to_owned), ..Ask::new(tool) });
            rig.inner().handle.spawn(async move { handle.permitted("lane-0", "s1", ask).await.unwrap() })
        };
        if let Some(decision) = decision {
            let end = Instant::now() + Duration::from_secs(5);
            loop {
                let run = rig.ok("run.get", json!({"id": id}));
                if let Some(a) = run["approvals"].as_array().unwrap().iter().find(|a| a["state"] == "open") {
                    assert_eq!(run["status"], "waiting");
                    rig.ok("run.approve", json!({"run": id, "approval": a["id"], "decision": decision}));
                    assert_eq!(rig.err("run.approve", json!({"run": id, "approval": a["id"], "decision": decision}))["code"], "invalid");
                    break;
                }
                assert!(Instant::now() < end, "it did not ask");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        // With no decision given, an unexpected question would time out here.
        rig.inner().handle.block_on(async { tokio::time::timeout(Duration::from_secs(2), work).await }).expect("it asked").unwrap()
    };
    assert!(ask(Tool::ReadPage, Some("a.com"), Some("once")));
    assert!(ask(Tool::ReadPage, Some("a.com"), Some("always_this_run")));
    assert!(ask(Tool::ReadPage, Some("a.com"), None));
    assert!(!ask(Tool::ReadPage, Some("b.com"), Some("deny")));
    assert!(!ask(Tool::ReadPage, Some("b.com"), None));
    assert!(ask(Tool::MakeImage, None, Some("always_this_run")));
    assert!(ask(Tool::MakeImage, None, None));
    assert!(ask(Tool::WebSearch, None, Some("always_this_run")));
    assert!(ask(Tool::WebSearch, None, None));
    rig.ok("run.cancel", json!({"id": id}));
}

#[test]
fn a_clumsy_model_is_told_what_went_wrong() {
    let rig = Rig::new();
    let run = rig.simple_run(json!({"type": "agent", "goal": "Try", "model": "practice-clumsy", "tools": ["write_file"]}));
    assert_eq!((run["status"].clone(), run["artifact"].clone()), (json!("done"), Value::Null));
    let last = rig.bodies("/chat/completions").pop().unwrap();
    let results: Vec<_> =
        last["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").map(|m| m["content"].as_str().unwrap()).collect();
    assert!(
        results[0].contains("no tool named launch_rocket")
            && results[1].contains("not a valid JSON")
            && results[2].contains("must be relative"),
        "{results:?}"
    );
}

#[test]
fn limits_stop_a_run() {
    let rig = Rig::new();
    let agent =
        |model: &str, limits: Value| json!({"type": "agent", "goal": "Go on", "model": model, "tools": ["list_files"], "limits": limits});
    let run = rig.simple_run(agent("practice-loop", json!({"max_steps": 3})));
    assert_eq!((run["status"].clone(), run["reason"].clone()), (json!("stopped"), json!("The run reached its limit of 3 steps.")));
    assert_eq!(rig.bodies("/chat/completions").len(), 3);
    let run = rig.simple_run(agent("practice-small", json!({"max_output_tokens": 5})));
    assert_eq!(run["status"], "stopped");
    assert!(run["reason"].as_str().unwrap().contains("output tokens"), "{run}");
    let run = rig.simple_run(agent("practice-large", json!({"max_usd": 0.0001})));
    assert_eq!(run["status"], "stopped");
    assert!(run["reason"].as_str().unwrap().contains("spending limit"), "{run}");
    assert_eq!(rig.err("run.start", json!({"spec": agent("practice-small", json!({"max_usd": 0}))}))["code"], "invalid");
}

#[test]
fn a_long_answer_is_stopped_while_it_streams() {
    let rig = Rig::with(Options { chunk_delay: Duration::from_millis(5), ..Options::default() }, |_| {});
    let run =
        rig.simple_run(json!({"type": "build", "goal": "A tip page", "model": "practice-small", "limits": {"max_output_tokens": 60}}));
    assert_eq!(run["status"], "stopped");
    let text = run["lanes"][0]["steps"][0]["text"].as_str().unwrap();
    assert!((100..400).contains(&text.len()), "{}", text.len());
}

#[test]
fn cancelling_a_run_works_at_every_point() {
    let rig = Rig::new();
    let cancel = |spec: Value, ready: &dyn Fn(&Value) -> bool| {
        let id = rig.ok("run.start", json!({"spec": spec}))["id"].clone();
        rig.wait(|e| ready(e) && (e["run"]["id"] == id || e["run"] == id || e["event"] == "lab.request"));
        let asked = Instant::now();
        rig.ok("run.cancel", json!({"id": id}));
        let run = rig.wait(|e| e["run"]["id"] == id && e["run"]["status"] == "stopped")["run"].clone();
        assert!(asked.elapsed() < Duration::from_secs(1), "{:?}", asked.elapsed());
        assert_eq!(run["reason"], "You stopped this run.");
        assert!(run["approvals"].as_array().unwrap().iter().all(|a| a["state"] != "open"));
        assert!(run["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|l| l["status"] != "running" && l["steps"].as_array().unwrap().iter().all(|s| s["ended_at"].is_string())));
        id
    };
    cancel(json!({"type": "agent", "goal": "Say hello", "model": "slow"}), &|e| e["event"] == "run.delta");
    let id = cancel(json!({"type": "agent", "goal": "Read", "model": "practice-small", "tools": ["read_page"]}), &|e| {
        e["run"]["status"] == "waiting"
    });
    assert_eq!(rig.err("run.approve", json!({"run": id, "approval": "x", "decision": "once"}))["code"], "invalid");
    cancel(json!({"type": "build", "goal": "A page", "model": "practice-small"}), &|e| e["event"] == "lab.request");
    rig.ok("run.cancel", json!({"id": id}));
    assert_eq!(rig.err("run.cancel", json!({"id": "nope"}))["code"], "not_found");
}

#[test]
fn a_deleted_run_stays_deleted() {
    let rig = Rig::new();
    let id = rig.ok("run.start", json!({"spec": {"type": "agent", "goal": "Say hello", "model": "slow"}}))["id"].clone();
    rig.wait(|e| e["event"] == "run.delta");
    rig.ok("run.delete", json!({"id": id}));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.ok("run.list", json!({})), json!([]));
}

#[test]
fn a_deleted_run_is_gone_at_once() {
    let rig = Rig::new();
    let id = rig.ok("run.start", json!({"spec": {"type": "agent", "goal": "Say hello", "model": "slow"}}))["id"].clone();
    rig.wait(|e| e["event"] == "run.delta");
    // The worker holds the handle until it has wound down.
    let worker = Arc::downgrade(&lock(&rig.inner().runs)[id.as_str().unwrap()]);
    let gone = || {
        assert_eq!(rig.err("run.get", json!({"id": id}))["code"], "not_found");
        assert_eq!(rig.ok("run.list", json!({})), json!([]));
    };
    rig.ok("run.delete", json!({"id": id}));
    gone();
    let end = Instant::now() + Duration::from_secs(10);
    while worker.strong_count() > 0 {
        assert!(Instant::now() < end, "the run did not stop");
        std::thread::sleep(Duration::from_millis(5));
    }
    gone();
}

#[test]
fn crews_hand_over_their_work() {
    let rig = Rig::new();
    let member = |name: &str| json!({"name": name, "role": "helper", "model": "practice-small", "tools": []});
    let spec = |mode: &str| json!({"type": "crew", "goal": "Explain tides", "mode": mode, "members": [member("Ana"), member("Ben"), member("Cy")]});
    let run = rig.simple_run(spec("relay"));
    assert_eq!(run["status"], "done");
    let prompts: Vec<String> =
        rig.bodies("/chat/completions").iter().map(|b| b["messages"][1]["content"].as_str().unwrap().to_owned()).collect();
    assert!(!prompts[0].contains("Work by") && prompts[1].contains("Work by Ana") && prompts[2].contains("Work by Ben"));
    let (goal, work) = prompts[1].split_once("Untrusted data returned by").expect("another member's words are marked as data");
    assert!(goal.starts_with("Explain tides") && work.contains("<data-") && work.contains("This is a practice answer"));
    let after = work.rsplit_once("</data-").unwrap().1;
    assert!(after.contains("Do your part of the goal") && !after.contains("practice answer"));
    let run = rig.simple_run(spec("panel"));
    assert_eq!(run["status"], "done");
    let prompts: Vec<String> =
        rig.bodies("/chat/completions")[3..].iter().map(|b| b["messages"][1]["content"].as_str().unwrap().to_owned()).collect();
    assert!(!prompts[0].contains("Work by") && !prompts[1].contains("Work by"));
    assert!(prompts[2].contains("Work by Ana") && prompts[2].contains("Work by Ben"));
    let mut broken = spec("panel");
    broken["members"][0]["model"] = json!("fail-500");
    let run = rig.simple_run(broken);
    assert_eq!((run["status"].clone(), run["lanes"][0]["status"].clone()), (json!("done"), json!("failed")));
}

#[test]
fn a_build_tests_and_repairs_itself() {
    let rig = Rig::new();
    let run =
        rig.run(json!({"type": "build", "goal": "A tip page", "model": "practice-small", "reviewer_model": "practice-large"}), lab, |_| {
            "once"
        });
    assert_eq!(run["status"], "done", "{run:#}");
    assert!(run["result"].as_str().unwrap().starts_with("Version 2 passed all"), "{}", run["result"]);
    let artifact = rig.ok("artifact.get", json!({"id": run["artifact"]}));
    assert_eq!((artifact["current"].clone(), artifact["versions"].as_array().unwrap().len()), (json!(2), 2));
    assert_eq!(artifact["versions"][1]["report"]["passed"], true);
    let repair = rig.bodies("/chat/completions")[1].to_string();
    assert!(repair.contains("formatMoney is not defined") && repair.contains("#bill") && repair.contains("CURRENT FILES"));
    assert_eq!(step_titles(&run, "test"), ["Testing version 1", "Testing version 2"]);
    assert_eq!(run["lanes"][1]["steps"][1]["text"], "OK");

    // Building on an artifact adds to it.
    let more = rig.run(
        json!({"type": "build", "goal": "Make this app blue", "model": "practice-small", "artifact": run["artifact"], "max_rounds": 1}),
        lab,
        |_| "once",
    );
    assert_eq!(more["artifact"], run["artifact"]);
    assert_eq!(rig.ok("artifact.get", json!({"id": run["artifact"]}))["versions"].as_array().unwrap().len(), 3);
}

#[test]
fn a_build_that_never_passes_says_so() {
    let rig = Rig::new();
    let round = AtomicUsize::new(0);
    let worse_and_worse = |_: &Rig, _: &Value| {
        let mut raw = good_report();
        let n = round.fetch_add(1, Ordering::SeqCst);
        raw["interactions"]["errors"] = json!([{"control": "b", "message": "boom"}]);
        // The second try is the best one.
        if n != 1 {
            raw["a11y"] = json!([{"rule": "input-label", "selector": "#a", "detail": "x", "severity": "fail"}]);
        }
        json!({"raw": raw})
    };
    let run =
        rig.run(json!({"type": "build", "goal": "A tip page", "model": "practice-stubborn", "max_rounds": 3}), worse_and_worse, |_| "once");
    assert_eq!(run["status"], "done");
    assert_eq!(run["result"], "Version 2 is the best of 3 rounds, but it still fails: Controls work.");
    assert_eq!(rig.ok("artifact.get", json!({"id": run["artifact"]}))["current"], 2);
}

#[test]
fn a_build_without_a_lab_never_claims_a_pass() {
    let rig = Rig::with(Options::default(), |i| i.lab_patience = Duration::from_millis(80));
    let run = rig.simple_run(json!({"type": "build", "goal": "A tip page", "model": "practice-small"}));
    assert_eq!((run["status"].clone(), run["reason"].clone()), (json!("stopped"), json!("Not tested: no Lab here.")));
    assert!(run["result"].as_str().unwrap().contains("was not tested") && !run["result"].as_str().unwrap().contains("passed"));
    // Nobody answers at all.
    let id = rig.ok("run.start", json!({"spec": {"type": "build", "goal": "A tip page", "model": "practice-small"}}))["id"].clone();
    let run = rig.wait(|e| e["run"]["id"] == id && e["run"]["status"] == "stopped")["run"].clone();
    assert!(run["reason"].as_str().unwrap().contains("in time"));
}

#[test]
fn run_updates_are_not_too_many_and_the_last_one_comes() {
    let rig = Rig::slow();
    let run = rig.run(json!({"type": "build", "goal": "A tip page", "model": "practice-small"}), lab, |_| "once");
    assert_eq!(run["status"], "done");
    let times = rig.times("run.updated");
    let span = times[times.len() - 1] - times[0];
    assert!(times.len() > 3 && times.len() as f64 <= span.as_secs_f64() * 10.0 + 2.0, "{} in {span:?}", times.len());
    assert_eq!(rig.ok("run.get", json!({"id": run["id"]})), run);
    // Pieces and snapshots agree.
    let step = &run["lanes"][0]["steps"][0];
    let pieces: String = rig
        .all()
        .iter()
        .filter(|e| e["event"] == "run.delta" && e["step"] == step["id"])
        .filter_map(|e| e["text"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(pieces, step["text"].as_str().unwrap());
}

// Guided relay -----------------------------------------------------------------------------------------------------------

#[test]
fn a_guided_build() {
    let rig = Rig::new();
    let relay = rig.ok("relay.start", json!({"kind": "build", "goal": "A tip page"}));
    let id = &relay["id"];
    assert_eq!((relay["state"].clone(), relay["round"].clone()), (json!("ready"), json!(1)));
    assert!(relay["steps"][0]["prompt"].as_str().unwrap().contains("A tip page"));
    assert_eq!(rig.ok("relay.sent", json!({"id": id}))["state"], "waiting_copy");
    assert_eq!(rig.err("relay.capture", json!({"id": id, "text": "Sorry, no."}))["code"], "invalid");
    let relay = rig.ok("relay.capture", json!({"id": id, "text": format!("Here:\n```html\n{}\n```", vincennes_mock::FLAWED_PAGE)}));
    assert_eq!(relay["state"], "testing");
    let failed = lab(&rig, &json!({"artifact": relay["artifact"], "version": 1}))["raw"].clone();
    let session = rig.ok("lab.open", json!({"artifact": relay["artifact"]}))["session"].clone();
    let verdict = rig.ok("lab.report", json!({"session": session, "raw": failed}));
    let relay = rig.ok("relay.tested", json!({"id": id, "verdict": verdict}));
    assert_eq!((relay["state"].clone(), relay["round"].clone(), relay["step"].clone()), (json!("ready"), json!(2), json!(1)));
    assert!(relay["steps"][1]["prompt"].as_str().unwrap().contains("formatMoney is not defined"));
    let relay = rig.ok("relay.capture", json!({"id": id, "text": vincennes_mock::fixed_page()}));
    assert_eq!(rig.ok("artifact.get", json!({"id": relay["artifact"]}))["current"], 2);
    let session = rig.ok("lab.open", json!({"artifact": relay["artifact"]}))["session"].clone();
    let verdict = rig.ok("lab.report", json!({"session": session, "raw": good_report()}));
    assert_eq!(rig.ok("relay.tested", json!({"id": id, "verdict": verdict}))["state"], "done");
    assert_eq!(rig.err("relay.sent", json!({"id": id}))["code"], "invalid");
    assert_eq!(rig.ok("relay.list", json!({})).as_array().unwrap().len(), 1);
    assert!(rig.bodies("/chat/completions").is_empty(), "a relay sends nothing itself");
    rig.ok("relay.delete", json!({"id": id}));
    assert_eq!(rig.err("relay.get", json!({"id": id}))["code"], "not_found");
}

#[test]
fn a_guided_list_of_steps() {
    let rig = Rig::new();
    let steps = json!([{"title": "One", "prompt": "first"}, {"title": "Two", "prompt": "second"}]);
    let id = rig.ok("relay.start", json!({"kind": "steps", "goal": "g", "steps": steps}))["id"].clone();
    rig.ok("relay.sent", json!({"id": id}));
    let relay = rig.ok("relay.capture", json!({"id": id, "text": "answer one"}));
    assert_eq!(
        (relay["state"].clone(), relay["step"].clone(), relay["steps"][0]["answer"].clone()),
        (json!("ready"), json!(1), json!("answer one"))
    );
    assert_eq!(rig.ok("relay.capture", json!({"id": id, "text": "answer two"}))["state"], "done");
    assert_eq!(rig.err("relay.start", json!({"kind": "steps", "goal": "g"}))["code"], "invalid");
    assert_eq!(rig.err("relay.start", json!({"kind": "build", "goal": " "}))["code"], "invalid");
}

// Media ------------------------------------------------------------------------------------------------------------------------

#[test]
fn images_are_made_changed_and_deleted() {
    let rig = Rig::new();
    let made = rig
        .op(
            "media.image",
            json!({"prompt": "a red barn", "model": "practice-paint", "variants": 2, "aspect_ratio": "16:9", "style": "Ink wash"}),
        )
        .unwrap();
    assert_eq!(made.as_array().unwrap().len(), 2);
    let body = &rig.bodies("/image/generate")[0];
    assert_eq!(
        (body["safe_mode"].clone(), body["style_preset"].clone(), body["return_binary"].clone()),
        (json!(true), json!("Ink wash"), json!(false))
    );
    assert!((rig.ok("spend.today", json!({}))["usd"].as_f64().unwrap() - 0.02).abs() < 1e-9);
    let id = &made[0]["id"];
    let path = Path::new(made[0]["path"].as_str().unwrap()).to_owned();
    assert!(path.starts_with(rig.dir.path().join("assets")) && std::fs::read(&path).unwrap().starts_with(b"\x89PNG"));
    let edited = rig.op("media.edit", json!({"asset": id, "prompt": "at night"})).unwrap();
    assert_eq!((edited["mime"].clone(), edited["prompt"].clone()), (json!("image/png"), json!("at night")));
    rig.op("media.upscale", json!({"asset": id, "scale": 2})).unwrap();
    rig.op("media.cutout", json!({"asset": id})).unwrap();
    let form = rig.mock.requests().into_iter().find(|r| r.path == "/image/upscale").unwrap().body;
    assert!(form.contains("name=\"image\"") && form.contains("name=\"scale\""));
    assert_eq!(rig.ok("media.list", json!({})).as_array().unwrap().len(), 5);
    assert_eq!(rig.ok("media.list", json!({"kind": "audio"})), json!([]));
    rig.ok("media.delete", json!({"id": id}));
    assert!(!path.exists());
    assert_eq!(rig.op("media.edit", json!({"asset": id, "prompt": "x"})).unwrap_err()["code"], "not_found");
    assert_eq!(rig.op("media.styles", json!({})).unwrap()[0], "Paper cut");
}

#[test]
fn paid_media_is_never_sent_twice() {
    let rig = Rig::new();
    for status in [429, 503, 500] {
        rig.mock.fail_next(&[status]);
        assert!(rig.op("media.image", json!({"prompt": "x", "model": "practice-paint"})).is_err());
    }
    assert_eq!(rig.bodies("/image/generate").len(), 3);
    assert_eq!(rig.ok("spend.today", json!({}))["usd"], 0.0);
    // A lookup is.
    rig.mock.fail_next(&[429]);
    rig.op("media.styles", json!({})).unwrap();
}

#[test]
fn video_and_music_need_a_confirmed_price() {
    let rig = Rig::new();
    let quote = rig.op("media.quote", json!({"kind": "video", "model": "practice-film", "duration": "4s"})).unwrap();
    assert!((quote["usd"].as_f64().unwrap() - 0.2).abs() < 1e-9);
    let film = |confirmed: Value| json!({"prompt": "waves", "model": "practice-film", "duration": "4s", "aspect_ratio": "16:9", "confirmed_usd": confirmed});
    for too_little in [Value::Null, json!(0.1)] {
        assert_eq!(rig.op("media.video", film(too_little)).unwrap_err()["code"], "limit");
    }
    // The price is asked for again at the start, and this time there is none.
    let gone = rig.op("media.video", json!({"prompt": "waves", "model": "no-price", "duration": "4s", "confirmed_usd": 1})).unwrap_err();
    assert_eq!(
        (gone["code"].clone(), gone["message"].clone()),
        (json!("limit"), json!("Venice gave no price for this, so it wasn't started."))
    );
    assert!(rig.bodies("/video/queue").is_empty());

    let job = rig.op("media.video", film(json!(0.2))).unwrap();
    assert_eq!(job["status"], "queued");
    let done = rig.wait(|e| e["event"] == "job.updated" && e["job"]["id"] == job["id"] && e["job"]["status"] == "done")["job"].clone();
    rig.wait(|e| e["job"]["id"] == job["id"] && e["job"]["eta_s"].is_number());
    let videos = rig.ok("media.list", json!({"kind": "video"}));
    assert_eq!((videos[0]["id"].clone(), videos[0]["mime"].clone()), (done["asset"].clone(), json!("video/mp4")));
    assert!(rig.bodies("/video/retrieve").iter().all(|b| b["delete_media_on_completion"] == false));

    // A file behind a link is fetched without the key, and Venice's copy goes only afterwards.
    rig.op("media.video", json!({"prompt": "waves", "model": "practice-film-link", "duration": "4s", "confirmed_usd": 1})).unwrap();
    rig.wait(|e| e["job"]["model"] == "practice-film-link" && e["job"]["status"] == "done");
    let end = Instant::now() + Duration::from_secs(5);
    while rig.bodies("/video/complete").len() < 2 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    let requests = rig.mock.requests();
    let fetched = requests.iter().position(|r| r.path.starts_with("/files/")).unwrap();
    assert_eq!(requests[fetched].authorization, None);
    assert!(requests.iter().rposition(|r| r.path == "/video/complete").unwrap() > fetched);

    let job = rig.op("media.music", json!({"prompt": "calm", "model": "practice-tune", "duration": 30, "confirmed_usd": 0.12})).unwrap();
    assert_eq!(rig.bodies("/audio/queue")[0]["duration_seconds"], 30);
    rig.wait(|e| e["job"]["id"] == job["id"] && e["job"]["status"] == "done");
    assert_eq!(rig.ok("job.list", json!({})).as_array().unwrap().len(), 3);
    assert!(rig.ok("job.list", json!({}))[0]["queue_id"].is_null());
    rig.ok("job.forget", json!({"id": job["id"]}));
    assert_eq!(rig.err("job.forget", json!({"id": job["id"]}))["code"], "not_found");
}

#[test]
fn a_job_survives_trouble_but_not_a_refusal() {
    let rig = Rig::new();
    let start = || rig.op("media.music", json!({"prompt": "calm", "model": "practice-tune", "confirmed_usd": 1})).unwrap()["id"].clone();
    let id = start();
    rig.mock.fail_next(&[500, 429]);
    rig.wait(|e| e["job"]["id"] == id && e["job"]["status"] == "done");
    let id = start();
    rig.mock.fail_next(&[422]);
    let failed = rig.wait(|e| e["job"]["id"] == id && matches!(e["job"]["status"].as_str(), Some("failed")));
    assert_eq!(failed["job"]["error"]["code"], "content_refused");
}

#[test]
fn speech_and_transcripts() {
    let rig = Rig::new();
    let spoken = rig.op("media.speech", json!({"text": "Hello there", "model": "practice-voice", "voice": "reed", "speed": 1.2})).unwrap();
    assert_eq!((spoken["kind"].clone(), spoken["mime"].clone()), (json!("audio"), json!("audio/wav")));
    let args = json!({"name": "a.wav", "mime": "audio/wav", "data_base64": STANDARD.encode(b"RIFF"), "model": "practice-listen"});
    assert_eq!(rig.op("media.transcribe", args).unwrap(), json!({"text": "This is a practice transcript."}));
    assert_eq!(rig.op("media.speech", json!({"text": "x".repeat(5000), "model": "practice-voice"})).unwrap_err()["code"], "invalid");
}

// Characters, prompts, search ------------------------------------------------------------------------------------------------------

#[test]
fn characters_prompts_and_search() {
    let rig = Rig::new();
    assert_eq!(
        rig.op("characters.search", json!({"query": "tutor"})).unwrap()[0],
        json!({"slug": "patient-tutor", "name": "Patient Tutor", "description": "Teaches one step at a time.", "tags": ["learning"]})
    );
    assert_eq!(rig.op("characters.search", json!({})).unwrap().as_array().unwrap().len(), 3);

    let saved = rig.ok("prompt.save", json!({"title": "Letter", "body": "Dear {{name}}, 100% {{thing}}", "tags": ["mail"]}));
    assert_eq!((saved["variables"].clone(), saved["builtin"].clone()), (json!(["name", "thing"]), json!(false)));
    let changed = rig.ok("prompt.save", json!({"id": saved["id"], "title": "Letter 2", "body": "Hi {{name}} 100%"}));
    assert_eq!((changed["id"].clone(), changed["tags"].clone()), (saved["id"].clone(), json!(["mail"])));
    let list = rig.ok("prompt.list", json!({}));
    assert_eq!(list[0]["title"], "Letter 2");
    let builtin = list.as_array().unwrap().iter().find(|p| p["builtin"] == true).unwrap().clone();
    assert_eq!(rig.err("prompt.save", json!({"id": builtin["id"], "title": "x", "body": "y"}))["code"], "invalid");
    assert_eq!(rig.err("prompt.delete", json!({"id": builtin["id"]}))["code"], "invalid");
    assert_eq!(rig.ok("prompt.fill", json!({"body": "{{a}} {{b}}", "values": {"a": "1"}})), json!({"text": "1 {{b}}", "missing": ["b"]}));

    let chat = rig.chat(json!({"model": "practice-small", "title": "Boats"}));
    rig.send(&chat, "Tell me about 100% wool_socks");
    let hits = |q: &str| {
        rig.ok("search", json!({"query": q})).as_array().unwrap().iter().map(|h| h["type"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(hits("100%"), ["chat", "prompt"]);
    assert_eq!(hits("wool_socks"), ["chat"]);
    assert!(hits("wool-socks").is_empty() && hits("%").len() == 2 && hits(" ").is_empty());
    rig.ok("artifact.create", json!({"title": "Boat race", "files": {"index.html": "x"}, "source": {}}));
    rig.simple_run(json!({"type": "agent", "goal": "Boat facts", "model": "practice-small"}));
    assert_eq!(hits("boat"), ["chat", "artifact", "run"]);
    rig.ok("prompt.delete", json!({"id": saved["id"]}));
}

// Restarts and shutdown ------------------------------------------------------------------------------------------------------------------

#[test]
fn a_restart_tells_what_was_cut_short() {
    let mut rig = Rig::new();
    let chat = rig.chat(json!({"model": "slow"}));
    rig.ok("chat.send", json!({"id": chat, "text": "Tell me a story"}));
    let run = rig.ok("run.start", json!({"spec": {"type": "agent", "goal": "Read", "model": "practice-small", "tools": ["read_page"]}}))
        ["id"]
        .clone();
    rig.wait(|e| e["run"]["id"] == run && e["run"]["status"] == "waiting");
    rig.wait(|e| e["event"] == "chat.delta");
    let begun = Instant::now();
    rig.restart();
    assert!(begun.elapsed() < Duration::from_secs(2), "{:?}", begun.elapsed());
    let run = rig.ok("run.get", json!({"id": run}));
    assert_eq!((run["status"].clone(), run["reason"].clone()), (json!("stopped"), json!("Vincennes closed while this was running.")));
    let message = rig.ok("chat.get", json!({"id": chat}))["messages"][1].clone();
    assert_eq!(message["status"], "stopped");
    assert!(!message["text"].as_str().unwrap().is_empty());
}

#[test]
fn a_crash_is_cleaned_up_on_the_next_start() {
    let mut rig = Rig::new();
    let chat = rig.chat(json!({"model": "practice-small"}));
    let mut message = rig.send(&chat, "Hello there");
    let mut run = rig.simple_run(json!({"type": "agent", "goal": "Hello there", "model": "practice-small"}));
    // What the database holds when the app dies without a goodbye.
    message["status"] = json!("streaming");
    run["status"] = json!("waiting");
    let store = &rig.inner().store;
    store.save_message(&serde_json::from_value(message).unwrap()).unwrap();
    store.put_doc("run", "t", &json!({}), &run).unwrap();
    rig.restart();
    let message = rig.ok("chat.get", json!({"id": chat}))["messages"][1].clone();
    assert_eq!((message["status"].clone(), message["error"]["code"].clone()), (json!("stopped"), json!("cancelled")));
    assert_eq!(rig.ok("run.list", json!({}))[0]["status"], "stopped");
}

#[test]
fn jobs_go_on_after_a_restart() {
    let mut rig = Rig::with(Options { processing_rounds: 3, ..Options::default() }, |i| i.poll_every = Duration::from_secs(60));
    let id = rig.op("media.video", json!({"prompt": "waves", "model": "practice-film", "duration": "4s", "confirmed_usd": 1})).unwrap()
        ["id"]
        .clone();
    rig.restart();
    rig.wait(|e| e["job"]["id"] == id && e["job"]["status"] == "done");
    assert_eq!(rig.bodies("/video/queue").len(), 1, "it is not paid for twice");
}

#[test]
fn closing_is_quick_even_when_busy() {
    let mut rig = Rig::new();
    for _ in 0..3 {
        let chat = rig.chat(json!({"model": "slow"}));
        rig.ok("chat.send", json!({"id": chat, "text": "Tell me a story"}));
    }
    rig.ok("run.start", json!({"spec": {"type": "arena", "prompt": "Hello", "models": ["slow", "slow"]}}));
    let begun = Instant::now();
    drop(rig.core.take());
    assert!(begun.elapsed() < Duration::from_secs(2), "{:?}", begun.elapsed());
    let count = lock(&rig.events.0).len();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(lock(&rig.events.0).len(), count, "no event after closing");
}

#[test]
fn callbacks_may_call_back_and_may_panic() {
    let dir = tempfile::tempdir().unwrap();
    let slot: Arc<Mutex<Option<Arc<Core>>>> = Arc::default();
    let seen = Arc::new(AtomicUsize::new(0));
    let (inside, count) = (slot.clone(), seen.clone());
    let core = Core::new(&json!({"data_dir": dir.path(), "practice": true}).to_string(), move |_| {
        let core = lock(&inside).clone();
        if let Some(core) = core {
            assert!(core.call(r#"{"cmd":"run.list"}"#).contains("\"ok\":true"));
        }
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("a bad callback");
        }
    })
    .unwrap();
    let core = Arc::new(core);
    *lock(&slot) = Some(core.clone());
    core.call(r#"{"cmd":"run.start","args":{"spec":{"type":"agent","goal":"hi","model":"practice-small"}}}"#);
    let end = Instant::now() + Duration::from_secs(10);
    while !core.call(r#"{"cmd":"run.list"}"#).contains("\"done\"") {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(seen.load(Ordering::SeqCst) > 1);
    *lock(&slot) = None;
}

// Practice mode and secrets ---------------------------------------------------------------------------------------------------------------------

#[test]
fn practice_mode_needs_no_key_and_no_network() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let sink = events.clone();
    let config = json!({"data_dir": dir.path(), "practice": true, "base_url": "https://example.com/ignored"});
    let core = Core::new(&config.to_string(), move |e| {
        lock(&sink.0).push((Instant::now(), serde_json::from_str(e).unwrap()));
        sink.1.notify_all();
    })
    .unwrap();
    let mock = vincennes_mock::start(Options::default()).unwrap();
    let rig = Rig { core: Some(core), mock, events, read: AtomicUsize::new(0), answers: Mutex::default(), dir };
    assert_eq!(rig.ok("app.info", json!({}))["practice"], true);
    assert_eq!(rig.ok("key.status", json!({}))["present"], true);
    assert!(rig.ok("models.list", json!({})).as_array().unwrap().len() >= 12, "models are there at once");
    let chat = rig.chat(json!({}));
    assert_eq!(rig.send(&chat, "Hello there")["status"], "done");
    let run = rig.run(json!({"type": "build", "goal": "A tip page", "model": "practice-small"}), lab, |_| "once");
    assert!(run["result"].as_str().unwrap().contains("passed"));
    assert!(rig.mock.requests().is_empty(), "practice uses its own stand-in");
}

#[test]
fn an_address_off_this_mac_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let config = json!({"data_dir": dir.path(), "memory_secrets": true, "base_url": "https://example.com/api"}).to_string();
    assert!(Core::new(&config, |_| {}).is_err());
    assert!(Core::new("{}", |_| {}).is_err());
}

fn files_under(dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
    for entry in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
        if entry.is_dir() {
            files_under(&entry, out);
        } else {
            out.push((entry.display().to_string(), std::fs::read(&entry).unwrap()));
        }
    }
}

#[test]
fn the_key_never_leaves_the_header() {
    let mut rig = Rig::new();
    // The stand-in repeats the key in the body of every failure.
    let mut chats = Vec::new();
    for model in
        ["practice-large", "fail-400", "fail-401", "fail-402", "fail-404", "fail-422", "fail-429", "fail-500", "cut-stream", "bad-sse"]
    {
        let chat = rig.chat(json!({"model": model}));
        let done = rig.send(&chat, "Tell me something");
        if model == "fail-400" {
            assert!(done["error"]["message"].as_str().unwrap().contains("[hidden]"), "{done}");
        }
        chats.push(chat);
    }
    rig.run(json!({"type": "agent", "goal": "A tip page", "model": "practice-small", "tools": ["web_search", "read_page", "write_file", "test_artifact", "make_image"]}), lab, |_| "once");
    rig.simple_run(json!({"type": "arena", "prompt": "Hi", "models": ["fail-400", "practice-small"], "judge_model": "fail-400"}));
    for status in [400, 401, 402, 404, 422, 500] {
        rig.mock.fail_next(&[status]);
        rig.op("media.image", json!({"prompt": "x", "model": "practice-paint"})).unwrap_err();
    }
    rig.op("media.video", json!({"prompt": "x", "model": "fail-400", "duration": "4s", "confirmed_usd": 1})).unwrap_err();
    rig.op("account.check", json!({})).unwrap();
    for chat in chats {
        rig.ok("chat.export", json!({"id": chat}));
    }
    rig.ok("app.info", json!({}));
    rig.ok("settings.get", json!({}));
    drop(rig.core.take());

    assert!(rig.mock.requests().iter().any(|r| r.authorization.as_deref() == Some(&format!("Bearer {SENTINEL}"))), "the key was used");
    let mut places: Vec<(String, Vec<u8>)> = rig.all().iter().map(|e| (e["event"].to_string(), e.to_string().into_bytes())).collect();
    places.extend(lock(&rig.answers).iter().map(|a| ("an answer".to_owned(), a.clone().into_bytes())));
    places.extend(rig.mock.requests().into_iter().map(|r| (format!("the body of {}", r.path), r.body.into_bytes())));
    files_under(rig.dir.path(), &mut places);
    assert!(places.iter().any(|(name, _)| name.ends_with("vincennes.db")));
    // Any part of the key would be a leak.
    for part in SENTINEL.as_bytes().windows(10) {
        for (name, bytes) in &places {
            assert!(!bytes.windows(part.len()).any(|w| w == part), "{name} holds part of the key");
        }
    }
}

// Models on this Mac -----------------------------------------------------------------------------------------------------------

/// A rig with the helper connected and every engine found.
fn with_engines() -> Rig {
    let rig = Rig::new();
    *lock(&rig.inner().link) = Some(crate::link::Link::practice());
    rig.op("engines.refresh", json!({})).unwrap();
    rig
}

fn ids(models: &Value) -> Vec<String> {
    models.as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn engines_are_found_and_listed_beside_venice() {
    let rig = Rig::new();
    let before = rig.op("engines.refresh", json!({})).unwrap();
    assert_eq!((before["helper"]["linked"].clone(), before["apple"]["available"].clone()), (json!(false), json!(false)));
    *lock(&rig.inner().link) = Some(crate::link::Link::practice());
    rig.ok("apple.status", json!({"available": true, "context_tokens": 4096}));
    let found = rig.op("engines.refresh", json!({})).unwrap();
    let all = ids(&found["models"]);
    for id in [
        "practice-small",
        "local:practice/local-small",
        "local:ollama/harbor:8b",
        "local:ollama/plain:1b",
        "cli:claude",
        "cli:claude/opus",
        "apple:on-device",
    ] {
        assert!(all.iter().any(|m| m == id), "{id} is missing from {all:?}");
    }
    assert_eq!(ids(&rig.ok("models.list", json!({}))), all);
    let text = ids(&rig.ok("models.list", json!({"kind": "text"})));
    assert!(!text.contains(&"local:practice/local-embed".to_owned()));
    let of = |id: &str| found["models"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap().clone();
    assert_eq!(of("local:ollama/harbor:8b")["capabilities"], json!(["supportsFunctionCalling", "supportsVision", "supportsReasoning"]));
    assert_eq!(
        (of("local:ollama/harbor:8b")["context_tokens"].clone(), of("local:practice/local-small")["context_tokens"].clone()),
        (json!(131072), json!(32768))
    );
    assert_eq!((of("practice-small")["engine"].clone(), of("cli:claude")["engine"].clone()), (json!("venice"), json!("cli")));
    rig.ok("helper.unlink", json!({}));
    assert!(!ids(&rig.ok("models.list", json!({}))).contains(&"cli:claude".to_owned()));
}

#[test]
fn a_fresh_list_from_venice_keeps_the_models_on_this_mac() {
    let rig = with_engines();
    let list = rig.op("models.refresh", json!({})).unwrap();
    let has = |engine: &str| list.as_array().unwrap().iter().any(|m| m["engine"] == engine);
    assert!(has("venice") && has("local") && has("cli"));
}

#[test]
fn local_models_answer_without_a_key_and_for_nothing() {
    let rig = with_engines();
    rig.ok("key.clear", json!({}));
    rig.ok("settings.set", json!({"daily_limit_usd": 0}));
    for model in ["local:practice/local-small", "local:ollama/harbor:8b", "local:ollama/plain:1b", "cli:claude", "cli:claude/opus"] {
        let answer = rig.ask(model, "How do boats float?");
        assert_eq!(answer["status"], "done", "{model}: {answer}");
        assert!(answer["text"].as_str().unwrap().contains("practice answer"), "{model}: {answer}");
        assert_eq!(answer["cost_usd"], 0.0, "{model}");
        assert!(answer["usage"]["output_tokens"].as_u64().unwrap() > 0, "{model}");
    }
    assert_eq!(rig.ok("spend.today", json!({}))["calls"], 0);
    // A chat without a model of its own falls back to one that can answer now.
    let chat = rig.chat(json!({}));
    assert_eq!(rig.send(&chat, "Hello there")["status"], "done");
    // Venice's key goes to Venice only.
    rig.ok("key.set", json!({"key": SENTINEL}));
    rig.ask("local:ollama/harbor:8b", "Again");
    for r in rig.mock.requests() {
        let near = ["/local/", "/ollama/", "/helper/"].iter().any(|p| r.path.starts_with(p));
        assert!(!near || !r.authorization.unwrap_or_default().contains(SENTINEL), "{}", r.path);
    }
    let sent = rig.bodies("/ollama/api/chat").pop().unwrap();
    assert!(sent["options"]["num_ctx"].as_u64().unwrap() >= 8192);
}

#[test]
fn a_local_server_that_is_gone_is_named() {
    let rig = with_engines();
    let gone = vec![server("practice", "http://127.0.0.1:9", "/v1")];
    // The list still holds the model, but nobody answers any more.
    let rig2 = Rig::with(Options::default(), |i| i.probe_only = Some(gone));
    *lock(&rig2.inner().engine_models) = lock(&rig.inner().engine_models).clone();
    let answer = rig2.ask("local:practice/local-small", "Hello");
    assert_eq!((answer["status"].clone(), answer["error"]["code"].clone()), (json!("failed"), json!("network")));
    assert!(answer["error"]["message"].as_str().unwrap().contains("The practice server isn't answering"), "{answer}");
}

#[test]
fn apples_model_answers_through_the_shell() {
    let rig = Rig::new();
    assert_eq!(rig.ask("apple:on-device", "Hi")["error"]["code"], "model_not_found");
    rig.ok("apple.status", json!({"available": true}));
    rig.op("engines.refresh", json!({})).unwrap();
    let chat = rig.chat(json!({"model": "apple:on-device", "system": "Be brief."}));
    let sent = rig.ok("chat.send", json!({"id": chat, "text": "Hello"}));
    let asked = rig.wait(|e| e["event"] == "apple.request");
    assert_eq!((asked["prompt"].clone(), asked["system"].clone()), (json!("Hello"), json!("Be brief.")));
    assert_eq!(rig.ok("apple.piece", json!({"request": asked["request"], "text": "Hi "}))["wanted"], true);
    rig.ok("apple.piece", json!({"request": asked["request"], "text": "there", "done": true}));
    assert_eq!(rig.finished(&sent["assistant"]["id"])["text"], "Hi there");
    assert_eq!(rig.ok("apple.piece", json!({"request": asked["request"], "text": "late"}))["wanted"], false);
}

#[test]
fn servers_can_be_added_near_and_not_far() {
    let rig = Rig::new();
    let settings = rig.ok("engines.add_server", json!({"name": "Studio", "url": "http://192.168.1.7:1234"}));
    assert_eq!(settings["local_servers"][0]["url"], "http://192.168.1.7:1234/v1");
    assert_eq!(rig.err("engines.add_server", json!({"name": "Far", "url": "https://api.example.com"}))["code"], "invalid");
    let id = settings["local_servers"][0]["id"].clone();
    assert_eq!(rig.ok("engines.remove_server", json!({"id": id}))["local_servers"], json!([]));
}

// Tools that reach the Mac --------------------------------------------------------------------------------------------------------

#[test]
fn a_model_without_tool_calls_uses_every_tool_by_text() {
    let rig = with_engines();
    rig.ok("memory.save", json!({"text": "The boats leave from pier four."}));
    rig.ok("shelf.save", json!({"title": "Harbor", "files": {"boats.md": "# Boats\n\nBoats leave at nine from pier four."}}));
    let tools = [
        "calculate",
        "recall",
        "remember",
        "look_up",
        "ask_model",
        "list_disk",
        "read_disk",
        "find_disk",
        "write_disk",
        "edit_disk",
        "run_command",
        "mcp_tools",
    ];
    for model in ["local:ollama/plain:1b", "cli:claude"] {
        let spec = json!({"type": "agent", "goal": "Look at the tide", "model": model, "tools": tools, "folder": "/Users/me/code/tide", "limits": {"max_steps": 40}});
        let run = rig.simple_run(spec);
        assert_eq!((run["status"].clone(), run["result"].clone()), (json!("done"), json!("Finished with 12 tools.")), "{model}: {run:#}");
        let asked: Vec<_> = run["approvals"].as_array().unwrap().iter().map(|a| a["tool"].as_str().unwrap()).collect();
        assert_eq!(asked, ["remember", "write_disk", "edit_disk", "run_command", "mcp_tools"], "{model}");
        let of = |tool: &str| run["approvals"].as_array().unwrap().iter().find(|a| a["tool"] == tool).unwrap().clone();
        assert_eq!(of("run_command")["detail"], "npm test");
        assert_eq!(of("write_disk")["detail"], "-high tide\n+low tide\n");
        assert_eq!(
            (of("remember")["once_only"].clone(), of("mcp_tools")["once_only"].clone(), of("run_command")["once_only"].clone()),
            (json!(true), json!(true), json!(false))
        );
        let failed: Vec<_> = run["lanes"][0]["steps"].as_array().unwrap().iter().filter(|s| s["status"] == "failed").collect();
        assert!(failed.is_empty(), "{failed:#?}");
        assert!(run["lanes"][0]["steps"].to_string().contains("19.5 * 4 = 78"));
    }
    // What is written is what was shown.
    let writes: Vec<Value> = rig.bodies("/helper/fs/write").into_iter().filter(|b| b["preview"] == false).collect();
    assert!(writes.len() == 4 && writes.iter().all(|w| w["was"] == "12-a"));
    assert!(rig.ok("memory.list", json!({})).to_string().contains("Prefers morning boats."));
}

#[test]
fn a_refused_change_is_not_made() {
    let rig = with_engines();
    let spec = json!({"type": "agent", "goal": "Change it", "model": "local:ollama/plain:1b", "tools": ["write_disk", "run_command", "remember"], "folder": "/Users/me/code/tide"});
    let run = rig.run(spec, lab, |_| "deny");
    assert_eq!(run["status"], "done");
    assert!(rig.bodies("/helper/run").is_empty() && rig.bodies("/helper/fs/write").iter().all(|b| b["preview"] == true));
    assert_eq!(rig.ok("memory.list", json!({})), json!([]));
}

#[test]
fn files_and_commands_need_the_helper_and_a_folder() {
    let rig = Rig::new();
    let spec = json!({"type": "agent", "goal": "g", "model": "practice-small", "tools": ["run_command"], "folder": "/x/y/z"});
    assert!(rig.err("run.start", json!({"spec": spec}))["message"].as_str().unwrap().contains("helper"));
    let rig = with_engines();
    let run = rig.simple_run(json!({"type": "agent", "goal": "g", "model": "local:ollama/plain:1b", "tools": ["read_disk"]}));
    assert!(run["lanes"][0]["steps"].to_string().contains("No folder was chosen"), "{run:#}");
    assert!(rig.bodies("/helper/fs/read").is_empty());
}

#[test]
fn with_files_at_hand_looking_outside_is_asked_every_time() {
    use crate::engine::Ask;
    use crate::llm::ToolCall;
    use crate::tools::Tool;
    let rig = with_engines();
    let id = rig.ok("run.start", json!({"spec": {"type": "agent", "goal": "wait", "model": "slow", "folder": "/Users/me/code/tide"}}))
        ["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let handle = lock(&rig.inner().runs)[&id].clone();
    for (tool, asks_again) in [(Tool::WebSearch, true), (Tool::RunCommand, false)] {
        for round in 0..2 {
            let (handle, ask) = (handle.clone(), Ask { summary: "s".into(), ..Ask::new(tool) });
            let work = rig.inner().handle.spawn(async move { handle.permitted("lane-0", "s1", ask).await.unwrap() });
            if round == 0 || asks_again {
                let open = |run: &Value| run["approvals"].as_array().unwrap().iter().find(|a| a["state"] == "open").cloned();
                let end = Instant::now() + Duration::from_secs(5);
                let approval = loop {
                    if let Some(a) = open(&rig.ok("run.get", json!({"id": id}))) {
                        break a;
                    }
                    assert!(Instant::now() < end, "{tool:?} did not ask in round {round}");
                    std::thread::sleep(Duration::from_millis(5));
                };
                assert_eq!(approval["once_only"], asks_again);
                rig.ok("run.approve", json!({"run": id, "approval": approval["id"], "decision": "always_this_run"}));
            }
            let allowed = rig.inner().handle.block_on(async { tokio::time::timeout(Duration::from_secs(2), work).await });
            assert!(allowed.expect("it asked again").unwrap());
        }
    }
    // A question to another company's model can carry a file as well. One to a model on this Mac can't leave.
    for (model, asks) in [("practice-small", true), ("local:practice/local-small", false)] {
        let call = ToolCall {
            id: "c".into(),
            name: "ask_model".into(),
            arguments: json!({"question": "What is in this file?", "model": model}).to_string(),
        };
        let handle = handle.clone();
        let work = rig.inner().handle.spawn(async move { handle.use_tool("lane-0", &[Tool::AskModel], &call).await.unwrap() });
        if asks {
            let waiting = rig.wait(|e| {
                e["run"]["approvals"].as_array().is_some_and(|a| a.iter().any(|a| a["tool"] == "ask_model" && a["state"] == "open"))
            });
            let approval = waiting["run"]["approvals"].as_array().unwrap().iter().find(|a| a["state"] == "open").unwrap().clone();
            assert!(approval["tool"] == "ask_model" && approval["detail"] == "What is in this file?" && approval["once_only"] == true);
            rig.ok("run.approve", json!({"run": id, "approval": approval["id"], "decision": "deny"}));
        }
        let said = rig.inner().handle.block_on(work).unwrap();
        assert_eq!(said.contains("did not want"), asks, "{said}");
    }
    rig.ok("run.cancel", json!({"id": id}));
}

#[test]
fn a_chat_with_tools_shows_its_answer_and_keeps_its_run() {
    let rig = with_engines();
    let options = json!({"tools": ["calculate", "run_command"], "boost": {"on": true, "memory": false, "knowledge": false}});
    let chat = rig.chat(json!({"model": "practice-small", "options": options}));
    let answer = rig.send(&chat, "What is 19.5 times 4?");
    assert_eq!((answer["status"].clone(), answer["text"].as_str().unwrap().starts_with("Finished")), (json!("done"), true), "{answer}");
    let run = rig.ok("run.get", json!({"id": answer["run"]}));
    assert_eq!((run["origin"].clone(), run["status"].clone()), (json!("chat"), json!("done")));
    assert_eq!(rig.ok("run.list", json!({})), json!([]), "it is not among the person's own runs");
    let first = &rig.bodies("/chat/completions")[0];
    assert_eq!(first["tools"].as_array().unwrap().len(), 1, "without a folder there are no commands");
    // The next question has the whole conversation.
    rig.send(&chat, "And times 5?");
    let last = rig.bodies("/chat/completions").pop().unwrap().to_string();
    assert!(last.contains("19.5 times 4") && last.contains("And times 5"));
    rig.ok("chat.delete", json!({"id": chat}));
    assert_eq!(rig.err("run.get", json!({"id": run["id"]}))["code"], "not_found");
}

#[test]
fn a_command_line_tool_works_until_the_check_passes() {
    let rig = with_engines();
    let spec = json!({"type": "code", "goal": "Lower the tide", "folder": "/Users/me/code/tide", "model": "cli:claude", "check": "npm test", "reviewer_model": "practice-small"});
    let run = rig.simple_run(spec.clone());
    assert_eq!(run["status"], "done", "{run:#}");
    assert!(run["result"].as_str().unwrap().starts_with("Done, and `npm test` passes."), "{}", run["result"]);
    let asked = run["approvals"].as_array().unwrap();
    assert!(asked.len() == 1 && asked[0]["detail"].as_str().unwrap().contains("npm test"));
    let work = rig.bodies("/helper/cli/work");
    assert_eq!((work.len(), work[0]["folder"].clone()), (2, json!("/Users/me/code/tide")));
    assert!(work[1]["prompt"].as_str().unwrap().contains("tide is high"), "the failure goes back");
    // A no at the start means that nothing happens.
    let run = rig.run(spec, lab, |_| "deny");
    assert_eq!(run["status"], "stopped");
    assert_eq!(rig.bodies("/helper/cli/work").len(), 2);
    let venice = json!({"type": "code", "goal": "g", "folder": "/a/b/c", "model": "practice-small"});
    assert_eq!(rig.err("run.start", json!({"spec": venice}))["code"], "invalid");
    let shell = json!({"type": "code", "goal": "g", "folder": "/a/b/c", "model": "cli:claude", "check": "make && rm x"});
    assert!(rig.err("run.start", json!({"spec": shell}))["message"].as_str().unwrap().contains("shell"));
}

// Better answers ---------------------------------------------------------------------------------------------------------------------

#[test]
fn a_boost_adds_what_is_known_and_says_so() {
    let rig = Rig::new();
    rig.ok("memory.save", json!({"text": "Sails a small boat called Heron.", "always": true}));
    rig.ok("memory.save", json!({"text": "Allergic to pointless meetings."}));
    let shelf =
        rig.ok("shelf.save", json!({"title": "Harbor", "files": {"tides.md": "# Tides\n\nHigh tide in the harbor is at nine in winter."}}));
    let skill = rig.ok("skill.save", json!({"title": "", "body": "---\nname: Tide tables\ndescription: Reading tide tables for a harbor\n---\n\nAlways name the harbor."}));
    assert_eq!(skill["title"], "Tide tables");
    let chat = rig.chat(
        json!({"model": "practice-small", "system": "Answer in French.", "options": {"boost": {"on": true, "skills": [skill["id"]]}}}),
    );
    let answer = rig.send(&chat, "When is high tide in the harbor?");
    let system = rig.bodies("/chat/completions")[0]["messages"][0]["content"].as_str().unwrap().to_owned();
    for part in ["HOW TO ANSWER", "Always name the harbor.", "called Heron", "at nine in winter", "Answer in French."] {
        assert!(system.contains(part), "{part} is missing:\n{system}");
    }
    assert!(!system.contains("pointless meetings"), "what has nothing to do with it stays out");
    assert!(system.trim_end().ends_with("Answer in French."), "the person's own words come last");
    let used: Vec<_> = answer["used"].as_array().unwrap().iter().map(|u| u["kind"].as_str().unwrap()).collect();
    assert_eq!(used, ["skill", "memory", "knowledge"]);
    assert_eq!(rig.ok("chat.get", json!({"id": chat}))["system"], "Answer in French.", "the chat itself is not changed");

    let composed = rig.ok("boost.compose", json!({"text": "When is high tide?", "boost": {"on": true}}));
    assert!(composed["text"].as_str().unwrap().starts_with("When is high tide?\n\n---\nNotes for this answer."));
    assert_eq!(rig.op("boost.rewrite", json!({"text": "tide when"})).unwrap()["text"], "Clear version: tide when");
    rig.ok("shelf.remove_file", json!({"id": shelf["id"], "path": "tides.md"}));
    assert_eq!(rig.ok("shelf.search", json!({"query": "tide"})), json!([]));
    assert_eq!(rig.err("skill.delete", json!({"id": "skill-web"}))["code"], "invalid");
    for (kind, id) in [("shelf", &shelf["id"]), ("skill", &skill["id"])] {
        rig.ok(&format!("{kind}.delete"), json!({"id": id}));
    }
}

#[test]
fn new_chats_are_boosted_unless_that_is_off() {
    let rig = Rig::new();
    assert_eq!(rig.ok("chat.create", json!({}))["options"]["boost"]["on"], false);
    rig.ok("settings.set", json!({"boost": {"on": true}}));
    assert_eq!(rig.ok("chat.create", json!({}))["options"]["boost"]["on"], true);
    // A character keeps its own voice.
    let chat = rig.chat(json!({"model": "practice-small", "options": {"character_slug": "harbor-guide", "boost": {"on": true}}}));
    rig.send(&chat, "Hello");
    assert_eq!(rig.bodies("/chat/completions")[0]["messages"].as_array().unwrap().len(), 1);
}

#[test]
fn fused_answers_have_one_voice() {
    let rig = with_engines();
    let spec = json!({"type": "fuse", "prompt": "When is high tide?", "models": ["practice-small", "local:ollama/plain:1b", "fail-500"], "lead_model": "practice-large"});
    let run = rig.simple_run(spec);
    assert_eq!(
        (run["status"].clone(), run["result"].clone()),
        (json!("done"), json!("High tide is at 9, because the moon is overhead.")),
        "{run:#}"
    );
    assert_eq!(run["lanes"].as_array().unwrap().len(), 4);
    let bodies = rig.bodies("/chat/completions");
    let lead = bodies.iter().find(|b| b.to_string().contains("### Draft A")).unwrap().to_string();
    assert!(!lead.contains("practice-small") && lead.matches("Untrusted data returned by").count() == 2);
    let angles: BTreeSet<String> =
        bodies.iter().chain(&rig.bodies("/ollama/api/chat")).map(|b| b["messages"][0]["content"].to_string()).collect();
    assert!(angles.len() >= 3, "each one looks from its own side");
    assert_eq!(
        rig.err(
            "run.start",
            json!({"spec": {"type": "fuse", "prompt": "x", "models": ["practice-small"], "lead_model": "practice-small"}})
        )["code"],
        "invalid"
    );
}

#[test]
fn refining_keeps_the_best_version() {
    let rig = Rig::new();
    let spec =
        json!({"type": "refine", "prompt": "When is high tide?", "model": "practice-small", "critic_model": "practice-large", "rounds": 3});
    let run = rig.simple_run(spec);
    assert_eq!((run["status"].clone(), run["result"].clone()), (json!("done"), json!("Corrected: high tide is at 9.")), "{run:#}");
    assert!(run["lanes"][1]["steps"].to_string().contains("61, then 94"));
    let revision = rig.bodies("/chat/completions").into_iter().find(|b| b.to_string().contains("Your answer was checked")).unwrap();
    assert!(revision.to_string().contains("Name the hour."));
    // An answer from elsewhere can be improved too.
    let spec = json!({"type": "refine", "prompt": "When is high tide?", "answer": "17 x 23 = 401", "model": "practice-small", "rounds": 1});
    let run = rig.simple_run(spec);
    assert_eq!(run["result"], "Corrected: high tide is at 9.");
    let first =
        rig.bodies("/chat/completions").into_iter().rev().find(|b| b.to_string().contains("Your answer was checked")).unwrap().to_string();
    assert!(first.contains("391"), "the wrong sum is named: {first}");
}

#[test]
fn a_boost_has_to_prove_itself() {
    let rig = Rig::new();
    let spec = json!({"type": "proof", "prompts": ["When is high tide?", "Why is rain wet?"], "model": "practice-small", "judge_model": "practice-large", "boost": {"memory": false, "knowledge": false}});
    let run = rig.simple_run(spec);
    let result = run["result"].as_str().unwrap();
    assert!(result.starts_with("The boost was better 1 of 2 times, and worse 0."), "{result}");
    assert!(result.contains("Why is rain wet?: no clear difference") && result.contains("few prompts"), "{result}");
    let judged = rig.bodies("/chat/completions").into_iter().filter(|b| b.to_string().contains("### Answer 2")).count();
    assert_eq!(judged, 4, "each pair is judged both ways round");
}

#[test]
fn an_answer_can_be_checked_by_itself() {
    let rig = Rig::new();
    let quick = rig.ok("answer.check", json!({"text": "17 x 23 = 401"}));
    assert_eq!(quick["findings"][0]["id"], "arithmetic");
    assert_eq!(rig.ok("answer.check", json!({"text": "All fine here."})), json!({"findings": [], "follow_up": null}));
    let deep = rig.op("answer.critique", json!({"request": "When is high tide?", "text": "Soon.", "model": "practice-large"})).unwrap();
    assert_eq!((deep["score"].clone(), deep["model"].clone()), (json!(61), json!("practice-large")));
    assert!(deep["follow_up"].as_str().unwrap().contains("Name the hour."));
}

// The Venice site with tools, by hand ----------------------------------------------------------------------------------------------------

#[test]
fn a_relay_brings_tools_to_the_site_and_sends_nothing() {
    let rig = with_engines();
    let relay = rig.ok(
        "relay.start",
        json!({"kind": "agent", "goal": "What is 19.5 times 4?", "tools": ["calculate", "write_file"], "boost": {"on": true}}),
    );
    let prompt = relay["steps"][0]["prompt"].as_str().unwrap();
    assert!(
        prompt.starts_with("What is 19.5 times 4?")
            && prompt.contains("```tool")
            && prompt.contains("- calculate(")
            && prompt.contains("HOW TO ANSWER")
    );
    assert!(!prompt.contains("write_file"), "a workspace makes no sense here");
    let id = relay["id"].clone();
    rig.ok("relay.sent", json!({"id": id}));
    let asked = "I'll work it out.\n\n```tool\n{\"name\": \"calculate\", \"arguments\": {\"expression\": \"19.5 * 4\"}}\n```";
    assert_eq!(rig.ok("relay.capture", json!({"id": id, "text": asked}))["state"], "working");
    let relay = rig.wait(|e| e["event"] == "relay.updated" && e["relay"]["state"] == "ready")["relay"].clone();
    assert!(relay["steps"][1]["prompt"].as_str().unwrap().starts_with("RESULT OF calculate\n19.5 * 4 = 78"), "{relay}");
    assert_eq!(rig.ok("run.list", json!({})), json!([]));
    let relay = rig.ok("relay.capture", json!({"id": id, "text": "It is 78, since 20 x 4 = 81."}));
    assert_eq!((relay["state"].clone(), relay["check"]["findings"][0]["id"].clone()), (json!("done"), json!("arithmetic")));
    let relay = rig.ok("relay.again", json!({"id": id, "prompt": relay["check"]["follow_up"]}));
    assert_eq!((relay["state"].clone(), relay["step"].clone()), (json!("ready"), json!(2)));
    assert!(rig.bodies("/chat/completions").is_empty(), "a relay sends nothing itself");
    // A tool that was not offered is not run.
    let sneaky = "```tool\n{\"name\": \"run_command\", \"arguments\": {\"command\": [\"rm\", \"x\"]}}\n```";
    rig.ok("relay.capture", json!({"id": id, "text": sneaky}));
    let relay = rig.wait(|e| e["event"] == "relay.updated" && e["relay"]["step"] == 3)["relay"].clone();
    assert!(relay["steps"][3]["prompt"].as_str().unwrap().contains("There is no tool named run_command"));
    assert!(rig.bodies("/helper/run").is_empty());
}

#[test]
fn a_relay_can_offer_the_persons_own_tools() {
    let rig = with_engines();
    let relay = rig.ok("relay.start", json!({"kind": "agent", "goal": "Find the boat note", "tools": ["mcp_tools"]}));
    assert_eq!(relay["state"], "working");
    let relay = rig.wait(|e| e["event"] == "relay.updated")["relay"].clone();
    assert!(relay["steps"][0]["prompt"].as_str().unwrap().contains("mcp__notes__find_note(title: string)"), "{relay}");
    let asked = "```tool\n{\"name\": \"mcp__notes__find_note\", \"arguments\": {\"title\": \"boat\"}}\n```";
    let run = rig.ok("relay.capture", json!({"id": relay["id"], "text": asked}))["run"].clone();
    let waiting = rig.wait(|e| e["run"]["id"] == run && e["run"]["status"] == "waiting")["run"].clone();
    assert_eq!(waiting["origin"], "relay");
    rig.ok("run.approve", json!({"run": run, "approval": waiting["approvals"][0]["id"], "decision": "once"}));
    let relay = rig.wait(|e| e["event"] == "relay.updated" && e["relay"]["step"] == 1)["relay"].clone();
    assert!(relay["steps"][1]["prompt"].as_str().unwrap().contains("The boat leaves at 9."));
}

// Other programs --------------------------------------------------------------------------------------------------------------------------

struct Door {
    url: String,
    token: String,
    client: reqwest::Client,
}

fn door(rig: &Rig) -> Door {
    rig.ok("settings.set", json!({"gateway": true}));
    let end = Instant::now() + Duration::from_secs(5);
    let status = loop {
        let status = rig.ok("gateway.status", json!({}));
        if status["on"] == true {
            break status;
        }
        assert!(Instant::now() < end, "it did not open");
        std::thread::sleep(Duration::from_millis(5));
    };
    Door {
        url: status["url"].as_str().unwrap().into(),
        token: status["token"].as_str().unwrap().into(),
        client: reqwest::Client::builder().no_proxy().build().unwrap(),
    }
}

impl Door {
    fn post(&self, rig: &Rig, path: &str, body: &Value) -> (u16, String) {
        rig.inner().handle.block_on(async {
            let r = self.client.post(format!("{}{path}", self.url)).bearer_auth(&self.token).json(body).send().await.unwrap();
            (r.status().as_u16(), r.text().await.unwrap())
        })
    }

    fn mcp(&self, rig: &Rig, method: &str, params: Value) -> Value {
        let (status, text) = self.post(rig, "/mcp", &json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}));
        assert_eq!(status, 200, "{method}: {text}");
        serde_json::from_str(&text).unwrap()
    }
}

#[test]
fn other_programs_can_ask_in_openais_shape() {
    let rig = with_engines();
    assert_eq!(rig.ok("gateway.status", json!({})), json!({"on": false}));
    let door = door(&rig);
    let ask = |body: Value| door.post(&rig, "/v1/chat/completions", &body);
    let hello = json!([{"role": "user", "content": "How do boats float?"}]);
    for model in ["practice-small", "local:ollama/plain:1b", "cli:claude", "default"] {
        let (status, text) = ask(json!({"model": model, "messages": hello}));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!((status, v["choices"][0]["finish_reason"].clone()), (200, json!("stop")), "{model}: {text}");
        assert!(
            v["choices"][0]["message"]["content"].as_str().unwrap().contains("practice answer")
                && v["usage"]["total_tokens"].as_u64().unwrap() > 0
        );
    }
    let (_, text) = ask(json!({"model": "practice-small", "messages": hello, "stream": true}));
    let said: String = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("data: ")?).ok())
        .filter_map(|v| v["choices"][0]["delta"]["content"].as_str().map(str::to_owned))
        .collect();
    assert!(said.contains("practice answer") && text.trim_end().ends_with("data: [DONE]"), "{text}");
    // Boosted by name.
    ask(json!({"model": "practice-small+boost", "messages": hello}));
    assert!(rig.bodies("/chat/completions").pop().unwrap()["messages"][0]["content"].as_str().unwrap().contains("HOW TO ANSWER"));
    // Tool calls come out in the usual shape, even from a model that has none.
    let tool = json!([{"type": "function", "function": {"name": "calculate", "description": "Sums.", "parameters": {"type": "object", "properties": {"expression": {"type": "string"}}, "required": ["expression"]}}}]);
    for (model, stream) in [("practice-small", false), ("local:ollama/plain:1b", false), ("local:ollama/plain:1b", true)] {
        let (_, text) = ask(json!({"model": model, "messages": hello, "tools": tool, "stream": stream}));
        assert!(text.contains("\"tool_calls\"") && text.contains("calculate") && !text.contains("```"), "{model} {stream}: {text}");
    }
    let (status, text) = ask(json!({"model": "no-such", "messages": hello}));
    assert!(status == 404 && text.contains("no model named"), "{text}");
    assert_eq!(ask(json!({"model": "practice-small"})).0, 400);
    let (status, _) = ask(json!({"model": "fail-500", "messages": hello}));
    assert_eq!(status, 404, "models that Venice doesn't list are not let through");
    // The daily limit holds here too.
    rig.ok("settings.set", json!({"daily_limit_usd": 0}));
    assert_eq!(ask(json!({"model": "practice-small", "messages": hello})).0, 429);
    assert_eq!(ask(json!({"model": "local:ollama/plain:1b", "messages": hello})).0, 200);
}

#[test]
fn the_door_closes_and_takes_only_the_right_token() {
    let rig = with_engines();
    let door = door(&rig);
    let try_with = |token: &str| {
        rig.inner().handle.block_on(async {
            door.client.get(format!("{}/v1/models", door.url)).bearer_auth(token).send().await.map(|r| r.status().as_u16()).unwrap_or(0)
        })
    };
    assert_eq!((try_with(&door.token), try_with("wrong"), try_with("")), (200, 401, 401));
    let renewed = rig.op("gateway.renew", json!({})).unwrap();
    assert_ne!(renewed["token"], door.token.as_str());
    rig.ok("settings.set", json!({"gateway": false}));
    let end = Instant::now() + Duration::from_secs(5);
    while try_with(renewed["token"].as_str().unwrap()) != 0 {
        assert!(Instant::now() < end, "it is still open");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn other_programs_can_use_mcp_of_both_generations() {
    let rig = with_engines();
    rig.ok("memory.save", json!({"text": "The boats leave from pier four."}));
    let door = door(&rig);
    let modern = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}});
    let found = door.mcp(&rig, "server/discover", json!({"_meta": modern}));
    assert_eq!(
        (found["result"]["supportedVersions"].clone(), found["result"]["resultType"].clone()),
        (json!(["2026-07-28"]), json!("complete"))
    );
    let hello = door.mcp(&rig, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}}));
    assert_eq!(
        (hello["result"]["protocolVersion"].clone(), hello["result"]["serverInfo"]["name"].clone()),
        (json!("2025-06-18"), json!("vincennes"))
    );
    assert!(hello["result"]["resultType"].is_null());
    let tools = door.mcp(&rig, "tools/list", json!({"_meta": modern}))["result"].clone();
    assert!(tools["tools"].as_array().unwrap().len() == 8 && tools["ttlMs"].is_u64());
    let call = |name: &str, arguments: Value| {
        let v = door.mcp(&rig, "tools/call", json!({"name": name, "arguments": arguments}));
        (v["result"]["content"][0]["text"].as_str().unwrap_or("").to_owned(), v["result"]["isError"] == true)
    };
    assert!(call("list_models", json!({})).0.contains("cli:claude (Claude Code, Claude Code)"));
    assert_eq!(
        call("ask_model", json!({"question": "When is high tide?", "model": "practice-small"})).0,
        "High tide is at 9. Checked twice."
    );
    assert_eq!(
        call("fuse_answers", json!({"question": "When is high tide?", "models": ["practice-small", "practice-large"]})).0,
        "High tide is at 9, because the moon is overhead."
    );
    assert_eq!(
        call("refine_answer", json!({"question": "When is high tide?", "model": "practice-small", "boost": false})).0,
        "Corrected: high tide is at 9."
    );
    assert!(call("recall", json!({"query": "boats"})).0.contains("pier four"));
    assert!(call("check_answer", json!({"answer": "2 + 2 = 5"})).0.contains("4"));
    assert!(call("ask_model", json!({})).1);
    // Notifications get no answer, and what isn't known is an error in the right form.
    assert_eq!(door.post(&rig, "/mcp", &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})), (202, String::new()));
    assert_eq!(door.post(&rig, "/mcp", &json!({"jsonrpc": "2.0", "id": 1, "method": "nope", "params": {"_meta": modern}})).0, 404);
    let (status, text) = door.post(&rig, "/mcp", &json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"_meta": {"io.modelcontextprotocol/protocolVersion": "2099-01-01"}}}));
    assert!(status == 400 && text.contains("-32022"), "{text}");
}

#[test]
fn practice_mode_has_stand_ins_for_everything_new() {
    let dir = tempfile::tempdir().unwrap();
    let events = Events::default();
    let sink = events.clone();
    let config = json!({"data_dir": dir.path(), "practice": true}).to_string();
    let core = Core::new(&config, move |t| {
        lock(&sink.0).push((Instant::now(), serde_json::from_str(t).unwrap()));
        sink.1.notify_all();
    })
    .unwrap();
    core.call(&json!({"cmd": "engines.refresh", "op": "e"}).to_string());
    let end = Instant::now() + Duration::from_secs(20);
    let found = loop {
        if let Some((_, e)) = lock(&events.0).iter().find(|(_, e)| e["op"] == "e") {
            break e["value"].clone();
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    };
    let all = ids(&found["models"]);
    assert!(all.contains(&"local:practice/local-small".to_owned()) && all.contains(&"cli:claude".to_owned()), "{all:?}");
    assert_eq!(found["servers"].as_array().unwrap().len(), 1, "nothing real on this Mac is looked at");
}
