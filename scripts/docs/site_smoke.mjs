#!/usr/bin/env node
// SPDX-License-Identifier: MIT OR Apache-2.0
// Playwright accessibility/navigation smoke for the generated docs site.

import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '..', '..');
const args = process.argv.slice(2);
let siteDir = '';
let screenshot = '';
for (let i = 0; i < args.length; i += 1) {
  if (args[i] === '--site') siteDir = path.resolve(args[++i] || '');
  else if (args[i] === '--screenshot') screenshot = path.resolve(args[++i] || '');
}
if (!siteDir || !fs.existsSync(path.join(siteDir, 'next', 'index.html'))) {
  console.error('site-smoke: --site must point to a built site with next/index.html');
  process.exit(2);
}
const candidates = [
  process.env.PLAYWRIGHT_MODULE,
  path.resolve(repoRoot, '..', 'replen-daemon', 'tests', 'web', 'node_modules', 'playwright'),
  path.resolve(repoRoot, 'components', 'daemon', 'tests', 'web', 'node_modules', 'playwright'),
].filter(Boolean);
let playwright = null;
for (const candidate of candidates) {
  if (fs.existsSync(candidate)) {
    const require = createRequire(import.meta.url);
    playwright = require(candidate);
    break;
  }
}
if (!playwright) {
  console.error('site-smoke: playwright module not found (set PLAYWRIGHT_MODULE)');
  process.exit(2);
}

const types = {
  '.html': 'text/html; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
};
const server = http.createServer((request, response) => {
  const requestPath = decodeURIComponent((request.url || '/').split('?')[0]);
  const relative = requestPath.endsWith('/') ? requestPath + 'index.html' : requestPath;
  const target = path.resolve(siteDir, '.' + relative);
  if (
    !target.startsWith(siteDir + path.sep) ||
    !fs.existsSync(target) ||
    !fs.statSync(target).isFile()
  ) {
    response.writeHead(404);
    response.end('not found');
    return;
  }
  response.writeHead(200, {
    'content-type': types[path.extname(target)] || 'application/octet-stream',
  });
  fs.createReadStream(target).pipe(response);
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const port = server.address().port;
const base = 'http://127.0.0.1:' + port;

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

let browser = null;
try {
  browser = await playwright.chromium.launch({ headless: true, args: ['--no-sandbox'] });
  const context = await browser.newContext({
    reducedMotion: 'reduce',
    viewport: { width: 1280, height: 900 },
  });
  const page = await context.newPage();
  await page.goto(base + '/next/index.html', { waitUntil: 'networkidle' });
  assert((await page.title()).includes('Replen docs'), 'title missing version');
  assert((await page.locator('main#main-content').count()) === 1, 'missing single main landmark');
  assert(
    (await page.locator("nav[aria-label='Documentation']").count()) === 1,
    'missing documentation nav',
  );
  assert(
    (await page.locator("nav[aria-label='Documentation version']").count()) === 1,
    'missing version nav',
  );
  assert((await page.locator('input#doc-search').count()) === 1, 'missing search input');
  assert((await page.locator("label[for='doc-search']").count()) === 1, 'missing search label');

  await page.keyboard.press('Tab');
  const firstFocus = await page.evaluate(() => ({
    className: document.activeElement && document.activeElement.className,
    href: document.activeElement && document.activeElement.getAttribute('href'),
  }));
  assert(firstFocus.className.includes('skip-link'), 'first Tab must focus skip link');
  assert(firstFocus.href === '#main-content', 'skip link must target main');

  await page.fill('#doc-search', 'protocol');
  await page.waitForFunction(() => document.querySelectorAll('#search-results a').length > 0);
  const resultCount = await page.locator('#search-results a').count();
  assert(resultCount > 0, 'search returned no results');
  const firstResult = await page.locator('#search-results a').first().getAttribute('href');
  assert(
    firstResult.includes('protocol.html'),
    'search first result should be protocol documentation',
  );
  await page.locator('#search-results a').first().click();
  await page.waitForLoadState('networkidle');
  assert(page.url().includes('protocol.html'), 'search navigation failed');
  assert(
    (await page.locator('h1').first().innerText()).length > 0,
    'search target page missing h1',
  );
  await page.goto(base + '/next/docs/references/protocol.html', { waitUntil: 'networkidle' });
  assert(
    (await page.locator('h1').first().innerText()).includes('Protocol'),
    'protocol reference page missing h1',
  );

  await page.goto(base + '/next/docs/install.html', { waitUntil: 'networkidle' });
  const currentNext = await page
    .locator("nav[aria-label='Documentation version'] a[aria-current='page']")
    .innerText();
  assert(currentNext.trim() === 'next', 'next version must be current');
  await page.locator("nav[aria-label='Documentation version'] a", { hasText: 'stable' }).click();
  await page.waitForLoadState('networkidle');
  assert(
    page.url().includes('/stable/docs/install.html'),
    'version selector did not preserve page',
  );
  assert((await page.locator('main#main-content').count()) === 1, 'stable page missing main');

  if (screenshot) {
    await page.goto(base + '/next/index.html', { waitUntil: 'networkidle' });
    await page.screenshot({ path: screenshot, fullPage: false });
  }
  console.log(
    JSON.stringify(
      {
        schema: 'replen.docs-site-smoke.v1',
        page: 'next/index.html',
        skip_link_focus: true,
        search_results: resultCount,
        search_navigation: true,
        version_navigation: true,
        screenshot: screenshot || null,
      },
      null,
      2,
    ),
  );
} catch (error) {
  console.error('site-smoke: ' + (error && error.message ? error.message : String(error)));
  process.exitCode = 1;
} finally {
  if (browser) await browser.close();
  server.close();
}
