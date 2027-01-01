//! The Vincennes core: Venice's official API, orchestration, storage and artifact analysis.
//!
//! The shell talks to it through [`Core::call`] and one event callback, both in JSON. The contract is
//! docs/PROTOCOL.md.

mod artifacts;
mod boost;
mod brain;
mod calc;
mod chats;
mod checks;
mod engine;
mod engines;
pub mod error;
mod events;
mod gateway;
pub mod httpd;
mod improve;
mod inspect;
pub mod labserve;
pub mod link;
mod llm;
mod mactools;
mod media;
mod models;
mod nav;
mod prompts;
mod relay;
mod secrets;
mod settings;
mod sse;
mod store;
#[cfg(test)]
mod tests;
mod textools;
mod tools;
mod transpile;
mod util;
mod venice;

use artifacts::{Draft, Files};
use checks::Verdict;
use error::{Code, CoreError, Result};
use events::Bus;
use labserve::{Kind, LabDoc, LabResponse, LabServer, Network, SCHEME};
use models::Model;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use settings::Settings;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use store::Store;
use tokio::runtime::{Handle, Runtime};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use util::{clean, lock};
use venice::Venice;

const PRACTICE_KEY: &str = "practice-key-not-a-secret";

#[derive(Deserialize)]
struct Config {
    data_dir: PathBuf,
    #[serde(default)]
    practice: bool,
    base_url: Option<String>,
    #[serde(default)]
    memory_secrets: bool,
}

/// State shared by every command and task.
pub(crate) struct Inner {
    practice: bool,
    data_dir: PathBuf,
    store: Store,
    venice: Venice,
    bus: Bus,
    lab: LabServer,
    lab_sessions: Mutex<VecDeque<(String, String, u32)>>,
    lab_waits: Mutex<HashMap<String, engine::Waiting>>,
    lab_patience: Duration,
    settings: Mutex<Settings>,
    models: Mutex<Vec<Model>>,
    /// For servers on this Mac. Venice's client, which holds the key, never talks to them.
    local: reqwest::Client,
    /// Looks at these servers only, and not at the usual addresses. For tests and practice.
    probe_only: Option<Vec<engines::Server>>,
    engine_models: Mutex<Vec<Model>>,
    apple: Mutex<engines::Apple>,
    apple_waits: Mutex<HashMap<String, tokio::sync::mpsc::UnboundedSender<engines::Piece>>>,
    link: Mutex<Option<link::Link>>,
    /// Where the stand-in helper answers, in tests and in Practice mode.
    helper_root: Option<String>,
    gateway: Mutex<Option<gateway::GatewayInfo>>,
    gateway_port: u16,
    chats: Mutex<HashMap<String, chats::Active>>,
    runs: Mutex<HashMap<String, Arc<engine::Handle>>>,
    jobs: Mutex<HashMap<String, CancellationToken>>,
    poll_every: Duration,
    /// Dollars of calls that are streaming now.
    day_live: Mutex<HashMap<u64, f64>>,
    quit: CancellationToken,
    tasks: TaskTracker,
    handle: Handle,
}

