//! Guided relay: prompts for the person to paste into their own Venice session.
//!
//! Nothing here sends anything. The person pastes, presses Send and copies the answer back. That holds
//! for tools too: the model on the site writes down which tool it wants, Vincennes runs it on the Mac
//! after asking, and the person carries the result back.

use crate::artifacts;
use crate::boost::Boost;
use crate::checks::{self, Verdict};
use crate::engine::{Origin, Spec, Status};
use crate::error::{CoreError, Result};
use crate::tools::{self, Tool};
use crate::util::{cap, clean, new_id, now};
use crate::{prompts, textools, Inner};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

/// How often tools may be used in one relay. Each time costs the person two pastes.
const MAX_TURNS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Build,
    Steps,
    /// One request with a boosted prompt, tools, and a check of the answer.
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Ready,
    WaitingCopy,
    Testing,
    /// Vincennes is running tools for the site.
    Working,
    Done,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub title: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Relay {
    pub id: String,
    pub kind: Kind,
    pub goal: String,
    pub state: State,
    pub step: usize,
    pub steps: Vec<Step>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    pub round: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// The run that uses the tools, while it goes on and after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// What the rule check found in the last answer: findings and a follow-up prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<Value>,
    pub created_at: String,
}

#[derive(Deserialize)]
pub struct Start {
    kind: Kind,
    #[serde(default)]
    goal: String,
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(default)]
    boost: Option<Boost>,
    #[serde(default)]
    tools: Vec<Tool>,
    #[serde(default)]
    folder: Option<String>,
}

/// Which tools make sense when a person carries every message. The others need a run of their own.
fn carried(tool: Tool) -> bool {
    !tool.in_workspace()
}

fn wrong_moment() -> CoreError {
    CoreError::invalid("This relay is not at that point.")
}

impl Inner {
    fn save_relay(&self, relay: Relay) -> Result<Relay> {
        self.store.put_doc("relay", &clean(&relay.goal, 200), &Value::Null, &relay)?;
        Ok(relay)
    }

    pub fn relay_get(&self, id: &str) -> Result<Relay> {
        self.store.doc("relay", id)
    }

    pub fn relay_start(self: &Arc<Self>, args: Start) -> Result<Relay> {
        if args.kind == Kind::Agent {
            return self.relay_agent(args);
        }
        let steps = match args.kind {
            Kind::Agent => Vec::new(),
            Kind::Build if args.goal.trim().is_empty() => return Err(CoreError::invalid("Say what to build first.")),
            Kind::Build => vec![Step { title: "Build".into(), prompt: prompts::build(&args.goal), answer: None }],
            Kind::Steps => args.steps.into_iter().map(|s| Step { title: clean(&s.title, 200), answer: None, ..s }).collect(),
        };
        if steps.is_empty() || steps.len() > 100 || steps.iter().any(|s| s.prompt.trim().is_empty()) {
            return Err(CoreError::invalid("A relay needs between 1 and 100 steps, each with a prompt."));
        }
        self.save_relay(Relay {
            id: new_id()?,
            kind: args.kind,
            goal: args.goal,
            state: State::Ready,
            step: 0,
            steps,
            artifact: None,
            round: 1,
            tools: Vec::new(),
            folder: None,
            run: None,
            check: None,
            created_at: now(),
        })
    }

