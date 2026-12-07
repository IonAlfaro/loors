import { expect, test, type Page } from "@playwright/test";

/** Uncaught errors in the page; failed backend requests are expected without a backend. */
function collectPageErrors(page: Page) {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  return errors;
}

/** A fresh profile shows the "Welcome to Loors" setup card; close it so it does not cover the app. */
async function openApp(page: Page) {
  await page.goto("/");
  const welcome = page.locator(".modal-backdrop", { hasText: "Welcome to Loors" });
  await welcome.waitFor({ state: "visible", timeout: 5000 }).catch(() => undefined);
  if (await welcome.isVisible()) {
    await welcome.getByRole("button").first().click();
    await expect(welcome).toBeHidden();
  }
}

/** A fresh profile opens the "New workflow" dialog on first entry to Studio; dismiss it. */
async function openStudio(page: Page) {
  await page.getByRole("tab", { name: "Harnesses" }).click();
  const newWorkflow = page.getByRole("dialog", { name: "New workflow" });
  if (await newWorkflow.isVisible().catch(() => false)) await page.keyboard.press("Escape");
  await expect(newWorkflow).toBeHidden();
}

test("the app opens on Agent Mode and switches to Harness Studio", async ({ page }) => {
  const errors = collectPageErrors(page);
  await openApp(page);
  await expect(page.getByRole("tab", { name: "Agent" })).toBeVisible();
  await openStudio(page);
  await expect(page.getByPlaceholder("Search node…")).toBeVisible();
  await page.getByRole("tab", { name: "Agent" }).click();
  await expect(page.getByText("What are we working on?")).toBeVisible();
  expect(errors).toEqual([]);
});

test("the palette adds nodes to the canvas, including the research nodes", async ({ page }) => {
  const errors = collectPageErrors(page);
  await openApp(page);
  await openStudio(page);
  for (const label of ["Knowledge Ingest", "Python Kernel", "Verifier"]) {
    await page.getByRole("button", { name: new RegExp(`^${label}`) }).first().click();
    await expect(page.locator(".react-flow__node", { hasText: label }).first()).toBeVisible();
  }
  expect(errors).toEqual([]);
});

test("Settings and Models & AI open and close", async ({ page }) => {
  const errors = collectPageErrors(page);
  await openApp(page);
  await page.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "Settings" }).click();
  await expect(page.getByRole("heading", { name: "General & Language" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("heading", { name: "General & Language" })).toBeHidden();
  await expect(page.locator(".modal-backdrop")).toHaveCount(0);
  await page.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "Models & AI" }).click();
  await expect(page.getByRole("heading", { name: "Models & AI" })).toBeVisible();
  await page.keyboard.press("Escape");
  expect(errors).toEqual([]);
});

test("the Spanish interface can be selected in Settings", async ({ page }) => {
  await openApp(page);
  await page.getByRole("navigation", { name: "Main navigation" }).getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: "Español" }).click();
  await expect(page.getByText("Idioma de la interfaz")).toBeVisible();
});
