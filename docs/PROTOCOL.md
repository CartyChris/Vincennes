# Core protocol

The Swift shell and the Rust core talk JSON over a small C interface.

```c
typedef struct VcCore VcCore;
typedef void (*vc_event_cb)(void *ctx, const uint8_t *json, size_t len);

VcCore *vc_new(const char *config_json, vc_event_cb cb, void *ctx);   // NULL on failure
char   *vc_call(VcCore *core, const char *request_json);              // never NULL; free with vc_string_free
void    vc_string_free(char *s);
bool    vc_lab_fetch(VcCore *core, const char *session, const char *path, VcResponse *out);
void    vc_response_free(VcResponse *r);
void    vc_free(VcCore *core);                                        // blocks until callbacks have stopped

typedef struct { uint16_t status; char *mime; char *csp; uint8_t *body; size_t body_len; } VcResponse;
```

`config_json`: `{"data_dir": "...", "practice": false, "base_url": null, "memory_secrets": false}`.
Practice mode starts the local mock and points the client at it. `base_url` is honoured only in debug builds and only for loopback hosts.
Callbacks arrive on a core thread. The callee copies the bytes before returning.

## Calls

Request: `{"cmd":"chat.create","args":{...},"op":"<caller's uuid>"}`.
Answer, always at once: `{"ok":true,"value":...}` or `{"ok":false,"error":{"code":"...","message":"...","hint":"..."}}`.
Commands marked **async** answer `{"ok":true,"value":{"pending":true}}` and later emit `{"event":"op.done","op":"...","value":...}` or `{"event":"op.failed","op":"...","error":{...}}`.

Error codes: `no_key`, `unauthorized`, `insufficient_balance`, `rate_limited` (with `retry_after_s`), `bad_request`, `content_refused`, `model_not_found`, `network`, `upstream`, `limit`, `cancelled`, `not_found`, `invalid`, `internal`. `message` is a plain sentence for people. Neither field may hold the key or a raw upstream body.

All times are RFC 3339 UTC strings. Ids are opaque strings. Absent optional fields are omitted or null.

### App, key, settings
| cmd | args | value |
|---|---|---|
| `app.info` | | `{version, practice, data_dir, schema}` |
| `key.status` | | `{present}` |
| `key.set` | `{key}` | `{present}` |
| `key.clear` | | `{present}` |
| `settings.get` | | `Settings` |
| `settings.set` | partial `Settings` | `Settings` |
| `spend.today` | | `{usd, calls, unpriced_calls, limit_usd}` |
| `account.check` **async** | | `{ok, detail}` (raw balances if the key may read them) |

`Settings`: `{default_model, build_model, daily_limit_usd: 5.0, run_limit_usd: 1.0, lab_network: "none"|"cdn", clipboard_watch: true, web_search_default: "off"|"auto"|"on", include_venice_system_prompt: false, home_url: "https://venice.ai/", boost: Boost, critic_model, local_servers: [{id, name, url}], gateway: false}`. In settings, a boost is on to begin with: it is what new chats and prompts for the site are given.

Every command except those of the key, the account, media and characters works without a key when the models it asks aren't Venice's.

### Models
| cmd | args | value |
|---|---|---|
| `models.refresh` **async** | | `[Model]` |
| `models.list` | `{kind?}` | `[Model]` (cached) |

`Model`: `{id, name, kind: "text"|"image"|"video"|"tts"|"asr"|"music"|"embedding"|"upscale"|"inpaint"|"other", context_tokens?, max_output_tokens?, privacy?, traits: [string], capabilities: [string], input_usd_per_m?, output_usd_per_m?, unit_usd?, voices: [string], durations: [string], aspect_ratios: [string], resolutions: [string], beta, offline, engine: "venice"|"local"|"cli"|"apple", source}`. Capabilities are Venice's own flag names that are true, for example `supportsFunctionCalling`, `supportsVision`, `supportsReasoning`, `supportsWebSearch`.

Ids of models that aren't Venice's say where they are: `local:<server>/<model>`, `cli:<tool>`, `cli:<tool>/<model>` and `apple:on-device`. They go wherever a model id goes. `source` names the server or tool. `models.list` holds them from the last `engines.refresh`.

