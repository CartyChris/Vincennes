//! The person's command-line tools as models and as workers.
//!
//! Each tool keeps its own sign-in and its own rules. To answer a question, it starts in an empty
//! folder with its tools off or read-only. To work, it starts in the folder the person chose and may
//! change files there. No flag that skips a tool's own safety checks is ever used.

use crate::place::{Custom, Place};
use crate::proc::{plain, Job, Said};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    /// Claude's stream of JSON, which Qwen Code uses too.
    Claude,
    Codex,
    /// One JSON object with a `response`.
    Gemini,
    OpenCode,
    Plain,
}

struct Known {
    id: &'static str,
    name: &'static str,
    program: &'static str,
    format: Format,
    models: &'static [&'static str],
    /// Can change files in a folder without asking on a terminal.
    works: bool,
}

const KNOWN: &[Known] = &[
    Known {
        id: "claude",
        name: "Claude Code",
        program: "claude",
        format: Format::Claude,
        models: &["opus", "sonnet", "haiku"],
        works: true,
    },
    Known { id: "codex", name: "Codex", program: "codex", format: Format::Codex, models: &[], works: true },
    Known { id: "gemini", name: "Gemini CLI", program: "gemini", format: Format::Gemini, models: &[], works: true },
    Known { id: "qwen", name: "Qwen Code", program: "qwen", format: Format::Claude, models: &[], works: true },
    Known { id: "copilot", name: "GitHub Copilot", program: "copilot", format: Format::Plain, models: &[], works: false },
    Known { id: "opencode", name: "OpenCode", program: "opencode", format: Format::OpenCode, models: &[], works: true },
    Known { id: "goose", name: "Goose", program: "goose", format: Format::Plain, models: &[], works: true },
    Known { id: "grok", name: "Grok", program: "grok", format: Format::Plain, models: &[], works: false },
];

/// What a tool is asked.
#[derive(Debug, Default, Clone)]
pub struct Ask {
    pub model: Option<String>,
    pub system: String,
    pub prompt: String,
    pub effort: Option<String>,
    /// The folder to change files in. Without it, the tool only answers.
    pub work_in: Option<PathBuf>,
}

/// A tool that is ready to be asked.
pub struct Tool {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub models: Vec<String>,
    pub works: bool,
    format: Format,
    custom: Option<Vec<String>>,
}

pub fn known_ids() -> Vec<&'static str> {
    KNOWN.iter().map(|k| k.id).collect()
}

/// Every tool that is installed, the known ones first.
pub fn installed(place: &Place) -> Vec<Tool> {
    let mut customs = place.customs();
    let mut out: Vec<Tool> = KNOWN
        .iter()
        .filter_map(|k| {
            let own: Custom = customs.remove(k.id).unwrap_or_default();
            let models = if own.models.is_empty() { k.models.iter().map(|m| (*m).to_owned()).collect() } else { own.models };
            Some(Tool {
                id: k.id.into(),
                name: k.name.into(),
                path: place.find(k.program)?,
                models,
                works: k.works,
                format: k.format,
                custom: None,
            })
        })
        .collect();
    out.extend(customs.into_iter().filter_map(|(id, c)| {
        let path = place.find(c.command.first()?)?;
        let name = if c.name.is_empty() { id.clone() } else { c.name };
        Some(Tool { id, name, path, models: c.models, works: false, format: Format::Plain, custom: Some(c.command) })
    }));
    out
}

pub fn find(place: &Place, id: &str) -> Option<Tool> {
    installed(place).into_iter().find(|t| t.id == id)
}

/// Longer than this goes through standard input or not at all, because arguments have a limit.
const MAX_ARGUMENT: usize = 200_000;
const ANSWER: &str = "Answer the request above.";

