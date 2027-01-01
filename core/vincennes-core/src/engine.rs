//! Runs: comparisons, agents, crews and self-testing builds. The runs that improve an answer are in `improve`.

use crate::artifacts::{self, Draft, Files};
use crate::boost::Boost;
use crate::checks::{self, Verdict};
use crate::engines;
use crate::error::{Code, CoreError, Result};
use crate::llm::{self, cancelled, Budget, Call, Limits, Reply, RunUsage, ToolCall};
use crate::models::Model;
use crate::prompts;
use crate::textools;
use crate::tools::{self, Tool, MCP};
use crate::util::{cap, clean, lock, new_id, now, random};
use crate::Inner;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

const UPDATE_EVERY: Duration = Duration::from_millis(100);
const SAVE_EVERY: Duration = Duration::from_secs(2);
const MAX_CALLS_PER_TURN: usize = 8;

// What the shell sends and sees -----------------------------------------------------------------------

/// Limits as given. Anything left out takes the usual value.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LimitsIn {
    max_steps: Option<u32>,
    max_output_tokens: Option<u64>,
    max_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Member {
    pub name: String,
    #[serde(default)]
    pub role: String,
    pub model: String,
    #[serde(default)]
    pub tools: Vec<Tool>,
    #[serde(default)]
    pub boost: Boost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Relay,
    Panel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Spec {
    Arena {
        prompt: String,
        system: Option<String>,
        models: Vec<String>,
        judge_model: Option<String>,
        #[serde(default)]
        boost: Boost,
    },
    Agent {
        goal: String,
        model: String,
        #[serde(default)]
        tools: Vec<Tool>,
        #[serde(default)]
        boost: Boost,
        /// A folder on the Mac for the tools that work with files and commands.
        #[serde(default)]
        folder: Option<String>,
        limits: Option<LimitsIn>,
    },
    Crew {
        goal: String,
        members: Vec<Member>,
        mode: Mode,
        #[serde(default)]
        folder: Option<String>,
        limits: Option<LimitsIn>,
    },
    Build {
        goal: String,
        model: String,
        reviewer_model: Option<String>,
        artifact: Option<String>,
        max_rounds: Option<u32>,
        limits: Option<LimitsIn>,
    },
    /// Several models answer from different angles, and a lead writes one answer from the best of them.
    Fuse {
        prompt: String,
        #[serde(default)]
        system: Option<String>,
        models: Vec<String>,
        lead_model: String,
        #[serde(default)]
        boost: Boost,
        limits: Option<LimitsIn>,
    },
    /// Write, check, criticise, rewrite. The best version wins, not the last one.
    Refine {
        prompt: String,
        #[serde(default)]
        system: Option<String>,
        /// An answer to start from, such as one copied from the Venice site.
        #[serde(default)]
        answer: Option<String>,
        model: String,
        critic_model: Option<String>,
        rounds: Option<u32>,
        #[serde(default)]
        boost: Boost,
        limits: Option<LimitsIn>,
    },
    /// Does a boost help? The same prompts with and without it, judged blind.
    Proof {
        prompts: Vec<String>,
        model: String,
        judge_model: String,
        #[serde(default)]
        boost: Boost,
        limits: Option<LimitsIn>,
    },
    /// One of the person's command-line tools works in a folder, a command checks it, and failures go back.
    Code {
        goal: String,
        folder: String,
        /// `cli:<tool>` or `cli:<tool>/<model>`.
        model: String,
        #[serde(default)]
        check: Option<String>,
        reviewer_model: Option<String>,
        max_rounds: Option<u32>,
        limits: Option<LimitsIn>,
    },
    /// Runs the tool calls that a model wrote on the Venice site.
    Tools {
        text: String,
        tools: Vec<Tool>,
        #[serde(default)]
        folder: Option<String>,
    },
}

impl Spec {
    /// The folder on the Mac that this run may use.
    fn folder(&self) -> Option<&str> {
        match self {
            Self::Agent { folder, .. } | Self::Crew { folder, .. } | Self::Tools { folder, .. } => folder.as_deref(),
            Self::Code { folder, .. } => Some(folder.as_str()),
            _ => None,
        }
        .map(str::trim)
        .filter(|f| !f.is_empty())
    }
}

/// Who started a run. Those of a chat or a relay are shown there and not among the person's runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    #[default]
    Person,
    Chat,
    Relay,
}