    fn relay_agent(self: &Arc<Self>, args: Start) -> Result<Relay> {
        if args.goal.trim().is_empty() {
            return Err(CoreError::invalid("Write what you want to ask first."));
        }
        let mut tools: Vec<Tool> = args.tools.into_iter().filter(|t| carried(*t)).collect();
        let folder = args.folder.map(|f| f.trim().to_owned()).filter(|f| !f.is_empty());
        if folder.is_none() {
            tools.retain(|t| !t.on_disk());
        }
        if tools.iter().any(|t| t.needs_helper()) && crate::util::lock(&self.link).is_none() {
            return Err(CoreError::invalid("Files, commands and your own tools need the Vincennes helper.")
                .hint("Connect it from the Engines page."));
        }
        let boost = args.boost.unwrap_or_else(|| crate::util::lock(&self.settings).boost.clone());
        let theirs = tools.contains(&Tool::McpTools);
        let mut relay = Relay {
            id: new_id()?,
            kind: Kind::Agent,
            goal: args.goal.trim().to_owned(),
            state: if theirs { State::Working } else { State::Ready },
            step: 0,
            steps: Vec::new(),
            artifact: None,
            round: 1,
            tools,
            folder,
            run: None,
            check: None,
            created_at: now(),
        };
        if !theirs {
            let prompt = self.site_prompt(&relay, &boost, &[])?;
            relay.steps.push(Step { title: "Ask".into(), prompt, answer: None });
            return self.save_relay(relay);
        }
        // The person's own tools have to be asked for first.
        let (inner, id) = (self.clone(), relay.id.clone());
        let relay = self.save_relay(relay)?;
        self.spawn(async move {
            let more = inner.mcp_definitions().await;
            let _ = inner.change_relay(&id, |relay| {
                let prompt = inner.site_prompt(relay, &boost, &more)?;
                relay.steps.push(Step { title: "Ask".into(), prompt, answer: None });
                relay.state = State::Ready;
                Ok(())
            });
        });
        Ok(relay)
    }

    /// Everything for the first message: the request, the boost, and how to ask for a tool.
    fn site_prompt(&self, relay: &Relay, boost: &Boost, more: &[Value]) -> Result<String> {
        let mut prompt =
            if boost.on { self.compose(&relay.goal, boost)?["text"].as_str().unwrap_or("").to_owned() } else { relay.goal.clone() };
        let mut offered = tools::definitions(&relay.tools);
        offered.extend(more.iter().cloned());
        if !offered.is_empty() {
            prompt.push_str(&format!("\n\n---\n{}", textools::instructions(&offered, true)));
            if let Some(folder) = &relay.folder {
                prompt.push_str(&format!("\nThe folder I chose is {folder}. Paths are inside it."));
            }
        }
        Ok(prompt)
    }

    /// Changes a relay in the background and tells the shell.
    fn change_relay(&self, id: &str, edit: impl FnOnce(&mut Relay) -> Result<()>) -> Result<()> {
        let mut relay = self.relay_get(id)?;
        edit(&mut relay)?;
        let relay = self.save_relay(relay)?;
        self.bus.emit(json!({"event": "relay.updated", "relay": relay}));
        Ok(())
    }

    /// Takes an answer from the site: runs the tools it asks for, or checks it when it is the last one.
    fn relay_answer(self: &Arc<Self>, mut relay: Relay, text: &str) -> Result<Relay> {
        let at = relay.step;
        relay.steps[at].answer = Some(cap(text, 1_000_000));
        let calls = if relay.tools.is_empty() { Vec::new() } else { textools::calls(text, &[]).1 };
        if calls.is_empty() {
            relay.check = Some(self.quick_check(text));
            relay.state = State::Done;
            return self.save_relay(relay);
        }
        if relay.steps.len() >= MAX_TURNS {
            return Err(
                CoreError::invalid("This relay has used tools many times already.").hint("Ask the model on the site for its final answer.")
            );
        }
        let spec = Spec::Tools { text: cap(text, 200_000), tools: relay.tools.clone(), folder: relay.folder.clone() };
        let handle = self.start_run(spec, Origin::Relay, None)?;
        relay.run = Some(handle.id.clone());
        relay.state = State::Working;
        let relay = self.save_relay(relay)?;
        let (inner, id) = (self.clone(), relay.id.clone());
        self.spawn(async move {
            handle.ended.cancelled().await;
            let run = handle.snapshot();
            let _ = inner.change_relay(&id, |relay| {
                if relay.state != State::Working || relay.run.as_deref() != Some(run.id.as_str()) {
                    return Err(wrong_moment());
                }
                let prompt = match (run.status, run.result) {
                    (Status::Done, Some(result)) => result,
                    _ => {
                        let why = run.reason.unwrap_or_default();
                        format!("The tools were not run. {why}\n\nAnswer as well as you can without them, and say what you couldn't check.")
                    }
                };
                relay.steps.push(Step { title: "Bring back the results".into(), prompt, answer: None });
                relay.step = relay.steps.len() - 1;
                relay.state = State::Ready;
                Ok(())
            });
        });
        Ok(relay)
    }