impl Tool {
    /// The arguments and what goes to standard input.
    fn arguments(&self, ask: &Ask) -> Result<(Vec<String>, String), String> {
        let works = ask.work_in.is_some();
        if works && !self.works {
            return Err(format!("{} can't change files from here. Pick another tool for this.", self.name));
        }
        let mut args: Vec<String> = Vec::new();
        let mut add = |parts: &[&str]| args.extend(parts.iter().map(|p| (*p).to_owned()));
        // One text for tools that take no system prompt.
        let both =
            if ask.system.trim().is_empty() { ask.prompt.clone() } else { format!("{}\n\n---\n\n{}", ask.system.trim(), ask.prompt) };
        let model = ask.model.as_deref().filter(|m| !m.is_empty());
        if model.is_some_and(|m| m.starts_with('-') || m.len() > 200 || m.chars().any(char::is_control)) {
            return Err("That isn't the name of a model.".into());
        }
        let effort = ask.effort.as_deref().filter(|e| matches!(*e, "low" | "medium" | "high" | "xhigh" | "max"));
        let input = match self.id.as_str() {
            _ if self.custom.is_some() => {
                let command = self.custom.as_deref().unwrap_or_default();
                let has = |mark: &str| command.iter().any(|p| p.contains(mark));
                let (own_system, own_prompt) = (has("{system}"), has("{prompt}"));
                let prompt = if own_system { &ask.prompt } else { &both };
                if own_prompt && prompt.len() > MAX_ARGUMENT {
                    return Err(format!("This is too long for {}.", self.name));
                }
                for part in &command[1..] {
                    // Filled in one pass, so that a prompt holding "{model}" stays as it is.
                    args.push(fill(part, &[("{prompt}", prompt), ("{system}", &ask.system), ("{model}", model.unwrap_or(""))]));
                }
                if own_prompt {
                    String::new()
                } else {
                    prompt.clone()
                }
            }
            "claude" => {
                add(&["-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--no-session-persistence"]);
                let long = ask.system.len() > MAX_ARGUMENT;
                if works {
                    add(&["--permission-mode", "acceptEdits"]);
                } else {
                    add(&["--tools", "", "--strict-mcp-config"]);
                    if !long && !ask.system.trim().is_empty() {
                        add(&["--system-prompt", &ask.system]);
                    }
                }
                model.into_iter().for_each(|m| add(&["--model", m]));
                effort.into_iter().for_each(|e| add(&["--effort", e]));
                if works || long {
                    both
                } else {
                    ask.prompt.clone()
                }
            }
            "codex" => {
                add(&[
                    "exec",
                    "--json",
                    "--ephemeral",
                    "--skip-git-repo-check",
                    "--sandbox",
                    if works { "workspace-write" } else { "read-only" },
                ]);
                model.into_iter().for_each(|m| add(&["-m", m]));
                add(&["-"]);
                both
            }
            "gemini" => {
                add(&[
                    "-p",
                    ANSWER,
                    "--output-format",
                    "json",
                    "--approval-mode",
                    if works { "auto_edit" } else { "plan" },
                    "--skip-trust",
                ]);
                model.into_iter().for_each(|m| add(&["-m", m]));
                both
            }
            "qwen" => {
                add(&[
                    "-p",
                    ANSWER,
                    "--output-format",
                    "stream-json",
                    "--include-partial-messages",
                    "--approval-mode",
                    if works { "auto-edit" } else { "plan" },
                ]);
                model.into_iter().for_each(|m| add(&["-m", m]));
                both
            }
            "copilot" => {
                add(&["-s", "--no-ask-user"]);
                model.into_iter().for_each(|m| add(&[&format!("--model={m}")]));
                both
            }
            "goose" => {
                add(&["run", "--no-session", "-q", "-i", "-", "--output-format", "text"]);
                if !works {
                    add(&["--no-profile", "--max-turns", "3"]);
                }
                model.into_iter().for_each(|m| add(&["--model", m]));
                both
            }
            "opencode" | "grok" => {
                if both.len() > MAX_ARGUMENT {
                    return Err(format!("This is too long for {}.", self.name));
                }
                // So that a prompt that starts with a dash isn't read as an option.
                let text = if both.starts_with('-') { format!(" {both}") } else { both };
                if self.id == "opencode" {
                    add(&["run", "--format", "json", "--agent", if works { "build" } else { "plan" }]);
                    model.into_iter().for_each(|m| add(&["--model", m]));
                    add(&[&text]);
                } else {
                    add(&["--output-format", "plain", "--no-auto-update"]);
                    model.into_iter().for_each(|m| add(&["-m", m]));
                    add(&["-p", &text]);
                }
                String::new()
            }
            _ => return Err("This tool isn't known.".into()),
        };
        Ok((args, input))
    }

