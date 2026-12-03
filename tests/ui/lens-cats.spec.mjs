import { test, expect } from '@playwright/test';
import { DICT } from '../../ui/js/i18n/dict/index.js';
import { boot, calls } from './mock.mjs';

const en = (key, p = {}) => (DICT[key]?.en ?? key).replace(/\{(\w+)\}/g, (m, k) => (k in p ? String(p[k]) : m));
const nav = (page, key) => page.locator('#nav').getByRole('button', { name: en(key), exact: true });

const node = (id, name, extra = {}) => ({ id, parent: 1, name, path: '/Users/u/' + name, size: 5e6, isDir: false, kind: 'file', items: 0, selectable: true, drillable: false, ...extra });
const dir = (id, name, size, parent = 1) => node(id, name, { parent, isDir: true, kind: 'dir', items: 4, drillable: true, size });
const ROOT = dir(1, 'Mac', 100e6, null);
const TREE = { 1: { node: ROOT, crumbs: [{ id: 1, name: 'Mac' }], children: [dir(2, 'Projects', 60e6), node(3, 'movie.mov', { size: 40e6 })] } };
const DIST = { files: 1000, bytes: 10e9, logicalBytes: 9.8e9, empty: 3, mean: 9.8e6, median: 2300, p90: 59000, p99: 1.46e6, largest: 4e9, halfSpaceAt: 7.2e6, top1Share: 0.715, top10Share: 0.939, gini: 0.94,
  bins: [{ lo: 0, hi: 1000, files: 345, bytes: 0.11e9 }, { lo: 1000, hi: 1e10, files: 655, bytes: 9.8e9 }, { lo: 1e10, hi: null, files: 0, bytes: 0 }],
  curve: [{ files: 0, space: 0 }, { files: 1, space: 1 }], threshold: 70e6, aboveFiles: 2, aboveBytes: 3.1e9 };

const EMPTY = { groups: [], total: 0, needsFda: false };
const it = (id, name) => ({ id, name, path: '/Users/u/' + name, size: 100000, selected: false, note: null, modified: 1, trash: false, accessed: null });
const DUPS = { total: 200000, needsFda: false, groups: [{ id: 'g1', title: 'Arquivo', description: '', total: 200000, items: [it(11, 'a.bin'), it(12, 'b.bin')] }] };
const LARGE = { total: 6e8, needsFda: false, groups: [{ id: 'video', title: 'Vídeos', description: '', total: 6e8, items: [it(21, 'big.mov')] }] };
const STALE = 'O disco mudou desde a análise. Analise de novo.';

const lensRoot = (extra = '') => `{ index: 0, path: '/', root: null, isVolume: true, total: 1e9, used: 5e8, name: 'Mac'${extra} }`;
const homeRoot = (extra = '') => `{ index: 0, path: '/Users/u', root: null, isVolume: false, total: 1e9, used: 5e8, name: 'u'${extra} }`;
// Handlers of the Disk Map and of the four category commands; `over` replaces or adds entries.
const handlers = ({ root = homeRoot(), scanExtra = '', over = '' } = {}) => `{
  lens_roots: () => [${root}],
  lens_scan: () => ({ root: ${JSON.stringify(ROOT)}, nodes: 20, treeBytes: 100, volumeTotal: 1e9, volumeUsed: 5e8${scanExtra} }),
  lens_children: ({ nodeId }) => (${JSON.stringify(TREE)})[nodeId],
  lens_distribution: () => (${JSON.stringify(DIST)}),
  lens_large: () => (${JSON.stringify(LARGE)}),
  lens_downloads: () => (${JSON.stringify(EMPTY)}),
  lens_duplicates: () => (${JSON.stringify(DUPS)}),
  lens_similar: () => (${JSON.stringify(EMPTY)}),
  remove: ({ ids }) => ({ freed: 0, outcomes: ids.map((id) => ({ id, ok: true, freed: 100000, error: null })) }),
  ${over}
}`;

