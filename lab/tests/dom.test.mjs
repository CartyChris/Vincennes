// Runs both scripts without a browser. The page's world is the jsdom window; the tester gets a
// second vm context with its own Object, Array, JSON and so on, sharing only the DOM objects.
// Layout is simulated from data-box. No content policy is enforced here: see browser.spec.mjs.
import test, { after, before } from "node:test";
import assert from "node:assert/strict";
import vm from "node:vm";
import { JSDOM, VirtualConsole } from "jsdom";
import { fixtures } from "./fixtures.mjs";
import { collector, serve, tester, CSP, IMPORT_MAP, VENDORED, rust } from "./server.mjs";

let site;
before(async () => { site = await serve(Object.fromEntries(Object.entries(fixtures).map(([k, f]) => [k, f.html]))); });
after(() => site.stop());

const layout = (window) => {
  const box = (el) => {
    const [x, y, w, h] = (el.getAttribute("data-box") ?? "0 0 100 20").replace("WIDTH", window.innerWidth).split(" ").map(Number);
    return { x, y, left: x, top: y, width: w, height: h, right: x + w, bottom: y + h };
  };
  const define = (proto, key, get) => Object.defineProperty(proto, key, { get, configurable: true });
  const { Element, HTMLElement, Document } = window;
  Element.prototype.getBoundingClientRect = function () { return box(this); };
  const root = (el) => el.localName === "html" || el.localName === "body";
  const clips = (el) => { for (let e = el.parentElement; e && !root(e); e = e.parentElement) if (/auto|hidden/.test(e.style.overflowX)) return true; return false; };
  define(Element.prototype, "clientWidth", function () { return root(this) ? window.innerWidth : box(this).width; });
  define(Element.prototype, "scrollWidth", function () {
    if (!root(this)) return box(this).width;
    let max = window.innerWidth;
    for (const el of this.ownerDocument.body?.querySelectorAll("*") ?? []) if (!clips(el)) max = Math.max(max, box(el).right);
    return max;
  });
  define(HTMLElement.prototype, "innerText", function () {
    const copy = this.cloneNode(true);
    for (const el of copy.querySelectorAll("script,style")) el.remove();
    return copy.textContent;
  });
  Document.prototype.execCommand = () => false;
};

const isolated = (window) => {
  const world = vm.createContext({});
  const shared = ["document", "Node", "ShadowRoot", "Event", "CustomEvent", "MouseEvent", "PointerEvent", "performance", "location", "window", "setTimeout", "crypto"];
  for (const key of shared) world[key] = window[key];
  // Bound now, before the page runs, since a page may replace them on its own window.
  for (const key of ["getComputedStyle", "addEventListener", "removeEventListener"]) world[key] = window[key].bind(window);
  world.scrollTo = () => {};
  world.CSS = { escape: (s) => s.replace(/[^\w-]/g, "\\$&") };
  for (const key of ["innerWidth", "innerHeight", "scrollX", "scrollY"]) Object.defineProperty(world, key, { get: () => window[key] });
  vm.runInContext(tester, world);
  return world;
};

const run = async (name, { collector: injected = true, options = {} }) => {
  const posted = [];
  let world;
  const dom = await JSDOM.fromURL(`${site.origin}/${name}/`, {
    runScripts: "dangerously", resources: "usable", pretendToBeVisual: true, virtualConsole: new VirtualConsole(),
    beforeParse(window) {
      layout(window);
      window.webkit = { messageHandlers: { lab: { postMessage: (m) => { posted[posted.length] = m; } } } };
      world = isolated(window);
      if (injected) window.eval(collector);
    },
  });
  const { window } = dom;
  while (window.document.readyState !== "complete") await new Promise((done) => setTimeout(done, 10));
  const call = async (o) => JSON.parse(await vm.runInContext(`(o) => __vincennesTest(JSON.parse(o)).then(JSON.stringify)`, world)(JSON.stringify({ settleMs: 20, ...o })));
  const parts = [];
  for (const width of [375, 768, 1280]) { window.innerWidth = width; parts.push(await call({ phase: "width" })); }
  parts.push(await call({ ...options, phase: "static" }), await call({ ...options, phase: "interact" }));
  const report = JSON.parse(vm.runInContext(`(p) => JSON.stringify(__vincennesMerge(JSON.parse(p)))`, world)(JSON.stringify(parts)));
  return { report, posted, parts, call, window, close: () => window.close() };
};

