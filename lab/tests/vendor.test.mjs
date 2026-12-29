// The bundled modules, resolved through the core's own import map and rendered in Node.
import test from "node:test";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { JSDOM, VirtualConsole } from "jsdom";
import { IMPORT_MAP } from "./server.mjs";

const map = JSON.parse(IMPORT_MAP.replace(/<[^>]*>/g, "")).imports;
const vendor = (path) => new URL(path.replace("/__vincennes/", "../vendor/"), import.meta.url).href;
registerHooks({
  resolve: (id, context, next) => (map[id] ? { url: vendor(map[id]), format: "module", shortCircuit: true } : next(id, context)),
});

const { window } = new JSDOM('<!doctype html><div id="root"></div>', { pretendToBeVisual: true, url: "http://lab.test/" });
for (const key of ["document", "HTMLElement", "Element", "Node", "SVGElement", "Event", "MutationObserver", "getComputedStyle", "requestAnimationFrame", "cancelAnimationFrame"]) globalThis[key] = window[key];
globalThis.window = window;
globalThis.ResizeObserver = window.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };

test("React, icons and charts share one React", async () => {
  const React = await import("react");
  const { useState, useEffect } = React;
  const { createRoot } = await import("react-dom/client");
  const { flushSync, createPortal } = await import("react-dom");
  const { jsx, jsxs, Fragment } = await import("react/jsx-runtime");
  const { jsxDEV } = await import("react/jsx-dev-runtime");
  const { Camera, Github, Loader2 } = await import("lucide-react");
  const { LineChart, Line, XAxis, Tooltip } = await import("recharts");
  assert.equal(React.default.useState, useState);
  assert.equal(typeof createPortal, "function");
  let effects = 0;
  const App = () => {
    const [n, set] = useState(1);
    useEffect(() => { effects++; }, [n]);
    return jsxs(Fragment, { children: [
      jsxDEV("button", { onClick: () => set(n + 1), children: `Count ${n}` }, undefined, false),
      jsx(Camera, { size: 20 }), jsx(Github, {}), jsx(Loader2, {}),
      jsxs(LineChart, { width: 300, height: 100, data: [{ a: "x", b: 1 }, { a: "y", b: 3 }], children: [jsx(XAxis, { dataKey: "a" }), jsx(Tooltip, {}), jsx(Line, { dataKey: "b", isAnimationActive: false })] }),
    ] });
  };
  const root = createRoot(document.getElementById("root"));
  flushSync(() => root.render(jsx(App, {})));
  flushSync(() => document.querySelector("button").click());
  await new Promise((done) => setTimeout(done, 100));
  assert.equal(document.querySelector("button").textContent, "Count 2");
  assert.equal(effects, 2);
  assert.equal(document.querySelectorAll("svg.lucide").length, 3);
  assert.match(document.querySelector("path.recharts-line-curve")?.getAttribute("d") ?? "", /^M/);
  flushSync(() => root.unmount());
});

test("the modules import nothing but each other", () => {
  for (const path of new Set(Object.values(map))) {
    const source = readFileSync(new URL(vendor(path)), "utf8");
    assert.ok(!source.includes("Dynamic require"), path);
    assert.ok(!source.includes("process.env.NODE_ENV"), path);
  }
});

const tailwind = async (script) => {
  const { window: w } = new JSDOM('<!doctype html><html><head></head><body><p class="bg-brand text-brand-dark font-fancy dark:p-4 flex bg-red-500">x</p></body></html>', { runScripts: "outside-only", pretendToBeVisual: true, virtualConsole: new VirtualConsole() });
  w.performance.mark ??= () => {};
  w.performance.measure ??= () => {};
  w.eval(readFileSync(new URL("../vendor/tailwind.js", import.meta.url), "utf8"));
  if (script) w.eval(script);
  await new Promise((done) => setTimeout(done, 800));
  const css = [...w.document.querySelectorAll("style:not([type])")].map((s) => s.textContent).join("\n");
  w.close();
  return css;
};

test("Tailwind builds utilities without a configuration", async () => {
  const css = await tailwind();
  assert.match(css, /\.bg-red-500\s*{/);
  assert.ok(!css.includes(".bg-brand"));
  assert.match(css, /prefers-color-scheme: dark/);
});

test("Tailwind accepts a version 3 configuration", async () => {
  const css = await tailwind(`tailwind.config = { darkMode: "class", plugins: [], theme: { extend: { colors: { brand: { DEFAULT: "#123456", dark: "hsl(var(--d))" } }, fontFamily: { fancy: ["Papyrus", "serif"] } } } }`);
  assert.match(css, /\.bg-brand\s*{\s*background-color: #123456/);
  assert.match(css, /\.text-brand-dark\s*{\s*color: hsl\(var\(--d\)\)/);
  assert.match(css, /\.font-fancy\s*{\s*font-family: Papyrus/);
  assert.match(css, /\.dark/);
});
