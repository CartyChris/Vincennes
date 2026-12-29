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
    let script: [(&str, Value); 7] = [
        ("web_search", json!({"query": "tip splitting etiquette"})),
        ("read_page", json!({"url": "https://example.com/tipping"})),
        ("write_file", Value::Null),
        ("list_files", json!({})),
        ("read_file", json!({"path": "index.html"})),
        ("test_artifact", json!({})),
        ("make_image", json!({"prompt": "two friends sharing a bill at a cafe"})),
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

    let mut answer = if last.contains("### Answer ") {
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
    } else if last.contains("Review this artifact") {
        say("OK")
    } else if wants_page(&last) {
        say(page(false))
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