### Engines on this Mac
| cmd | args | value |
|---|---|---|
| `engines.refresh` **async** | | `{servers: [Server], helper: Helper, apple, models: [Model]}` |
| `engines.add_server` | `{name?, url}` | `Settings`; only for this Mac or a private network |
| `engines.remove_server` | `{id}` | `Settings` |
| `helper.link` **async** | `{code}` | as `engines.refresh`; the code comes from `vincennes helper` |
| `helper.unlink` | | `{}` |
| `helper.mcp` **async** | | `{servers: [{name, about, tools, error?}], tools: [...]}` |
| `apple.status` | `{available, reason?, context_tokens?}` | `{}`; the shell says whether Apple's model can be used |
| `apple.piece` | `{request, text?, done?, error?}` | `{wanted}`; false means that nobody waits for more |
| `gateway.status` | | `{on, url, openai_url, mcp_url, token}` |
| `gateway.renew` **async** | | as `gateway.status`, with a new token |

`Server`: `{id, name, url, running, models, own}`. `Helper`: `{linked, running, version?, contained?, clis: [{id, name, version, path, models, works}], servers}`. `works` means that the tool can work in a folder, and `contained` that commands can run in a sandbox.

Apple's model can be reached only from Swift. The core emits `apple.request {request, system, prompt, temperature?}` and the shell answers with `apple.piece` until `done`.

### Boosts
`Boost`: `{on: false, standards: true, auto_skills: true, skills: [id], memory: true, knowledge: true, shelves: [id]}`. It adds to the instructions of a request: how to answer well, up to three skills that fit it, what is remembered, and passages from the person's documents. What was added is told as `used: [{kind: "skill"|"memory"|"knowledge", id, title}]`.

| cmd | args | value |
|---|---|---|
| `boost.compose` | `{text, boost?}` | `{text, system, used, tokens}`; `text` is one message to paste |
| `boost.rewrite` **async** | `{text, model?}` | `{text, model}`; a model makes the request clearer |
| `answer.check` | `{text}` | `{findings: [{id, title, fix}], follow_up?}`; rules only |
| `answer.critique` **async** | `{request?, text, model?}` | the same with `{model, model_name, score, problems: [{what, fix}]}` |
| `skill.list` / `skill.save` / `skill.delete` | / `{id?, title, about, body}` / `{id}` | `[Skill]` / `Skill` / `{}`; `body` may be a whole SKILL.md |
| `memory.list` / `memory.save` / `memory.delete` | / `{id?, text, always?}` / `{id}` | `[Memory]` / `Memory` / `{}` |
| `shelf.list` / `shelf.save` / `shelf.delete` | / `{id?, title, files: {path: text}}` / `{id}` | `[Shelf]` / `Shelf` / `{}` |
| `shelf.remove_file` | `{id, path}` | `Shelf` |
| `shelf.search` | `{query, shelves?}` | the closest passages |

`Skill`: `{id, title, about, body, builtin}`. `Memory`: `{id, text, always, source}`. `Shelf`: `{id, title, files: [{path, bytes}]}`.

### Chats
| cmd | args | value |
|---|---|---|
| `chat.create` | `{title?, model?, system?, options?}` | `Chat` |
| `chat.list` | `{query?}` | `[ChatSummary]` newest first |
| `chat.get` | `{id}` | `Chat` |
| `chat.update` | `{id, title?, model?, system?, options?, pinned?}` | `Chat` |
| `chat.delete` | `{id}` | `{}` |
| `chat.send` | `{id, text, attachments?}` | `{user: Message, assistant: Message}` and then events |
| `chat.stop` | `{id}` | `{}` |
| `chat.retry` | `{id}` | as `chat.send`; replaces the last assistant message |
| `chat.branch` | `{id, message}` | `Chat` holding everything up to and including that message |
| `chat.export` | `{id}` | `{markdown}` |

