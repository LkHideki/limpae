// Disk Map › ring view: a sunburst of the current folder. Only data from the backend is drawn (lens_children, through
// `kidsOf`); the view fetches the inner rings lazily and never acts on paths: every action goes through the callbacks.
import { h, s, mount } from '../dom.js';
import { t, lazyIntl } from '../i18n.js';
import { fmtBytes, fmtNum } from '../format.js';

const DEPTH = 3;               // rings below the current folder
const BUDGET = 600;            // nodes fetched at most per drawing
const MIN_DEG = 1.2;           // slivers below this merge into "Other items"
const FETCH_DEG = 3;           // a folder narrower than this does not get its children fetched
const MAX_SEGS = 40;           // segments per parent, the rest merges into "Other items"
const CONCURRENCY = 4;
const GAP = 2;                 // surface-colored gap between segments, in px

// Branch hues, in fixed order; validated with the dataviz palette check (dark mode: lightness band, chroma, contrast
// against the surface; the adjacent deutan pair stays distinguishable through gaps, tooltip and the legend).
export const HUES = ['#8b6cff', '#d97c4a', '#12a9c8', '#d9609b', '#7fae45'];
const NEUTRAL = '#8a96ab';
const LIGHTEN = [0, 0.2, 0.36]; // ring 1, 2, 3: lighter steps of the same hue

const pctFmt = lazyIntl('NumberFormat', { style: 'percent', maximumFractionDigits: 1 });
const sharePct = (x) => (!x ? pctFmt.format(0) : x < 0.0005 ? '< ' + pctFmt.format(0.001) : pctFmt.format(x));

function mix(hex, k) {
  const n = parseInt(hex.slice(1), 16);
  const c = [n >> 16, (n >> 8) & 255, n & 255].map((v) => Math.round(v + (255 - v) * k));
  return `rgb(${c[0]},${c[1]},${c[2]})`;
}

const rad = (deg) => (deg * Math.PI) / 180;
const pt = (cx, cy, r, a) => [cx + r * Math.cos(a), cy + r * Math.sin(a)];

/** Ring sector between radii r0 and r1, angles a0..a1 in radians (a full turn is clamped so the arc stays defined). */
export function sector(cx, cy, r0, r1, a0, a1) {
  const a = Math.min(a1, a0 + Math.PI * 2 - 1e-4);
  const big = a - a0 > Math.PI ? 1 : 0;
  const [x0, y0] = pt(cx, cy, r1, a0), [x1, y1] = pt(cx, cy, r1, a), [x2, y2] = pt(cx, cy, r0, a), [x3, y3] = pt(cx, cy, r0, a0);
  const f = (v) => v.toFixed(2);
  return `M${f(x0)},${f(y0)}A${r1},${r1} 0 ${big} 1 ${f(x1)},${f(y1)}L${f(x2)},${f(y2)}A${r0},${r0} 0 ${big} 0 ${f(x3)},${f(y3)}Z`;
}

/**
 * createSun(host, opts) draws the ring view into `host` and returns { destroy, setSel, hot, focusFirst, redraw }.
 * opts: cur ({ node, children }), title (name of the current folder), up (can go up), name(n), kidsOf(id) → Promise<children|null>,
 *       onDrill(n), onUp(), onToggle(n), onMenu(n, at, opener, mark), onPreview(n), canPreview(n), onHot(id, on), reduced().
 */
