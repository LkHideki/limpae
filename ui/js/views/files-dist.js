// Files › size distribution: how the analyzed files and the space they take spread over file sizes.
// Every number comes computed from the backend (sizestats.rs); this module only lays it out and draws it.
// Charts follow one axis per chart, thin marks with 2px surface gaps, text in text inks (never the series color), a
// legend for the two series, hover and keyboard tooltips, and a table view with every value.
import { h, s, mount } from '../dom.js';
import { t, tn, lazyIntl } from '../i18n.js';
import { bytesParts, fmtBytes, fmtNum } from '../format.js';
import { icon } from '../art.js';
import { segmented } from '../ui.js';

// Validated with the dataviz palette checks (dark mode, card surface): lightness band, chroma, CVD and contrast pass.
const C_FILES = '#8b6cff';
const C_SPACE = '#12a9c8';

const pctFmt = lazyIntl('NumberFormat', { style: 'percent', maximumFractionDigits: 1 });
const fracFmt = lazyIntl('NumberFormat', { style: 'percent', maximumSignificantDigits: 2 });
const ratioFmt = lazyIntl('NumberFormat', { minimumFractionDigits: 2, maximumFractionDigits: 2 });

/** Share 0–1 as a percentage; a share that rounds to zero but is not zero says so. */
export function pct(x) {
  if (!x) return pctFmt.format(0);
  if (x < 0.0005) return '< ' + pctFmt.format(0.001);
  return pctFmt.format(x);
}
/** Fraction of the files (can be tiny: one file in a million). */
const frac = (x) => fracFmt.format(x);

/** Size class label: "< 1 KB", "1–10 KB", "100 KB–1 MB", "≥ 10 GB". */
export function binLabel(b) {
  if (!b.lo) return '< ' + fmtBytes(b.hi);
  if (b.hi == null) return '≥ ' + fmtBytes(b.lo);
  const lo = bytesParts(b.lo), hi = bytesParts(b.hi);
  return lo.unit === hi.unit ? `${lo.value}–${hi.value} ${hi.unit}` : `${fmtBytes(b.lo)}–${fmtBytes(b.hi)}`;
}

/** Share of the space held by the largest `x` (0–1) of the files: linear inside each segment of the curve, where the
 * files of one histogram bucket are taken as equally large (the backend's top-1 % and top-10 % figures do the same). */
export function spaceAt(curve, x) {
  if (x <= 0) return 0;
  for (let i = 1; i < curve.length; i++) {
    const a = curve[i - 1], b = curve[i];
    if (x <= b.files) return b.files === a.files ? b.space : a.space + (b.space - a.space) * (x - a.files) / (b.files - a.files);
  }
  return 1;
}

// A bar with a 4px rounded data end and a square base (grows from the baseline).
function barPath(x, y, w, hgt) {
  if (hgt <= 0) return '';
  const r = Math.min(4, w / 2, hgt);
  return `M${x},${y + hgt}V${y + r}Q${x},${y} ${x + r},${y}H${x + w - r}Q${x + w},${y} ${x + w},${y + r}V${y + hgt}Z`;
}

const niceMax = (v) => {
  const steps = [0.05, 0.1, 0.2, 0.25, 0.3, 0.4, 0.5, 0.6, 0.8, 1];
  return steps.find((x) => x >= v - 1e-9) || 1;
};

// Tooltip shared by a chart: values lead, the series name follows, a short line key carries the color.
function tooltip(host) {
  const tip = h('div', { class: 'dz-tip', role: 'status', 'aria-live': 'polite', hidden: true });
  host.append(tip);
  return {
    show(title, rows, x, y) {
      mount(tip, h('b', { class: 'dz-tip-t' }, title), rows.map((r) => h('div', { class: 'dz-tip-r' },
        r.color ? h('i', { class: 'dz-key', style: `background:${r.color}` }) : null, h('strong', null, r.value), h('span', null, r.label))));
      tip.hidden = false;
      const hw = host.clientWidth, tw = tip.offsetWidth;
      tip.style.left = Math.max(4, Math.min(hw - tw - 4, x - tw / 2)) + 'px';
      tip.style.top = Math.max(4, y - tip.offsetHeight - 10) + 'px';
    },
    hide() { tip.hidden = true; },
  };
}