    /// One more message in the same conversation, such as the corrections from a check.
    pub fn relay_again(&self, id: &str, prompt: &str) -> Result<Relay> {
        let mut relay = self.relay_get(id)?;
        if relay.kind != Kind::Agent || relay.state != State::Done {
            return Err(wrong_moment());
        }
        if prompt.trim().is_empty() {
            return Err(CoreError::invalid("Write a message first."));
        }
        relay.steps.push(Step { title: format!("Follow-up {}", relay.round), prompt: prompt.to_owned(), answer: None });
        relay.round += 1;
        relay.step = relay.steps.len() - 1;
        relay.state = State::Ready;
        relay.check = None;
        self.save_relay(relay)
    }

    /// Relays whose tools were cut short by the app closing can go on.
    pub fn recover_relays(&self) -> Result<()> {
        for mut relay in self.store.docs::<Relay>("relay")? {
            if relay.state != State::Working {
                continue;
            }
            if relay.steps.is_empty() {
                let boost = crate::util::lock(&self.settings).boost.clone();
                relay.tools.retain(|t| *t != Tool::McpTools);
                let prompt = self.site_prompt(&relay, &boost, &[])?;
                relay.steps.push(Step { title: "Ask".into(), prompt, answer: None });
                relay.state = State::Ready;
            } else {
                // The answer is still there to be copied again.
                relay.state = State::WaitingCopy;
            }
            self.save_relay(relay)?;
        }
        Ok(())
    }

    pub fn relay_sent(&self, id: &str) -> Result<Relay> {
        let mut relay = self.relay_get(id)?;
        if !matches!(relay.state, State::Ready | State::WaitingCopy) {
            return Err(wrong_moment());
        }
        relay.state = State::WaitingCopy;
        self.save_relay(relay)
    }

    pub fn relay_capture(self: &Arc<Self>, id: &str, text: &str) -> Result<Relay> {
        let mut relay = self.relay_get(id)?;
        // The person may copy the answer without telling us that they pasted the prompt.
        if !matches!(relay.state, State::Ready | State::WaitingCopy) {
            return Err(wrong_moment());
        }
        if text.trim().is_empty() {
            return Err(CoreError::invalid("The clipboard is empty. Copy Venice's answer first."));
        }
        if relay.kind == Kind::Agent {
            return self.relay_answer(relay, text);
        }
        if relay.kind == Kind::Build {
            let draft = artifacts::main_draft(text).ok_or_else(|| {
                CoreError::invalid("There is no complete code in what you copied.")
                    .hint("Use the copy button under Venice's answer, so that the whole answer is copied.")
            })?;
            let artifact = match &relay.artifact {
                Some(id) => {
                    let (_, old) = self.store.files(id, None)?;
                    let (files, kind, entry) = artifacts::merged(&old, draft);
                    self.store.add_version(id, &artifacts::check_files(files)?, kind, &entry, "Repaired after a test")?
                }
                None => self.store.create_artifact(&draft, &json!({"type": "site", "relay": relay.id}), "First version")?,
            };
            relay.artifact = Some(artifact.id);
            relay.state = State::Testing;
        }
        let at = relay.step;
        relay.steps[at].answer = Some(cap(text, 1_000_000));
        if relay.kind == Kind::Steps {
            if at + 1 < relay.steps.len() {
                relay.step += 1;
                relay.state = State::Ready;
            } else {
                relay.state = State::Done;
            }
        }
        self.save_relay(relay)
    }

    pub fn relay_tested(&self, id: &str, verdict: &Verdict) -> Result<Relay> {
        let mut relay = self.relay_get(id)?;
        let (State::Testing, Some(artifact)) = (relay.state, &relay.artifact) else { return Err(wrong_moment()) };
        if verdict.passed {
            relay.state = State::Done;
        } else {
            let (_, files) = self.store.files(artifact, None)?;
            let prompt = checks::repair_prompt(&relay.goal, &files, verdict);
            relay.steps.push(Step { title: format!("Repair {}", relay.round), prompt, answer: None });
            relay.round += 1;
            relay.step = relay.steps.len() - 1;
            relay.state = State::Ready;
        }
        self.save_relay(relay)
    }
}
