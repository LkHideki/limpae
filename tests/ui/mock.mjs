import { DICT } from '../../ui/js/i18n/dict/index.js';
// A fake `window.__TAURI__` installed before the app loads. Every invoke is recorded in `window.__calls`;
// `handlers` (JS source of an object literal of functions, evaluated in the page) override the defaults.
// `nativeMenu: true` adds a fake `window.__TAURI__.menu` (+ `dpi`): every popup is recorded in `window.__menus` as
// { items: [{ kind, text, enabled, checked, action }], at }; a test picks an item with `window.__menus[i].items[j].action()`.
export async function boot(page, handlers = '{}', { storage = {}, hash = '', nativeMenu = false } = {}) {
  await page.addInitScript(({ handlers, storage, nativeMenu }) => {
    for (const [k, v] of Object.entries(storage)) localStorage.setItem(k, v);
    const calls = [];
    window.__calls = calls;
    const settings = { ignored: [], smartCare: {}, menuBar: false, notifyTrashGb: null, notifyLowDiskGb: null, sounds: false, permanentDelete: false, lastSmartCare: null, language: 'en' };
    const defaults = {
      get_settings: () => settings,
      set_settings: () => null,
      disk_overview: () => ({ total: 500e9, free: 120e9, used: 380e9, fda: true }),
      list_ignored: () => [],
      cloud_scan: () => ({ total: 0, needsFda: false, groups: [] }),
      cloud_optimize_status: () => null,
      trash_history: () => [],
      health: () => ({ score: 90, level: 'Excelente', model: 'MacBook Pro', diskTotal: 500e9, diskFree: 120e9, factors: [] }),
      activity: () => ({ totalFreed: 0, monthFreed: 0, items: 0, lastCleanup: null, days: [] }),
    };
    // eslint-disable-next-line no-new-func
    const custom = new Function('return (' + handlers + ')')();
    window.__TAURI__ = {
      core: {
        invoke(cmd, args) {
          calls.push({ cmd, args: args === undefined ? null : JSON.parse(JSON.stringify(args)) });
          const f = custom[cmd] || defaults[cmd];
          if (!f) return Promise.resolve(null);
          try { return Promise.resolve(f(args, calls)); } catch (e) { return Promise.reject(e); }
        },
      },
      // Handlers are kept in `window.__ev` so a test can emit a shell event (e.g. the menu bar's `navigate`).
      event: { listen: (name, cb) => { (window.__ev = window.__ev || {})[name] = cb; return Promise.resolve(() => {}); } },
    };
    if (nativeMenu) {
      window.__menus = [];
      const item = (kind) => ({ new: (o) => Promise.resolve({ kind, ...o, close: () => Promise.resolve() }) });
      window.__TAURI__.menu = {
        MenuItem: item('MenuItem'),
        CheckMenuItem: item('CheckMenuItem'),
        PredefinedMenuItem: { new: (o) => Promise.resolve({ kind: 'Predefined', text: o.item, close: () => Promise.resolve() }) },
        Menu: { new: ({ items }) => Promise.resolve({ items, close: () => Promise.resolve(), popup: (at) => { window.__menus.push({ items, at: at || null }); return Promise.resolve(); } }) },
      };
      window.__TAURI__.dpi = { LogicalPosition: class { constructor(x, y) { this.type = 'Logical'; this.x = x; this.y = y; } } };
    }
  }, { handlers, storage, nativeMenu });
  await page.goto('/index.html' + hash);
  await page.locator('#nav .nav-item').first().waitFor();
}

export const calls = (page, cmd) => page.evaluate((c) => window.__calls.filter((x) => x.cmd === c), cmd);

// ---- The Disk Map page with its Categories view (the former Files module) ----
const EMPTY_RES = '({ groups: [], total: 0, needsFda: false })';
const MAP_NODE = (id, name, extra = {}) => ({ id, parent: 1, name, path: '/Users/u/' + name, size: 5e6, isDir: false, kind: 'file', items: 0, selectable: true, drillable: false, ...extra });
const MAP_ROOT = MAP_NODE(1, 'u', { parent: null, isDir: true, kind: 'dir', items: 4, drillable: true, size: 100e6 });
const MAP_TREE = { 1: { node: MAP_ROOT, crumbs: [{ id: 1, name: 'u' }], children: [MAP_NODE(3, 'movie.mov', { size: 40e6 })] } };

// Handlers (JS source of an object literal) for the Disk Map on the home folder, with empty results for the four
// categories computed from its scan. `extra` (entries `name: fn, ...`) replaces or adds handlers.
export const catsMock = (extra = '') => `{
  lens_roots: () => [{ index: 0, path: '/Users/u', root: null, isVolume: false, total: 1e9, used: 5e8, name: 'u' }],
  lens_scan: () => ({ root: ${JSON.stringify(MAP_ROOT)}, nodes: 20, treeBytes: 100, volumeTotal: 1e9, volumeUsed: 5e8 }),
  lens_children: ({ nodeId }) => (${JSON.stringify(MAP_TREE)})[nodeId],
  lens_large: () => ${EMPTY_RES}, lens_downloads: () => ${EMPTY_RES}, lens_duplicates: () => ${EMPTY_RES}, lens_similar: () => ${EMPTY_RES},
  ${extra}
}`;

// Opens the Disk Map, scans, shows the Categories view and waits for its tiles.
export async function openCats(page, { timeout = 8000 } = {}) {
  const en = (key) => DICT[key]?.en ?? key;
  await page.locator('#nav').getByRole('button', { name: en('Mapa do Disco'), exact: true }).click();
  await page.locator('#dock .go').click();
  await page.locator('.lens-views').waitFor({ timeout });
  await page.locator('.lens-views').getByRole('button', { name: en('Categorias'), exact: true }).click();
  await page.locator('.fl-tiles').waitFor({ timeout });
}

// boot + openCats: the Files categories as they are reached now.
export async function scanCats(page, extra = '', opts) {
  await boot(page, catsMock(extra), opts);
  await openCats(page);
}