impl Inner {
    fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        self.tasks.spawn_on(work, &self.handle);
    }

    fn model(&self, id: &str) -> Option<Model> {
        let known = lock(if engines::is_free(id) { &self.engine_models } else { &self.models });
        known.iter().find(|m| m.id == id).cloned()
    }

    fn model_name(&self, id: &str) -> String {
        self.model(id).map_or_else(|| clean(id, 120), |m| m.name)
    }

    /// Venice's own default for a kind, or the first one that is online.
    fn default_model(&self, kind: &str) -> Option<Model> {
        let models = lock(&self.models);
        let usable = || models.iter().filter(|m| m.kind == kind && !m.offline);
        usable().find(|m| m.has_trait("default")).or_else(|| usable().next()).cloned()
    }

    fn pick_model(&self, wanted: Option<&str>) -> Result<String> {
        let chosen = wanted.map(str::to_owned).or_else(|| lock(&self.settings).default_model.clone());
        let chosen = chosen.or_else(|| {
            // Without a key only a model on this Mac can answer.
            let local = || self.all_models().into_iter().find(|m| engines::is_free(&m.id) && m.kind == "text").map(|m| m.id);
            let venice = || self.default_model("text").map(|m| m.id);
            if self.venice.has_key().unwrap_or(false) {
                venice()
            } else {
                local().or_else(venice)
            }
        });
        chosen.ok_or_else(|| CoreError::invalid("Pick a model first."))
    }

    /// Fails early, before anything is saved, when a model can't be asked at all.
    fn ready_to_ask<'a>(&self, models: impl IntoIterator<Item = &'a str>) -> Result<()> {
        // Models on this Mac need neither Venice's key nor its budget.
        if !models.into_iter().any(|m| !m.is_empty() && !engines::is_free(m)) {
            return Ok(());
        }
        if !self.venice.has_key()? {
            return Err(
                CoreError::new(Code::NoKey, "Add your Venice API key first.").hint("Create one under Settings, API on Venice's site.")
            );
        }
        self.check_day(0.0)
    }

    async fn refresh_models(&self) -> Result<Value> {
        let list = models::parse_list(&self.venice.get("/models?type=all").await?);
        if list.is_empty() {
            return Err(CoreError::new(Code::Upstream, "Venice sent an empty model list."));
        }
        self.store.set("models", &list)?;
        *lock(&self.models) = list;
        // Those on this Mac too, because this takes the place of the whole list.
        Ok(json!(self.all_models()))
    }

    async fn account(&self) -> Result<Value> {
        let v = self.venice.get("/api_keys/rate_limits").await?;
        let found = [&v["data"]["balances"], &v["balances"]].into_iter().find_map(Value::as_object);
        // Only named numbers, so that nothing else in the answer is passed on.
        let balances: serde_json::Map<String, Value> = found
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((clean(k, 40), json!(v.as_f64().or_else(|| v.as_str()?.parse().ok())?))))
            .take(20)
            .collect();
        Ok(json!({"ok": true, "detail": if balances.is_empty() { Value::Null } else { json!(balances) }}))
    }

    async fn characters(&self, query: &str, limit: u32) -> Result<Value> {
        let path = {
            let mut path = url::form_urlencoded::Serializer::new(String::new());
            if !query.trim().is_empty() {
                path.append_pair("search", &util::cap(query.trim(), 190));
            }
            path.append_pair("limit", &limit.clamp(1, 100).to_string()).finish()
        };
        let v = self.venice.get(&format!("/characters?{path}")).await?;
        let list = [&v["data"], &v["characters"]].into_iter().find_map(Value::as_array);
        let text = |c: &Value, key: &str, max| clean(c[key].as_str().unwrap_or(""), max);
        Ok(list
            .into_iter()
            .flatten()
            .filter(|c| c["slug"].is_string())
            .map(|c| {
                let tags: Vec<String> = c["tags"].as_array().into_iter().flatten().filter_map(|t| Some(clean(t.as_str()?, 60))).collect();
                json!({"slug": text(c, "slug", 200), "name": text(c, "name", 200), "description": text(c, "description", 1000), "tags": tags})
            })
            .collect())
    }

    fn lab_open(&self, id: &str, version: Option<u32>, network: Option<Network>) -> Result<Value> {
        let artifact = self.store.artifact(id)?;
        let (number, files) = self.store.files(id, version)?;
        let network = network.unwrap_or(lock(&self.settings).lab_network);
        // An older version may start with another file than the current one.
        let (kind, entry) = if files.contains_key(&artifact.entry) {
            (artifact.kind, artifact.entry)
        } else {
            artifacts::guess_entry(&files).ok_or_else(|| CoreError::invalid("This version has no files."))?
        };
        let cdn_hosts = if network == Network::Cdn { labserve::CDN_HOSTS } else { &[] };
        let session = self.lab.open(LabDoc { title: artifact.title, kind, entry, files, network })?;
        let mut sessions = lock(&self.lab_sessions);
        sessions.push_back((session.clone(), id.to_owned(), number));
        // The server itself keeps no more than this.
        while sessions.len() > 64 {
            sessions.pop_front();
        }
        Ok(json!({"session": session, "url": format!("{SCHEME}://{session}/"), "network": network, "cdn_hosts": cdn_hosts}))
    }

    fn lab_report(&self, session: &str, raw: &Value) -> Result<Verdict> {
        let found = lock(&self.lab_sessions).iter().find(|(s, ..)| s == session).cloned();
        let (_, artifact, version) = found.ok_or_else(|| CoreError::new(Code::NotFound, "This Lab session is closed."))?;
        let verdict = checks::judge(raw);
        self.store.set_report(&artifact, version, &verdict)?;
        Ok(verdict)
    }

    fn repair_prompt(&self, id: &str, version: Option<u32>) -> Result<String> {
        let artifact = self.store.artifact(id)?;
        let (number, files) = self.store.files(id, version)?;
        let report = artifact.versions.into_iter().find(|v| v.number == number).and_then(|v| v.report);
        let verdict = report.ok_or_else(|| CoreError::invalid("Test this version first, so that there is something to repair."))?;
        if verdict.passed {
            return Err(CoreError::invalid("This version passed its test. There is nothing to repair."));
        }
        Ok(checks::repair_prompt("", &files, &verdict))
    }

    fn create_artifact(
        &self,
        title: Option<String>,
        kind: Option<Kind>,
        files: Files,
        entry: Option<String>,
        source: &Value,
    ) -> Result<artifacts::Artifact> {
        let files = artifacts::check_files(files)?;
        let (guessed, start) = artifacts::guess_entry(&files).ok_or_else(|| CoreError::invalid("An artifact needs at least one file."))?;
        let entry = entry.map(|e| artifacts::check_path(&e)).transpose()?.unwrap_or(start);
        let Some(text) = files.get(&entry) else {
            return Err(CoreError::invalid("The starting file is not among the files."));
        };
        let kind = kind.unwrap_or(if files.len() == 1 { guessed } else { artifacts::kind_of(&entry, text) });
        let title = title.map(|t| clean(&t, 200)).filter(|t| !t.is_empty()).unwrap_or_else(|| artifacts::title_of(kind, &entry, text));
        self.store.create_artifact(&Draft { title, kind, entry, files }, source, "Created")
    }

    fn save_artifact(&self, id: &str, files: Files, note: Option<String>) -> Result<artifacts::Artifact> {
        let artifact = self.store.artifact(id)?;
        let files = artifacts::check_files(files)?;
        let (kind, entry) = if files.contains_key(&artifact.entry) {
            (artifact.kind, artifact.entry)
        } else {
            artifacts::guess_entry(&files).ok_or_else(|| CoreError::invalid("An artifact needs at least one file."))?
        };
        self.store.add_version(id, &files, kind, &entry, &clean(&note.unwrap_or_else(|| "Edited".into()), 200))
    }

    fn drop_waiting_work(&self) -> Result<()> {
        for mut message in self.store.streaming_messages()? {
            message.status = chats::Status::Stopped;
            message.error = Some(json!(CoreError::new(Code::Cancelled, "Vincennes closed before this answer was complete.")));
            self.store.save_message(&message)?;
        }
        self.recover_runs()?;
        self.recover_relays()
    }
}

