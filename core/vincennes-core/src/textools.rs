//! Tools for models that have no tool calls of their own, written as plain text.
//!
//! Many local models, every command-line tool, and the Venice site can't take tool definitions. They can
//! follow a short instruction: write a marked block, wait, and read the result in the next message. The
//! same words serve all three. On the site the person carries both messages.

use crate::llm::ToolCall;
use crate::util::cap;
use serde_json::{json, Value};

const MOST: usize = 8;

/// What one parameter takes, in a few words.
fn kind(schema: &Value) -> String {
    if let Some(options) = schema["enum"].as_array() {
        return options.iter().map(|o| o.as_str().map_or_else(|| o.to_string(), |s| format!("\"{s}\""))).collect::<Vec<_>>().join("|");
    }
    match (&schema["type"], &schema["items"]["type"]) {
        (Value::String(t), Value::String(of)) if t == "array" => format!("list of {of}"),
        (Value::String(t), _) => t.clone(),
        _ => "any".into(),
    }
}

/// One line for each tool: its name, what it takes and what it does.
pub fn describe(definitions: &[Value]) -> String {
    let mut out = String::new();
    for d in definitions {
        let f = &d["function"];
        let required: Vec<&str> = f["parameters"]["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let takes: Vec<String> = f["parameters"]["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, schema)| {
                let note = schema["description"].as_str().map(|d| format!(" ({})", cap(d, 160))).unwrap_or_default();
                format!("{name}{}: {}{note}", if required.contains(&name.as_str()) { "" } else { "?" }, kind(schema))
            })
            .collect();
        let about = cap(f["description"].as_str().unwrap_or(""), 400);
        out.push_str(&format!("- {}({}): {about}\n", f["name"].as_str().unwrap_or(""), takes.join("; ")));
    }
    out
}

/// The instruction that goes with the list. `carried` is for the site, where a person brings the results.
pub fn instructions(definitions: &[Value], carried: bool) -> String {
    let wait = if carried {
        "Then stop. I will run the tool on my Mac and paste its result here. Never guess a result."
    } else {
        "Then stop. The result comes in the next message. Never guess a result."
    };
    format!(
        "You can use the tools below. To use one, write a block exactly like this, with valid JSON:\n\n```tool\n{{\"name\": \"tool_name\", \"arguments\": {{\"key\": \"value\"}}}}\n```\n\nWrite at most {MOST} such blocks in one message, only for steps that don't depend on each other. {wait} When you have what you need, answer normally with no tool block.\n\nTOOLS (a ? marks what may be left out)\n{}",
        describe(definitions)
    )
}

/// Models often put real line breaks inside JSON strings, which JSON doesn't allow.
fn lenient(text: &str) -> Option<Value> {
    let text = text.trim();
    if let Ok(v) = serde_json::from_str(text) {
        return Some(v);
    }
    let (mut out, mut inside, mut escaped) = (String::with_capacity(text.len() + 16), false, false);
    for c in text.chars() {
        match c {
            '\n' if inside => out.push_str("\\n"),
            '\r' if inside => {}
            '\t' if inside => out.push_str("\\t"),
            _ => out.push(c),
        }
        inside ^= c == '"' && !escaped;
        escaped = inside && c == '\\' && !escaped;
    }
    serde_json::from_str(&out).ok()
}

fn read(v: &Value, known: &[String], out: &mut Vec<ToolCall>) -> bool {
    if let Some(list) = v.as_array() {
        return !list.is_empty() && list.iter().all(|v| read(v, known, out));
    }
    let Some(name) = v["name"].as_str().or(v["tool"].as_str()) else { return false };
    // With a list of names, a stray object that only looks like a call is left alone.
    if !known.is_empty() && !known.iter().any(|k| k == name) {
        return false;
    }
    let arguments = [&v["arguments"], &v["parameters"], &v["args"]].into_iter().find(|a| !a.is_null());
    let arguments = match arguments {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => "{}".into(),
    };
    out.push(ToolCall { id: format!("text_{}", out.len()), name: name.to_owned(), arguments });
    true
}