    pub fn start(&self, place: &Place, ask: &Ask, empty: &Path) -> Result<Running, String> {
        let (args, input) = self.arguments(ask)?;
        let mut command = Command::new(&self.path);
        command
            .args(args)
            .current_dir(ask.work_in.as_deref().unwrap_or(empty))
            .env("PATH", place.path_variable())
            .env("NO_COLOR", "1")
            .env("TERM", "dumb");
        // Marks of a tool that this helper may itself have been started from.
        for name in ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SSE_PORT", "VENICE_API_KEY"] {
            command.env_remove(name);
        }
        let job = Job::start(command, input.into_bytes(), false).map_err(|e| format!("{} couldn't be started: {e}", self.name))?;
        Ok(Running {
            job,
            reader: Reader::new(self.format),
            name: self.name.clone(),
            errors: Vec::new(),
            held: Vec::new(),
            ready: Default::default(),
            over: false,
        })
    }
}

fn fill(part: &str, values: &[(&str, &str)]) -> String {
    let (mut out, mut rest) = (String::new(), part);
    while let Some((at, (mark, value))) = values.iter().filter_map(|v| Some((rest.find(v.0)?, v))).min_by_key(|(at, _)| *at) {
        out.push_str(&rest[..at]);
        out.push_str(value);
        rest = &rest[at + mark.len()..];
    }
    out + rest
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Text(String),
    /// What the tool thinks or does, for the person to follow.
    Thought(String),
    Usage {
        input: u64,
        output: u64,
    },
    Failed(String),
    Done,
}

/// Reads what a tool prints, line by line.
struct Reader {
    format: Format,
    /// Text came in pieces already, so the whole message that follows is not new.
    pieces: bool,
    spoke: bool,
    whole: String,
}

fn count(v: &Value, names: &[&str]) -> u64 {
    names.iter().filter_map(|n| v[*n].as_u64()).sum()
}

/// A tool's step in a few words.
fn step(name: &str, input: &Value) -> String {
    let about =
        ["file_path", "path", "command", "pattern", "query", "url", "description"].iter().find_map(|k| input[*k].as_str()).unwrap_or("");
    let about: String = about.chars().take(160).collect();
    if about.is_empty() {
        format!("{name}\n")
    } else {
        format!("{name}: {about}\n")
    }
}

impl Reader {
    fn new(format: Format) -> Self {
        Self { format, pieces: false, spoke: false, whole: String::new() }
    }

    fn say(&mut self, text: &str, out: &mut Vec<Event>) {
        if !text.is_empty() {
            self.spoke = true;
            out.push(Event::Text(text.to_owned()));
        }
    }

    fn line(&mut self, line: &str) -> Vec<Event> {
        let mut out = Vec::new();
        if self.format == Format::Gemini {
            self.whole.push_str(line);
            self.whole.push('\n');
            return out;
        }
        if self.format == Format::Plain {
            self.say(&format!("{}\n", plain(line)), &mut out);
            return out;
        }
        // Notes between the lines of JSON are not part of the answer.
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { return out };
        match self.format {
            Format::Claude => self.claude(&v, &mut out),
            Format::Codex => self.codex(&v, &mut out),
            _ => self.opencode(&v, &mut out),
        }
        out
    }

