//! `vincennes` in Terminal: the helper that the app needs for command-line tools, and Vincennes for
//! every other program on this Mac.

mod client;
mod clis;
mod files;
mod helper;
mod jail;
mod mcp;
mod place;
mod proc;

use client::{serve_stdio, Own, Way};
use helper::{identity, Helper};
use jail::Jail;
use place::{is_id, Custom, McpServer, Place};
use serde_json::{json, Value};
use std::io::{IsTerminal, Read, Write};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const HELP: &str = "\
Vincennes in Terminal

Connect the app to your command-line tools
  vincennes helper                 Run the helper. Leave it open, or install it.
  vincennes helper install         Start it at every login. Undo with: helper uninstall
  vincennes connect                Show the code to paste into the app.
  vincennes doctor                 Show what was found on this Mac.

Ask, from any folder
  vincennes ask \"question\"         One model. Text piped in is added to the question.
  vincennes fuse \"question\"        Several models, and one answer from the best of them.
  vincennes refine \"question\"      An answer that is criticised and rewritten.
  vincennes boost \"prompt\"         The prompt with your standards, skills, memory and documents.
  vincennes check                  Look for cut code, broken JSON and wrong sums in text piped in.
  vincennes models                 Every model that can be asked.
     --model NAME   --models A,B,C   --rounds N   --plain (no boost)

Use Vincennes in other programs
  vincennes setup                  How to add it to Claude Code, Codex, Gemini CLI and others.
  vincennes mcp                    MCP server on standard input and output. Other programs start this.
  vincennes serve                  An address in OpenAI's shape, for programs that take one.

Your own tools
  vincennes cli list               Command-line tools that can be models.
  vincennes cli add ID [--name N] [--models A,B] -- PROGRAM ARGS
                                   {prompt}, {system} and {model} are filled in. Without {prompt},
                                   the prompt goes to standard input.
  vincennes cli models ID A,B      Name the models of a tool.
  vincennes cli remove ID
  vincennes tool list              MCP servers whose tools your models may use.
  vincennes tool add ID -- PROGRAM ARGS     or: tool add ID URL
  vincennes tool import [ID ...]   Take over servers set up in Claude. Without names, it lists them.
  vincennes tool remove ID

Without the app open, models at Venice need your key in VENICE_API_KEY. Local models need nothing.
";

type Done = Result<(), String>;

/// What stands on the command line, sorted.
#[derive(Default, Debug, PartialEq)]
struct Args {
    words: Vec<String>,
    options: Vec<(String, String)>,
    /// Everything after `--`.
    rest: Vec<String>,
}

const FLAGS: &[&str] = &["plain", "help", "json", "version"];

fn parse(raw: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut out = Args::default();
    let mut raw = raw.into_iter();
    while let Some(word) = raw.next() {
        if word == "--" {
            out.rest.extend(raw);
            break;
        }
        if word == "-h" {
            out.options.push(("help".into(), String::new()));
        } else if let Some(name) = word.strip_prefix("--") {
            let (name, value) = name.split_once('=').map_or((name, None), |(n, v)| (n, Some(v.to_owned())));
            let value = match value {
                Some(value) => value,
                None if FLAGS.contains(&name) => String::new(),
                None => raw.next().ok_or_else(|| format!("--{name} needs a value."))?,
            };
            out.options.push((name.to_owned(), value));
        } else {
            out.words.push(word);
        }
    }
    Ok(out)
}

