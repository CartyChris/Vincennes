//! Models that don't run at Venice: servers on this Mac, the person's own command-line tools, and
//! the model that ships with macOS.
//!
//! They share one list with Venice's models, so they can be picked wherever a model can. Their ids say
//! where they run: `local:<server>/<model>`, `cli:<tool>[/<model>]` and `apple:on-device`. Venice's key
//! never goes to any of them, because they have an HTTP client of their own.

use crate::error::{Code, CoreError, Result};
use crate::llm::{Call, Usage};
use crate::models::Model;
use crate::util::{clean, lock, tokens};
use crate::Inner;
use reqwest::{redirect, Client, Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

pub const APPLE: &str = "apple:on-device";
const PROBE: Duration = Duration::from_millis(1500);
const MAX_LIST: usize = 4 * 1024 * 1024;
const MAX_MODELS: usize = 200;
/// How much context a local model is given at most. More costs a lot of memory.
const MOST_CONTEXT: u64 = 65_536;
const LEAST_CONTEXT: u64 = 8_192;

/// Programs that serve models in OpenAI's shape, and where they do unless told otherwise.
const KNOWN: &[(&str, &str, u16, &str)] = &[
    ("ollama", "Ollama", 11434, "/v1"),
    ("lmstudio", "LM Studio", 1234, "/v1"),
    ("llamacpp", "Local server on port 8080", 8080, "/v1"),
    ("jan", "Jan", 1337, "/v1"),
    ("vllm", "Local server on port 8000", 8000, "/v1"),
    ("gpt4all", "GPT4All", 4891, "/v1"),
    ("kobold", "KoboldCpp", 5001, "/v1"),
    ("mlx", "MLX server", 10240, "/v1"),
    ("docker", "Docker Model Runner", 12434, "/engines/v1"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route<'a> {
    Venice,
    Local { server: &'a str, model: &'a str },
    Cli { tool: &'a str, model: Option<&'a str> },
    Apple,
}

pub fn route(id: &str) -> Route<'_> {
    if id == APPLE {
        return Route::Apple;
    }
    if let Some((server, model)) = id.strip_prefix("local:").and_then(|r| r.split_once('/')) {
        return Route::Local { server, model };
    }
    match id.strip_prefix("cli:") {
        Some(rest) => match rest.split_once('/') {
            Some((tool, model)) => Route::Cli { tool, model: Some(model) },
            None => Route::Cli { tool: rest, model: None },
        },
        None => Route::Venice,
    }
}

/// True for models that Venice doesn't bill.
pub fn is_free(id: &str) -> bool {
    route(id) != Route::Venice
}

/// A server the person added, or one found at its usual address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Server {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub url: String,
}

/// Only this Mac and the network at home: an address elsewhere would send chats to strangers.
pub fn check_server(name: &str, raw: &str) -> Result<Server> {
    let refuse = || {
        CoreError::invalid("That isn't the address of a model server on this Mac or your own network.")
            .hint("It looks like http://localhost:1234 or http://192.168.1.20:11434.")
    };
    let raw = raw.trim();
    let mut url = Url::parse(raw).map_err(|_| refuse())?;
    let near = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(name)) => name == "localhost" || name.ends_with(".local"),
        None => false,
    };
    if !near || !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return Err(refuse());
    }
    url.set_query(None);
    url.set_fragment(None);
    if url.path() == "/" {
        url.set_path("/v1");
    }
    let url = url.as_str().trim_end_matches('/').to_owned();
    let name = clean(name, 60);
    let name = if name.is_empty() { "My server".to_owned() } else { name };
    // The id has to stay the same for the same address, because chats remember it.
    let id: String = url.split("://").nth(1).unwrap_or(&url).chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    Ok(Server { id, name, url })
}

