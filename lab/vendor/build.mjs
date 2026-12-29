// Rebuilds the bundled libraries: npm ci --ignore-scripts && npm run build
import { build, transform } from "esbuild";
import { createRequire } from "node:module";
import { readFileSync, writeFileSync, readdirSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

process.env.NODE_ENV = "production";
const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(import.meta.url);
// Everything the page's import map resolves. These stay bare so that one React is shared.
const SHARED = ["react", "react-dom", "react-dom/client", "react/jsx-runtime"];
const packages = new Set();

const plugin = (self) => ({
  name: "shared",
  setup(b) {
    b.onResolve({ filter: /^react(-dom)?(\/(client|jsx-runtime))?$/ }, ({ path, kind, namespace }) => {
      if (path === self) return;
      // CommonJS callers use require(), which a browser lacks; hand them the shared module.
      if (kind === "require-call") return { path, namespace: "shared" };
      return { path, external: true, sideEffects: namespace === "shared" };
    });
    b.onLoad({ filter: /.*/, namespace: "shared" }, ({ path }) => ({
      contents: `import * as shared from ${JSON.stringify(path)}; module.exports = shared;`,
    }));
  },
});

const isName = (k) => /^[A-Za-z_$][\w$]*$/.test(k) && k !== "default";
const named = (id) => `export const {${Object.keys(require(id)).filter(isName).join(",")}} = lib;`;
const fromCjs = (id) => `import lib from ${JSON.stringify(id)}; export default lib; ${named(id)}`;

const entries = {
  "react.js": ["react", fromCjs("react")],
  "react-dom.js": ["react-dom", fromCjs("react-dom")],
  "react-dom-client.js": ["react-dom/client", fromCjs("react-dom/client")],
  // The import map points react/jsx-dev-runtime here too, so jsxDEV has to exist.
  "react-jsx-runtime.js": ["react/jsx-runtime", `${fromCjs("react/jsx-runtime")}
    export const jsxDEV = (type, props, key, isStatic) => (isStatic ? jsxs : jsx)(type, props, key);`],
  "lucide-react.js": [null, `export * from "lucide-react";`],
  "recharts.js": [null, `export * from "recharts";`],
};

for (const [file, [self, contents]] of Object.entries(entries)) {
  const result = await build({
    stdin: { contents, resolveDir: here, loader: "js" },
    outfile: join(here, file),
    bundle: true, minify: true, format: "esm", platform: "browser", target: "safari16.4",
    define: { "process.env.NODE_ENV": '"production"' },
    legalComments: "none", metafile: true, plugins: [plugin(self)], logLevel: "warning",
    banner: { js: "/* Third-party code, licences in lab/vendor/LICENSES.md */" },
  });
  for (const input of Object.keys(result.metafile.inputs)) {
    const found = input.match(/.*node_modules\/((?:@[^/]+\/)?[^/]+)/);
    if (found) packages.add(found[1]);
  }
}

const shim = await transform(readFileSync(join(here, "tailwind-shim.js"), "utf8"), { minify: true, target: "safari16.4" });
const tailwind = readFileSync(join(here, "node_modules/@tailwindcss/browser/dist/index.global.js"), "utf8");
writeFileSync(join(here, "tailwind.js"), `/* Third-party code, licences in lab/vendor/LICENSES.md */\n${shim.code}${tailwind}`);
packages.add("@tailwindcss/browser");

const licences = [...packages].sort().map((name) => {
  const dir = join(here, "node_modules", name);
  const { version, license } = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  const file = readdirSync(dir).find((f) => /^licen[cs]e(\.|$)/i.test(f));
  const extra = join(here, "licences", `${name.replace("/", "__")}.txt`);
  const text = file ? readFileSync(join(dir, file), "utf8") : existsSync(extra) ? readFileSync(extra, "utf8") : null;
  if (!text) throw new Error(`No licence text for ${name}`);
  return `## ${name} ${version} (${license})\n\n\`\`\`\`text\n${text.trim()}\n\`\`\`\`\n`;
});
writeFileSync(join(here, "LICENSES.md"), `# Licences of the bundled libraries\n\nWritten by build.mjs from the installed packages.\n\n${licences.join("\n")}`);