    fn claude(&mut self, v: &Value, out: &mut Vec<Event>) {
        match v["type"].as_str() {
            Some("stream_event") => {
                let event = &v["event"];
                if event["type"] == "content_block_start" && event["content_block"]["type"] == "text" && self.spoke {
                    self.say("\n\n", out);
                }
                match event["delta"]["type"].as_str() {
                    Some("text_delta") => {
                        self.pieces = true;
                        self.say(event["delta"]["text"].as_str().unwrap_or(""), out);
                    }
                    Some("thinking_delta") => out.push(Event::Thought(event["delta"]["thinking"].as_str().unwrap_or("").to_owned())),
                    _ => {}
                }
            }
            Some("assistant") => {
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") if !self.pieces => self.say(block["text"].as_str().unwrap_or(""), out),
                        Some("tool_use") => out.push(Event::Thought(step(block["name"].as_str().unwrap_or("Tool"), &block["input"]))),
                        _ => {}
                    }
                }
            }
            Some("result") => {
                let usage = &v["usage"];
                let input = count(usage, &["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"]);
                out.push(Event::Usage { input, output: count(usage, &["output_tokens"]) });
                let text = v["result"].as_str().unwrap_or("");
                if v["is_error"] == true {
                    out.push(Event::Failed(if text.is_empty() {
                        v["subtype"].as_str().unwrap_or("It stopped with an error.").replace('_', " ")
                    } else {
                        text.to_owned()
                    }));
                } else if !self.spoke {
                    self.say(text, out);
                }
            }
            _ => {}
        }
    }

    fn codex(&mut self, v: &Value, out: &mut Vec<Event>) {
        let item = &v["item"];
        match v["type"].as_str() {
            Some("item.completed") => match item["type"].as_str() {
                Some("agent_message") => {
                    if self.spoke {
                        self.say("\n\n", out);
                    }
                    self.say(item["text"].as_str().unwrap_or(""), out);
                }
                Some("reasoning") => out.push(Event::Thought(format!("{}\n", item["text"].as_str().unwrap_or("")))),
                Some("file_change") => {
                    for change in item["changes"].as_array().into_iter().flatten() {
                        out.push(Event::Thought(step("Changed", change)));
                    }
                }
                _ => {}
            },
            Some("item.started") if item["type"] == "command_execution" => out.push(Event::Thought(step("Ran", item))),
            Some("turn.completed") => {
                out.push(Event::Usage { input: count(&v["usage"], &["input_tokens"]), output: count(&v["usage"], &["output_tokens"]) });
            }
            Some("turn.failed") => {
                out.push(Event::Failed(v["error"]["message"].as_str().unwrap_or("It stopped with an error.").to_owned()))
            }
            // It tries again by itself after most of these, so only the end decides.
            Some("error") => self.whole = v["message"].as_str().unwrap_or("").to_owned(),
            _ => {}
        }
    }

    fn opencode(&mut self, v: &Value, out: &mut Vec<Event>) {
        let part = &v["part"];
        match v["type"].as_str() {
            Some("text") => {
                if self.spoke {
                    self.say("\n\n", out);
                }
                self.say(part["text"].as_str().unwrap_or(""), out);
            }
            Some("tool_use") => out.push(Event::Thought(step(part["tool"].as_str().unwrap_or("Tool"), &part["state"]["input"]))),
            Some("step_finish") => {
                let t = &part["tokens"];
                out.push(Event::Usage {
                    input: count(t, &["input"]) + count(&t["cache"], &["read", "write"]),
                    output: count(t, &["output", "reasoning"]),
                });
            }
            Some("error") => {
                let e = &v["error"];
                out.push(Event::Failed(
                    e["data"]["message"]
                        .as_str()
                        .or(e["message"].as_str())
                        .or(e["name"].as_str())
                        .unwrap_or("It stopped with an error.")
                        .to_owned(),
                ));
            }
            _ => {}
        }
    }

    /// What can only be told once the program has ended.
    fn end(&mut self, code: Option<i32>, errors: &str) -> Vec<Event> {
        let mut out = Vec::new();
        if self.format == Format::Gemini {
            // Warnings can stand before the object.
            let found =
                self.whole.find('{').and_then(|at| serde_json::Deserializer::from_str(&self.whole[at..]).into_iter::<Value>().next()?.ok());
            if let Some(v) = found {
                for model in v["stats"]["models"].as_object().into_iter().flatten().map(|(_, m)| m) {
                    out.push(Event::Usage {
                        input: count(&model["tokens"], &["prompt"]),
                        output: count(&model["tokens"], &["candidates", "thoughts"]),
                    });
                }
                if let Some(problem) = v["error"]["message"].as_str() {
                    out.push(Event::Failed(problem.to_owned()));
                    return out;
                }
                self.say(v["response"].as_str().unwrap_or(""), &mut out);
            }
        }
        if code != Some(0) || !self.spoke {
            let said: Vec<&str> = errors.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            let from_errors = said[said.len().saturating_sub(4)..].join(" ");
            let from_output = if self.format == Format::Codex { self.whole.clone() } else { String::new() };
            let why = [from_output, from_errors].into_iter().find(|w| !w.is_empty());
            out.push(Event::Failed(
                why.unwrap_or_else(|| "It ended without an answer. Try it once in Terminal, to see whether it is signed in.".into()),
            ));
        }
        out
    }
}

pub struct Running {
    job: Job,
    reader: Reader,
    name: String,
    errors: Vec<u8>,
    held: Vec<u8>,
    ready: std::collections::VecDeque<Event>,
    over: bool,
}

