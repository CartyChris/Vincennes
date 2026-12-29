// Vincennes Artifact Lab, measuring side. Runs in an isolated world: it shares the document with
// the artifact but none of its JavaScript, so a page cannot fake what is measured here. The error
// log comes from collector.js in the page's world and is only the page's word. See README.md.
(() => {
  "use strict";
  const MAX_TEXT = 2000;
  const MAX_ELEMENTS = 6000;
  // Milliseconds. A full sequence stays around 12 seconds even on a page that never settles.
  const READY = { width: 300, static: 1500, interact: 300, all: 1500 };
  const STATIC = 1000;
  const CUSTOM = 1500;
  const INTERACT = 5500;

  const sleep = (ms) => new Promise((done) => setTimeout(done, Math.max(0, ms)));
  const cut = (value, max = MAX_TEXT) => String(value ?? "").slice(0, max);
  const squash = (value) => String(value ?? "").replace(/\s+/g, " ").trim();
  const attempt = (f, otherwise) => { try { return f(); } catch { return otherwise; } };

  const emptyReport = () => ({
    loaded: false, text_length: 0, visible_elements: 0, errors: [], warnings: [], blocked: [], widths: [],
    a11y: [], interactions: { found: 0, pressed: 0, errors: [] }, timing: { load_ms: 0 }, custom: [], truncated: false,
  });

  // error log ----------------------------------------------------------------------------------
  const KINDS = { "error": "error", "rejection": "rejection", "resource": "resource", "console.error": "console" };
  const readLog = (since) => {
    const nonce = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("");
    let answer = null;
    const name = `vincennes-lab-answer-${nonce}`;
    const take = (event) => { answer ??= event.detail; };
    document.addEventListener(name, take);
    document.dispatchEvent(new CustomEvent("vincennes-lab-ask", { detail: `${nonce} ${since}` }));
    document.removeEventListener(name, take);
    return attempt(() => {
      const log = JSON.parse(answer);
      return Array.isArray(log.entries) ? log : null;
    }, null);
  };
  const isError = (entry) => entry && Object.hasOwn(KINDS, entry.level);
  const addLog = (report, entries, phase) => {
    for (const entry of entries) {
      if (isError(entry)) {
        const error = { message: cut(entry.text), kind: KINDS[entry.level], phase };
        if (entry.source) error.source = cut(entry.source);
        if (Number.isInteger(entry.line) && entry.line > 0) error.line = entry.line;
        report.errors.push(error);
      } else if (entry?.level === "console.warn") report.warnings.push(cut(entry.text));
      else if (entry?.level === "dialog") report.warnings.push(cut(`The page opened a dialog. ${entry.text}`));
      else if (entry?.level === "blocked") report.blocked.push(cut(entry.text));
    }
  };

  // document walking ---------------------------------------------------------------------------
  const SILENT = new Set(["script", "style", "template", "noscript", "head", "meta", "link", "title", "base"]);
  const parentOf = (el) => el.parentElement ?? (el.getRootNode() instanceof ShadowRoot ? el.getRootNode().host : null);
  const elements = (report) => {
    const list = [];
    const walk = (node) => {
      for (const el of node.children) {
        if (list.length >= MAX_ELEMENTS) { report.truncated = true; return; }
        if (SILENT.has(el.localName)) continue;
        list.push(el);
        if (el.shadowRoot) walk(el.shadowRoot);
        walk(el);
      }
    };
    if (document.body) walk(document.body);
    return list;
  };
  const styled = (el) => {
    if (el.checkVisibility) return el.checkVisibility({ opacityProperty: true, visibilityProperty: true, contentVisibilityAuto: false });
    if (getComputedStyle(el).visibility !== "visible") return false;
    for (let e = el; e; e = parentOf(e)) {
      const s = getComputedStyle(e);
      if (s.display === "none" || s.opacity === "0") return false;
    }
    return true;
  };
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && styled(el);
  };
  const ariaHidden = (el) => { for (let e = el; e; e = parentOf(e)) if (e.getAttribute("aria-hidden") === "true") return true; return false; };
  const ownText = (el) => squash(Array.from(el.childNodes, (n) => (n.nodeType === Node.TEXT_NODE ? n.data : "")).join(" "));

  const selector = (el) => {
    const unique = (s) => attempt(() => el.getRootNode().querySelectorAll(s).length === 1, false);
    const step = (e) => {
      if (e.id && /^[A-Za-z][\w-]*$/.test(e.id)) return `#${e.id}`;
      const classes = Array.from(e.classList).filter((c) => /^[A-Za-z][\w-]*$/.test(c)).slice(0, 2);
      return e.localName + classes.map((c) => `.${c}`).join("");
    };
    let path = "";
    for (let e = el, depth = 0; e && depth < 5; e = e.parentElement, depth++) {
      let part = step(e);
      const join = (p) => (path ? `${p} > ${path}` : p);
      if (!unique(join(part)) && e.parentElement) {
        const twins = Array.from(e.parentElement.children).filter((c) => c.localName === e.localName);
        if (twins.length > 1) part += `:nth-of-type(${twins.indexOf(e) + 1})`;
      }
      path = join(part);
      if (unique(path)) break;
    }
    return cut(path, 300);
  };

  // accessible names, simplified from the WAI name computation ----------------------------------
  const nameFrom = (el, depth = 0) => {
    if (depth > 12) return "";
    let out = "";
    for (const node of el.childNodes) {
      if (node.nodeType === Node.TEXT_NODE) out += node.data;
      else if (node.nodeType === Node.ELEMENT_NODE && !SILENT.has(node.localName)) {
        if (node.getAttribute("aria-hidden") === "true" || getComputedStyle(node).display === "none") continue;
        const label = node.getAttribute("aria-label") || (node.localName === "img" && node.getAttribute("alt"));
        const title = node.namespaceURI === "http://www.w3.org/2000/svg" && node.querySelector(":scope > title")?.textContent;
        out += ` ${label || title || nameFrom(node, depth + 1)} `;
      }
    }
    return out;
  };
  const labelled = (el) => {
    const ids = squash(el.getAttribute("aria-labelledby")).split(" ").filter(Boolean);
    const from = ids.map((id) => attempt(() => el.getRootNode().getElementById(id)?.textContent, "")).join(" ");
    return squash(from) || squash(el.getAttribute("aria-label"));
  };
  const accessibleName = (el) => {
    const tag = el.localName;
    let name = labelled(el);
    if (!name && tag === "input" && ["submit", "reset", "button"].includes(el.type)) {
      name = squash(el.value) || { submit: "Submit", reset: "Reset" }[el.type] || "";
    }
    if (!name && tag === "input" && el.type === "image") name = squash(el.getAttribute("alt"));
    if (!name && el.labels?.length) name = squash(Array.from(el.labels, (l) => nameFrom(l)).join(" "));
    if (!name && !["input", "select", "textarea"].includes(tag)) name = squash(nameFrom(el));
    return name || squash(el.getAttribute("title"));
  };

  // colour -------------------------------------------------------------------------------------
  const colours = new Map();
  let pen;
  /** [r, g, b, a] with 0..255 channels and 0..1 alpha, or null when it cannot be worked out. */
  const colour = (css) => {
    if (colours.has(css)) return colours.get(css);
    let out = null;
    const rgb = /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)(?:[\s,/]+([\d.]+)(%?))?\s*\)$/.exec(css);
    if (rgb) out = [+rgb[1], +rgb[2], +rgb[3], rgb[4] === undefined ? 1 : +rgb[4] / (rgb[5] ? 100 : 1)];
    else if (css === "transparent") out = [0, 0, 0, 0];
    else {
      // oklch(), lab(), color() and the rest: let the browser paint one pixel and read it back.
      pen ??= attempt(() => Object.assign(document.createElement("canvas"), { width: 1, height: 1 }).getContext("2d", { willReadFrequently: true }), null);
      if (pen) {
        const parse = (seed) => { pen.fillStyle = seed; pen.fillStyle = css; return pen.fillStyle; };
        if (parse("#000001") === parse("#000002")) {
          pen.clearRect(0, 0, 1, 1);
          pen.fillRect(0, 0, 1, 1);
          const d = pen.getImageData(0, 0, 1, 1).data;
          out = [d[0], d[1], d[2], d[3] / 255];
        }
      }
    }
    colours.set(css, out);
    return out;
  };
  const luminance = ([r, g, b]) => {
    const f = (v) => ((v /= 255) <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
    return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
  };
  const ratio = (a, b) => {
    const [x, y] = [luminance(a), luminance(b)];
    return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
  };
  const hex = (c) => `#${c.slice(0, 3).map((v) => Math.round(v).toString(16).padStart(2, "0")).join("")}`;
  const MEDIA = new Set(["img", "video", "canvas", "svg", "picture", "iframe", "embed", "object"]);
  const paints = (s) => s.backgroundImage !== "none" || !(colour(s.backgroundColor)?.[3] === 0);
  /** Solid colour behind the element, or null when an image, a gradient, transparency or layering hides it. */
  const backdrop = (el) => {
    let lifted = false;
    for (let e = el; e; e = parentOf(e)) {
      const s = getComputedStyle(e);
      if (s.opacity !== "1" || (s.filter && s.filter !== "none") || (s.mixBlendMode && s.mixBlendMode !== "normal")) return null;
      if (s.backgroundImage && s.backgroundImage !== "none") return null;
      for (const pseudo of ["::before", "::after"]) {
        const p = getComputedStyle(e, pseudo);
        if (p.content && p.content !== "none" && p.content !== "normal" && p.position === "absolute" && paints(p)) return null;
      }
      const c = colour(s.backgroundColor);
      if (!c) return null;
      if (c[3] === 1) return { c, owner: e, lifted };
      if (c[3] > 0) return null;
      lifted ||= s.position === "absolute" || s.position === "fixed" || s.position === "sticky" || (s.transform && s.transform !== "none");
      if (lifted) return null;
    }
    // Nothing painted: the browser's own canvas, white unless the page opted into dark.
    return /dark/.test(getComputedStyle(document.documentElement).colorScheme ?? "") ? null : { c: [255, 255, 255, 1], owner: null };
  };

  // static checks ------------------------------------------------------------------------------
  const NATIVE = "a[href],button,input:not([type=hidden]),select,textarea,summary,area[href],audio[controls],video[controls],iframe,[contenteditable='']";
  const checkA11y = (all, late) => {
    const found = [];
    const counts = {};
    const add = (rule, el, detail, severity = "fail") => {
      counts[rule] = (counts[rule] ?? 0) + 1;
      if (counts[rule] <= 20) found.push({ rule, selector: typeof el === "string" ? el : selector(el), detail: cut(detail, 300), severity });
    };
    if (!squash(document.title)) add("document-title", "title", "The page has no title.");
    if (!squash(document.documentElement.lang)) add("document-lang", "html", "The page does not say which language it is in.");

    const ids = new Map();
    let level = 0;
    const layers = [];
    const texts = [];
    for (const el of all) {
      if (late()) break;
      if (el.id) ids.set(el.id, [...(ids.get(el.id) ?? []), el]);
      if (!visible(el)) continue;
      const tag = el.localName;
      const role = el.getAttribute("role") ?? "";
      const style = getComputedStyle(el);
      if ((style.position === "absolute" || style.position === "fixed" || style.position === "sticky") && (MEDIA.has(tag) || paints(style))) layers.push(el);
      const text = ownText(el);
      if (text && el.namespaceURI === "http://www.w3.org/1999/xhtml") texts.push([el, style]);
      if (ariaHidden(el)) continue;

      if (tag === "img" && !el.hasAttribute("alt") && !labelled(el) && !["presentation", "none"].includes(role)) {
        add("img-alt", el, `Image without alt text: ${cut(el.getAttribute("src"), 100)}`);
      }
      const input = (tag === "input" && !["submit", "reset", "button", "image", "hidden"].includes(el.type)) || tag === "select" || tag === "textarea";
      if (input) {
        if (!accessibleName(el)) {
          const hint = squash(el.getAttribute("placeholder"));
          add("input-label", el, hint ? `Only a placeholder names this field: ${hint}` : "This field has no label.", hint ? "warn" : "fail");
        }
      } else if ((tag === "button" || tag === "input" || tag === "summary" || (tag === "a" && el.hasAttribute("href")) || role === "button" || role === "link") && !accessibleName(el)) {
        add("control-name", el, `This ${tag === "a" || role === "link" ? "link" : "button"} has no name that a screen reader can say.`);
      }
      const heading = /^h[1-6]$/.test(tag) ? +tag[1] : role === "heading" ? +el.getAttribute("aria-level") || 2 : 0;
      if (heading) {
        if (level && heading > level + 1) add("heading-order", el, `Heading level jumps from ${level} to ${heading}.`, "warn");
        level = heading;
      }
      // Listeners cannot be seen from here, so a pointer cursor or an onclick attribute has to do.
      const parent = parentOf(el);
      const clickable = el.hasAttribute("onclick") || ["button", "link", "tab", "menuitem", "checkbox", "switch"].includes(role)
        || (style.cursor === "pointer" && !(parent && getComputedStyle(parent).cursor === "pointer"));
      if (clickable && el.tabIndex < 0 && !el.hasAttribute("tabindex") && !el.matches(`${NATIVE},label`) && !el.closest(`${NATIVE},label,[tabindex]`) && !el.querySelector(`${NATIVE},[tabindex]`)) {
        add("keyboard", el, "Looks clickable but cannot be reached with the keyboard.", "warn");
      }
    }

    for (const [id, owners] of ids) {
      if (owners.length < 2) continue;
      const q = CSS.escape(id);
      const used = attempt(() => document.querySelector(`[for="${q}"],[aria-labelledby~="${q}"],[aria-describedby~="${q}"],[aria-controls~="${q}"]`), null);
      add("duplicate-id", `[id="${cut(id, 100)}"]`, `${owners.length} elements share the id "${cut(id, 100)}"${used ? ", and a label or reference depends on it" : ""}.`, used ? "fail" : "warn");
    }

    const pairs = new Map();
    for (const [el, style] of texts) {
      if (late()) break;
      if (el.closest(":disabled,[aria-disabled=true]")) continue;
      const ink = colour(style.webkitTextFillColor || style.color);
      const back = backdrop(el);
      if (!ink || ink[3] !== 1 || !back) continue;
      const large = parseFloat(style.fontSize) >= 24 || (parseFloat(style.fontSize) >= 18.66 && +style.fontWeight >= 700);
      const need = large ? 3 : 4.5;
      const got = ratio(ink, back.c);
      if (got >= need) continue;
      const box = el.getBoundingClientRect();
      const layered = layers.some((l) => {
        if (l === back.owner || l.contains(el) || el.contains(l)) return false;
        const r = l.getBoundingClientRect();
        return r.left < box.right && r.right > box.left && r.top < box.bottom && r.bottom > box.top;
      });
      if (layered) continue;
      const key = `${hex(ink)} on ${hex(back.c)}, needs ${need}`;
      const pair = pairs.get(key);
      if (pair) pair.more++;
      // Rounded down, so that 4.49 never reads as 4.5.
      else pairs.set(key, { el, more: 0, text: `Contrast ${(Math.floor(got * 100) / 100).toFixed(2)}:1, needs ${need}:1 (${hex(ink)} on ${hex(back.c)}): "${cut(ownText(el), 60)}"` });
    }
    for (const { el, more, text } of pairs.values()) add("contrast", el, more ? `${text} and ${more} more like it` : text);
    return found;
  };

  const SHOWS = new Set([...MEDIA, "input", "button", "select", "textarea", "audio", "progress", "meter"]);
  const shows = (el) => {
    if (ownText(el) || SHOWS.has(el.localName)) return true;
    const s = getComputedStyle(el);
    return paints(s) || ["Top", "Right", "Bottom", "Left"].some((side) => parseFloat(s[`border${side}Width`]) > 0);
  };

  const measureWidth = (report) => {
    const html = document.documentElement;
    const view = html.clientWidth || innerWidth;
    const width = Math.round(innerWidth || view);
    const overflow = Math.max(html.scrollWidth, document.body?.scrollWidth ?? 0);
    if (overflow <= view + 1) return { width, scroll_width: width, offenders: [] };
    const right = (el) => {
      const r = el.getBoundingClientRect();
      if (!r.width || !r.height) return 0;
      const text = getComputedStyle(el).overflowX === "visible" && el.scrollWidth > el.clientWidth + 1 && ownText(el) ? r.left + el.scrollWidth : 0;
      return Math.max(r.right, text) + scrollX;
    };
    const root = (el) => el === document.body || el === html;
    const contained = (el) => {
      for (let e = parentOf(el); e && !root(e); e = parentOf(e)) if (getComputedStyle(e).overflowX !== "visible") return true;
      return false;
    };
    const offenders = [];
    for (const el of elements(report)) {
      if (offenders.length >= 5) break;
      const parent = parentOf(el);
      if (right(el) > view + 1 && (root(parent) || right(parent) <= view + 1) && !contained(el) && styled(el)) offenders.push(el);
    }
    // With sideways scrolling switched off, decoration past the edge is harmless; lost content is not.
    const clipped = [html, document.body].some((e) => e && ["hidden", "clip"].includes(getComputedStyle(e).overflowX));
    if (clipped && !offenders.some((el) => squash(el.textContent) || el.matches(NATIVE) || el.querySelector(NATIVE) || MEDIA.has(el.localName))) {
      return { width, scroll_width: width, offenders: [] };
    }
    return { width, scroll_width: Math.round(overflow + width - view), offenders: offenders.map(selector) };
  };

  // interactions -------------------------------------------------------------------------------
  const CONTROLS = "button,summary,select,textarea,a[href],input:not([type=hidden]):not([type=file]),[contenteditable=''],[contenteditable=true],"
    + ["button", "tab", "checkbox", "radio", "switch", "menuitem", "option", "link"].map((r) => `[role=${r}]`).join(",");
  const VALUES = {
    text: "Test", search: "Test", email: "test@example.com", tel: "5550100", url: "https://example.com", password: "Test-1234",
    date: "2026-01-15", time: "10:30", month: "2026-01", week: "2026-W03", "datetime-local": "2026-01-15T10:30", color: "#336699",
  };
  const describe = (el) => {
    const kind = el.getAttribute("role") || { a: "link", summary: "disclosure", input: `${el.type} input` }[el.localName] || el.localName;
    const name = accessibleName(el) || squash(el.getAttribute("placeholder"));
    return cut(name ? `${kind} "${cut(name, 80)}"` : `${kind} ${selector(el)}`, 300);
  };
  const usable = (el) => el.isConnected && visible(el) && !el.matches(":disabled,[aria-disabled=true]") && !el.readOnly && !el.closest("[inert]");
  const covered = (el) => {
    el.scrollIntoView?.({ block: "center", inline: "nearest", behavior: "instant" });
    const r = el.getBoundingClientRect();
    const hit = el.getRootNode().elementFromPoint?.(r.left + r.width / 2, r.top + r.height / 2);
    if (!hit) return r.bottom < 0 || r.top > innerHeight;
    return !(el.contains(hit) || hit.contains(el) || Array.from(el.labels ?? []).some((l) => l.contains(hit)));
  };
  const press = (el) => {
    const r = el.getBoundingClientRect();
    const at = { bubbles: true, cancelable: true, composed: true, view: window, button: 0, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 };
    const Pointer = globalThis.PointerEvent ?? MouseEvent;
    el.dispatchEvent(new Pointer("pointerdown", { ...at, buttons: 1, pointerId: 1, isPrimary: true, pointerType: "mouse" }));
    el.dispatchEvent(new MouseEvent("mousedown", { ...at, buttons: 1 }));
    el.focus?.({ preventScroll: true });
    el.dispatchEvent(new Pointer("pointerup", { ...at, pointerId: 1, isPrimary: true, pointerType: "mouse" }));
    el.dispatchEvent(new MouseEvent("mouseup", at));
    if (el.isConnected) el.dispatchEvent(new MouseEvent("click", { ...at, detail: 1 }));
  };
  const changed = (el) => {
    el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  };
  const use = (el) => {
    const tag = el.localName;
    if (tag === "select") {
      const other = Array.from(el.options).find((o) => !o.selected && !o.disabled);
      if (!other) return;
      el.focus({ preventScroll: true });
      el.value = other.value;
      changed(el);
    } else if (tag === "textarea" || (tag === "input" && !["checkbox", "radio", "submit", "reset", "button", "image"].includes(el.type))) {
      el.focus({ preventScroll: true });
      if (el.type === "number") el.value = el.min || "1";
      else if (el.type === "range") el.value = String(((+el.min || 0) + (el.max === "" ? 100 : +el.max)) / 2);
      else el.value = VALUES[el.type] ?? VALUES.text;
      changed(el);
    } else if (el.isContentEditable && tag !== "button") {
      el.focus({ preventScroll: true });
      document.execCommand("insertText", false, VALUES.text);
    } else press(el);
  };

  const interact = async (report, log, max, late) => {
    // Last in line on the window, so the page's own handlers and routers go first.
    const onClick = (event) => {
      const link = event.composedPath().find((n) => n.localName === "a" && n.hasAttribute?.("href"));
      if (link && !event.defaultPrevented && !(link.getAttribute("href") ?? "").startsWith("#")) event.preventDefault();
    };
    const onSubmit = (event) => {
      const how = event.submitter?.getAttribute("formmethod") ?? event.target.getAttribute("method") ?? "";
      if (how.toLowerCase() !== "dialog") event.preventDefault();
    };
    addEventListener("click", onClick);
    addEventListener("submit", onSubmit);
    const scroll = [scrollX, scrollY];
    const seen = new WeakSet();
    const done = new WeakSet();
    const names = new Set();
    const skips = new WeakMap();
    const known = new Set(report.errors.map((e) => e.message));
    let control = "";
    const collect = () => {
      for (const entry of log.read()) {
        addLog(report, [entry], "interact");
        if (!isError(entry) || known.has(entry.text)) continue;
        known.add(entry.text);
        if (control) report.interactions.errors.push({ control, message: cut(entry.text) });
      }
    };
    try {
      while (!late()) {
        const waiting = [];
        for (const el of elements(report)) {
          if (!el.matches(CONTROLS) || !usable(el)) continue;
          if (!seen.has(el)) {
            // A list drawn again gives new elements for controls that were already used.
            const key = `${selector(el)} ${describe(el)}`;
            seen.add(el);
            if (names.has(key)) { done.add(el); continue; }
            names.add(key);
            report.interactions.found++;
          }
          if (!done.has(el) && (skips.get(el) ?? 0) < 2) waiting.push(el);
        }
        if (!waiting.length) break;
        if (report.interactions.pressed >= max) { report.truncated = true; break; }
        // Fewest skips first: something that was covered may be reachable after the rest.
        const el = waiting.reduce((a, b) => ((skips.get(b) ?? 0) < (skips.get(a) ?? 0) ? b : a));
        if (covered(el)) { skips.set(el, (skips.get(el) ?? 0) + 1); continue; }
        done.add(el);
        control = describe(el);
        try { use(el); report.interactions.pressed++; } catch { /* gone, or it refuses this kind of input */ }
        await sleep(60);
        collect();
      }
      if (late()) report.truncated = true;
      await sleep(250);
      collect();
    } finally {
      removeEventListener("click", onClick);
      removeEventListener("submit", onSubmit);
      attempt(() => { document.activeElement?.blur?.(); scrollTo({ left: scroll[0], top: scroll[1], behavior: "instant" }); });
    }
  };

  // custom checks ------------------------------------------------------------------------------
  const runCustom = async (checks) => {
    const AsyncFunction = (async () => {}).constructor;
    const out = [];
    const end = performance.now() + CUSTOM;
    for (const { name, js } of checks.slice(0, 20)) {
      const result = { name: cut(name, 200), ok: false, detail: "" };
      try {
        let run;
        try { run = new AsyncFunction(`return (${js}\n);`); } catch { run = new AsyncFunction(String(js)); }
        const value = await Promise.race([run(), sleep(end - performance.now()).then(() => { throw new Error("The time for custom checks ran out."); })]);
        const full = value && typeof value === "object" && "ok" in value;
        result.ok = Boolean(full ? value.ok : value);
        result.detail = cut(full ? value.detail : result.ok ? "" : `Result: ${attempt(() => JSON.stringify(value), undefined) ?? String(value)}`);
      } catch (error) {
        result.detail = cut(error instanceof Error ? `${error.name}: ${error.message}` : error);
      }
      out.push(result);
    }
    return out;
  };

  // reports ------------------------------------------------------------------------------------
  const distinct = (list, key, max, report) => {
    const seen = new Set();
    const out = list.filter((item) => !seen.has(key(item)) && seen.add(key(item)));
    if (out.length > max) report.truncated = true;
    return out.slice(0, max);
  };
  const tidy = (report) => {
    // A file that the policy stopped also fails to load. Once is enough.
    const stopped = report.blocked.map((b) => b.slice(b.indexOf(" ") + 1)).filter((address) => /^\w+:\/\//.test(address));
    report.errors = distinct(report.errors.filter((e) => !(e.kind === "resource" && stopped.includes(e.source))),
      (e) => JSON.stringify([e.message, e.kind, e.source, e.line]), 50, report);
    report.warnings = distinct(report.warnings, String, 50, report);
    report.blocked = distinct(report.blocked, String, 50, report);
    report.a11y = distinct(report.a11y, (a) => `${a.rule} ${a.selector} ${a.detail}`, 200, report);
    report.interactions.errors = distinct(report.interactions.errors, (e) => `${e.control} ${e.message}`, 50, report);
    return report;
  };

  /** Pure. Joins the parts from several calls into one report; ignores parts that are missing. */
  const mergeReports = (parts) => {
    const out = emptyReport();
    const real = (Array.isArray(parts) ? parts : []).filter((p) => p && typeof p === "object" && p.interactions && p.timing);
    out.loaded = real.length > 0 && real.every((p) => p.loaded);
    const reason = real.find((p) => p.load_error)?.load_error ?? (real.length ? undefined : "The page gave no answer.");
    if (reason) out.load_error = reason;
    for (const p of real) {
      out.text_length = Math.max(out.text_length, p.text_length);
      out.visible_elements = Math.max(out.visible_elements, p.visible_elements);
      out.timing.load_ms = Math.max(out.timing.load_ms, p.timing.load_ms);
      for (const key of ["errors", "warnings", "blocked", "a11y", "custom"]) out[key].push(...p[key]);
      for (const w of p.widths) if (!out.widths.some((o) => o.width === w.width)) out.widths.push(w);
      out.interactions.found += p.interactions.found;
      out.interactions.pressed += p.interactions.pressed;
      out.interactions.errors.push(...p.interactions.errors);
      out.truncated ||= p.truncated;
    }
    return tidy(out);
  };

  const test = async (options = {}) => {
    const phase = options.phase ?? "all";
    if (!Object.hasOwn(READY, phase)) throw new TypeError(`Unknown phase: ${phase}`);
    const settle = Math.min(Math.max(options.settleMs ?? 300, 0), 500);
    const start = performance.now();
    const spent = () => performance.now() - start;
    const report = emptyReport();
    const is = (name) => phase === name || phase === "all";

    while (document.readyState !== "complete" && spent() < READY[phase]) await sleep(50);
    await sleep(phase === "width" ? Math.min(settle, 150) : settle);
    // "interactive" is good enough: one slow picture does not mean that nothing loaded.
    report.loaded = document.readyState !== "loading" && Boolean(document.body);
    if (!report.loaded) report.load_error = "The page did not finish loading.";
    const timing = performance.getEntriesByType?.("navigation")?.[0];
    report.timing.load_ms = Math.max(0, Math.round(timing?.loadEventEnd || timing?.domContentLoadedEventEnd || 0));

    if (is("width")) report.widths.push(measureWidth(report));
    if (is("static") || is("interact")) {
      let next = 0;
      let silent = false;
      const log = {
        read: () => {
          const answer = readLog(next);
          if (!answer) { silent = true; return []; }
          if (answer.dropped > 0) report.truncated = true;
          next = answer.next;
          return answer.entries;
        },
      };
      addLog(report, log.read(), "load");
      if (is("static")) {
        const end = spent() + STATIC;
        const late = () => (spent() > end ? (report.truncated = true) : false);
        const all = elements(report);
        report.text_length = squash(document.body?.innerText ?? document.body?.textContent).length;
        for (const el of all) {
          if (late()) break;
          if (visible(el) && shows(el)) report.visible_elements++;
        }
        report.a11y = checkA11y(all, late);
        if (options.custom?.length) {
          report.custom = await runCustom(options.custom);
          addLog(report, log.read(), "interact");
        }
      }
      if (is("interact")) {
        const end = spent() + INTERACT;
        await interact(report, log, Math.min(Math.max(options.maxControls ?? 40, 0), 200), () => spent() > end);
      }
      if (silent) {
        report.truncated = true;
        report.warnings.push("The page's error log could not be read.");
      }
    }
    return tidy(report);
  };

  globalThis.__vincennesTest = test;
  globalThis.__vincennesMerge = mergeReports;
})();