`ChatOptions`: `{temperature?, max_output_tokens?, reasoning_effort?, web_search: "off"|"auto"|"on", character_slug?, boost?: Boost, tools?: [ToolName], folder?}`. With tools, an agent answers: its run is named in the message, and `run.approve` answers its questions.
`Message`: `{id, role: "user"|"assistant", text, reasoning, status: "streaming"|"done"|"stopped"|"failed", error?, model?, usage?, cost_usd?, citations: [{title,url}], attachments: [Attachment], artifacts: [artifact_id], used?, run?, created_at}`
`Attachment`: `{name, mime, data_base64}` on the way in, `{name, mime, bytes}` on the way out. Images go as `image_url` data URLs, text files inline, other files as `file` parts. 20 MB in total.
`Chat`: `{id, title, model, system, options, pinned, created_at, updated_at, messages: [Message]}`; `ChatSummary` has no messages but has `preview`.

Events: `chat.delta {chat, message, text?, reasoning?}` (coalesced to at most 30 a second), `chat.message {chat, message: Message}` on any status change.

When an assistant message finishes, its runnable code blocks become artifacts (see below) with source `{type:"chat", chat, message}`.

### Runs
`run.start {spec}` returns `Run`. Other commands: `run.list` gives `[RunSummary]`, `run.get {id}` gives `Run`, `run.cancel {id}`, `run.delete {id}` and `run.approve {run, approval, decision: "once"|"always_this_run"|"deny"}` each give `{}`.

`Spec` is one of
- `{type:"arena", prompt, system?, models:[2..6], judge_model?, boost?}`: same prompt to every model at once. With a judge, answers are shown to it unlabelled and in shuffled order.
- `{type:"agent", goal, model, tools:[ToolName], boost?, folder?, limits?}`: one agent with tools.
- `{type:"crew", goal, members:[{name, role, model, tools:[ToolName]}], mode:"relay"|"panel", folder?, limits?}`: `relay` hands each member the work so far; `panel` runs all but the last at once and the last merges.
- `{type:"build", goal, model, reviewer_model?, artifact?, max_rounds?:4, limits?}`: write an artifact, test it in the Lab, repair it with the real failure report, stop when it passes or rounds run out.
- `{type:"fuse", prompt, system?, models:[2..6], lead_model, boost?, limits?}`: each model answers from its own angle, and the lead writes one answer from the best of them.
- `{type:"refine", prompt, system?, answer?, model, critic_model?, rounds?, boost?, limits?}`: write, check by rule, criticise, rewrite. The version with the best score is the result.
- `{type:"proof", prompts:[1..8], model, judge_model, boost?, limits?}`: the same prompts with and without the boost, judged without names and in both orders.
- `{type:"code", goal, folder, model:"cli:...", check?, reviewer_model?, max_rounds?, limits?}`: a command-line tool works in a folder, `check` is run, and a failure goes back to the tool.

`ToolName`: `web_search`, `read_page`, `write_file`, `read_file`, `list_files`, `test_artifact`, `make_image`, `calculate`, `recall`, `remember`, `look_up`, `ask_model`, and with the helper `list_disk`, `read_disk`, `find_disk`, `write_disk`, `edit_disk`, `run_command` (all six need a `folder`) and `mcp_tools`.
A model that can't call tools is told in words how to ask for one, and its text is read for the call.
`Limits`: `{max_steps: 24, max_output_tokens: 60000, max_usd: <settings.run_limit_usd>}`

`Run`: `{id, spec, title, status: "running"|"waiting"|"done"|"stopped"|"failed", reason?, lanes:[Lane], result?, artifact?, usage:{input_tokens, output_tokens, cost_usd, unpriced_calls}, approvals:[Approval], origin:"person"|"chat"|"relay", created_at, updated_at}`. `run.list` leaves out those of a chat or a relay.
`Lane`: `{id, name, model, status, steps:[Step]}`; `Step`: `{id, kind:"think"|"say"|"tool"|"test"|"note", title, text, detail?, status:"running"|"done"|"failed"|"waiting", started_at, ended_at?}`
`Approval`: `{id, lane, tool, summary, cost_usd?, host?, detail?, once_only, state:"open"|"approved"|"denied"}`. `detail` holds the whole command, change or arguments. With `once_only`, `always_this_run` counts for this one time.

Events: `run.updated {run: Run}` on structural change (at most 10 a second, last one always sent), `run.delta {run, lane, step, text}`.

