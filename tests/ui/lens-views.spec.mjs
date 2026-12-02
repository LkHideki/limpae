import { test, expect } from '@playwright/test';
import { DICT } from '../../ui/js/i18n/dict/index.js';
import { boot, calls } from './mock.mjs';

const en = (key, p = {}) => (DICT[key]?.en ?? key).replace(/\{(\w+)\}/g, (m, k) => (k in p ? String(p[k]) : m));
const nav = (page, key) => page.locator('#nav').getByRole('button', { name: en(key), exact: true });

const node = (id, name, extra = {}) => ({ id, parent: 1, name, path: '/Users/u/' + name, size: 5e6, isDir: false, kind: 'file', items: 0, selectable: true, drillable: false, ...extra });
const dir = (id, name, size, parent = 1) => node(id, name, { parent, isDir: true, kind: 'dir', items: 4, drillable: true, size });
const ROOT = dir(1, 'Mac', 100e6, null);
// Root: two big folders, one file and nine slivers (0.1 % each) that must merge into one "Other items" segment.
const SLIVERS = Array.from({ length: 9 }, (_, i) => node(20 + i, `tiny${i}.txt`, { size: 0.1e6 }));
const TREE = {
  1: { node: ROOT, crumbs: [{ id: 1, name: 'Mac' }], children: [dir(2, 'Projects', 50e6), dir(3, 'Library', 30e6), node(4, 'movie.mov', { size: 19e6 }), ...SLIVERS] },
  2: { node: dir(2, 'Projects', 50e6), crumbs: [{ id: 1, name: 'Mac' }, { id: 2, name: 'Projects' }], children: [dir(5, 'app', 30e6, 2), node(6, 'notes.md', { parent: 2, size: 20e6 })] },
  3: { node: dir(3, 'Library', 30e6), crumbs: [{ id: 1, name: 'Mac' }, { id: 3, name: 'Library' }], children: [node(7, 'cache.db', { parent: 3, size: 30e6 })] },
  5: { node: dir(5, 'app', 30e6, 2), crumbs: [{ id: 1, name: 'Mac' }, { id: 2, name: 'Projects' }, { id: 5, name: 'app' }], children: [node(8, 'bundle.js', { parent: 5, size: 30e6 })] },
};
const LENS = `{
  lens_roots: () => [{ index: 0, path: '/', root: null, isVolume: true, total: 1e9, used: 5e8, name: 'Mac' }],
  lens_scan: () => ({ root: ${JSON.stringify(ROOT)}, nodes: 20, treeBytes: 100, volumeTotal: 1e9, volumeUsed: 5e8 }),
  lens_children: ({ nodeId }) => (${JSON.stringify(TREE)})[nodeId],
}`;

async function openLens(page) {
  await boot(page, LENS);
  await nav(page, 'Mapa do Disco').click();
  await page.locator('#dock .go').click();
  await expect(page.locator('.sun-seg').first()).toBeVisible({ timeout: 8000 });
}
const segByLabel = (page, name) => page.locator(`.sun-seg[aria-label^="${name},"]`);