pub struct Core {
    inner: Arc<Inner>,
    runtime: Option<Runtime>,
    _mock: Option<vincennes_mock::MockHandle>,
}

impl Core {
    /// `config_json` is described in docs/PROTOCOL.md. Events arrive one at a time on a thread of the core's.
    pub fn new(config_json: &str, on_event: impl Fn(&str) + Send + Sync + 'static) -> Result<Self> {
        Self::build(config_json, on_event, |_| {})
    }

    fn build(config_json: &str, on_event: impl Fn(&str) + Send + Sync + 'static, adjust: impl FnOnce(&mut Inner)) -> Result<Self> {
        let config: Config =
            serde_json::from_str(config_json).map_err(|_| CoreError::invalid("Vincennes was started with a bad configuration."))?;
        let no_folder = |_| CoreError::internal("Vincennes can't create its data folder.");
        std::fs::create_dir_all(config.data_dir.join("assets")).map_err(no_folder)?;
        // Chats are private to this user account.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&config.data_dir, std::fs::Permissions::from_mode(0o700)).map_err(no_folder)?;
        }
        let failed = |_| CoreError::internal("Vincennes couldn't start its background work.");
        let runtime =
            tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("vincennes").enable_all().build().map_err(failed)?;
        let store = Store::open(&config.data_dir.join("vincennes.db"))?;

        let mock = if config.practice {
            let options = vincennes_mock::Options { chunk_delay: Duration::from_millis(15), ..Default::default() };
            Some(vincennes_mock::start(options).map_err(failed)?)
        } else {
            None
        };
        let base = match &mock {
            Some(mock) => mock.base_url.clone(),
            None => venice::debug_base(config.base_url.as_deref())?.unwrap_or_else(|| venice::BASE_URL.to_owned()),
        };
        let venice = Venice::new(&base, secret_store(config.practice || config.memory_secrets))?;
        let models = if config.practice {
            venice.set_key(PRACTICE_KEY)?;
            models::parse_list(&json!(vincennes_mock::models()))
        } else {
            store.get("models")?.unwrap_or_default()
        };

