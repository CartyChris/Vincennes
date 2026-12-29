// The same fixtures in real engines, plus what only a real engine can show: the content policy,
// modules through the import map, and pages that try to reach another server.
// Chromium runs the tester in an isolated world made over the DevTools protocol. Playwright has
// no such call for WebKit, so there it runs in the page's world, set up before the page's code.
import { test, expect } from "@playwright/test";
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

let site;
let listener;
let connections = 0;
test.beforeAll(async () => {
  listener = createServer((socket) => { connections++; socket.on("error", () => {}); socket.end("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n"); });
  await new Promise((done) => listener.listen(0, "127.0.0.1", done));
  const pages = Object.fromEntries(Object.entries(fixtures).map(([name, f]) => [name, f.html]));
  site = await serve({ ...pages, react: REACT, hostile: hostile(`127.0.0.1:${listener.address().port}`) },
    { "/App.js": transformSync(APP, { loader: "jsx", jsx: "automatic" }).code });
});
test.afterAll(() => { site?.stop(); listener?.close(); });

const run = async ({ page, browserName }, name, { collector: injected = true, options = {} } = {}) => {
  const world = browserName === "chromium";
  if (!world) await page.addInitScript(tester);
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

  let evaluate = (code) => page.evaluate(code);
  if (world) {
    const cdp = await page.context().newCDPSession(page);
    const { frameTree } = await cdp.send("Page.getFrameTree");
    const { executionContextId: contextId } = await cdp.send("Page.createIsolatedWorld", { frameId: frameTree.frame.id, worldName: "vincennes-lab" });
    evaluate = async (expression) => {
      const { result, exceptionDetails } = await cdp.send("Runtime.evaluate", { expression, contextId, awaitPromise: true, returnByValue: true });
      if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
      return result.value;
    };
    await evaluate(tester);
  }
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
    test.skip(Boolean(fixture.isolated) && browserName !== "chromium", "needs an isolated world");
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
