//! Tools that reach the person's Mac: their chosen folder, commands, and the tools of MCP servers.
//!
//! The helper does the work and checks the limits again on its side. Here the person is asked.
//! Reading inside the folder needs no question, because choosing the folder for a run was the answer.
//! Every change shows what it does first, and a yes to a command holds for that exact command only.

use crate::engine::{Ask, Handle};
use crate::error::{Code, Result};
use crate::llm;
use crate::tools::{inside, Done, Outcome, Tool, MCP};
use crate::util::{cap, clean, plural};
use serde_json::{json, Value};
use std::time::Duration;

const MAX_RESULT: usize = 24_000;
/// Longer than anyone reads before saying yes.
const MAX_COMMAND: usize = 8000;
const MAX_SHOWN: usize = 200_000;

/// Characters that make text look different from what it is: controls, and those that turn or hide text.
fn misleads(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\t'))
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// The same text with hidden characters written out.
fn visible(text: &str) -> String {
    text.chars().map(|c| if misleads(c) { c.escape_unicode().to_string() } else { c.to_string() }).collect()
}

/// A command as a person would type it.
pub fn command_line(parts: &[String]) -> String {
    let safe = |p: &String| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || "-_./:=@%+,".contains(c));
    parts.iter().map(|p| if safe(p) { p.clone() } else { format!("'{}'", p.replace('\'', "'\\''")) }).collect::<Vec<_>>().join(" ")
}

/// The words of a typed command. Quotes work, and nothing else is special.
pub fn split_command(line: &str) -> std::result::Result<Vec<String>, String> {
    let (mut out, mut word, mut open, mut quote) = (Vec::new(), String::new(), false, None);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"') | None, '\\') => {
                word.push(chars.next().ok_or("it ends with a backslash")?);
                open = true;
            }
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                open = true;
            }
            (None, c) if c.is_whitespace() => {
                if std::mem::take(&mut open) {
                    out.push(std::mem::take(&mut word));
                }
            }
            (None, '|' | '&' | ';' | '<' | '>' | '`' | '$' | '*') => {
                return Err(format!("\u{201c}{c}\u{201d} needs a shell. Put the command in a script and run that"));
            }
            (None, c) => {
                word.push(c);
                open = true;
            }
        }
    }
    if quote.is_some() {
        return Err("a quote is not closed".into());
    }
    if open {
        out.push(word);
    }
    if out.is_empty() {
        return Err("it is empty".into());
    }
    Ok(out)
}

/// What a command printed, for the model and the person. The end matters most, so the middle goes first.
pub fn output(v: &Value) -> String {
    let part = |key: &str, most: usize| {
        let text = v[key].as_str().unwrap_or("").trim_end();
        let count = text.chars().count();
        if count <= most {
            return text.to_owned();
        }
        let head: String = text.chars().take(most / 4).collect();
        let tail: String = text.chars().skip(count - most * 3 / 4).collect();
        format!("{head}\n[{} characters left out]\n{tail}", count - most)
    };
    let ended = match (v["timed_out"] == true, v["code"].as_i64()) {
        (true, _) => "It was stopped because it took too long.".to_owned(),
        (_, Some(0)) => "It ended without an error.".to_owned(),
        (_, Some(code)) => format!("It ended with error code {code}."),
        _ => "It was stopped.".to_owned(),
    };
    let (out, err) = (part("stdout", 14_000), part("stderr", 7000));
    let mut text = ended;
    for (name, part) in [("OUTPUT", out), ("ERRORS", err)] {
        if !part.is_empty() {
            text.push_str(&format!("\n\n{name}\n{part}"));
        }
    }
    text
}

impl Handle {
    /// Asks the helper. What it can't do is told to the model, and the run goes on.
    async fn helper(&self, path: &str, body: &Value, patience: Duration) -> Result<std::result::Result<Value, String>> {
        match llm::or_cancel(&self.cancel, self.inner.helper(path, body, Some(patience))).await {
            Ok(v) => Ok(Ok(v)),
            Err(e) if e.code == Code::Cancelled => Err(e),
            Err(e) => Ok(Err(e.message)),
        }
    }

