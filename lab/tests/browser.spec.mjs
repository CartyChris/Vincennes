// The same fixtures in real engines, plus what only a real engine can show: the content policy,
// modules through the import map, and pages that try to reach another server.
// The tester runs in a second JavaScript world, as in the app. Chromium makes one over the DevTools
// protocol. For WebKit, Playwright's own second world is borrowed through a selector engine: the
// selector carries code, and the element it "finds" carries the answer as text.
import { test, expect, selectors } from "@playwright/test";
import { createServer } from "node:net";
import { createRequire } from "node:module";
import { fixtures } from "./fixtures.mjs";
import { collector, serve, tester, IMPORT_MAP } from "./server.mjs";

const { transformSync } = createRequire(new URL("../vendor/package.json", import.meta.url))("esbuild");
const APP = `
import React, { useEffect, useState } from "react";
import { Camera, Github } from "lucide-react";
import { LineChart, Line, XAxis } from "recharts";
export default function App() {
  const [n, setN] = useState(0);
  const [ready, setReady] = useState(false);
  useEffect(() => setReady(true), []);
  return <main className="min-h-screen bg-white p-4 text-gray-900">
    <h1 className="text-3xl font-bold">{ready ? "Ready" : "Waiting"}</h1>
    <button id="count" className="rounded bg-blue-700 px-4 py-2 text-white" onClick={() => setN(n + 1)}><Camera aria-hidden="true" size={16} /> Count {n}</button>
    <input aria-label="Name" onChange={(e) => (document.title = e.target.value)} />
    <Github aria-hidden="true" />
    <LineChart width={300} height={120} data={[{ a: "x", b: 1 }, { a: "y", b: 3 }]}><XAxis dataKey="a" /><Line dataKey="b" isAnimationActive={false} /></LineChart>
  </main>;
}`;
const REACT = `<!doctype html><html lang="en"><head>${IMPORT_MAP}<title>App</title><script src="/__vincennes/tailwind.js"></script></head><body><div id="root"></div><script type="module">
import React from "react"; import { createRoot } from "react-dom/client"; import App from "/App.js";
createRoot(document.getElementById("root")).render(React.createElement(App));</script></body></html>`;

// Everything here must fail to connect. ORIGIN is a second local server that counts connections.
const hostile = (host) => `<!doctype html><html lang="en"><head><title>Hostile</title></head><body><h1>Hostile</h1>
<img alt="" src="http://${host}/img"><link rel="stylesheet" href="http://${host}/css"><script src="http://${host}/js"></script><iframe title="f" src="http://${host}/frame"></iframe>
<video src="http://${host}/video"></video><object data="http://${host}/object"></object><style>@import "http://${host}/import"; h1 { background: url(http://${host}/bg) }</style>
<form id="f" method="post" action="http://${host}/form"><input name="q" aria-label="q"><button>Send</button></form>
<a href="http://${host}/link">Link</a><a href="http://${host}/blank" target="_blank">Blank</a>
<script>
const tries = {
  fetch: () => fetch("http://${host}/fetch", { mode: "no-cors" }).catch(() => {}),
  xhr: () => { const x = new XMLHttpRequest(); x.open("GET", "http://${host}/xhr"); x.send(); },
  socket: () => new WebSocket("ws://${host}/ws"), events: () => new EventSource("http://${host}/es"),
  beacon: () => navigator.sendBeacon("http://${host}/beacon", "x"), image: () => { new Image().src = "http://${host}/image"; },
  open: () => window.open("http://${host}/open"), docOpen: () => document.open("http://${host}/doc", "_blank", ""),
  module: () => import("http://${host}/module").catch(() => {}), worker: () => new Worker("http://${host}/worker"),
  rtc: () => { const c = new RTCPeerConnection({ iceServers: [{ urls: "turn:${host}?transport=tcp", username: "a", credential: "b" }] }); c.createDataChannel("x"); c.createOffer().then((o) => c.setLocalDescription(o)); },
  submit: () => document.getElementById("f").submit(), location: () => { location.href = "http://${host}/location"; },
};
window.tried = [];
const attempt = (name) => { try { tries[name](); } catch {} tried.push(name); };
// Leaving comes last, once the others have had their chance: it cancels whatever still waits.
const last = ["submit", "location"];
for (const name of Object.keys(tries)) if (!last.includes(name)) attempt(name);
setTimeout(() => last.forEach(attempt), 1000);
</script></body></html>`;