pub fn client() -> Result<Client> {
    Client::builder()
        .user_agent(concat!("Vincennes/", env!("CARGO_PKG_VERSION")))
        // A proxy has no business with addresses on this Mac.
        .no_proxy()
        .redirect(redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        // A large model can take minutes to load before it says its first word.
        .read_timeout(Duration::from_secs(900))
        .build()
        .map_err(|_| CoreError::internal("Local connections aren't available."))
}

async fn small_json(response: std::result::Result<Response, reqwest::Error>) -> Option<Value> {
    let response = response.ok().filter(|r| r.status().is_success())?;
    serde_json::from_slice(&crate::venice::read_capped(response, MAX_LIST).await.ok()?).ok()
}

fn text_model(server: &Server, id: &str) -> Model {
    let low = id.to_lowercase();
    let embeds = ["embed", "bge-", "rerank", "whisper"].iter().any(|w| low.contains(w));
    Model {
        id: format!("local:{}/{id}", server.id),
        name: clean(id, 120),
        kind: if embeds { "embedding" } else { "text" }.into(),
        engine: "local".into(),
        source: server.name.clone(),
        privacy: Some("on this Mac".into()),
        input_usd_per_m: Some(0.0),
        output_usd_per_m: Some(0.0),
        ..Model::default()
    }
}

/// Ollama says what each model can do and how much it can hold. Its own API also lets a call set the
/// context size, which matters: at its default size it cuts off long prompts without a word.
async fn ask_ollama(http: &Client, root: &str, models: &mut [Model]) -> bool {
    let tags = http.get(format!("{root}/api/tags")).timeout(PROBE).send().await;
    if !small_json(tags).await.is_some_and(|v| v["models"].is_array()) {
        return false;
    }
    let mut set = JoinSet::new();
    for (i, model) in models.iter().enumerate().take(60) {
        let Route::Local { model, .. } = route(&model.id) else { continue };
        let request = http.post(format!("{root}/api/show")).timeout(PROBE).json(&json!({"model": model}));
        set.spawn(async move { (i, small_json(request.send().await).await) });
    }
    models.iter_mut().for_each(|m| m.dialect = "ollama".into());
    while let Some(done) = set.join_next().await {
        let Ok((i, Some(v))) = done else { continue };
        let model = &mut models[i];
        for can in v["capabilities"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let name = match can {
                "tools" => "supportsFunctionCalling",
                "vision" => "supportsVision",
                "thinking" => "supportsReasoning",
                "embedding" => {
                    model.kind = "embedding".into();
                    continue;
                }
                _ => continue,
            };
            model.capabilities.push(name.into());
        }
        let info = v["model_info"].as_object();
        model.context_tokens = info.and_then(|o| o.iter().find(|(k, _)| k.ends_with(".context_length"))?.1.as_u64());
    }
    true
}

/// LM Studio's own list has the size and the abilities of each model.
async fn ask_lm_studio(http: &Client, root: &str, models: &mut [Model]) {
    let Some(v) = small_json(http.get(format!("{root}/api/v0/models")).timeout(PROBE).send().await).await else { return };
    for entry in v["data"].as_array().into_iter().flatten() {
        let Some(model) = models.iter_mut().find(|m| m.id.split_once('/').is_some_and(|(_, id)| Some(id) == entry["id"].as_str())) else {
            continue;
        };
        match entry["type"].as_str() {
            Some("embeddings") => model.kind = "embedding".into(),
            Some("vlm") => model.capabilities.push("supportsVision".into()),
            _ => {}
        }
        if entry["capabilities"].as_array().is_some_and(|c| c.iter().any(|c| c == "tool_use")) {
            model.capabilities.push("supportsFunctionCalling".into());
        }
        model.context_tokens = entry["loaded_context_length"].as_u64().or_else(|| entry["max_context_length"].as_u64());
    }
}

/// The models of one server, or nothing when nobody answers there.
async fn probe(http: Client, server: Server) -> (Server, Option<Vec<Model>>) {
    let found = async {
        let list = small_json(http.get(format!("{}/models", server.url)).timeout(PROBE).send().await).await?;
        let list = list["data"].as_array()?;
        let mut models: Vec<Model> =
            list.iter().filter_map(|m| m["id"].as_str()).take(MAX_MODELS).map(|id| text_model(&server, id)).collect();
        for (model, raw) in models.iter_mut().zip(list) {
            let size = [&raw["context_length"], &raw["max_model_len"], &raw["meta"]["n_ctx"], &raw["meta"]["n_ctx_train"]];
            model.context_tokens = size.into_iter().find_map(Value::as_u64);
        }
        let root = server.url.trim_end_matches("/v1");
        if !ask_ollama(&http, root, &mut models).await {
            ask_lm_studio(&http, root, &mut models).await;
        }
        Some(models)
    };
    let models = found.await;
    (server, models)
}

/// What Swift says about the model that comes with macOS.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Apple {
    pub available: bool,
    pub reason: Option<String>,
    pub context_tokens: Option<u64>,
}

