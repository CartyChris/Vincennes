//! Lets the person's other programs use Vincennes: any tool that speaks OpenAI's chat shape, and any
//! that speaks MCP, such as Claude Code, Codex, Gemini CLI or an editor.
//!
//! It is off until the person turns it on. It answers on 127.0.0.1 with a token, and everything asked
//! through it counts against the same daily limit. Nothing here reaches files or runs commands.

use crate::boost::Boost;
use crate::engine::{LimitsIn, Origin, Spec, Status};
use crate::engines;
use crate::error::{Code, CoreError, Result};
use crate::httpd::{self, Request, Responder};
use crate::llm::{self, Call, Reply};
use crate::textools;
use crate::util::{cap, clean, lock, new_id, random};
use crate::Inner;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const TOKEN: &str = "gateway_token";
/// "VENI" on a phone. Another free port is taken if it is in use.
pub const PORT: u16 = 18364;
const BOOSTED: &str = "+boost";
const MODERN: &str = "2026-07-28";
const LEGACY: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";

/// Where the gateway answers while it is on.
pub struct GatewayInfo {
    pub url: String,
    pub token: String,
    pub stop: CancellationToken,
}

fn secret() -> Result<String> {
    Ok(random::<32>()?.iter().map(|b| format!("{b:02x}")).collect())
}

impl Inner {
    /// Starts or stops the gateway so that it matches the setting.
    pub async fn sync_gateway(self: &Arc<Self>) -> Result<Value> {
        let wanted = lock(&self.settings).gateway;
        let running = lock(&self.gateway).is_some();
        if wanted && !running {
            let token = match self.store.get::<String>(TOKEN)? {
                Some(token) => token,
                None => {
                    let token = secret()?;
                    self.store.set(TOKEN, &token)?;
                    token
                }
            };
            let taken = |_| CoreError::internal("Vincennes couldn't open a port for your other programs.");
            let listener = httpd::bind(if self.practice { 0 } else { self.gateway_port }).await.map_err(taken)?;
            let port = listener.local_addr().map_err(taken)?.port();
            let stop = self.quit.child_token();
            {
                let mut gateway = lock(&self.gateway);
                if gateway.is_some() {
                    return Ok(self.gateway_status_of(gateway.as_ref()));
                }
                *gateway = Some(GatewayInfo { url: format!("http://127.0.0.1:{port}"), token: token.clone(), stop: stop.clone() });
            }
            // A weak hold, so that an open port doesn't keep the core alive.
            let me = Arc::downgrade(self);
            self.spawn(httpd::serve(listener, token, stop, move |request, to| {
                let me = me.clone();
                async move {
                    if let Some(inner) = me.upgrade() {
                        inner.gateway_answer(request, to).await;
                    }
                }
            }));
        } else if !wanted && running {
            if let Some(info) = lock(&self.gateway).take() {
                info.stop.cancel();
            }
        }
        self.share_gateway().await;
        Ok(self.gateway_status())
    }

    pub fn gateway_status(&self) -> Value {
        self.gateway_status_of(lock(&self.gateway).as_ref())
    }

    fn gateway_status_of(&self, info: Option<&GatewayInfo>) -> Value {
        match info {
            Some(g) => {
                json!({"on": true, "url": g.url, "openai_url": format!("{}/v1", g.url), "mcp_url": format!("{}/mcp", g.url), "token": g.token})
            }
            None => json!({"on": false}),
        }
    }

    /// A new token. Programs that hold the old one stop working.
    pub async fn renew_gateway(self: &Arc<Self>) -> Result<Value> {
        self.store.set(TOKEN, &secret()?)?;
        if let Some(info) = lock(&self.gateway).take() {
            info.stop.cancel();
        }
        // The old listener needs a moment to let go of the port.
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        self.sync_gateway().await
    }

    async fn gateway_answer(self: &Arc<Self>, request: Request, to: Responder) {
        // Whoever asked may hang up at any time, and there is nobody else to tell.
        let _ = match (request.method.as_str(), request.path.trim_end_matches('/')) {
            ("GET", "/v1/models") => to.json(200, &self.gateway_models()).await,
            ("POST", "/v1/chat/completions") => self.gateway_chat(request, to).await,
            ("POST", "/mcp") => self.gateway_mcp(request, to).await,
            (_, "/mcp" | "/v1/chat/completions" | "/v1/models") => to.problem(405, "That method isn't used here.").await,
            _ => to.problem(404, "There is nothing at this address. Use /v1/models, /v1/chat/completions or /mcp.").await,
        };
    }