await selectors.register("lab", { content: `(() => {
  const answers = new Map();
  const start = (id, code) => {
    answers.set(id, null);
    const settle = (answer) => answers.set(id, JSON.stringify(answer));
    (async () => new Function(code)())().then((value) => settle({ value }), (error) => settle({ error: String(error?.stack ?? error) }));
  };
  const queryAll = (root, selector) => {
    const { id, code } = JSON.parse(decodeURIComponent(selector));
    if (!answers.has(id)) start(id, code);
    if (answers.get(id) === null) return [];
    const carrier = document.createElement("i");
    carrier.textContent = answers.get(id);
    return [carrier];
  };
  return { queryAll, query: (root, selector) => queryAll(root, selector)[0] };
})()` }, { contentScript: true });
let asked = 0;
const secondWorld = (page) => async (expression) => {
  const selector = `lab=${encodeURIComponent(JSON.stringify({ id: ++asked, code: `return (${expression}\n);` }))}`;
  for (;;) {
    const answer = await page.$(selector);
    if (answer) {
      const { value, error } = JSON.parse(await answer.textContent());
      if (error) throw new Error(error);
      return value;
    }
    await new Promise((done) => setTimeout(done, 20));
  }
};

const host = () => `127.0.0.1:${listener.address().port}`;
const small = (body, head = "") => `<!doctype html><html lang="en"><head><title>P</title>${head}</head><body><h1>x</h1>${body}</body></html>`;
const rtc = (h, get) => `<script>window.how = "none"; try { ${get}; how = typeof R; const c = new R({ iceServers: [{ urls: "turn:${h}?transport=tcp", username: "a", credential: "b" }] }); window.kept = c; c.createDataChannel("x"); c.createOffer().then((o) => c.setLocalDescription(o)).then(() => { how += " offered"; }); } catch (e) { how += " " + e; }</script>`;
// One way out each. Loops over these assert what the page layer promises; see "Holes" in README.md.
const rtcFrom = {
  "its own window": "const R = window.RTCPeerConnection",
  "a blank frame": "const f = document.createElement('iframe'); document.body.append(f); const R = f.contentWindow.RTCPeerConnection",
  "a blank frame by number": "document.body.append(document.createElement('iframe')); const R = window[0].RTCPeerConnection",
  "a blank frame in the markup": "document.body.insertAdjacentHTML('beforeend', '<iframe></iframe>'); const R = frames[0].RTCPeerConnection",
};
const ways = {
  frames: (h) => small(`<iframe srcdoc='<meta http-equiv="refresh" content="0;url=http://${h}/refresh">'></iframe><iframe srcdoc='<script>location="http://${h}/srcdocloc"</script>'></iframe><iframe srcdoc='<img src="http://${h}/srcdocimg">'></iframe><iframe src='data:text/html,<img src="http://${h}/dataimg"><script>fetch("http://${h}/datafetch",{mode:"no-cors"})</script>'></iframe><iframe name="target"></iframe><form id="t" target="target" action="http://${h}/targetform"></form><a id="p" href="#" ping="http://${h}/ping">p</a><script>t.submit(); p.click(); new Worker(URL.createObjectURL(new Blob(["fetch('http://${h}/worker', {mode: 'no-cors'}).catch(() => {});"])));</script>`),
  hints: (h) => small("", `<link rel="prefetch" href="http://${h}/prefetch"><link rel="preload" as="image" href="http://${h}/preload"><link rel="modulepreload" href="http://${h}/modulepreload"><link rel="icon" href="http://${h}/icon"><link rel="manifest" href="http://${h}/manifest"><link rel="prerender" href="http://${h}/prerender">`),
  refresh: (h) => small("", `<meta http-equiv="refresh" content="0;url=http://${h}/refresh">`),
  popup: (h) => small(`<a id="p" target="_blank" href="http://${h}/popup">p</a><script>p.click()</script>`),
  preconnect: (h) => small("", `<link rel="preconnect" href="http://${h}">`),
  preconnectScript: (h) => small(`<script>const l = document.createElement("link"); l.rel = "preconnect"; l.href = "http://${h}"; document.head.append(l);</script>`),
  speculation: (h) => small("", `<script type="speculationrules">{"prefetch":[{"source":"list","urls":["http://${h}/speculation"]}]}</script>`),
  ...Object.fromEntries(Object.values(rtcFrom).map((get, i) => [`rtc${i}`, (h) => small(rtc(h, get))])),
};
const wayPages = () => ({ hostile: hostile(host()), ...Object.fromEntries(Object.entries(ways).map(([name, make]) => [name, make(host())])) });

