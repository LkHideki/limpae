import { test, expect } from '@playwright/test';
import { DICT } from '../../ui/js/i18n/dict/index.js';
import { boot, calls, catsMock } from './mock.mjs';

const en = (key, p = {}) => (DICT[key]?.en ?? key).replace(/\{(\w+)\}/g, (m, k) => (k in p ? String(p[k]) : m));
const nav = (page, key) => page.locator('#nav').getByRole('button', { name: en(key), exact: true });

const settings = (extra = '') => `get_settings: () => ({ ignored: [], smartCare: {}, menuBar: false, notifyTrashGb: null, notifyLowDiskGb: null, sounds: false, permanentDelete: false, lastSmartCare: null, language: 'en'${extra} })`;
// The chooser lives on the Disk Map landing; the analysis runs from the Categories view.
const files = (extra = '') => catsMock(extra);
const saved = async (page) => (await calls(page, 'set_settings')).map((c) => c.args.settings.largeFileMb);

test.describe('large-file size', () => {
  test('any size typed under Other… is saved and used by Analyze', async ({ page }) => {
    await boot(page, files(settings(', largeFileMb: 500')));
    await nav(page, 'Mapa do Disco').click();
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
    await page.locator('.lens-views').getByRole('button', { name: en('Categorias'), exact: true }).click();
    await expect(page.locator('.fl-tiles')).toBeVisible({ timeout: 8000 });
    expect((await calls(page, 'lens_large'))[0].args.minMb).toBe(70);
  });

  test('out-of-range or malformed sizes are flagged and never saved; GB accepts a decimal comma', async ({ page }) => {
    await boot(page, files(settings(', largeFileMb: 500')));
    await nav(page, 'Mapa do Disco').click();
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

  test('a saved custom size is shown when the Disk Map opens', async ({ page }) => {
    await boot(page, files(settings(', largeFileMb: 70')));
    await nav(page, 'Mapa do Disco').click();
    const sizes = page.getByRole('group', { name: en('Tamanho mínimo') });
    await expect(sizes.getByRole('button', { name: '70 MB' })).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByRole('textbox', { name: en('Tamanho mínimo personalizado') })).toHaveValue('70');
  });
});