export function createSun(host, o) {
  const LEG_H = 34; // the legend's row under the chart
  let alive = true, gen = 0, selFn = () => 'off';
  const segs = new Map();           // id → seg
  const all = [];
  let tipHost = null, tip = null, legend = null, svg = null, center = null;

  const sizeOf = (n) => n.size || 0;

  function build() {
    const myGen = ++gen;
    segs.clear(); all.length = 0;
    const W = Math.max(120, host.clientWidth), Hh = Math.max(120, host.clientHeight - LEG_H);
    const cx = W / 2, cy = Hh / 2, R = Math.max(40, Math.min(W, Hh) / 2 - 6);
    const r0 = Math.max(46, R * 0.25), ring = (R - r0) / DEPTH;
    const cur = o.cur, total = Math.max(cur.node.size || 0, cur.children.reduce((a, c) => a + sizeOf(c), 0)) || 1;

    svg = s('svg', { class: 'sun-svg', width: W, height: Hh, viewBox: `0 0 ${W} ${Hh}`, role: 'group', 'aria-label': t('Gráfico em anel do espaço') });
    const gSeg = s('g', { class: 'sun-segs' });
    svg.append(gSeg);

    // ---- centre: the current folder; click/Enter goes up one level ----
    const nm = o.title, cap = Math.max(8, Math.floor((r0 * 1.7) / 7.2));
    const short = nm.length > cap ? nm.slice(0, cap - 1) + '…' : nm;
    center = s('g', { class: 'sun-center' + (o.up ? ' up' : ''), role: 'button', tabindex: o.up ? '0' : '-1', 'aria-disabled': o.up ? null : 'true',
      'aria-label': `${nm}, ${fmtBytes(cur.node.size)}${o.up ? ', ' + t('Subir um nível') : ''}` },
    s('circle', { cx, cy, r: r0 - GAP / 2 }),
    s('text', { class: 'sun-c-name', x: cx, y: cy - 3, 'text-anchor': 'middle' }, short),
    s('text', { class: 'sun-c-size', x: cx, y: cy + 15, 'text-anchor': 'middle' }, fmtBytes(cur.node.size)));
    if (o.up) {
      center.append(s('text', { class: 'sun-c-up', x: cx, y: cy + 31, 'text-anchor': 'middle', 'aria-hidden': 'true' }, '↑'));
      center.addEventListener('click', () => o.onUp());
      center.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); o.onUp(); } });
    }
    center.addEventListener('mouseenter', () => hideTip());
    svg.append(center);

    // ---- segments ----
    const queue = [];
    let fetched = 0, running = 0;

    function addRing(parent, kids, a0, a1, depth, branch) {
      const span = a1 - a0, psize = parent ? sizeOf(parent.n) : total;
      const denom = Math.max(psize, kids.reduce((a, c) => a + sizeOf(c), 0)) || 1;
      const rIn = r0 + ring * (depth - 1), rOut = rIn + ring;
      const items = [];
      let acc = a0, restSize = 0, restCount = 0;
      const shown = [];
      for (const k of kids) {
        const ang = (sizeOf(k) / denom) * span;
        if (shown.length < MAX_SEGS && (ang * 180) / Math.PI >= MIN_DEG) shown.push({ k, ang });
        else { restSize += sizeOf(k); restCount++; }
      }
      const sibs = [];
      let idx = 0;
      for (const { k, ang } of shown) {
        const b = branch != null ? branch : k.kind === 'dir' ? idx++ : -1; // hues go to folders only, in order
        items.push(mk({ n: k, a0: acc, a1: acc + ang, depth, rIn, rOut, branch: b, parent, sibs }));
        acc += ang;
      }
      if (restCount) {
        const ang = Math.min((restSize / denom) * span, a1 - acc);
        if (ang > 0) items.push(mk({ n: null, a0: acc, a1: acc + ang, depth, rIn, rOut, branch: branch != null ? branch : -1, parent, sibs, rest: { size: restSize, count: restCount } }));
      }
      for (const sg of items) {
        sibs.push(sg);
        gSeg.append(sg.el);
        all.push(sg);
        if (sg.n) segs.set(sg.n.id, sg);
        if (sg.n && sg.n.drillable && depth < DEPTH && ((sg.a1 - sg.a0) * 180) / Math.PI >= FETCH_DEG) queue.push(sg);
      }
      applySel();
      pump();
    }

    function mk({ n, a0, a1, depth, rIn, rOut, branch, parent, sibs, rest }) {
      const size = rest ? rest.size : sizeOf(n);
      const neutral = rest || n.kind !== 'dir';
      const base = neutral || branch < 0 ? NEUTRAL : HUES[branch % HUES.length];
      const label = rest ? t('Outros itens ({n})', { n: fmtNum(rest.count) }) : o.name(n);
      const el = s('path', {
        class: `sun-seg d${depth}${rest ? ' rest' : ''}${!rest && n.kind !== 'dir' ? ' file' : ''}${!rest && !n.selectable ? ' locked' : ''}`,
        d: sector(cx, cy, rIn, rOut, a0, a1), fill: neutral ? mix(NEUTRAL, LIGHTEN[depth - 1] * 0.6) : mix(base, LIGHTEN[depth - 1]),
        role: 'button', tabindex: '-1',
        'aria-label': `${label}, ${fmtBytes(size)}, ${sharePct(size / Math.max(cur.node.size || 0, 1))}${!rest && n.drillable ? ', ' + t('pasta') : ''}`,
      });
      if (rest) el.style.fillOpacity = '.5';
      if (!rest && n.selectable) el.setAttribute('aria-pressed', 'false');
      const sg = { el, n, rest, label, size, a0, a1, depth, parent, sibs, kids: [], rIn, rOut, branch };
      el.__sg = sg;
      wire(sg);
      return sg;
    }

    // ---- lazy fetch of the inner rings (breadth first) ----
    function pump() {
      while (alive && myGen === gen && running < CONCURRENCY && queue.length && fetched < BUDGET) {
        const sg = queue.shift();
        running++;
        o.kidsOf(sg.n.id).then((kids) => {
          running--;
          if (!alive || myGen !== gen) return;
          if (kids && kids.length) { fetched += kids.length; sg.kids = kids; addRing(sg, kids, sg.a0, sg.a1, sg.depth + 1, sg.branch); }
          else pump();
        });
      }
    }

    addRing(null, cur.children, -Math.PI / 2, Math.PI * 1.5, 1, null);
    const first = all.find((x) => x.depth === 1);
    if (first) first.el.setAttribute('tabindex', '0');

    // ---- legend (top-level branches) ----
    const top = all.filter((x) => x.depth === 1 && x.n && x.n.kind === 'dir').slice(0, HUES.length);
    legend = h('div', { class: 'sun-legend', role: 'list', 'aria-label': t('Pastas principais') },
      top.map((x) => h('span', { role: 'listitem' }, h('i', { class: 'sun-sw', style: `background:${HUES[x.branch % HUES.length]}` }), h('b', null, o.name(x.n)), h('small', null, sharePct(x.size / total)))),
      all.some((x) => x.depth === 1 && x.n && x.n.kind !== 'dir') ? h('span', { role: 'listitem' }, h('i', { class: 'sun-sw', style: `background:${NEUTRAL}` }), h('b', null, t('Arquivos'))) : null);

    tip = h('div', { class: 'sun-tip', role: 'status', 'aria-live': 'polite', hidden: true });
    host.classList.toggle('sun-empty', !cur.children.length);
    mount(host, svg, legend, tip, h('div', { class: 'sun-none', hidden: cur.children.length > 0 }, t('Esta pasta está vazia.')));
    tipHost = host;
  }

  // ---- hover, focus, tooltip and path highlight ----
  function chain(sg) { const out = []; for (let p = sg; p; p = p.parent) out.push(p); return out; }
  function mark(sg, on) {
    host.classList.toggle('has-hot', on);
    for (const x of all) x.el.classList.remove('path');
    if (on) for (const x of chain(sg)) x.el.classList.add('path');
    if (sg.n) o.onHot(sg.n.id, on);
  }
  function showTip(sg, at) {
    const hostBox = host.getBoundingClientRect();
    let x, y;
    if (at) { x = at.x - hostBox.left; y = at.y - hostBox.top; }
    else { const b = sg.el.getBoundingClientRect(); x = b.left + b.width / 2 - hostBox.left; y = b.top + b.height / 2 - hostBox.top; }
    const cur = o.cur.node.size || 1;
    mount(tip, h('b', { class: 'sun-tip-t' }, sg.label),
      h('div', { class: 'sun-tip-r' }, h('strong', null, fmtBytes(sg.size)), h('span', null, t('{pct} da pasta atual', { pct: sharePct(sg.size / cur) }))));
    tip.hidden = false;
    const tw = tip.offsetWidth, th = tip.offsetHeight;
    tip.style.left = Math.max(4, Math.min(host.clientWidth - tw - 4, x - tw / 2)) + 'px';
    tip.style.top = Math.max(4, Math.min(host.clientHeight - th - 4, y - th - 12)) + 'px';
  }
  function hideTip() { if (tip) tip.hidden = true; }

  const move = (sg, d) => {
    const i = sg.sibs.indexOf(sg), nx = sg.sibs[(i + d + sg.sibs.length) % sg.sibs.length];
    if (nx) nx.el.focus();
  };

  function wire(sg) {
    const { el, n } = sg;
    el.addEventListener('mouseenter', (e) => { mark(sg, true); showTip(sg, { x: e.clientX, y: e.clientY }); });
    el.addEventListener('mousemove', (e) => { if (!tip.hidden) showTip(sg, { x: e.clientX, y: e.clientY }); });
    el.addEventListener('mouseleave', () => { mark(sg, false); hideTip(); });
    el.addEventListener('focus', () => { mark(sg, true); showTip(sg, null); });
    el.addEventListener('blur', () => { mark(sg, false); hideTip(); });
    // Roving tabindex: the ring is one tab stop, the arrows move inside it.
    el.addEventListener('focus', () => { for (const x of all) x.el.setAttribute('tabindex', x === sg ? '0' : '-1'); });
    el.addEventListener('click', (e) => {
      e.stopPropagation();
      if (!n) return;
      if (n.drillable) o.onDrill(n); else if (n.selectable) o.onToggle(n);
    });
    if (n) el.addEventListener('contextmenu', (e) => { e.preventDefault(); e.stopPropagation(); o.onMenu(n, { x: e.clientX, y: e.clientY }, null, el); });
    el.addEventListener('keydown', (e) => {
      if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') { e.preventDefault(); move(sg, e.key === 'ArrowRight' ? 1 : -1); }
      else if (e.key === 'ArrowDown') { e.preventDefault(); const c = all.find((x) => x.parent === sg); if (c) c.el.focus(); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); if (sg.parent) sg.parent.el.focus(); else if (center) center.focus(); }
      else if (e.key === 'Escape') { if (o.up) { e.preventDefault(); e.stopPropagation(); o.onUp(); } }
      else if (!n) return;
      else if (e.key === 'Enter') { e.preventDefault(); if (n.drillable) o.onDrill(n); else if (n.selectable) o.onToggle(n); }
      else if (e.key === ' ') { e.preventDefault(); if ((e.shiftKey || !o.canPreview(n)) && n.selectable) o.onToggle(n); else if (o.canPreview(n)) o.onPreview(n); }
      else if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) { e.preventDefault(); const b = el.getBoundingClientRect(); o.onMenu(n, { x: b.left + b.width / 2, y: b.top + b.height / 2 }, el, el); }
    });
  }

  function applySel() {
    for (const sg of all) {
      if (!sg.n) continue;
      const st = selFn(sg.n.id);
      sg.el.classList.toggle('sel', st === 'on');
      sg.el.classList.toggle('part', st === 'mixed');
      if (sg.n.selectable) sg.el.setAttribute('aria-pressed', String(st === 'on'));
    }
  }

  build();

  return {
    destroy() { alive = false; gen++; },
    setSel(fn) { selFn = fn; applySel(); },
    hot(id, on) { const sg = segs.get(id); if (sg) sg.el.classList.toggle('hot', on); },
    focusFirst() {
      const f = all.find((x) => x.depth === 1);
      (f ? f.el : center) ?.focus({ preventScroll: true });
      if (f) f.el.setAttribute('tabindex', '0');
    },
  };
}
