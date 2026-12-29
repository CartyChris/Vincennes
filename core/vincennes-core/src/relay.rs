//! Guided relay: prompts for the person to paste into their own Venice session.
//!
//! Nothing here sends anything. The person pastes, presses Send and copies the answer back.

use crate::artifacts;
use crate::checks::{self, Verdict};
use crate::error::{CoreError, Result};
use crate::util::{cap, clean, new_id, now};
use crate::{prompts, Inner};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Build,
    Steps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Ready,
    WaitingCopy,
    Testing,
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
    pub created_at: String,
}

#[derive(Deserialize)]
pub struct Start {
    kind: Kind,
    #[serde(default)]
    goal: String,
    #[serde(default)]
    steps: Vec<Step>,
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

    pub fn relay_start(&self, args: Start) -> Result<Relay> {
        let steps = match args.kind {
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
            created_at: now(),
        })
    }

    pub fn relay_sent(&self, id: &str) -> Result<Relay> {
        let mut relay = self.relay_get(id)?;
        if !matches!(relay.state, State::Ready | State::WaitingCopy) {
            return Err(wrong_moment());
        }
        relay.state = State::WaitingCopy;
        self.save_relay(relay)
    }

    pub fn relay_capture(&self, id: &str, text: &str) -> Result<Relay> {
        let mut relay = self.relay_get(id)?;
        // The person may copy the answer without telling us that they pasted the prompt.
        if !matches!(relay.state, State::Ready | State::WaitingCopy) {
            return Err(wrong_moment());
        }
        if text.trim().is_empty() {
            return Err(CoreError::invalid("The clipboard is empty. Copy Venice's answer first."));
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
