import { expect, test, type Page } from "@playwright/test";

async function openStudio(page: Page) {
  await page.goto("/");
  const welcome = page.locator(".modal-backdrop", { hasText: "Welcome to Loors" });
  await welcome.waitFor({ state: "visible", timeout: 5000 }).catch(() => undefined);
  if (await welcome.isVisible()) await welcome.getByRole("button").first().click();
  await page.getByRole("navigation").getByRole("button", { name: "New workflow" }).click();
  const dialog = page.getByRole("dialog", { name: "New workflow" });
  await dialog.getByText("Basic workflow").click();
  await expect(page.locator(".react-flow__node").first()).toBeVisible();
}

test("panel toggles live in the view header, not in the rail", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openStudio(page);
  const rail = page.getByRole("navigation", { name: "Main navigation" });
  await expect(rail.getByRole("button", { name: /panel/i })).toHaveCount(0);
  const palette = page.locator(".loors-sidebar");
  await expect(palette).toBeVisible();
  await page.getByRole("button", { name: "Hide left panel" }).click();
  await expect(palette).toHaveCount(0);
  await page.getByRole("button", { name: "Show left panel" }).click();
  await expect(palette).toBeVisible();
  const right = page.locator(".loors-right-panel");
  await page.getByRole("button", { name: "Hide right panel" }).click();
  await expect(right).toBeHidden();
});

test("the library opens existing workflows and + starts a new one", async ({ page }) => {
  const path = "/workflows/previous-workflow.loors.json";
  await page.route("**/api/rpc/list_saved_workflows", (route) =>
    route.fulfill({ json: { ok: true, data: [{ name: "previous-workflow", path }] } }),
  );
  await page.route("**/api/rpc/load_workflow_from_library", (route) =>
    route.fulfill({ json: { ok: true, data: JSON.stringify({ schemaVersion: 1, name: "Previous workflow", nodes: [], edges: [] }) } }),
  );
  await openStudio(page);
  const rail = page.getByRole("navigation", { name: "Main navigation" });
  await rail.getByRole("button", { name: "Agent" }).click();
  await rail.getByRole("button", { name: "Workflows" }).click();
  const library = page.getByRole("dialog", { name: "Workflow library" });
  await expect(library.getByRole("region", { name: "Open workflows" })).toBeVisible();
  const saved = library.getByRole("region", { name: "Saved workflows" });
  await expect(saved.getByText("previous-workflow", { exact: true })).toBeVisible();
  await saved.getByRole("button", { name: "Open", exact: true }).click();
  await expect(library).toBeHidden();
  const tabs = page.locator(".harness-tabs-scroll");
  await expect(tabs.getByRole("tab", { selected: true })).toContainText("Previous workflow");

  await rail.getByRole("button", { name: "New workflow" }).click();
  const launcher = page.getByRole("dialog", { name: "New workflow" });
  await expect(launcher).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(launcher).toBeHidden();
  await expect(tabs.getByRole("tab", { selected: true })).toContainText("Previous workflow");

  await rail.getByRole("button", { name: "Agent" }).click();
  await page.keyboard.press("Control+2");
  await library.getByRole("region", { name: "Open workflows" })
    .locator(".installed-item", { hasText: "Previous workflow" }).getByRole("button", { name: "Open" }).click();
  await expect(tabs.getByRole("tab", { selected: true })).toContainText("Previous workflow");
});

test("in a narrow window the palette floats over the canvas and keeps the header reachable", async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 700 });
  await openStudio(page);
  const palette = page.locator(".loors-sidebar");
  await expect(palette).toHaveCount(0);
  const canvasBefore = (await page.locator(".loors-canvas").boundingBox())!.width;
  await page.getByRole("button", { name: "Show left panel" }).click();
  await expect(palette).toBeVisible();
  const canvasAfter = (await page.locator(".loors-canvas").boundingBox())!.width;
  expect(canvasAfter).toBe(canvasBefore);
  const toggle = await page.getByRole("button", { name: "Hide left panel" }).boundingBox();
  const sidebar = await palette.boundingBox();
  expect(toggle!.y + toggle!.height).toBeLessThanOrEqual(sidebar!.y + 1);
  await page.getByRole("button", { name: "Hide left panel" }).click();
  await expect(palette).toHaveCount(0);
});

test("the Agent inspector folds Tools, Resources and Advanced", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openStudio(page);
  await page.locator(".react-flow__node", { hasText: "Agent Node" }).first().click();
  for (const name of ["Tools", "Resources", "Advanced"]) {
    const group = page.locator(".insp-group", { hasText: name }).first();
    await expect(group).toBeVisible();
    expect(await group.evaluate((el) => (el as HTMLDetailsElement).open)).toBe(false);
  }
  await page.locator(".insp-group summary", { hasText: "Tools" }).click();
  await expect(page.getByRole("button", { name: "read_file" })).toBeVisible();
});

test("the local-model chip only shows when a model is in memory", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/");
  await expect(page.locator(".model-chip")).toHaveCount(0);
});

test("menus that open from the composer stay inside the window", async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 700 });
  await openStudio(page);
  await page.getByRole("tab", { name: /Designer/ }).click();
  await page.getByRole("button", { name: /Reasoning effort/ }).click();
  const menu = page.locator(".effort-popover");
  await expect(menu).toBeVisible();
  const box = await menu.boundingBox();
  expect(box).not.toBeNull();
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(1100);
});

test("right-click opens context menus on nodes, empty canvas and tabs", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openStudio(page);
  const nodes = page.locator(".react-flow__node");
  const before = await nodes.count();

  // Node: duplicate it from the menu.
  await nodes.first().click({ button: "right" });
  const menu = page.getByRole("menu").filter({ has: page.getByRole("menuitem", { name: "Duplicate" }) });
  await expect(menu).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: "Delete node" })).toBeVisible();
  await menu.getByRole("menuitem", { name: "Duplicate" }).click();
  await expect(menu).toHaveCount(0);
  await expect(nodes).toHaveCount(before + 1);

  // Empty canvas: arrange / add node. Esc closes without acting.
  await page.locator(".react-flow__pane").click({ button: "right", position: { x: 40, y: 560 } });
  await expect(page.getByRole("menuitem", { name: "Add node here…" })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: "Arrange" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menuitem", { name: "Arrange" })).toHaveCount(0);
  await expect(nodes).toHaveCount(before + 1);

  // Tab: rename starts editing the title.
  await page.locator(".harness-tab").first().click({ button: "right" });
  await page.getByRole("menuitem", { name: "Rename" }).click();
  await expect(page.locator(".harness-tab-rename")).toBeVisible();
});
