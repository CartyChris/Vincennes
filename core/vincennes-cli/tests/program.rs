//! Runs the finished program the way a person and their other programs do.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn vincennes(home: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_vincennes"));
    c.args(args).env("HOME", home).env_remove("VENICE_API_KEY").env_remove("VINCENNES_HOME").stdin(Stdio::null());
    c
}

fn said(output: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

/// Stops a program however the test ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn commands_work_without_the_app_a_key_or_a_model() {
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| vincennes(home.path(), args).output().unwrap();
    assert!(said(&run(&["help"])).contains("vincennes helper install"));
    assert!(run(&["doctor"]).status.success());
    let check = run(&["check", "That makes 20 x 4 = 81 in all."]);
    assert!(check.status.success() && said(&check).contains("80"), "{}", said(&check));
    let boosted = run(&["boost", "Plan a small garden"]);
    assert!(said(&boosted).starts_with("Plan a small garden"), "{}", said(&boosted));
    // Nothing can answer here, and that is said instead of waited for.
    let asked = run(&["ask", "--model", "practice-none", "hello"]);
    assert!(!asked.status.success() && !said(&asked).trim().is_empty());
    assert!(!run(&["frobnicate"]).status.success());
}

#[test]
fn another_program_can_start_it_as_an_mcp_server() {
    let home = tempfile::tempdir().unwrap();
    let mut server = Running(vincennes(home.path(), &["mcp"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
    let mut input = server.0.stdin.take().unwrap();
    let mut lines = BufReader::new(server.0.stdout.take().unwrap()).lines();
    let mut ask = |message: Value| -> Value {
        writeln!(input, "{message}").unwrap();
        serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap()
    };
    let hello = ask(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}));
    assert_eq!((hello["id"].clone(), hello["result"]["serverInfo"]["name"].clone()), (json!(1), json!("vincennes")));
    let tools = ask(json!({"jsonrpc": "2.0", "id": "a", "method": "tools/list"}));
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 8);
    let checked = ask(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "check_answer", "arguments": {"answer": "It is 20 x 4 = 81."}}}));
    assert!(checked["result"]["content"][0]["text"].as_str().unwrap().contains("80"), "{checked}");
}

/// A question goes from Terminal through a core and the helper to a tool, and its answer comes back.
#[test]
fn a_tool_of_ones_own_answers_through_the_helper() {
    let home = tempfile::tempdir().unwrap();
    let added = vincennes(home.path(), &["cli", "add", "parrot", "--name", "Parrot", "--", "/bin/cat"]).output().unwrap();
    assert!(added.status.success(), "{}", said(&added));
    let mut helper = Running(vincennes(home.path(), &["helper"]).stdout(Stdio::piped()).spawn().unwrap());
    let mut printed = BufReader::new(helper.0.stdout.take().unwrap()).lines();
    let first = printed.next().unwrap().unwrap();
    assert!(first.contains("running on port"), "{first}");
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let asked = vincennes(home.path(), &["ask", "--plain", "--model", "cli:parrot", "the tide is high"]).output().unwrap();
        if asked.status.success() {
            assert!(said(&asked).contains("the tide is high"), "{}", said(&asked));
            break;
        }
        assert!(Instant::now() < end, "{}", said(&asked));
    }
    assert!(said(&vincennes(home.path(), &["models"]).output().unwrap()).contains("cli:parrot"));
}
