// Run with a fresh Playwright page against the fictional demo only.
const assert = require('node:assert/strict');
module.exports = async function checkRequestAlignment(page, origin) {
  await page.goto(origin + '/requests', {waitUntil: 'networkidle'});
  for (const mode of ['Pro', 'Simple']) {
    const modes = page.getByRole('group', {name: 'Pro view'});
    if (mode === 'Simple') await modes.getByText(mode, {exact: true}).click();
    await modes.getByRole('button', {name: mode, pressed: true}).waitFor();
    await page.locator('.pipeline').first().waitFor();
    await page.evaluate(() => document.fonts.ready);
    for (const width of [320, 360, 390, 430, 600, 768, 1024, 1200, 1300, 1440, 1920]) {
      await page.setViewportSize({width, height: 1000});
      const report = await page.evaluate(() => {
        const rows = Array.from(document.querySelectorAll('.pipeline'));
        const centers = rows.map(row => Array.from(row.querySelectorAll('.knob'), marker => {
          const rect = marker.getBoundingClientRect();
          return rect.x + rect.width / 2;
        }));
        const labels = rows.flatMap(row => Array.from(row.querySelectorAll('.label,.short-label')))
          .filter(el => el.offsetWidth);
        return {centers, count: labels.length, clipped: labels.some(el => el.scrollWidth > el.clientWidth + 1),
          overflow: document.documentElement.scrollWidth > innerWidth};
      });
      const context = mode + ' at ' + width;
      assert.ok(report.centers.length > 1, context);
      assert.equal(report.count, 5 * report.centers.length, context);
      assert.ok(!report.clipped && !report.overflow, context);
      for (const line of report.centers) {
        assert.equal(line.length, 5, context);
        assert.ok(line[4] > line[0], context);
        line.forEach((x, i) => assert.ok(Math.abs(x - report.centers[0][i]) < 1, context));
      }
    }
  }
};