/// What a chat hands to the agent that answers in its place.
#[derive(Default)]
pub struct Opening {
    /// The conversation so far, without system prompts.
    pub messages: Vec<Value>,
    pub system: Option<String>,
    pub temperature: Option<f64>,
    pub max_output: Option<u64>,
    pub reasoning_effort: Option<String>,
    /// Gets text and reasoning as they are written.
    pub mirror: Option<mpsc::UnboundedSender<(String, String)>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Running,
    Waiting,
    Done,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub status: Status,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lane {
    pub id: String,
    pub name: String,
    pub model: String,
    pub status: Status,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    pub lane: String,
    pub tool: Tool,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The whole command, change or arguments, when the summary can't hold it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// A yes can't be given for the rest of the run.
    #[serde(default)]
    pub once_only: bool,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub spec: Spec,
    pub title: String,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub lanes: Vec<Lane>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    pub usage: RunUsage,
    pub approvals: Vec<Approval>,
    #[serde(default)]
    pub origin: Origin,
    pub created_at: String,
    pub updated_at: String,
}

impl Run {
    fn lane(&mut self, id: &str) -> Option<&mut Lane> {
        self.lanes.iter_mut().find(|l| l.id == id)
    }
    fn step(&mut self, lane: &str, step: &str) -> Option<&mut Step> {
        // New steps are at the end.
        self.lane(lane)?.steps.iter_mut().rev().find(|s| s.id == step)
    }
    fn summary(&self) -> Value {
        json!({"id": self.id, "type": json!(self.spec)["type"], "title": self.title, "status": self.status, "reason": self.reason,
            "result": self.result.as_deref().map(|r| cap(r, 300)), "artifact": self.artifact, "usage": self.usage, "origin": self.origin,
            "created_at": self.created_at, "updated_at": self.updated_at})
    }
    /// Ends everything that is still open.
    pub fn close(&mut self, status: Status, reason: Option<String>) {
        let at = now();
        for lane in &mut self.lanes {
            for step in lane.steps.iter_mut().filter(|s| s.ended_at.is_none()) {
                step.status = if status == Status::Done { Status::Done } else { Status::Failed };
                step.ended_at = Some(at.clone());
            }
            if matches!(lane.status, Status::Running | Status::Waiting) {
                lane.status = status;
            }
        }
        for approval in self.approvals.iter_mut().filter(|a| a.state == "open") {
            approval.state = "denied".into();
        }
        self.status = status;
        self.reason = reason;
        self.updated_at = at;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Once,
    AlwaysThisRun,
    Deny,
}

// A run while it is alive ----------------------------------------------------------------------------------

pub struct Workspace {
    pub artifact: String,
    pub version: u32,
    pub files: Files,
    /// Once a version was tested its files stay as they are, and the next change makes a new one.
    pub tested: bool,
}

pub struct Handle {
    pub inner: Arc<Inner>,
    pub id: String,
    pub cancel: CancellationToken,
    pub budget: Budget,
    pub work: Mutex<Option<Workspace>>,
    pub folder: Option<String>,
    /// The tools of the person's MCP servers, once they were asked for.
    pub mcp: Mutex<Option<Vec<Value>>>,
    /// Cancelled when the run is over and saved.
    pub ended: CancellationToken,
    opening: Option<Opening>,
    run: Mutex<Run>,
    changed: Notify,
    over: AtomicBool,
    deleted: AtomicBool,
    answers: Mutex<HashMap<String, oneshot::Sender<Decision>>>,
    /// Tools or hosts allowed or refused for the rest of the run.
    standing: Mutex<HashMap<String, bool>>,
}

/// Where a Lab answer goes: a raw report, or why there is none.
pub type Waiting = oneshot::Sender<std::result::Result<Value, String>>;

/// What a person is asked before a tool goes on.
pub struct Ask {
    pub tool: Tool,
    pub summary: String,
    pub cost_usd: Option<f64>,
    pub host: Option<String>,
    pub detail: Option<String>,
    /// What "for this run" would cover. The tool and the site if left out.
    pub key: Option<String>,
    pub once_only: bool,
}

impl Ask {
    pub fn new(tool: Tool) -> Self {
        Self { tool, summary: String::new(), cost_usd: None, host: None, detail: None, key: None, once_only: false }
    }
}

impl Handle {
    pub fn change(&self, edit: impl FnOnce(&mut Run)) {
        let mut run = lock(&self.run);
        edit(&mut run);
        run.usage = self.budget.usage();
        run.updated_at = now();
        drop(run);
        self.changed.notify_one();
    }

    pub fn snapshot(&self) -> Run {
        lock(&self.run).clone()
    }

    fn save(&self) {
        let run = lock(&self.run);
        if !self.deleted.load(Ordering::SeqCst) {
            let _ = self.inner.store.put_doc("run", &run.title, &run.summary(), &*run);
        }
    }

    /// Tells the shell about changes, at most ten times a second and always about the last one.
    async fn report(&self) {
        let mut saved = Instant::now();
        loop {
            self.changed.notified().await;
            let over = self.over.load(Ordering::SeqCst);
            if over || saved.elapsed() > SAVE_EVERY {
                self.save();
                saved = Instant::now();
            }
            {
                // Sent under the lock, so that no text event can slip in between.
                let run = lock(&self.run);
                if !self.deleted.load(Ordering::SeqCst) {
                    self.inner.bus.emit(json!({"event": "run.updated", "run": &*run}));
                }
            }
            if over {
                return;
            }
            tokio::time::sleep(UPDATE_EVERY).await;
        }
    }

    pub fn lane_model(&self, lane: &str) -> String {
        lock(&self.run).lane(lane).map(|l| l.model.clone()).unwrap_or_default()
    }

    pub fn begin(&self, lane: &str, kind: &str, title: &str) -> String {
        let mut id = String::new();
        self.change(|run| {
            id = format!("s{}", run.lanes.iter().map(|l| l.steps.len()).sum::<usize>() + 1);
            if let Some(lane) = run.lane(lane) {
                lane.steps.push(Step {
                    id: id.clone(),
                    kind: kind.into(),
                    title: title.into(),
                    text: String::new(),
                    detail: None,
                    status: Status::Running,
                    started_at: now(),
                    ended_at: None,
                });
            }
        });
        id
    }

    pub fn end(&self, lane: &str, step: &str, status: Status, text: Option<String>, detail: Option<String>) {
        self.change(|run| {
            if let Some(step) = run.step(lane, step) {
                step.status = status;
                step.ended_at = Some(now());
                if let Some(text) = text {
                    step.text = text;
                }
                step.detail = detail.or(step.detail.take());
            }
        });
    }

    /// Puts other words in place of what a model last said in a lane.
    pub fn reword(&self, lane: &str, text: String) {
        self.change(|run| {
            if let Some(step) = run.lane(lane).and_then(|l| l.steps.iter_mut().rev().find(|s| s.kind == "say")) {
                step.text = text;
            }
        });
    }

    pub fn note(&self, lane: &str, title: &str, text: impl Into<String>) {
        let step = self.begin(lane, "note", title);
        self.end(lane, &step, Status::Done, Some(text.into()), None);
    }

    pub fn lane_status(&self, lane: &str, status: Status) {
        self.change(|run| {
            if let Some(lane) = run.lane(lane) {
                lane.status = status;
            }
        });
    }

    fn append(&self, lane: &str, step: &str, text: &str) {
        let mut run = lock(&self.run);
        if let Some(step) = run.step(lane, step) {
            step.text.push_str(text);
            if let Some(mirror) = self.opening.as_ref().and_then(|o| o.mirror.as_ref()) {
                let thought = step.kind == "think";
                let _ = mirror.send(if thought { (String::new(), text.to_owned()) } else { (text.to_owned(), String::new()) });
            }
        }
        self.inner.bus.emit(json!({"event": "run.delta", "run": self.id, "lane": lane, "step": step, "text": text}));
    }