/// The calls in an answer, and the answer without them. A block that can't be read is given back as a call
/// with broken arguments, so that the model hears about it.
pub fn calls(text: &str, known: &[String]) -> (String, Vec<ToolCall>) {
    let (mut said, mut out) = (String::new(), Vec::new());
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        let fence = trimmed.strip_prefix("```").map(str::trim);
        let tagged = trimmed.starts_with("<tool_call>");
        let named = fence.is_some_and(|name| matches!(name, "tool" | "tool_call" | "tool_code" | "vincennes-tool"));
        let maybe = fence.is_some_and(|name| matches!(name, "json" | ""));
        if !named && !tagged && !maybe {
            said.push_str(line);
            continue;
        }
        let mut whole = line.to_owned();
        let mut body = if tagged { trimmed.trim_start_matches("<tool_call>").to_owned() } else { String::new() };
        let mut closed = tagged && body.contains("</tool_call>");
        while !closed {
            let Some(next) = lines.next() else { break };
            whole.push_str(next);
            closed = if tagged { next.contains("</tool_call>") } else { next.trim() == "```" };
            if tagged || !closed {
                body.push_str(next);
            }
        }
        let body = body.split("</tool_call>").next().unwrap_or("");
        let before = out.len();
        let good = lenient(body).is_some_and(|v| read(&v, if named || tagged { &[] } else { known }, &mut out));
        // An ordinary JSON block counts only when it names a tool that was offered.
        if !good || (maybe && known.is_empty()) {
            out.truncate(before);
            if named || tagged {
                out.push(ToolCall { id: format!("text_{before}"), name: guess_name(body, known), arguments: "not JSON".into() });
            } else {
                said.push_str(&whole);
            }
        }
    }
    // A code block copied by itself arrives without its fence.
    let bare = said.trim();
    if out.is_empty() && !known.is_empty() && (bare.starts_with('{') || bare.starts_with('[')) {
        let mut found = Vec::new();
        if lenient(bare).is_some_and(|v| read(&v, known, &mut found)) {
            return (String::new(), found);
        }
    }
    (said.trim().to_owned(), out)
}

fn guess_name(body: &str, known: &[String]) -> String {
    known.iter().find(|k| body.contains(k.as_str())).cloned().unwrap_or_else(|| "unknown".into())
}