const scanMap = async (page, h = handlers(), opts) => {
  await boot(page, h, opts);
  await nav(page, 'Mapa do Disco').click();
  await page.locator('#dock .go').click();
  await expect(page.locator('.sun-seg').first()).toBeVisible({ timeout: 8000 });
};
const catsRegion = (page) => page.getByRole('region', { name: en('Categorias') });
const catsBtn = (page) => page.getByRole('button', { name: en('Categorias'), exact: true });
const openCats = async (page, h, opts) => {
  await scanMap(page, h, opts);
  await catsBtn(page).click();
  await expect(page.locator('.fl-tiles')).toBeVisible({ timeout: 8000 });
};
const names = async (page, list) => (await page.evaluate(() => window.__calls.map((c) => c.cmd))).filter((c) => list.includes(c));
const STEPS = ['lens_scan', 'lens_large', 'lens_downloads', 'lens_duplicates', 'lens_similar', 'cloud_scan'];

test.describe('Disk Map: Files categories as a view', () => {
  test('toggle offers four views; Categorias runs the steps in order on the one scan', async ({ page }) => {
    await scanMap(page);
    const seg = page.locator('.lens-views button');
    await expect(seg).toHaveText([en('Anel'), en('Bolhas'), en('Distribuição'), en('Categorias')]);
    await catsBtn(page).click();
    await expect(page.locator('.fl-tiles')).toBeVisible({ timeout: 8000 });
    await expect(catsBtn(page)).toHaveAttribute('aria-pressed', 'true');
    expect(await names(page, STEPS)).toEqual(STEPS);
    await expect(page.getByRole('region', { name: en('Categorias') })).toBeVisible();
    // Coming back to the view does not redo anything.
    await page.getByRole('button', { name: en('Anel'), exact: true }).click();
    await catsBtn(page).click();
    await expect(page.locator('.fl-tiles')).toBeVisible();
    expect(await names(page, STEPS)).toEqual(STEPS);
  });

  test('a volume root never asks for Downloads or iCloud', async ({ page }) => {
    await openCats(page, handlers({ root: lensRoot() }));
    const got = await names(page, STEPS);
    expect(got).toEqual(['lens_scan', 'lens_large', 'lens_duplicates', 'lens_similar']);
    await expect(page.locator('.fl-tile[data-cat="dl"] .fl-tile-s')).toHaveText(en('Os Downloads são analisados só na pasta pessoal.'));
  });

  test('a location without categories has no Categorias segment and says so on the landing', async ({ page }) => {
    await boot(page, handlers({ root: lensRoot(', categories: false'), scanExtra: ', categories: false' }));
    await nav(page, 'Mapa do Disco').click();
    await expect(page.getByText(en('Só o mapa: este disco não tem categorias de arquivos.'))).toBeVisible();
    await page.locator('#dock .go').click();
    await expect(page.locator('.sun-seg').first()).toBeVisible({ timeout: 8000 });
    await expect(page.locator('.lens-views button')).toHaveText([en('Anel'), en('Bolhas'), en('Distribuição')]);
  });

  test('reviewing duplicates removes the chosen ids; Done returns to Categorias with the stale notice', async ({ page }) => {
    await openCats(page);
    await page.locator('.fl-tile[data-cat="dups"]').getByRole('button', { name: en('Revisar') }).click();
    await expect(page.locator('.fm-row').first()).toBeVisible();
    await expect(page.locator('.fm-row .cb[aria-checked="true"]')).toHaveCount(0); // nothing preselected
    await page.locator('.fm-row').nth(1).getByRole('checkbox').click();
    await page.locator('.rv-foot .btn.primary').click();
    await page.getByRole('alertdialog').getByRole('button', { name: en('Mover para o Lixo') }).click();
    await page.getByRole('button', { name: en('Concluir') }).click({ timeout: 8000 });
    const removed = await calls(page, 'remove');
    expect(removed.map((c) => c.args.ids)).toEqual([[12]]);
    await expect(catsBtn(page)).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByRole('status').filter({ hasText: en('O mapa mudou: analise de novo para ver o resultado.') })).toBeVisible();
    // The results stay reviewable (the pair is down to one file, so the duplicates tile is empty) and nothing walked again.
    await expect(page.locator('.fl-tiles')).toBeVisible();
    expect((await calls(page, 'lens_scan')).length).toBe(1);
    // The notice offers a new scan.
    await page.locator('.lens-stale').getByRole('button', { name: en('Analisar de novo') }).click();
    await expect.poll(async () => (await calls(page, 'lens_scan')).length).toBe(2);
    await expect(page.locator('.fl-tiles')).toBeVisible({ timeout: 8000 });
  });

  test('ignoring an item changes nothing on disk: Back shows no stale notice and does not rescan', async ({ page }) => {
    const three = { ...DUPS, groups: [{ ...DUPS.groups[0], items: [it(11, 'a.bin'), it(12, 'b.bin'), it(13, 'c.bin')] }] };
    await openCats(page, handlers({ over: `lens_duplicates: () => (${JSON.stringify(three)}), ignore_item: () => null,` }));
    await page.locator('.fl-tile[data-cat="dups"]').getByRole('button', { name: en('Revisar') }).click();
    await expect(page.locator('.fm-row')).toHaveCount(3);
    await page.locator('.fm-row').nth(1).click({ button: 'right' });
    await page.getByRole('menuitem', { name: en('Ignorar') }).click();
    await expect(page.locator('.fm-row')).toHaveCount(2);
    expect((await calls(page, 'ignore_item')).length).toBe(1);
    await page.locator('.mgr-back').click();
    await expect(page.locator('.fl-tiles')).toBeVisible();
    await expect(page.locator('.lens-stale')).toHaveText('');
    expect((await calls(page, 'lens_scan')).length).toBe(1);
  });

  test('manager Back (button and Esc) returns to Categorias with focus on the tile', async ({ page }) => {
    await openCats(page);
    const tile = () => page.locator('.fl-tile[data-cat="dups"]').getByRole('button', { name: en('Revisar') });
    await tile().click();
    await expect(page.locator('.fm')).toBeVisible();
    await page.locator('.mgr-back').click();
    await expect(page.locator('.fl-tiles')).toBeVisible();
    await expect(catsBtn(page)).toHaveAttribute('aria-pressed', 'true');
    await expect(tile()).toBeFocused();
    await tile().click();
    await expect(page.locator('.fm')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.locator('.fl-tiles')).toBeVisible();
    await expect(tile()).toBeFocused();
    expect((await calls(page, 'lens_scan')).length).toBe(1);
  });

  test('a new large-file size in the results bar re-runs only lens_large', async ({ page }) => {
    await openCats(page);
    const sizes = page.getByRole('group', { name: en('Tamanho mínimo') });
    await sizes.getByRole('button', { name: '100 MB' }).click();
    await expect.poll(async () => (await calls(page, 'lens_large')).length).toBe(2);
    const big = await calls(page, 'lens_large');
    expect(big.map((c) => c.args.minMb)).toEqual([500, 100]);
    expect(await names(page, ['lens_scan', 'lens_duplicates', 'lens_similar', 'lens_downloads'])).toEqual(['lens_scan', 'lens_downloads', 'lens_duplicates', 'lens_similar']);
    await expect(page.locator('.fl-tile[data-cat="large"] .fl-tile-s')).toContainText('100 MB');
    await expect(sizes.getByRole('button', { name: '100 MB' })).toHaveAttribute('aria-pressed', 'true');
  });

  test('Stop during a step: no automatic restart, a button offers the analysis', async ({ page }) => {
    const over = `lens_duplicates: () => new Promise((res) => { window.__rel = res; }), cancel_scan: () => { if (window.__rel) window.__rel(${JSON.stringify(EMPTY)}); return null; }`;
    await scanMap(page, handlers({ over }));
    await catsBtn(page).click();
    const stop = catsRegion(page).getByRole('button', { name: en('Parar') });
    await expect(stop).toBeVisible();
    await expect(page.locator('.fl-step[data-st="run"]')).toHaveCount(1);
    await stop.click();
    await expect(page.getByRole('button', { name: en('Analisar categorias') })).toBeVisible();
    await expect(page.getByText(en('Análise interrompida.'))).toBeVisible();
    await page.waitForTimeout(300);
    expect((await calls(page, 'lens_large')).length).toBe(1);
    expect((await calls(page, 'lens_similar')).length).toBe(0);
    // The view can be left and entered again without an automatic restart.
    await page.getByRole('button', { name: en('Anel'), exact: true }).click();
    await catsBtn(page).click();
    await expect(page.getByRole('button', { name: en('Analisar categorias') })).toBeVisible();
    expect((await calls(page, 'lens_large')).length).toBe(1);
  });

  test('the view and Recomeçar are aria-disabled while the analysis runs', async ({ page }) => {
    const over = `lens_duplicates: () => new Promise((res) => { window.__rel = res; }), cancel_scan: () => { if (window.__rel) window.__rel(${JSON.stringify(EMPTY)}); return null; }`;
    await scanMap(page, handlers({ over }));
    await catsBtn(page).click();
    await expect(catsRegion(page).getByRole('button', { name: en('Parar') })).toBeVisible();
    await expect(page.getByRole('button', { name: en('Anel'), exact: true })).toHaveAttribute('aria-disabled', 'true');
    await expect(page.getByRole('button', { name: en('Recomeçar') })).toHaveAttribute('aria-disabled', 'true');
    await page.getByRole('button', { name: en('Anel'), exact: true }).click({ force: true });
    await expect(catsBtn(page)).toHaveAttribute('aria-pressed', 'true');
    await page.evaluate(() => window.__rel({ groups: [], total: 0, needsFda: false }));
    await expect(page.locator('.fl-tiles')).toBeVisible({ timeout: 8000 });
    await expect(page.getByRole('button', { name: en('Anel'), exact: true })).not.toHaveAttribute('aria-disabled', 'true');
  });

  test('a stale tree shows Analisar de novo, which scans again', async ({ page }) => {
    const over = `lens_large: () => { throw new Error(${JSON.stringify(STALE)}); }`;
    await scanMap(page, handlers({ over }));
    await catsBtn(page).click();
    await expect(page.getByRole('region', { name: en('Categorias') }).getByText(en(STALE))).toBeVisible();
    const again = catsRegion(page).getByRole('button', { name: en('Analisar de novo') });
    await expect(again).toBeVisible();
    expect((await calls(page, 'lens_duplicates')).length).toBe(0);
    await again.click();
    await expect.poll(async () => (await calls(page, 'lens_scan')).length).toBe(2);
  });

  test('the size chosen on the landing is saved and used by lens_large', async ({ page }) => {
    await boot(page, handlers());
    await nav(page, 'Mapa do Disco').click();
    const sizes = page.getByRole('group', { name: en('Tamanho mínimo') });
    await sizes.getByRole('button', { name: '100 MB' }).click();
    expect((await calls(page, 'set_settings')).map((c) => c.args.settings.largeFileMb)).toContain(100);
    await page.locator('#dock .go').click();
    await expect(page.locator('.sun-seg').first()).toBeVisible({ timeout: 8000 });
    await catsBtn(page).click();
    await expect(page.locator('.fl-tiles')).toBeVisible({ timeout: 8000 });
    expect((await calls(page, 'lens_large'))[0].args.minMb).toBe(100);
  });

  test('keyboard: the segment and the tiles are reachable buttons', async ({ page, browserName }) => {
    // WebKit on macOS only tabs to buttons with Full Keyboard Access on (a system setting CI runners lack); Alt+Tab reaches every control.
    const TAB = browserName === 'webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab';
    await scanMap(page);
    await catsBtn(page).focus();
    await page.keyboard.press('Enter');
    await expect(catsBtn(page)).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('.fl-tiles')).toBeVisible({ timeout: 8000 });
    expect(await page.locator('.fl-tile button').first().evaluate((e) => e.tagName)).toBe('BUTTON');
    const tile = page.locator('.fl-tile[data-cat="dups"]').getByRole('button', { name: en('Revisar') });
    let reached = false;
    for (let i = 0; i < 12 && !reached; i++) { await page.keyboard.press(TAB); reached = await tile.evaluate((e) => e === document.activeElement); }
    expect(reached).toBe(true);
    await page.keyboard.press('Enter');
    await expect(page.locator('.fm')).toBeVisible();
  });
});