        // Practice mode looks at nothing real on this Mac.
        let probe_only = mock.as_ref().map(|m| {
            let root = m.base_url.trim_end_matches("/api/v1");
            vec![engines::Server { id: "practice".into(), name: "Practice server".into(), url: format!("{root}/local/v1") }]
        });
        let helper_root = mock.as_ref().map(|m| format!("{}/helper", m.base_url.trim_end_matches("/api/v1")));
        let quit = CancellationToken::new();
        let mut inner = Inner {
            practice: config.practice,
            poll_every: if venice.is_local() { Duration::from_millis(200) } else { Duration::from_secs(5) },
            settings: Mutex::new(store.get("settings")?.unwrap_or_default()),
            data_dir: config.data_dir,
            store,
            venice,
            bus: Bus::new(on_event).map_err(failed)?,
            lab: LabServer::default(),
            lab_sessions: Mutex::default(),
            lab_waits: Mutex::default(),
            lab_patience: Duration::from_secs(60),
            models: Mutex::new(models),
            local: engines::client()?,
            probe_only,
            engine_models: Mutex::default(),
            apple: Mutex::default(),
            apple_waits: Mutex::default(),
            link: Mutex::new(helper_root.is_some().then(link::Link::practice)),
            helper_root,
            gateway: Mutex::default(),
            gateway_port: gateway::PORT,
            chats: Mutex::default(),
            runs: Mutex::default(),
            jobs: Mutex::default(),
            day_live: Mutex::default(),
            quit,
            tasks: TaskTracker::new(),
            handle: runtime.handle().clone(),
        };
        adjust(&mut inner);
        let core = Self { inner: Arc::new(inner), runtime: Some(runtime), _mock: mock };
        core.inner.load_link()?;
        core.inner.drop_waiting_work()?;
        core.inner.resume_jobs()?;
        if lock(&core.inner.settings).gateway {
            let inner = core.inner.clone();
            core.inner.spawn(async move { drop(inner.sync_gateway().await) });
        }
        Ok(core)
    }

    /// Answers one request at once. Slow commands go on in the background and report by event.
    pub fn call(&self, request: &str) -> String {
        let answer = serde_json::from_str::<Request>(request)
            .map_err(|_| CoreError::invalid("That request isn't valid."))
            .and_then(|request| dispatch(&self.inner, request));
        match answer {
            Ok(value) => json!({"ok": true, "value": value}),
            Err(error) => json!({"ok": false, "error": error}),
        }
        .to_string()
    }

    /// Answers one MCP message, and nothing for a notification. Waits until it is done.
    pub fn mcp(&self, message: &str, stop: &CancellationToken) -> Option<String> {
        let message = serde_json::from_str::<Value>(message).ok().filter(Value::is_object);
        let Some(message) = message else {
            return Some(
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "That isn't one JSON-RPC message."}}).to_string(),
            );
        };
        self.inner.handle.block_on(self.inner.mcp(&message, stop)).map(|v| v.to_string())
    }

    pub fn lab_fetch(&self, session: &str, path: &str) -> Result<LabResponse> {
        self.inner.lab.fetch(session, path)
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.inner.quit.cancel();
        self.inner.tasks.close();
        if let Some(runtime) = self.runtime.take() {
            let tasks = self.inner.tasks.clone();
            // Gives chats and runs a moment to save how far they came.
            runtime.block_on(async { tokio::time::timeout(Duration::from_millis(1200), tasks.wait()).await }).ok();
            runtime.shutdown_timeout(Duration::from_millis(300));
        }
        self.inner.bus.stop(Duration::from_millis(400));
    }
}

fn secret_store(memory: bool) -> Box<dyn secrets::SecretStore> {
    #[cfg(target_os = "macos")]
    if !memory {
        return Box::new(secrets::keychain::KeychainStore { service: "app.vincennes.venice-api".into(), account: "default".into() });
    }
    let _ = memory;
    Box::new(secrets::MemoryStore::default())
}

// Commands ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct Request {
    cmd: String,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    op: String,
}

fn args<T: DeserializeOwned>(args: Value) -> Result<T> {
    let args = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(args).map_err(|e| {
        // Serde's text can quote the arguments, and those may be private.
        let field = e.to_string().strip_prefix("missing field `").and_then(|r| r.split('`').next().map(str::to_owned));
        CoreError::invalid(field.map_or("Those arguments aren't valid.".into(), |f| format!("The argument \"{f}\" is missing.")))
    })
}

fn value(v: impl Serialize) -> Result<Value> {
    serde_json::to_value(v).map_err(|_| CoreError::internal("The answer couldn't be written."))
}

fn done(_: ()) -> Value {
    json!({})
}

#[derive(Deserialize)]
struct Id {
    id: String,
}
#[derive(Deserialize)]
struct IdVersion {
    id: String,
    version: Option<u32>,
}
#[derive(Deserialize)]
struct Query {
    query: Option<String>,
}
#[derive(Deserialize)]
struct OfKind {
    kind: Option<String>,
}
#[derive(Deserialize)]
struct Text {
    text: String,
}