/// A piece of an answer from a model that the shell runs.
pub enum Piece {
    Text(String),
    Done(Option<String>),
}

fn unreachable(name: &str) -> CoreError {
    CoreError::new(Code::Network, format!("{name} isn't answering.")).hint("Check that it is open and its server is on, then try again.")
}

/// What a local server said went wrong. It runs on this Mac for this person, so its words may be shown.
fn local_problem(name: &str, status: u16, body: &[u8]) -> CoreError {
    let said = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| [&v["error"]["message"], &v["error"], &v["message"]].into_iter().find_map(Value::as_str).map(|s| clean(s, 240)));
    let code = match status {
        404 => Code::ModelNotFound,
        400..=499 => Code::BadRequest,
        _ => Code::Upstream,
    };
    CoreError::new(code, said.map_or_else(|| format!("{name} couldn't answer."), |s| format!("{name} couldn't answer: {s}")))
}

/// How much context to ask Ollama for: enough for what is sent and an answer, within what the model can hold.
fn context_for(input: u64, output: Option<u64>, most: Option<u64>) -> u64 {
    let wanted = (input + input / 4 + output.unwrap_or(4096).max(1024)).next_power_of_two();
    wanted.clamp(LEAST_CONTEXT, MOST_CONTEXT).min(most.unwrap_or(LEAST_CONTEXT).max(2048))
}

/// How much a model can hold as it is asked here. Ollama gets a context of our choosing, which can be
/// smaller than what its model could take, and it would cut what is over without a word.
pub fn holds(model: &Model) -> Option<u64> {
    if model.dialect == "ollama" {
        return Some(model.context_tokens.unwrap_or(LEAST_CONTEXT).clamp(2048, MOST_CONTEXT));
    }
    model.context_tokens
}

/// The same conversation in Ollama's own shape.
fn ollama_body(call: &Call, model: &str, max_output: Option<u64>, about: Option<&Model>) -> Value {
    let mut names: std::collections::HashMap<String, String> = Default::default();
    let messages: Vec<Value> = call
        .messages
        .iter()
        .map(|m| {
            let mut images = Vec::new();
            let text = match &m["content"] {
                Value::String(s) => s.clone(),
                Value::Array(parts) => {
                    for url in parts.iter().filter_map(|p| p["image_url"]["url"].as_str()) {
                        images.extend(url.split_once(";base64,").map(|(_, data)| data.to_owned()));
                    }
                    parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n\n")
                }
                _ => String::new(),
            };
            let mut out = json!({"role": m["role"], "content": text});
            if !images.is_empty() {
                out["images"] = json!(images);
            }
            if let Some(calls) = m["tool_calls"].as_array() {
                out["tool_calls"] = calls
                    .iter()
                    .map(|c| {
                        let name = c["function"]["name"].as_str().unwrap_or("");
                        names.insert(c["id"].as_str().unwrap_or("").to_owned(), name.to_owned());
                        let arguments = c["function"]["arguments"].as_str().and_then(|a| serde_json::from_str::<Value>(a).ok());
                        json!({"function": {"name": name, "arguments": arguments.filter(Value::is_object).unwrap_or(json!({}))}})
                    })
                    .collect();
            }
            if let Some(name) = m["tool_call_id"].as_str().and_then(|id| names.get(id)) {
                out["tool_name"] = json!(name);
            }
            out
        })
        .collect();
    let input = tokens(call.messages.iter().chain(&call.tools).map(crate::llm::chars).sum());
    let mut options = json!({"num_ctx": context_for(input, max_output, about.and_then(|m| m.context_tokens))});
    if let Some(t) = call.temperature {
        options["temperature"] = json!(t);
    }
    if let Some(n) = max_output {
        options["num_predict"] = json!(n);
    }
    let mut body = json!({"model": model, "messages": messages, "stream": true, "options": options});
    if !call.tools.is_empty() {
        body["tools"] = json!(call.tools);
    }
    if let Some(effort) = &call.reasoning_effort {
        if about.is_some_and(|m| m.can("supportsReasoning")) {
            body["think"] = json!(effort != "none");
        }
    }
    body
}

