# Vincennes

An unofficial Mac app for [Venice AI](https://venice.ai). It is not made, endorsed or supported by Venice.ai.

Vincennes puts these in one window:

- **The live Venice site.** You sign in on Venice's own page and use it as you would in a browser.
- **A studio over the site.** Write prompts and paste them into Venice, keep a prompt library, or work through a job with a guided relay. You press Send yourself.
- **An Artifact Lab.** It runs the pages, React components and scripts that Venice writes, presses their controls, checks them at three widths and lists what broke.
- **Orchestration.** Agents, crews, model comparisons and builds that test and repair themselves, through Venice's official API.
- **Your own engines.** Models in Ollama, LM Studio and other local servers, your command-line tools (Claude Code, Codex, Gemini CLI and more) and Apple's own model stand beside Venice's models everywhere.
- **Boosts and better answers.** Prompts get standards, skills, memory and passages from your documents. Answers get checked, criticised, rewritten and merged from several models.
- **A door for your other programs.** Claude Code, Codex and anything that takes an OpenAI address or an MCP server can use all of this from outside.

## Your models and tools

| What | How it gets in | What it needs |
|---|---|---|
| Ollama, LM Studio, llama.cpp, Jan, vLLM, KoboldCpp, GPT4All, MLX, Docker Model Runner | Found by itself while it runs. Others can be added by address. | Nothing |
| Claude Code, Codex, Gemini CLI, Qwen Code, GitHub Copilot, OpenCode, Goose, Grok | Through the helper, with your own account for each | The helper |
| Any other command-line tool | `vincennes cli add` | The helper |
| Apple's on-device model | By itself | macOS 26 and Apple Intelligence |
| Your MCP servers | `vincennes tool add` or `tool import` | The helper |

The app is closed off from the rest of your Mac by Apple's sandbox, so it can't start other programs. A small second program can: the helper, which you start yourself. [docs/INSTALL.md](docs/INSTALL.md) says how.

**Tools for every model.** Exact sums, memory, your documents, other models, the web, the Artifact Lab, one folder of yours, commands and your MCP tools. Models that can't call tools are told how to ask in words, so small local models can use them too. Before a model changes a file, runs a command or uses one of your own tools, it asks you. The web tools use the Venice API, so they need your key.

**On Venice's site too.** Venice's terms bar scripts there, so nothing is injected. Instead, Relay writes a boosted message for you to paste. If the model on the site asks for a tool, copy its answer: the tool runs on your Mac, and the next message brings the result back. Check finds faults in an answer you copied and writes the follow-up. A wrong sum or a part that was left out is pointed out as soon as you copy it.

**Does a boost help?** That depends on the model and on what you ask. "Test the boost" answers your own prompts with and without it, and has a judge compare them without knowing which is which.

## From Terminal and other programs

```
/Applications/Vincennes.app/Contents/Helpers/vincennes doctor
/Applications/Vincennes.app/Contents/Helpers/vincennes ask "Why is the sky blue?"
git diff | /Applications/Vincennes.app/Contents/Helpers/vincennes ask "Review this change"
/Applications/Vincennes.app/Contents/Helpers/vincennes help
```

In any Mac app, select text and choose Services, then "Ask in Vincennes" or "Check Answer in Vincennes". The text waits in the app until you send it.

To let other programs in, turn on "Let other programs use Vincennes" on the Engines page. It shows the line for each program.

## What uses your account and what costs money

| Part | How it reaches Venice | Cost |
|---|---|---|
| Venice tab | Your own sign-in on Venice's site | Your Venice account and plan, as usual |
| Compose and Relay | You paste, press Send and copy the answer | Same as above |
| Artifact Lab tests | Not at all, they run on your Mac | Free |
| "Fix in Venice" | Writes a message for you to send in your own chat | Your Venice account and plan |
| "Fix with the API" | API key | Billed to your API balance |
| Chats and runs with Venice's models, Media | API key | Billed to your API balance |
| Chats and runs with local models or Apple's | Not at all | Free |
| Chats and runs with a command-line tool | Not at all | Your account and plan with that tool |
| Skills, memory, documents, checks by rule | Not at all | Free. What they add goes to the model you ask. |
| Prompt library | Not at all | Free |
| Venice characters | API key | Uses your API key |

API spending stops at $5 a day and $1 a run unless you change it in Settings. The amounts are worked out on your Mac from Venice's listed prices. Where Venice lists no price, Vincennes uses a cautious estimate. Your balance on Venice is the exact figure.

## Get it

Download [Vincennes.zip](https://raw.githubusercontent.com/CartyChris/Vincennes/download/Vincennes.zip), the newest build that passed every check, and follow [docs/INSTALL.md](docs/INSTALL.md). It needs macOS 14 or later, on Apple silicon or Intel.

The app is not signed with a paid Apple certificate, so macOS warns you the first time you open it. The install page explains what to do.

## Screenshots

These were taken in Practice mode, so the answers in them are made up.

The studio over the site, with the Lab open:

![The Venice tab with the Lab panel beside it](https://raw.githubusercontent.com/CartyChris/Vincennes/screenshots/03-site-lab.png)

A build that tests and repairs its own page:

![The Artifact Lab](https://raw.githubusercontent.com/CartyChris/Vincennes/screenshots/04-lab.png)

The same prompt given to several models:

![A model comparison](https://raw.githubusercontent.com/CartyChris/Vincennes/screenshots/08-arena.png)

Models and tools on this Mac:

![The Engines page](https://raw.githubusercontent.com/CartyChris/Vincennes/screenshots/18-engines.png)

An answer from Venice's site, checked, with the follow-up ready to paste:

![The Relay panel with a checked answer](https://raw.githubusercontent.com/CartyChris/Vincennes/screenshots/21-site-check.png)

## Practice mode

```
open -n Vincennes.app --args --practice
```

Practice mode lets you try the app with no account and no key. The site is a stand-in page and the answers are made up. Nothing goes online and nothing costs money.

## Build from source

You need Xcode 26 or later and Rust 1.99 or later, installed with rustup.

```
git clone https://github.com/CartyChris/Vincennes.git
cd Vincennes
scripts/bundle.sh
open dist/Vincennes.app
```

## Status

This is an early version, 0.2.0.

Covered by automated tests:

- the core, against a local stand-in for Venice's API
- the Lab, in WebKit and Chromium, including a page that tries to reach the network
- the Mac app, against a practice page and the same stand-in
- local servers, command-line tools and MCP servers, against stand-ins that speak their formats
- the helper, with small programs made for the test, and its sandbox on a real Mac

Not tested:

- **The app has never been opened signed in to Venice.**
- **No live call to Venice's API has been made.**
- **No real Ollama, LM Studio, Claude Code, Codex or other tool has been used with it.** Their formats come from their documentation.
- Apple's model has been built in but never asked.
- The helper has not been started from a downloaded copy, where macOS may block it.
- The field names for background removal (cutout) uploads, price quotes and model constraints are inferred from Venice's published MCP client and docs. They may need changes.

[docs/TESTING.md](docs/TESTING.md) has a short checklist for trying it with a real account.

## Limits

- **No passkeys.** An app like this can't use them on another company's site without an entitlement that Apple grants.
- **Google may refuse to sign you in** inside an app. Use email on Venice's page instead.
- **No scripts on Venice's pages.** Section 12(d) of Venice's terms bars scripted, looped or automated requests through its website. Vincennes runs no code of its own there and never sends a message for you. Automation goes through the API.
- The Lab finds faults that show when a page runs. A pass doesn't prove that a page is correct or safe.

## Layout

| Folder | What is in it |
|---|---|
| `app/` | The Mac app, in Swift |
| `core/` | API client, engines, orchestration, storage and rules, and the helper with its commands, in Rust |
| `lab/` | The scripts that test an artifact, and the libraries it may use |
| `scripts/` | Build and packaging |
| `docs/` | [Design](docs/DESIGN.md), [core protocol](docs/PROTOCOL.md), [install](docs/INSTALL.md), [testing](docs/TESTING.md) |

## Licence

No licence has been chosen yet. Until one is, the usual copyright rules apply. The licences of the bundled libraries are in [lab/vendor/LICENSES.md](lab/vendor/LICENSES.md).
