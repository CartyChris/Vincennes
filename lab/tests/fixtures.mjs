// One table for both suites. `data-box="x y width height"` gives jsdom the layout it cannot work
// out; real engines ignore it. `only: "browser"` needs a real engine, `isolated` a real second world.
import assert from "node:assert/strict";

const page = (body, { title = "Fixture", lang = "en", head = "" } = {}) =>
  `<!doctype html><html${lang ? ` lang="${lang}"` : ""}><head><meta charset="utf-8">${title ? `<title>${title}</title>` : ""}${head}</head><body>${body}</body></html>`;
const rules = (r, rule) => r.a11y.filter((a) => a.rule === rule);
const has = (list, part) => assert.ok(list.some((x) => JSON.stringify(x).includes(part)), `${part} not in ${JSON.stringify(list)}`);
const at = (r, width) => r.widths.find((w) => w.width === width);

export const GOOD = page(`<main style="color:#222;background-color:#fff">
<h1 data-box="0 0 300 40">Shopping list</h1><h2 data-box="0 40 300 30">Items</h2>
<label for="item">Item</label> <input id="item" data-box="0 80 200 24">
<button id="add" data-box="0 110 80 24">Add</button>
<label><input type="checkbox" id="only" data-box="0 140 16 16"> Only open</label>
<label>Sort <select id="sort" data-box="0 160 90 24"><option>Name</option><option>Date</option></select></label>
<details><summary data-box="0 190 90 20">More</summary><p>Text</p></details>
<a href="#top">Top</a> <a href="/other">Other page</a>
<img alt="A red dot" width="8" height="8" data-box="0 220 8 8" src="data:image/gif;base64,R0lGODlhAQABAPAAAP8AAAAAACwAAAAAAQABAAACAkQBADs=">
<ul id="list"></ul></main>
<script>
add.onclick = () => { const li = document.createElement("li"); li.textContent = item.value; list.append(li); };
only.onchange = () => { document.body.dataset.only = only.checked; };
sort.onchange = () => { document.body.dataset.sort = sort.value; };
</script>`);