test.describe('Disk Map views', () => {
  test('the toggle switches between the ring and the bubbles (aria-pressed), ring first', async ({ page }) => {
    await openLens(page);
    const ring = page.getByRole('button', { name: en('Anel'), exact: true }), bub = page.getByRole('button', { name: en('Bolhas'), exact: true });
    await expect(ring).toHaveAttribute('aria-pressed', 'true');
    await expect(bub).toHaveAttribute('aria-pressed', 'false');
    await expect(page.locator('.sun-host')).toBeVisible();
    await expect(page.locator('.bub')).toHaveCount(0);
    await bub.click();
    await expect(bub).toHaveAttribute('aria-pressed', 'true');
    await expect(ring).toHaveAttribute('aria-pressed', 'false');
    await expect(page.locator('.bub').first()).toBeVisible();
    await expect(page.locator('.sun-host')).toBeHidden();
    await ring.click();
    await expect(page.locator('.sun-seg').first()).toBeVisible();
  });

  test('segments carry name, size and share in their aria-label; the list stays as the table alternative', async ({ page }) => {
    await openLens(page);
    await expect(segByLabel(page, 'Projects')).toHaveAttribute('aria-label', /Projects, 50(\.0)?\s?MB, 50%, folder/);
    await expect(segByLabel(page, 'movie.mov')).toHaveAttribute('aria-label', /movie\.mov, 19(\.0)?\s?MB, 19%/);
    await expect(page.locator('.ln-row[data-id="2"]')).toBeVisible();
    // Second ring, fetched lazily.
    await expect(segByLabel(page, 'app')).toBeVisible();
    expect((await calls(page, 'lens_children')).map((c) => c.args.nodeId)).toContain(2);
  });

  test('slivers under 1.2 degrees merge into one "Other items" segment per parent', async ({ page }) => {
    await openLens(page);
    const other = page.locator('.sun-seg.rest');
    await expect(other).toHaveCount(1);
    await expect(other).toHaveAttribute('aria-label', new RegExp('^' + en('Outros itens ({n})', { n: 9 }).replace(/[()]/g, '\\$&')));
    await expect(page.locator('.sun-seg[aria-label^="tiny"]')).toHaveCount(0);
  });

  test('focus shows the tooltip with name, size and share of the folder', async ({ page }) => {
    await openLens(page);
    await segByLabel(page, 'Library').focus();
    const tip = page.locator('.sun-tip');
    await expect(tip).toBeVisible();
    await expect(tip).toContainText('Library');
    await expect(tip).toContainText(/30(\.0)?\s?MB/);
    await expect(tip).toContainText(en('{pct} da pasta atual', { pct: '30%' }));
    await segByLabel(page, 'Library').blur();
    await expect(tip).toBeHidden();
  });

  test('arrows move between siblings, Enter drills, the centre goes back up', async ({ page }) => {
    await openLens(page);
    await segByLabel(page, 'Projects').focus();
    await page.keyboard.press('ArrowRight');
    await expect(segByLabel(page, 'Library')).toBeFocused();
    await page.keyboard.press('ArrowLeft');
    await expect(segByLabel(page, 'Projects')).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(page.locator('.crumb.cur')).toHaveText('Projects');
    await expect(page.locator('.sun-center .sun-c-name')).toHaveText('Projects');
    await expect(segByLabel(page, 'notes.md')).toBeVisible();
    await page.locator('.sun-center').click();
    await expect(page.locator('.crumb.cur')).toHaveText('Mac');
    await expect(segByLabel(page, 'Projects')).toBeVisible();
  });

  test('clicking an inner-ring folder drills straight into it; Escape goes up; files select for review', async ({ page }) => {
    await openLens(page);
    // A sector's bounding-box centre can sit on another segment, so the click is dispatched on the element itself.
    await segByLabel(page, 'app').dispatchEvent('click');
    await expect(page.locator('.crumb.cur')).toHaveText('app');
    await segByLabel(page, 'bundle.js').focus();
    await page.keyboard.press('Escape');
    await expect(page.locator('.crumb.cur')).toHaveText('Projects');
    await segByLabel(page, 'notes.md').dispatchEvent('click');
    await expect(segByLabel(page, 'notes.md')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('.ln-row[data-id="6"]').getByRole('checkbox')).toHaveAttribute('aria-checked', 'true');
  });

  test('the chosen view survives drilling', async ({ page }) => {
    await openLens(page);
    await page.getByRole('button', { name: en('Bolhas'), exact: true }).click();
    await page.locator('.bub[aria-label^="Projects"]').dblclick();
    await expect(page.locator('.crumb.cur')).toHaveText('Projects');
    await expect(page.locator('.sun-host')).toBeHidden();
    await expect(page.locator('.bub').first()).toBeVisible();
  });
});