/// One line of Ollama's stream in the shape every other server uses. The second value says that it was the last.
pub fn from_ollama(line: &str) -> Option<(Value, bool)> {
    let v: Value = serde_json::from_str(line).ok()?;
    if let Some(error) = v["error"].as_str() {
        return Some((json!({"error": {"message": error}}), true));
    }
    let message = &v["message"];
    let mut delta = json!({"content": message["content"].as_str().unwrap_or(""), "reasoning": message["thinking"].as_str().unwrap_or("")});
    if let Some(calls) = message["tool_calls"].as_array() {
        delta["tool_calls"] = calls.iter().map(|c| json!({"function": c["function"]})).collect();
    }
    let done = v["done"] == true;
    let finish = if done { v["done_reason"].as_str().or(Some("stop")) } else { None };
    let mut out = json!({"choices": [{"delta": delta, "finish_reason": finish}]});
    if done {
        out["usage"] = json!({"prompt_tokens": v["prompt_eval_count"].as_u64().unwrap_or(0), "completion_tokens": v["eval_count"].as_u64().unwrap_or(0)});
    }
    Some((out, done))
}

/// A conversation as one text, for tools that take a single prompt. The system prompt goes separately.
pub fn transcript(messages: &[Value]) -> (String, String) {
    let text = |m: &Value| match &m["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| {
                p["text"].as_str().map_or_else(|| "(A picture or file was attached here. You can't see it.)".to_owned(), str::to_owned)
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    };
    let system: Vec<String> = messages.iter().filter(|m| m["role"] == "system").map(&text).collect();
    let rest: Vec<&Value> = messages.iter().filter(|m| m["role"] != "system").collect();
    let prompt = match rest.as_slice() {
        [only] => text(only),
        many => {
            let turns: Vec<String> = many
                .iter()
                .map(|m| {
                    let who = match m["role"].as_str() {
                        Some("assistant") => "You",
                        Some("tool") => "Tool result",
                        _ => "Person",
                    };
                    format!("[{who}]\n{}", text(m))
                })
                .collect();
            format!("This is the conversation so far. Write only your next answer to it.\n\n{}", turns.join("\n\n"))
        }
    };
    (system.join("\n\n"), prompt)
}

impl Inner {
    /// Every place that may hold local models: the usual addresses, then the person's own.
    fn servers(&self) -> Vec<Server> {
        if let Some(only) = &self.probe_only {
            return only.clone();
        }
        let own = lock(&self.settings).local_servers.clone();
        KNOWN
            .iter()
            .map(|(id, name, port, path)| Server {
                id: (*id).into(),
                name: (*name).into(),
                url: format!("http://{}:{port}{path}", Ipv4Addr::LOCALHOST),
            })
            .filter(|s| !own.iter().any(|o| o.url.replace("localhost", "127.0.0.1") == s.url))
            .chain(own.iter().cloned())
            .collect()
    }

