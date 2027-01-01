import { expect, test, type Page } from "@playwright/test";
import { novelist } from "../src/templates/novelist";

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

test("hovering palette nodes shows Loors hints without moving the workflow canvas", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openStudio(page);
  const tiles = page.locator(".loors-sidebar .palette-tile");
  const canvas = page.locator(".loors-canvas");
  const viewport = canvas.locator(".react-flow__viewport");
  const before = await canvas.boundingBox();
  const transform = await viewport.evaluate((el) => getComputedStyle(el).transform);

  const first = tiles.nth(0);
  await expect(first).not.toHaveAttribute("title", /.+/);
  await first.hover();
  await expect(first).toHaveCSS("transition-duration", "0s");
  const hint = page.getByRole("tooltip");
  await expect(hint).toBeVisible();
  const firstHint = await hint.innerText();

  await tiles.nth(1).hover();
  await expect(hint).toBeVisible();
  await expect(hint).not.toHaveText(firstHint);
  expect(await canvas.boundingBox()).toEqual(before);
  await expect(viewport).toHaveCSS("transform", transform);
  await page.getByPlaceholder("Search node…").hover();
  await expect(hint).toBeHidden();
});

test("the workflow designer omits the skill and tool-count line", async ({ page }) => {
  await page.route("**/api/rpc/get_architect_skill_info", (route) =>
    route.fulfill({ json: { ok: true, data: { name: "architect-loors", source: "local", path: "/tmp/skill.md" } } }),
  );
  await openStudio(page);
  await page.getByRole("tab", { name: "Workflow Designer" }).click();
  const drawer = page.locator(".architect-drawer");
  await expect(drawer).toBeVisible();
  await expect(drawer.getByText(/architect-loors|read-only tools/)).toHaveCount(0);
});

test("the novelist shows opening feedback and draws its canvas in batches", async ({ page }) => {
  await openStudio(page);
  const rail = page.getByRole("navigation", { name: "Main navigation" });
  await rail.getByRole("button", { name: "New workflow" }).click();
  const seen = await page.evaluateHandle(() => {
    const counts: number[] = [];
    let loadingBeforeDrawing = false;
    const observer = new MutationObserver(() => {
      const count = document.querySelectorAll(".loors-canvas .react-flow__node").length;
      if (count <= 4) loadingBeforeDrawing ||= Boolean(document.querySelector(".workflow-opening-status"));
      if (counts[counts.length - 1] !== count) counts.push(count);
    });
    observer.observe(document.body, { childList: true, subtree: true });
    return { counts, get loadingBeforeDrawing() { return loadingBeforeDrawing; }, stop: () => observer.disconnect() };
  });

  await page.getByRole("dialog", { name: "New workflow" }).getByRole("button", { name: /Professional novelist/ }).click();
  await expect(page.getByRole("group", { name: "Workflow editor" }).getByRole("button", { name: /^novelist/ })).toBeVisible();
  await expect(page.locator(".loors-canvas .react-flow__node")).toHaveCount(novelist.nodes.length);
  await expect(page.getByText("Opening workflow…")).toHaveCount(0);
  const observation = await seen.evaluate(({ counts, loadingBeforeDrawing, stop }) => {
    stop();
    return { counts, loadingBeforeDrawing };
  });
  expect(observation.loadingBeforeDrawing).toBe(true);
  expect(observation.counts.some((count) => count > 4 && count < novelist.nodes.length)).toBe(true);
});

test("incomplete workflows keep the Run button and open setup when pressed", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openStudio(page);
  await page.getByRole("button", { name: "Hide right panel" }).click();
  const run = page.getByRole("button", { name: "Run", exact: true });
  await expect(run).toBeVisible();
  await expect(page.getByText(/\d+ steps? left/)).toHaveCount(0);
  await run.click();
  await expect(page.getByRole("textbox", { name: "What should the agent do?" })).toBeVisible();
});

test("the host context menu is suppressed on the rail, in dialogs and on selected text", async ({ page }) => {
  await openStudio(page);
  const rail = page.getByRole("navigation", { name: "Main navigation" });
  const agent = rail.getByRole("button", { name: "Agent", exact: true });
  await expect(agent).toBeVisible();
  expect(await agent.evaluate((el) =>
    el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })),
  )).toBe(false);

  await rail.getByRole("button", { name: "New workflow" }).click();
  const dialog = page.getByRole("dialog", { name: "New workflow" });
  const heading = dialog.getByRole("heading", { name: "New workflow" });
  expect(await heading.evaluate((el) => {
    const range = document.createRange();
    range.selectNodeContents(el);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    return el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  })).toBe(false);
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
  const header = page.getByRole("group", { name: "Workflow editor" });
  await expect(header.getByRole("button", { name: "Previous workflow" })).toBeVisible();
  await expect(header.getByRole("tab")).toHaveCount(0);
  const libraryButton = rail.getByRole("button", { name: "Workflows" });
  await expect(libraryButton).toHaveText("Flows");
  expect(await libraryButton.locator(".app-rail-label").evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);

  await rail.getByRole("button", { name: "New workflow" }).click();
  const launcher = page.getByRole("dialog", { name: "New workflow" });
  await expect(launcher).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(launcher).toBeHidden();
  await expect(header.getByRole("button", { name: "Previous workflow" })).toBeVisible();

  await rail.getByRole("button", { name: "Agent" }).click();
  await page.keyboard.press("Control+2");
  await library.getByRole("region", { name: "Open workflows" })
    .locator(".installed-item", { hasText: "Previous workflow" }).getByRole("button", { name: "Open" }).click();
  await expect(header.getByRole("button", { name: "Previous workflow" })).toBeVisible();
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

test("right-click opens context menus on nodes, empty canvas and the active workflow", async ({ page }) => {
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

  // The workflow title opens its document actions.
  await page.locator(".workflow-title-button").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Rename" }).click();
  const title = page.getByRole("textbox", { name: "Workflow name" });
  await expect(title).toBeVisible();
  await title.fill("Renamed workflow");
  await title.press("Enter");
  await expect(page.getByRole("button", { name: "Renamed workflow" })).toBeVisible();
});
