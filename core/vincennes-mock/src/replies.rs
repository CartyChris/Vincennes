//! Scripted chat answers. The same request always gets the same answer.

use serde_json::{json, Value};

pub struct Reply {
    pub reasoning: String,
    pub text: String,
    pub tool_calls: Vec<(String, String)>,
}

fn say(text: impl Into<String>) -> Reply {
    Reply { reasoning: String::new(), text: text.into(), tool_calls: Vec::new() }
}

pub fn content_text(message: &Value) -> String {
    match &message["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn wants_page(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["page", "app", "build", "website", "dashboard", "game", "artifact", "component"]
        .iter()
        .any(|w| lower.split(|c: char| !c.is_alphanumeric()).any(|word| word == *w))
}

/// Two flaws on purpose: the button calls a function that does not exist, and the field has no label.
pub const FLAWED_PAGE: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Tip splitter</title>
<style>
body{font:16px/1.5 system-ui,sans-serif;margin:0;padding:2rem 1rem;background:#f6f7fb;color:#1c1f2a}
main{max-width:26rem;margin:auto;background:#fff;padding:1.5rem;border-radius:12px;box-shadow:0 2px 12px #0002}
input,button{font:inherit;padding:.6rem .8rem;width:100%;box-sizing:border-box;margin-top:.75rem}
button{border:0;border-radius:8px;background:#3b49c9;color:#fff}
</style>
</head>
<body>
<main>
<h1>Tip splitter</h1>
<input id="bill" type="number" value="40">
<button id="go" type="button">Split the bill</button>
<p id="out">Each person pays nothing yet.</p>
</main>
<script>
document.getElementById("go").addEventListener("click", () => {
  const bill = Number(document.getElementById("bill").value);
  document.getElementById("out").textContent = "Each person pays " + formatMoney(bill * 1.2 / 2);
});
</script>
</body>
</html>"#;

pub fn fixed_page() -> String {
    FLAWED_PAGE
        .replace(
            r#"<input id="bill""#,
            r#"<label for="bill">Bill in dollars</label>
<input id="bill""#,
        )
        .replace("document.getElementById(\"go\")", "const formatMoney = (n) => \"$\" + n.toFixed(2);\ndocument.getElementById(\"go\")")
}

fn page(fixed: bool) -> String {
    if fixed {
        format!("I added the missing `formatMoney` function and a label for the field.\n\n```html\n{}\n```\n", fixed_page())
    } else {
        format!("Here is a small page that does it.\n\n```html\n{FLAWED_PAGE}\n```\n\nPress the button to try it.\n")
    }
}

fn judge(prompt: &str) -> Reply {
    let mut labels: Vec<String> =
        prompt.lines().filter_map(|l| l.trim().strip_prefix("### Answer ")).map(|l| l.trim().chars().take(1).collect()).collect();
    labels.sort();
    labels.dedup();
    let reasons: serde_json::Map<String, Value> =
        labels.iter().map(|l| (l.clone(), json!(format!("Answer {l} is clear and on topic.")))).collect();
    say(format!("```json\n{}\n```", json!({"ranking": labels, "reasons": reasons})))
}

/// Finds one problem in a first answer and none in a corrected one.
fn critic(prompt: &str) -> Reply {
    let better = prompt.contains("Corrected: ");
    let verdict = if better {
        json!({"score": 94, "problems": []})
    } else {
        json!({"score": 61, "problems": [{"what": "It never says when high tide is.", "fix": "Name the hour."}]})
    };
    say(verdict.to_string())
}

/// Prefers the answer that was written with the standards in front, wherever it stands.
fn duel(prompt: &str) -> Reply {
    let (first, second) = prompt.split_once("### Answer 2").unwrap_or((prompt, ""));
    let good = |t: &str| t.contains("Checked twice.");
    let better = match (good(first), good(second)) {
        (true, false) => "1",
        (false, true) => "2",
        _ => "same",
    };
    say(json!({"better": better, "why": "It was checked."}).to_string())
}

/// Uses each tool that was described in words once, the way a model without tool calls does.
fn by_text(system: &str, messages: &[Value]) -> Option<Reply> {
    let offered: Vec<&str> = system.split("TOOLS (").nth(1)?.lines().filter_map(|l| l.strip_prefix("- ")?.split('(').next()).collect();
    // A command-line tool gets the whole conversation as one text, so what was said may stand anywhere.
    let said: String = messages.iter().filter(|m| m["role"] != "system").map(content_text).collect();
    let args = |name: &str| match name {
        "calculate" => json!({"expression": "19.5 * 4"}),
        "remember" => json!({"fact": "Prefers morning boats."}),
        "recall" | "look_up" => json!({"query": "boats"}),
        "ask_model" => json!({"question": "When is high tide?"}),
        "read_disk" => json!({"path": "src/tide.txt"}),
        "find_disk" => json!({"text": "tide"}),
        "write_disk" => json!({"path": "src/tide.txt", "content": "low tide\n"}),
        "edit_disk" => json!({"path": "src/tide.txt", "old": "high", "new": "low"}),
        "run_command" => json!({"command": ["npm", "test"]}),
        name if name.starts_with("mcp__") => json!({"title": "boat"}),
        _ => json!({}),
    };
    let next = offered.iter().find(|n| !said.contains(&format!("\"name\":\"{n}\"")) && !said.contains(&format!("\"name\": \"{n}\"")));
    Some(match next {
        Some(name) => say(format!("Let me use a tool.\n\n```tool\n{}\n```", json!({"name": name, "arguments": args(name)}))),
        None => say(format!("Finished with {} tools.", offered.len())),
    })
}

/// Walks through the offered tools one by one, repairing its page when a test fails.
fn agent(messages: &[Value], offered: &[String]) -> Reply {
    let mut used: Vec<&str> = Vec::new();
    for message in messages {
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            used.extend(call["function"]["name"].as_str());
        }
    }
    let has = |name: &str| offered.iter().any(|t| t == name);
    let call = |name: &str, args: Value| Reply {
        reasoning: String::new(),
        text: format!("Next I'll use {name}."),
        tool_calls: vec![(name.to_owned(), args.to_string())],
    };
    let writes = used.iter().filter(|n| **n == "write_file").count();
    let write = |fixed: bool| {
        let page = if fixed { fixed_page() } else { FLAWED_PAGE.to_owned() };
        call("write_file", json!({"path": "index.html", "content": page}))
    };
    if used.last() == Some(&"test_artifact") && has("write_file") && writes == 1 {
        let failed = messages.iter().rev().find(|m| m["role"] == "tool").is_some_and(|m| content_text(m).contains("FAILED"));
        if failed {
            return write(true);
        }
    }
    if used.last() == Some(&"write_file") && writes == 2 && has("test_artifact") {
        return call("test_artifact", json!({}));
    }
    let script: [(&str, Value); 9] = [
        ("web_search", json!({"query": "tip splitting etiquette"})),
        ("read_page", json!({"url": "https://example.com/tipping"})),
        ("write_file", Value::Null),
        ("list_files", json!({})),
        ("read_file", json!({"path": "index.html"})),
        ("test_artifact", json!({})),
        ("make_image", json!({"prompt": "two friends sharing a bill at a cafe"})),
        ("calculate", json!({"expression": "19.5 * 4"})),
        ("mcp__notes__find_note", json!({"title": "boat"})),
    ];
    for (name, args) in script {
        if has(name) && !used.contains(&name) {
            return if name == "write_file" { write(false) } else { call(name, args) };
        }
    }
    say(format!("Finished. I used {} tool calls and the work is ready to look at.", used.len()))
}

pub fn reply(request: &Value) -> Reply {
    let empty = Vec::new();
    let messages = request["messages"].as_array().unwrap_or(&empty);
    let model = request["model"].as_str().unwrap_or("");
    let last = messages.iter().rev().find(|m| m["role"] == "user").map(content_text).unwrap_or_default();
    let tool_turns = messages.iter().filter(|m| m["role"] == "tool").count();
    let offered: Vec<String> =
        request["tools"].as_array().into_iter().flatten().filter_map(|t| t["function"]["name"].as_str().map(str::to_owned)).collect();

    let system: String = messages.iter().filter(|m| m["role"] == "system").map(content_text).collect::<Vec<_>>().join("\n");
    let words = if offered.is_empty() { by_text(&system, messages) } else { None };

    let mut answer = if let Some(reply) = words {
        reply
    } else if last.contains("### Answer to check") {
        critic(&last)
    } else if last.contains("### Answer 2") {
        duel(&last)
    } else if last.contains("### Draft ") {
        say("Draft A has the hour and draft B has the reason.\n===ANSWER===\nHigh tide is at 9, because the moon is overhead.")
    } else if last.starts_with("Your answer was checked.") {
        say("Corrected: high tide is at 9.")
    } else if last.starts_with("Rewrite the request below") {
        say(format!("Clear version: {}", last.rsplit("REQUEST\n").next().unwrap_or("").trim()))
    } else if last.contains("### Answer ") {
        judge(&last)
    } else if !offered.is_empty() {
        match model {
            "practice-loop" => {
                Reply { reasoning: String::new(), text: String::new(), tool_calls: vec![("list_files".into(), "{}".into())] }
            }
            "practice-clumsy" => match tool_turns {
                0 => Reply { reasoning: String::new(), text: String::new(), tool_calls: vec![("launch_rocket".into(), "{}".into())] },
                1 => Reply { reasoning: String::new(), text: String::new(), tool_calls: vec![("write_file".into(), "{\"path\": ".into())] },
                2 => Reply {
                    reasoning: String::new(),
                    text: String::new(),
                    tool_calls: vec![("write_file".into(), r#"{"path":"../../etc/passwd","content":"x"}"#.into())],
                },
                _ => say("Finished after a few wrong turns."),
            },
            _ => agent(messages, &offered),
        }
    } else if last.contains("TEST REPORT") {
        say(page(model != "practice-stubborn"))
    } else if last.contains("Review this artifact") || last.contains("Review this change") {
        say("OK")
    } else if wants_page(&last) {
        say(page(false))
    } else if system.contains("HOW TO ANSWER") && last.contains("tide") {
        say("High tide is at 9. Checked twice.")
    } else {
        let topic: String = last.split_whitespace().take(12).collect::<Vec<_>>().join(" ");
        say(format!(
            "This is a practice answer, written on your Mac without Venice.\n\nYou asked about: {topic}\n\n1. Start with the smallest useful version.\n2. Try it, and write down what surprised you.\n3. Improve one thing at a time.\n\nCafé, naïve and 日本語 are here to check that every character arrives whole."
        ))
    };
    if model == "practice-large" {
        answer.reasoning = "First I read the request. Then I picked the simplest answer that fits.".into();
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(model: &str, text: &str) -> String {
        reply(&json!({"model": model, "messages": [{"role": "user", "content": text}]})).text
    }

    #[test]
    fn first_page_is_flawed_and_the_repair_is_not() {
        let first = ask("practice-small", "Build a tip page");
        assert!(first.contains("formatMoney(") && !first.contains("const formatMoney") && !first.contains("<label"));
        let second = ask("practice-small", "TEST REPORT\n- fails");
        assert!(second.contains("const formatMoney") && second.contains("<label"));
        assert_eq!(ask("practice-stubborn", "TEST REPORT"), page(false));
    }

    #[test]
    fn words_inside_words_do_not_trigger_a_page() {
        assert!(!ask("practice-small", "What happens to apples in spring?").contains("<html"));
    }
}