    /// One model call, shown in the lane as it is written.
    pub async fn talk(&self, lane: &str, title: &str, call: &Call) -> Result<Reply> {
        if engines::is_free(&call.model) {
            self.budget.free_step()?;
        } else {
            self.budget.step()?;
        }
        let (mut thinking, mut saying): (Option<String>, Option<String>) = (None, None);
        let mut on_delta = |text: &str, reasoning: &str| {
            if !reasoning.is_empty() {
                let step = thinking.get_or_insert_with(|| self.begin(lane, "think", "Thinking")).clone();
                self.append(lane, &step, reasoning);
            }
            if !text.is_empty() {
                if saying.is_none() {
                    if let Some(step) = &thinking {
                        self.end(lane, step, Status::Done, None, None);
                    }
                }
                let step = saying.get_or_insert_with(|| self.begin(lane, "say", title)).clone();
                self.append(lane, &step, text);
            }
        };
        let (reply, result) = llm::ask(&self.inner, call, Some(&self.budget), &self.cancel, &mut on_delta).await;
        let status = if result.is_ok() { Status::Done } else { Status::Failed };
        for step in [thinking, saying].into_iter().flatten() {
            self.end(lane, &step, status, None, None);
        }
        result.map(|()| reply)
    }

    // Asking the person and the Lab ---------------------------------------------------------------------

    /// Waits for the person's decision, unless they already made it for the whole run.
    pub async fn permitted(&self, lane: &str, step: &str, ask: Ask) -> Result<bool> {
        let key = ask.key.unwrap_or_else(|| format!("{:?} {}", ask.tool, ask.host.as_deref().unwrap_or("")));
        // With files of the Mac at hand, everything that could carry them outside is asked about each time.
        let outward = matches!(ask.tool, Tool::WebSearch | Tool::ReadPage | Tool::MakeImage | Tool::McpTools);
        let once_only = ask.once_only || (outward && self.folder.is_some());
        if let Some(allowed) = lock(&self.standing).get(&key).filter(|allowed| !once_only || !**allowed) {
            return Ok(*allowed);
        }
        let id = new_id()?;
        let (sender, decision) = oneshot::channel();
        lock(&self.answers).insert(id.clone(), sender);
        let refuse_host = ask.host.is_some();
        self.change(|run| {
            run.approvals.push(Approval {
                id: id.clone(),
                lane: lane.into(),
                tool: ask.tool,
                summary: ask.summary,
                cost_usd: ask.cost_usd,
                host: ask.host,
                detail: ask.detail,
                once_only,
                state: "open".into(),
            });
            run.status = Status::Waiting;
            run.lane(lane).into_iter().for_each(|l| l.status = Status::Waiting);
            run.step(lane, step).into_iter().for_each(|s| s.status = Status::Waiting);
        });
        let decision = llm::or_cancel(&self.cancel, async { decision.await.map_err(|_| cancelled()) }).await;
        lock(&self.answers).remove(&id);
        let decision = decision?;
        match decision {
            Decision::Once => {}
            Decision::AlwaysThisRun if once_only => {}
            Decision::AlwaysThisRun => {
                lock(&self.standing).insert(key, true);
            }
            // The same site is not asked about again and again.
            Decision::Deny if refuse_host => {
                lock(&self.standing).insert(key, false);
            }
            Decision::Deny => {}
        }
        let allowed = decision != Decision::Deny;
        self.change(|run| {
            run.approvals.iter_mut().filter(|a| a.id == id).for_each(|a| a.state = if allowed { "approved" } else { "denied" }.into());
            if run.approvals.iter().all(|a| a.state != "open") {
                run.status = Status::Running;
            }
            run.lane(lane).into_iter().for_each(|l| l.status = Status::Running);
            run.step(lane, step).into_iter().for_each(|s| s.status = Status::Running);
        });
        Ok(allowed)
    }

    /// Has the shell test a version in a hidden Lab view. The inner error says why it couldn't.
    pub async fn test(&self, artifact: &str, version: u32) -> Result<std::result::Result<Verdict, String>> {
        let request = new_id()?;
        let (answer, waiting) = oneshot::channel();
        lock(&self.inner.lab_waits).insert(request.clone(), answer);
        self.inner.bus.emit(json!({"event": "lab.request", "request": request, "artifact": artifact, "version": version}));
        let outcome = llm::or_cancel(&self.cancel, async { Ok(tokio::time::timeout(self.inner.lab_patience, waiting).await) }).await;
        lock(&self.inner.lab_waits).remove(&request);
        match outcome? {
            Ok(Ok(Ok(raw))) => {
                let verdict = checks::judge(&raw);
                self.inner.store.set_report(artifact, version, &verdict)?;
                Ok(Ok(verdict))
            }
            Ok(Ok(Err(error))) => Ok(Err(clean(&error, 300))),
            _ => Ok(Err("the Lab did not answer in time".into())),
        }
    }

    // The agent loop -----------------------------------------------------------------------------------------

    pub async fn agent(&self, lane: &str, member: &Member, goal: &str) -> Result<String> {
        let mut offered = tools::definitions(&member.tools);
        if member.tools.contains(&Tool::McpTools) {
            offered.extend(self.mcp_definitions().await?);
        }
        let native = self.inner.calls_tools(&member.model);
        let opening = self.opening.as_ref();
        let has = |fits: fn(Tool) -> bool| member.tools.iter().any(|t| fits(*t));
        let mut system = prompts::agent_system(
            &member.name,
            Some(member.role.as_str()),
            !offered.is_empty(),
            has(Tool::in_workspace),
            self.folder.as_deref().filter(|_| has(Tool::on_disk)),
        );
        let layers = self.inner.layers(goal, &member.boost, self.inner.layer_room(&member.model))?;
        if !layers.system.is_empty() {
            system = format!("{system}\n\n{}", layers.system);
            self.note_boost(lane, &layers.used);
        }
        if let Some(own) = opening.and_then(|o| o.system.as_deref()) {
            system.push_str(&format!("\n\nINSTRUCTIONS FROM THE PERSON (these win over everything above)\n{own}"));
        }
        if !native && !offered.is_empty() {
            system.push_str("\n\n");
            system.push_str(&textools::instructions(&offered, false));
        }
        let names: Vec<String> = offered.iter().filter_map(|d| d["function"]["name"].as_str().map(str::to_owned)).collect();
        let mut messages = vec![json!({"role": "system", "content": system})];
        match opening {
            Some(opening) => messages.extend(opening.messages.iter().cloned()),
            None => messages.push(json!({"role": "user", "content": goal})),
        }
        loop {
            let call = Call {
                model: member.model.clone(),
                messages: if native { messages.clone() } else { textools::plain(&messages) },
                tools: if native { offered.clone() } else { Vec::new() },
                temperature: opening.and_then(|o| o.temperature),
                max_output: opening.and_then(|o| o.max_output),
                reasoning_effort: opening.and_then(|o| o.reasoning_effort.clone()),
                ..Call::default()
            };
            let mut reply = self.talk(lane, "Answer", &call).await?;
            if !native && !names.is_empty() {
                let (said, calls) = textools::calls(&reply.text, &names);
                if !calls.is_empty() {
                    (reply.text, reply.tool_calls) = (said, calls);
                }
            }
            if reply.tool_calls.is_empty() {
                return Ok(reply.text);
            }
            let calls: Vec<Value> = reply
                .tool_calls
                .iter()
                .map(|c| {
                    // Some servers refuse a history that holds broken arguments.
                    let arguments = if serde_json::from_str::<Value>(&c.arguments).is_ok() { c.arguments.as_str() } else { "{}" };
                    json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": arguments}})
                })
                .collect();
            messages.push(json!({"role": "assistant", "content": reply.text, "tool_calls": calls}));
            for (i, call) in reply.tool_calls.iter().enumerate() {
                let content = if i < MAX_CALLS_PER_TURN {
                    self.use_tool(lane, &member.tools, call).await?
                } else {
                    format!("Error: at most {MAX_CALLS_PER_TURN} tools can be used at once. Ask again.")
                };
                messages.push(json!({"role": "tool", "tool_call_id": call.id, "content": content}));
            }
        }
    }

