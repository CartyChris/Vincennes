# Vincennes design

Unofficial macOS studio around Venice AI. Five things, in one window and around it:

1. **The live Venice site**, untouched, signed in by the person on Venice's own page.
2. **A studio laid over and beside it**: composer, prompt library, artifact lab, guided relay.
3. **An orchestrator** that runs chats, model comparisons, crews and self-testing builds through Venice's official API, and through models on the Mac.
4. **The person's own engines and tools**: local servers, command-line tools, Apple's model, a folder, commands and MCP servers.
5. **A way in from outside**: a program for Terminal, an address in OpenAI's shape, an MCP server and the Services menu.

## What the research decided

| Question | Finding (Dec 28-29, 2026) | Consequence |
|---|---|---|
| May an app automate the site? | Venice's terms (section 12(d), updated Nov 15, 2026) say the web interface is "for individual, interactive use only" and that "scripted, looped, or automated requests through the web interface are prohibited". Section 7.2 bars modifying the service. | **Vincennes injects no script into Venice's pages, reads no page structure and never presses Send.** Automation uses the official API. The site gets paste, copy, downloads and a guided relay in which the person sends every message. |
| Is there an official API? | Yes, `https://api.venice.ai/api/v1`: OpenAI-shaped chat with tools and streaming, image, video, audio, search, scrape, characters, models, billing. | Orchestrator targets it. Shapes come from Venice's MIT-licensed `@veniceai/mcp-server` 0.3.0 and its docs index. |
| Shell | The Venice site needs a real browser engine. WKWebView ships with macOS, so nothing is downloaded or bundled. Electron or CEF adds hundreds of MB. Tauri puts the studio itself in a web page, which is one more page to defend next to untrusted content. | **Swift, SwiftUI and AppKit shell with WKWebView.** |
| Core | Orchestration, streaming, storage, policy and artifact analysis need tests that run anywhere. | **Rust core behind a small C interface**, tested on Linux, and through the app on macOS. |
| Blood | Real: Anomaly's systems language, announced December 2026. Its own material calls it early pre-alpha, says syntax will break regularly and that the ownership checker still accepts some unsafe programs. Its UI package has no web view. | Not used. Revisit after 1.0. The C interface leaves room to swap a module. |
| Sign-in | Embedded web views cannot use passkeys for other sites without an Apple-granted entitlement. Google may refuse embedded views. | The app identifies itself honestly and never fakes a Safari user agent. Email sign-in happens on Venice's page. INSTALL.md says what to do when Google refuses. |

**An open question in the terms.** Read in full on Dec 29, 2026, section 12(d) bars access to the web interface through "any engine, software, tool" except Venice's own, and names no exception even for ordinary browsers. Read literally, it could cover any app that shows the site, this one included. It doesn't mention embedded browsers. Vincennes keeps to its plain purpose, one person using the site themselves, but only Venice can settle the wording. Section 7.1 also limits use to personal, non-commercial use.

## Working with the person's own tools

**Why there is a second program.** The app runs in Apple's sandbox. That is what keeps a page or a model from reaching the Mac, and the sandbox also bars starting other programs. Dropping it would weaken everything else. So the app stays closed off, and a helper, `Contents/Helpers/vincennes`, does what needs the rest of the Mac. The person starts it and pairs it with a code. Without it, everything else works.

**Who decides.** The app asks the person, and the helper checks again: only inside the folder of the run, no private files (keys, `.env`, credentials), no writing in `.git`. A command runs without a shell, with a clean environment, in a sandbox of its own: it writes in the folder and a temporary one, and has no network but this Mac.

**What the helper does not contain.** A command-line tool that works in a folder is a program the person already trusts with their account. It runs under its own rules and its own sandbox, which Vincennes never turns off. Vincennes picks the setting in which the tool may edit files but still refuses what it would have to ask about. It also follows settings that the folder holds for it, such as a project's own hooks, so the question before it starts says to pick only folders that are trusted. A tool that is only asked a question starts in an empty folder with its tools off where it has such a setting. Codex can still read files then. `sandbox-exec`, which contains commands, is marked as deprecated by Apple and still ships with macOS. Where it is missing, commands are refused.

**Reading a folder and the web together.** A web page can hold instructions that try to send files out. So once a run may read a folder, a search, a page, an image, a question to another company's model or one of the person's own tools asks every time, with its full text. What the run's own model reads goes to that model, as the folder picker says.

**Better answers.** Three ideas, each measurable: check what can be checked by rule, have a different model criticise, and keep the best version instead of the last. A boost isn't assumed to help: a proof run compares the same prompts with and without it, judged without names and in both orders.

## Safety properties, each with a test

TESTING.md names the tests.

| # | Property | Checked by |
|---|---|---|
| S1 | The Venice web view has no user scripts and no message handlers. | Swift test on the live configuration |
| S2 | A page cannot reach native code. Artifacts can only post telemetry, and it is size-capped: that limits what is kept, not what a page may try to send. | Swift test, Rust parser tests |
| S3 | An artifact runs in a separate, non-persistent web view with its own origin, and cannot reach the network unless the person allows listed code CDNs. | macOS test with a hostile artifact and a local listener that must see no request |
| S4 | The API key lives in the Keychain. It never reaches a log, event, error, export or database. | Rust test with a sentinel key across every output, Swift test on the real Keychain |
| S5 | Model output and web results are data. The app itself cannot touch the disk or run programs. Through the helper, an agent reaches only the folder the person chose, and a step that changes a file, runs a command, uses one of the person's tools, spends money or visits a new site asks first. | Rust engine and helper tests |
| S6 | Every run has a step limit, an output limit and a spending limit, and stops when one is hit. | Rust engine tests |
| S7 | If the studio fails, the site still works: the site view does not depend on the core. | Swift test with the core missing |
| S8 | A command that was allowed stays in its folder: it can't write elsewhere, read the home folder or reach the internet. | Test on a real Mac with a hostile script |
| S9 | The helper and the gateway listen on this Mac only, want a token that is compared whole, and refuse requests that come from a web page. | Rust tests |
| S10 | On Venice's site a relay sends nothing. It runs only the tools that were offered, and those that need a yes ask. | Rust relay tests, S1 |

## Layout

```
core/                 Rust workspace
  vincennes-core/     client, engine, store, policy, artifacts
  vincennes-ffi/      C interface (static library)
  vincennes-cli/      the helper, and the commands for Terminal
  vincennes-mock/     local stand-in for the Venice API (tests and Practice mode)
lab/                  in-page collector and checks for the Artifact Lab, their tests, vendored React
app/                  Swift package: VincennesKit (logic and views), Vincennes (executable), CVincennes (C header)
scripts/              core.sh (static library), bundle.sh (app and zip), icon.swift, tour.sh (screenshots)
docs/                 this file, PROTOCOL.md, TESTING.md, INSTALL.md
```