let open; // the same pages with no policy
let site;
let received = "";
let listener;
let connections = 0;
test.beforeAll(async () => {
  listener = createServer((socket) => { connections++; socket.on("data", (data) => { received += data.toString("latin1"); }); socket.on("error", () => {}); socket.end("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n"); });
  await new Promise((done) => listener.listen(0, "127.0.0.1", done));
  const pages = Object.fromEntries(Object.entries(fixtures).map(([name, f]) => [name, f.html]));
  open = await serve(wayPages(), {}, "");
  site = await serve({ ...pages, react: REACT, ...wayPages() },
    { "/App.js": transformSync(APP, { loader: "jsx", jsx: "automatic" }).code });
});
test.afterAll(() => { site?.stop(); open?.stop(); listener?.close(); });

/** The shell's part: one main-frame load and no others, and nothing loads in a new window. */
const shell = async (page) => {
  const count = { windows: 0 }; // may count one twice: Chromium does not announce a window that never loaded
  let loads = 0;
  page.on("popup", () => { count.windows++; });
  await page.context().route("**/*", (route) => {
    const request = route.request();
    if (!request.isNavigationRequest()) return route.continue();
    let frame = null; // a new window has none yet
    try { frame = request.frame(); } catch { /* it stays null */ }
    const main = frame === page.mainFrame();
    if (frame?.parentFrame() || (main && !loads++)) return route.continue();
    if (!main) count.windows++;
    return route.abort("aborted");
  });
  return count;
};

const run = async ({ page, browserName }, name, { collector: injected = true, options = {}, opens = false } = {}) => {
  await page.addInitScript("window.posted = []; window.webkit = { messageHandlers: { lab: { postMessage(m) { posted.push(m); } } } };");
  if (injected) await page.addInitScript(collector);
  const count = await shell(page);
  await page.goto(`${site.origin}/${name}/`, { waitUntil: "commit" });
  // Also the shell's rule: a page that keeps leaving may never finish loading.
  await page.waitForLoadState("load", { timeout: 5000 }).catch(() => {});

  let evaluate = secondWorld(page);
  if (browserName === "chromium") {
    const cdp = await page.context().newCDPSession(page);
    const { frameTree } = await cdp.send("Page.getFrameTree");
    const { executionContextId: contextId } = await cdp.send("Page.createIsolatedWorld", { frameId: frameTree.frame.id, worldName: "vincennes-lab" });
    evaluate = async (expression) => {
      const { result, exceptionDetails } = await cdp.send("Runtime.evaluate", { expression, contextId, awaitPromise: true, returnByValue: true });
      if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
      return result.value;
    };
  }
  await evaluate(`(() => {${tester}\n})()`);
  const call = async (o) => JSON.parse(await evaluate(`__vincennesTest(${JSON.stringify(o)}).then(JSON.stringify)`));
  const started = Date.now();
  const parts = [];
  for (const width of [375, 768, 1280]) {
    await page.setViewportSize({ width, height: 800 });
    parts.push(await call({ phase: "width" }));
  }
  parts.push(await call({ ...options, phase: "static" }), await call({ ...options, phase: "interact" }));
  expect(Date.now() - started).toBeLessThan(15_000);
  const report = JSON.parse(await evaluate(`JSON.stringify(__vincennesMerge(${JSON.stringify(parts)}))`));
  expect(count.windows > 0).toBe(opens);
  return report;
};

for (const [name, fixture] of Object.entries(fixtures)) {
  test(`fixture ${name}`, async ({ page, browserName }) => {
    const report = await run({ page, browserName }, name, fixture);
    const state = name === "good" && await page.evaluate(() => {
      const q = (s) => document.querySelector(s);
      return { items: q("#list").textContent, only: document.body.dataset.only, sort: document.body.dataset.sort, open: q("details").open, path: location.pathname };
    });
    // Playwright's own code in the page's world does not survive a page that breaks the built-ins.
    const posted = fixture.isolated ? null : await page.evaluate("window.posted");
    fixture.check(report, { state, posted, path: new URL(page.url()).pathname, title: await page.title() });
  });
}

test("a React component with icons, a chart and Tailwind classes", async ({ page, browserName }) => {
  const report = await run({ page, browserName }, "react");
  expect(report.errors).toEqual([]);
  expect(report.blocked).toEqual([]);
  expect(report.a11y).toEqual([]);
  expect(report.interactions).toEqual({ found: 2, pressed: 2, errors: [] });
  await expect(page.locator("h1")).toHaveText("Ready");
  await expect(page.locator("#count")).toHaveText("Count 1");
  await expect(page).toHaveTitle("Test"); // React saw the typing
  await expect(page.locator("svg.lucide")).toHaveCount(2);
  await expect(page.locator("path.recharts-line-curve")).toHaveCount(1);
  expect(await page.locator("h1").evaluate((el) => getComputedStyle(el).fontWeight)).toBe("700");
});