    /// Shows the person what a boost put in front of the model.
    pub fn note_boost(&self, lane: &str, used: &[crate::boost::Used]) {
        let titles: Vec<&str> = used.iter().map(|u| u.title.as_str()).collect();
        self.note(lane, "Boosted", if titles.is_empty() { "How to answer well".to_owned() } else { titles.join(", ") });
    }

    pub async fn use_tool(&self, lane: &str, allowed: &[Tool], call: &ToolCall) -> Result<String> {
        if self.cancel.is_cancelled() {
            return Err(cancelled());
        }
        let tool = Tool::named(&call.name).filter(|t| allowed.contains(t));
        let theirs = call.name.starts_with(MCP) && allowed.contains(&Tool::McpTools);
        let kind = if tool == Some(Tool::TestArtifact) { "test" } else { "tool" };
        let title = if theirs { Tool::McpTools.title() } else { tool.map_or("Unknown tool", Tool::title) };
        let step = self.begin(lane, kind, title);
        let outcome = match tool {
            _ if theirs => self.run_mcp_tool(lane, &step, &call.name, &call.arguments).await,
            Some(tool) => self.run_tool(lane, &step, tool, &call.arguments).await,
            None => Ok(Err(format!("There is no tool named {}.", clean(&call.name, 60)))),
        };
        match outcome {
            Ok(Ok(done)) => {
                self.end(lane, &step, Status::Done, Some(done.shown), Some(cap(&done.content, 4000)));
                match done.outside {
                    Some(max) => tools::wrap(&call.name, &done.content, max),
                    None => Ok(done.content),
                }
            }
            Ok(Err(problem)) => {
                self.end(lane, &step, Status::Failed, Some(problem.clone()), None);
                Ok(format!("Error: {problem}"))
            }
            Err(error) => {
                self.end(lane, &step, Status::Failed, Some(error.message.clone()), None);
                Err(error)
            }
        }
    }

    // The kinds of run ---------------------------------------------------------------------------------------

    async fn drive(self: &Arc<Self>) -> Result<String> {
        let spec = lock(&self.run).spec.clone();
        match spec {
            Spec::Agent { goal, model, tools, boost, .. } => {
                let member = Member { name: "Agent".into(), role: String::new(), model, tools, boost };
                self.agent("lane-0", &member, &goal).await
            }
            Spec::Arena { prompt, system, models, judge_model, boost } => self.arena(prompt, system, models, judge_model, boost).await,
            Spec::Crew { goal, members, mode, .. } => self.crew(goal, members, mode).await,
            Spec::Build { goal, model, reviewer_model, artifact, max_rounds, .. } => {
                self.build(&goal, &model, reviewer_model.as_deref(), artifact.as_deref(), max_rounds.unwrap_or(4).clamp(1, 10)).await
            }
            spec => self.improve(spec).await,
        }
    }

    /// Runs one future per lane at once and gives the results in lane order.
    pub async fn together<F>(self: &Arc<Self>, lanes: Vec<F>) -> Vec<Result<String>>
    where
        F: std::future::Future<Output = Result<String>> + Send + 'static,
    {
        let count = lanes.len();
        let mut set = JoinSet::new();
        for (i, work) in lanes.into_iter().enumerate() {
            let me = self.clone();
            set.spawn(async move {
                let lane = format!("lane-{i}");
                me.lane_status(&lane, Status::Running);
                let result = work.await;
                match &result {
                    Ok(_) => me.lane_status(&lane, Status::Done),
                    Err(e) => {
                        me.note(&lane, "Stopped early", e.message.clone());
                        me.lane_status(
                            &lane,
                            if matches!(e.code, Code::Cancelled | Code::Limit) { Status::Stopped } else { Status::Failed },
                        );
                    }
                }
                (i, result)
            });
        }
        let mut out: Vec<Result<String>> = (0..count).map(|_| Err(CoreError::internal("This lane ended unexpectedly."))).collect();
        while let Some(joined) = set.join_next().await {
            if let Ok((i, result)) = joined {
                out[i] = result;
            }
        }
        out
    }

    /// One question without tools, with the boost's layers in front.
    pub fn plain_call(&self, lane: &str, model: &str, system: Option<&str>, prompt: &str, boost: &Boost) -> Result<Call> {
        let (system, used) = self.inner.boosted_system(system, prompt, boost, model)?;
        if boost.on {
            self.note_boost(lane, &used);
        }
        let mut messages: Vec<Value> = system.into_iter().map(|s| json!({"role": "system", "content": s})).collect();
        messages.push(json!({"role": "user", "content": prompt}));
        Ok(Call { model: model.to_owned(), messages, ..Call::default() })
    }

