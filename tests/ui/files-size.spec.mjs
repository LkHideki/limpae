import { test, expect } from '@playwright/test';
import { DICT } from '../../ui/js/i18n/dict/index.js';
import { boot, calls } from './mock.mjs';

const en = (key, p = {}) => (DICT[key]?.en ?? key).replace(/\{(\w+)\}/g, (m, k) => (k in p ? String(p[k]) : m));
const nav = (page, key) => page.locator('#nav').getByRole('button', { name: en(key), exact: true });

const EMPTY = '({ groups: [], total: 0, needsFda: false })';
const settings = (extra = '') => `get_settings: () => ({ ignored: [], smartCare: {}, menuBar: false, notifyTrashGb: null, notifyLowDiskGb: null, sounds: false, permanentDelete: false, lastSmartCare: null, language: 'en'${extra} })`;
const files = (extra = '') => `{ scan_large_at: () => ${EMPTY}, scan_downloads: () => ${EMPTY}, scan_duplicates: () => ${EMPTY}, scan_similar: () => ${EMPTY}, ${extra} }`;
const saved = async (page) => (await calls(page, 'set_settings')).map((c) => c.args.settings.largeFileMb);

test.describe('large-file size', () => {
  test('any size typed under Other… is saved and used by Analyze', async ({ page }) => {
    await boot(page, files(settings(', largeFileMb: 500')));
    await nav(page, 'Arquivos').click();
    const sizes = page.getByRole('group', { name: en('Tamanho mínimo') });
    await expect(sizes.getByRole('button', { name: '500 MB' })).toHaveAttribute('aria-pressed', 'true');
    await sizes.getByRole('button', { name: en('Outro…') }).click();
    const field = page.getByRole('textbox', { name: en('Tamanho mínimo personalizado') });
    await expect(field).toBeFocused();
    await field.fill('70');
    await field.press('Enter');
    expect(await saved(page)).toContain(70);
    // The Other chip now shows the size in use, and the preset is released.
    await expect(sizes.getByRole('button', { name: '70 MB' })).toHaveAttribute('aria-pressed', 'true');
    await expect(sizes.getByRole('button', { name: '500 MB' })).toHaveAttribute('aria-pressed', 'false');
    await page.locator('#dock .go').click();
    await expect(page.locator('.fl-tiles')).toBeVisible({ timeout: 8000 });
    expect((await calls(page, 'scan_large_at'))[0].args.minMb).toBe(70);
  });

  test('out-of-range or malformed sizes are flagged and never saved; GB accepts a decimal comma', async ({ page }) => {
    await boot(page, files(settings(', largeFileMb: 500')));
    await nav(page, 'Arquivos').click();
    await page.getByRole('button', { name: en('Outro…') }).click();
    const field = page.getByRole('textbox', { name: en('Tamanho mínimo personalizado') });
    for (const bad of ['5', '200000', 'abc', '-3']) {
      await field.fill(bad);
      await field.press('Enter');
      await expect(field).toHaveAttribute('aria-invalid', 'true');
    }
    await expect(page.locator('.fl-size-hint')).toHaveText(en('Entre {min} e {max}.', { min: '10 MB', max: '100 GB' }));
    expect(await saved(page)).toEqual([]);
    await page.getByRole('group', { name: en('Unidade') }).getByRole('button', { name: 'GB' }).click();
    await field.fill('1,5');
    await field.press('Enter');
    await expect(field).toHaveAttribute('aria-invalid', 'false');
    expect(await saved(page)).toContain(1500);
  });

  test('a saved custom size is shown when Files opens', async ({ page }) => {
    await boot(page, files(settings(', largeFileMb: 70')));
    await nav(page, 'Arquivos').click();
    const sizes = page.getByRole('group', { name: en('Tamanho mínimo') });
    await expect(sizes.getByRole('button', { name: '70 MB' })).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByRole('textbox', { name: en('Tamanho mínimo personalizado') })).toHaveValue('70');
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
const LARGE = "({ total: 3.1e9, needsFda: false, groups: [{ id: 'video', title: 'Vídeos', description: '', total: 3.1e9, items: [{ id: 7, name: 'a.mov', path: '/Users/u/a.mov', size: 2.2e9, selected: false, note: null, modified: null, trash: true, accessed: null }, { id: 8, name: 'b.mov', path: '/Users/u/b.mov', size: 0.9e9, selected: false, note: null, modified: null, trash: true, accessed: null }] }] })";
const analyze = async (page) => { await nav(page, 'Arquivos').click(); await page.locator('#dock .go').click(); await expect(page.locator('.fl-tiles')).toBeVisible({ timeout: 8000 }); };
const distButton = (page) => page.getByRole('button', { name: en('Distribuição de tamanhos') });

test.describe('size distribution', () => {
  test('opens from the results, reads the backend numbers and goes back', async ({ page }) => {
    await boot(page, files(`scan_large_at: () => ${LARGE}, files_distribution: () => (${DIST})`));
    await analyze(page);
    await distButton(page).click();
    await expect(page.getByRole('heading', { name: en('Distribuição de tamanhos') })).toBeVisible();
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
    // Table view: every class with its numbers.
    await page.getByRole('group', { name: en('Mostrar como') }).getByRole('button', { name: en('Tabela') }).click();
    await expect(page.getByRole('group', { name: en('Mostrar como') }).getByRole('button', { name: en('Tabela') })).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('.dz-table').first().locator('tbody tr')).toHaveCount(9);
    await expect(page.locator('.dz-table').first().locator('tbody tr').nth(4)).toContainText('2.9 GB');
    await page.keyboard.press('Escape');
    await expect(page.locator('.fl-tiles')).toBeVisible();
    await distButton(page).click();
    await page.getByRole('button', { name: en('Voltar aos resultados') }).click();
    await expect(page.locator('.fl-tiles')).toBeVisible();
  });

  test('Review in the large-files card opens the large-files category', async ({ page }) => {
    await boot(page, files(`scan_large_at: () => ${LARGE}, files_distribution: () => (${DIST})`));
    await analyze(page);
    await distButton(page).click();
    await page.locator('.dz-large').getByRole('button', { name: en('Revisar') }).click();
    await expect(page.locator('.rv-item, .fm-pane').first()).toBeVisible();
    await expect(page.getByText('a.mov').first()).toBeVisible();
  });

  test('the concentration curve answers the keyboard', async ({ page }) => {
    await boot(page, files(`scan_large_at: () => ${LARGE}, files_distribution: () => (${DIST})`));
    await analyze(page);
    await distButton(page).click();
    const curve = page.locator('.dz-row .dz-svg');
    await curve.focus();
    await page.keyboard.press('ArrowRight');
    const tip = page.locator('.dz-row .dz-tip');
    await expect(tip).toBeVisible();
    await expect(tip).toContainText(en('Os {x} maiores arquivos', { x: '1%' }));
  });

  test('no distribution, no button', async ({ page }) => {
    await boot(page, files(`files_distribution: () => null`));
    await analyze(page);
    await expect(distButton(page)).toHaveCount(0);
  });
});

test('a distribution of a few files still draws and answers the keyboard', async ({ page }) => {
  const few = JSON.stringify({ files: 4, bytes: 4e6, logicalBytes: 4e6, empty: 0, mean: 1e6, median: 1e6, p90: 2e6, p99: 2e6, largest: 2e6,
    halfSpaceAt: 1e6, top1Share: 0.5, top10Share: 0.5, gini: 0.25,
    bins: [0, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10].map((lo, i) => ({ lo, hi: i === 8 ? null : (lo || 100) * 10, files: i === 4 ? 4 : 0, bytes: i === 4 ? 4e6 : 0 })),
    curve: [{ files: 0, space: 0 }, { files: 0.25, space: 0.5 }, { files: 1, space: 1 }], threshold: 70e6, aboveFiles: 0, aboveBytes: 0 });
  await boot(page, files(`files_distribution: () => (${few})`));
  await analyze(page);
  await distButton(page).click();
  await expect(page.locator('.dz-hit')).toHaveCount(9);
  await expect(page.locator('.dz-large')).toHaveCount(0);
  await page.locator('.dz-row .dz-svg').focus();
  await page.keyboard.press('ArrowRight');
  await expect(page.locator('.dz-row .dz-tip')).toBeVisible();
  await expect(page.locator('.dz-row .dz-tip')).not.toContainText('NaN');
});
