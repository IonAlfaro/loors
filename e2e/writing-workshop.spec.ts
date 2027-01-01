import { expect, test } from "@playwright/test";

test("publishes the writing workshop chat and sends an author turn", async ({ page }) => {
  let app: { id: string; design: { outputs: { id: string }[] } } | undefined;
  await page.addInitScript(() => localStorage.setItem("loors_active_model_path", "/tmp/model.gguf"));
  await page.route("**/api/rpc/*", async (route) => {
    const args = route.request().postDataJSON();
    let data: unknown;
    switch (route.request().url().split("/").pop()) {
      case "list_saved_workflows": data = []; break;
      case "list_miniapps": data = app ? [app] : []; break;
      case "save_miniapp": app = args.app; data = null; break;
      case "save_workflow_to_library": data = "/workflows/taller.loors.json"; break;
      case "pick_folder": data = "/tmp/writing-workshop"; break;
      case "start_workflow": data = "workshop-run"; break;
      case "list_miniapp_outputs":
        data = app && !args.afterSeq ? [{ seq: 1, port: app.design.outputs[0].id, value: "Elige una premisa." }] : [];
        break;
      default: await route.fallback(); return;
    }
    await route.fulfill({ json: { ok: true, data } });
  });
  await page.goto("/");
  const welcome = page.locator(".modal-backdrop", { hasText: "Welcome to Loors" });
  await welcome.waitFor({ state: "visible", timeout: 5000 }).catch(() => undefined);
  if (await welcome.isVisible()) await welcome.getByRole("button").first().click();
  const rail = page.getByRole("navigation", { name: "Main navigation" });
  await rail.getByRole("button", { name: "New workflow" }).click();
  await page.getByRole("button", { name: /Collaborative writing workshop/ }).click();
  const workflowDot = page.locator(".react-flow__background-pattern.dots").first();
  await expect(workflowDot).toBeAttached();
  const workflowDotColor = await workflowDot.evaluate((dot) => getComputedStyle(dot).fill);
  await page.getByRole("group", { name: "Editor views" }).getByRole("button", { name: "Interface", exact: true }).click();
  const designer = page.getByRole("region", { name: "Interface designer" });
  await expect(designer.locator(".miniapp-chat")).toBeVisible();
  const chatCell = page.locator("[data-widget-id=workshop-chat]:visible");
  const canvas = designer.getByRole("region", { name: "Interface canvas" });
  await expect(canvas.locator(".miniapp-layout-free")).toBeVisible();
  const interfaceDot = canvas.locator(".studio-canvas-pattern circle");
  await expect(interfaceDot).toHaveCSS("fill", workflowDotColor);
  await expect(interfaceDot).toHaveAttribute("r", "0.5");
  await expect(designer.getByLabel("Screen layout")).toHaveCount(0);
  const zoom = designer.getByLabel("Canvas zoom");
  const before = await chatCell.boundingBox();
  if (!before) throw new Error("Chat widget is not visible");
  const pointer = { x: before.x + 100, y: before.y + 50 };
  await page.mouse.move(pointer.x, pointer.y);
  await page.mouse.wheel(0, -120);
  await expect(zoom).not.toHaveText("100%");
  const after = await chatCell.boundingBox();
  if (!after) throw new Error("Zoomed chat widget is not visible");
  const scale = after.width / before.width;
  expect(scale).toBeGreaterThan(1);
  expect(after.x + 100 * scale).toBeCloseTo(pointer.x, 0);
  expect(after.y + 50 * scale).toBeCloseTo(pointer.y, 0);
  await page.mouse.wheel(0, 120);
  await expect(zoom).toHaveText("100%");
  const restored = await chatCell.boundingBox();
  expect(restored?.x).toBeCloseTo(before.x, 0);
  expect(restored?.y).toBeCloseTo(before.y, 0);
  await designer.getByRole("button", { name: "Fit to view" }).click();
  await expect(canvas.locator("[data-widget-id=workshop-chat]")).toBeInViewport({ ratio: 0.99 });
  const chatGeometry = () => chatCell.evaluate((cell) => {
    const frame = cell.getBoundingClientRect();
    const chat = cell.querySelector(".miniapp-chat")!.getBoundingClientRect();
    const composer = cell.querySelector(".miniapp-chat-composer")!.getBoundingClientRect();
    return {
      chatHeight: chat.height / frame.height,
      composerBottom: (frame.bottom - composer.bottom) / frame.height,
    };
  });
  const editorGeometry = await chatGeometry();
  expect(editorGeometry.chatHeight).toBeCloseTo(1, 2);
  await page.getByRole("button", { name: "Preview", exact: true }).click();
  const previewGeometry = await chatGeometry();
  expect(previewGeometry.chatHeight).toBeCloseTo(editorGeometry.chatHeight, 2);
  expect(previewGeometry.composerBottom).toBeCloseTo(editorGeometry.composerBottom, 2);
  const preview = await chatCell.boundingBox();
  const previewCanvas = await page.locator(".miniapp-published-canvas:visible").boundingBox();
  await page.getByRole("button", { name: "Preview", exact: true }).click();
  await page.getByRole("button", { name: "Publish application" }).click();
  const shortcut = rail.getByRole("group", { name: "Applications" }).getByRole("button", { name: "Open Writing workshop" });
  await shortcut.click();
  const workshop = page.getByRole("region", { name: "Writing workshop" });
  await expect(workshop.getByText("Elige una premisa.")).toBeVisible();
  await expect(workshop.getByRole("button", { name: "Send message" })).toBeInViewport({ ratio: 0.99 });
  const options = workshop.getByRole("button", { name: "Settings" });
  await options.click();
  const edit = workshop.getByRole("button", { name: "Edit interface" });
  await expect(edit).toBeVisible();
  await edit.focus();
  await page.keyboard.press("Escape");
  await expect(edit).toHaveCount(0);
  await expect(options).toBeFocused();
  const published = await chatCell.boundingBox();
  const publishedCanvas = await page.locator(".miniapp-published-canvas:visible").boundingBox();
  if (!preview || !published || !previewCanvas || !publishedCanvas) throw new Error("Canvas is not visible");
  expect(preview.x - previewCanvas.x).toBeCloseTo(published.x - publishedCanvas.x, 0);
  expect(preview.y - previewCanvas.y).toBeCloseTo(published.y - publishedCanvas.y, 0);
  expect(preview.width).toBe(published.width);
  expect(published.width).toBeGreaterThan(0);
  await workshop.getByRole("button", { name: "Choose directory" }).click();
  await workshop.getByRole("textbox", { name: "Message", exact: true }).fill("Quiero una novela de misterio.");
  const request = page.waitForRequest("**/api/rpc/start_workflow");
  await workshop.getByRole("button", { name: "Send message" }).click();
  const payload = (await request).postDataJSON();
  expect(payload.graph.nodes.find((node: { id: string }) => node.id === "input").data.config.prompt)
    .toContain("Quiero una novela de misterio.");
});