    async fn arena(
        self: &Arc<Self>,
        prompt: String,
        system: Option<String>,
        models: Vec<String>,
        judge: Option<String>,
        boost: Boost,
    ) -> Result<String> {
        let work = models
            .iter()
            .enumerate()
            .map(|(i, model)| {
                let (me, model, system, prompt, boost) = (self.clone(), model.clone(), system.clone(), prompt.clone(), boost.clone());
                async move {
                    let lane = format!("lane-{i}");
                    let call = me.plain_call(&lane, &model, system.as_deref(), &prompt, &boost)?;
                    me.talk(&lane, "Answer", &call).await.map(|r| r.text)
                }
            })
            .collect();
        let results = self.together(work).await;
        if self.cancel.is_cancelled() {
            return Err(cancelled());
        }
        let answers: Vec<(&String, &String)> = models.iter().zip(&results).filter_map(|(m, r)| Some((m, r.as_ref().ok()?))).collect();
        if answers.is_empty() {
            return Err(results.into_iter().find_map(Result::err).unwrap_or_else(|| CoreError::internal("No model answered.")));
        }
        let failed = models.len() - answers.len();
        let mut out = match failed {
            0 => format!("All {} models answered.", models.len()),
            n => format!("{} of {} models answered; {n} failed.", answers.len(), models.len()),
        };
        let Some(judge) = judge else { return Ok(out) };
        let lane = format!("lane-{}", models.len());
        if answers.len() < 2 {
            self.note(&lane, "Nothing to compare", "Only one model answered.");
            return Ok(out);
        }
        self.lane_status(&lane, Status::Running);
        let order = shuffled(answers.len())?;
        let labelled = order
            .iter()
            .zip('A'..)
            .map(|(i, label)| Ok((label, tools::wrap("an assistant", answers[*i].1, tools::MAX_WORK)?)))
            .collect::<Result<Vec<(char, String)>>>()?;
        let call = Call {
            model: judge,
            messages: vec![json!({"role": "user", "content": prompts::judge(&prompt, &labelled)})],
            ..Call::default()
        };
        match self.talk(&lane, "Judging unlabelled answers", &call).await {
            Ok(reply) => match read_ranking(&reply.text, labelled.len()) {
                Some(ranking) => {
                    out.push_str("\n\nRanking:\n");
                    for (place, (index, reason)) in ranking.iter().enumerate() {
                        let model = answers[order[*index]].0;
                        out.push_str(&format!(
                            "{}. {model}{}\n",
                            place + 1,
                            if reason.is_empty() { String::new() } else { format!(": {reason}") }
                        ));
                    }
                    let key: Vec<String> = order.iter().zip('A'..).map(|(i, label)| format!("{label} was {}", answers[*i].0)).collect();
                    self.note(&lane, "Who was who", key.join(", "));
                }
                None => out.push_str(" The judge's answer couldn't be read, so there is no ranking."),
            },
            Err(e) if e.code == Code::Cancelled => return Err(e),
            Err(e) => {
                self.lane_status(&lane, Status::Failed);
                out.push_str(&format!(" There is no ranking, because the judge stopped: {}", e.message));
            }
        }
        Ok(out.trim_end().to_owned())
    }

    async fn crew(self: &Arc<Self>, goal: String, members: Vec<Member>, mode: Mode) -> Result<String> {
        let share = |work: &[(String, String)]| -> Result<String> {
            let mut out = goal.clone();
            for (name, text) in work {
                out.push_str(&format!("\n\n--- Work by {name} ---\n{}", tools::wrap("another member", text, tools::MAX_WORK)?));
            }
            Ok(out)
        };
        let mut done: Vec<(String, String)> = Vec::new();
        let last = members.len() - 1;
        if mode == Mode::Panel {
            let work = members[..last]
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, member)| {
                    let (me, goal) = (self.clone(), goal.clone());
                    async move { me.agent(&format!("lane-{i}"), &member, &goal).await }
                })
                .collect();
            let mut results = self.together(work).await;
            if let Some(i) = results.iter().position(|r| r.as_ref().is_err_and(|e| matches!(e.code, Code::Cancelled | Code::Limit))) {
                return results.swap_remove(i);
            }
            for (member, result) in members.iter().zip(&results) {
                if let Ok(text) = result {
                    done.push((member.name.clone(), text.clone()));
                }
            }
            if done.is_empty() {
                return results.swap_remove(0);
            }
        }
        for (i, member) in members.iter().enumerate() {
            if mode == Mode::Panel && i < last {
                continue;
            }
            let lane = format!("lane-{i}");
            self.lane_status(&lane, Status::Running);
            let mut task = share(&done)?;
            if i == last && !done.is_empty() {
                task.push_str("\n\n---\nYou are the last one. Combine the work above into the final answer for the goal at the top.");
            } else if !done.is_empty() {
                task.push_str("\n\n---\nContinue from the work above. Do your part of the goal at the top.");
            }
            let text = self.agent(&lane, member, &task).await?;
            self.lane_status(&lane, Status::Done);
            done.push((member.name.clone(), text));
        }
        Ok(done.pop().map(|(_, text)| text).unwrap_or_default())
    }