    fn gateway_models(&self) -> Value {
        let mut data = Vec::new();
        for m in self.all_models().iter().filter(|m| m.kind == "text" && !m.offline) {
            let owner = if m.source.is_empty() { "venice" } else { &m.source };
            data.push(
                json!({"id": m.id, "object": "model", "created": 0, "owned_by": owner, "name": m.name, "context_length": m.context_tokens}),
            );
            data.push(json!({"id": format!("{}{BOOSTED}", m.id), "object": "model", "created": 0, "owned_by": owner, "name": format!("{} with boost", m.name), "context_length": m.context_tokens}));
        }
        json!({"object": "list", "data": data})
    }

    /// The model for a name from outside, and whether to boost it.
    fn gateway_model(&self, wanted: Option<&str>) -> Result<(String, bool)> {
        let wanted = wanted.map(str::trim).unwrap_or("");
        let (name, boosted) = wanted.strip_suffix(BOOSTED).map_or((wanted, false), |n| (n, true));
        if matches!(name, "" | "default" | "vincennes") {
            return Ok((self.pick_model(None)?, boosted));
        }
        if self.model(name).is_none() && !self.models_known_as(name) {
            return Err(CoreError::new(Code::ModelNotFound, format!("There is no model named {}.", clean(name, 120)))
                .hint("Ask /v1/models for the list."));
        }
        Ok((name.to_owned(), boosted))
    }

    /// Before the first list has arrived, a Venice name can't be checked, so it is let through.
    fn models_known_as(&self, name: &str) -> bool {
        !engines::is_free(name) && lock(&self.models).is_empty()
    }

    fn gateway_call(&self, body: &Value) -> Result<(Call, Vec<String>, bool)> {
        let messages =
            body["messages"].as_array().filter(|m| !m.is_empty()).ok_or_else(|| CoreError::invalid("\"messages\" is missing."))?;
        let (model, boosted) = self.gateway_model(body["model"].as_str())?;
        let tools: Vec<Value> = body["tools"].as_array().cloned().unwrap_or_default();
        let names: Vec<String> = tools.iter().filter_map(|t| t["function"]["name"].as_str().map(str::to_owned)).collect();
        let mut messages: Vec<Value> = messages
            .iter()
            .map(|m| {
                let mut m = m.clone();
                if m["role"] == "developer" {
                    m["role"] = json!("system");
                }
                m
            })
            .collect();
        let native = tools.is_empty() || self.calls_tools(&model);
        let mut extra = Vec::new();
        if boosted {
            let asked = messages.iter().rev().find(|m| m["role"] == "user").map(vincennes_text).unwrap_or_default();
            let boost = Boost { on: true, ..lock(&self.settings).boost.clone() };
            extra.push(self.layers(&asked, &boost, self.layer_room(&model))?.system);
        }
        if !native {
            messages = textools::plain(&messages);
            extra.push(textools::instructions(&tools, false));
        }
        extra.retain(|e| !e.is_empty());
        if !extra.is_empty() {
            let extra = extra.join("\n\n");
            match messages.first_mut().filter(|m| m["role"] == "system") {
                Some(first) => first["content"] = json!(format!("{extra}\n\n{}", vincennes_text(first))),
                None => messages.insert(0, json!({"role": "system", "content": extra})),
            }
        }
        let call = Call {
            model,
            messages,
            tools: if native { tools } else { Vec::new() },
            temperature: body["temperature"].as_f64(),
            max_output: body["max_completion_tokens"].as_u64().or(body["max_tokens"].as_u64()).filter(|n| *n > 0),
            reasoning_effort: body["reasoning_effort"].as_str().map(|e| clean(e, 20)),
            ..Call::default()
        };
        self.ready_to_ask([call.model.as_str()])?;
        Ok((call, if native { Vec::new() } else { names }, body["stream"] == true))
    }