impl Args {
    fn has(&self, name: &str) -> bool {
        self.options.iter().any(|(n, _)| n == name)
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.options.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    fn list(&self, name: &str) -> Vec<String> {
        self.get(name).map(split_list).unwrap_or_default()
    }

    fn only(&self, allowed: &[&str]) -> Done {
        match self.options.iter().find(|(n, _)| !allowed.contains(&n.as_str())) {
            Some((n, _)) => Err(format!("There is no option --{n} here. See: vincennes help")),
            None => Ok(()),
        }
    }
}

fn split_list(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

/// The question on the line, with whatever was piped in under it.
fn question(words: &[String]) -> Result<String, String> {
    let mut text = words.join(" ");
    if !std::io::stdin().is_terminal() {
        let mut piped = String::new();
        std::io::stdin().take(20_000_000).read_to_string(&mut piped).map_err(|_| "What was piped in isn't text.".to_owned())?;
        if !piped.trim().is_empty() {
            text = if text.is_empty() { piped } else { format!("{text}\n\n{}", piped.trim_end()) };
        }
    }
    if text.trim().is_empty() {
        return Err("Write a question first. See: vincennes help".into());
    }
    Ok(text)
}

fn this_program() -> String {
    std::env::current_exe().map_or_else(|_| "vincennes".into(), |p| p.to_string_lossy().into_owned())
}

/// For a shell, in quotes when it needs them.
fn quoted(text: &str) -> String {
    let simple = !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c));
    if simple {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

fn main() -> ExitCode {
    let done = parse(std::env::args().skip(1)).and_then(|args| {
        let place = Place::of_this_user().map_err(|e| e.to_string())?;
        if matches!(args.words.first().map(String::as_str), Some("helper" | "serve")) {
            hold_signals();
        }
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().map_err(|e| e.to_string())?;
        let done = runtime.block_on(go(&place, args));
        // A thread may still wait for standard input, and nobody needs it any more.
        runtime.shutdown_background();
        done
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

async fn go(place: &Place, args: Args) -> Done {
    let word = |i: usize| args.words.get(i).map(String::as_str);
    if args.has("version") || word(0) == Some("version") {
        println!("vincennes {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.has("help") || matches!(word(0), None | Some("help")) {
        print!("{HELP}");
        return Ok(());
    }
    let boost = !args.has("plain");
    match (word(0).unwrap_or(""), word(1)) {
        ("helper", None | Some("run")) => run_helper(place).await,
        ("helper", Some("install")) => install(place),
        ("helper", Some("uninstall")) => uninstall(place),
        ("connect", None) => show_code(place),
        ("doctor", None) => doctor(place).await,

        ("ask", _) => {
            args.only(&["model", "system", "plain"])?;
            let body =
                json!({"question": question(&args.words[1..])?, "model": args.get("model"), "system": args.get("system"), "boost": boost});
            ask(place, "ask_model", body).await
        }
        ("fuse", _) => {
            args.only(&["model", "models", "plain"])?;
            let mut body = json!({"question": question(&args.words[1..])?, "lead_model": args.get("model"), "boost": boost});
            let models = args.list("models");
            if !models.is_empty() {
                body["models"] = json!(models);
            }
            ask(place, "fuse_answers", body).await
        }
        ("refine", _) => {
            args.only(&["model", "critic", "rounds", "answer", "plain"])?;
            let rounds = args.get("rounds").map(|r| r.parse::<u32>().map_err(|_| "--rounds needs a number.".to_owned())).transpose()?;
            let answer = args.get("answer").map(|f| std::fs::read_to_string(f).map_err(|_| format!("{f} can't be read."))).transpose()?;
            let body = json!({"question": question(&args.words[1..])?, "model": args.get("model"), "critic_model": args.get("critic"), "rounds": rounds, "answer": answer, "boost": boost});
            ask(place, "refine_answer", body).await
        }
        ("boost", _) => ask(place, "boost_prompt", json!({"text": question(&args.words[1..])?})).await,
        ("check", _) => ask(place, "check_answer", json!({"answer": question(&args.words[1..])?})).await,
        ("models", None) => ask(place, "list_models", json!({})).await,

        ("mcp", None) => serve_stdio(Arc::new(Way::open(place).await?)).await,
        ("serve", None) => serve(place).await,
        ("setup", which) => {
            setup(which);
            Ok(())
        }
        ("cli", Some(what)) => cli(place, what, &args),
        ("tool", Some(what)) => tool(place, what, &args).await,
        ("cli", None) => cli(place, "list", &args),
        ("tool", None) => tool(place, "list", &args).await,
        _ => Err("That isn't a command. See: vincennes help".into()),
    }
}

async fn ask(place: &Place, tool: &str, mut body: Value) -> Done {
    if let Some(fields) = body.as_object_mut() {
        fields.retain(|_, v| !v.is_null());
    }
    let way = Arc::new(Way::open(place).await?);
    let text = way.tool(tool, body).await?;
    // Whoever reads this may stop early, as `head` does.
    let _ = writeln!(std::io::stdout(), "{}", text.trim_end());
    Ok(())
}

// The helper ---------------------------------------------------------------------------------------------

async fn run_helper(place: &Place) -> Done {
    let jail = Jail::here();
    let helper = Arc::new(Helper::new(place.clone(), jail));
    let stop = CancellationToken::new();
    let on_end = stop.clone();
    tokio::spawn(async move {
        if tokio::task::spawn_blocking(wait_for_signal).await.is_ok() {
            on_end.cancel();
        }
    });
    let shown = place.clone();
    let ready = move |port: u16| {
        println!("The Vincennes helper is running on port {port}. Leave this window open.");
        if !jail.contains() {
            println!("Commands are off, because this system can't contain them.");
        }
        let _ = show_code(&shown);
    };
    helper.serve(stop, ready).await.map_err(|e| format!("The helper couldn't start: {e}"))
}

/// Blocks until Control-C, a closed window or a request to end.
fn wait_for_signal() {
    // SAFETY: the set is filled in before it is used, and sigwait only reads it. The signals are blocked
    // in every thread, because `hold_signals` runs before any other thread starts.
    unsafe {
        let set = endings();
        let mut got = 0;
        libc::sigwait(&set, &mut got);
    }
}

/// The signals that ask a program to end.
fn endings() -> libc::sigset_t {
    // SAFETY: sigemptyset makes the zeroed set valid before a signal is added to it.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::sigaddset(&mut set, signal);
        }
        set
    }
}

/// Keeps those signals for `wait_for_signal`, so that the programs we started are stopped first.
fn hold_signals() {
    // SAFETY: the set is valid, and no old mask is asked for. Programs that we start get a clean mask from std.
    unsafe {
        let set = endings();
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

fn show_code(place: &Place) -> Done {
    let (port, token) = identity(place).map_err(|e| e.to_string())?;
    let code = vincennes_core::link::pairing_code(port, &token);
    println!("\nPaste this into Vincennes, on the Engines page:\n\n{code}\n");
    // Only when a person looks at it, so that a login item doesn't change the clipboard.
    if cfg!(target_os = "macos") && std::io::stdout().is_terminal() {
        let copied = Command::new("/usr/bin/pbcopy").stdin(std::process::Stdio::piped()).spawn().and_then(|mut child| {
            if let Some(mut input) = child.stdin.take() {
                input.write_all(code.as_bytes())?;
            }
            child.wait()
        });
        if copied.is_ok_and(|s| s.success()) {
            println!("It is on your clipboard. It lets the app start your tools, so don't share it.");
        }
    }
    Ok(())
}

const LABEL: &str = "app.vincennes.helper";

fn agent_file(place: &Place) -> std::path::PathBuf {
    place.home.join(format!("Library/LaunchAgents/{LABEL}.plist"))
}

fn launchctl(args: &[&str]) -> bool {
    Command::new("/bin/launchctl")
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn domain() -> String {
    // SAFETY: getuid takes nothing and can't fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

fn install(place: &Place) -> Done {
    if !cfg!(target_os = "macos") {
        return Err("Login items exist only on a Mac.".into());
    }
    let escape = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let program = this_program();
    if program.contains("/AppTranslocation/") || program.starts_with("/Volumes/") {
        return Err("Move Vincennes to your Applications folder first, open it once from there, and try again.".into());
    }
    let path = std::env::var("PATH").unwrap_or_default();
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key><string>{LABEL}</string>\n  <key>ProgramArguments</key><array><string>{}</string><string>helper</string></array>\n  <key>EnvironmentVariables</key><dict><key>PATH</key><string>{}</string></dict>\n  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>\n  <key>ProcessType</key><string>Interactive</string>\n</dict>\n</plist>\n",
        escape(&program),
        escape(&path)
    );
    let file = agent_file(place);
    identity(place).map_err(|e| e.to_string())?;
    file.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&file, plist))
        .map_err(|e| format!("The login item couldn't be written: {e}"))?;
    launchctl(&["bootout", &format!("{}/{LABEL}", domain())]);
    if !launchctl(&["bootstrap", &domain(), &file.to_string_lossy()]) {
        return Err("macOS didn't take the login item. Run it by hand instead: vincennes helper".into());
    }
    println!("The helper runs now, and starts by itself when you log in. macOS may show a note about it.");
    show_code(place)
}

fn uninstall(place: &Place) -> Done {
    launchctl(&["bootout", &format!("{}/{LABEL}", domain())]);
    let _ = std::fs::remove_file(agent_file(place));
    println!("The helper is stopped and won't start by itself any more.");
    Ok(())
}

async fn doctor(place: &Place) -> Done {
    println!("Vincennes {}", env!("CARGO_PKG_VERSION"));
    let tools = clis::installed(place);
    println!("\nCommand-line tools");
    for t in &tools {
        println!("  {:<10} {}  {}", t.id, t.name, t.path.display());
    }
    if tools.is_empty() {
        println!("  None found. Looked for: {}", clis::known_ids().join(", "));
    }
    let app = Way::app(place).await.is_some();
    let own = tokio::task::spawn_blocking({
        let place = place.clone();
        move || {
            let own = Own::start(&place)?;
            own.wait("engines.refresh", json!({}))
        }
    });
    let found = own.await.map_err(|e| e.to_string())??;
    println!("\nLocal model servers");
    let servers = found["servers"].as_array().cloned().unwrap_or_default();
    for s in &servers {
        println!("  {:<24} {}  {} models", s["name"].as_str().unwrap_or(""), s["url"].as_str().unwrap_or(""), s["models"]);
    }
    if servers.is_empty() {
        println!("  None is running. Ollama, LM Studio, llama.cpp, Jan, vLLM and others are found once they are on.");
    }
    println!("\nYour own tools (MCP): {}", place.mcp_servers().len());
    println!("Helper: {}", if found["helper"]["running"] == true { "running" } else { "not running. Start it with: vincennes helper" });
    println!("App: {}", if app { "open to other programs" } else { "not open to other programs. The switch is on its Engines page." });
    println!(
        "Commands: {}",
        if Jail::here().contains() { "contained by Apple's sandbox" } else { "off, because this system can't contain them" }
    );
    println!("Venice key in this Terminal: {}", if std::env::var_os("VENICE_API_KEY").is_some() { "yes" } else { "no" });
    Ok(())
}

// Other programs ----------------------------------------------------------------------------------------------

async fn serve(place: &Place) -> Done {
    let show = |v: &Value| {
        println!("Address for OpenAI's shape:  {}", v["openai_url"].as_str().unwrap_or(""));
        println!("Address for MCP:             {}", v["mcp_url"].as_str().unwrap_or(""));
        println!("Key or token:                {}", v["token"].as_str().unwrap_or(""));
        println!("\nAdd +boost to a model's name to boost it. Ask /v1/models for the names.");
    };
    if let Some(Way::App { url, token, .. }) = Way::app(place).await {
        println!("The app is open and answers already.\n");
        show(&json!({"openai_url": format!("{url}/v1"), "mcp_url": format!("{url}/mcp"), "token": token}));
        return Ok(());
    }
    let place = place.clone();
    let own = tokio::task::spawn_blocking(move || {
        let own = Own::start(&place)?;
        own.call("settings.set", json!({"gateway": true}))?;
        for _ in 0..100 {
            let status = own.call("gateway.status", json!({}))?;
            if status["on"] == true {
                return Ok::<_, String>((own, status));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Err("The address couldn't be opened.".into())
    });
    let (own, status) = own.await.map_err(|e| e.to_string())??;
    show(&status);
    println!("\nLeave this window open. Control-C ends it.");
    let _ = tokio::task::spawn_blocking(wait_for_signal).await;
    drop(own);
    Ok(())
}

fn setup(which: Option<&str>) {
    let me = this_program();
    let q = quoted(&me);
    let json_shape = json!({"mcpServers": {"vincennes": {"command": me, "args": ["mcp"]}}});
    let all = [
        ("claude", "Claude Code", format!("claude mcp add --scope user vincennes -- {q} mcp")),
        ("codex", "Codex", format!("codex mcp add vincennes -- {q} mcp")),
        ("gemini", "Gemini CLI", format!("gemini mcp add --scope user vincennes {q} mcp")),
        (
            "other",
            "Claude Desktop, Cursor and most others, in their MCP settings",
            serde_json::to_string_pretty(&json_shape).unwrap_or_default(),
        ),
    ];
    println!("This gives your other tools your models, memory and documents. Run the line for the one you use.\n");
    for (id, name, line) in all.iter().filter(|(id, ..)| which.is_none_or(|w| w == *id)) {
        println!("{name}{}\n\n{line}\n", if *id == "other" { "" } else { ", in Terminal" });
    }
    println!("For a program that takes an address in OpenAI's shape, run: {q} serve");
}

// The person's own tools ------------------------------------------------------------------------------------------

fn cli(place: &Place, what: &str, args: &Args) -> Done {
    let mut all = place.customs();
    let id = args.words.get(2).map(String::as_str);
    match (what, id) {
        ("list", None) => {
            for t in clis::installed(place) {
                let models = if t.models.is_empty() { String::new() } else { format!("  ({})", t.models.join(", ")) };
                println!("{:<12} {}{models}", t.id, t.name);
            }
            for (id, _) in all.iter().filter(|(id, _)| clis::find(place, id).is_none()) {
                println!("{id:<12} isn't installed");
            }
            return Ok(());
        }
        ("add", Some(id)) => {
            if !is_id(id) || clis::known_ids().contains(&id) {
                return Err("Pick a short name of small letters, digits and dashes that isn't taken.".into());
            }
            let Some(program) = args.rest.first() else {
                return Err("Give the command after --, as in: vincennes cli add mine -- mytool --ask {prompt}".into());
            };
            if place.find(program).is_none() {
                return Err(format!("{program} isn't installed, or its folder isn't known here. Give its whole path."));
            }
            all.insert(
                id.to_owned(),
                Custom { name: args.get("name").unwrap_or(id).to_owned(), command: args.rest.clone(), models: args.list("models") },
            );
        }
        ("models", Some(id)) => {
            let models = args.words.get(3).map(|m| split_list(m)).unwrap_or_default();
            if clis::known_ids().contains(&id) {
                all.insert(id.to_owned(), Custom { models, ..Default::default() });
            } else {
                all.get_mut(id).ok_or("There is no tool with that name.")?.models = models;
            }
        }
        ("remove", Some(id)) => {
            all.remove(id).ok_or("There is no tool of yours with that name.")?;
        }
        _ => return Err("Use list, add, models or remove. See: vincennes help".into()),
    }
    place.save_customs(&all).map_err(|e| e.to_string())?;
    println!("Saved. Refresh the Engines page to see it in the app.");
    Ok(())
}

async fn tool(place: &Place, what: &str, args: &Args) -> Done {
    let mut all = place.mcp_servers();
    match (what, args.words.get(2)) {
        ("list", None) => {
            if all.is_empty() {
                println!("None yet. See: vincennes help");
                return Ok(());
            }
            let found = Arc::new(mcp::Servers::default()).list(place).await;
            for s in found["servers"].as_array().into_iter().flatten() {
                let state = s["error"].as_str().map_or_else(|| format!("{} tools", s["tools"]), str::to_owned);
                println!("{:<16} {:<28} {state}", s["name"].as_str().unwrap_or(""), s["about"].as_str().unwrap_or(""));
            }
            return Ok(());
        }
        ("add", Some(id)) => {
            if !is_id(id) {
                return Err("Pick a short name of small letters, digits and dashes.".into());
            }
            let server = match (args.rest.split_first(), args.words.get(3)) {
                (Some((program, rest)), None) => McpServer { command: Some(program.clone()), args: rest.to_vec(), ..Default::default() },
                (None, Some(url))
                    if url.starts_with("https://") || url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost") =>
                {
                    McpServer { url: Some(url.clone()), ..Default::default() }
                }
                _ => return Err("Give a command after --, or an https address.".into()),
            };
            all.insert(id.clone(), server);
        }
        ("remove", Some(id)) => {
            all.remove(id).ok_or("There is no server with that name.")?;
        }
        ("import", first) => {
            let found = importable(place);
            let Some(_) = first else {
                for (id, s) in &found {
                    println!("{id:<24} {}", s.command.as_deref().or(s.url.as_deref()).unwrap_or(""));
                }
                println!(
                    "{}",
                    if found.is_empty() {
                        "No servers were found in Claude's settings."
                    } else {
                        "\nTake some over with: vincennes tool import NAME"
                    }
                );
                return Ok(());
            };
            for id in &args.words[2..] {
                let (_, server) = found.iter().find(|(n, _)| n == id).ok_or_else(|| format!("{id} isn't among them."))?;
                all.insert(id.clone(), server.clone());
            }
        }
        _ => return Err("Use list, add, import or remove. See: vincennes help".into()),
    }
    place.save_mcp_servers(&all).map_err(|e| e.to_string())?;
    println!("Saved.");
    Ok(())
}

/// Servers in the settings of Claude Code and Claude Desktop, with names that fit here.
fn importable(place: &Place) -> Vec<(String, McpServer)> {
    let files = [".claude.json", "Library/Application Support/Claude/claude_desktop_config.json"];
    let mut out: Vec<(String, McpServer)> = Vec::new();
    for file in files {
        let read = std::fs::read(place.home.join(file)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        for (name, server) in read.iter().filter_map(|v| v["mcpServers"].as_object()).flatten() {
            let id: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
            let id = id.trim_matches('-').chars().take(24).collect::<String>();
            let Ok(server) = serde_json::from_value::<McpServer>(server.clone()) else { continue };
            // Vincennes itself would only call itself.
            let ours =
                server.args.first().is_some_and(|a| a == "mcp") && server.command.as_deref().is_some_and(|c| c.ends_with("vincennes"));
            if is_id(&id) && !ours && !out.iter().any(|(n, _)| *n == id) {
                out.push((id, server));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Args {
        parse(line.split(' ').map(str::to_owned)).unwrap()
    }

    #[test]
    fn the_line_is_sorted_out() {
        let a = parsed("cli add mine --name=My --models a,b -- prog --x {prompt}");
        assert_eq!(a.words, ["cli", "add", "mine"]);
        assert_eq!(
            (a.get("name"), a.list("models"), a.rest.join(" ")),
            (Some("My"), vec!["a".to_owned(), "b".to_owned()], "prog --x {prompt}".to_owned())
        );
        assert!(parsed("ask --plain hi").has("plain") && parsed("ask --plain hi").words == ["ask", "hi"]);
        assert!(parse(["ask".to_owned(), "--model".to_owned()]).is_err());
        assert!(a.only(&["name"]).is_err() && a.only(&["name", "models"]).is_ok());
    }

    #[test]
    fn servers_are_taken_over_from_claude() {
        let dir = tempfile::tempdir().unwrap();
        let place = Place { home: dir.path().into(), dir: dir.path().join(".vincennes"), search: vec![] };
        let settings = json!({"mcpServers": {"My Files!": {"command": "npx", "args": ["-y", "x"], "type": "stdio"}, "vincennes": {"command": "/a/vincennes", "args": ["mcp"]}}});
        std::fs::write(dir.path().join(".claude.json"), settings.to_string()).unwrap();
        let found = importable(&place);
        assert_eq!((found.len(), found[0].0.as_str(), found[0].1.command.as_deref()), (1, "my-files", Some("npx")));
    }

    #[test]
    fn odd_paths_are_quoted_for_a_shell() {
        assert_eq!(quoted("/Applications/Vincennes.app/x"), "/Applications/Vincennes.app/x");
        assert_eq!(quoted("/A b/it's"), "'/A b/it'\\''s'");
    }

    #[test]
    fn the_help_names_every_command() {
        for word in
            ["helper", "connect", "doctor", "ask", "fuse", "refine", "boost", "check", "models", "setup", "mcp", "serve", "cli", "tool"]
        {
            assert!(HELP.contains(&format!("vincennes {word}")), "{word}");
        }
    }
}