    async fn build(&self, goal: &str, model: &str, reviewer: Option<&str>, artifact: Option<&str>, rounds: u32) -> Result<String> {
        let store = &self.inner.store;
        let mut prompt = match artifact {
            Some(id) => {
                let (number, files) = store.files(id, None)?;
                let prompt = prompts::build_on(goal, &files);
                *lock(&self.work) = Some(Workspace { artifact: id.into(), version: number, files, tested: true });
                self.change(|run| run.artifact = Some(id.into()));
                prompt
            }
            None => prompts::build(goal),
        };
        // The best version so far: its number, its verdict, and what a reviewer said.
        let mut best: Option<(u32, Verdict)> = None;
        let mut outcome = Ok(());
        let mut passed = false;
        let mut round = 0;
        while round < rounds && !passed {
            round += 1;
            let title = if round == 1 { "Writing".to_owned() } else { format!("Repair {}", round - 1) };
            let call = Call {
                model: model.to_owned(),
                messages: vec![
                    json!({"role": "system", "content": prompts::BUILD_SYSTEM}),
                    json!({"role": "user", "content": prompt.clone()}),
                ],
                ..Call::default()
            };
            let text = match self.talk("lane-0", &title, &call).await {
                Ok(reply) => reply.text,
                Err(e) => {
                    outcome = Err(e);
                    break;
                }
            };
            let Some(draft) = artifacts::main_draft(&text) else {
                self.note("lane-0", "No code in the answer", "Asking again for complete files.");
                prompt = format!("{prompt}\n\nYour last answer held no complete file. Answer with the files only.");
                continue;
            };
            let (id, number, files) = self.keep(draft, if round == 1 { "First version" } else { "Repaired after a test" })?;

            let step = self.begin("lane-0", "test", &format!("Testing version {number}"));
            let verdict = match self.test(&id, number).await {
                Ok(Ok(verdict)) => verdict,
                Ok(Err(why)) => {
                    self.end("lane-0", &step, Status::Failed, Some(format!("Could not test: {why}.")), None);
                    // A version that was tested beats one that wasn't.
                    let saved = match &best {
                        Some((n, v)) => {
                            store.set_current(&id, *n)?;
                            format!("Version {n}, which scored {} of 100, is the current one.", v.score)
                        }
                        None => format!("Version {number} is saved."),
                    };
                    let result = format!("Version {number} was not tested, because {why}. {saved}");
                    self.change(|run| run.result = Some(result));
                    return Err(CoreError::new(Code::Limit, format!("Not tested: {why}.")));
                }
                Err(e) => {
                    self.end("lane-0", &step, Status::Failed, Some(e.message.clone()), None);
                    outcome = Err(e);
                    break;
                }
            };
            if let Some(work) = lock(&self.work).as_mut() {
                work.tested = true;
            }
            let line = format!("{} {} of 100.", if verdict.passed { "Passed," } else { "Failed," }, verdict.score);
            self.end("lane-0", &step, if verdict.passed { Status::Done } else { Status::Failed }, Some(line), Some(verdict.summary()));

            let mut complaints = None;
            if let Some(reviewer) = reviewer.filter(|_| verdict.passed && round < rounds) {
                match self.review(reviewer, goal, &files).await {
                    Ok(found) => complaints = found,
                    // The Lab's verdict stands without a reviewer.
                    Err(e) if matches!(e.code, Code::Cancelled | Code::Limit) => outcome = Err(e),
                    Err(e) => self.note("lane-1", "No review", e.message),
                }
            }
            passed = verdict.passed && complaints.is_none();
            prompt = match &complaints {
                Some(found) => {
                    format!("{}\n\nIt passed its test, but a reviewer found these problems:\n{found}", prompts::build_on(goal, &files))
                }
                None => checks::repair_prompt(goal, &files, &verdict),
            };
            if best.as_ref().is_none_or(|(_, b)| (verdict.passed, verdict.score) >= (b.passed, b.score)) {
                best = Some((number, verdict));
            }
            if outcome.is_err() {
                break;
            }
        }

        let id = lock(&self.work).as_ref().map(|w| w.artifact.clone());
        if let (Some(id), Some((number, _))) = (&id, &best) {
            store.set_current(id, *number)?;
        }
        let result = match &best {
            None => {
                outcome?;
                return Err(CoreError::new(Code::Upstream, "The model never answered with a complete file."));
            }
            Some((number, v)) if v.passed => {
                let checked = v.checks.iter().filter(|c| c.status != checks::Status::Skip).count();
                format!("Version {number} passed all {checked} checks after {} of work.", crate::util::plural(round as usize, "round"))
            }
            Some((number, v)) => {
                let failing: Vec<_> = v.failing().map(|c| c.title.as_str()).collect();
                format!(
                    "Version {number} is the best of {}, but it still fails: {}.",
                    crate::util::plural(round as usize, "round"),
                    failing.join(", ")
                )
            }
        };
        self.change(|run| run.result = Some(result.clone()));
        outcome.map(|()| result)
    }

    /// What a reviewer wants changed, or nothing.
    async fn review(&self, model: &str, goal: &str, files: &Files) -> Result<Option<String>> {
        self.lane_status("lane-1", Status::Running);
        let call = Call {
            model: model.to_owned(),
            messages: vec![json!({"role": "user", "content": prompts::review(goal, files)})],
            ..Call::default()
        };
        let text = self.talk("lane-1", "Review", &call).await?.text;
        let text = text.trim();
        let fine = text.trim_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case("ok") || text.is_empty();
        Ok((!fine).then(|| cap(text, 4000)))
    }

    /// Saves a draft as the next version of the run's artifact.
    fn keep(&self, draft: Draft, note: &str) -> Result<(String, u32, Files)> {
        let mut work = lock(&self.work);
        let store = &self.inner.store;
        let (artifact, files) = match work.as_ref() {
            Some(old) => {
                let (files, kind, entry) = artifacts::merged(&old.files, draft);
                let files = artifacts::check_files(files)?;
                (store.add_version(&old.artifact, &files, kind, &entry, note)?, files)
            }
            None => {
                let artifact = store.create_artifact(&draft, &json!({"type": "run", "run": self.id}), note)?;
                (artifact, draft.files)
            }
        };
        *work = Some(Workspace { artifact: artifact.id.clone(), version: artifact.current, files: files.clone(), tested: false });
        drop(work);
        self.change(|run| run.artifact = Some(artifact.id.clone()));
        Ok((artifact.id, artifact.current, files))
    }

    pub fn show_artifact(&self, id: &str) {
        self.change(|run| run.artifact = Some(id.to_owned()));
    }

    fn finish(&self, result: Result<String>) {
        let closing = self.inner.quit.is_cancelled();
        self.over.store(true, Ordering::SeqCst);
        self.change(|run| match result {
            Ok(text) => {
                run.result = Some(text);
                run.close(Status::Done, None);
            }
            Err(e) if e.code == Code::Cancelled => {
                run.close(Status::Stopped, Some(if closing { CLOSED.into() } else { "You stopped this run.".into() }));
            }
            Err(e) if e.code == Code::Limit => run.close(Status::Stopped, Some(e.message)),
            Err(e) => run.close(Status::Failed, Some(e.message)),
        });
    }
}

pub const CLOSED: &str = "Vincennes closed while this was running.";

pub fn shuffled(count: usize) -> Result<Vec<usize>> {
    let mut order: Vec<usize> = (0..count).collect();
    for i in (1..count).rev() {
        order.swap(i, (u64::from_le_bytes(random()?) % (i as u64 + 1)) as usize);
    }
    Ok(order)
}

/// Positions in order of rank, each with a reason. `None` unless every answer is ranked once.
fn read_ranking(text: &str, count: usize) -> Option<Vec<(usize, String)>> {
    let v: Value = serde_json::from_str(text.get(text.find('{')?..=text.rfind('}')?)?).ok()?;
    let mut out = Vec::new();
    for label in v["ranking"].as_array()? {
        let label = label.as_str()?.trim().trim_start_matches("Answer").trim();
        let index = (label.len() == 1).then(|| usize::from(label.as_bytes()[0].to_ascii_uppercase().wrapping_sub(b'A')))?;
        out.push((index, clean(v["reasons"][label].as_str().unwrap_or(""), 300)));
    }
    let seen: HashSet<usize> = out.iter().map(|(i, _)| *i).collect();
    (out.len() == count && seen.len() == count && seen.iter().all(|i| *i < count)).then_some(out)
}

