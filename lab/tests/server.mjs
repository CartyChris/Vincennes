// Stands in for core/vincennes-core/src/labserve.rs: same policy, import map and vendored paths.
import { createServer } from "node:http";
import { existsSync, readFileSync } from "node:fs";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
export const rust = read("../../core/vincennes-core/src/labserve.rs");
const own = "'self' vincennes-lab: data: blob:";
export const CSP = [
  "default-src 'none'", `script-src ${own} 'unsafe-inline' 'unsafe-eval'`, `style-src ${own} 'unsafe-inline'`, `font-src ${own}`, `img-src ${own}`,
  `media-src ${own}`, `connect-src ${own}`, `worker-src ${own}`, `frame-src ${own}`, "object-src 'none'",
  "base-uri 'self' vincennes-lab:", "form-action 'self' vincennes-lab:",
].join("; ");
export const IMPORT_MAP = /const IMPORT_MAP: &str = r#"(.*?)"#;/s.exec(rust)[1];
export const VENDORED = [.../vendored!\[([^\]]*)\]/.exec(rust)[1].matchAll(/"([\w-]+\.js)"/g)].map((m) => m[1]);
export const collector = read("../collector.js");
export const tester = read("../tester.js");

/** Serves `pages[name]` at `/name/` and extra files by path. Returns the origin and a stop function. */
export const serve = async (pages, files = {}, policy = CSP) => {
  const server = createServer((request, response) => {
    const path = new URL(request.url, "http://x").pathname;
    const send = (status, type, body) => { response.writeHead(status, { "content-type": type, "content-security-policy": policy }); response.end(body); };
    const name = /^\/(\w+)\/$/.exec(path)?.[1];
    if (name && pages[name]) return send(200, "text/html", pages[name].replace(/<head[^>]*>|$/, `$&<meta http-equiv="Content-Security-Policy" content="${policy}">`));
    const vendored = /^\/__vincennes\/([\w-]+\.js)$/.exec(path)?.[1];
    if (VENDORED.includes(vendored) && existsSync(new URL(`../vendor/${vendored}`, import.meta.url))) return send(200, "text/javascript", read(`../vendor/${vendored}`));
    if (files[path]) return send(200, "text/javascript", files[path]);
    send(404, "text/plain", "Not in this artifact");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return { origin: `http://127.0.0.1:${server.address().port}`, stop: () => { server.closeAllConnections(); server.close(); } };
};