// Redraws `draw(width)` whenever the host's width changes; returns the disconnect function.
function onWidth(host, draw) {
  let last = 0;
  const ro = new ResizeObserver(() => {
    const w = Math.floor(host.clientWidth);
    if (w && w !== last) { last = w; draw(w); }
  });
  ro.observe(host);
  return () => ro.disconnect();
}

// ---------- Chart 1: files and space per size class ----------
function columnsChart(d) {
  const host = h('div', { class: 'dz-plot' });
  const tip = tooltip(host);
  const files = d.files || 1, bytes = d.bytes || 1;
  const bins = d.bins.map((b) => ({ ...b, fs: b.files / files, bs: b.bytes / bytes, label: binLabel(b) }));
  const yMax = niceMax(Math.max(...bins.map((b) => Math.max(b.fs, b.bs)), 0.05));
  const peakF = bins.reduce((m, b, i) => (b.fs > bins[m].fs ? i : m), 0);
  const peakB = bins.reduce((m, b, i) => (b.bs > bins[m].bs ? i : m), 0);
  const H = 248, top = 34, bottom = 32, left = 44, right = 8;

  const draw = (W) => {
    const pw = W - left - right, ph = H - top - bottom, band = pw / bins.length;
    const bw = Math.max(6, Math.min(24, (band * 0.62 - 2) / 2));
    const y = (v) => top + ph - (v / yMax) * ph;
    const svg = s('svg', { class: 'dz-svg', width: W, height: H, viewBox: `0 0 ${W} ${H}`, role: 'group', 'aria-label': t('Arquivos e espaço por faixa de tamanho') });
    // Gridlines and y ticks (percent of all files / of all space: one axis, one unit).
    const ticks = [0, yMax / 2, yMax].concat(yMax >= 0.4 ? [yMax / 4, (3 * yMax) / 4] : []).sort((a, b) => a - b);
    for (const v of ticks) {
      svg.append(s('line', { class: 'dz-grid', x1: left, x2: W - right, y1: y(v), y2: y(v) }));
      svg.append(s('text', { class: 'dz-tick', x: left - 8, y: y(v) + 4, 'text-anchor': 'end' }, pctFmt.format(v)));
    }
    // Size edges under the boundaries between classes (histogram axis): 1 KB, 10 KB, …, 10 GB.
    bins.forEach((b, i) => {
      if (i === 0) return;
      const x = left + i * band;
      svg.append(s('line', { class: 'dz-edge', x1: x, x2: x, y1: top + ph, y2: top + ph + 5 }));
      svg.append(s('text', { class: 'dz-tick', x, y: top + ph + 18, 'text-anchor': 'middle' }, fmtBytes(b.lo)));
    });
    svg.append(s('line', { class: 'dz-base', x1: left, x2: W - right, y1: top + ph, y2: top + ph }));

    // The large-file threshold, placed on the log size axis (each class is one decade; the first one starts at 100 B).
    if (d.threshold) {
      const pos = Math.max(0, Math.min(bins.length, Math.log10(d.threshold) - 2));
      const x = left + pos * band;
      const nearRight = x > W - 150;
      svg.append(s('line', { class: 'dz-mark', x1: x, x2: x, y1: top - 14, y2: top + ph }));
      svg.append(s('text', { class: 'dz-mark-t', x: nearRight ? x - 6 : x + 6, y: top - 18, 'text-anchor': nearRight ? 'end' : 'start' },
        t('Grandes: a partir de {size}', { size: fmtBytes(d.threshold) })));
    }

    const hl = s('rect', { class: 'dz-hl', x: 0, y: top, width: band, height: ph, rx: 8, opacity: 0 });
    svg.append(hl);
    bins.forEach((b, i) => {
      const cx = left + i * band + band / 2;
      const xf = cx - bw - 1, xb = cx + 1; // 2px surface gap between the pair
      svg.append(s('path', { d: barPath(xf, y(b.fs), bw, top + ph - y(b.fs)), fill: C_FILES }));
      svg.append(s('path', { d: barPath(xb, y(b.bs), bw, top + ph - y(b.bs)), fill: C_SPACE }));
      // Direct labels only at each series' peak.
      if (i === peakF && b.fs > 0) svg.append(s('text', { class: 'dz-val', x: xf + bw / 2, y: y(b.fs) - 6, 'text-anchor': 'middle' }, pct(b.fs)));
      if (i === peakB && b.bs > 0) svg.append(s('text', { class: 'dz-val', x: xb + bw / 2, y: y(b.bs) - 6, 'text-anchor': 'middle' }, pct(b.bs)));
      // The whole class is the hit target (hover and keyboard), not the painted pixels.
      const name = t('{range}: {fp} dos arquivos ({n}), {bp} do espaço ({size})', { range: b.label, fp: pct(b.fs), n: fmtNum(b.files), bp: pct(b.bs), size: fmtBytes(b.bytes) });
      const hit = s('rect', { class: 'dz-hit', x: left + i * band, y: top, width: band, height: ph + bottom, tabindex: 0, role: 'img', 'aria-label': name });
      const show = () => {
        hl.setAttribute('x', left + i * band + 2); hl.setAttribute('width', band - 4); hl.setAttribute('opacity', 1);
        tip.show(b.label, [
          { color: C_FILES, value: pct(b.fs), label: t('dos arquivos · {n}', { n: fmtNum(b.files) }) },
          { color: C_SPACE, value: pct(b.bs), label: t('do espaço · {size}', { size: fmtBytes(b.bytes) }) },
        ], cx, Math.min(y(b.fs), y(b.bs)));
      };
      const hide = () => { hl.setAttribute('opacity', 0); tip.hide(); };
      hit.addEventListener('pointerenter', show);
      hit.addEventListener('pointerleave', hide);
      hit.addEventListener('focus', show);
      hit.addEventListener('blur', hide);
      svg.append(hit);
    });
    const old = host.querySelector('svg');
    if (old) old.replaceWith(svg); else host.prepend(svg);
  };
  return { el: host, mount: () => onWidth(host, draw) };
}