const MAX_LINE: usize = 32 * 1024 * 1024;

impl Running {
    /// The next event. After `Failed` or `Done` there is nothing more.
    pub async fn next(&mut self) -> Event {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return match event {
                    Event::Failed(why) => {
                        self.job.stop();
                        self.ready.clear();
                        let why: String = plain(&why).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(600).collect();
                        Event::Failed(format!("{}: {why}", self.name))
                    }
                    event => event,
                };
            }
            if self.over {
                return Event::Done;
            }
            match self.job.next().await {
                Said::Out(bytes) => {
                    self.held.extend(bytes);
                    let Some(end) = self.held.iter().rposition(|b| *b == b'\n') else {
                        if self.held.len() > MAX_LINE {
                            self.ready.push_back(Event::Failed("It sent a line that is too long.".into()));
                        }
                        continue;
                    };
                    let rest = self.held.split_off(end + 1);
                    let whole = std::mem::replace(&mut self.held, rest);
                    for line in String::from_utf8_lossy(&whole).lines() {
                        self.ready.extend(self.reader.line(line));
                    }
                }
                Said::Err(bytes) => {
                    self.errors.extend(bytes);
                    let extra = self.errors.len().saturating_sub(32 * 1024);
                    self.errors.drain(..extra);
                }
                Said::Exit(code) => {
                    self.over = true;
                    let last = std::mem::take(&mut self.held);
                    if !last.is_empty() {
                        self.ready.extend(self.reader.line(&String::from_utf8_lossy(&last)));
                    }
                    self.ready.extend(self.reader.end(code, &plain(&String::from_utf8_lossy(&self.errors))));
                }
            }
        }
    }
}