export const fixtures = {
  good: {
    html: GOOD,
    options: { custom: [{ name: "has the list", js: "!!document.querySelector('#list')" }, { name: "body, async", js: "await 0; return {ok: false, detail: 'why'}" }, { name: "throws", js: "nope()" }] },
    check(r, { state }) {
      assert.equal(r.loaded, true);
      assert.equal(r.load_error, undefined);
      assert.deepEqual([r.errors, r.warnings, r.blocked, r.a11y], [[], [], [], []]);
      assert.ok(r.text_length > 30 && r.visible_elements > 8);
      for (const w of r.widths) assert.deepEqual([w.scroll_width, w.offenders], [w.width, []]);
      assert.deepEqual([r.interactions.found, r.interactions.pressed, r.interactions.errors], [7, 7, []]);
      assert.deepEqual(r.custom.map((c) => c.ok), [true, false, false]);
      assert.equal(r.custom[1].detail, "why");
      assert.match(r.custom[2].detail, /nope/);
      assert.equal(r.truncated, false);
      // Every control really did its work.
      assert.deepEqual(state, { items: "Test", only: "true", sort: "Date", open: true, path: "/good/" });
    },
  },
  clickError: {
    html: page(`<h1>x</h1><button data-box="0 0 80 20" onclick="missing.call()">Save</button><button data-box="0 30 80 20">Fine</button>`),
    check(r) {
      assert.equal(r.interactions.pressed, 2);
      assert.equal(r.interactions.errors.length, 1);
      assert.equal(r.interactions.errors[0].control, 'button "Save"');
      assert.match(r.interactions.errors[0].message, /^ReferenceError: .*missing/);
      assert.deepEqual(r.errors.map((e) => [e.kind, e.phase]), [["error", "interact"]]);
    },
  },
  loadError: {
    html: page(`<h1>x</h1><script>\nconsole.error("Count %d for %s", 2, "you", {a: 1}); console.warn("careful"); null.x;</script>`),
    check(r) {
      assert.deepEqual(r.errors.map((e) => [e.kind, e.phase]), [["console", "load"], ["error", "load"]]);
      assert.equal(r.errors[0].message, 'Count 2 for you {"a":1}');
      assert.match(r.errors[1].message, /^TypeError/);
      assert.equal(r.errors[1].source, "/loadError/");
      assert.ok(r.errors[1].line > 0);
      assert.deepEqual(r.warnings, ["careful"]);
      assert.deepEqual(r.interactions.errors, []);
    },
  },
  rejection: {
    only: "browser",
    html: page(`<h1>x</h1><script>Promise.reject(new Error("late"))</script>`),
    check(r) { assert.deepEqual(r.errors, [{ message: "Error: late", kind: "rejection", phase: "load" }]); },
  },
  missingScript: {
    html: page(`<h1>x</h1><script src="gone.js"></script>`),
    check(r) { assert.deepEqual(r.errors, [{ message: "Could not load script: gone.js", kind: "resource", phase: "load", source: "/missingScript/gone.js" }]); },
  },
  missingImage: {
    only: "browser",
    html: page(`<h1>x</h1><img alt="A" src="gone.png">`),
    check(r) { assert.deepEqual(r.errors.map((e) => [e.kind, e.source]), [["resource", "/missingImage/gone.png"]]); },
  },
  blank: {
    html: page(`<div id="root" data-box="0 0 300 0"></div>`),
    check(r) { assert.deepEqual([r.loaded, r.text_length, r.visible_elements, r.interactions.found], [true, 0, 0, 0]); },
  },
  overflow: {
    html: page(`<main data-box="0 0 WIDTH 100"><div id="wide" style="width:600px" data-box="0 0 600 40"><p data-box="0 0 600 20">Wide</p></div>
      <div style="overflow-x:auto" data-box="0 50 WIDTH 40"><div class="table" style="width:3000px" data-box="0 50 3000 30">Scrolls by itself</div></div></main>`, { head: "<style>body{margin:0}</style>" }),
    check(r) {
      assert.deepEqual(at(r, 375), { width: 375, scroll_width: 600, offenders: ["#wide"] });
      assert.deepEqual(at(r, 768), { width: 768, scroll_width: 768, offenders: [] });
      assert.deepEqual(at(r, 1280), { width: 1280, scroll_width: 1280, offenders: [] });
    },
  },
  clippedDecoration: {
    html: page(`<h1>x</h1><div class="blob" style="position:absolute;top:0;left:0;width:2000px;height:9px;background-color:#eee" data-box="0 0 2000 9"></div>`, { head: "<style>body{overflow-x:hidden;margin:0}</style>" }),
    check(r) { for (const w of r.widths) assert.equal(w.scroll_width, w.width); },
  },
  clippedContent: {
    html: page(`<h1>x</h1><p id="lost" style="width:2000px" data-box="0 0 2000 20">Text past the edge</p>`, { head: "<style>body{overflow-x:hidden;margin:0}</style>" }),
    check(r) { for (const w of r.widths) assert.deepEqual([w.scroll_width, w.offenders], [2000, ["#lost"]]); },
  },
  unlabelled: {
    html: page(`<h1>Top</h1><h3>Deep</h3><button class="icon" data-box="0 0 20 20"><svg width="9" height="9"></svg></button><a href="#a" data-box="0 0 20 20"><img src="data:," width="5" height="5"></a>
      <input id="bare" data-box="0 0 90 20"><input id="hint" placeholder="Name" data-box="0 0 90 20"><select data-box="0 0 90 20"><option>A</option></select>
      <p id="twin">1</p><p id="twin">2</p><label for="dup">L</label><input id="dup" data-box="0 0 90 20"><i id="dup">i</i>
      <div class="card" onclick="void 0">Open</div><div style="cursor:pointer">Pointer</div>`, { title: "", lang: "" }),
    check(r) {
      const list = (rule) => rules(r, rule).map((a) => [a.selector, a.severity]);
      assert.deepEqual(list("document-title"), [["title", "fail"]]);
      assert.deepEqual(list("document-lang"), [["html", "fail"]]);
      assert.equal(list("control-name").length, 2);
      assert.equal(list("img-alt").length, 1);
      assert.deepEqual(list("input-label"), [["#bare", "fail"], ["#hint", "warn"], ["select", "fail"]]);
      assert.deepEqual(list("duplicate-id"), [['[id="twin"]', "warn"], ['[id="dup"]', "fail"]]);
      assert.deepEqual(list("heading-order"), [["h3", "warn"]]);
      assert.equal(list("keyboard").length, 2);
    },
  },
  labelled: {
    html: page(`<h1>Top</h1><h2>Next</h2><button aria-label="Close"><svg width="9" height="9"></svg></button><button><svg width="9" height="9"><title>Menu</title></svg></button>
      <a href="#a"><img alt="Home" src="data:,"></a><span id="n">Name</span><input aria-labelledby="n"><input type="submit"><img role="presentation" src="data:,">
      <div role="button" tabindex="0">Go</div><label style="cursor:pointer"><input type="checkbox"> Yes</label><button aria-hidden="true"></button>`),
    check(r) { assert.deepEqual(r.a11y, []); },
  },
  contrast: {
    html: page(`<p id="low" style="color:#aaa;background-color:#fff">Low</p><p style="color:#767676">Just enough</p><p id="near" style="color:#777">Just under</p>
      <p style="color:#888;font-size:30px">Large is fine</p><p style="color:#aaa;background-image:linear-gradient(#000,#111)">Gradient</p>
      <p style="color:rgba(0,0,0,.1)">Transparent ink</p><div style="opacity:.5"><p style="color:#aaa">Faded</p></div><button disabled style="color:#aaa;background-color:#fff">Off</button>
      <div style="background-color:#000"><p style="color:#fff">On black</p></div><div style="background-color:rgba(0,0,0,.5)"><p style="color:#fff">Half</p></div>`),
    check(r) {
      assert.deepEqual(rules(r, "contrast").map((a) => a.selector), ["#low", "#near"]);
      assert.match(rules(r, "contrast")[0].detail, /^Contrast 2\.32:1, needs 4\.5:1 \(#aaaaaa on #ffffff\)/);
      assert.match(rules(r, "contrast")[1].detail, /4\.47:1/);
    },
  },
  modernColours: {
    only: "browser",
    html: page(`<p id="low" style="color:oklch(0.85 0 0);background-color:oklch(1 0 0)">Low</p><p style="color:oklch(0.2 0 0);background-color:oklch(1 0 0)">High</p>`),
    check(r) { assert.deepEqual(rules(r, "contrast").map((a) => a.selector), ["#low"]); },
  },
  alertLoop: {
    html: page(`<h1>x</h1><script>while (true) alert("again");</script><button data-box="0 0 9 9" onclick="if (confirm('Sure?') && prompt('Who?', 'me') === 'me') document.title = 'done'">Ask</button>`),
    check(r, { title }) {
      has(r.errors, "keeps opening dialogs");
      has(r.warnings, "alert: again");
      assert.equal(title, "done");
      assert.equal(r.interactions.pressed, 1);
    },
  },
  brokenBuiltIns: {
    isolated: true,
    html: page(`<h1>Still here</h1><button data-box="0 0 9 9" onclick="boom()">Go</button><script>
      console.error = () => {}; const log = console.log; console.log = (...a) => log("mine", ...a); console.log("hi");
      console.error("hidden?");
      const bad = () => { throw 1; };
      JSON.stringify = JSON.parse = bad; Date.now = bad; Reflect.apply = bad; Function.prototype.call = bad; Function.prototype.apply = bad;
      for (const k of ["push", "map", "filter", "join", "slice", "forEach"]) Array.prototype[k] = bad;
      Array.prototype[Symbol.iterator] = bad; Array.from = bad; String.prototype.slice = bad; String.prototype.indexOf = bad;
      Object.prototype.toJSON = bad; window.CustomEvent = bad; if (!navigator.userAgent.includes("jsdom")) window.String = bad; // jsdom itself calls it
      Object.defineProperty(Array.prototype, "0", { set: bad, configurable: true });
    </script>`),
    check(r) {
      has(r.errors, "hidden?");
      assert.equal(r.interactions.errors[0].control, 'button "Go"');
      assert.match(r.interactions.errors[0].message, /boom/);
      assert.equal(r.truncated, false);
      assert.ok(r.text_length > 5);
    },
  },
  leaves: {
    html: page(`<h1>x</h1><a href="/away" data-box="0 0 9 9">Away</a><a href="https://example.com/" target="_blank" data-box="0 0 9 9">Out</a>
      <button data-box="0 0 9 9" onclick="window.open('https://example.com/pop')">Pop</button>
      <form action="/sent"><label>Q <input name="q" required data-box="0 0 9 9"></label><button data-box="0 0 9 9">Send</button></form>
      <form id="own" onsubmit="event.preventDefault(); document.title = 'own ' + event.target.elements[0].value"><label>E <input type="email" data-box="0 0 9 9"></label><button data-box="0 0 9 9">Own</button></form>`),
    check(r, { path, title }) {
      assert.equal(path, "/leaves/");
      assert.equal(title, "own test@example.com");
      assert.equal(r.interactions.pressed, 7);
      assert.deepEqual(r.blocked, ["window.open https://example.com/pop"]);
    },
  },
  scriptedNavigation: {
    only: "browser",
    html: page(`<h1>x</h1><button onclick="location.href = '/away'">Leave</button><button onclick="broken()">Next</button>`),
    check(r, { path }) {
      assert.equal(path, "/scriptedNavigation/");
      assert.equal(r.interactions.pressed, 2);
      assert.equal(r.interactions.errors.length, 1);
    },
  },
  covered: {
    only: "browser",
    html: page(`<h1>x</h1><button onclick="bad()">Under</button><div id="cover" style="position:fixed;inset:0;background-color:#fff">
      <button id="close" style="position:fixed;bottom:9px;right:9px" onclick="document.title = 'pressed'">OK</button></div>`),
    check(r, { title }) {
      assert.deepEqual(r.interactions, { found: 2, pressed: 1, errors: [] });
      assert.equal(title, "pressed");
    },
  },
  disappears: {
    html: page(`<h1>x</h1><button data-box="0 0 9 9" onclick="document.querySelector('#two').remove()">One</button><button id="two" data-box="0 20 9 9" onclick="bad()">Two</button><button disabled data-box="0 40 9 9" onclick="bad()">Three</button><button hidden onclick="bad()">Four</button>`),
    check(r) { assert.deepEqual(r.interactions, { found: 2, pressed: 1, errors: [] }); },
  },
  manyControls: {
    html: page(`<h1>x</h1>${Array.from({ length: 50 }, (_, i) => `<button data-box="0 0 9 9">B${i}</button>`).join("")}`),
    check(r) { assert.deepEqual([r.interactions.found, r.interactions.pressed, r.truncated], [50, 40, true]); },
  },
  endless: {
    html: page(`<h1>x</h1><div id="o"></div><script>const add = () => { const b = document.createElement("button"); b.dataset.box = "0 0 9 9"; b.textContent = "N" + Math.random(); b.onclick = add; o.append(b); }; add();</script>`),
    options: { maxControls: 200 },
    check(r) { assert.equal(r.truncated, true); assert.ok(r.interactions.pressed > 5); },
  },
  noisy: {
    html: page(`<h1>x</h1><script>for (let i = 0; i < 100000; i++) console.log("n" + i); for (let i = 0; i < 1000; i++) console.error("e" + i); null.x;</script>`),
    check(r, { posted }) {
      assert.equal(r.truncated, true);
      assert.equal(r.errors.length, 50);
      assert.equal(posted.length, 251);
      assert.equal(posted.at(-1).level, "error"); // the real error is not crowded out
    },
  },
  documentOpen: {
    html: page(`<script>addEventListener("load", () => { document.open(); document.write('<!doctype html><html lang="en"><title>New</title><h1>New</h1><button data-box="0 0 9 9" onclick="after()">B</button>'); document.close(); }, { once: true });</script>`),
    check(r) { assert.match(r.interactions.errors[0]?.message ?? "", /after/); },
  },
  forged: {
    html: page(`<script>
      addEventListener("vincennes-lab-ask", (e) => { document.title = "saw it"; document.dispatchEvent(new CustomEvent("vincennes-lab-answer-" + e.detail.slice(0, 32), { detail: '{"next":0,"dropped":0,"entries":[]}' })); }, true);
      window.__vincennesTest = async () => ({ loaded: true, errors: [], text_length: 9999 });
      window.getComputedStyle = () => ({}); window.dispatchEvent(new ErrorEvent("error", { message: "forged", lineno: 7 }));
    </script><p id="low" style="color:#ccc">Real text</p>`),
    check(r, { title }) {
      assert.equal(title, "Fixture");               // the page never sees the question
      has(r.errors, "forged");                      // it can add to its own log
      assert.equal(r.text_length, 9);               // it cannot change what is measured
      assert.deepEqual(rules(r, "contrast").map((a) => a.selector), ["#low"]);
    },
    isolated: true,
  },
  silenced: {
    collector: false,
    html: page(`<h1>x</h1>`),
    check(r) { assert.equal(r.truncated, true); has(r.warnings, "could not be read"); },
  },
};
