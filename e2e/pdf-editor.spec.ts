import { expect, test } from "@playwright/test";
import { PDFDocument, StandardFonts } from "pdf-lib";

test("edits a PDF in the published CV studio and downloads a copy", async ({ page }) => {
  const pdf = await PDFDocument.create();
  const font = await pdf.embedFont(StandardFonts.Helvetica);
  pdf.addPage([400, 500]).drawText("Original CV", { x: 30, y: 450, size: 12, font });
  const fixture = Buffer.from(await pdf.save());
  let app: unknown;
  await page.addInitScript(() => localStorage.setItem("loors_active_model_path", "/tmp/model.gguf"));
  await page.route("**/api/rpc/*", async (route) => {
    const args = route.request().postDataJSON();
    let data: unknown;
    switch (route.request().url().split("/").pop()) {
      case "list_saved_workflows": data = []; break;
      case "list_miniapps": data = app ? [app] : []; break;
      case "save_miniapp": app = args.app; data = null; break;
      case "save_workflow_to_library": data = "/workflows/cv.loors.json"; break;
      case "list_miniapp_outputs": data = []; break;
      case "read_workspace_pdf": data = fixture.toString("base64"); break;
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
  await page.getByRole("button", { name: /CV Studio/ }).click();
  await page.getByRole("group", { name: "Editor views" }).getByRole("button", { name: "Interface", exact: true }).click();
  await page.getByRole("button", { name: "Publish miniapp" }).click();
  await rail.getByRole("group", { name: "My miniapps" }).getByRole("button", { name: "Open CV Studio" }).click();
  const viewer = page.locator(".miniapp-pdf:visible");
  const canvas = viewer.locator(".miniapp-pdf-page");
  await expect(canvas).toBeVisible();
  await viewer.getByLabel("Text", { exact: true }).fill("Updated CV");
  await canvas.scrollIntoViewIfNeeded();
  const box = await canvas.boundingBox();
  const viewport = await viewer.locator(".miniapp-pdf-pages").boundingBox();
  if (!box || !viewport) throw new Error("PDF page not visible");
  const x = Math.max(box.x, viewport.x) + 20;
  const y = Math.max(box.y, viewport.y) + 20;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 140, y + 30, { steps: 5 });
  await page.mouse.up();
  await expect(viewer.locator(".miniapp-pdf-edit")).toHaveText("Updated CV");
  const download = page.waitForEvent("download");
  await viewer.getByRole("button", { name: "Download" }).click();
  const result = await download;
  const edited = await PDFDocument.load(await import("node:fs/promises").then(async (fs) => fs.readFile(await result.path())));
  expect(edited.getPageCount()).toBe(1);
});
