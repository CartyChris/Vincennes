# Artifact Lab, the in-page half

An artifact is an untrusted generated page in its own `WKWebView`. Two scripts meet it there.

| File | World | When | Job |
|---|---|---|---|
| `collector.js` | page | document start, all frames | records errors, console output, failed files, blocked requests and dialogs; closes ways out that the policy does not cover |
| `tester.js` | isolated (`WKContentWorld.world(name:)`) | document end, main frame only | measures the page and presses its controls |
| `vendor/*.js` | served by the core under `/__vincennes/` | on import | React 19, lucide-react, recharts, Tailwind 4 |

## RawReport

What `tester.js` returns and `lab.report` takes. Plain JSON. Every key without `?` is always present, in every part and in the merged report.

```ts
type RawReport = {
  loaded: boolean,
  load_error?: string,
  text_length: number,            // characters of visible text, whitespace collapsed
  visible_elements: number,       // visible elements that show something: text, a control, media, a background or a border
  errors: {                       // at most 50, repeats removed
    message: string,
    source?: string,              // path inside the artifact, or a full URL
    line?: number,
    kind: "error" | "rejection" | "console" | "resource",   // "console" is console.error
    phase: "load" | "interact"
  }[],
  warnings: string[],             // console.warn, dialogs, and notes about the test itself; at most 50
  blocked: string[],              // "<directive> <address>", for example "img-src https://example.com/a.png"; at most 50
  widths: {                       // one per measured width
    width: number,                // the width the page really had
    scroll_width: number,         // greater than width means it scrolls sideways or loses content
    offenders: string[]           // at most 5 CSS selectors
  }[],
  a11y: {                         // at most 20 per rule
    rule: "img-alt" | "control-name" | "input-label" | "document-title" | "document-lang"
        | "duplicate-id" | "heading-order" | "contrast" | "keyboard",
    selector: string,
    detail: string,
    severity: "fail" | "warn"
  }[],
  interactions: {
    found: number,                // controls seen
    pressed: number,              // controls used; the rest were covered, gone, or over a limit
    errors: { control: string, message: string }[]          // control reads like: button "Save"
  },
  timing: { load_ms: number },    // 0 when unknown
  custom: { name: string, ok: boolean, detail: string }[],
  truncated: boolean              // a limit was hit, so something may be missing
}
```

All numbers are whole and not negative. Strings are at most 2000 characters.

`loaded` is false with a `load_error` when the page never got going. When the web view itself fails (load error, crash, no answer), the shell writes the reason: `{"loaded":false,"load_error":"…"}` plus the empty values above. `__vincennesMerge` drops repeats, and keeps blocked files out of `errors`, since `blocked` already lists them.

## Call sequence for the shell

1. Make a web view with a non-persistent store and this configuration:
   - `collector.js` as a `WKUserScript`: `.atDocumentStart`, `forMainFrameOnly: false`, in `.page`;
   - `tester.js` as a `WKUserScript`: `.atDocumentEnd`, `forMainFrameOnly: true`, in `let world = WKContentWorld.world(name: "vincennes-lab")`;
   - a script message handler named `lab` in `.page`.
2. Load `vincennes-lab://<session>/` and wait for `didFinish`, or 5 seconds.
3. For each width in 375, 768, 1280: resize the web view, then call with `{phase: "width"}`.
4. Call with `{phase: "static", custom: […]}`, then with `{phase: "interact", maxControls: 40}`.
5. Merge the parts, in the order of the calls, and pass the result to `lab.report` or `lab.answer`.

```swift
// callAsyncJavaScript(_:arguments:in:contentWorld:)
"return JSON.stringify(await __vincennesTest(options))"              // arguments: ["options": [...]], answer is one part
"return JSON.stringify(__vincennesMerge(texts.map(t => JSON.parse(t))))"   // arguments: ["texts": [String]]
```

When resizing is not possible, one call with `{phase: "all"}` measures the current width and returns a finished report.

Options: `{phase, settleMs = 300 (at most 500), maxControls = 40, custom: [{name, js}]}`. A custom check is an expression or a function body, may be async, runs in the isolated world after the static checks and passes when it returns something truthy, or `{ok, detail}`. It sees the document, not the page's variables. All of them share 1.5 seconds.

What the shell has to do itself, because no script in the page can:

