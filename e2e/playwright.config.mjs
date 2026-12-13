import { defineConfig } from "@playwright/test";

// The UI is exercised against the Vite dev server with no backend: every `invoke` falls back
// to HTTP and fails, so these tests check that the screens render and stay usable, not what
// the backend answers. Set PW_CHANNEL (for example `msedge` or `chrome`) to use an installed
// browser instead of Playwright's own download.
export default defineConfig({
  testDir: ".",
  outputDir: "../test-results",
  timeout: 30_000,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI ? [["list"], ["html", { open: "never", outputFolder: "playwright-report" }]] : "list",
  use: {
    baseURL: "http://localhost:1420",
    channel: process.env.PW_CHANNEL || undefined,
    trace: "retain-on-failure",
  },
  webServer: {
    command: "npm run dev",
    cwd: "..",
    url: "http://localhost:1420",
    reuseExistingServer: !process.env.CI,
    timeout: 60_000,
  },
});