// ---------- Chart 2: concentration of the space (largest files first, log scale of the share of files) ----------
const STOPS = [1e-6, 1e-5, 1e-4, 1e-3, 1e-2, 0.1, 1];

function curveChart(d) {
  const host = h('div', { class: 'dz-plot' });
  const tip = tooltip(host);
  // The axis starts at the decade holding one file (a millionth at most), so the largest file is on the chart.
  const lo = Math.min(-1, Math.floor(Math.log10(Math.max(1e-6, 1 / Math.max(1, d.files)))));
  const H = 220, top = 16, bottom = 32, left = 44, right = 14;
  // Points dense enough that straight segments on the log axis follow the true (piecewise-linear) curve.
  const dense = [];
  for (let i = 1; i < d.curve.length; i++) {
    const a = d.curve[i - 1], b = d.curve[i];
    const n = 10;
    for (let k = 1; k <= n; k++) {
      const x = a.files + ((b.files - a.files) * k) / n;
      if (x > 0) dense.push({ files: x, space: a.space + ((b.space - a.space) * k) / n });
    }
  }
  const marks = [0.01, 0.1].filter((x) => x >= 10 ** lo);
  let cursor = -1; // keyboard position in keySteps
  const keySteps = [1e-5, 1e-4, 1e-3, 0.01, 0.05, 0.1, 0.25, 0.5, 1].filter((x) => x >= 10 ** lo);

  const draw = (W) => {
    const pw = W - left - right, ph = H - top - bottom;
    const X = (f) => left + ((Math.log10(Math.max(f, 10 ** lo)) - lo) / -lo) * pw;
    const Y = (v) => top + ph - v * ph;
    const svg = s('svg', { class: 'dz-svg', width: W, height: H, viewBox: `0 0 ${W} ${H}`, tabindex: 0, role: 'img',
      'aria-label': t('Curva de concentração: os {a} maiores arquivos ocupam {b} do espaço; os {c} maiores, {e}.', { a: pctFmt.format(0.01), b: pct(d.top1Share), c: pctFmt.format(0.1), e: pct(d.top10Share) }) });
    for (const v of [0, 0.25, 0.5, 0.75, 1]) {
      svg.append(s('line', { class: 'dz-grid', x1: left, x2: W - right, y1: Y(v), y2: Y(v) }));
      svg.append(s('text', { class: 'dz-tick', x: left - 8, y: Y(v) + 4, 'text-anchor': 'end' }, pctFmt.format(v)));
    }
    for (const v of STOPS.filter((x) => x >= 10 ** lo - 1e-12)) {
      svg.append(s('line', { class: 'dz-edge', x1: X(v), x2: X(v), y1: top + ph, y2: top + ph + 5 }));
      svg.append(s('text', { class: 'dz-tick', x: X(v), y: top + ph + 18, 'text-anchor': v === 1 ? 'end' : 'middle' }, frac(v)));
    }
    svg.append(s('line', { class: 'dz-base', x1: left, x2: W - right, y1: top + ph, y2: top + ph }));
    if (dense.length) {
      const line = dense.map((p, i) => `${i ? 'L' : 'M'}${X(p.files).toFixed(1)},${Y(p.space).toFixed(1)}`).join('');
      const first = dense[0];
      svg.append(s('path', { class: 'dz-area', d: `M${X(first.files)},${Y(0)}L${line.slice(1)}L${X(1)},${Y(0)}Z`, fill: C_SPACE }));
      svg.append(s('path', { class: 'dz-line', d: line, stroke: C_SPACE }));
    }
    // The two reference points the summary quotes, with a surface ring so they stay legible on the line.
    for (const m of marks) {
      const v = spaceAt(d.curve, m);
      svg.append(s('circle', { class: 'dz-dot', cx: X(m), cy: Y(v), r: 4.5, fill: C_SPACE }));
      svg.append(s('text', { class: 'dz-val', x: X(m) + 9, y: Y(v) + 14 }, t('{x} → {y}', { x: pctFmt.format(m), y: pct(v) })));
    }
    const cross = s('line', { class: 'dz-cross', x1: 0, x2: 0, y1: top, y2: top + ph, opacity: 0 });
    const dot = s('circle', { class: 'dz-dot', cx: 0, cy: 0, r: 4.5, fill: C_SPACE, opacity: 0 });
    svg.append(cross, dot);
    const at = (f) => {
      const v = spaceAt(d.curve, f), x = X(f);
      cross.setAttribute('x1', x); cross.setAttribute('x2', x); cross.setAttribute('opacity', 1);
      dot.setAttribute('cx', x); dot.setAttribute('cy', Y(v)); dot.setAttribute('opacity', 1);
      const n = Math.max(1, Math.round(f * d.files));
      tip.show(t('Os {x} maiores arquivos', { x: frac(f) }), [
        { color: C_SPACE, value: pct(v), label: t('do espaço · {size}', { size: fmtBytes(v * d.bytes) }) },
        { value: fmtNum(n), label: tn(n, 'arquivo', 'arquivos') },
      ], x, Y(v));
    };
    const off = () => { cross.setAttribute('opacity', 0); dot.setAttribute('opacity', 0); tip.hide(); };
    svg.addEventListener('pointermove', (e) => {
      const r = svg.getBoundingClientRect();
      const px = Math.max(left, Math.min(W - right, e.clientX - r.left));
      at(10 ** (lo + ((px - left) / pw) * -lo));
    });
    svg.addEventListener('pointerleave', off);
    svg.addEventListener('blur', () => { cursor = -1; off(); });
    svg.addEventListener('keydown', (e) => {
      if (e.key !== 'ArrowRight' && e.key !== 'ArrowLeft') return;
      e.preventDefault();
      // First press: the 1 % point (or the first step shown, when the axis starts above it, with very few files).
      cursor = cursor < 0 ? Math.max(0, keySteps.indexOf(0.01)) : Math.max(0, Math.min(keySteps.length - 1, cursor + (e.key === 'ArrowRight' ? 1 : -1)));
      at(keySteps[cursor]);
    });
    const old = host.querySelector('svg');
    if (old) old.replaceWith(svg); else host.prepend(svg);
  };
  return { el: host, mount: () => onWidth(host, draw) };
}

