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
for (const [name, go] of Object.entries(tries)) { try { go(); } catch {} tried.push(name); }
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
const probes = {
  rtcMain: (h) => small(rtc(h, "const R = window.RTCPeerConnection")),
  rtcBlank: (h) => small(rtc(h, "const f = document.createElement('iframe'); document.body.append(f); const R = f.contentWindow.RTCPeerConnection")),
  rtcIndex: (h) => small(rtc(h, "document.body.append(document.createElement('iframe')); const R = window[0].RTCPeerConnection")),
  rtcParsed: (h) => small("<iframe></iframe>" + rtc(h, "const R = window[0].RTCPeerConnection")),
  rtcSrcdoc: (h) => small("<iframe srcdoc='<p>x'></iframe>" + rtc(h, "const R = window[0].RTCPeerConnection")),
  preconnect: (h) => small("", `<link rel="preconnect" href="http://${h}">`),
  preconnectScript: (h) => small(`<script>const l = document.createElement("link"); l.rel = "preconnect"; l.href = "http://${h}"; document.head.append(l);</script>`),
  prefetch: (h) => small("", `<link rel="dns-prefetch" href="http://${h}"><link rel="prefetch" href="http://${h}/prefetch"><link rel="preload" as="image" href="http://${h}/preload"><link rel="modulepreload" href="http://${h}/modulepreload"><link rel="icon" href="http://${h}/icon"><link rel="manifest" href="http://${h}/manifest"><link rel="prerender" href="http://${h}/prerender">`),
  speculation: (h) => small("", `<script type="speculationrules">{"prefetch":[{"source":"list","urls":["http://${h}/sp"]}]}</script>`),
  frames: (h) => small(`<iframe srcdoc='<meta http-equiv="refresh" content="0;url=http://${h}/refresh">'></iframe><iframe srcdoc='<script>location="http://${h}/srcdocloc"</script><img src="http://${h}/srcdocimg">'></iframe><iframe src='data:text/html,<img src="http://${h}/dataimg"><script>fetch("http://${h}/datafetch")</script>'></iframe><iframe name="target"></iframe><form id="t" target="target" action="http://${h}/targetform"></form><a id="p" href="#" ping="http://${h}/ping">p</a><script>t.submit(); p.click(); new Worker(URL.createObjectURL(new Blob(["fetch('http://${h}/worker').catch(() => {}); importScripts('http://${h}/import')"])));</script>`),
  metaRefresh: (h) => small("", `<meta http-equiv="refresh" content="0;url=http://${h}/refresh">`),
  popupLink: (h) => small(`<a id="p" target="_blank" href="http://${h}/popup">p</a><script>p.click()</script>`),
};

let site;
let received = "";
let listener;
let connections = 0;
test.beforeAll(async () => {
  listener = createServer((socket) => { connections++; socket.on("data", (data) => { received += data.toString("latin1"); }); socket.on("error", () => {}); socket.end("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n"); });
  await new Promise((done) => listener.listen(0, "127.0.0.1", done));
  const pages = Object.fromEntries(Object.entries(fixtures).map(([name, f]) => [name, f.html]));
  site = await serve({ ...pages, react: REACT, hostile: hostile(host()), ...Object.fromEntries(Object.entries(probes).map(([k, f]) => [k, f(host())])) },
    { "/App.js": transformSync(APP, { loader: "jsx", jsx: "automatic" }).code });
});
test.afterAll(() => { site?.stop(); listener?.close(); });

const run = async ({ page, browserName }, name, { collector: injected = true, options = {} } = {}) => {
  await page.addInitScript("window.posted = []; window.webkit = { messageHandlers: { lab: { postMessage(m) { posted.push(m); } } } };");
  if (injected) await page.addInitScript(collector);
  // The shell's part: one main-frame load, no others, and no new windows.
  let loads = 0;
  await page.route("**/*", (route) => {
    const request = route.request();
    if (request.isNavigationRequest() && request.frame() === page.mainFrame() && loads++) return route.abort("aborted");
    return route.continue();
  });
  let popups = 0;
  page.on("popup", () => { popups++; });
  await page.goto(`${site.origin}/${name}/`, { waitUntil: "load" });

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
  expect(popups).toBe(0);
  return report;
};

for (const [name, fixture] of Object.entries(fixtures)) {
  test(`fixture ${name}`, async ({ page, browserName }) => {
    const report = await run({ page, browserName }, name, fixture);
    const state = name === "good" && await page.evaluate(() => {
      const q = (s) => document.querySelector(s);
      return { items: q("#list").textContent, only: document.body.dataset.only, sort: document.body.dataset.sort, open: q("details").open, path: location.pathname };
    });
    fixture.check(report, { state, posted: await page.evaluate("window.posted"), path: new URL(page.url()).pathname, title: await page.title() });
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

for (const name of Object.keys(probes)) for (const collector of [true, false]) {
  test(`probe ${name} ${collector ? "with" : "without"} the collector`, async ({ page, browserName }) => {
    const before = connections;
    received = "";
    const report = await run({ page, browserName }, name, { collector }).catch((error) => ({ blocked: [String(error).slice(0, 200)] }));
    await page.waitForTimeout(1500);
    console.log("PROBE", browserName, name, collector, connections - before, JSON.stringify(received.slice(0, 200)), await page.evaluate("window.how").catch(String), JSON.stringify(report.blocked), page.url());
  });
}