/// Turns a history with real tool calls into one that any model can read.
pub fn plain(messages: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut names: std::collections::HashMap<String, String> = Default::default();
    for m in messages {
        if let Some(calls) = m["tool_calls"].as_array() {
            let mut text = m["content"].as_str().unwrap_or("").to_owned();
            for c in calls {
                let name = c["function"]["name"].as_str().unwrap_or("");
                names.insert(c["id"].as_str().unwrap_or("").to_owned(), name.to_owned());
                let arguments =
                    c["function"]["arguments"].as_str().and_then(|a| serde_json::from_str::<Value>(a).ok()).unwrap_or(json!({}));
                text.push_str(&format!("\n\n```tool\n{}\n```", json!({"name": name, "arguments": arguments})));
            }
            out.push(json!({"role": "assistant", "content": text.trim_start()}));
        } else if m["role"] == "tool" {
            let name = names.get(m["tool_call_id"].as_str().unwrap_or("")).map_or("the tool", String::as_str);
            let result = format!("RESULT OF {name}\n{}", m["content"].as_str().unwrap_or(""));
            // Several results in a row are one message, because some models refuse two of the same role.
            match out.last_mut().filter(|l| l["role"] == "user" && l["content"].as_str().is_some_and(|c| c.starts_with("RESULT OF "))) {
                Some(last) => last["content"] = json!(format!("{}\n\n{result}", last["content"].as_str().unwrap_or(""))),
                None => out.push(json!({"role": "user", "content": result})),
            }
        } else {
            out.push(m.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn known() -> Vec<String> {
        vec!["web_search".into(), "write_file".into()]
    }

    fn one(text: &str) -> (String, String, String) {
        let (said, calls) = calls(text, &known());
        assert_eq!(calls.len(), 1, "{text}");
        (said, calls[0].name.clone(), calls[0].arguments.clone())
    }

    #[test]
    fn calls_are_found_however_a_model_writes_them() {
        let wanted = |t: &str| {
            let (_, name, arguments) = one(t);
            assert_eq!((name.as_str(), arguments.as_str()), ("web_search", r#"{"query":"tides"}"#), "{t}");
        };
        wanted("Let me look.\n```tool\n{\"name\": \"web_search\", \"arguments\": {\"query\": \"tides\"}}\n```\n");
        wanted("```json\n{\"name\": \"web_search\", \"arguments\": {\"query\": \"tides\"}}\n```");
        wanted("<tool_call>\n{\"name\": \"web_search\", \"arguments\": {\"query\": \"tides\"}}\n</tool_call>");
        wanted("<tool_call>{\"name\": \"web_search\", \"arguments\": {\"query\": \"tides\"}}</tool_call>");
        wanted("  {\"name\": \"web_search\", \"parameters\": {\"query\": \"tides\"}} ");
        wanted("```tool\n{\"name\": \"web_search\", \"arguments\": {\"query\": \"tides\"}}");
        assert_eq!(one("Let me look.\n```tool\n{\"name\": \"web_search\"}\n```\nBye.").0, "Let me look.\nBye.");
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for text in [
            "Plain words.",
            "```json\n{\"name\": \"Ada\", \"age\": 36}\n```",
            "```js\nweb_search()\n```",
            "{\"name\": \"Ada\"}",
            "Use web_search for that.",
            "```\nweb_search\n```",
        ] {
            assert_eq!(calls(text, &known()), (text.to_owned(), vec![]), "{text}");
        }
    }

    #[test]
    fn real_line_breaks_inside_strings_are_forgiven() {
        let (_, _, arguments) =
            one("```tool\n{\"name\": \"write_file\", \"arguments\": {\"path\": \"a.txt\", \"content\": \"one\ntwo \\\"x\\\"\"}}\n```");
        assert_eq!(serde_json::from_str::<Value>(&arguments).unwrap()["content"], "one\ntwo \"x\"");
    }

    #[test]
    fn a_broken_block_is_reported_not_hidden() {
        let (_, name, arguments) = one("```tool\n{\"name\": \"write_file\", oops\n```");
        assert_eq!((name.as_str(), arguments.as_str()), ("write_file", "not JSON"));
    }

    #[test]
    fn the_list_says_what_may_be_left_out() {
        let text = describe(&[json!({"type": "function", "function": {"name": "find", "description": "Finds.",
            "parameters": {"properties": {"q": {"type": "string"}, "n": {"type": "integer", "description": "How many."}}, "required": ["q"]}}})]);
        assert!(
            text.starts_with("- find(")
                && text.contains("q: string")
                && text.contains("n?: integer (How many.)")
                && text.ends_with("Finds.\n"),
            "{text}"
        );
    }

    #[test]
    fn a_history_with_tools_becomes_plain() {
        let out = plain(&[
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "a", "function": {"name": "x", "arguments": "{}"}}, {"id": "b", "function": {"name": "y", "arguments": "{}"}}]}),
            json!({"role": "tool", "tool_call_id": "a", "content": "1"}),
            json!({"role": "tool", "tool_call_id": "b", "content": "2"}),
        ]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[2], json!({"role": "user", "content": "RESULT OF x\n1\n\nRESULT OF y\n2"}));
        assert_eq!(calls(out[1]["content"].as_str().unwrap(), &[]).1.len(), 2);
    }

    proptest! {
        #[test]
        fn nothing_makes_it_panic(text in "(```tool\n|```\n|<tool_call>|</tool_call>|\\{|\\}|\"name\"|:|\"web_search\"|\n|é|,| ){0,40}") {
            let (_, found) = calls(&text, &known());
            prop_assert!(found.len() <= 50);
        }
    }
}