// ---------- Tables (the same numbers, readable without hovering) ----------
function binsTable(d) {
  const files = d.files || 1, bytes = d.bytes || 1;
  return h('table', { class: 'dz-table' },
    h('caption', { class: 'vh' }, t('Arquivos e espaço por faixa de tamanho')),
    h('thead', null, h('tr', null, [t('Faixa de tamanho'), t('Arquivos'), t('% dos arquivos'), t('Espaço'), t('% do espaço')].map((c, i) => h('th', { scope: 'col', class: i ? 'num' : '' }, c)))),
    h('tbody', null, d.bins.map((b) => h('tr', null,
      h('th', { scope: 'row' }, binLabel(b)), h('td', { class: 'num' }, fmtNum(b.files)), h('td', { class: 'num' }, pct(b.files / files)),
      h('td', { class: 'num' }, fmtBytes(b.bytes)), h('td', { class: 'num' }, pct(b.bytes / bytes))))));
}

function curveTable(d) {
  const rows = [1e-4, 1e-3, 0.01, 0.1, 0.5].filter((x) => x * d.files >= 1);
  return h('table', { class: 'dz-table' },
    h('caption', { class: 'vh' }, t('Concentração do espaço')),
    h('thead', null, h('tr', null, [t('Maiores arquivos'), t('Arquivos'), t('Espaço'), t('% do espaço')].map((c, i) => h('th', { scope: 'col', class: i ? 'num' : '' }, c)))),
    h('tbody', null, rows.map((x) => {
      const v = spaceAt(d.curve, x);
      return h('tr', null, h('th', { scope: 'row' }, frac(x)), h('td', { class: 'num' }, fmtNum(Math.round(x * d.files))),
        h('td', { class: 'num' }, fmtBytes(v * d.bytes)), h('td', { class: 'num' }, pct(v)));
    })));
}