    /// Looks for local servers and for the helper, and puts their models beside Venice's.
    pub async fn refresh_engines(&self) -> Result<Value> {
        let mut set = JoinSet::new();
        for (i, server) in self.servers().into_iter().enumerate() {
            let http = self.local.clone();
            set.spawn(async move { (i, probe(http, server).await) });
        }
        let mut found = Vec::new();
        while let Some(done) = set.join_next().await {
            if let Ok((i, (server, Some(models)))) = done {
                found.push((i, server, models));
            }
        }
        found.sort_by_key(|(i, ..)| *i);
        let own = lock(&self.settings).local_servers.clone();
        let mut servers: Vec<Value> = found
            .iter()
            .map(|(_, s, m)| json!({"id": s.id, "name": s.name, "url": s.url, "running": true, "models": m.len(), "own": own.contains(s)}))
            .collect();
        // One the person added stays in view when it is off.
        servers.extend(
            own.iter()
                .filter(|o| !found.iter().any(|(_, s, _)| s.id == o.id))
                .map(|o| json!({"id": o.id, "name": o.name, "url": o.url, "running": false, "models": 0, "own": true})),
        );
        let mut models: Vec<Model> = found.into_iter().flat_map(|(.., models)| models).collect();

        let helper = self.helper_status().await;
        for tool in helper["clis"].as_array().into_iter().flatten() {
            let (Some(id), Some(name)) = (tool["id"].as_str(), tool["name"].as_str()) else { continue };
            let one = |id: String, name: String| Model {
                id,
                name,
                kind: "text".into(),
                engine: "cli".into(),
                source: clean(tool["name"].as_str().unwrap_or(""), 60),
                privacy: Some("your own account with this tool".into()),
                input_usd_per_m: Some(0.0),
                output_usd_per_m: Some(0.0),
                ..Model::default()
            };
            models.push(one(format!("cli:{id}"), clean(name, 60)));
            for model in tool["models"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                models.push(one(format!("cli:{id}/{model}"), format!("{}: {}", clean(name, 60), clean(model, 80))));
            }
        }
        let apple = lock(&self.apple).clone();
        if apple.available {
            models.push(Model {
                id: APPLE.into(),
                name: "Apple on-device".into(),
                kind: "text".into(),
                engine: "apple".into(),
                source: "macOS".into(),
                privacy: Some("on this Mac".into()),
                context_tokens: apple.context_tokens.or(Some(4096)),
                input_usd_per_m: Some(0.0),
                output_usd_per_m: Some(0.0),
                ..Model::default()
            });
        }
        *lock(&self.engine_models) = models;
        Ok(json!({"servers": servers, "helper": helper, "apple": apple, "models": self.all_models()}))
    }

    pub fn all_models(&self) -> Vec<Model> {
        let mut all = lock(&self.models).clone();
        all.extend(lock(&self.engine_models).iter().cloned());
        all
    }

    /// The name of what answers, for messages to the person.
    pub fn engine_name(&self, id: &str) -> String {
        match route(id) {
            Route::Venice => "Venice".into(),
            Route::Apple => "Apple's on-device model".into(),
            Route::Local { server, .. } => {
                self.servers().into_iter().find(|s| s.id == server).map_or_else(|| "The local server".into(), |s| s.name)
            }
            Route::Cli { tool, .. } => {
                let known = lock(&self.engine_models).iter().find(|m| m.engine == "cli" && m.id == format!("cli:{tool}")).cloned();
                known.map_or_else(|| clean(tool, 40), |m| m.source)
            }
        }
    }

    /// Starts a call to a local server. The answer is read like Venice's.
    pub async fn local_chat(&self, call: &Call, server: &str, model: &str, max_output: Option<u64>) -> Result<Response> {
        let server = self.servers().into_iter().find(|s| s.id == server).ok_or_else(|| {
            CoreError::new(Code::ModelNotFound, "The server of this local model isn't set up any more.").hint("Pick another model.")
        })?;
        let about = self.model(&call.model);
        let ollama = about.as_ref().is_some_and(|m| m.dialect == "ollama");
        let (url, body) = if ollama {
            (format!("{}/api/chat", server.url.trim_end_matches("/v1")), ollama_body(call, model, max_output, about.as_ref()))
        } else {
            let mut body = json!({"model": model, "messages": call.messages, "stream": true, "stream_options": {"include_usage": true}});
            if let Some(t) = call.temperature {
                body["temperature"] = json!(t);
            }
            if let Some(n) = max_output {
                body["max_tokens"] = json!(n);
            }
            if let Some(e) = &call.reasoning_effort {
                body["reasoning_effort"] = json!(e);
            }
            if !call.tools.is_empty() {
                body["tools"] = json!(call.tools);
            }
            (format!("{}/chat/completions", server.url), body)
        };
        let response = self.local.post(url).json(&body).send().await.map_err(|_| unreachable(&server.name))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let said = crate::venice::read_capped(response, 64 * 1024).await.unwrap_or_default();
        Err(local_problem(&server.name, status.as_u16(), &said))
    }