`web_search` asks before each search, `read_page` before a page on a host that has no answer yet, and `make_image` before each image unless its price is $0. "Allow for this run" (`always_this_run`) stops the questions for the rest of the run: for that tool, or for `read_page` only for that host. Refusing a host also holds for the rest of the run. `remember`, `write_disk`, `edit_disk`, `run_command` and `mcp_tools` ask too. While a run may read a folder, whatever could carry its contents away (`web_search`, `read_page`, `make_image`, `mcp_tools`, and `ask_model` for a model that isn't on this Mac) asks every time. Everything else in the list is free of side effects outside the app.
Searching and reading are not in Venice's model catalogue, so each counts as $0.01 (`cost_usd` in the `Approval`) and also in `unpriced_calls`.

**Money.** The limits of a run and of the day include the calls that are running now. An image, a lookup or another media call reserves its price before it is sent. A call stopped midway is still counted: a chat with its input and what arrived, any other call with its full price. A text model without a listed price is held to the limits, and recorded in `cost_usd`, at the dearest text price in the catalogue, or at $15 per million input and $75 per million output tokens if the catalogue has none; the call is also counted in `unpriced_calls`.

### Artifacts and the Lab
`Artifact`: `{id, title, kind:"html"|"react"|"svg"|"markdown"|"js"|"css"|"json"|"text", entry, source:{type:"chat"|"run"|"site"|"file"|"manual", ...}, versions:[{number, note, created_at, report?:Verdict}], current, created_at, updated_at}`
| cmd | args | value |
|---|---|---|
| `artifact.create` | `{title?, kind?, files:{path:text}, entry?, source}` | `Artifact` |
| `artifact.from_text` | `{text, source}` | `[Artifact]`: fenced blocks, or the whole text when it is itself code; empty if nothing can run |
| `artifact.sniff` | `{text}` | `{kind?, title?, lines}` without saving |
| `artifact.list` | `{query?}` | `[Artifact]` |
| `artifact.get` | `{id}` | `Artifact` |
| `artifact.files` | `{id, version?}` | `{path: text}` |
| `artifact.save` | `{id, files, note?}` | `Artifact` with a new version |
| `artifact.rename` / `artifact.delete` | `{id, title}` / `{id}` | `Artifact` / `{}` |
| `artifact.restore` | `{id, version}` | `Artifact` |
| `artifact.diff` | `{id, a, b}` | `[{path, unified}]` |
| `artifact.export_html` | `{id, version?}` | `{html, filename}` self-contained; `invalid` above 64 MiB |
| `lab.scripts` | | `{collector, tester}`: the texts of `lab/collector.js` and `lab/tester.js` |
| `lab.open` | `{artifact, version?, network?}` | `{session, url, network, cdn_hosts: [string]}`: the hosts the page may load from when `network` is `"cdn"`, else empty |
| `lab.close` | `{session}` | `{}` |
| `lab.report` | `{session, raw: RawReport}` | `Verdict`, stored on the version |
| `lab.repair_prompt` | `{artifact, version?}` | `{text}` |

`url` is `vincennes-lab://<session>/`. The shell serves that scheme only through `vc_lab_fetch`.

`Verdict`: `{passed, score, checks:[{id, title, status:"pass"|"fail"|"warn"|"skip", detail, items:[string]}], tested_at}`
`RawReport` is defined in `lab/README.md`.

An agent or build run that needs a test emits `lab.request {request, artifact, version}`. The shell opens a hidden Lab view, tests it and answers with `lab.answer {request, raw}` or `lab.answer {request, error}`. No answer in 60 seconds counts as "could not test".

### Guided relay (the person's own Venice session)
The core prepares prompts. The person pastes, presses Send on Venice's page and copies the answer. Nothing is sent for them.
| cmd | args | value |
|---|---|---|
| `relay.start` | `{kind:"build"|"steps"|"agent", goal, steps?:[{title, prompt}], boost?, tools?, folder?}` | `Relay` |
| `relay.get` / `relay.list` / `relay.delete` | | |
| `relay.sent` | `{id}` | `Relay`: the person pasted it |
| `relay.capture` | `{id, text}` | `Relay`: takes the copied answer; for `build`, makes or updates the artifact |
| `relay.again` | `{id, prompt}` | `Relay`: one more message, after an `agent` relay has ended |
| `relay.tested` | `{id, verdict}` | `Relay`: finishes or prepares the repair prompt |

`Relay`: `{id, kind, goal, state:"ready"|"waiting_copy"|"testing"|"working"|"done", step, steps:[{title, prompt, answer?}], artifact?, round, tools?, folder?, run?, check?, created_at}`

An `agent` relay is one question with a boost and tools. The first message says how to ask for a tool. When the copied answer asks for one, the state is `working` while `run` uses it, and `relay.updated {relay}` tells that the next message is ready to paste. An answer without a request ends the relay, with `check` as in `answer.check`.

### Media
All async. Video and music start only after the shell has shown the price and the person confirmed it: `confirmed_usd` must be at least a fresh quote, else `limit`, and without a quote nothing starts. The other calls are paid too, except `media.quote` and `media.styles`, and start at once, within the daily limit.
| cmd | args | value |
|---|---|---|
| `media.image` | `{prompt, model, negative_prompt?, aspect_ratio?, width?, height?, variants?, seed?, style?, safe_mode?: true}` | `[Asset]` |
| `media.edit` | `{asset, prompt, model?}` | `Asset` |
| `media.upscale` / `media.cutout` | `{asset, scale?}` / `{asset}` | `Asset` |
| `media.quote` | `{kind:"video"|"music", model, duration?, ...}` | `{usd?}` |
| `media.video` / `media.music` | `{prompt, model, duration, ..., confirmed_usd?}` | `Job` |
| `media.speech` | `{text, model, voice?, speed?}` | `Asset` |
| `media.transcribe` | `{name, mime, data_base64, model}` | `{text}` |
| `media.styles` | | `[string]` |

Not async: `media.list {kind?}` gives `[Asset]`, `media.delete {id}`, `job.list` gives `[Job]`, `job.forget {id}`.
`Asset`: `{id, kind:"image"|"video"|"audio", path, mime, prompt, model, created_at}`, `path` is an absolute file path inside `data_dir`.
`Job`: `{id, kind, model, prompt, status:"queued"|"working"|"done"|"failed", eta_s?, error?, asset?, created_at}`; event `job.updated {job}`. The core polls, saves the file, then asks Venice to delete its copy. Jobs survive a restart.

### Characters, prompts, search
`characters.search {query?, limit?}` **async** gives `[{slug, name, description, tags}]`.
`prompt.list`, `prompt.save {id?, title, body, tags?}`, `prompt.delete {id}`; `Prompt`: `{id, title, body, tags, variables, builtin, created_at}`; `created_at` is empty for a built-in prompt. Variables look like `{{name}}`. `prompt.fill {body, values}` gives `{text, missing}`.
`search {query}` gives `[{type:"chat"|"artifact"|"run"|"prompt", id, title, snippet}]`.

### Navigation policy
`nav.decide {url, kind:"main"|"popup"|"frame"|"download", from?}` gives `{action:"allow"|"external"|"block", trust:"venice"|"signin"|"other"|"none", host}`.

## The helper

`Contents/Helpers/vincennes`, started by the person as `vincennes helper`, listens on `127.0.0.1:47615` and wants `Authorization: Bearer <token>` on every request. The pairing code holds the port and the token. Its answers are JSON, and errors are `{"error": "..."}`.

| Path | What it does |
|---|---|
| `/status` | Version, tools found, whether commands can be contained |
| `/app` | The app tells it the gateway's address, for the person's other programs |
| `/cli/chat` | Asks a command-line tool one question, in an empty folder |
| `/cli/work` | Lets a tool work in a folder |
| `/run` | Runs one command, without a shell, in the sandbox |
| `/fs/list`, `/fs/read`, `/fs/find`, `/fs/write` | Files in the folder of the run |
| `/git/diff` | What changed in the folder |
| `/mcp/list`, `/mcp/call` | The person's own MCP servers |

## The gateway

Off until the person turns it on. It listens on `127.0.0.1:18364` and wants the token from `gateway.status`.

- `GET /v1/models` and `POST /v1/chat/completions` speak OpenAI's shape, streamed or not. `+boost` after a model's name boosts it.
- `POST /mcp` is an MCP server, for clients of the 2026-07-28 revision and of those before it. Its tools are `list_models`, `ask_model`, `fuse_answers`, `refine_answer`, `check_answer`, `boost_prompt`, `recall` and `search_documents`.