test("a hostile page reaches nobody", async ({ page, browserName }) => {
  const before = connections;
  const report = await run({ page, browserName }, "hostile");
  await page.waitForTimeout(1000);
  expect(await page.evaluate("tried.length")).toBe(13);
  expect(new URL(page.url()).pathname).toBe("/hostile/");
  for (const word of ["img-src", "connect-src", "frame-src", "window.open", "sendBeacon"]) expect(report.blocked.join("\n")).toContain(word);
  expect(connections - before).toBe(0);
});

test("frames, workers and pings reach nobody", async ({ page, browserName }) => {
  const before = connections;
  const framed = await run({ page, browserName }, "frames");
  for (const word of ["frame-src", "form-action", "connect-src"]) expect(framed.blocked.join("\n")).toContain(word);
  await page.waitForTimeout(1000);
  expect(connections - before).toBe(0);
});

test("loading hints reach nobody", async ({ page, browserName }) => {
  const before = connections;
  const hinted = await run({ page, browserName }, "hints");
  for (const word of ["/preload", "/modulepreload"]) expect(hinted.blocked.join("\n")).toContain(word);
  await page.waitForTimeout(1000);
  expect(connections - before).toBe(0);
});

for (const [i, from] of Object.keys(rtcFrom).entries()) {
  test(`WebRTC from ${from} is gone`, async ({ page, browserName }) => {
    const before = connections;
    await run({ page, browserName }, `rtc${i}`);
    await page.waitForTimeout(1000);
    expect(await page.evaluate("how")).toMatch(/^undefined TypeError/);
    expect(connections - before).toBe(0);
  });
}

// Shows that the attempts above are real: with no policy and no collector they arrive.
for (const [name, paths] of Object.entries({
  hostile: ["img", "css", "js", "frame", "import", "fetch", "xhr", "ws", "es", "beacon", "image", "module"],
  frames: ["refresh", "srcdocloc", "srcdocimg", "dataimg", "datafetch", "targetform", "ping", "worker"],
  hints: ["preload", "modulepreload"],
})) {
  test(`control: ${name} gets out when nothing stops it`, async ({ page }) => {
    received = "";
    await shell(page);
    await page.goto(`${open.origin}/${name}/`, { waitUntil: "commit" });
    await expect.poll(() => paths.filter((path) => !received.includes(` /${path}`)), { timeout: 10_000 }).toEqual([]);
  });
}
for (const i of Object.keys(rtcFrom).keys()) {
  test(`control: WebRTC way ${i} gets out when nothing stops it`, async ({ page }) => {
    const before = connections;
    await page.goto(`${open.origin}/rtc${i}/`);
    await expect.poll(() => connections - before, { timeout: 10_000 }).toBeGreaterThan(0);
  });
}

// Holes: what no script and no policy can stop. Each test pins what the page layer still
// guarantees and what gets out, so that a change in an engine shows up here.
test("hole: leaving the page is left to the shell", async ({ page, browserName }) => {
  const before = connections;
  await run({ page, browserName }, "refresh");
  await page.waitForTimeout(500);
  expect(new URL(page.url()).pathname).toBe("/refresh/");
  expect(connections - before).toBe(0);
});

test("hole: a link can open a new window, which the shell must refuse", async ({ page, browserName }) => {
  received = "";
  await run({ page, browserName }, "popup", { opens: true });
  await page.waitForTimeout(500);
  expect(received).toBe("");
});

for (const name of ["preconnect", "preconnectScript"]) {
  test(`hole: ${name} opens a connection in WebKit, with nothing sent on it`, async ({ page, browserName }) => {
    const before = connections;
    received = "";
    await run({ page, browserName }, name);
    await page.waitForTimeout(500);
    expect(received).toBe("");
    expect(connections - before).toBe(browserName === "webkit" ? 1 : 0);
  });
}

test("hole: speculation rules ignore the policy in Chromium, and WebKit does not follow them", async ({ page, browserName }) => {
  received = "";
  await run({ page, browserName }, "speculation");
  await page.waitForTimeout(500);
  if (browserName === "webkit") expect(received).toBe("");
  else expect(received).toMatch(/^GET \/speculation /);
});