    /// Hands a prompt to the shell, which owns Apple's model, and gives back the pieces.
    pub fn apple_chat(&self, call: &Call) -> Result<(String, mpsc::UnboundedReceiver<Piece>)> {
        if !lock(&self.apple).available {
            return Err(CoreError::new(Code::ModelNotFound, "Apple's on-device model isn't available on this Mac.")
                .hint("It needs macOS 26 or later with Apple Intelligence turned on."));
        }
        let (system, prompt) = transcript(&call.messages);
        let id = crate::util::new_id()?;
        let (send, pieces) = mpsc::unbounded_channel();
        lock(&self.apple_waits).insert(id.clone(), send);
        self.bus
            .emit(json!({"event": "apple.request", "request": id, "system": system, "prompt": prompt, "temperature": call.temperature}));
        Ok((id, pieces))
    }

    /// Takes a piece from the shell. False tells it to stop, because nobody waits any more.
    pub fn apple_piece(&self, request: &str, piece: Piece) -> bool {
        let mut waits = lock(&self.apple_waits);
        let last = matches!(piece, Piece::Done(_));
        let wanted = waits.get(request).is_some_and(|w| w.send(piece).is_ok());
        if last || !wanted {
            waits.remove(request);
        }
        wanted
    }
}

/// Reasoning that a model writes into its answer between `<think>` tags, taken out while it streams.
#[derive(Debug, Default)]
pub struct Thinks {
    held: String,
    place: Place,
}

#[derive(Debug, Default, PartialEq)]
enum Place {
    #[default]
    Start,
    Inside,
    After,
}

impl Thinks {
    /// The text and the reasoning that are certain by now.
    pub fn push(&mut self, piece: &str) -> (String, String) {
        const OPEN: &str = "<think>";
        const CLOSE: &str = "</think>";
        if self.place == Place::After {
            return (piece.to_owned(), String::new());
        }
        self.held.push_str(piece);
        if self.place == Place::Start {
            let start = self.held.trim_start();
            if let Some(rest) = start.strip_prefix(OPEN) {
                self.held = rest.to_owned();
                self.place = Place::Inside;
            } else if OPEN.starts_with(start) {
                return Default::default();
            } else {
                self.place = Place::After;
                return (std::mem::take(&mut self.held), String::new());
            }
        }
        if let Some(at) = self.held.find(CLOSE) {
            let after = self.held[at + CLOSE.len()..].trim_start().to_owned();
            self.held.truncate(at);
            self.place = Place::After;
            return (after, std::mem::take(&mut self.held));
        }
        // The end may be the start of the closing tag.
        let mut keep = self.held.len().saturating_sub(CLOSE.len());
        while !self.held.is_char_boundary(keep) {
            keep -= 1;
        }
        let rest = self.held.split_off(keep);
        (String::new(), std::mem::replace(&mut self.held, rest))
    }

    /// Whatever was held back when the stream ended.
    pub fn finish(&mut self) -> (String, String) {
        let rest = std::mem::take(&mut self.held);
        if std::mem::replace(&mut self.place, Place::After) == Place::Inside {
            (String::new(), rest)
        } else {
            (rest, String::new())
        }
    }
}

