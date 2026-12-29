import { defineConfig } from "@playwright/test";

export default defineConfig({
  testMatch: "browser.spec.mjs",
  timeout: 40_000,
  fullyParallel: true,
  reporter: "list",
  // WebKit first: it is the engine the app uses.
  projects: ["webkit", "chromium"].map((browserName) => ({ name: browserName, use: { browserName } })),
});