/// One event in the shape of an OpenAI stream, which the app reads like any other model.
pub fn as_chunk(event: &Event) -> Value {
    match event {
        Event::Text(text) => json!({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}]}),
        Event::Thought(text) => json!({"choices": [{"index": 0, "delta": {"reasoning_content": text}, "finish_reason": null}]}),
        Event::Usage { input, output } => json!({"choices": [], "usage": {"prompt_tokens": input, "completion_tokens": output}}),
        Event::Failed(why) => json!({"error": {"message": why}}),
        Event::Done => json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(id: &str) -> Tool {
        let k = KNOWN.iter().find(|k| k.id == id).unwrap();
        Tool { id: id.into(), name: k.name.into(), path: "/x".into(), models: vec![], works: k.works, format: k.format, custom: None }
    }

    fn read(format: Format, lines: &[&str], code: i32, errors: &str) -> Vec<Event> {
        let mut reader = Reader::new(format);
        let mut out: Vec<Event> = lines.iter().flat_map(|l| reader.line(l)).collect();
        out.extend(reader.end(Some(code), errors));
        out
    }

    fn text(events: &[Event]) -> String {
        events.iter().filter_map(|e| if let Event::Text(t) = e { Some(t.as_str()) } else { None }).collect()
    }

    #[test]
    fn no_tool_is_told_to_skip_its_own_checks() {
        for k in KNOWN {
            for work_in in [None, Some(PathBuf::from("/tmp"))] {
                let ask = Ask {
                    model: Some("m".into()),
                    system: "Be brief.".into(),
                    prompt: "Hello".into(),
                    effort: Some("high".into()),
                    work_in: work_in.clone(),
                };
                let Ok((args, input)) = tool(k.id).arguments(&ask) else {
                    assert!(work_in.is_some() && !k.works, "{}", k.id);
                    continue;
                };
                let all = args.join(" ");
                for bad in ["dangerously", "yolo", "bypass", "allow-all", "always-approve", "full-access", "--auto ", "--full-auto"] {
                    assert!(!all.contains(bad), "{}: {all}", k.id);
                }
                assert!(all.contains("Hello") || input.contains("Hello"), "{}: the prompt is lost", k.id);
                assert!(all.contains("Be brief.") || input.contains("Be brief."), "{}: the system prompt is lost", k.id);
                assert!(args.iter().any(|a| a == "m" || a == "--model=m"), "{}: the model is lost", k.id);
            }
        }
    }

    #[test]
    fn answering_leaves_tools_off() {
        let ask = Ask { prompt: "Hi".into(), ..Ask::default() };
        let args = |id: &str| tool(id).arguments(&ask).unwrap().0.join(" ");
        assert!(args("claude").contains("--tools  --strict-mcp-config"));
        assert!(args("codex").contains("--sandbox read-only"));
        assert!(args("gemini").contains("--approval-mode plan") && args("qwen").contains("--approval-mode plan"));
        assert!(args("opencode").contains("--agent plan") && args("goose").contains("--no-profile"));
    }

    #[test]
    fn a_model_name_can_not_be_an_option() {
        let ask = Ask { prompt: "Hi".into(), model: Some("--yolo".into()), ..Ask::default() };
        assert!(tool("codex").arguments(&ask).is_err());
    }

    #[test]
    fn claude_speaks_in_pieces_and_once() {
        let events = read(
            Format::Claude,
            &[
                r#"{"type":"system","subtype":"init"}"#,
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}"#,
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"lo"}}}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hello"},{"type":"tool_use","name":"Edit","input":{"file_path":"a.rs"}}]}}"#,
                r#"{"type":"result","subtype":"success","is_error":false,"result":"Hello","usage":{"input_tokens":3,"cache_read_input_tokens":4,"output_tokens":2}}"#,
            ],
            0,
            "",
        );
        assert_eq!(text(&events), "Hello");
        assert!(events.contains(&Event::Thought("Edit: a.rs\n".into())) && events.contains(&Event::Usage { input: 7, output: 2 }));
        let failed = read(Format::Claude, &[r#"{"type":"result","is_error":true,"result":"Not logged in","usage":{}}"#], 1, "");
        assert!(failed.contains(&Event::Failed("Not logged in".into())));
    }

    #[test]
    fn codex_gemini_and_opencode_are_understood() {
        let codex = read(
            Format::Codex,
            &[
                r#"{"type":"thread.started","thread_id":"x"}"#,
                r#"{"type":"item.completed","item":{"id":"1","type":"reasoning","text":"Hm"}}"#,
                r#"{"type":"item.completed","item":{"id":"2","type":"agent_message","text":"Hi there"}}"#,
                r#"{"type":"turn.completed","usage":{"input_tokens":9,"cached_input_tokens":1,"output_tokens":3}}"#,
            ],
            0,
            "",
        );
        assert_eq!((text(&codex).as_str(), codex.contains(&Event::Usage { input: 9, output: 3 })), ("Hi there", true));
        let gemini = read(
            Format::Gemini,
            &[
                "Loaded cached credentials.",
                "{",
                r#""response": "Hi", "stats": {"models": {"g": {"tokens": {"prompt": 5, "candidates": 2}}}}"#,
                "}",
            ],
            0,
            "",
        );
        assert_eq!((text(&gemini).as_str(), gemini.contains(&Event::Usage { input: 5, output: 2 })), ("Hi", true));
        let open = read(
            Format::OpenCode,
            &[
                r#"{"type":"text","part":{"type":"text","text":"Hi"}}"#,
                r#"{"type":"step_finish","part":{"tokens":{"input":4,"output":1,"reasoning":0,"cache":{"read":2,"write":0}}}}"#,
            ],
            0,
            "",
        );
        assert_eq!((text(&open).as_str(), open.contains(&Event::Usage { input: 6, output: 1 })), ("Hi", true));
    }

    #[test]
    fn silence_is_a_failure_with_a_reason() {
        let events = read(Format::Plain, &[], 1, "warming up\nError: please sign in\n");
        assert_eq!(events, [Event::Failed("warming up Error: please sign in".into())]);
        assert!(matches!(&read(Format::Codex, &["not json"], 0, "")[..], [Event::Failed(why)] if why.contains("Terminal")));
    }

    #[test]
    fn a_custom_command_is_filled_in_once() {
        let mut t = tool("grok");
        t.custom = Some(["mine", "--m={model}", "{prompt}"].map(str::to_owned).to_vec());
        let ask = Ask { model: Some("x".into()), prompt: "say {model}".into(), ..Ask::default() };
        assert_eq!(t.arguments(&ask).unwrap(), (vec!["--m=x".into(), "say {model}".into()], String::new()));
        t.custom = Some(vec!["mine".into()]);
        assert_eq!(
            t.arguments(&Ask { system: "S".into(), prompt: "P".into(), ..Ask::default() }).unwrap(),
            (vec![], "S\n\n---\n\nP".into())
        );
    }
}