/// Leaves out the oldest turns when a conversation is longer than the model can hold. The system prompt and
/// the last message always stay. Says how many messages were left out.
pub fn fit(messages: &mut Vec<Value>, tools: &[Value], context: Option<u64>) -> usize {
    let Some(context) = context else { return 0 };
    let room = context - context / 5;
    let size = |m: &[Value]| tokens(m.iter().chain(tools).map(crate::llm::chars).sum());
    let mut dropped = 0;
    while size(messages) > room {
        let Some(first) = messages.iter().position(|m| m["role"] != "system") else { break };
        // A tool's result means nothing without the call before it, so they go together.
        let mut end = first + 1;
        while end < messages.len() && messages[end]["role"] == "tool" {
            end += 1;
        }
        if end >= messages.len() {
            break;
        }
        dropped += end - first;
        messages.drain(first..end);
    }
    if dropped > 0 {
        let note = "Earlier messages of this conversation were left out, because they no longer fit.";
        let at = messages.iter().position(|m| m["role"] != "system").unwrap_or(0);
        match messages.first_mut().filter(|m| m["role"] == "system" && m["content"].is_string()) {
            Some(system) => system["content"] = json!(format!("{}\n\n{note}", system["content"].as_str().unwrap_or(""))),
            None => messages.insert(at, json!({"role": "system", "content": note})),
        }
    }
    dropped
}