    async fn gateway_chat(self: &Arc<Self>, request: Request, mut to: Responder) -> std::io::Result<()> {
        let Some(body) = request.json() else { return to.problem(400, "The body isn't valid JSON.").await };
        let (call, by_text, streams) = match self.gateway_call(&body) {
            Ok(ready) => ready,
            Err(e) => return to.json(status_of(e.code), &problem(&e)).await,
        };
        let id = format!("chatcmpl-{}", new_id().unwrap_or_default());
        let created = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let cancel = self.quit.child_token();
        let _stops_with_us = cancel.clone().drop_guard();
        let (send, mut pieces) = mpsc::unbounded_channel::<(String, String)>();
        let mut on_delta = move |text: &str, reasoning: &str| drop(send.send((text.to_owned(), reasoning.to_owned())));
        let work = llm::ask(self, &call, None, &cancel, &mut on_delta);
        tokio::pin!(work);

        if !streams {
            let (mut reply, result) = tokio::select! {
                done = &mut work => done,
                _ = to.gone() => return Ok(()),
            };
            if let Err(e) = result {
                return to.json(status_of(e.code), &problem(&e)).await;
            }
            take_text_calls(&mut reply, &by_text);
            let mut message = json!({"role": "assistant", "content": reply.text});
            if !reply.reasoning.is_empty() {
                message["reasoning_content"] = json!(reply.reasoning);
            }
            if !reply.tool_calls.is_empty() {
                message["tool_calls"] = calls_out(&reply);
            }
            let answer = json!({"id": id, "object": "chat.completion", "created": created, "model": call.model,
                "choices": [{"index": 0, "message": message, "finish_reason": finish_of(&reply)}], "usage": usage_out(&reply)});
            return to.json(200, &answer).await;
        }

        // Nothing is promised before the first words, so that an error can still be an error.
        let first = tokio::select! {
            biased;
            Some(piece) = pieces.recv() => Ok(piece),
            done = &mut work => Err(done),
            _ = to.gone() => return Ok(()),
        };
        if let Err((_, Err(e))) = &first {
            return to.json(status_of(e.code), &problem(e)).await;
        }
        let chunk = |delta: Value, finish: Value| {
            json!({"id": id, "object": "chat.completion.chunk", "created": created, "model": call.model,
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
        };
        // A tool call written as text can only be told apart once it is complete.
        let hold = !by_text.is_empty();
        let piece_out = |(text, reasoning): (String, String)| {
            let mut delta = json!({});
            if !text.is_empty() && !hold {
                delta["content"] = json!(text);
            }
            if !reasoning.is_empty() {
                delta["reasoning_content"] = json!(reasoning);
            }
            chunk(delta, Value::Null)
        };
        let mut events = to.events().await?;
        events.event(&chunk(json!({"role": "assistant", "content": ""}), Value::Null)).await?;
        let (mut reply, result) = match first {
            Err(done) => done,
            Ok(piece) => {
                events.event(&piece_out(piece)).await?;
                loop {
                    tokio::select! {
                        biased;
                        Some(piece) = pieces.recv() => events.event(&piece_out(piece)).await?,
                        done = &mut work => break done,
                        _ = events.gone() => return Ok(()),
                    }
                }
            }
        };
        while let Ok(piece) = pieces.try_recv() {
            events.event(&piece_out(piece)).await?;
        }
        if let Err(e) = result {
            events.event(&problem(&e)).await?;
            return events.end().await;
        }
        take_text_calls(&mut reply, &by_text);
        if hold && !reply.text.is_empty() {
            events.event(&chunk(json!({"content": reply.text}), Value::Null)).await?;
        }
        if !reply.tool_calls.is_empty() {
            events.event(&chunk(json!({"tool_calls": calls_out(&reply)}), Value::Null)).await?;
        }
        events.event(&chunk(json!({}), json!(finish_of(&reply)))).await?;
        let usage = json!({"id": id, "object": "chat.completion.chunk", "created": created, "model": call.model, "choices": [], "usage": usage_out(&reply)});
        events.event(&usage).await?;
        events.raw("data: [DONE]\n\n").await?;
        events.end().await
    }

    // MCP --------------------------------------------------------------------------------------------------------

    async fn gateway_mcp(self: &Arc<Self>, request: Request, mut to: Responder) -> std::io::Result<()> {
        let Some(message) = request.json().filter(Value::is_object) else {
            return to
                .json(400, &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "That isn't one JSON-RPC message."}}))
                .await;
        };
        let asked = message["params"]["_meta"][VERSION_KEY].as_str();
        if let (Some(header), Some(asked)) = (request.header("mcp-protocol-version"), asked) {
            if header != asked {
                let error = json!({"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32020, "message": "The protocol version in the header and in the message differ."}});
                return to.json(400, &error).await;
            }
        }
        let modern = asked.is_some();
        let cancel = self.quit.child_token();
        let _stops_with_us = cancel.clone().drop_guard();
        let answer = tokio::select! {
            answer = self.mcp(&message, &cancel) => answer,
            _ = to.gone() => return Ok(()),
        };
        match answer {
            None => to.send(202, "application/json", b"").await,
            Some(answer) => {
                let status = match answer["error"]["code"].as_i64() {
                    Some(-32022 | -32600) => 400,
                    Some(-32601) if modern => 404,
                    _ => 200,
                };
                to.json(status, &answer).await
            }
        }
    }

    /// Answers one MCP message, from the newest version of the protocol back to the first ones.
    /// Nothing comes back for a notification.
    pub async fn mcp(self: &Arc<Self>, message: &Value, cancel: &CancellationToken) -> Option<Value> {
        let id = message.get("id").filter(|id| id.is_string() || id.is_number())?.clone();
        let error = |code: i64, text: &str, data: Value| {
            let mut e = json!({"code": code, "message": text});
            if !data.is_null() {
                e["data"] = data;
            }
            Some(json!({"jsonrpc": "2.0", "id": id, "error": e}))
        };
        let Some(method) = message["method"].as_str() else { return error(-32600, "The method is missing.", Value::Null) };
        let params = &message["params"];
        let asked = params["_meta"][VERSION_KEY].as_str();
        if let Some(version) = asked.filter(|v| *v != MODERN) {
            return error(-32022, "This protocol version isn't supported.", json!({"supported": [MODERN], "requested": version}));
        }
        let me = json!({"name": "vincennes", "title": "Vincennes", "version": env!("CARGO_PKG_VERSION")});
        let mut result = match method {
            "server/discover" => {
                json!({"supportedVersions": [MODERN], "capabilities": {"tools": {}}, "instructions": ABOUT, "ttlMs": 60_000, "cacheScope": "private"})
            }
            "initialize" => {
                let wanted = params["protocolVersion"].as_str().unwrap_or("");
                let version = LEGACY.iter().find(|v| **v == wanted).unwrap_or(&LEGACY[0]);
                json!({"protocolVersion": version, "capabilities": {"tools": {}}, "serverInfo": me, "instructions": ABOUT})
            }
            "ping" => json!({}),
            "tools/list" => json!({"tools": mcp_tools(), "ttlMs": 60_000, "cacheScope": "private"}),
            "tools/call" => {
                let args = if params["arguments"].is_object() { params["arguments"].clone() } else { json!({}) };
                let name = params["name"].as_str().unwrap_or("");
                if !mcp_tools().iter().any(|t| t["name"] == name) {
                    return error(-32602, "There is no tool with that name.", Value::Null);
                }
                match llm::or_cancel(cancel, self.mcp_call(name, &args, cancel)).await {
                    Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
                    Err(e) => json!({"content": [{"type": "text", "text": full_text(&e)}], "isError": true}),
                }
            }
            _ => return error(-32601, "There is no such method here.", Value::Null),
        };
        if asked.is_some() {
            result["resultType"] = json!("complete");
            result["_meta"] = json!({"io.modelcontextprotocol/serverInfo": me});
        }
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    async fn mcp_call(self: &Arc<Self>, name: &str, args: &Value, cancel: &CancellationToken) -> Result<String> {
        let text = |key: &str| args[key].as_str().map(str::trim).filter(|s| !s.is_empty());
        let need = |key: &str| text(key).map(str::to_owned).ok_or_else(|| CoreError::invalid(format!("\"{key}\" is missing.")));
        let boost = Boost { on: args["boost"] != false, ..lock(&self.settings).boost.clone() };
        match name {
            "list_models" => {
                let lines: Vec<String> = self
                    .all_models()
                    .iter()
                    .filter(|m| m.kind == "text" && !m.offline)
                    .map(|m| {
                        let place = if m.source.is_empty() { "Venice" } else { &m.source };
                        let price =
                            m.output_usd_per_m.filter(|p| *p > 0.0).map_or(String::new(), |p| format!(", ${p} per million tokens written"));
                        format!("{} ({}, {place}{price})", m.id, m.name)
                    })
                    .collect();
                Ok(if lines.is_empty() {
                    "No models yet. Add a Venice key or start a local server, then refresh the models in Vincennes.".into()
                } else {
                    lines.join("\n")
                })
            }
            "ask_model" => {
                let question = need("question")?;
                let (model, _) = self.gateway_model(text("model"))?;
                self.ready_to_ask([model.as_str()])?;
                let (system, _) = self.boosted_system(text("system"), &question, &boost, &model)?;
                let mut messages: Vec<Value> = system.into_iter().map(|s| json!({"role": "system", "content": s})).collect();
                messages.push(json!({"role": "user", "content": question}));
                let (reply, result) = llm::ask(self, &Call { model, messages, ..Call::default() }, None, cancel, &mut |_, _| {}).await;
                result.map(|()| reply.text)
            }
            "fuse_answers" => {
                let prompt = need("question")?;
                let mut models = Vec::new();
                for m in args["models"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    models.push(self.gateway_model(Some(m))?.0);
                }
                let lead_model = self.gateway_model(text("lead_model").or(models.first().map(String::as_str)))?.0;
                if models.len() < 2 {
                    let one = models.pop().unwrap_or_else(|| lead_model.clone());
                    let other = self.second_opinion(None, std::slice::from_ref(&one)).map_or_else(|| one.clone(), |m| m.id);
                    models = vec![one.clone(), other, one];
                }
                self.finished(Spec::Fuse { prompt, system: None, models, lead_model, boost, limits: None }, cancel).await
            }
            "refine_answer" => {
                let spec = Spec::Refine {
                    prompt: need("question")?,
                    system: None,
                    answer: text("answer").map(str::to_owned),
                    model: self.gateway_model(text("model"))?.0,
                    critic_model: text("critic_model").map(|m| self.gateway_model(Some(m)).map(|(m, _)| m)).transpose()?,
                    rounds: args["rounds"].as_u64().map(|n| n.clamp(1, 5) as u32),
                    boost,
                    limits: None::<LimitsIn>,
                };
                self.finished(spec, cancel).await
            }
            "check_answer" => {
                let found = self.quick_check(&need("answer")?);
                let list: Vec<String> = found["findings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|f| format!("- {}", f["title"].as_str().unwrap_or("")))
                    .collect();
                Ok(if list.is_empty() {
                    "No certain fault was found. This doesn't check whether it is true.".into()
                } else {
                    list.join("\n")
                })
            }
            "boost_prompt" => Ok(self.compose(&need("text")?, &boost)?["text"].as_str().unwrap_or("").to_owned()),
            "recall" => {
                let found = self.recall(&need("query")?, 20)?;
                Ok(if found.is_empty() {
                    "Nothing is remembered about this.".into()
                } else {
                    found.iter().map(|m| format!("- {}", m.text)).collect::<Vec<_>>().join("\n")
                })
            }
            "search_documents" => {
                let found = self.look_up(&need("query")?, &[], 14_000)?;
                Ok(if found.is_empty() {
                    "No passage matches. Try other words.".into()
                } else {
                    found.iter().map(|p| format!("[{}, {}]\n{}", p.title, p.path, p.text)).collect::<Vec<_>>().join("\n\n")
                })
            }
            _ => Err(CoreError::invalid("There is no tool with that name.")),
        }
    }

    /// Runs something to its end and gives its result. It shows up among the person's runs.
    async fn finished(self: &Arc<Self>, spec: Spec, cancel: &CancellationToken) -> Result<String> {
        let run = self.start_run(spec, Origin::Person, None)?;
        let guard = run.cancel.clone().drop_guard();
        llm::or_cancel(cancel, async {
            run.ended.cancelled().await;
            Ok(())
        })
        .await?;
        guard.disarm();
        let run = run.snapshot();
        match (run.status, run.result) {
            (Status::Done, Some(text)) => Ok(text),
            (_, Some(text)) if !text.is_empty() => Ok(format!("{text}\n\n(Stopped early: {})", run.reason.unwrap_or_default())),
            _ => Err(CoreError::new(Code::Upstream, run.reason.unwrap_or_else(|| "The run ended without a result.".into()))),
        }
    }
}

const ABOUT: &str = "Vincennes gives you the person's other models (Venice, local ones and their command-line tools), their saved memory and their reference documents. Use ask_model for a second opinion, fuse_answers when a question matters and models may disagree, and refine_answer to have an answer criticised and improved.";

fn mcp_tools() -> Vec<Value> {
    let text = |about: &str| json!({"type": "string", "description": about});
    let boost =
        json!({"type": "boolean", "description": "Add the person's saved standards, skills, memory and documents. On if left out."});
    let tool = |name: &str, title: &str, about: &str, properties: Value, required: &[&str], outside: bool| {
        json!({"name": name, "title": title, "description": about,
            "inputSchema": {"type": "object", "properties": properties, "required": required, "additionalProperties": false},
            "annotations": {"readOnlyHint": true, "openWorldHint": outside}})
    };
    vec![
        tool("list_models", "List models", "List every model that Vincennes can ask: Venice's, local ones and command-line tools.", json!({}), &[], false),
        tool("ask_model", "Ask a model", "Ask one model a question and get its answer. It may cost the person a little, within their daily limit.",
            json!({"question": text("Everything the model needs to know."), "model": text("An id from list_models. The person's default if left out."), "system": text("Instructions for the model."), "boost": boost}), &["question"], true),
        tool("fuse_answers", "Fuse several answers", "Ask two to six models the same question from different angles, then have a lead compare them and write one answer. Slower and better for questions that matter.",
            json!({"question": text("The whole question."), "models": {"type": "array", "items": {"type": "string"}, "description": "Ids from list_models. Chosen for you if left out."}, "lead_model": text("Who writes the final answer."), "boost": boost}), &["question"], true),
        tool("refine_answer", "Refine an answer", "Have an answer checked and criticised, then rewritten. Give an existing answer to improve it, or leave it out to start fresh.",
            json!({"question": text("The request that the answer is for."), "answer": text("The answer to improve."), "model": text("Who writes."), "critic_model": text("Who criticises."), "rounds": {"type": "integer", "minimum": 1, "maximum": 5}, "boost": boost}), &["question"], true),
        tool("check_answer", "Check an answer by rule", "Look for certain faults without any model: cut-off code, invalid JSON, wrong sums, parts left out. Free and instant.",
            json!({"answer": text("The answer to check.")}), &["answer"], false),
        tool("boost_prompt", "Boost a prompt", "Return a prompt with the person's standards, fitting methods, memory and reference passages written into it.",
            json!({"text": text("The prompt.")}), &["text"], false),
        tool("recall", "Look in memory", "Look up what Vincennes remembers about the person and their work.", json!({"query": text("What to look for.")}), &["query"], false),
        tool("search_documents", "Search documents", "Search the person's reference documents in Vincennes and return the closest passages.", json!({"query": text("Words the passage is likely to hold.")}), &["query"], false),
    ]
}

/// A message's text, whatever shape its content has.
fn vincennes_text(m: &Value) -> String {
    match &m["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn take_text_calls(reply: &mut Reply, names: &[String]) {
    if !names.is_empty() {
        let (said, calls) = textools::calls(&reply.text, names);
        if !calls.is_empty() {
            (reply.text, reply.tool_calls) = (said, calls);
        }
    }
}

fn calls_out(reply: &Reply) -> Value {
    // Ids have to differ between turns, because the caller sends them all back.
    let mark = new_id().unwrap_or_default();
    reply
        .tool_calls
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let id = if c.id.starts_with("text_") || c.id.is_empty() { format!("call_{mark}_{i}") } else { c.id.clone() };
            json!({"index": i, "id": id, "type": "function", "function": {"name": c.name, "arguments": c.arguments}})
        })
        .collect()
}

fn finish_of(reply: &Reply) -> &str {
    if reply.tool_calls.is_empty() {
        reply.finished().unwrap_or("stop")
    } else {
        "tool_calls"
    }
}

fn usage_out(reply: &Reply) -> Value {
    let u = reply.usage;
    json!({"prompt_tokens": u.input_tokens, "completion_tokens": u.output_tokens, "total_tokens": u.input_tokens + u.output_tokens})
}

fn full_text(e: &CoreError) -> String {
    match &e.hint {
        Some(hint) => format!("{} {hint}", e.message),
        None => e.message.clone(),
    }
}

fn problem(e: &CoreError) -> Value {
    json!({"error": {"message": cap(&full_text(e), 1000), "type": "vincennes_error", "code": e.code}})
}

fn status_of(code: Code) -> u16 {
    match code {
        Code::Invalid | Code::BadRequest => 400,
        Code::NoKey | Code::Unauthorized => 401,
        Code::NotFound | Code::ModelNotFound => 404,
        Code::Limit => 429,
        _ => 502,
    }
}