    pub async fn run_mac_tool(&self, lane: &str, step: &str, tool: Tool, args: &Value) -> Result<Outcome> {
        let Some(folder) = self.folder.clone() else {
            return Ok(Err("No folder was chosen for this run, so files and commands are off.".into()));
        };
        let text = |key: &str| args[key].as_str().unwrap_or("");
        let short = Duration::from_secs(40);
        match tool {
            Tool::ListDisk => {
                let v = match self.helper("/fs/list", &json!({"folder": folder, "path": text("path")}), short).await? {
                    Ok(v) => v,
                    Err(problem) => return Ok(Err(problem)),
                };
                let entries: Vec<String> = v["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| {
                        let path = e["path"].as_str().unwrap_or("");
                        if e["kind"] == "folder" {
                            format!("{path}/")
                        } else {
                            format!("{path} ({} bytes)", e["bytes"])
                        }
                    })
                    .collect();
                let mut content = if entries.is_empty() { "The folder is empty.".into() } else { entries.join("\n") };
                if v["more"] == true {
                    content.push_str("\n(There are more. List a folder inside it.)");
                }
                Ok(Ok(Done {
                    shown: format!("{}: {}", place(text("path")), plural(entries.len(), "item")),
                    content,
                    outside: Some(MAX_RESULT),
                }))
            }
            Tool::ReadDisk => {
                let body = json!({"folder": folder, "path": text("path"), "from_line": args["from_line"], "lines": args["lines"]});
                match self.helper("/fs/read", &body, short).await? {
                    Ok(v) => Ok(Ok(Done {
                        shown: clean(text("path"), 300),
                        content: v["text"].as_str().unwrap_or("").to_owned(),
                        outside: Some(60_000),
                    })),
                    Err(problem) => Ok(Err(problem)),
                }
            }
            Tool::FindDisk => {
                let body = json!({"folder": folder, "text": text("text"), "path": text("path")});
                let v = match self.helper("/fs/find", &body, short).await? {
                    Ok(v) => v,
                    Err(problem) => return Ok(Err(problem)),
                };
                let hits: Vec<String> = v["hits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|h| format!("{}:{}: {}", h["path"].as_str().unwrap_or(""), h["line"], h["text"].as_str().unwrap_or("")))
                    .collect();
                let shown = format!("\u{201c}{}\u{201d}: {}", clean(text("text"), 80), plural(hits.len(), "hit"));
                Ok(Ok(Done {
                    shown,
                    content: if hits.is_empty() { "Nothing found.".into() } else { hits.join("\n") },
                    outside: Some(MAX_RESULT),
                }))
            }
            Tool::WriteDisk | Tool::EditDisk => {
                let path = text("path");
                let mut body = if tool == Tool::WriteDisk {
                    json!({"folder": folder, "path": path, "content": text("content")})
                } else {
                    json!({"folder": folder, "path": path, "old": text("old"), "new": text("new")})
                };
                body["preview"] = json!(true);
                let change = match self.helper("/fs/write", &body, short).await? {
                    Ok(v) => v,
                    Err(problem) => return Ok(Err(problem)),
                };
                let what = if change["exists"] == true { "Change" } else { "Create" };
                let ask = Ask {
                    summary: format!("{what} {} in {folder}", clean(path, 300)),
                    detail: change["diff"].as_str().map(|d| visible(&cap(d, MAX_SHOWN))),
                    key: Some(format!("write in {folder}")),
                    ..Ask::new(tool)
                };
                if !self.permitted(lane, step, ask).await? {
                    return Ok(Err(format!(
                        "The person did not allow changing {}. Go on without it, or ask what they want.",
                        clean(path, 300)
                    )));
                }
                body["preview"] = json!(false);
                // The file must still be what the person was shown.
                body["was"] = change["was"].clone();
                match self.helper("/fs/write", &body, short).await? {
                    Ok(_) => inside(clean(path, 300), format!("Saved {}.", clean(path, 300))),
                    Err(problem) => Ok(Err(problem)),
                }
            }
            Tool::RunCommand => {
                let command: Vec<String> = match &args["command"] {
                    Value::Array(parts) if !parts.is_empty() && parts.iter().all(Value::is_string) => {
                        parts.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()
                    }
                    Value::String(line) => match split_command(line) {
                        Ok(parts) => parts,
                        Err(why) => return Ok(Err(format!("That command can't be run: {why}."))),
                    },
                    _ => return Ok(Err("The argument \"command\" must be a list of strings, the program first.".into())),
                };
                let line = command_line(&command);
                if line.len() > MAX_COMMAND || line.chars().any(misleads) {
                    return Ok(Err("That command is too long or holds hidden characters, so the person couldn't judge it. Put it in a script file and run that.".into()));
                }
                let seconds = args["seconds"].as_u64().unwrap_or(120).clamp(1, 900);
                let ask = Ask {
                    summary: format!("Run this in {folder}"),
                    detail: Some(line.clone()),
                    key: Some(format!("run {line}")),
                    ..Ask::new(tool)
                };
                if !self.permitted(lane, step, ask).await? {
                    return Ok(Err("The person did not allow this command. Go on without it.".into()));
                }
                let body = json!({"folder": folder, "command": command, "seconds": seconds});
                match self.helper("/run", &body, Duration::from_secs(seconds + 20)).await? {
                    Ok(v) => Ok(Ok(Done { shown: clean(&line, 300), content: output(&v), outside: Some(MAX_RESULT) })),
                    Err(problem) => Ok(Err(problem)),
                }
            }
            _ => Ok(Err("There is no tool with that name.".into())),
        }
    }