// ---------- Screen ----------
export function distributionView({ dist: d, where, onBack, onReviewLarge, onCleanup }) {
  let mode = 'chart';
  const cols = columnsChart(d), curve = curveChart(d);
  const approx = (v) => '≈ ' + fmtBytes(v);
  const stats = [
    [t('Arquivos'), fmtNum(d.files)],
    [t('Espaço ocupado'), fmtBytes(d.bytes)],
    [t('Tamanho somado'), fmtBytes(d.logicalBytes)],
    [t('Arquivos vazios'), fmtNum(d.empty)],
    [t('Tamanho médio'), fmtBytes(d.mean)],
    [t('Mediana'), approx(d.median)],
    [t('Percentil 90'), approx(d.p90)],
    [t('Percentil 99'), approx(d.p99)],
    [t('Maior arquivo'), fmtBytes(d.largest)],
    [t('Metade do espaço a partir de'), approx(d.halfSpaceAt)],
    [t('Os 10% maiores ocupam'), pct(d.top10Share)],
    [t('Índice de Gini'), ratioFmt.format(d.gini)],
  ];
  const legend = h('div', { class: 'dz-legend' },
    h('span', null, h('i', { class: 'dz-sw', style: `background:${C_FILES}` }), t('Arquivos')),
    h('span', null, h('i', { class: 'dz-sw', style: `background:${C_SPACE}` }), t('Espaço')));
  const body1 = h('div', { class: 'dz-body' }), body2 = h('div', { class: 'dz-body' });
  const offs = [];
  const paint = () => {
    offs.splice(0).forEach((f) => f());
    if (mode === 'chart') {
      mount(body1, legend, cols.el); mount(body2, curve.el);
      offs.push(cols.mount(), curve.mount());
    } else {
      mount(body1, binsTable(d)); mount(body2, curveTable(d));
    }
  };
  onCleanup(() => offs.splice(0).forEach((f) => f()));
  const view = segmented([{ value: 'chart', label: t('Gráficos') }, { value: 'table', label: t('Tabela') }], mode, (v) => { mode = v; paint(); }, t('Mostrar como'));
  const aboveShare = d.bytes ? d.aboveBytes / d.bytes : 0;
  const el = h('section', { class: 'dz enter', dataset: { mod: 'files' }, 'aria-label': t('Distribuição de tamanhos') },
    h('div', { class: 'fl-bar' },
      h('button', { class: 'btn sm ghost', type: 'button', onClick: onBack }, icon('back', 15), t('Voltar aos resultados')),
      h('span', { class: 'fl-where-tag' }, where)),
    h('div', { class: 'dz-scroll' },
      h('header', { class: 'dz-head' },
        h('h2', { class: 'fl-title dz-title' }, t('Distribuição de tamanhos')),
        h('p', { class: 'sub dz-sub' }, t('{files} ocupam {size}.', { files: tn(d.files, '{n} arquivo', '{n} arquivos'), size: fmtBytes(d.bytes) }), ' ',
          h('strong', null, t('O 1% maior dos arquivos ocupa {share} do espaço, e metade do espaço está em arquivos a partir de {size}.', { share: pct(d.top1Share), size: approx(d.halfSpaceAt) })))),
      h('div', { class: 'dz-tools' }, view),
      h('article', { class: 'dz-card' },
        h('div', { class: 'dz-card-h' }, h('h3', null, t('Arquivos e espaço por faixa de tamanho')),
          h('p', null, t('Quantos arquivos há em cada faixa e quanto do espaço eles ocupam.'))),
        body1),
      d.aboveFiles && onReviewLarge ? h('div', { class: 'dz-large' },
        h('span', { class: 'dz-large-ic', 'aria-hidden': 'true' }, icon('folder', 19)),
        h('div', null, h('b', null, t('Arquivos grandes (a partir de {size})', { size: fmtBytes(d.threshold) })),
          h('span', null, t('{files} · {size} · {share} do espaço analisado', { files: tn(d.aboveFiles, '{n} arquivo', '{n} arquivos'), size: fmtBytes(d.aboveBytes), share: pct(aboveShare) }))),
        h('button', { class: 'btn sm', type: 'button', onClick: onReviewLarge }, t('Revisar'))) : null,
      h('div', { class: 'dz-row' },
        h('article', { class: 'dz-card' },
          h('div', { class: 'dz-card-h' }, h('h3', null, t('Concentração do espaço')),
            h('p', null, t('Quanto do espaço os maiores arquivos ocupam. Escala logarítmica: cada marca é dez vezes a anterior.'))),
          body2),
        h('article', { class: 'dz-card dz-stats' },
          h('div', { class: 'dz-card-h' }, h('h3', null, t('Números'))),
          h('dl', null, stats.map(([k, v]) => h('div', null, h('dt', null, k), h('dd', null, v)))))),
      h('p', { class: 'dz-note' }, t('Arquivos visíveis deste local, sem a pasta Biblioteca, itens ocultos e pacotes (apps, bibliotecas de Fotos). Espaço é o que os arquivos ocupam no disco; arquivos clonados, compactados ou esparsos ocupam menos que o tamanho somado. Valores com ≈ são estimados com erro de até 12%.'))));
  paint();
  return el;
}
