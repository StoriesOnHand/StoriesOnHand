// From the repo root with Playwright installed: node scripts/queue-navigation.mjs
import assert from 'node:assert/strict';
import { chromium } from 'playwright';

const browser = await chromium.launch({ executablePath: process.env.CHROME });
try {
  const page = await browser.newPage({ hasTouch: true, viewport: { width: 320, height: 420 }, serviceWorkers: 'block' });
  page.setDefaultTimeout(5000);
  const errors = [], lookups = [];
  page.on('pageerror', error => errors.push(error.message));
  const items = [86, 87].map(catalogId => ({
    id: catalogId + 100, catalogId, title: `Queue movie ${catalogId}`, kind: 'movie', state: 'retrying',
  }));
  await page.route('**/*', route => {
    const { origin, pathname } = new URL(route.request().url());
    if (origin !== 'http://localhost') return route.abort();
    if (route.request().isNavigationRequest()) return route.fulfill({ path: 'assets/index.html' });
    if (pathname.startsWith('/assets/')) return route.fulfill({ path: pathname.slice(1) });
    if (pathname === '/api/session') return route.fulfill({ json: { user: { id: 1, username: 'fixture', name: 'Test', admin: true }, downloadsEnabled: true } });
    if (pathname === '/api/requests') return route.fulfill({ json: { items, total: items.length, collections: [], downloadsEnabled: true } });
    if (pathname.startsWith('/api/catalog/')) {
      lookups.push(pathname);
      const item = items.find(row => pathname === `/api/catalog/${row.catalogId}`);
      return route.fulfill({ json: { item } });
    }
    return route.fulfill({ json: { items: [], total: 0 } });
  });

  await page.goto('http://localhost/calendar');
  await page.bringToFront();
  for (const { catalogId, title } of items) {
    await page.locator('#cine-queue.is-active').tap();
    const row = page.locator(`.cine-queue-row[data-title="${catalogId}"]`);
    await row.waitFor();
    assert.equal(await page.evaluate(id => state.cards.has(id), catalogId), false);
    await row.tap();
    await page.locator('#cine-queue-pop').waitFor({ state: 'hidden' });
    const dialog = page.locator('#detail-dialog[open]');
    await dialog.getByText(title, { exact: true }).first().waitFor();
    assert.deepEqual(lookups.splice(0), [`/api/catalog/${catalogId}`]);
    await page.keyboard.press('Escape');
    await dialog.waitFor({ state: 'hidden' });
    assert.equal(page.url(), 'http://localhost/calendar');
    console.log('PASS uncached queue details', catalogId);
  }
  assert.deepEqual(errors, []);
} finally {
  await browser.close();
}