    /// The tools of the person's MCP servers, once for a run.
    pub async fn mcp_definitions(&self) -> Result<Vec<Value>> {
        if let Some(known) = crate::util::lock(&self.mcp).clone() {
            return Ok(known);
        }
        let list = llm::or_cancel(&self.cancel, async { Ok(self.inner.mcp_definitions().await) }).await?;
        *crate::util::lock(&self.mcp) = Some(list.clone());
        Ok(list)
    }

    pub async fn run_mcp_tool(&self, lane: &str, step: &str, name: &str, arguments: &str) -> Result<Outcome> {
        let Some((server, tool)) = name.strip_prefix(MCP).and_then(|n| n.split_once("__")) else {
            return Ok(Err("There is no tool with that name.".into()));
        };
        let arguments = if arguments.trim().is_empty() { "{}" } else { arguments };
        let Some(args) = serde_json::from_str::<Value>(arguments).ok().filter(Value::is_object) else {
            return Ok(Err("The arguments were not a valid JSON object. Call the tool again.".into()));
        };
        let shown = serde_json::to_string_pretty(&args).unwrap_or_default();
        if shown.len() > MAX_SHOWN {
            return Ok(Err("The arguments are too long for the person to look at. Send less at a time.".into()));
        }
        let ask = Ask {
            summary: format!("Use {} from {}", clean(tool, 100), clean(server, 60)),
            detail: Some(visible(&shown)),
            key: Some(name.to_owned()),
            ..Ask::new(Tool::McpTools)
        };
        if !self.permitted(lane, step, ask).await? {
            return Ok(Err("The person did not allow this. Go on without it.".into()));
        }
        match self.helper("/mcp/call", &json!({"server": server, "tool": tool, "arguments": args}), Duration::from_secs(320)).await? {
            Ok(v) if v["failed"] == true => Ok(Err(cap(v["text"].as_str().unwrap_or("The tool failed."), 4000))),
            Ok(v) => Ok(Ok(Done {
                shown: format!("{} from {}", clean(tool, 100), clean(server, 60)),
                content: v["text"].as_str().unwrap_or("").to_owned(),
                outside: Some(MAX_RESULT),
            })),
            Err(problem) => Ok(Err(problem)),
        }
    }
}

impl crate::Inner {
    /// The tools of the person's MCP servers in the shape models take. None when the helper is off.
    pub async fn mcp_definitions(&self) -> Vec<Value> {
        let Ok(found) = self.helper("/mcp/list", &json!({}), Some(Duration::from_secs(60))).await else { return Vec::new() };
        found["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .take(80)
            .filter_map(|t| {
                let name = format!("{MCP}{}__{}", t["server"].as_str()?, t["name"].as_str()?);
                let fits = name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
                let schema = if t["schema"].is_object() { t["schema"].clone() } else { json!({"type": "object", "properties": {}}) };
                let about = cap(t["description"].as_str().unwrap_or(""), 900);
                fits.then(|| json!({"type": "function", "function": {"name": name, "description": about, "parameters": schema}}))
            })
            .collect()
    }
}

fn place(path: &str) -> String {
    if path.trim().is_empty() {
        "The folder".into()
    } else {
        clean(path, 200)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn typed_commands_are_split_without_a_shell() {
        assert_eq!(split_command("npm  test -- --run").unwrap(), ["npm", "test", "--", "--run"]);
        assert_eq!(
            split_command(r#"python3 -c "print('a b')" 'x y' a\ b ''"#).unwrap(),
            ["python3", "-c", "print('a b')", "x y", "a b", ""]
        );
        for bad in ["", "  ", "ls | wc", "a && b", "echo $HOME", "rm *", "echo 'a", "x \\", "a > b", "`id`"] {
            assert!(split_command(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn long_output_keeps_its_end() {
        let v = json!({"code": 1, "stdout": format!("start{}end", "x".repeat(40_000)), "stderr": "boom"});
        let text = output(&v);
        assert!(
            text.starts_with("It ended with error code 1.")
                && text.contains("start")
                && text.contains("end\n\nERRORS\nboom")
                && text.len() < 22_000
        );
        assert!(output(&json!({"timed_out": true})).contains("too long"));
    }

    #[test]
    fn a_command_can_not_hide_what_it_is() {
        assert!("echo \u{202e}hi".chars().any(misleads) && "a\u{200b}b".chars().any(misleads) && "a\u{1b}[8m".chars().any(misleads));
        assert_eq!(visible("a\u{202e}b\n"), "a\\u{202e}b\n");
        assert!(!"grep -n 'é日本 🙂'\n\tx".chars().any(misleads));
    }

    proptest! {
        #[test]
        fn a_command_line_reads_back_as_the_same_words(parts in proptest::collection::vec("[a-z $'\"\\\\|&é-]{0,8}", 1..6)) {
            prop_assert_eq!(split_command(&command_line(&parts)).unwrap(), parts);
        }
    }
}
