// Disk Map: navigable bubble map. Only node ids travel; the backend resolves paths and validates each removal.
import { play } from '../sound.js';
import { t, tn, tr } from '../i18n.js';
import { h, mount, sleep, keepFocus } from '../dom.js';
import { icon } from '../art.js';
import { api } from '../api.js';
import { store, bump } from '../store.js';
import { bytesParts, fmtBytes, fmtNum, plural, pct } from '../format.js';
import { confirmDialog, confirmRestart, failuresSheet, stage, checkbox, segmented } from '../ui.js';
import { removeGroups, realFailures, stopDock } from '../actions.js';
import { fitBubbles } from '../pack.js';
import { createReview, openMenu } from './review.js';
import { lensQuickLook, quickLookRow } from '../quicklook.js';
import { createSun } from './lens-sun.js';
import { distributionView } from './dist.js';
import * as files from './files.js';

// How many bubbles the map shows at most; the rest becomes "Other items". In small areas the map shows fewer.
const TOP_MAX = 13, TOP_MIN = 6, TOP_TRY = [13, 12, 11, 10, 9, 8, 7, 6];
const GAP = 10, PAD = 8, R_MIN = 46, R_MAX = 120, F_GOOD = 0.66;
const LIST_CHUNK = 250;

// Session state: survives module switch (the map stays in the backend until the next scan).
const S = { phase: 'idle', roots: null, rootIdx: 0, root: null, vol: null, cache: new Map(), sel: new Set(), hist: [], pos: -1, cur: null, expanded: false, listLimit: LIST_CHUNK, review: null, moved: 0, hasMap: false, icons: new Map(), kids: new Map(), view: 'sun', dist: null, scanId: 0, cats: true, stale: false, handover: false, hint: null };

// The views of the map, in toggle order. A new view = one entry here + its draw function in `drawView`.
const VIEWS = [{ value: 'sun', label: () => t('Anel') }, { value: 'bubbles', label: () => t('Bolhas') }, { value: 'dist', label: () => t('Distribuição') }, { value: 'cats', label: () => t('Categorias') }];
// The distribution comes from the same scan; without it (nothing measured) the option is not offered. The Files
// categories (also worked out from that scan) are offered only for locations that have them.
const hasDist = () => !!(S.dist && S.dist.files > 0);
const viewsNow = () => VIEWS.filter((v) => (v.value !== 'dist' || hasDist()) && (v.value !== 'cats' || S.cats));

// What a destination hint (`store.openSection`, set by the Tools tiles) asks the Categories view to open on. 'cats' = the
// view with its default category. Old `#nav=files` links arrive here as 'cats'.
const HINT_CAT = { large: 'large', dups: 'dups', similar: 'sim', downloads: 'dl', cats: null };

const reducedMotion = () => window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

// ============================================================================================================
// Finder-style icons (own artwork, inline SVG). The gradients live in a single <svg> in the <body>.
// ============================================================================================================
const DEFS = `<svg width="0" height="0" style="position:absolute" aria-hidden="true" focusable="false"><defs>
<linearGradient id="lf-back" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#4ea6f2"/><stop offset="1" stop-color="#1f62c0"/></linearGradient>
<linearGradient id="lf-front" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#9be3ff"/><stop offset=".5" stop-color="#58b8fa"/><stop offset="1" stop-color="#2d8ae6"/></linearGradient>
<linearGradient id="lf-page" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#ffffff"/><stop offset="1" stop-color="#d3dcec"/></linearGradient>
<linearGradient id="lf-fold" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#e4eaf6"/><stop offset="1" stop-color="#a9b8d4"/></linearGradient>
<linearGradient id="lf-app" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#b2a6ff"/><stop offset="1" stop-color="#5568ec"/></linearGradient>
<linearGradient id="lf-box" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#d2c1ff"/><stop offset="1" stop-color="#7455ee"/></linearGradient>
<linearGradient id="lf-disk" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#f4f7fb"/><stop offset="1" stop-color="#a7b4c8"/></linearGradient>
<linearGradient id="lf-vid" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#46587f"/><stop offset="1" stop-color="#1a2542"/></linearGradient>
<linearGradient id="lf-img" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#8adcff"/><stop offset="1" stop-color="#4f8cff"/></linearGradient>
<linearGradient id="lf-zip" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#ffdc94"/><stop offset="1" stop-color="#f0a53c"/></linearGradient>
<linearGradient id="lf-aud" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#ff9ec1"/><stop offset="1" stop-color="#e64980"/></linearGradient>
</defs></svg>`;

const PAGE = '<path d="M16 5h24l14 14v34a6 6 0 0 1-6 6H16a6 6 0 0 1-6-6V11a6 6 0 0 1 6-6z" fill="url(#lf-page)"/><path d="M40 5v10a4 4 0 0 0 4 4h10z" fill="url(#lf-fold)"/><path d="M16.4 5.6h23.2" stroke="#fff" stroke-width="1.2" stroke-linecap="round" opacity=".9"/>';
const FOLDER = '<path fill="url(#lf-back)" d="M5 17a6 6 0 0 1 6-6h12.2a6 6 0 0 1 4.7 2.3l2.4 3.1H53a6 6 0 0 1 6 6v26a6 6 0 0 1-6 6H11a6 6 0 0 1-6-6z"/><rect x="9" y="19" width="46" height="9" rx="2.5" fill="#f1f6ff" opacity=".95"/><path fill="url(#lf-front)" d="M5 29a6 6 0 0 1 6-6h42a6 6 0 0 1 6 6v19a6 6 0 0 1-6 6H11a6 6 0 0 1-6-6z"/><path d="M11.5 23.9h41" stroke="#fff" stroke-opacity=".6" stroke-width="1.4" stroke-linecap="round" fill="none"/>';
const ART = {
  folder: FOLDER,
  home: FOLDER + '<path d="M32 30.5l9.5 8h-2.3V47H34.8v-5.3h-5.6V47h-4.4v-8.5h-2.3z" fill="#fff" opacity=".92"/>',
  drive: '<rect x="5" y="17" width="54" height="31" rx="8" fill="url(#lf-disk)"/><rect x="5" y="39" width="54" height="9" rx="4.5" fill="#7e8ca2" opacity=".35"/><path d="M9 20.4h46" stroke="#fff" stroke-width="1.3" stroke-linecap="round" opacity=".9"/><circle cx="50" cy="43.5" r="2.2" fill="#4ade80"/><path d="M12 43.5h18" stroke="#5b6a82" stroke-width="2.4" stroke-linecap="round"/>',
  doc: PAGE + '<path d="M18 28h28M18 34h28M18 40h20" stroke="#9aa9c4" stroke-width="2.6" stroke-linecap="round"/>',
  image: PAGE + '<rect x="17" y="27" width="30" height="22" rx="3" fill="url(#lf-img)"/><circle cx="25" cy="33.5" r="3" fill="#fff" opacity=".9"/><path d="M17 45l8.5-8 6 5.5 5-4.5 10.5 9.5V46a3 3 0 0 1-3 3H20a3 3 0 0 1-3-3z" fill="#2563c9" opacity=".85"/>',
  video: PAGE + '<rect x="16" y="27" width="32" height="22" rx="4" fill="url(#lf-vid)"/><path d="M29 33l9 5-9 5z" fill="#fff"/>',
  audio: PAGE + '<circle cx="32" cy="38" r="12" fill="url(#lf-aud)"/><path d="M35.5 31v9.2a3 3 0 1 1-1.8-2.7V33l-6 1.3" stroke="#fff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>',
  archive: PAGE + '<rect x="27" y="5" width="10" height="54" fill="url(#lf-zip)" opacity=".95"/><path d="M27 12h10M27 18h10M27 24h10M27 30h10" stroke="#a96a12" stroke-width="1.6" opacity=".55"/><rect x="29" y="38" width="6" height="9" rx="2" fill="#fff" opacity=".9"/>',
  app: '<rect x="7" y="7" width="50" height="50" rx="13" fill="url(#lf-app)"/><path d="M7 20a13 13 0 0 1 13-13h24a13 13 0 0 1 13 13" fill="#fff" opacity=".14"/><path d="M21.5 44.5l10.5-23 10.5 23M25.6 37h12.8" stroke="#fff" stroke-width="3.6" stroke-linecap="round" stroke-linejoin="round" fill="none"/>',
  pkg: '<path d="M8 22l24-12 24 12v21L32 55 8 43z" fill="url(#lf-box)"/><path d="M8 22l24 12 24-12" stroke="#fff" stroke-opacity=".55" stroke-width="1.8" fill="none" stroke-linejoin="round"/><path d="M32 34v21" stroke="#fff" stroke-opacity=".35" stroke-width="1.8"/><path d="M20 16l24 12" stroke="#fff" stroke-opacity=".35" stroke-width="3"/>',
  small: '<g transform="translate(-5 4) scale(.82)">' + PAGE + '</g><g transform="translate(14 -1) scale(.82)">' + PAGE + '<path d="M18 28h28M18 34h28M18 40h20" stroke="#9aa9c4" stroke-width="2.6" stroke-linecap="round"/></g>',
  other: '<circle cx="32" cy="32" r="21" fill="#fff" fill-opacity=".08" stroke="#fff" stroke-opacity=".7" stroke-width="2.6" stroke-dasharray="4.5 5"/><circle cx="22.5" cy="32" r="3" fill="#fff"/><circle cx="32" cy="32" r="3" fill="#fff"/><circle cx="41.5" cy="32" r="3" fill="#fff"/>',
};
const EXT = {
  image: 'png jpg jpeg gif heic heif webp tif tiff bmp svg raw cr2 nef dng psd ai', video: 'mov mp4 m4v avi mkv webm mpg mpeg wmv', audio: 'mp3 wav aac flac m4a aiff aif ogg',
  archive: 'zip tar gz tgz bz2 xz 7z rar dmg iso pkg zst',
};
const EXT_KIND = {};
for (const [k, list] of Object.entries(EXT)) for (const e of list.split(' ')) EXT_KIND[e] = k;