/// Usage that a tool didn't report, so that limits on tokens still mean something.
pub fn estimate(input: u64, written: usize) -> Usage {
    Usage { input_tokens: input, output_tokens: tokens(written), cached_tokens: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn ids_say_where_a_model_runs() {
        assert_eq!(route("zai-org-glm-5"), Route::Venice);
        assert_eq!(route("local:ollama/hf.co/x/y:Q4"), Route::Local { server: "ollama", model: "hf.co/x/y:Q4" });
        assert_eq!(route("cli:claude"), Route::Cli { tool: "claude", model: None });
        assert_eq!(route("cli:opencode/anthropic/x"), Route::Cli { tool: "opencode", model: Some("anthropic/x") });
        assert_eq!(route("apple:on-device"), Route::Apple);
        assert!(is_free("cli:codex") && !is_free("venice-large"));
    }

    #[test]
    fn servers_must_be_near() {
        let good = check_server(" Studio ", "http://localhost:1234/").unwrap();
        assert_eq!((good.id.as_str(), good.name.as_str(), good.url.as_str()), ("localhost-1234-v1", "Studio", "http://localhost:1234/v1"));
        assert_eq!(check_server("", "http://192.168.1.20:11434/v1/").unwrap().url, "http://192.168.1.20:11434/v1");
        assert!(check_server("x", "http://studio.local:8080").is_ok());
        for bad in [
            "https://api.example.com/v1",
            "http://8.8.8.8:80",
            "http://localhost.evil.example",
            "file:///etc/passwd",
            "http://a:b@localhost:1",
            "localhost:1234",
            "",
        ] {
            assert!(check_server("x", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ollama_gets_enough_context() {
        assert_eq!(context_for(100, None, Some(131_072)), 8192);
        assert_eq!(context_for(12_000, Some(4096), Some(131_072)), 32_768);
        assert_eq!(context_for(500_000, None, Some(131_072)), 65_536);
        assert_eq!(context_for(12_000, None, Some(4096)), 4096);
    }

    #[test]
    fn what_ollama_is_sent_fits_the_context_it_is_given() {
        let model = |context_tokens| Model { dialect: "ollama".into(), context_tokens, ..Model::default() };
        for about in [Some(131_072), Some(8192), Some(4096), None] {
            let turn = json!({"role": "user", "content": "x".repeat(4000)});
            let mut messages = vec![turn; 300];
            assert!(fit(&mut messages, &[], holds(&model(about))) > 0);
            let sent = tokens(messages.iter().map(crate::llm::chars).sum());
            let given = context_for(sent, None, about);
            assert!(sent < given, "{sent} of {given} for {about:?}");
        }
        assert_eq!(holds(&Model { context_tokens: Some(131_072), ..Model::default() }), Some(131_072));
    }

    #[test]
    fn ollama_messages_keep_tools_and_pictures() {
        let call = Call {
            messages: vec![
                json!({"role": "user", "content": [{"type": "text", "text": "hi"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}}]}),
                json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "function": {"name": "look", "arguments": "{\"a\":1}"}}]}),
                json!({"role": "tool", "tool_call_id": "c1", "content": "done"}),
            ],
            temperature: Some(0.5),
            ..Call::default()
        };
        let body = ollama_body(&call, "m", None, None);
        assert_eq!(body["messages"][0], json!({"role": "user", "content": "hi", "images": ["QUJD"]}));
        assert_eq!(body["messages"][1]["tool_calls"][0]["function"], json!({"name": "look", "arguments": {"a": 1}}));
        assert_eq!(body["messages"][2]["tool_name"], "look");
        assert_eq!(body["options"]["temperature"], 0.5);
        let (chunk, done) =
            from_ollama(r#"{"message":{"content":"x","thinking":"y"},"done":true,"prompt_eval_count":3,"eval_count":4}"#).unwrap();
        assert!(done);
        assert_eq!((&chunk["usage"]["completion_tokens"], &chunk["choices"][0]["delta"]["reasoning"]), (&json!(4), &json!("y")));
        assert!(from_ollama("oops").is_none());
    }

    #[test]
    fn a_transcript_keeps_who_said_what() {
        let (system, prompt) = transcript(&[json!({"role": "system", "content": "Be brief."}), json!({"role": "user", "content": "Hi"})]);
        assert_eq!((system.as_str(), prompt.as_str()), ("Be brief.", "Hi"));
        let (_, prompt) = transcript(&[
            json!({"role": "user", "content": "A"}),
            json!({"role": "assistant", "content": "B"}),
            json!({"role": "user", "content": "C"}),
        ]);
        assert!(prompt.ends_with("[Person]\nA\n\n[You]\nB\n\n[Person]\nC"));
    }

    #[test]
    fn long_conversations_lose_their_oldest_turns_first() {
        let long = "x".repeat(4000);
        let mut messages = vec![
            json!({"role": "system", "content": "Rules"}),
            json!({"role": "user", "content": long}),
            json!({"role": "assistant", "content": "", "tool_calls": []}),
            json!({"role": "tool", "content": long}),
            json!({"role": "user", "content": "last"}),
        ];
        assert_eq!(fit(&mut messages.clone(), &[], None), 0);
        assert_eq!(fit(&mut messages, &[], Some(500)), 3);
        assert_eq!(messages.len(), 2);
        assert!(messages[0]["content"].as_str().unwrap().starts_with("Rules\n\nEarlier"));
        assert_eq!(messages[1]["content"], "last");
        // One message that is too long by itself is still sent, so that the server can say so.
        let mut one = vec![json!({"role": "user", "content": long})];
        assert_eq!((fit(&mut one, &[], Some(100)), one.len()), (0, 1));
    }

    proptest! {
        #[test]
        fn thinking_is_split_the_same_however_it_arrives(cuts in proptest::collection::vec(1usize..9, 0..40), think in "[a-zé<]{0,30}", say in "[a-z日 ]{0,30}") {
            let whole = format!("<think>{think}</think>{say}");
            let (mut thinks, mut said, mut thought) = (Thinks::default(), String::new(), String::new());
            let chars: Vec<char> = whole.chars().collect();
            let (mut at, mut cuts) = (0, cuts.into_iter());
            while at < chars.len() {
                let end = (at + cuts.next().unwrap_or(5)).min(chars.len());
                let (a, b) = thinks.push(&chars[at..end].iter().collect::<String>());
                said.push_str(&a);
                thought.push_str(&b);
                at = end;
            }
            let (a, b) = thinks.finish();
            prop_assert_eq!(thought + &b, think);
            prop_assert_eq!((said + &a).trim_start().to_owned(), say.trim_start().to_owned());
        }

        #[test]
        fn text_without_tags_is_untouched(text in "[a-z<> ]{0,40}") {
            prop_assume!(!text.trim_start().starts_with("<think>"));
            let mut thinks = Thinks::default();
            let mut out = String::new();
            for c in text.chars() {
                out.push_str(&thinks.push(&c.to_string()).0);
            }
            out.push_str(&thinks.finish().0);
            prop_assert_eq!(out, text);
        }
    }
}
