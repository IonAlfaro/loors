// Opens an HTML file in headless Chromium, uses it like a person would (waits for it to load,
// drags across the middle of the page, clicks every button), and reports what broke.
// Usage: node scripts/eval/check-page.mjs <page.html> [screenshot.png] [--require-canvas]
// Exit code 0 when the page ran without errors, 1 otherwise. Set CHROMIUM_PATH to choose the
// browser binary (default /usr/bin/chromium).
import { chromium } from 'playwright-core';
import { pathToFileURL } from 'node:url';

const args = process.argv.slice(2);
const require_canvas = args.includes('--require-canvas');
const [page_path, screenshot] = args.filter((arg) => !arg.startsWith('--'));
if (!page_path) {
  console.error('usage: check-page.mjs <page.html> [screenshot.png]');
  process.exit(2);
}
const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM_PATH || '/usr/bin/chromium',
  args: ['--use-gl=swiftshader', '--enable-unsafe-swiftshader', '--ignore-gpu-blocklist'],
});
const errors = [];
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
  page.on('pageerror', (error) => errors.push(`pageerror: ${error.message}`));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(`console: ${message.text()}`);
  });
  page.on('requestfailed', (request) => errors.push(`request: ${request.url()} ${request.failure()?.errorText}`));
  await page.goto(pathToFileURL(page_path).href);
  await page.waitForTimeout(4000);
  const canvas = await page.$('canvas');
  const box = canvas ? await canvas.boundingBox() : null;
  const x = box ? box.x + box.width / 2 : 640;
  const y = box ? box.y + box.height / 3 : 240;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 80, y + 90, { steps: 12 });
  await page.mouse.up();
  await page.waitForTimeout(800);
  for (const button of await page.$$('button')) {
    if (await button.isVisible()) await button.click({ timeout: 2000 }).catch(() => {});
    await page.waitForTimeout(200);
  }
  await page.waitForTimeout(1000);
  if (screenshot) await page.screenshot({ path: screenshot });
  const summary = await page.evaluate(() => ({
    title: document.title,
    canvases: document.querySelectorAll('canvas').length,
    controls: document.querySelectorAll('input, button, select').length,
  }));
  if (require_canvas && summary.canvases === 0) errors.push('no canvas: the scene never rendered');
  console.log(JSON.stringify({ ok: errors.length === 0, errors: errors.slice(0, 20), ...summary }));
} finally {
  await browser.close();
}
process.exit(errors.length === 0 ? 0 : 1);