fn run_async<F>(inner: &Arc<Inner>, op: String, work: F) -> Result<Value>
where
    F: Future<Output = Result<Value>> + Send + 'static,
{
    let me = inner.clone();
    inner.spawn(async move {
        let result = llm::or_cancel(&me.quit, work).await;
        me.bus.emit(match result {
            Ok(value) => json!({"event": "op.done", "op": op, "value": value}),
            Err(error) => json!({"event": "op.failed", "op": op, "error": error}),
        });
    });
    Ok(json!({"pending": true}))
}

fn dispatch(core: &Arc<Inner>, Request { cmd, args: a, op }: Request) -> Result<Value> {
    let store = &core.store;
    let later = core.clone();
    match cmd.as_str() {
        // App, key, settings
        "app.info" => {
            Ok(json!({"version": env!("CARGO_PKG_VERSION"), "practice": core.practice, "data_dir": core.data_dir, "schema": store::SCHEMA}))
        }
        "key.status" => Ok(json!({"present": core.venice.has_key()?})),
        "key.set" => {
            #[derive(Deserialize)]
            struct A {
                key: String,
            }
            core.venice.set_key(&args::<A>(a)?.key)?;
            Ok(json!({"present": true}))
        }
        "key.clear" => {
            core.venice.clear_key()?;
            Ok(json!({"present": false}))
        }
        "settings.get" => value(&*lock(&core.settings)),
        "settings.set" => {
            let mut settings = lock(&core.settings);
            let new = settings.merged(a)?;
            store.set("settings", &new)?;
            *settings = new;
            let answer = value(&*settings)?;
            let changed = settings.gateway != lock(&core.gateway).is_some();
            drop(settings);
            if changed {
                core.spawn(async move { drop(later.sync_gateway().await) });
            }
            Ok(answer)
        }
        "spend.today" => {
            let spent = store.spent_today()?;
            Ok(
                json!({"usd": spent.usd, "calls": spent.calls, "unpriced_calls": spent.unpriced, "limit_usd": lock(&core.settings).daily_limit_usd}),
            )
        }
        "account.check" => run_async(core, op, async move { later.account().await }),

        // Models
        "models.refresh" => run_async(core, op, async move { later.refresh_models().await }),
        "models.list" => {
            let kind = args::<OfKind>(a)?.kind;
            let models = core.all_models();
            value(models.iter().filter(|m| kind.as_ref().is_none_or(|k| m.kind == *k)).collect::<Vec<_>>())
        }

        // Local servers, command-line tools, Apple's model, other programs
        "engines.refresh" => run_async(core, op, async move { later.refresh_engines().await }),
        "engines.add_server" | "engines.remove_server" => {
            #[derive(Deserialize)]
            struct A {
                #[serde(default)]
                name: String,
                #[serde(default)]
                url: String,
                #[serde(default)]
                id: String,
            }
            let a: A = args(a)?;
            let mut settings = lock(&core.settings);
            let mut servers = settings.local_servers.clone();
            if cmd == "engines.add_server" {
                let server = engines::check_server(&a.name, &a.url)?;
                servers.retain(|s| s.id != server.id);
                servers.push(server);
            } else {
                servers.retain(|s| s.id != a.id);
            }
            let new = settings.merged(json!({"local_servers": servers}))?;
            store.set("settings", &new)?;
            *settings = new;
            value(&*settings)
        }
        "apple.status" => {
            *lock(&core.apple) = args(a)?;
            Ok(json!({}))
        }
        "apple.piece" => {
            #[derive(Deserialize)]
            struct A {
                request: String,
                text: Option<String>,
                #[serde(default)]
                done: bool,
                error: Option<String>,
            }
            let a: A = args(a)?;
            let mut wanted = a.text.is_none_or(|t| core.apple_piece(&a.request, engines::Piece::Text(t)));
            if a.done || a.error.is_some() {
                wanted = core.apple_piece(&a.request, engines::Piece::Done(a.error));
            }
            Ok(json!({"wanted": wanted}))
        }
        "helper.link" => {
            #[derive(Deserialize)]
            struct A {
                code: String,
            }
            let code = args::<A>(a)?.code;
            run_async(core, op, async move { later.helper_link(&code).await })
        }
        "helper.unlink" => core.helper_unlink().map(done),
        "helper.mcp" => run_async(core, op, async move {
            let status = later.helper("/mcp/list", &json!({}), Some(Duration::from_secs(60))).await?;
            Ok(json!({"servers": status["servers"], "tools": status["tools"]}))
        }),
        "gateway.status" => Ok(core.gateway_status()),
        "gateway.renew" => run_async(core, op, async move { later.renew_gateway().await }),

        // Boosts: skills, memory, documents, prompts
        "skill.list" => value(core.skill_list()?),
        "skill.save" => value(core.skill_save(args(a)?)?),
        "skill.delete" => core.skill_delete(&args::<Id>(a)?.id).map(done),
        "memory.list" => value(core.memory_list()?),
        "memory.save" => value(core.memory_save(args(a)?)?),
        "memory.delete" => store.delete_doc("memory", &args::<Id>(a)?.id).map(done),
        "shelf.list" => value(core.shelf_list()?),
        "shelf.save" => value(core.shelf_save(args(a)?)?),
        "shelf.delete" => store.delete_doc("shelf", &args::<Id>(a)?.id).map(done),
        "shelf.remove_file" => {
            #[derive(Deserialize)]
            struct A {
                id: String,
                path: String,
            }
            let a: A = args(a)?;
            value(core.shelf_remove_file(&a.id, &a.path)?)
        }
        "shelf.search" => {
            #[derive(Deserialize)]
            struct A {
                query: String,
                #[serde(default)]
                shelves: Vec<String>,
            }
            let a: A = args(a)?;
            let found = core.look_up(&a.query, &a.shelves, 12_000)?;
            Ok(found.iter().map(|p| json!({"shelf": p.shelf, "title": p.title, "path": p.path, "text": p.text})).collect())
        }
        "boost.compose" => {
            #[derive(Deserialize)]
            struct A {
                text: String,
                boost: Option<boost::Boost>,
            }
            let a: A = args(a)?;
            let boost = a.boost.unwrap_or_else(|| lock(&core.settings).boost.clone());
            core.compose(&a.text, &boost)
        }
        "boost.rewrite" => {
            #[derive(Deserialize)]
            struct A {
                text: String,
                model: Option<String>,
            }
            let a: A = args(a)?;
            run_async(core, op, async move { later.rewrite(&a.text, a.model.as_deref()).await })
        }
        "answer.check" => Ok(core.quick_check(&args::<Text>(a)?.text)),
        "answer.critique" => {
            #[derive(Deserialize)]
            struct A {
                #[serde(default)]
                request: String,
                text: String,
                model: Option<String>,
            }
            let a: A = args(a)?;
            run_async(core, op, async move { later.critique(&a.request, &a.text, a.model.as_deref()).await })
        }

        // Chats
        "chat.create" => value(core.chat_create(args(a)?)?),
        "chat.list" => value(store.chats(args::<Query>(a)?.query.as_deref())?),
        "chat.get" => value(core.chat_get(&args::<Id>(a)?.id)?),
        "chat.update" => {
            let id = args::<Id>(a.clone())?.id;
            value(core.chat_update(&id, &a)?)
        }
        "chat.delete" => core.chat_delete(&args::<Id>(a)?.id).map(done),
        "chat.send" => {
            #[derive(Deserialize)]
            struct A {
                id: String,
                #[serde(default)]
                text: String,
                #[serde(default)]
                attachments: Vec<chats::FileIn>,
            }
            let a: A = args(a)?;
            core.chat_send(&a.id, &a.text, a.attachments)
        }
        "chat.stop" => {
            core.chat_stop(&args::<Id>(a)?.id);
            Ok(json!({}))
        }
        "chat.retry" => core.chat_retry(&args::<Id>(a)?.id),
        "chat.branch" => {
            #[derive(Deserialize)]
            struct A {
                id: String,
                message: String,
            }
            let a: A = args(a)?;
            value(core.chat_branch(&a.id, &a.message)?)
        }
        "chat.export" => Ok(json!({"markdown": core.chat_export(&args::<Id>(a)?.id)?})),

        // Runs
        "run.start" => {
            #[derive(Deserialize)]
            struct A {
                spec: engine::Spec,
            }
            value(core.run_start(args::<A>(a)?.spec)?)
        }
        "run.list" => value(core.run_list()?),
        "run.get" => value(core.run_get(&args::<Id>(a)?.id)?),
        "run.cancel" => core.run_cancel(&args::<Id>(a)?.id).map(done),
        "run.delete" => core.run_delete(&args::<Id>(a)?.id).map(done),
        "run.approve" => {
            #[derive(Deserialize)]
            struct A {
                run: String,
                approval: String,
                decision: engine::Decision,
            }
            let a: A = args(a)?;
            core.run_approve(&a.run, &a.approval, a.decision).map(done)
        }

        // Artifacts
        "artifact.create" => {
            #[derive(Deserialize)]
            struct A {
                title: Option<String>,
                kind: Option<Kind>,
                files: Files,
                entry: Option<String>,
                #[serde(default)]
                source: Value,
            }
            let a: A = args(a)?;
            value(core.create_artifact(a.title, a.kind, a.files, a.entry, &a.source)?)
        }
        "artifact.from_text" => {
            #[derive(Deserialize)]
            struct A {
                text: String,
                #[serde(default)]
                source: Value,
            }
            let a: A = args(a)?;
            value(
                artifacts::from_text(&a.text)
                    .iter()
                    .map(|d| store.create_artifact(d, &a.source, "Found in text"))
                    .collect::<Result<Vec<_>>>()?,
            )
        }
        "artifact.sniff" => {
            let text = args::<Text>(a)?.text;
            Ok(match artifacts::main_draft(&text) {
                Some(d) => json!({"kind": d.kind, "title": d.title, "lines": d.files.values().map(|f| f.lines().count()).sum::<usize>()}),
                None => json!({"lines": text.lines().count()}),
            })
        }
        "artifact.list" => value(store.artifacts(args::<Query>(a)?.query.as_deref())?),
        "artifact.get" => value(store.artifact(&args::<Id>(a)?.id)?),
        "artifact.files" => {
            let a: IdVersion = args(a)?;
            value(store.files(&a.id, a.version)?.1)
        }
        "artifact.save" => {
            #[derive(Deserialize)]
            struct A {
                id: String,
                files: Files,
                note: Option<String>,
            }
            let a: A = args(a)?;
            value(core.save_artifact(&a.id, a.files, a.note)?)
        }
        "artifact.rename" => {
            #[derive(Deserialize)]
            struct A {
                id: String,
                title: String,
            }
            let a: A = args(a)?;
            let title = clean(&a.title, 200);
            if title.is_empty() {
                return Err(CoreError::invalid("A title can't be empty."));
            }
            value(store.rename_artifact(&a.id, &title)?)
        }
        "artifact.delete" => store.delete_artifact(&args::<Id>(a)?.id).map(done),
        "artifact.restore" => {
            #[derive(Deserialize)]
            struct A {
                id: String,
                version: u32,
            }
            let a: A = args(a)?;
            value(store.set_current(&a.id, a.version)?)
        }
        "artifact.diff" => {
            #[derive(Deserialize)]
            struct A {
                id: String,
                a: u32,
                b: u32,
            }
            let a: A = args(a)?;
            Ok(json!(artifacts::diff(&store.files(&a.id, Some(a.a))?.1, &store.files(&a.id, Some(a.b))?.1)))
        }
        "artifact.export_html" => {
            let a: IdVersion = args(a)?;
            let artifact = store.artifact(&a.id)?;
            let files = store.files(&a.id, a.version)?.1;
            let html = artifacts::export_html(&artifact.title, artifact.kind, &artifact.entry, &files)?;
            Ok(json!({"html": html, "filename": artifacts::file_name(&artifact.title)}))
        }
        "lab.scripts" => Ok(json!({
            "collector": include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../lab/collector.js")),
            "tester": include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../lab/tester.js")),
        })),
        "lab.open" => {
            #[derive(Deserialize)]
            struct A {
                artifact: String,
                version: Option<u32>,
                network: Option<Network>,
            }
            let a: A = args(a)?;
            core.lab_open(&a.artifact, a.version, a.network)
        }
        "lab.close" => {
            #[derive(Deserialize)]
            struct A {
                session: String,
            }
            let session = args::<A>(a)?.session;
            core.lab.close(&session);
            lock(&core.lab_sessions).retain(|(s, ..)| *s != session);
            Ok(json!({}))
        }
        "lab.report" => {
            #[derive(Deserialize)]
            struct A {
                session: String,
                raw: Value,
            }
            let a: A = args(a)?;
            value(core.lab_report(&a.session, &a.raw)?)
        }
        "lab.repair_prompt" => {
            #[derive(Deserialize)]
            struct A {
                artifact: String,
                version: Option<u32>,
            }
            let a: A = args(a)?;
            Ok(json!({"text": core.repair_prompt(&a.artifact, a.version)?}))
        }
        "lab.answer" => {
            #[derive(Deserialize)]
            struct A {
                request: String,
                raw: Option<Value>,
                error: Option<Value>,
            }
            let a: A = args(a)?;
            let why = |e: Value| e.as_str().or(e["message"].as_str()).unwrap_or("the Lab couldn't test it").to_owned();
            let answer = match (a.raw, a.error) {
                (Some(raw), None) => Ok(raw),
                (_, error) => Err(why(error.unwrap_or_default())),
            };
            core.lab_answer(&a.request, answer).map(done)
        }

        // Guided relay
        "relay.start" => value(core.relay_start(args(a)?)?),
        "relay.get" => value(core.relay_get(&args::<Id>(a)?.id)?),
        "relay.list" => value(store.docs::<relay::Relay>("relay")?),
        "relay.delete" => store.delete_doc("relay", &args::<Id>(a)?.id).map(done),
        "relay.sent" => value(core.relay_sent(&args::<Id>(a)?.id)?),
        "relay.capture" => {
            #[derive(Deserialize)]
            struct A {
                id: String,
                text: String,
            }
            let a: A = args(a)?;
            value(core.relay_capture(&a.id, &a.text)?)
        }
        "relay.again" => {
            #[derive(Deserialize)]
            struct A {
                id: String,
                prompt: String,
            }
            let a: A = args(a)?;
            value(core.relay_again(&a.id, &a.prompt)?)
        }
        "relay.tested" => {
            #[derive(Deserialize)]
            struct A {
                id: String,
                verdict: Verdict,
            }
            let a: A = args(a)?;
            value(core.relay_tested(&a.id, &a.verdict)?)
        }

        // Media
        "media.image" => {
            let a = args(a)?;
            run_async(core, op, async move { value(later.make_images(a, None).await?) })
        }
        "media.edit" => {
            #[derive(Deserialize)]
            struct A {
                asset: String,
                prompt: String,
                model: Option<String>,
            }
            let a: A = args(a)?;
            run_async(core, op, async move { value(later.image_edit(&a.asset, &a.prompt, a.model.as_deref()).await?) })
        }
        "media.upscale" | "media.cutout" => {
            #[derive(Deserialize)]
            struct A {
                asset: String,
                scale: Option<f64>,
            }
            let a: A = args(a)?;
            run_async(core, op, async move {
                value(if cmd == "media.cutout" {
                    later.image_cutout(&a.asset).await?
                } else {
                    later.image_upscale(&a.asset, a.scale).await?
                })
            })
        }
        "media.quote" => run_async(core, op, async move { Ok(json!({"usd": later.quote(&a).await?})) }),
        "media.video" => run_async(core, op, async move { value(later.queue_job("video", a).await?) }),
        "media.music" => run_async(core, op, async move { value(later.queue_job("music", a).await?) }),
        "media.speech" => {
            let a = args(a)?;
            run_async(core, op, async move { value(later.speech(a).await?) })
        }
        "media.transcribe" => {
            #[derive(Deserialize)]
            struct A {
                name: String,
                mime: String,
                data_base64: String,
                model: String,
            }
            let a: A = args(a)?;
            run_async(core, op, async move { later.transcribe(&a.name, &a.mime, &a.data_base64, &a.model).await })
        }
        "media.styles" => run_async(core, op, async move { later.styles().await }),
        "media.list" => value(core.media_list(args::<OfKind>(a)?.kind.as_deref())?),
        "media.delete" => core.media_delete(&args::<Id>(a)?.id).map(done),
        "job.list" => value(store.summaries::<media::Job>("job")?),
        "job.forget" => core.job_forget(&args::<Id>(a)?.id).map(done),

        // Characters, prompts, search
        "characters.search" => {
            #[derive(Deserialize)]
            struct A {
                query: Option<String>,
                limit: Option<u32>,
            }
            let a: A = args(a)?;
            run_async(core, op, async move { later.characters(a.query.as_deref().unwrap_or(""), a.limit.unwrap_or(30)).await })
        }
        "prompt.list" => value(core.prompt_list()?),
        "prompt.save" => value(core.prompt_save(args(a)?)?),
        "prompt.delete" => core.prompt_delete(&args::<Id>(a)?.id).map(done),
        "prompt.fill" => {
            #[derive(Deserialize)]
            struct A {
                body: String,
                #[serde(default)]
                values: Value,
            }
            let a: A = args(a)?;
            let (text, missing) = prompts::fill(&a.body, &a.values);
            Ok(json!({"text": text, "missing": missing}))
        }
        "search" => {
            #[derive(Deserialize)]
            struct A {
                query: String,
            }
            value(store.search(&args::<A>(a)?.query)?)
        }

        // Navigation
        "nav.decide" => {
            #[derive(Deserialize)]
            struct A {
                url: String,
                kind: nav::Kind,
            }
            let a: A = args(a)?;
            value(nav::decide(&a.url, a.kind))
        }
        _ => Err(CoreError::invalid("There is no command with that name.")),
    }
}
