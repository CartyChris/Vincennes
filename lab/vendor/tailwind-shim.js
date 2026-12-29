// Tailwind 4's browser build has no `tailwind` global. Pages written for the version 3 CDN
// assign `tailwind.config = {...}`; this keeps that working for colours, fonts and dark mode.
(() => {
  const clean = (v) => String(v).replace(/[;{}<>]/g, "");
  const name = (k) => String(k).replace(/[^\w-]/g, "");
  let config = {};
  let style;
  const apply = () => {
    const theme = config?.theme ?? {};
    let css = "";
    const colors = (set, prefix) => {
      for (const [k, v] of Object.entries(set ?? {})) {
        const key = k === "DEFAULT" ? prefix : `${prefix}-${name(k)}`;
        if (typeof v === "string") css += `${key}:${clean(v)};`;
        else if (v && typeof v === "object") colors(v, key);
      }
    };
    colors(theme.colors, "--color");
    colors(theme.extend?.colors, "--color");
    for (const [k, v] of Object.entries({ ...theme.fontFamily, ...theme.extend?.fontFamily })) {
      css += `--font-${name(k)}:${clean([v].flat(2).filter((f) => typeof f === "string").join(","))};`;
    }
    if (css) css = `@theme inline{${css}}`;
    if ([config?.darkMode].flat()[0] === "class") css += "@custom-variant dark (&:where(.dark,.dark *));";
    if (!css && !style) return;
    if (!style) {
      style = document.createElement("style");
      style.type = "text/tailwindcss";
      document.head.append(style);
    }
    style.textContent = css;
  };
  const before = globalThis.tailwind?.config;
  globalThis.tailwind = {
    get config() { return config; },
    set config(value) { config = value ?? {}; try { apply(); } catch (e) { console.warn("Tailwind configuration was not applied:", e); } },
  };
  if (before) globalThis.tailwind.config = before;
})();