function iconKind(n, root) {
  if (root) return root;
  if (n.kind === 'small') return 'small';
  if (n.kind === 'package') return /\.app$/i.test(n.name) ? 'app' : 'pkg';
  if (n.kind === 'dir') return 'folder';
  const m = /\.([^.]+)$/.exec(n.name);
  return (m && EXT_KIND[m[1].toLowerCase()]) || 'doc';
}

function ensureDefs() {
  if (document.getElementById('lens-defs')) return;
  const tpl = document.createElement('template');
  tpl.innerHTML = DEFS;
  const el = tpl.content.firstElementChild;
  el.id = 'lens-defs';
  document.body.append(el);
}

function svgIcon(kind) {
  const tpl = document.createElement('template');
  tpl.innerHTML = `<svg viewBox="0 0 64 64" aria-hidden="true" focusable="false">${ART[kind] || ART.doc}</svg>`;
  return tpl.content.firstElementChild;
}

// Cache of the real .app icons (path -> data URL | null) and of the requests in flight.
const pendingIcons = new Map();
function wantAppIcon(n, slot) {
  const put = (u) => { if (u && slot.isConnected) { const img = h('img', { class: 'fi-img', src: u, alt: '', draggable: 'false' }); slot.replaceChildren(img); } };
  const hit = S.icons.get(n.path);
  if (hit !== undefined) { put(hit); return; }
  if (!pendingIcons.has(n.path)) {
    pendingIcons.set(n.path, api.lensIcon(n.id).catch(() => null).then((u) => { S.icons.set(n.path, u || null); pendingIcons.delete(n.path); return u || null; }));
  }
  pendingIcons.get(n.path).then(put);
}

// Icon of a node, at `px` pixels. .app bundles swap the generic drawing for the real icon when it arrives.
function nodeIcon(n, px, root) {
  const kind = iconKind(n, root);
  const slot = h('span', { class: 'fi', style: `width:${px}px;height:${px}px` }, svgIcon(kind));
  if (kind === 'app') queueMicrotask(() => wantAppIcon(n, slot));
  return slot;
}
const plainIcon = (kind, px) => h('span', { class: 'fi', style: `width:${px}px;height:${px}px` }, svgIcon(kind));

// The synthetic small-files node comes from the backend with Portuguese text; the other names come from disk.
const nodeName = (n) => {
  if (n.kind !== 'small') return n.name;
  const m = /^([\d.]+) arquivos pequenos$/.exec(n.name); // the number comes formatted in pt-BR by Rust
  return m ? tn(Number(m[1].replace(/\./g, '')), '1 arquivo pequeno', '{n} arquivos pequenos') : tr(n.name);
};

// Name with an ellipsis in the middle, preserving the extension: "CMPurgeableSpaceEntityPa…ntifier".
function midCut(name, cap) {
  if (name.length <= cap) return name;
  if (cap < 4) return name.slice(0, Math.max(1, cap - 1)) + '…';
  const m = /\.[A-Za-z0-9]{1,6}$/.exec(name);
  const ext = m && m.index > 2 ? m[0] : '';
  const tailLen = Math.max(ext.length + 2, Math.round((cap - 1) * 0.34));
  const tail = name.slice(-Math.min(tailLen, cap - 3));
  return name.slice(0, cap - 1 - tail.length) + '…' + tail;
}

