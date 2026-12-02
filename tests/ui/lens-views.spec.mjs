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

async function openLens(page, lens = LENS) {
  await boot(page, lens);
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

  test.describe('with animations on', () => {
    test.use({ reducedMotion: 'no-preference' });
    test('double-clicking a folder segment below the root opens it, it does not go up', async ({ page }) => {
      await openLens(page);
      await segByLabel(page, 'Projects').dispatchEvent('click');
      await expect(page.locator('.crumb.cur')).toHaveText('Projects');
      await expect(segByLabel(page, 'app')).toBeVisible();
      await page.waitForTimeout(600); // let the enter animation finish so the hit test is stable
      // A real double-click on a point that really belongs to the segment (hit-tested, not the bounding-box centre).
      const pt = await segByLabel(page, 'app').evaluate((el) => {
        const r = el.getBoundingClientRect();
        for (let i = 1; i < 40; i++) for (let j = 1; j < 40; j++) {
          const x = r.left + (r.width * i) / 40, y = r.top + (r.height * j) / 40;
          if (document.elementFromPoint(x, y) === el) return { x, y };
        }
        return null;
      });
      expect(pt).not.toBeNull();
      await page.mouse.dblclick(pt.x, pt.y);
      await expect(page.locator('.crumb.cur')).toHaveText('app');
      await page.waitForTimeout(400);
      await expect(page.locator('.crumb.cur')).toHaveText('app');
    });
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

// A small distribution in the backend's shape (sizestats::Distribution): 1000 files, 10 GB, threshold 70 MB.
const DIST = JSON.stringify({
  files: 1000, bytes: 10e9, logicalBytes: 9.8e9, empty: 3, mean: 9.8e6, median: 2300, p90: 59000, p99: 1.46e6, largest: 4e9,
  halfSpaceAt: 7.2e6, top1Share: 0.715, top10Share: 0.939, gini: 0.94,
  bins: [
    { lo: 0, hi: 1000, files: 345, bytes: 0.11e9 }, { lo: 1000, hi: 10000, files: 387, bytes: 0.17e9 },
    { lo: 10000, hi: 100000, files: 193, bytes: 0.48e9 }, { lo: 100000, hi: 1e6, files: 61, bytes: 1.71e9 },
    { lo: 1e6, hi: 1e7, files: 10, bytes: 2.88e9 }, { lo: 1e7, hi: 1e8, files: 2, bytes: 1.75e9 },
    { lo: 1e8, hi: 1e9, files: 1, bytes: 0.67e9 }, { lo: 1e9, hi: 1e10, files: 1, bytes: 2.23e9 }, { lo: 1e10, hi: null, files: 0, bytes: 0 },
  ],
  curve: [{ files: 0, space: 0 }, { files: 0.001, space: 0.223 }, { files: 0.002, space: 0.29 }, { files: 0.004, space: 0.465 }, { files: 0.014, space: 0.753 }, { files: 0.075, space: 0.924 }, { files: 0.268, space: 0.972 }, { files: 0.655, space: 0.989 }, { files: 1, space: 1 }],
  threshold: 70e6, aboveFiles: 2, aboveBytes: 3.1e9,
});
const withDist = (d) => LENS.replace(/,?\s*\}$/, `, lens_distribution: () => (${d}) }`);
const distTab = (page) => page.getByRole('button', { name: en('Distribuição'), exact: true });

test.describe('Disk Map size distribution', () => {
  test('third view of the same scan: reads the backend numbers, keyboard tooltip, table, back to the ring', async ({ page }) => {
    await openLens(page, withDist(DIST));
    await distTab(page).click();
    await expect(distTab(page)).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByRole('heading', { name: en('Distribuição de tamanhos') })).toBeVisible();
    await expect(page.locator('.sun-host')).toBeHidden();
    await expect(page.locator('.dz-sub')).toContainText('71.5%');
    await expect(page.locator('.dz-sub')).toContainText('≈ 7.2 MB');
    // One focusable hit target per size class, each named with its numbers (reachable without a pointer).
    const bands = page.locator('.dz-hit');
    await expect(bands).toHaveCount(9);
    await expect(bands.nth(4)).toHaveAttribute('aria-label', en('{range}: {fp} dos arquivos ({n}), {bp} do espaço ({size})', { range: '1–10 MB', fp: '1%', n: '10', bp: '28.8%', size: '2.9\u00a0GB' }));
    await bands.nth(4).focus();
    const tip = page.locator('.dz-tip').first();
    await expect(tip).toBeVisible();
    await expect(tip).toContainText('28.8%');
    await expect(page.locator('.dz-mark-t')).toHaveText(en('Grandes: a partir de {size}', { size: '70 MB' }));
    await expect(page.locator('.dz-large')).toContainText('31%');
    // The review shortcut lived in Files; here the card only informs.
    await expect(page.locator('.dz-large').getByRole('button')).toHaveCount(0);
    await expect(page.locator('.dz-note')).toContainText(en('Todos os arquivos da pasta ou do volume analisado, com itens ocultos e a Biblioteca, num só dispositivo; marcadores do iCloud, ainda não baixados, não entram. Espaço é o que os arquivos ocupam no disco; arquivos clonados, compactados ou esparsos ocupam menos que o tamanho somado. Valores com ≈ são estimados com erro de até 12%.').slice(0, 40));
    const mode = page.getByRole('group', { name: en('Mostrar como') });
    await mode.getByRole('button', { name: en('Tabela') }).click();
    await expect(mode.getByRole('button', { name: en('Tabela') })).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('.dz-table').first().locator('tbody tr')).toHaveCount(9);
    await expect(page.locator('.dz-table').first().locator('tbody tr').nth(4)).toContainText('2.9 GB');
    await page.getByRole('button', { name: en('Anel'), exact: true }).click();
    await expect(page.locator('.sun-seg').first()).toBeVisible();
    await expect(page.locator('.dz')).toHaveCount(0);
  });

  test('the concentration curve answers the keyboard', async ({ page }) => {
    await openLens(page, withDist(DIST));
    await distTab(page).click();
    await page.locator('.dz-row .dz-svg').focus();
    await page.keyboard.press('ArrowRight');
    const tip = page.locator('.dz-row .dz-tip');
    await expect(tip).toBeVisible();
    await expect(tip).toContainText(en('Os {x} maiores arquivos', { x: '1%' }));
  });

  test('no distribution, or no files, no option', async ({ page }) => {
    await openLens(page, withDist('null'));
    await expect(distTab(page)).toHaveCount(0);
    await expect(page.getByRole('button', { name: en('Bolhas'), exact: true })).toBeVisible();
  });

  test('a distribution with zero files offers no option', async ({ page }) => {
    await openLens(page, withDist(JSON.stringify({ ...JSON.parse(DIST), files: 0 })));
    await expect(distTab(page)).toHaveCount(0);
  });

  test('a distribution of a few files still draws and answers the keyboard', async ({ page }) => {
    const few = JSON.stringify({ files: 4, bytes: 4e6, logicalBytes: 4e6, empty: 0, mean: 1e6, median: 1e6, p90: 2e6, p99: 2e6, largest: 2e6,
      halfSpaceAt: 1e6, top1Share: 0.5, top10Share: 0.5, gini: 0.25,
      bins: [0, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10].map((lo, i) => ({ lo, hi: i === 8 ? null : (lo || 100) * 10, files: i === 4 ? 4 : 0, bytes: i === 4 ? 4e6 : 0 })),
      curve: [{ files: 0, space: 0 }, { files: 0.25, space: 0.5 }, { files: 1, space: 1 }], threshold: 70e6, aboveFiles: 0, aboveBytes: 0 });
    await openLens(page, withDist(few));
    await distTab(page).click();
    await expect(page.locator('.dz-hit')).toHaveCount(9);
    await expect(page.locator('.dz-large')).toHaveCount(0);
    await page.locator('.dz-row .dz-svg').focus();
    await page.keyboard.press('ArrowRight');
    await expect(page.locator('.dz-row .dz-tip')).toBeVisible();
    await expect(page.locator('.dz-row .dz-tip')).not.toContainText('NaN');
  });
});