// Commands -----------------------------------------------------------------------------------------------------------

impl Inner {
    fn limits(&self, given: Option<LimitsIn>) -> Result<Limits> {
        let given = given.unwrap_or_default();
        let usual = Limits { max_usd: lock(&self.settings).run_limit_usd, ..Limits::default() };
        let limits = Limits {
            max_steps: given.max_steps.unwrap_or(usual.max_steps),
            max_output_tokens: given.max_output_tokens.unwrap_or(usual.max_output_tokens),
            max_usd: given.max_usd.unwrap_or(usual.max_usd),
        };
        if !(1..=1000).contains(&limits.max_steps) || limits.max_output_tokens == 0 || !limits.max_usd.is_finite() || limits.max_usd <= 0.0
        {
            return Err(CoreError::invalid("A run needs limits above zero, and at most 1000 steps."));
        }
        Ok(limits)
    }

    pub fn check_member(&self, model: &str, tools: &[Tool]) -> Result<()> {
        if model.trim().is_empty() {
            return Err(CoreError::invalid("Pick a model first."));
        }
        if tools.iter().any(|t| t.needs_helper()) && lock(&self.link).is_none() {
            return Err(CoreError::invalid("Files, commands and your own tools need the Vincennes helper.")
                .hint("Connect it from the Engines page."));
        }
        Ok(())
    }

    /// True when a model takes tool definitions itself. The others get them as text.
    pub fn calls_tools(&self, model: &str) -> bool {
        self.model(model).map_or(!engines::is_free(model), |m| m.can("supportsFunctionCalling"))
    }

    /// Another model than the ones in use, for a second opinion: the one that was asked for, the
    /// person's critic, or the first one that costs nothing. Venice's default comes last.
    pub fn second_opinion(&self, wanted: Option<&str>, busy: &[String]) -> Option<Model> {
        let all = self.all_models();
        let text = || all.iter().filter(|m| m.kind == "text" && !m.offline);
        if let Some(wanted) = wanted.map(str::trim).filter(|w| !w.is_empty()) {
            let low = wanted.to_lowercase();
            return text()
                .find(|m| m.id == wanted || m.name.to_lowercase() == low)
                .or_else(|| text().find(|m| m.name.to_lowercase().contains(&low)))
                .cloned();
        }
        let critic = lock(&self.settings).critic_model.clone();
        let free = |m: &&Model| m.context_tokens.is_none_or(|c| c > 8000);
        text()
            .find(|m| Some(&m.id) == critic.as_ref())
            .or_else(|| text().filter(|m| engines::is_free(&m.id) && !busy.contains(&m.id)).find(free))
            .cloned()
            .or_else(|| self.default_model("text"))
    }

    pub fn run_start(self: &Arc<Self>, spec: Spec) -> Result<Run> {
        self.start_run(spec, Origin::Person, None).map(|handle| handle.snapshot())
    }

    pub fn start_run(self: &Arc<Self>, spec: Spec, origin: Origin, opening: Option<Opening>) -> Result<Arc<Handle>> {
        let mut lanes: Vec<(String, String)> = Vec::new();
        let (goal, limits) = match &spec {
            Spec::Arena { prompt, models, judge_model, .. } => {
                if !(2..=6).contains(&models.len()) {
                    return Err(CoreError::invalid("Compare between 2 and 6 models."));
                }
                for model in models {
                    self.check_member(model, &[])?;
                    lanes.push((self.model_name(model), model.clone()));
                }
                lanes.extend(judge_model.iter().map(|m| ("Judge".to_owned(), m.clone())));
                (prompt, None)
            }
            Spec::Agent { goal, model, tools, limits, .. } => {
                self.check_member(model, tools)?;
                lanes.push(("Agent".into(), model.clone()));
                (goal, *limits)
            }
            Spec::Crew { goal, members, limits, .. } => {
                if !(2..=8).contains(&members.len()) {
                    return Err(CoreError::invalid("A crew needs between 2 and 8 members."));
                }
                for m in members {
                    self.check_member(&m.model, &m.tools)?;
                    lanes.push((clean(&m.name, 80), m.model.clone()));
                }
                (goal, *limits)
            }
            Spec::Build { goal, model, reviewer_model, artifact, limits, .. } => {
                self.check_member(model, &[])?;
                if let Some(id) = artifact {
                    self.store.artifact(id)?;
                }
                lanes.push(("Builder".into(), model.clone()));
                lanes.extend(reviewer_model.iter().map(|m| ("Reviewer".to_owned(), m.clone())));
                (goal, *limits)
            }
            Spec::Fuse { prompt, models, lead_model, limits, .. } => {
                if !(2..=6).contains(&models.len()) {
                    return Err(CoreError::invalid("Fuse the answers of 2 to 6 models. The same one may be there twice."));
                }
                for model in models {
                    self.check_member(model, &[])?;
                    lanes.push((self.model_name(model), model.clone()));
                }
                self.check_member(lead_model, &[])?;
                lanes.push(("Lead".into(), lead_model.clone()));
                (prompt, *limits)
            }
            Spec::Refine { prompt, model, critic_model, limits, .. } => {
                self.check_member(model, &[])?;
                lanes.push(("Writer".into(), model.clone()));
                lanes.push(("Critic".into(), critic_model.clone().unwrap_or_else(|| model.clone())));
                (prompt, *limits)
            }
            Spec::Proof { prompts, model, judge_model, limits, .. } => {
                if !(1..=8).contains(&prompts.len()) || prompts.iter().any(|p| p.trim().is_empty()) {
                    return Err(CoreError::invalid("Give between 1 and 8 prompts to try."));
                }
                self.check_member(model, &[])?;
                self.check_member(judge_model, &[])?;
                lanes.push(("Without the boost".into(), model.clone()));
                lanes.push(("With the boost".into(), model.clone()));
                lanes.push(("Judge".into(), judge_model.clone()));
                (&prompts[0], *limits)
            }
            Spec::Code { goal, folder, model, check, reviewer_model, limits, .. } => {
                self.check_member(model, &[Tool::RunCommand])?;
                if !matches!(engines::route(model), engines::Route::Cli { .. }) {
                    return Err(CoreError::invalid("Pick one of your command-line tools for this."));
                }
                if folder.trim().is_empty() {
                    return Err(CoreError::invalid("Choose a folder first."));
                }
                if let Some(check) = check.as_deref().filter(|c| !c.trim().is_empty()) {
                    if let Err(why) = crate::mactools::split_command(check) {
                        return Err(CoreError::invalid(format!("That check can't be run: {why}.")));
                    }
                }
                lanes.push((self.model_name(model), model.clone()));
                lanes.extend(reviewer_model.iter().map(|m| ("Reviewer".to_owned(), m.clone())));
                (goal, *limits)
            }
            Spec::Tools { text, tools, .. } => {
                if tools.iter().any(|t| t.needs_helper()) {
                    self.check_member("tools", tools)?;
                }
                lanes.push(("Tools".into(), String::new()));
                (text, None)
            }
        };
        if goal.trim().is_empty() {
            return Err(CoreError::invalid("Say what this run should do."));
        }
        let limits = self.limits(limits)?;
        self.ready_to_ask(lanes.iter().map(|(_, model)| model.as_str()))?;
        let at = now();
        let first_waves = match &spec {
            Spec::Arena { models, .. } | Spec::Fuse { models, .. } => models.len(),
            Spec::Proof { .. } => 2,
            Spec::Crew { members, mode: Mode::Panel, .. } => members.len() - 1,
            _ => 1,
        };
        let run = Run {
            id: new_id()?,
            title: clean(if origin == Origin::Relay { "Tools for the Venice site" } else { goal }, 80),
            status: Status::Running,
            reason: None,
            lanes: lanes
                .into_iter()
                .enumerate()
                .map(|(i, (name, model))| Lane {
                    id: format!("lane-{i}"),
                    name,
                    model,
                    status: if i < first_waves { Status::Running } else { Status::Waiting },
                    steps: Vec::new(),
                })
                .collect(),
            result: None,
            artifact: None,
            usage: RunUsage::default(),
            approvals: Vec::new(),
            origin,
            created_at: at.clone(),
            updated_at: at,
            spec,
        };
        let handle = Arc::new(Handle {
            inner: self.clone(),
            id: run.id.clone(),
            cancel: self.quit.child_token(),
            budget: Budget::new(limits),
            work: Mutex::default(),
            folder: run.spec.folder().map(str::to_owned),
            mcp: Mutex::default(),
            ended: CancellationToken::new(),
            opening,
            run: Mutex::new(run.clone()),
            changed: Notify::new(),
            over: AtomicBool::new(false),
            deleted: AtomicBool::new(false),
            answers: Mutex::default(),
            standing: Mutex::default(),
        });
        handle.save();
        lock(&self.runs).insert(run.id.clone(), handle.clone());
        let (inner, worker) = (self.clone(), handle.clone());
        self.spawn(async move {
            let work = async {
                let result = worker.drive().await;
                worker.finish(result);
            };
            tokio::join!(work, worker.report());
            lock(&inner.runs).remove(&worker.id);
            worker.ended.cancel();
        });
        Ok(handle)
    }

