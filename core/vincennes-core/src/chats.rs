//! Chats: what they hold, and sending them.

use crate::artifacts;
use crate::boost::{Boost, Used};
use crate::engine::{Opening, Origin, Spec};
use crate::error::{Code, CoreError, Result};
use crate::llm::{self, Call, Citation, Usage};
use crate::settings::WebSearch;
use crate::tools::Tool;
use crate::util::{cap, clean, lock, new_id, now};
use crate::Inner;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

const NEW_TITLE: &str = "New chat";
const MAX_ATTACHED: usize = 20 * 1024 * 1024;
const MAX_ARTIFACTS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Streaming,
    Done,
    Stopped,
    Failed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Streaming => "streaming",
            Self::Done => "done",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ChatOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    pub web_search: WebSearch,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub character_slug: Option<String>,
    pub boost: Boost,
    /// Tools for this chat. With any, an agent answers and asks before it does something.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    pub bytes: usize,
}

pub struct FileData {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub role: String,
    pub text: String,
    pub reasoning: String,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub citations: Vec<Citation>,
    pub attachments: Vec<Attachment>,
    pub artifacts: Vec<String>,
    /// What a boost added to the prompt for this answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<Used>,
    /// The run that used tools for this answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    pub created_at: String,
}

impl Message {
    fn new(role: &str, text: &str, status: Status) -> Result<Self> {
        Ok(Self {
            id: new_id()?,
            role: role.into(),
            text: text.into(),
            reasoning: String::new(),
            status,
            error: None,
            model: None,
            usage: None,
            cost_usd: None,
            citations: Vec::new(),
            attachments: Vec::new(),
            artifacts: Vec::new(),
            used: Vec::new(),
            run: None,
            created_at: now(),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Chat {
    pub id: String,
    pub title: String,
    pub model: Option<String>,
    pub system: Option<String>,
    pub options: ChatOptions,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
    pub messages: Vec<Message>,
}

#[derive(Debug, Serialize)]
pub struct ChatSummary {
    pub id: String,
    pub title: String,
    pub model: Option<String>,
    pub system: Option<String>,
    pub options: ChatOptions,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
    pub preview: String,
}

/// An answer that is still being written.
pub struct Active {
    message: Arc<Mutex<Message>>,
    cancel: CancellationToken,
}

#[derive(Deserialize)]
pub struct FileIn {
    name: String,
    mime: String,
    data_base64: String,
}

#[derive(Deserialize)]
pub struct Create {
    title: Option<String>,
    model: Option<String>,
    system: Option<String>,
    options: Option<ChatOptions>,
}

fn check_options(options: &ChatOptions) -> Result<()> {
    if options.temperature.is_some_and(|t| !(0.0..=2.0).contains(&t)) {
        return Err(CoreError::invalid("The temperature must be between 0 and 2."));
    }
    if options.max_output_tokens == Some(0) {
        return Err(CoreError::invalid("The longest answer must be at least 1 token."));
    }
    Ok(())
}

impl ChatOptions {
    /// The tools that can work: those for files need a folder.
    fn usable_tools(&self) -> Vec<Tool> {
        let folder = self.folder.as_deref().is_some_and(|f| !f.trim().is_empty());
        self.tools.iter().copied().filter(|t| folder || !t.on_disk()).collect()
    }
}

fn some_text(text: Option<String>) -> Option<String> {
    text.filter(|t| !t.trim().is_empty())
}

pub fn decode(raw: &str) -> Result<Vec<u8>> {
    STANDARD.decode(raw.trim()).map_err(|_| CoreError::invalid("That file didn't arrive whole."))
}

fn is_text(mime: &str) -> bool {
    mime.starts_with("text/")
        || ["json", "xml", "javascript", "typescript", "yaml", "toml", "x-sh", "sql"]
            .iter()
            .any(|t| mime.strip_prefix("application/").is_some_and(|m| m.contains(t) && !m.contains("officedocument")))
}

/// One attachment as a part of a chat message.
fn part(file: &FileData) -> Value {
    if file.mime.starts_with("image/") {
        return json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", file.mime, STANDARD.encode(&file.data))}});
    }
    match std::str::from_utf8(&file.data) {
        Ok(text) if is_text(&file.mime) => {
            json!({"type": "text", "text": format!("Attached file: {}\n{}", file.name, artifacts::fenced(&file.name, text))})
        }
        _ => {
            json!({"type": "file", "file": {"filename": file.name, "file_data": format!("data:{};base64,{}", file.mime, STANDARD.encode(&file.data))}})
        }
    }
}

impl Inner {
    pub fn chat_create(&self, args: Create) -> Result<Chat> {
        let options = args.options.unwrap_or_else(|| {
            let settings = lock(&self.settings);
            ChatOptions { web_search: settings.web_search_default, boost: settings.boost.clone(), ..ChatOptions::default() }
        });
        check_options(&options)?;
        let at = now();
        let chat = Chat {
            id: new_id()?,
            title: some_text(args.title).map_or(NEW_TITLE.into(), |t| clean(&t, 200)),
            model: some_text(args.model),
            system: some_text(args.system),
            options,
            pinned: false,
            created_at: at.clone(),
            updated_at: at,
            messages: Vec::new(),
        };
        self.store.put_chat(&chat)?;
        Ok(chat)
    }

    /// The chat as it is this moment, including an answer that is still arriving.
    pub fn chat_get(&self, id: &str) -> Result<Chat> {
        let live = lock(&self.chats).get(id).map(|a| lock(&a.message).clone());
        let mut chat = self.store.chat(id)?;
        if let Some(live) = live {
            if let Some(saved) = chat.messages.iter_mut().find(|m| m.id == live.id && m.status == Status::Streaming) {
                *saved = live;
            }
        }
        Ok(chat)
    }

    /// Absent fields stay; null clears the model or the system prompt.
    pub fn chat_update(&self, id: &str, args: &Value) -> Result<Chat> {
        let mut chat = self.store.chat(id)?;
        let text = |v: &Value| match v {
            Value::Null => Ok(None),
            Value::String(s) => Ok(some_text(Some(s.clone()))),
            _ => Err(CoreError::invalid("That must be text.")),
        };
        if let Some(title) = args.get("title").map(text).transpose()?.flatten() {
            chat.title = clean(&title, 200);
        }
        if let Some(model) = args.get("model") {
            chat.model = text(model)?;
        }
        if let Some(system) = args.get("system") {
            chat.system = text(system)?;
        }
        if let Some(options) = args.get("options") {
            chat.options = serde_json::from_value(options.clone()).map_err(|_| CoreError::invalid("Those chat options aren't valid."))?;
            check_options(&chat.options)?;
        }
        if let Some(pinned) = args.get("pinned").and_then(Value::as_bool) {
            chat.pinned = pinned;
        }
        chat.updated_at = now();
        self.store.put_chat(&chat)?;
        self.chat_get(id)
    }

    pub fn chat_stop(&self, id: &str) {
        if let Some(active) = lock(&self.chats).get(id) {
            active.cancel.cancel();
        }
    }

    pub fn chat_delete(&self, id: &str) -> Result<()> {
        self.chat_stop(id);
        // The runs behind its answers belong to the chat.
        for run in self.store.chat(id)?.messages.into_iter().filter_map(|m| m.run) {
            let _ = self.run_delete(&run);
        }
        self.store.delete_chat(id)
    }

    fn check_free(&self, id: &str) -> Result<()> {
        if lock(&self.chats).contains_key(id) {
            return Err(CoreError::invalid("This chat is still answering. Stop it first, or wait."));
        }
        Ok(())
    }

    pub fn chat_send(self: &Arc<Self>, id: &str, text: &str, files: Vec<FileIn>) -> Result<Value> {
        self.check_free(id)?;
        let mut chat = self.store.chat(id)?;
        if text.trim().is_empty() && files.is_empty() {
            return Err(CoreError::invalid("Write something first."));
        }
        let files = files
            .into_iter()
            .map(|f| {
                Ok(FileData { name: clean(&f.name, 200), mime: clean(&f.mime.to_ascii_lowercase(), 100), data: decode(&f.data_base64)? })
            })
            .collect::<Result<Vec<_>>>()?;
        if files.iter().map(|f| f.data.len()).sum::<usize>() > MAX_ATTACHED {
            return Err(CoreError::invalid("Attachments can be 20 MB together at most."));
        }
        let model = self.pick_model(chat.model.as_deref())?;
        self.ready_to_ask([model.as_str()])?;
        self.check_member(&model, &chat.options.usable_tools())?;
        let mut user = Message::new("user", text, Status::Done)?;
        user.attachments = files.iter().map(|f| Attachment { name: f.name.clone(), mime: f.mime.clone(), bytes: f.data.len() }).collect();
        if chat.title == NEW_TITLE && chat.messages.is_empty() {
            chat.title = Some(clean(text, 60)).filter(|t| !t.is_empty()).unwrap_or_else(|| cap(&files[0].name, 60));
            self.store.put_chat(&chat)?;
        }
        self.store.add_message(id, &user, &files)?;
        chat.messages.push(user.clone());
        let assistant = self.start_answer(chat, model)?;
        Ok(json!({"user": user, "assistant": assistant}))
    }

    pub fn chat_retry(self: &Arc<Self>, id: &str) -> Result<Value> {
        self.check_free(id)?;
        let mut chat = self.store.chat(id)?;
        let old = chat.messages.pop_if(|m| m.role == "assistant");
        let Some(user) = chat.messages.last().filter(|m| m.role == "user").cloned() else {
            return Err(CoreError::invalid("There is nothing to try again."));
        };
        let model = self.pick_model(chat.model.as_deref())?;
        self.ready_to_ask([model.as_str()])?;
        self.check_member(&model, &chat.options.usable_tools())?;
        if let Some(old) = old {
            self.store.delete_message(&old.id)?;
        }
        let assistant = self.start_answer(chat, model)?;
        Ok(json!({"user": user, "assistant": assistant}))
    }

    pub fn chat_branch(&self, id: &str, message: &str) -> Result<Chat> {
        let from = self.store.chat(id)?;
        let end = from.messages.iter().position(|m| m.id == message).ok_or_else(|| CoreError::not_found("message"))?;
        if from.messages[..=end].iter().any(|m| m.status == Status::Streaming) {
            return Err(CoreError::invalid("Wait until this answer is complete."));
        }
        let at = now();
        let chat = Chat {
            id: new_id()?,
            title: cap(&format!("{} (branch)", from.title), 200),
            pinned: false,
            created_at: at.clone(),
            updated_at: at,
            messages: Vec::new(),
            ..from.clone()
        };
        self.store.put_chat(&chat)?;
        for old in &from.messages[..=end] {
            let copy = Message { id: new_id()?, ..old.clone() };
            self.store.add_message(&chat.id, &copy, &self.store.attachments(&old.id)?)?;
        }
        self.store.chat(&chat.id)
    }

    pub fn chat_export(&self, id: &str) -> Result<String> {
        let chat = self.chat_get(id)?;
        let mut out = format!("# {}\n", chat.title);
        if let Some(system) = &chat.system {
            out.push_str(&format!("\n> System prompt: {}\n", system.replace('\n', "\n> ")));
        }
        for m in &chat.messages {
            let who = if m.role == "user" { "You".to_owned() } else { m.model.clone().unwrap_or_else(|| "Venice".into()) };
            out.push_str(&format!("\n## {who}\n\n{}\n", m.text.trim_end()));
            for a in &m.attachments {
                out.push_str(&format!("\n*Attached: {} ({} bytes)*\n", a.name, a.bytes));
            }
            if !m.citations.is_empty() {
                out.push_str("\nSources:\n");
                out.extend(m.citations.iter().map(|c| format!("- [{}]({})\n", c.title.replace(['[', ']'], ""), c.url)));
            }
            if matches!(m.status, Status::Stopped | Status::Failed) {
                out.push_str("\n*This answer is not complete.*\n");
            }
        }
        Ok(out)
    }

    /// The conversation in the API's shape.
    fn chat_messages(&self, chat: &Chat) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        if let Some(system) = &chat.system {
            out.push(json!({"role": "system", "content": system}));
        }
        for m in &chat.messages {
            if m.role == "assistant" {
                if !m.text.is_empty() {
                    out.push(json!({"role": "assistant", "content": m.text}));
                }
            } else if m.attachments.is_empty() {
                out.push(json!({"role": "user", "content": m.text}));
            } else {
                let mut parts = vec![json!({"type": "text", "text": m.text})];
                parts.extend(self.store.attachments(&m.id)?.iter().map(part));
                out.push(json!({"role": "user", "content": parts}));
            }
        }
        Ok(out)
    }

    fn start_answer(self: &Arc<Self>, chat: Chat, model: String) -> Result<Message> {
        let mut message = Message::new("assistant", "", Status::Streaming)?;
        message.model = Some(model.clone());
        let request = chat.messages.iter().rev().find(|m| m.role == "user").map(|m| m.text.clone()).unwrap_or_default();
        if !chat.options.usable_tools().is_empty() {
            return self.start_agent_answer(chat, message, request);
        }
        let mut chat = chat;
        // A character has a voice of its own, which standards for good answers would flatten.
        if chat.options.character_slug.is_none() {
            (chat.system, message.used) = self.boosted_system(chat.system.as_deref(), &request, &chat.options.boost, &model)?;
        }
        let call = Call {
            model,
            messages: self.chat_messages(&chat)?,
            temperature: chat.options.temperature,
            max_output: chat.options.max_output_tokens,
            reasoning_effort: chat.options.reasoning_effort.clone(),
            web_search: chat.options.web_search,
            character: chat.options.character_slug.clone(),
            ..Call::default()
        };
        let (live, cancel) = self.go_live(&chat.id, &message)?;
        let inner = self.clone();
        self.spawn(async move { inner.answer(&chat.id, call, &live, &cancel).await });
        Ok(message)
    }

    fn go_live(&self, chat: &str, message: &Message) -> Result<(Arc<Mutex<Message>>, CancellationToken)> {
        let live = Arc::new(Mutex::new(message.clone()));
        let cancel = self.quit.child_token();
        let mut chats = lock(&self.chats);
        if chats.contains_key(chat) {
            return Err(CoreError::invalid("This chat is still answering. Stop it first, or wait."));
        }
        self.store.add_message(chat, message, &[])?;
        chats.insert(chat.to_owned(), Active { message: live.clone(), cancel: cancel.clone() });
        Ok((live, cancel))
    }

    /// With tools an agent answers. Its steps and questions are in a run that the message names.
    fn start_agent_answer(self: &Arc<Self>, mut chat: Chat, mut message: Message, request: String) -> Result<Message> {
        let system = chat.system.take();
        let (mirror, mut pieces) = tokio::sync::mpsc::unbounded_channel::<(String, String)>();
        let opening = Opening {
            messages: self.chat_messages(&chat)?,
            system,
            temperature: chat.options.temperature,
            max_output: chat.options.max_output_tokens,
            reasoning_effort: chat.options.reasoning_effort.clone(),
            mirror: Some(mirror),
        };
        let folder = chat.options.folder.clone().filter(|f| !f.trim().is_empty());
        let tools = chat.options.usable_tools();
        let spec = Spec::Agent {
            goal: if request.trim().is_empty() { "Answer about the attached files.".into() } else { request },
            model: message.model.clone().unwrap_or_default(),
            tools,
            boost: chat.options.boost.clone(),
            folder,
            limits: None,
        };
        self.check_free(&chat.id)?;
        let run = self.start_run(spec, Origin::Chat, Some(opening))?;
        message.run = Some(run.id.clone());
        let (live, cancel) = match self.go_live(&chat.id, &message) {
            Ok(started) => started,
            Err(e) => {
                run.cancel.cancel();
                return Err(e);
            }
        };
        let (inner, chat) = (self.clone(), chat.id);
        self.spawn(async move {
            let mut writer = inner.writer(&chat, &live);
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled(), if !run.cancel.is_cancelled() => run.cancel.cancel(),
                    Some((text, reasoning)) = pieces.recv() => writer(&text, &reasoning),
                    _ = run.ended.cancelled() => break,
                }
            }
            drop(writer);
            let over = run.snapshot();
            let mut done = lock(&live).clone();
            if let Some(text) = over.result.filter(|t| !t.trim().is_empty()) {
                // The last turn is the answer. What was said between the tools is in the run.
                done.text = text;
            }
            done.artifacts.extend(over.artifact);
            done.usage = Some(Usage { input_tokens: over.usage.input_tokens, output_tokens: over.usage.output_tokens, cached_tokens: 0 });
            done.cost_usd = Some(over.usage.cost_usd);
            use crate::engine::Status as Ran;
            (done.status, done.error) = match over.status {
                Ran::Done => (Status::Done, None),
                Ran::Failed => (Status::Failed, Some(json!(CoreError::new(Code::Upstream, over.reason.unwrap_or_default())))),
                _ if cancel.is_cancelled() => (Status::Stopped, None),
                _ => (Status::Stopped, Some(json!(CoreError::new(Code::Limit, over.reason.unwrap_or_default())))),
            };
            inner.finish_answer(&chat, done);
        });
        Ok(message)
    }

    /// Puts text into a live answer, tells the shell, and saves now and then.
    fn writer<'a>(&'a self, chat: &'a str, live: &'a Mutex<Message>) -> impl FnMut(&str, &str) + Send + 'a {
        let id = lock(live).id.clone();
        let mut saved = Instant::now();
        move |text: &str, reasoning: &str| {
            let mut message = lock(live);
            message.text.push_str(text);
            message.reasoning.push_str(reasoning);
            let mut event = json!({"event": "chat.delta", "chat": chat, "message": id});
            for (key, value) in [("text", text), ("reasoning", reasoning)] {
                if !value.is_empty() {
                    event[key] = json!(value);
                }
            }
            self.bus.emit(event);
            // So that little is lost if the app is killed.
            if saved.elapsed() > Duration::from_secs(1) {
                saved = Instant::now();
                let _ = self.store.save_message(&message);
            }
        }
    }

    async fn answer(&self, chat: &str, call: Call, live: &Mutex<Message>, cancel: &CancellationToken) {
        let mut on_delta = self.writer(chat, live);
        let (reply, result) = llm::ask(self, &call, None, cancel, &mut on_delta).await;

        let mut done = lock(live).clone();
        done.citations = reply.citations;
        if reply.usage != Usage::default() {
            done.usage = Some(reply.usage);
            done.cost_usd = reply.cost;
        }
        (done.status, done.error) = match result {
            Ok(()) => (Status::Done, None),
            Err(e) if e.code == Code::Cancelled => (Status::Stopped, None),
            Err(e) if e.code == Code::Limit => (Status::Stopped, Some(json!(e))),
            Err(e) => (Status::Failed, Some(json!(e))),
        };
        drop(on_delta);
        self.finish_answer(chat, done);
    }

    fn finish_answer(&self, chat: &str, mut done: Message) {
        let deleted = self.store.chat(chat).is_err();
        if !deleted && done.status == Status::Done {
            let source = json!({"type": "chat", "chat": chat, "message": done.id});
            for draft in artifacts::from_text(&done.text).iter().take(MAX_ARTIFACTS) {
                done.artifacts.extend(self.store.create_artifact(draft, &source, "From a chat").map(|a| a.id));
            }
        }
        let _ = self.store.save_message(&done);
        lock(&self.chats).remove(chat);
        if !deleted {
            self.bus.emit(json!({"event": "chat.message", "chat": chat, "message": done}));
        }
    }
}
