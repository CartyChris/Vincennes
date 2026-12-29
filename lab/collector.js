// Vincennes Artifact Lab, page side. Runs at document start in the page's own world, in every
// frame. It shares that world with untrusted code, so everything it needs is captured first and
// nothing here may throw into the page. See README.md for what it can and cannot promise.
(() => {
  "use strict";
  const MAX_TEXT = 2000;
  // 500 messages in all. Separate shares, so that a chatty page cannot crowd out its own errors.
  const SHARE = { real: 200, console: 150, log: 100, dialog: 50 };
  const MAX_DIALOGS = 1000;
  const MAX_PRINTED = 1000; // console lines handed on to the browser; a flood of them can crash WebKit

  const { apply, defineProperty, getOwnPropertyDescriptor, getPrototypeOf } = Reflect;
  const uncurry = (f) => (self, ...args) => apply(f, self, args);
  const slice = uncurry(String.prototype.slice);
  const indexOf = uncurry(String.prototype.indexOf);
  const objectToString = uncurry(Object.prototype.toString);
  const stringify = JSON.stringify;
  const Str = String;
  const Err = Error;
  const now = Date.now;
  const later = setTimeout;
  const root = globalThis;
  const doc = document;
  const origin = location.origin === "null" ? `${location.protocol}//${location.host}` : location.origin;
  const listen = uncurry(EventTarget.prototype.addEventListener);
  const dispatch = uncurry(EventTarget.prototype.dispatchEvent);
  const stop = uncurry(Event.prototype.stopImmediatePropagation);
  const Custom = CustomEvent;
  const getter = (proto, key) => {
    const get = getOwnPropertyDescriptor(proto, key)?.get;
    return get ? uncurry(get) : (self) => self[key];
  };
  const detailOf = getter(CustomEvent.prototype, "detail");
  const targetOf = getter(Event.prototype, "target");
  const ownerOf = (target, key) => {
    while (target && !getOwnPropertyDescriptor(target, key)) target = getPrototypeOf(target);
    return target;
  };
  const attribute = uncurry(Element.prototype.getAttribute);
  const tagOf = getter(Element.prototype, "localName");
  const lab = root.webkit?.messageHandlers?.lab;
  const post = lab && lab.postMessage;

  // No prototype: setters planted on Array.prototype or Object.prototype never run.
  const kept = { __proto__: null };
  const count = { __proto__: null, real: 0, console: 0, log: 0, dialog: 0 };
  let size = 0;
  let dropped = 0;

  const text = (value) => {
    try {
      if (typeof value === "string") return slice(value, 0, MAX_TEXT);
      if (value instanceof Err || (typeof value === "object" && value !== null && typeof value.stack === "string")) {
        const name = Str(value.name);
        return slice(name ? `${name}: ${Str(value.message)}` : Str(value.message), 0, MAX_TEXT);
      }
      if (typeof value === "object" && value !== null) return slice(stringify(value) ?? objectToString(value), 0, MAX_TEXT);
      return slice(Str(value), 0, MAX_TEXT);
    } catch {
      try { return objectToString(value); } catch { return "[unreadable]"; }
    }
  };

  const record = (share, level, build) => {
    try {
      if (count[share] >= SHARE[share]) { dropped++; return; }
      count[share]++;
      const { message, source, line } = build();
      const entry = { t: "log", level, text: slice(message, 0, MAX_TEXT), at: now() };
      let json = `{"level":"${level}","text":${stringify(entry.text)}`;
      if (source) {
        entry.source = slice(indexOf(source, origin) === 0 ? slice(source, origin.length) : source, 0, MAX_TEXT);
        json += `,"source":${stringify(entry.source)}`;
      }
      if (line > 0) { entry.line = line; json += `,"line":${Str(line)}`; }
      kept[size++] = `${json}}`;
      if (post) apply(post, lab, [entry]);
    } catch { /* the page must never notice */ }
  };

  // console ------------------------------------------------------------------------------------
  const line = (args) => {
    let at = 0;
    let out = "";
    if (typeof args[0] === "string") {
      let rest = slice(args[0], 0, MAX_TEXT);
      at = 1;
      for (let p; at < args.length && (p = indexOf(rest, "%")) >= 0;) {
        const code = rest[p + 1] ?? "";
        if (code !== "" && indexOf("sdifoOc", code) >= 0) out += slice(rest, 0, p) + (code === "c" ? "" : text(args[at])), at++;
        else out += slice(rest, 0, p + 2);
        rest = slice(rest, p + 2);
      }
      out += rest;
    }
    for (; at < args.length && out.length < MAX_TEXT; at++) out += (at ? " " : "") + text(args[at]);
    return out;
  };
  let printed = 0;
  const wrapConsole = (method, share, level) => {
    const native = console[method];
    let replaced = null;
    let inside = false;
    const print = (self, args) => (printed++ < MAX_PRINTED ? apply(native, self, args) : undefined);
    const wrapped = (...args) => {
      // A replacement often calls the function it replaced, which is this one.
      if (inside) { try { print(console, args); } catch { /* ignored */ } return; }
      record(share, level, () => ({ message: line(args) }));
      inside = true;
      try { return replaced ? apply(replaced, console, args) : print(console, args); } finally { inside = false; }
    };
    // Assigning console.error replaces what the page sees printed, not what is recorded.
    defineProperty(console, method, {
      configurable: true, enumerable: true,
      get: () => wrapped,
      set: (value) => { replaced = typeof value === "function" && value !== wrapped ? value : null; },
    });
  };
  wrapConsole("error", "console", "console.error");
  wrapConsole("warn", "console", "console.warn");
  for (const method of ["log", "info", "debug"]) wrapConsole(method, "log", "console.log");

  // errors, failed files, blocked requests -------------------------------------------------------
  let dialogs = 0;
  let tooMany = null; // the error that ends a dialog loop
  // It is recorded where it is thrown: WebKit hides the text of errors thrown by an injected script.
  const recorded = (event) => tooMany && (event.error === tooMany || (dialogs > MAX_DIALOGS && event.message === "Script error."));
  const onError = (event) => recorded(event) || record("real", event.message === undefined ? "resource" : "error", () => {
    const target = targetOf(event);
    if (event.message === undefined) {
      const tag = tagOf(target);
      return {
        message: `Could not load ${tag === "link" ? "stylesheet" : tag}: ${attribute(target, "src") || attribute(target, "href") || "(no address)"}`,
        source: Str(target.currentSrc || target.src || target.href || ""),
      };
    }
    let message = text(event.message);
    if (indexOf(message, "Uncaught ") === 0) message = slice(message, 9);
    const full = event.error ? text(event.error) : "";
    return {
      message: indexOf(full, message) > 0 ? full : message, // some engines leave the error's name out
      source: Str(event.filename ?? ""), line: event.lineno,
    };
  });
  const onRejection = (event) => record("real", "rejection", () => ({ message: text(event.reason) }));
  const onViolation = (event) => record("real", "blocked", () => ({
    message: `${Str(event.effectiveDirective || event.violatedDirective)} ${Str(event.blockedURI)}`,
    source: Str(event.sourceFile ?? ""), line: event.lineNumber,
  }));

  // The tester lives in another JavaScript world and shares only the document. It asks with a
  // one-time name; the answer goes out synchronously under that name, as one string.
  const onAsk = (event) => {
    try {
      stop(event);
      const ask = detailOf(event); // 32 characters of nonce, a space, the first entry wanted
      const nonce = slice(ask, 0, 32);
      const since = +slice(ask, 33) || 0;
      let list = "";
      for (let i = since; i < size; i++) list += (i > since ? "," : "") + kept[i];
      dispatch(doc, new Custom(`vincennes-lab-answer-${nonce}`, {
        __proto__: null, detail: `{"next":${Str(size)},"dropped":${Str(dropped)},"entries":[${list}]}`,
      }));
    } catch { /* the tester reports that nobody answered */ }
  };
  const capture = { __proto__: null, capture: true };
  const attach = () => {
    listen(root, "error", onError, capture);
    listen(root, "unhandledrejection", onRejection, capture);
    listen(root, "securitypolicyviolation", onViolation, capture);
    listen(root, "vincennes-lab-ask", onAsk, capture);
  };
  attach();
  // document.open(), also when document.write() implies it, removes every listener.
  for (const method of ["open", "write", "writeln"]) {
    const owner = ownerOf(doc, method);
    const native = owner[method];
    owner[method] = function (...args) {
      if (method === "open" && args.length > 2) return root.open(args[0]); // the form that opens a window
      try { return apply(native, this, args); } finally { attach(); }
    };
  }

  // dialogs --------------------------------------------------------------------------------------
  // Left writable: a page may declare its own `function open()`. The original is gone either way.
  const replace = (target, key, value) => {
    const owner = ownerOf(target, key);
    if (owner) defineProperty(owner, key, { value, writable: true, configurable: true, enumerable: true });
  };
  const dialog = (name, answer) => (...args) => {
    record("dialog", "dialog", () => ({ message: `${name}: ${args.length ? text(args[0]) : ""}` }));
    // The one deliberate throw: nothing else ends `while (true) alert()`. Counted per turn.
    if (dialogs++ === 0) later(() => { dialogs = 0; }, 0);
    if (dialogs > MAX_DIALOGS) {
      if (!tooMany) {
        tooMany = new Err("This page keeps opening dialogs.");
        record("real", "error", () => ({ message: text(tooMany) }));
      }
      throw tooMany;
    }
    return answer(args);
  };
  replace(root, "alert", dialog("alert", () => undefined));
  replace(root, "confirm", dialog("confirm", () => true));
  replace(root, "prompt", dialog("prompt", (args) => (args[1] === undefined ? "" : Str(args[1]))));
  replace(root, "print", dialog("print", () => undefined));

  // ways out that the content policy does not cover ---------------------------------------------
  const refuse = (name, answer) => (address) => {
    record("real", "blocked", () => ({ message: `${name} ${text(address ?? "")}` }));
    return answer;
  };
  replace(root, "open", refuse("window.open", null));
  replace(navigator, "sendBeacon", refuse("sendBeacon", false));
  for (const name of ["RTCPeerConnection", "webkitRTCPeerConnection", "RTCDataChannel", "WebTransport"]) {
    replace(root, name, undefined);
  }
})();