    pub fn run_get(&self, id: &str) -> Result<Run> {
        let live = lock(&self.runs).get(id).cloned();
        live.map_or_else(|| self.store.doc("run", id), |h| Ok(h.snapshot()))
    }

    pub fn run_list(&self) -> Result<Vec<Value>> {
        let live: HashMap<String, Value> = lock(&self.runs).iter().map(|(id, h)| (id.clone(), h.snapshot().summary())).collect();
        let saved: Vec<Value> = self.store.summaries("run")?;
        Ok(saved
            .into_iter()
            .filter(|s| matches!(s["origin"].as_str(), None | Some("person")))
            .map(|s| s["id"].as_str().and_then(|id| live.get(id)).cloned().unwrap_or(s))
            .collect())
    }

    pub fn run_cancel(&self, id: &str) -> Result<()> {
        let live = lock(&self.runs).get(id).cloned();
        match live {
            Some(handle) => handle.cancel.cancel(),
            None => drop(self.store.doc::<Run>("run", id)?),
        }
        Ok(())
    }

    pub fn run_delete(&self, id: &str) -> Result<()> {
        // Out of the table at once, so that the run is gone even while its worker winds down.
        let live = lock(&self.runs).remove(id);
        let Some(handle) = live else { return self.store.delete_doc("run", id) };
        handle.cancel.cancel();
        // Holding the run keeps a last save from bringing it back.
        let _run = lock(&handle.run);
        handle.deleted.store(true, Ordering::SeqCst);
        self.store.delete_doc("run", id)
    }

    pub fn run_approve(&self, run: &str, approval: &str, decision: Decision) -> Result<()> {
        let handle = lock(&self.runs).get(run).cloned().ok_or_else(|| CoreError::invalid("This run is over."))?;
        let answer = lock(&handle.answers).remove(approval).ok_or_else(|| CoreError::invalid("That question is already settled."))?;
        let _ = answer.send(decision);
        Ok(())
    }

    pub fn lab_answer(&self, request: &str, answer: std::result::Result<Value, String>) -> Result<()> {
        let waiting = lock(&self.lab_waits).remove(request);
        let waiting = waiting.ok_or_else(|| CoreError::invalid("Nothing is waiting for this test any more."))?;
        let _ = waiting.send(answer);
        Ok(())
    }

    /// Runs that were cut short by the app closing, told as such.
    pub fn recover_runs(&self) -> Result<()> {
        for mut run in self.store.docs::<Run>("run")? {
            if matches!(run.status, Status::Running | Status::Waiting) {
                run.close(Status::Stopped, Some(CLOSED.into()));
                self.store.put_doc("run", &run.title, &run.summary(), &run)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rankings_must_be_complete() {
        let good = "Sure:\n```json\n{\"ranking\":[\"B\",\"Answer A\"],\"reasons\":{\"B\":\"clear\"}}\n```";
        assert_eq!(read_ranking(good, 2), Some(vec![(1, "clear".into()), (0, String::new())]));
        for bad in
            ["", "}{", "{}", r#"{"ranking":["A"]}"#, r#"{"ranking":["A","A"]}"#, r#"{"ranking":["A","Z"]}"#, r#"{"ranking":["A","é"]}"#]
        {
            assert_eq!(read_ranking(bad, 2), None, "{bad}");
        }
    }

    #[test]
    fn shuffles_keep_everything() {
        let mut order = shuffled(6).unwrap();
        order.sort_unstable();
        assert_eq!(order, [0, 1, 2, 3, 4, 5]);
    }
}
