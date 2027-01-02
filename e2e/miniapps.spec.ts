import { expect, test } from "@playwright/test";

test("pins the workflow and publishes a chat and two views of the same JSON output", async ({ page }) => {
  const path = "/workflows/observations.loors.json";
  const graph = {
    schemaVersion: 1,
    name: "observations",
    nodes: [
      { id: "in", position: { x: 0, y: 0 }, data: { kind: "task_input", title: "Start", config: { workspace: "/tmp", prompt: "Record an observation" } } },
      { id: "reply", position: { x: 180, y: 0 }, data: { kind: "output", title: "Reply", config: {} } },
      { id: "places", position: { x: 180, y: 160 }, data: { kind: "output", title: "Places", config: {} } },
    ],
    edges: [{ id: "edge", source: "in", sourceHandle: "exec", target: "reply" }],
  };
  let savedGraph: typeof graph | undefined;
  let app: { id: string; design: { outputs: { id: string; nodeId: string }[] } } | undefined;
  let scheduledOutput = false;
  await page.addInitScript(() => localStorage.setItem("loors_active_model_path", "/tmp/ui-model.gguf"));
  await page.route("**/api/rpc/*", async (route) => {
    let data: unknown;
    const args = route.request().postDataJSON();
    switch (route.request().url().split("/").pop()) {
      case "list_saved_workflows": data = [{ path, name: graph.name }]; break;
      case "load_workflow_from_library": data = JSON.stringify(savedGraph ?? graph); break;
      case "save_workflow_to_library": savedGraph = JSON.parse(args.content); data = path; break;
      case "scan_local_models": data = [{ path: "/tmp/design.gguf", name: "Design model" }]; break;
      case "list_miniapps": data = app ? [app] : []; break;
      case "save_miniapp": app = args.app; data = null; break;
      case "generate_miniapp_design": data = { ...args.context.current, name: "Field journal" }; break;
      case "list_miniapp_outputs": {
        if (!app) { data = []; break; }
        const outputs = [
          { seq: 1, port: app.design.outputs[0].id, value: "First message" },
          { seq: 2, port: app.design.outputs[1].id, value: { places: [{ name: "Bilbao", latitude: 43.26, longitude: -2.93 }] } },
        ];
        if (scheduledOutput) outputs.push({ seq: 3, port: app.design.outputs[0].id, value: "Scheduled check-in" });
        data = outputs.filter(({ seq }) => seq > args.afterSeq);
        break;
      }
      case "start_workflow": data = "miniapp-run-1"; break;
      default: await route.fallback(); return;
    }
    await route.fulfill({ json: { ok: true, data } });
  });

  await page.goto("/");
  const welcome = page.locator(".modal-backdrop", { hasText: "Welcome to Loors" });
  await welcome.waitFor({ state: "visible", timeout: 5000 }).catch(() => undefined);
  if (await welcome.isVisible()) await welcome.getByRole("button").first().click();
  const rail = page.getByRole("navigation", { name: "Main navigation" });
  await rail.getByRole("button", { name: "Workflows" }).click();
  const library = page.getByRole("dialog", { name: "Workflow library" });
  await library.getByRole("button", { name: "Pin observations" }).click();
  await expect(library.getByRole("button", { name: "Pin observations" })).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("Escape");
  await rail.getByRole("group", { name: "Pinned workflows" }).getByRole("button", { name: "Open observations" }).click();
  const views = page.getByRole("group", { name: "Editor views" });
  await views.getByRole("button", { name: "Interface", exact: true }).click();

  const designer = page.getByRole("region", { name: "Interface designer" });
  const canvas = designer.getByRole("region", { name: "Interface canvas" });
  const palette = page.getByRole("complementary", { name: "Components" });
  const settings = page.getByRole("region", { name: "Component settings" });
  await page.getByRole("button", { name: "Icon", exact: true }).click();
  await page.getByRole("group", { name: "Choose an icon" }).getByRole("button", { name: "Book" }).click();
  await expect(canvas.getByText("Choose a component to start designing your application.")).toBeVisible();
  await page.getByRole("button", { name: "Add output" }).click();
  await page.getByRole("button", { name: "Add output" }).click();
  await page.getByLabel("Format").nth(1).selectOption("json");
  await page.getByLabel("Value template").nth(1).fill("{{db_result}}");
  for (const kind of ["Chat", "List", "Map"]) await palette.getByRole("button", { name: kind, exact: true }).click();
  const chat = canvas.getByRole("button", { name: "Chat", exact: true });
  const list = canvas.getByRole("button", { name: "List", exact: true });
  const map = canvas.getByRole("button", { name: "Map", exact: true });
  await chat.click();
  await settings.getByLabel("Send to input").selectOption({ label: "Start" });
  await settings.getByLabel("Show output").selectOption({ label: "Reply" });
  await list.click();
  await settings.getByLabel("Show output").selectOption({ label: "Places" });
  await settings.getByLabel("Display field").fill("name");
  await settings.getByLabel("Data path").fill("places");
  await palette.getByRole("button", { name: "Table", exact: true }).click();
  await settings.getByLabel("Show output").selectOption({ label: "Places" });
  await expect(canvas.locator(".miniapp-table")).toBeVisible();
  await settings.getByRole("button", { name: "Remove component" }).click();
  await palette.getByRole("button", { name: "Form", exact: true }).click();
  await settings.getByLabel("Send to input").selectOption({ label: "Start" });
  await expect(canvas.locator(".miniapp-form")).toBeVisible();
  await settings.getByRole("button", { name: "Remove component" }).click();
  await palette.getByRole("button", { name: "Metric", exact: true }).click();
  await expect(canvas.locator(".miniapp-metric")).toContainText("128");
  await settings.getByRole("button", { name: "Remove component" }).click();
  await expect(canvas.locator(".miniapp-chat-turn")).toHaveCount(2);
  await expect(canvas.locator(".miniapp-chat-composer")).toBeVisible();
  await map.click();
  await settings.getByLabel("Show output").selectOption({ label: "Places" });
  await settings.getByLabel("Display field").fill("name");
  await settings.getByLabel("Data path").fill("places");
  await designer.getByRole("button", { name: "Fit to view" }).click();
  await chat.scrollIntoViewIfNeeded();
  const chatBounds = await chat.boundingBox();
  if (!chatBounds) throw new Error("Chat widget is not visible");
  await page.mouse.move(chatBounds.x + chatBounds.width / 2, chatBounds.y + chatBounds.height / 2);
  await page.mouse.down();
  await page.mouse.move(chatBounds.x + chatBounds.width / 2 + 20, chatBounds.y + chatBounds.height / 2 + 25, { steps: 5 });
  await page.mouse.up();
  await expect(canvas.locator(".miniapp-layout-free")).toBeVisible();
  const resize = canvas.locator(".miniapp-resize-s");
  await resize.scrollIntoViewIfNeeded();
  const resizeBounds = await resize.boundingBox();
  if (!resizeBounds) throw new Error("Resize handle is not visible");
  const originalHeight = (await canvas.locator(".miniapp-widget-selected").boundingBox())?.height;
  const edgeX = resizeBounds.x + resizeBounds.width / 4;
  await page.mouse.move(edgeX, resizeBounds.y + 3);
  await page.mouse.down();
  await page.mouse.move(edgeX, resizeBounds.y + 23, { steps: 4 });
  await page.mouse.up();
  expect((await canvas.locator(".miniapp-widget-selected").boundingBox())?.height).toBeGreaterThan(originalHeight ?? 0);
  const screen = canvas.locator(".interface-screen, .miniapp-published-canvas");
  const editorWidth = (await screen.boundingBox())?.width;
  await page.getByRole("button", { name: "Preview", exact: true }).click();
  expect((await screen.boundingBox())?.width).toBeGreaterThan(editorWidth ?? 0);
  await canvas.getByRole("textbox", { name: "Message", exact: true }).fill("Preview message");
  await canvas.getByRole("button", { name: "Send message" }).click();
  await expect(canvas.getByText("Preview message", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Preview", exact: true }).click();
  await views.getByRole("button", { name: "Workflow", exact: true }).click();
  await expect(designer).toBeHidden();
  await views.getByRole("button", { name: "Interface", exact: true }).click();
  await expect(canvas.locator(".miniapp-widget-handle")).toHaveText(["Chat", "List", "Map"]);
  await page.reload();
  await rail.getByRole("group", { name: "Pinned workflows" }).getByRole("button", { name: "Open observations" }).click();
  await views.getByRole("button", { name: "Interface", exact: true }).click();
  await expect(canvas.locator(".miniapp-widget-handle")).toHaveText(["Chat", "List", "Map"]);
  await page.getByRole("tab", { name: "Interface designer" }).click();
  const architect = page.getByRole("complementary", { name: "Connections" }).locator(".architect-drawer");
  const panelWidth = (await architect.boundingBox())?.width;
  await architect.locator(".designer-model-picker > button").click();
  expect((await architect.boundingBox())?.width).toBe(panelWidth);
  await architect.locator(".model-pop-row").first().click();
  await architect.getByRole("button", { name: /Reasoning effort/ }).click();
  expect((await architect.boundingBox())?.width).toBe(panelWidth);
  await architect.getByRole("menuitem", { name: /High/ }).click();
  await architect.getByLabel("What should the interface do?").fill("Call this Field journal and keep the connections.");
  const generation = page.waitForRequest("**/api/rpc/generate_miniapp_design");
  await architect.getByRole("button", { name: "Generate design" }).click();
  const generationArgs = (await generation).postDataJSON();
  expect(generationArgs.modelPath).toBe("/tmp/design.gguf");
  expect(generationArgs.reasoningEffort).toBe("high");
  expect(generationArgs.context.entries).toEqual([{ id: "in", title: "Start", kind: "task_input" }]);
  await expect(page.getByLabel("Application name")).toHaveValue("Field journal");
  await page.getByRole("tab", { name: "Inspector", exact: true }).click();
  await canvas.getByRole("button", { name: "Chat", exact: true }).click();
  await designer.getByRole("button", { name: "Fit to view" }).click();
  for (const label of ["List", "Map"]) {
    await canvas.getByRole("button", { name: label, exact: true }).press("Enter");
    await settings.getByRole("textbox", { name: /View group/ }).fill("Observations");
  }
  expect(app).toBeUndefined();
  await page.getByRole("button", { name: "Publish application" }).click();
  await expect(page.getByRole("region", { name: "Field journal" })).toBeVisible();
  const shortcut = rail.getByRole("group", { name: "Applications" }).getByRole("button", { name: "Open Field journal" });
  await expect(shortcut).toBeVisible();
  await expect(shortcut.locator(".lucide-book-open")).toHaveCount(1);
  expect(savedGraph?.nodes.find(({ id }) => id === "places")?.data.config).toHaveProperty("miniAppOutput.format", "json");
  await shortcut.click();
  const runtime = page.getByRole("region", { name: "Field journal" });
  await expect(page.getByRole("region", { name: "Interface designer" })).toBeHidden();
  await expect(runtime.getByRole("button", { name: "Edit interface" })).toHaveCount(0);
  await expect(runtime.getByText("First message", { exact: true })).toBeVisible();
  await expect(runtime.getByRole("listitem", { name: "" })).toContainText("Bilbao");
  const outputViews = runtime.getByRole("group", { name: "Observations" });
  await expect(outputViews.getByRole("button", { name: "List" })).toHaveAttribute("aria-pressed", "true");
  await outputViews.getByRole("button", { name: "Map" }).click();
  await expect(runtime.getByRole("group", { name: "Coordinate grid" }).getByRole("button", { name: "Bilbao" })).toBeVisible();
  await rail.getByRole("button", { name: "Workflows" }).click();
  await page.getByRole("dialog", { name: "Workflow library" }).waitFor();
  await page.keyboard.press("Escape");
  await shortcut.click();
  scheduledOutput = true;
  await shortcut.click();
  await expect(runtime.getByText("Scheduled check-in", { exact: true })).toBeVisible();
  await runtime.getByRole("textbox", { name: "Message", exact: true }).fill("New observation");
  const started = page.waitForRequest("**/api/rpc/start_workflow");
  await runtime.getByRole("button", { name: "Send message" }).click();
  const run = (await started).postDataJSON();
  expect(run).toMatchObject({ startNodeId: "in", freshStart: true });
  expect(run.graph.nodes[0].data.config.prompt).toBe("Record an observation\n\nNew observation");
  await rail.getByRole("button", { name: "Workflows" }).click();
  await page.keyboard.press("Escape");
  await views.getByRole("button", { name: "Interface", exact: true }).click();
  await page.getByRole("button", { name: "Remove from sidebar" }).click();
  await expect(runtime).toBeHidden();
  await expect(shortcut).toHaveCount(0);
});