// ============================================================================================================
export function enter(ctx) {
  let st = null, cancelled = false, navToken = 0;
  let rows = new Map(), bubs = new Map(), cbs = new Map(), restIds = new Set(), sun = null;
  let selLabel = null, reviewBtn = null, menuBtn = null, distOff = [];
  let catsBusy = false, viewSeg = null, restartBtn = null;
  let shell = null, layoutInfo = null;
  if (S.phase === 'cats') S.phase = S.cur ? 'map' : 'idle'; // left in the middle of the category manager
  if (!['map', 'review', 'done'].includes(S.phase) || (S.phase === 'map' && !S.cur) || (S.phase === 'review' && !S.review)) S.phase = 'idle';

  // Sweep hands over the Downloads duplicates it found: the category manager opens at once, on the stored result (no
  // scan, the map is left as it is). A handover left half-way is dropped on the next entry.
  const hint = store.openSection;
  store.openSection = null;
  const handover = hint === 'handover' && files.adoptHandover();
  if (S.handover && !handover) { S.handover = false; files.resetCats(); }
  S.hint = null;
  if (handover) { S.handover = true; S.phase = 'cats'; }
  else if (Object.hasOwn(HINT_CAT, hint)) {
    S.hint = { cat: HINT_CAT[hint] };
    // A map with categories is already there: open on the Categories view. Otherwise the landing shows, and the first
    // scan opens on it (a location without categories ignores the hint).
    if (S.cats && S.cur && ['map', 'idle'].includes(S.phase) && (S.phase === 'map' || S.hasMap)) { S.phase = 'map'; S.view = 'cats'; applyHint(); }
  }

  const node = (id) => S.cache.get(id);

  function render() {
    ctx.onBack(null);
    if (S.phase === 'map' && S.cur) return renderMap('first');
    dropShell();
    if (S.phase === 'cats') return files.catsScreen(ctx, { back: catsBack });
    if (S.phase === 'review' && S.review) return renderReview();
    ctx.reserveDock(true);
    if (!st) { st = stage('lens', 'lens', 260); mount(ctx.root, st.el); }
    st.busy(false);
    if (S.phase === 'done') return renderDone();
    S.phase = 'idle';
    return renderIdle();
  }

  // A hint is spent once the Categories view has opened for it.
  function applyHint() {
    if (S.hint && S.hint.cat) files.preselect(S.hint.cat);
    S.hint = null;
  }

  // Back from the category manager: the Categories view again, with focus on the tile that was open.
  function catsBack(cat, how) {
    if (S.handover) {
      S.handover = false; files.resetCats();
      if (how === 'back') { ctx.nav('smart'); return; }
      S.phase = 'idle'; st = null; render();
      return;
    }
    S.phase = 'map'; S.view = 'cats'; S.stale = files.treeChanged();
    render();
    const el = ctx.root.querySelector(`[data-fk="tile:${cat}"]`) || ctx.root.querySelector('.cats-host [data-fk^="tile:"]') || ctx.root.querySelector('.cats-host .fl-title');
    if (el) { if (!el.hasAttribute('tabindex') && el.tagName !== 'BUTTON') el.setAttribute('tabindex', '-1'); el.focus({ preventScroll: true }); }
  }

  function dropShell() {
    if (shell && shell.ro) shell.ro.disconnect();
    shell = null; layoutInfo = null; viewSeg = null; restartBtn = null; catsBusy = false;
    dropSun(); dropDist();
  }
  function dropDist() { distOff.splice(0).forEach((f) => f()); }
  function dropSun() { if (sun) sun.destroy(); sun = null; }

  // ---------- selection ----------
  function ancestorsSelected(id) {
    for (let p = node(id)?.parent; p != null; p = node(p)?.parent) if (S.sel.has(p)) return true;
    return false;
  }
  const topSelected = () => [...S.sel].filter((id) => !ancestorsSelected(id));
  function selTotal() {
    let bytes = 0, count = 0;
    for (const id of topSelected()) { bytes += node(id)?.size || 0; count++; }
    return { bytes, count };
  }
  function toggle(id) {
    const n = node(id);
    if (!n || !n.selectable || ancestorsSelected(id)) return;
    if (S.sel.has(id)) S.sel.delete(id);
    else {
      S.sel.add(id);
      // Checking the folder includes everything inside it.
      for (const o of [...S.sel]) if (o !== id && ancestorsSelected(o)) S.sel.delete(o);
    }
    refreshSel();
  }
  function partialIds() {
    const set = new Set();
    for (const id of S.sel) for (let p = node(id)?.parent; p != null; p = node(p)?.parent) set.add(p);
    return set;
  }
  const stateOf = (id, partial) => (S.sel.has(id) || ancestorsSelected(id) ? 'on' : partial.has(id) ? 'mixed' : 'off');

  function refreshSel() {
    if (!S.cur) return;
    const partial = partialIds();
    for (const [id, el] of bubs) {
      if (id === 'other') continue;
      const stt = stateOf(id, partial);
      el.classList.toggle('sel', stt === 'on');
      el.classList.toggle('part', stt === 'mixed');
      el.setAttribute('aria-pressed', String(stt === 'on'));
    }
    for (const [id, cb] of cbs) {
      cb.set(stateOf(id, partial));
      cb.disabled = ancestorsSelected(id) || !node(id).selectable;
    }
    for (const [id, el] of rows) if (id !== 'other') el.classList.toggle('sel', stateOf(id, partial) === 'on');
    if (sun) sun.setSel((id) => stateOf(id, partial));
    const kids = S.cur.children.filter((c) => c.selectable);
    const nSel = kids.filter((c) => stateOf(c.id, partial) === 'on').length;
    if (menuBtn) menuBtn.firstChild.textContent = nSel === 0 ? t('Nenhum') : nSel === kids.length ? t('Tudo') : `${nSel} ${t('de')} ${kids.length}`;
    const { bytes, count } = selTotal();
    if (selLabel) mount(selLabel, h('b', null, count ? plural(count, 'item selecionado', 'itens selecionados') : t('Nenhum item selecionado')), h('i', { class: 'sep' }), h('span', null, fmtBytes(bytes)));
    if (reviewBtn) reviewBtn.disabled = count === 0;
  }

  // ---------- landing ----------
  function rootTitle(r) { return r.isVolume ? r.name : t('Pasta pessoal'); }
  const volName = () => (S.vol.isVolume ? S.vol.name : t('Pasta pessoal')); // translated at display time

  function renderIdle() {
    const pick = h('div', { class: 'lens-roots', role: 'radiogroup', 'aria-label': t('Local para analisar') });
    const drawRoots = () => {
      if (!S.roots) { mount(pick, h('div', { class: 'lens-roots-load' }, h('span', { class: 'spin' }), t('Lendo os locais…'))); return; }
      mount(pick, S.roots.map((r) => {
        const usedPct = pct(r.used, r.total);
        return h('button', { class: 'lens-root', type: 'button', role: 'radio', dataset: { fk: 'root:' + r.index }, 'aria-checked': String(r.index === S.rootIdx), onClick: () => { S.rootIdx = r.index; keepFocus(ctx.root, drawRoots); } },
          h('span', { class: 'lr-ic' }, icon(r.isVolume ? 'disk' : 'folder', 18)),
          h('span', { class: 'lr-main' }, h('b', null, rootTitle(r)), h('small', null, r.total ? t('{used} de {total} usados', { used: fmtBytes(r.used), total: fmtBytes(r.total) }) : r.path),
            r.categories === false ? h('small', { class: 'lr-note' }, t('Só o mapa: este disco não tem categorias de arquivos.')) : null),
          h('span', { class: 'lr-bar' }, h('i', { style: `width:${usedPct}%` })));
      }));
    };
    drawRoots();
    st.show(h('h1', { class: 'h1' }, t('Mapa do Disco')),
      h('p', { class: 'sub' }, t('Veja o que ocupa espaço no Mac em anel, bolhas ou distribuição de tamanhos, encontre duplicados, imagens parecidas e arquivos grandes, e escolha o que mover para o Lixo.')),
      h('p', { class: 'lens-lead' }, t('Analisar')), pick,
      h('div', { class: 'lens-size' }, h('label', { class: 'fl-lab' }, t('Arquivos grandes a partir de')), files.sizeChooser()),
      S.cur && S.phase === 'idle' && S.hasMap ? h('div', { class: 'row-actions', style: 'margin-top:18px' }, h('button', { class: 'btn sm', type: 'button', onClick: () => { S.phase = 'map'; render(); } }, t('Voltar ao mapa'))) : null);
    ctx.setDock({ label: t('Analisar'), mod: 'lens', disabled: !S.roots, onClick: scan });
    if (!S.roots) {
      api.lensRoots().then((r) => { S.roots = r; if (S.rootIdx >= r.length) S.rootIdx = 0; if (ctx.alive && S.phase === 'idle') { drawRoots(); ctx.setDock({ label: t('Analisar'), mod: 'lens', onClick: scan }); } })
        .catch(() => { if (ctx.alive) mount(pick, h('div', { class: 'lens-roots-load' }, t('Não foi possível ler os locais.'), h('button', { class: 'link', type: 'button', onClick: () => { S.roots = null; render(); } }, t('Tentar de novo')))); });
    }
  }

  // ---------- scan ----------
  async function scan() {
    cancelled = false;
    S.phase = 'scanning';
    S.hasMap = false;
    S.dist = null; // belongs to the scan that is about to replace the tree
    S.stale = false;
    files.resetCats(); // the categories belong to the tree that is about to be replaced
    play('start');
    ctx.setBusy(true);
    st.busy(true);
    const ticker = h('div', { class: 'ticker' });
    const count = h('p', { class: 'sub lens-count' });
    st.show(h('h1', { class: 'h1' }, t('Visualizando seu espaço…')), count, ticker);
    ctx.onProgress((p) => { if (p.task === 'lens') { ticker.textContent = p.path || ''; count.textContent = p.bytes ? t('{size} medidos', { size: fmtBytes(p.bytes) }) : ''; } });
    ctx.setDock({ label: t('Parar'), busy: true, mod: 'lens', onClick: () => { cancelled = true; ctx.setDock({ label: t('Parando'), busy: true, disabled: true, mod: 'lens' }); api.cancel().catch(() => {}); } });
    let ok = false;
    try {
      const r = await api.lensScan(S.rootIdx);
      if (!cancelled) {
        const root = S.roots[S.rootIdx];
        S.root = r.root; S.vol = { total: r.volumeTotal, used: r.volumeUsed, name: root.name, isVolume: !!root.isVolume };
        S.scanId++; files.resetCats(); S.cats = r.categories !== false;
        S.cache = new Map([[r.root.id, r.root]]); S.kids = new Map(); S.dist = null; S.sel = new Set(); S.hist = []; S.pos = -1; S.cur = null; S.icons = new Map();
        ok = true;
      }
    } catch (e) { if (!cancelled) play('error'); /* the toast's 'err' is gated on focus, while 'error' is a result cue that also reaches a background window (the two duck each other) */ }
    ctx.setBusy(false);
    if (!ctx.alive) return;
    if (ok) {
      const [loaded, dist] = await Promise.all([load(S.root.id, true), api.lensDistribution().catch(() => null)]);
      if (!ctx.alive) return;
      S.dist = dist;
      if ((S.view === 'dist' && !hasDist()) || (S.view === 'cats' && !S.cats)) S.view = 'sun';
      S.phase = loaded ? 'map' : 'idle';
      S.hasMap = loaded;
      if (loaded && S.hint && S.cats) { S.view = 'cats'; applyHint(); }
      S.hint = null;
      if (loaded) play('found');
    } else S.phase = 'idle';
    render();
  }

  // Scans again from the map (the "map changed" notice, a stale category analysis): back to the scanning screen.
  function rescan() {
    if (catsBusy) return;
    dropShell();
    ctx.reserveDock(true);
    if (!st || !st.el.isConnected) { st = stage('lens', 'lens', 260); mount(ctx.root, st.el); }
    scan();
  }

  // ---------- navigation ----------
  // Loads the children of `id` and makes them the current folder (without drawing). Largest first.
  async function load(id, push) {
    const token = ++navToken;
    let r;
    try { r = await api.lensChildren(id); } catch (e) { return false; }
    if (token !== navToken || !ctx.alive) return false;
    commit(r, id, push);
    return true;
  }
  function commit(r, id, push) {
    r.children.sort((a, b) => b.size - a.size);
    S.cache.set(r.node.id, r.node);
    for (const c of r.children) S.cache.set(c.id, c);
    S.kids.set(r.node.id, r.children);
    if (push) { S.hist = S.hist.slice(0, S.pos + 1); S.hist.push(id); S.pos = S.hist.length - 1; }
    S.cur = r; S.expanded = false; S.listLimit = LIST_CHUNK;
  }

  // Children of any folder for the ring view (cached; also feeds the node cache so selection can walk the ancestors).
  async function kidsOf(id) {
    if (S.kids.has(id)) return S.kids.get(id);
    let r;
    try { r = await api.lensChildren(id); } catch (e) { return null; }
    if (!ctx.alive) return null;
    r.children.sort((a, b) => b.size - a.size);
    for (const c of r.children) if (!S.cache.has(c.id)) S.cache.set(c.id, c);
    S.kids.set(id, r.children);
    return r.children;
  }

  // UI navigation, with transition: dir 'in' = enter (the camera dives into the bubble), 'out' = go up/back.
  async function go(id, { push = true, dir = 'in', from = null } = {}) {
    if (!shell) return false;
    const token = ++navToken;
    const kb = !!(sun && shell.sunHost.contains(document.activeElement));
    const anim = leave(dir, from || bubs.get(id));
    let r;
    try { r = await api.lensChildren(id); } catch (e) { activeLayer().classList.remove('leave-in', 'leave-out'); return false; }
    await anim;
    if (token !== navToken || !ctx.alive || !shell) return false;
    commit(r, id, push);
    renderMap(dir);
    if (kb && sun) sun.focusFirst();
    return true;
  }
  const activeLayer = () => (S.view === 'sun' ? shell.sunHost : shell.layer);  // only used by the two map views
  function leave(dir, fromEl) {
    const layer = activeLayer();
    if (reducedMotion()) return Promise.resolve();
    layer.style.transformOrigin = dir === 'in' && fromEl && fromEl.offsetWidth ? `${fromEl.offsetLeft + fromEl.offsetWidth / 2}px ${fromEl.offsetTop + fromEl.offsetHeight / 2}px` : '50% 50%';
    layer.classList.remove('leave-in', 'leave-out');
    void layer.offsetWidth;
    layer.classList.add(dir === 'in' ? 'leave-in' : 'leave-out');
    return sleep(dir === 'in' ? 300 : 220);
  }
  const canBack = () => S.pos > 0;
  const canFwd = () => S.pos < S.hist.length - 1;
  const goBack = () => { if (canBack()) { S.pos--; go(S.hist[S.pos], { push: false, dir: 'out' }); } };
  const goFwd = () => { if (canFwd()) { S.pos++; go(S.hist[S.pos], { push: false, dir: 'in' }); } };
  const goUp = () => { if (S.cur && S.cur.node.parent != null) go(S.cur.node.parent, { dir: 'out' }); };
  const drill = (n, from) => { if (n && n.drillable) go(n.id, { dir: 'in', from }); };

  // ---------- shared interactions (bubble and row) ----------
  function hover(id, on) {
    const r = rows.get(id), b = bubs.get(id) || (restIds.has(id) ? bubs.get('other') : null);
    if (r) r.classList.toggle('hot', on);
    if (b) b.classList.toggle('hot', on);
    if (sun) sun.hot(id, on);
  }

  const below = (el) => { const r = el.getBoundingClientRect(); return { x: r.left, y: r.bottom + 6 }; };
  const isMenuKey = (e) => e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10');

  function nodeMenu(n, at, opener, mark) {
    const on = S.sel.has(n.id) || ancestorsSelected(n.id);
    const locked = !n.selectable || ancestorsSelected(n.id);
    if (mark) mark.classList.add('ctx-open');
    const from = bubs.get(n.id);
    openMenu({
      at, opener, label: t('Ações de {name}', { name: n.name }), onClose: () => mark && mark.classList.remove('ctx-open'),
      items: [
        { label: S.sel.has(n.id) ? t('Desmarcar') : t('Selecionar'), icon: 'select', selects: S.sel.has(n.id) ? 'off' : 'on', disabled: locked && !on, onSelect: () => toggle(n.id) },
        ...(n.drillable ? [{ label: t('Abrir pasta'), icon: 'folder', onSelect: () => drill(n, from) }] : []),
        { sep: true },
        { label: t('Mostrar no Finder'), icon: 'reveal', onSelect: () => api.lensReveal(n.id).catch(() => {}) },
        { label: t('Visualização Rápida'), icon: 'eye', disabled: !canPreview(n), onSelect: () => lensQuickLook(n.id) },
      ],
    });
  }

  // The synthetic small-files node stands for no file of its own (the backend refuses it too).
  const canPreview = (n) => n.kind !== 'small';

  // One click checks; the second click of a double click undoes the check and the folder opens (as in Finder).
  function clickable(el, n, mark) {
    let pre = null;
    el.addEventListener('click', (e) => {
      if (e.detail > 1) return;
      pre = new Set(S.sel);
      toggle(n.id);
    });
    el.addEventListener('dblclick', (e) => {
      e.stopPropagation();
      if (pre) { S.sel = pre; pre = null; refreshSel(); }
      drill(n, bubs.get(n.id));
    });
    el.addEventListener('contextmenu', (e) => { e.preventDefault(); e.stopPropagation(); nodeMenu(n, { x: e.clientX, y: e.clientY }, null, mark || el); });
    el.addEventListener('mouseenter', () => hover(n.id, true));
    el.addEventListener('mouseleave', () => hover(n.id, false));
    el.addEventListener('focus', () => hover(n.id, true));
    el.addEventListener('blur', () => hover(n.id, false));
    el.addEventListener('keydown', (e) => {
      if (e.target !== el) return;
      if (e.key === 'Enter') { e.preventDefault(); n.drillable ? drill(n, bubs.get(n.id)) : toggle(n.id); }
      // Space previews (quicklook.js); Shift+Space selects, and plain Space still selects where there is nothing to preview.
      else if (e.key === ' ' && (e.shiftKey || !canPreview(n))) { e.preventDefault(); toggle(n.id); }
      else if (isMenuKey(e)) { e.preventDefault(); nodeMenu(n, below(el), el, mark || el); }
    });
  }

  // ---------- left panel ----------
  function drawHead() {
    const { node: cur } = S.cur, atRoot = cur.id === S.root.id;
    mount(shell.headIc, atRoot ? plainIcon(S.vol.isVolume ? 'drive' : 'home', 46) : nodeIcon(cur, 46));
    mount(shell.headT, h('b', { title: cur.path }, atRoot ? volName() : nodeName(cur)),
      h('span', null, fmtBytes(cur.size), h('i', { class: 'sep' }), plural(cur.items, 'item', 'itens')));
  }

  function row(n, i) {
    const partial = partialIds();
    const cb = checkbox(stateOf(n.id, partial), () => toggle(n.id), t('Selecionar {name}', { name: nodeName(n) }));
    if (!n.selectable) { cb.disabled = true; cb.title = n.kind === 'small' ? t('Arquivos pequenos não são listados um a um') : t('Item protegido: não pode ser removido'); }
    cbs.set(n.id, cb);
    const more = h('button', { class: 'icon-btn ln-act', type: 'button', title: t('Mais ações'), 'aria-label': t('Mais ações para {name}', { name: nodeName(n) }), 'aria-haspopup': 'menu',
      onClick: (e) => { e.stopPropagation(); nodeMenu(n, below(more), more, el); } }, icon('more', 16));
    const open = n.drillable ? h('button', { class: 'icon-btn ln-act ln-open', type: 'button', 'aria-label': t('Abrir {name}', { name: nodeName(n) }), title: t('Abrir pasta'),
      onClick: (e) => { e.stopPropagation(); drill(n, bubs.get(n.id)); } }, icon('back', 15)) : null;
    const el = h('div', { class: 'ln-row' + (n.drillable ? ' dir' : '') + (n.selectable ? '' : ' locked'), tabindex: '0', dataset: { id: String(n.id) }, vars: { '--i': String(Math.min(i, 24)) } },
      cb, h('span', { class: 'ln-ic' }, nodeIcon(n, 30)),
      h('span', { class: 'ln-name', title: n.path }, nodeName(n)),
      open, more,
      h('span', { class: 'ln-size' }, fmtBytes(n.size)));
    clickable(el, n);
    if (canPreview(n)) quickLookRow(el, () => lensQuickLook(n.id));
    rows.set(n.id, el);
    return el;
  }

  function otherRow(rest, total) {
    const el = h('button', { class: 'ln-row other', type: 'button', onMouseenter: () => hover('other', true), onMouseleave: () => hover('other', false),
      onClick: () => {
        // drawList rebuilds this very row: a keyboard user (it has focus) gets focus back on the new one.
        const had = document.activeElement === el;
        S.expanded = !S.expanded; drawList();
        const r = rows.get('other');
        if (had && r) r.focus({ preventScroll: true });
      } },
      h('span', { class: 'ln-ic' }, plainIcon('other', 30)),
      h('span', { class: 'ln-name' }, t('Outros itens'), h('small', null, plural(rest, 'item', 'itens'))),
      h('span', { class: 'ln-size' }, fmtBytes(total)),
      h('span', { class: 'ln-chev' + (S.expanded ? ' open' : ''), 'aria-hidden': 'true' }, icon('chevron', 14)));
    rows.set('other', el);
    el.setAttribute('aria-expanded', String(S.expanded));
    return el;
  }

  function drawList() {
    // Only folder navigation staggers the rows (renderMap adds 'swap' back after this); redraws must not replay it.
    shell.listEl.classList.remove('swap');
    rows = new Map(); cbs = new Map();
    const kids = S.cur.children, k = layoutInfo && S.view === 'bubbles' ? layoutInfo.k : Math.min(TOP_MAX, kids.length);
    const head = kids.slice(0, k), rest = kids.slice(k);
    restIds = new Set(rest.map((c) => c.id));
    const out = head.map(row);
    if (rest.length) {
      out.push(otherRow(rest.length, rest.reduce((a, c) => a + c.size, 0)));
      if (S.expanded) {
        out.push(...rest.slice(0, S.listLimit).map((n, i) => row(n, i)));
        if (rest.length > S.listLimit) out.push(h('div', { class: 'rv-more' }, h('button', { class: 'btn sm', type: 'button', onClick: () => {
          // The button is replaced by the new rows: focus goes to the first of them instead of falling to <body>.
          const first = rest[S.listLimit];
          S.listLimit += LIST_CHUNK;
          drawList();
          const n = first && rows.get(first.id);
          if (n) n.focus();
        } }, `${t('Mostrar mais')} (${plural(rest.length - S.listLimit, 'item', 'itens')})`)));
      }
    }
    if (!kids.length) out.push(h('div', { class: 'rv-empty' }, t('Esta pasta está vazia.')));
    mount(shell.listEl, out);
    refreshSel();
  }

  // ---------- path (Finder style) ----------
  function crumbsEl() {
    const cr = S.cur.crumbs;
    const show = cr.length > 3 ? [cr[0], null, ...cr.slice(-2)] : cr;
    const out = [];
    show.forEach((c, i) => {
      if (i) out.push(h('span', { class: 'crumb-sep', 'aria-hidden': 'true' }, icon('back', 11)));
      if (!c) { out.push(h('span', { class: 'crumb dots', title: cr.slice(1, -2).map((x) => x.name).join(' › ') }, '…')); return; }
      const last = c.id === S.cur.node.id, isRoot = c.id === S.root.id;
      const label = isRoot ? volName() : c.name;
      out.push(h('button', { class: 'crumb' + (last ? ' cur' : ''), type: 'button', title: label, 'aria-current': last ? 'page' : null, disabled: last, onClick: () => go(c.id, { dir: 'out' }) },
        plainIcon(isRoot ? (S.vol.isVolume ? 'drive' : 'home') : 'folder', 17), h('span', null, label)));
    });
    return out;
  }

  // ---------- map ----------
  // Chooses how many bubbles fit at a comfortable size, and positions them. Returns null if the map has no size yet.
  function computeLayout() {
    const w = shell.mapEl.clientWidth, hgt = shell.mapEl.clientHeight;
    if (w < 80 || hgt < 80) return null;
    const kids = S.cur.children;
    if (!kids.length) return { w, h: hgt, k: 0, items: [] };
    const cands = [...new Set(TOP_TRY.map((k) => Math.min(k, kids.length)))];
    let best = null;
    for (const k of cands) {
      const items = kids.slice(0, k).map((n) => ({ n, id: n.id, size: n.size, bytes: n.size, other: false }));
      const rest = kids.slice(k);
      if (rest.length) {
        const total = rest.reduce((a, c) => a + c.size, 0);
        // The radius of "Other items" is capped: the summary bubble must not steal the spotlight from the largest ones.
        items.push({ n: null, id: 'other', size: Math.min(total, kids[0].size * 0.35), bytes: total, other: true, count: rest.length });
      }
      items.sort((a, b) => b.size - a.size);
      const res = fitBubbles(items, w, hgt, { gap: GAP, pad: PAD, rMin: R_MIN, rMax: R_MAX });
      best = { w, h: hgt, k, items, f: res.f };
      if (res.f >= F_GOOD || k <= TOP_MIN) break;
    }
    return best;
  }

  function bubble(it, i) {
    const r = it.r, n = it.n, other = it.other;
    const full = other ? t('Outros itens ({n})', { n: fmtNum(it.count) }) : nodeName(n);
    const label = full;
    const sizeText = fmtBytes(it.bytes);
    const tier = r >= 84 ? 'l' : r >= 62 ? 'm' : r >= 42 ? 's' : 'xs';
    const showName = r >= 40;
    const fs = tier === 'l' ? 13.5 : tier === 'm' ? 12.5 : 11.5;
    const cap = Math.max(4, Math.floor((r * 1.7) / (fs * 0.56)));
    const px = Math.round(Math.min(Math.max(r * (showName ? 0.56 : 0.7), 24), 66));
    const el = h('div', {
      class: `bub t-${tier} k-${other ? 'other' : n.kind}${!other && !n.selectable ? ' locked' : ''}`, role: 'button', tabindex: '0',
      'aria-label': `${label}, ${sizeText}${!other && n.drillable ? ', ' + t('pasta') : ''}`, title: `${label} · ${sizeText}`,
      style: `left:${(it.x - r).toFixed(1)}px;top:${(it.y - r).toFixed(1)}px;width:${(2 * r).toFixed(1)}px;height:${(2 * r).toFixed(1)}px`, vars: { '--i': String(i) },
    },
    h('span', { class: 'bub-body' },
      h('span', { class: 'bub-in' },
        other ? plainIcon('other', px) : nodeIcon(n, px),
        showName ? h('span', { class: 'bub-name', style: `font-size:${fs}px` }, other ? (cap >= full.length ? full : cap >= 12 ? t('Outros itens') : t('Outros')) : midCut(label, cap)) : null,
        h('span', { class: 'bub-size' }, sizeText)),
      !other && !n.selectable && n.kind !== 'small' ? h('span', { class: 'bub-lock', 'aria-hidden': 'true' }, icon('lock', 11)) : null,
      !other ? h('span', { class: 'bub-check', 'aria-hidden': 'true' }, icon('check', 14)) : null));
    bubs.set(it.id, el);
    if (other) {
      el.addEventListener('click', (e) => { e.stopPropagation(); S.expanded = true; drawList(); const r0 = rows.get('other'); if (r0) r0.scrollIntoView({ block: 'start', behavior: reducedMotion() ? 'auto' : 'smooth' }); });
      el.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); el.click(); } });
      el.addEventListener('mouseenter', () => hover('other', true));
      el.addEventListener('mouseleave', () => hover('other', false));
    } else clickable(el, n);
    return el;
  }

  // Draws the chosen view of the current folder. The bubble layer and the ring host share the enter/leave classes.
  function drawMap(dir) {
    for (const l of [shell.layer, shell.sunHost]) { l.classList.remove('leave-in', 'leave-out', 'enter-in', 'enter-out', 'still'); l.style.transformOrigin = ''; }
    const isSun = S.view === 'sun', isDist = S.view === 'dist', isCats = S.view === 'cats';
    shell.body.classList.toggle('dist', isDist); shell.body.classList.toggle('cats', isCats); shell.el.classList.toggle('cats', isCats);
    shell.mapEl.hidden = isDist || isCats; shell.distHost.hidden = !isDist; shell.catsHost.hidden = !isCats;
    if (isCats) { dropSun(); dropDist(); drawCats(); return; }
    if (isDist) { dropSun(); drawDist(); return; }
    dropDist();
    shell.layer.hidden = isSun; shell.sunHost.hidden = !isSun;
    shell.layer.setAttribute('aria-hidden', String(isSun));
    bubs = new Map();
    dropSun();
    if (isSun) { drawSun(dir); return; }
    drawBubbles(dir);
  }

  // The distribution is built once per visit to the view; it does not depend on the current folder.
  function drawDist() {
    if (shell.distHost.firstChild) return;
    shell.empty.hidden = true;
    mount(shell.distHost, distributionView({ dist: S.dist, onCleanup: (f) => distOff.push(f) }));
  }

  // The categories are worked out from this scan's stored tree; built once per visit to the view.
  function drawCats() {
    if (shell.catsHost.firstChild) return;
    shell.empty.hidden = true;
    files.catsPane(ctx, {
      host: shell.catsHost, scanId: S.scanId, home: !S.vol.isVolume, locName: volName(),
      onOpen: (cat) => { S.phase = 'cats'; files.openCat(cat); render(); },
      onRescan: rescan, onRun: setCatsBusy,
    });
  }
  // While the analysis runs the view cannot change under it (aria-disabled keeps focus where it is).
  function setCatsBusy(b) {
    catsBusy = b;
    const mark = (x) => { if (b) x.setAttribute('aria-disabled', 'true'); else x.removeAttribute('aria-disabled'); };
    if (viewSeg) viewSeg.querySelectorAll('button').forEach(mark);
    if (restartBtn) mark(restartBtn);
  }

  function drawSun(dir) {
    const layer = shell.sunHost;
    layoutInfo = null;
    shell.empty.hidden = true;
    shell.size = [shell.mapEl.clientWidth, shell.mapEl.clientHeight];
    if (shell.size[0] < 80 || shell.size[1] < 80) { mount(layer); return; }
    const cur = S.cur.node, atRoot = cur.id === S.root.id;
    sun = createSun(layer, {
      cur: S.cur, title: atRoot ? volName() : nodeName(cur), up: cur.parent != null, name: nodeName, kidsOf,
      onDrill: (n) => drill(n, null), onUp: goUp, onToggle: (n) => toggle(n.id),
      onMenu: (n, at, opener, mark) => nodeMenu(n, at, opener, mark), onPreview: (n) => lensQuickLook(n.id), canPreview,
      onHot: (id, on) => { const r = rows.get(id); if (r) r.classList.toggle('hot', on); }, reduced: reducedMotion,
    });
    refreshSel();
    if (dir === 'resize' || reducedMotion()) layer.classList.add('still');
    else { void layer.offsetWidth; layer.classList.add(dir === 'out' ? 'enter-out' : 'enter-in'); }
  }

  function drawBubbles(dir) {
    const layer = shell.layer;
    layoutInfo = computeLayout();
    if (!layoutInfo) { mount(layer); return; }
    const els = layoutInfo.items.map(bubble);
    mount(layer, els);
    shell.empty.hidden = layoutInfo.items.length > 0;
    shell.size = [layoutInfo.w, layoutInfo.h];
    if (dir === 'resize' || reducedMotion()) layer.classList.add('still');
    else {
      void layer.offsetWidth;
      layer.classList.add(dir === 'out' ? 'enter-out' : 'enter-in');
    }
  }

  // ---------- results screen assembly ----------
  function buildShell() {
    ensureDefs();
    const { node: root } = { node: S.root }, vol = S.vol;
    const usedPct = pct(vol.used, vol.total), rootPct = Math.min(usedPct, pct(root.size, vol.total));

    const volCard = h('div', { class: 'lens-vol' },
      h('div', { class: 'lv-top' }, h('b', null, volName()), h('span', null, vol.total ? t('{used} de {total} usados', { used: fmtBytes(vol.used), total: fmtBytes(vol.total) }) : t('{size} analisados', { size: fmtBytes(root.size) }))),
      h('div', { class: 'lv-bar', role: 'img', 'aria-label': t('{pct}% do volume em uso', { pct: Math.round(usedPct) }) }, h('i', { class: 'used', style: `width:${usedPct}%` }), h('i', { class: 'mine', style: `width:${rootPct}%` })));

    menuBtn = h('button', { class: 'ln-select', type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false', onClick: () => {
      const kids = S.cur.children.filter((c) => c.selectable);
      const partial = partialIds();
      const nSel = kids.filter((c) => stateOf(c.id, partial) === 'on').length;
      menuBtn.setAttribute('aria-expanded', 'true');
      openMenu({
        at: below(menuBtn), opener: menuBtn, label: t('Selecionar'), onClose: () => menuBtn.setAttribute('aria-expanded', 'false'),
        items: [
          { label: t('Nenhum'), checked: nSel === 0, onSelect: () => { for (const c of S.cur.children) S.sel.delete(c.id); refreshSel(); } },
          { label: t('Tudo'), checked: kids.length > 0 && nSel === kids.length, onSelect: () => { for (const c of S.cur.children) if (c.selectable && !ancestorsSelected(c.id)) S.sel.add(c.id); refreshSel(); } },
        ],
      });
    } }, h('span', null, t('Nenhum')), icon('chevron', 13));

    const headIc = h('span', { class: 'll-ic' }), headT = h('div', { class: 'll-t' });
    const listEl = h('div', { class: 'ln-rows' });
    const listCard = h('div', { class: 'lens-list' },
      h('div', { class: 'll-head' }, headIc, headT),
      h('div', { class: 'll-sel' }, h('span', null, t('Selecionar:')), menuBtn),
      listEl);

    const layer = h('div', { class: 'bub-layer', role: 'group', 'aria-label': t('Mapa de bolhas') });
    layer.addEventListener('dblclick', (e) => { if (e.target === layer) goUp(); });
    const sunHost = h('div', { class: 'sun-host', hidden: S.view !== 'sun' });
    const empty = h('div', { class: 'map-empty', hidden: true }, t('Nada para mostrar aqui.'));
    const mapEl = h('div', { class: 'lens-map' }, layer, sunHost, empty);
    const distHost = h('div', { class: 'dist-host', hidden: true });
    const catsHost = h('div', { class: 'cats-host', role: 'region', 'aria-label': t('Categorias'), dataset: { mod: 'files' }, hidden: true });
    // Bubbles only: in the ring the first click already drills, so a second click would land here and go up.
    mapEl.addEventListener('dblclick', (e) => { if (e.target === mapEl && S.view === 'bubbles') goUp(); });

    const backBtn = h('button', { class: 'nav-arrow', type: 'button', 'aria-label': t('Voltar'), title: t('Voltar') + ' (⌘[)', onClick: goBack }, icon('back', 16));
    const fwdBtn = h('button', { class: 'nav-arrow fwd', type: 'button', 'aria-label': t('Avançar'), title: t('Avançar') + ' (⌘])', onClick: goFwd }, icon('back', 16));
    const crumbs = h('nav', { class: 'crumbs', 'aria-label': t('Caminho') });
    restartBtn = h('button', { class: 'btn sm ghost', type: 'button', onClick: async () => { if (catsBusy) return; if (await confirmRestart('lens')) { S.phase = 'idle'; S.hasMap = true; st = null; render(); } } }, icon('back', 14), t('Recomeçar'));
    viewSeg = segmented(viewsNow().map((v) => ({ value: v.value, label: v.label() })), S.view, (v) => { S.view = v; if (shell && S.cur) { shell.distHost.replaceChildren(); shell.catsHost.replaceChildren(); drawMap('in'); drawList(); } }, t('Visualização do mapa'));
    viewSeg.classList.add('lens-views');
    viewSeg.addEventListener('click', (e) => { if (catsBusy) { e.stopPropagation(); e.preventDefault(); } }, true);
    const nav = h('div', { class: 'lens-nav' }, backBtn, fwdBtn, crumbs, viewSeg);

    selLabel = h('div', { class: 'lens-sel', 'aria-live': 'polite' });
    reviewBtn = h('button', { class: 'btn primary lens-review', type: 'button', disabled: true, onClick: review }, t('Revisar e Remover'));

    const body = h('div', { class: 'lens-body' },
      h('aside', { class: 'lens-left' }, volCard, listCard),
      h('div', { class: 'lens-right' }, nav, mapEl, distHost, catsHost));
    const el = h('section', { class: 'lens', dataset: { mod: 'lens' }, 'aria-label': t('Mapa do Disco'), tabindex: '-1' },
      h('div', { class: 'lens-top' }, restartBtn,
        h('div', { class: 'lens-stale', role: 'status' }, S.stale ? [h('span', null, t('O mapa mudou: analise de novo para ver o resultado.')), h('button', { class: 'btn sm', type: 'button', onClick: rescan }, t('Analisar de novo'))] : null)),
      body,
      h('div', { class: 'lens-foot' }, selLabel, reviewBtn));
    el.addEventListener('keydown', (e) => {
      const tg = e.target;
      if (tg instanceof HTMLInputElement || tg instanceof HTMLTextAreaElement || S.view === 'dist' || S.view === 'cats') return;
      if (e.key === 'Backspace' || (e.metaKey && e.key === 'ArrowUp')) { e.preventDefault(); goUp(); }
      else if (e.key === 'Escape' && !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey && !e.defaultPrevented) { e.preventDefault(); goUp(); }
      else if (e.metaKey && e.key === '[') { e.preventDefault(); goBack(); }
      else if (e.metaKey && e.key === ']') { e.preventDefault(); goFwd(); }
    });
    el.addEventListener('click', (e) => { if (e.target.closest('button, [role="button"], .ln-row, .cb, a, input')) return; el.focus({ preventScroll: true }); });
    shell = { el, body, layer, sunHost, mapEl, distHost, catsHost, empty, listEl, headIc, headT, crumbs, backBtn, fwdBtn, size: [0, 0], ro: null };
    mount(ctx.root, el);

    // The drawing depends on the map size: redraws (without animation) when the window changes.
    let raf = 0;
    shell.ro = new ResizeObserver(() => {
      if (S.view === 'dist' || S.view === 'cats') return; // the charts and the categories follow their own width
      const w = mapEl.clientWidth, hh = mapEl.clientHeight;
      if (Math.abs(w - shell.size[0]) < 2 && Math.abs(hh - shell.size[1]) < 2) return;
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => { if (shell && shell.el === el && S.cur) { drawMap('resize'); drawList(); } });
    });
    shell.ro.observe(mapEl);
  }

  function renderMap(dir = 'first') {
    st = null;
    ctx.reserveDock(false);
    ctx.setDock(null);
    if (!shell || !shell.el.isConnected) { dropShell(); buildShell(); dir = 'first'; }
    drawHead();
    mount(shell.crumbs, crumbsEl());
    shell.backBtn.disabled = !canBack();
    shell.fwdBtn.disabled = !canFwd();
    drawMap(dir === 'first' ? 'in' : dir);
    drawList();
    shell.listEl.scrollTop = 0;
    shell.listEl.classList.remove('swap'); void shell.listEl.offsetWidth; shell.listEl.classList.add('swap');
    if (!shell.el.contains(document.activeElement) || document.activeElement === document.body) shell.el.focus({ preventScroll: true });
  }

  // ---------- review and removal ----------
  async function review() {
    const ids = topSelected();
    if (!ids.length) return;
    let res;
    try { res = await api.lensReview(ids); } catch (e) { return; }
    if (!ctx.alive) return;
    S.review = { result: res, sel: new Set(res.groups.flatMap((g) => g.items.map((i) => i.id))) };
    S.phase = 'review';
    render();
  }

  function renderReview() {
    st = null;
    ctx.reserveDock(false);
    ctx.setDock(null);
    const { result, sel } = S.review;
    const back = () => { S.phase = 'map'; render(); };
    const rv = createReview({
      result, sel, mod: 'lens', title: t('Mapa do Disco'),
      subtitle: `${t('Revisar e Remover')} · ${plural(result.groups.reduce((a, g) => a + g.items.length, 0), 'item', 'itens')} · ${fmtBytes(result.total)}`,
      actionLabel: t('Mover para o Lixo'), showAge: true, emptyText: t('Nada selecionado.'),
      onBack: back, onAction: () => move(),
    });
    mount(ctx.root, rv.el);
    ctx.onBack(back);
  }

  async function move() {
    const { result, sel } = S.review;
    let bytes = 0, count = 0;
    for (const g of result.groups) for (const i of g.items) if (sel.has(i.id)) { bytes += i.size; count++; }
    if (!count) return;
    const ok = await confirmDialog({
      title: tn(count, 'Mover 1 item para o Lixo?', 'Mover {n} itens para o Lixo?'),
      permanentTitle: tn(count, 'Apagar 1 item definitivamente?', 'Apagar {n} itens definitivamente?'),
      body: [t('{size} serão enviados ao Lixo. Você pode restaurá-los de lá ', { size: fmtBytes(bytes) }), h('strong', null, t('até esvaziar a Lixeira')), '.'],
      confirm: t('Mover para o Lixo'), glyph: 'trash', mod: 'lens',
      permanentChoice: true, permanentDefault: !!(store.settings && store.settings.permanentDelete),
    });
    if (!ok) return;
    const permanent = ok === 'permanent';
    ctx.setBusy(true);
    ctx.reserveDock(true);
    st = stage('lens', 'lens', 260); mount(ctx.root, st.el); st.busy(true);
    st.show(h('h1', { class: 'h1' }, permanent ? t('Apagando…') : t('Movendo para o Lixo…')), h('p', { class: 'sub' }, plural(count, 'item', 'itens') + '.'));
    const sd = stopDock(ctx, 'lens');
    const res = await removeGroups(result, sel, (g, status, info) => { if (status !== 'run') sd.progress(info.done / info.total); }, { permanent, stopped: sd.stopped });
    bump(); store.trash = null;
    S.moved = res.handled; S.failed = res.failures.length; S.permanent = permanent; S.phase = 'done'; S.review = null; S.sel = new Set();
    // The map only goes away when something was actually removed; otherwise it is still accurate.
    S.changed = res.okIds.size > 0;
    if (S.changed) { S.hasMap = false; S.cur = null; files.resetCats(); }
    // A bare Stop already sounded 'stop': no 'error' on top, and the items the user chose to leave are not failures.
    const real = realFailures(res.failures);
    if (res.handled) play('clean'); else if (!sd.stopped() || real.length) play('error');
    ctx.setBusy(false);
    ctx.refreshDisk();
    if (!ctx.alive) return;
    render();
    if (real.length) failuresSheet(real);
  }

  function renderDone() {
    st.show(h('div', { class: 'big' }, bytesParts(S.moved).value, h('small', null, bytesParts(S.moved).unit)), h('div', { class: 'big-cap' }, S.permanent ? t('apagados definitivamente') : t('movidos para o Lixo')),
      h('p', { class: 'sub' }, [
        // With nothing moved, "Empty the Trash" and "the map changed" would be wrong.
        S.moved === 0 ? t('Nada foi movido.') : (S.permanent ? t('O espaço já foi liberado.') : t('Esvazie a Lixeira para liberar o espaço no disco.')) + (S.changed ? ' ' + t('O mapa mudou: analise de novo para ver o resultado.') : ''),
        S.failed ? ' ' + tn(S.failed, '{n} item não foi removido.', '{n} itens não foram removidos.') : '',
      ]),
      h('div', { class: 'row-actions' },
        h('button', { class: 'btn', type: 'button', onClick: () => api.revealLog().catch(() => {}) }, icon('log', 15), t('Ver log')),
        S.permanent || S.moved === 0 ? null : h('button', { class: 'btn', type: 'button', onClick: () => ctx.nav('trash') }, icon('trash', 15), t('Ir para a Lixeira')),
        h('button', { class: 'btn primary', type: 'button', onClick: () => { S.phase = 'idle'; st = null; render(); } }, t('Concluir'))));
    st.succeeded(S.moved > 0); // celebrated only when something was actually handled
    ctx.setDock(null);
  }

  render();
}