- **Cancel every main-frame navigation after the first load**, and return `nil` for every new window. A content policy does not limit where a page may navigate, and `location = "https://…"` cannot be intercepted by a script. The tester only holds back ordinary links and forms.
- **Stop waiting after 20 seconds** and end the web content process. A page can block its own main thread, and no script gets a turn then. Keep the parts that did arrive and merge those.
- **Keep the view in a window that counts as visible**, or set `WKPreferences.inactiveSchedulingPolicy = .none`. Timers slow down in hidden views, and the test would run out of time.
- **Refuse media capture and downloads.**
- **Give the web view no working route to the network.** `<link rel="preconnect">` opens a connection that no policy covers, see Holes. Checking `vincennes-lab:` alone is not enough.

## Telemetry

The collector posts to `webkit.messageHandlers.lab` when it exists:

`{t: "log", level, text, source?, line?, at}`, with `at` in milliseconds since 1970 and `level` one of `error` (uncaught), `rejection`, `resource`, `console.error`, `console.warn`, `console.log` (also `info` and `debug`), `blocked`, `dialog`.

Texts stop at 2000 characters. Each frame sends at most 500 messages: 200 for real problems, 150 for `console.error` and `console.warn`, 100 for `console.log`, 50 for dialogs. The rest are counted, and the report says `truncated`.

`alert`, `confirm`, `prompt` and `print` never show anything. `confirm` answers true, `prompt` answers its default text. After 1000 dialogs in a row, without the script pausing, the call throws, which is the only way to end `while (true) alert()`. The collector logs that error itself, because WebKit reports errors thrown by an injected script only as "Script error."

Only the first 1000 console lines of a frame go on to the browser's own console. 100 000 of them crashed WebKit's page process under Playwright.

## How far to trust it

The tester asks for the log with a `vincennes-lab-ask` event on `document` whose detail is a one-time name. The collector stops that event before the page can see it, and answers synchronously with one string under that name. Only a string crosses, so no object is shared between worlds.

- Layout, text, contrast, names and overflow are measured in the isolated world. A page can only change them by really changing the document.
- The error log is the page's word. The collector runs in the page's world, so a hostile page can forge entries (`dispatchEvent(new ErrorEvent("error"))` or a direct post to the `lab` handler) and might hide some. Treat log text as untrusted data everywhere, including in a repair prompt.
- Removing `RTCPeerConnection` stops ordinary use. Under Playwright the collector also reaches new blank frames in time, in both engines. Playwright injects it differently from `WKUserScript`, so that is no proof for the app: a blank frame there may hand out a fresh copy first. The shell needs its own test of `document.body.append(document.createElement("iframe")); window[0].RTCPeerConnection`.

## Holes

`tests/browser.spec.mjs` pins what gets past the policy and the scripts (tests named `hole:`), measured in real engines:

| Way out | WebKit | Chromium | Who closes it |
|---|---|---|---|
| `location`, `<meta http-equiv="refresh">` in the main frame | leaves | leaves | shell: cancel the navigation |
| `<a target="_blank">` pressed by a script | opens a window and requests the address | same | shell: return `nil` |
| `<link rel="preconnect">`, in the markup or added later | opens a TCP connection, sends nothing on it over http; https would show the host name | nothing seen | shell: no route to the network |
| `<link rel="dns-prefetch">` | not measured, a local test cannot see DNS | not measured | shell: same |
| speculation rules | not followed | fetches the address | not needed while the app uses WebKit |

Limits: only the main frame is measured, and errors inside frames reach the shell but not the report. A script cannot see event listeners, so `keyboard` goes by pointer cursors, `onclick` and roles. Contrast skips images, gradients, transparency and layered elements. Files, drag and drop, and drawing on a canvas are not tried.

## Bundled libraries

`cd vendor && npm ci --ignore-scripts && npm run build` writes the seven files and `LICENSES.md`. The modules import `react` and friends by bare name, so the page's import map gives all of them one React. `lucide-react` stays on 0.577.0 on purpose: later releases (checked: 1.96.0) no longer have the brand icons (`Github`, `Twitter`, `Linkedin`) that generated code still imports, and one missing name stops a whole module. `tailwind.js` accepts the older `tailwind.config = {…}` for colours, fonts and `darkMode: "class"`; plugins and other settings are ignored.

## Tests

`cd tests && npm ci && npm test` needs no browser. It runs both scripts in jsdom, each with its own JavaScript globals, with a simulated layout, and renders the bundled React, icons and charts in Node. jsdom has no layout engine and no content policy, so `npm run test:browser` runs the same fixtures and the network tests in real engines: `npx playwright install webkit chromium` first. The tester runs in an isolated world in both: Chromium makes one over the DevTools protocol, and in WebKit it borrows Playwright's own through a selector engine. The tests play the shell's part by refusing later navigations and new windows. Tests named `control:` load the same pages with no policy and no collector and see the requests arrive, so silence in the others means something.
