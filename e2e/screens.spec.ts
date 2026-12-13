import { test, type Page } from "@playwright/test";

/**
 * Visual QA: photographs every main screen at three widths in both themes, so a layout or CSS
 * change can be compared by eye (or with an image diff) against the previous run.
 *
 * Opt-in, because it writes images instead of asserting:
 *   SCREENS=1 PW_CHANNEL=msedge npx playwright test -c e2e/playwright.config.mjs e2e/screens.spec.ts
 * Output goes to test-results/screens/<theme>-<width>/<screen>.png (git-ignored).
 * The UI runs without a backend, so screens show their empty states.
 */
const WIDTHS = [1100, 1440, 1920];
const THEMES = ["dark", "light"] as const;

test.skip(!process.env.SCREENS, "set SCREENS=1 to capture the visual QA screenshots");

async function prepare(page: Page, theme: string) {
  await page.addInitScript((t) => window.localStorage.setItem("loors_theme", t), theme);
  await page.goto("/");
  const welcome = page.locator(".modal-backdrop", { hasText: "Welcome to Loors" });
  await welcome.waitFor({ state: "visible", timeout: 4000 }).catch(() => undefined);
  if (await welcome.isVisible()) await welcome.getByRole("button").first().click();
  await page.waitForTimeout(400);
}

async function shot(page: Page, theme: string, width: number, name: string) {
  await page.waitForTimeout(250);
  await page.screenshot({ path: `test-results/screens/${theme}-${width}/${name}.png` });
}

for (const theme of THEMES) {
  for (const width of WIDTHS) {
    test(`screens ${theme} ${width}px`, async ({ page }) => {
      test.setTimeout(90_000);
      await page.setViewportSize({ width, height: Math.round(width * 0.58) });
      await prepare(page, theme);
      const nav = page.getByRole("navigation", { name: "Main navigation" });

      // Agent mode
      await page.getByRole("tab", { name: "Agent" }).click();
      await shot(page, theme, width, "01-agent-empty");

      // Studio: new-workflow dialog, then a basic workflow with the Agent node selected
      await page.getByRole("tab", { name: "Workflows" }).click();
      const dialog = page.getByRole("dialog", { name: "New workflow" });
      if (await dialog.isVisible().catch(() => false)) {
        await shot(page, theme, width, "02-studio-new-workflow");
        await dialog.getByText("Basic workflow").click();
      } else {
        await page.getByRole("button", { name: "New or open" }).click();
        await page.getByRole("menuitem", { name: /New workflow/ }).click();
        await page.getByText("Basic workflow").click();
      }
      await page.waitForTimeout(500);
      await shot(page, theme, width, "03-studio-workflow");
      await page.locator(".react-flow__node", { hasText: "Agent Node" }).first().click();
      await shot(page, theme, width, "04-studio-inspector-agent");
      const left = page.getByRole("button", { name: /^(Show|Hide) left panel$/ });
      if ((await left.getAttribute("aria-pressed")) !== "true") await left.click();
      await shot(page, theme, width, "05-studio-palette-open");
      await page.getByRole("tab", { name: /Designer/ }).click();
      await shot(page, theme, width, "06-studio-architect");
      await page.getByRole("button", { name: "New or open" }).click();
      await shot(page, theme, width, "07-studio-tab-menu");
      await page.keyboard.press("Escape");

      // Settings tabs and the models dialog
      await nav.getByRole("button", { name: "Settings" }).click();
      for (const [i, tab] of ["General & Language", "Local models", "Providers", "Local engine", "MCP Servers", "Updates"].entries()) {
        await page.getByRole("tab", { name: tab }).click();
        await shot(page, theme, width, `${String(8 + i).padStart(2, "0")}-settings-${tab.toLowerCase().replace(/[^a-z]+/g, "-")}`);
      }
      await page.keyboard.press("Escape");
    });
  }
}