const TYPES = { loaded: "boolean", text_length: "number", visible_elements: "number", errors: "object", warnings: "object", blocked: "object", widths: "object", a11y: "object", interactions: "object", timing: "object", custom: "object", truncated: "boolean" };
const shape = (r) => {
  const { load_error, ...rest } = r;
  assert.ok(load_error === undefined || typeof load_error === "string");
  assert.deepEqual(Object.fromEntries(Object.entries(rest).map(([k, v]) => [k, typeof v])), TYPES);
  for (const n of [r.text_length, r.visible_elements, r.timing.load_ms, r.interactions.found, r.interactions.pressed]) assert.ok(Number.isInteger(n) && n >= 0);
};

for (const [name, fixture] of Object.entries(fixtures)) {
  if (fixture.only === "browser") continue;
  test(`fixture ${name}`, async () => {
    const started = performance.now();
    const { report, posted, parts, window, close } = await run(name, fixture);
    try {
      assert.ok(performance.now() - started < 13000);
      parts.concat(report).forEach(shape);
      const q = (s) => window.document.querySelector(s);
      const state = name === "good" && { items: q("#list").textContent, only: window.document.body.dataset.only, sort: window.document.body.dataset.sort, open: q("details").open, path: window.location.pathname };
      fixture.check(report, { posted, state, path: window.location.pathname, title: window.document.title });
    } finally { close(); }
  });
}

test("one call measures everything", async () => {
  const { call, close } = await run("clickError", {});
  const r = await call({ phase: "all" });
  shape(r);
  assert.equal(r.widths.length, 1);
  assert.equal(r.interactions.pressed, 2);
  await assert.rejects(call({ phase: "nonsense" }), /Unknown phase/);
  close();
});

test("merge ignores missing parts and removes repeats", () => {
  const world = vm.createContext({});
  vm.runInContext(tester, world);
  const merge = (parts) => JSON.parse(vm.runInContext(`(p) => JSON.stringify(__vincennesMerge(JSON.parse(p)))`, world)(JSON.stringify(parts)));
  const none = merge([]);
  shape(none);
  assert.deepEqual([none.loaded, none.load_error], [false, "The page gave no answer."]);
  const img = "http://evil.test/a.png";
  const part = { ...none, loaded: true, load_error: undefined, blocked: [`img-src ${img}`, `img-src ${img}`], errors: [{ message: "x", kind: "error", phase: "load" }, { message: "img", kind: "resource", phase: "load", source: img }] };
  const both = merge([part, null, "junk", part]);
  assert.deepEqual([both.loaded, both.load_error, both.blocked.length, both.errors.length], [true, undefined, 1, 1]);
  assert.equal(merge([part, { ...none, load_error: "crashed" }]).load_error, "crashed");
});

test("collector works alone, and records rejections and blocked requests", async () => {
  const dom = new JSDOM("<!doctype html><p>x", { runScripts: "outside-only", virtualConsole: new VirtualConsole(), url: "http://lab.test/" });
  const { window } = dom;
  window.RTCPeerConnection = function () {};
  window.eval(collector); // no webkit object
  const fire = (type, values) => window.dispatchEvent(Object.assign(new window.Event(type), values));
  fire("unhandledrejection", { reason: new window.Error("late") });
  fire("unhandledrejection", { reason: undefined });
  fire("securitypolicyviolation", { effectiveDirective: "connect-src", blockedURI: "http://evil.test/", sourceFile: "http://lab.test/a.js", lineNumber: 3 });
  assert.equal(window.RTCPeerConnection, undefined);
  assert.equal(window.open("http://evil.test/"), null);
  window.eval("function open() { return 5; }"); // a page may still use the name
  assert.equal(window.open(), 5);
  let answer;
  const nonce = "0".repeat(32);
  window.document.addEventListener(`vincennes-lab-answer-${nonce}`, (e) => { answer = JSON.parse(e.detail); });
  window.document.dispatchEvent(new window.CustomEvent("vincennes-lab-ask", { detail: `${nonce} 0` }));
  assert.deepEqual(answer.entries, [
    { level: "rejection", text: "Error: late" }, { level: "rejection", text: "undefined" },
    { level: "blocked", text: "connect-src http://evil.test/", source: "/a.js", line: 3 }, { level: "blocked", text: "window.open http://evil.test/" },
  ]);
  window.close();
});

test("the test server matches the core", () => {
  assert.equal(VENDORED.length, 7);
  assert.deepEqual(Object.keys(JSON.parse(IMPORT_MAP.replace(/<[^>]*>/g, "")).imports).length, 7);
  const built = [...rust.slice(rust.indexOf("pub fn csp"), rust.indexOf('.join("; ")')).matchAll(/"((?:default|script|style|font|img|media|connect|worker|frame|object|base|form)-[^"]+)"/g)]
    .map((m) => m[1].replace("{own}", "'self' vincennes-lab: data: blob:").replace("{SCHEME}", "vincennes-lab").replace("{cdn}", ""));
  assert.equal(built.join("; "), CSP);
});
