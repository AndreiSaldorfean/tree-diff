// Side-by-side diff renderer for tree-diff file views.
//
// Framework-free and host-agnostic: the VS Code webview, a browser extension
// (GitHub / Bitbucket) or a standalone app mount it on an element and pass a
// `FileView` from `tree-diff --views`. Colours come from CSS variables that
// default to VS Code's diff-editor theme variables, so inside VS Code it
// follows the active theme automatically; other hosts set `--td-*` variables.

import { Annotation, FileView, Side, Target } from './model';
import { Row, buildRows, changeStarts } from './rows';
import { caption, cols, rowHtml } from './html';

export * from './model';
export { buildRows, changeStarts } from './rows';
export { moveView } from './move';
export { EditableDiffView } from './editable';
export type { EditableOptions, TextChange } from './editable';

export interface DiffViewOptions {
  /** Row height in px (default: 1.5 × the computed font size). */
  lineHeight?: number;
  /** Fold long runs of unchanged lines. */
  collapseUnchanged?: boolean;
  /** Unchanged lines kept around changes when folding. */
  contextLines?: number;
  /** Scroll here initially (default: the first change). */
  reveal?: { side: Side; line: number };
  /** Captions above each pane, e.g. `{ old: 'src/a.c · Index', new: 'src/a.c · Working Tree' }`. */
  header?: { old: string; new: string };
  /** A line was double-clicked. */
  onOpen?: (side: Side, line: number) => void;
  /** A link to another file was clicked (e.g. "moved to cli.rs:3"). */
  onNavigate?: (target: Target) => void;
  /** Buttons for each changed block, top to bottom. */
  actions?: HunkAction[];
  /** A block's button was clicked. */
  onAction?: (id: string, hunk: Hunk) => void;
  /** Visible region changed (for hosts that persist scroll state). */
  onScroll?: (topLine: { side: Side; line: number }) => void;
}

/** A button shown in the gap next to each changed block (stage, revert, ...). */
export interface HunkAction {
  id: string;
  /** a short glyph, e.g. "+" */
  glyph: string;
  title: string;
}

/** A changed block as line ranges (0-based, half-open; empty = insertion point). */
export interface Hunk {
  o: [number, number];
  n: [number, number];
}

const CHUNK = 128;

interface Mark {
  from: number;
  to: number;
  x: 'all' | 'left' | 'right';
  kind: 'del' | 'ins' | 'mov' | 'fmt';
}

export class DiffView {
  private readonly root: HTMLElement;
  private readonly panes: Record<Side, HTMLElement>;
  private readonly center: SVGSVGElement;
  private readonly ruler: HTMLCanvasElement;
  rows: Row[] = [];
  private starts: number[] = [];
  private lh = 19;
  private expanded = new Set<number>();
  annos: Record<Side, Map<number, number[]>> = { old: new Map(), new: new Map() };
  private ribbons: { change: number; o: [number, number]; n: [number, number] }[] = [];
  private raf = 0;
  private readonly ro: ResizeObserver;
  private readonly acts: HTMLElement;
  private hunks: (Hunk & { row: number })[] = [];
  /** ruler marks per change run, computed on render (not per frame) */
  private marks: Mark[] = [];
  /** the gap's buttons and ribbons are built once per render and moved on scroll */
  private layers = { dirty: true, width: -1 };
  /** an action is in flight: buttons are disabled until the next update */
  private busy = false;

  constructor(host: HTMLElement, public view: FileView, private opts: DiffViewOptions = {}) {
    this.root = document.createElement('div');
    this.root.className = 'td-root';
    this.root.tabIndex = 0;
    this.root.innerHTML = `
      <div class="td-head" hidden><div class="td-h-old"></div><div></div><div class="td-h-new"></div><div></div></div>
      <div class="td-body">
        <div class="td-pane td-old"><div class="td-lines"></div></div>
        <svg class="td-center"></svg>
        <div class="td-acts"></div>
        <div class="td-pane td-new"><div class="td-lines"></div></div>
        <canvas class="td-ruler"></canvas>
      </div>`;
    host.appendChild(this.root);
    this.panes = {
      old: this.root.querySelector('.td-old') as HTMLElement,
      new: this.root.querySelector('.td-new') as HTMLElement,
    };
    this.center = this.root.querySelector('.td-center') as SVGSVGElement;
    this.ruler = this.root.querySelector('.td-ruler') as HTMLCanvasElement;
    this.acts = this.root.querySelector('.td-acts') as HTMLElement;
    this.bind();
    this.setHeader(opts.header);
    this.ro = new ResizeObserver(() => this.schedule());
    this.ro.observe(this.root);
    this.render();
    if (opts.reveal) this.reveal(opts.reveal.side, opts.reveal.line);
    else if (this.starts.length) this.scrollToRow(this.starts[0], false);
  }

  /** Replace the model (e.g. after an edit), keeping the scroll position. */
  update(view: FileView): void {
    const top = this.panes.new.scrollTop;
    const left = { old: this.panes.old.scrollLeft, new: this.panes.new.scrollLeft };
    this.view = view;
    this.busy = false;
    this.expanded.clear();
    this.render();
    this.panes.old.scrollTop = this.panes.new.scrollTop = top;
    this.panes.old.scrollLeft = left.old;
    this.panes.new.scrollLeft = left.new;
  }

  /** Captions above the panes; a path's directory is dimmed. */
  setHeader(h: { old: string; new: string } | undefined): void {
    this.opts.header = h;
    const head = this.root.querySelector('.td-head') as HTMLElement;
    head.hidden = !h;
    if (!h) return;
    (head.querySelector('.td-h-old') as HTMLElement).innerHTML = caption(h.old);
    (head.querySelector('.td-h-new') as HTMLElement).innerHTML = caption(h.new);
    (head.querySelector('.td-h-old') as HTMLElement).title = h.old;
    (head.querySelector('.td-h-new') as HTMLElement).title = h.new;
  }

  setCollapseUnchanged(on: boolean): void {
    this.opts.collapseUnchanged = on;
    this.expanded.clear();
    const anchor = this.topLine();
    this.render();
    if (anchor) this.reveal(anchor.side, anchor.line, false, 0);
  }

  setActions(actions: HunkAction[] | undefined): void {
    this.opts.actions = actions;
    this.layers.dirty = true;
    this.schedule();
  }

  get collapseUnchanged(): boolean {
    return !!this.opts.collapseUnchanged;
  }

  next(): void {
    const top = this.topRow();
    const i = this.starts.find((s) => s > top + 3);
    if (i !== undefined) this.scrollToRow(i);
  }

  prev(): void {
    const top = this.topRow();
    const before = this.starts.filter((s) => s < top + 3);
    if (before.length) this.scrollToRow(before[before.length - 1]);
  }

  /** Scroll so that `line` on `side` is visible and flash it. */
  reveal(side: Side, line: number, flash = true, offsetRows = 3): void {
    let i = this.rowOf(side, line);
    if (i < 0) {
      // inside a fold: expand it
      const b = this.view.blocks.findIndex((b) => {
        const r = side === 'old' ? b.o : b.n;
        return r && line >= r[0] && line < r[1];
      });
      if (b >= 0 && !this.expanded.has(b)) {
        this.expanded.add(b);
        this.render();
        i = this.rowOf(side, line);
      }
    }
    if (i >= 0) this.scrollToRow(i, flash, offsetRows);
  }

  focus(): void {
    this.root.focus();
  }

  destroy(): void {
    this.ro.disconnect();
    cancelAnimationFrame(this.raf);
    this.root.remove();
  }

  // ---------------------------------------------------------------- render

  private render(): void {
    const fontSize = parseFloat(getComputedStyle(this.root).fontSize) || 13;
    this.lh = this.opts.lineHeight ?? Math.round(fontSize * 1.5);
    this.root.style.setProperty('--td-lh', `${this.lh}px`);

    this.rows = buildRows(this.view, {
      collapseUnchanged: !!this.opts.collapseUnchanged,
      contextLines: this.opts.contextLines ?? 3,
      expanded: this.expanded,
    });
    this.starts = changeStarts(this.rows);

    this.annos = { old: new Map(), new: new Map() };
    this.view.annotations.forEach((a, i) => {
      const m = this.annos[a.side];
      m.set(a.line, [...(m.get(a.line) ?? []), i]);
    });

    // moved entities with both ends in this file get a ribbon between panes
    const spans = new Map<number, { o?: [number, number]; n?: [number, number] }>();
    this.rows.forEach((r, i) => {
      if (r.k !== 'mov' || r.change === undefined) return;
      const s = spans.get(r.change) ?? {};
      if (r.o !== null) s.o = s.o ? [s.o[0], i + 1] : [i, i + 1];
      if (r.n !== null) s.n = s.n ? [s.n[0], i + 1] : [i, i + 1];
      spans.set(r.change, s);
    });
    this.hunks = hunksOf(this.rows);

    this.ribbons = [...spans.entries()]
      .filter(([, s]) => s.o && s.n)
      .map(([change, s]) => ({ change, o: s.o!, n: s.n! }));
    this.marks = rulerMarks(this.rows);
    this.layers.dirty = true;

    for (const side of ['old', 'new'] as Side[]) {
      const lines = side === 'old' ? this.view.old_lines : this.view.new_lines;
      const peers = (this.view.peers ?? []).filter((p) => p.side === side);
      const digits = String(Math.max(lines.length, 1, ...peers.map((p) => p.end))).length;
      let maxCols = 0;
      for (const l of lines) maxCols = Math.max(maxCols, cols(l));
      for (const p of peers) for (const l of p.lines) maxCols = Math.max(maxCols, cols(l));
      const container = this.panes[side].firstElementChild as HTMLElement;
      container.style.setProperty('--td-digits', String(digits));
      container.style.minWidth = `calc(${maxCols}ch + ${digits}ch + 120px)`;
      const html: string[] = [];
      for (let c = 0; c < this.rows.length; c += CHUNK) {
        const n = Math.min(CHUNK, this.rows.length - c);
        html.push(`<div class="td-chunk" style="contain-intrinsic-block-size:${n * this.lh}px">`);
        for (let i = c; i < c + n; i++) html.push(rowHtml(this, side, i));
        html.push('</div>');
      }
      container.innerHTML = html.join('');
    }
    this.schedule();
  }

  // ---------------------------------------------------------------- events

  private bind(): void {
    this.acts.addEventListener('click', (e) => {
      const b = (e.target as HTMLElement).closest('.td-act') as HTMLButtonElement | null;
      if (!b || this.busy) return;
      const h = this.hunks[Number(b.dataset.h)];
      if (!h) return;
      this.busy = true;
      this.acts.classList.add('td-busy');
      this.opts.onAction?.(b.dataset.a!, { o: h.o, n: h.n });
    });
    const { old, new: nw } = this.panes;
    const sync = (from: HTMLElement, to: HTMLElement) => () => {
      if (to.scrollTop !== from.scrollTop) to.scrollTop = from.scrollTop;
      this.schedule();
    };
    old.addEventListener('scroll', sync(old, nw), { passive: true });
    nw.addEventListener('scroll', sync(nw, old), { passive: true });
    // Vertical wheel scrolling moves both panes in the same frame. Left to the
    // browser, the pane under the mouse scrolls first and the other catches up
    // a frame later, so the two sides visibly drift while scrolling.
    const wheel = (pane?: HTMLElement) => (e: WheelEvent) => {
      if (e.ctrlKey) return; // zoom
      const unit = e.deltaMode === 1 ? this.lh : e.deltaMode === 2 ? nw.clientHeight : 1;
      let dx = e.deltaX * unit;
      let dy = e.deltaY * unit;
      if (e.shiftKey && !dx) [dx, dy] = [dy, 0];
      if (!dy) return; // horizontal only: native
      e.preventDefault();
      nw.scrollTop += dy;
      old.scrollTop = nw.scrollTop;
      if (dx && pane) pane.scrollLeft += dx;
      this.schedule();
    };
    old.addEventListener('wheel', wheel(old), { passive: false });
    nw.addEventListener('wheel', wheel(nw), { passive: false });
    this.center.addEventListener('wheel', wheel(), { passive: false });
    this.acts.addEventListener('wheel', wheel(), { passive: false });

    for (const side of ['old', 'new'] as Side[]) {
      const pane = this.panes[side];
      pane.addEventListener('click', (e) => {
        const t = e.target as HTMLElement;
        const fold = t.closest('.td-fold') as HTMLElement | null;
        if (fold) {
          this.expanded.add(Number(fold.dataset.b));
          const top = this.panes.new.scrollTop;
          this.render();
          this.panes.old.scrollTop = this.panes.new.scrollTop = top;
          return;
        }
        const link = t.closest('.td-anno.td-link') as HTMLElement | null;
        if (link) this.follow(this.view.annotations[Number(link.dataset.a)]);
        const head = t.closest('.td-peerhead.td-link') as HTMLElement | null;
        const p = head && this.view.peers?.[Number(head.dataset.peer)];
        if (p) this.opts.onNavigate?.({ side: p.side, file: p.file, line: p.start });
      });
      pane.addEventListener('dblclick', (e) => {
        const peerRow = (e.target as HTMLElement).closest('.td-peer') as HTMLElement | null;
        const peer = peerRow && this.view.peers?.[Number(peerRow.dataset.peer)];
        if (peer) {
          this.opts.onNavigate?.({ side: peer.side, file: peer.file, line: Number(peerRow!.dataset.pl) });
          return;
        }
        const row = (e.target as HTMLElement).closest('.td-row[data-r]') as HTMLElement | null;
        if (!row || (e.target as HTMLElement).closest('.td-anno')) return;
        const r = this.rows[Number(row.dataset.r)];
        const line = side === 'old' ? r.o : r.n;
        if (line !== null) this.opts.onOpen?.(side, line);
      });
      pane.addEventListener('mouseover', (e) => {
        const el = (e.target as HTMLElement).closest('[data-c]') as HTMLElement | null;
        this.highlight(el ? Number(el.dataset.c) : undefined);
      });
      pane.addEventListener('mouseleave', () => this.highlight(undefined));
    }

    this.ruler.addEventListener('mousedown', (e) => {
      const jump = (ev: MouseEvent) => {
        const rect = this.ruler.getBoundingClientRect();
        const frac = Math.min(1, Math.max(0, (ev.clientY - rect.top) / rect.height));
        nw.scrollTop = frac * this.rows.length * this.lh - nw.clientHeight / 2;
      };
      jump(e);
      const up = () => {
        window.removeEventListener('mousemove', jump);
        window.removeEventListener('mouseup', up);
      };
      window.addEventListener('mousemove', jump);
      window.addEventListener('mouseup', up);
    });

    this.root.addEventListener('keydown', (e) => {
      if (e.key === 'F7' || (e.altKey && e.key === 'ArrowDown')) {
        e.shiftKey ? this.prev() : this.next();
        e.preventDefault();
      } else if (e.altKey && e.key === 'ArrowUp') {
        this.prev();
        e.preventDefault();
      }
    });
  }

  private follow(a: Annotation): void {
    const t = a.target;
    if (!t) return;
    const here = t.side === 'old' ? this.view.old_path : this.view.new_path;
    if (here === t.file) this.reveal(t.side, t.line);
    else this.opts.onNavigate?.(t);
  }

  private highlighted: number | undefined;
  private highlight(change: number | undefined): void {
    if (change === this.highlighted) return;
    this.root.querySelectorAll('.td-hl').forEach((el) => el.classList.remove('td-hl'));
    this.highlighted = change;
    if (change !== undefined) {
      this.root.querySelectorAll(`[data-c="${change}"]`).forEach((el) => el.classList.add('td-hl'));
    }
    if (this.ribbons.length) {
      this.layers.dirty = true;
      this.drawCenter();
    }
  }

  // ---------------------------------------------------------------- scrolling

  private topRow(): number {
    return Math.floor(this.panes.new.scrollTop / this.lh);
  }

  private topLine(): { side: Side; line: number } | undefined {
    for (let i = this.topRow(); i < this.rows.length; i++) {
      const r = this.rows[i];
      if (r.n !== null) return { side: 'new', line: r.n };
      if (r.o !== null) return { side: 'old', line: r.o };
    }
    return undefined;
  }

  private rowOf(side: Side, line: number): number {
    return this.rows.findIndex((r) => (side === 'old' ? r.o : r.n) === line);
  }

  private scrollToRow(i: number, flash = true, offsetRows = 3): void {
    const top = Math.max(0, (i - offsetRows) * this.lh);
    this.panes.new.scrollTop = top;
    this.panes.old.scrollTop = top;
    if (flash) {
      requestAnimationFrame(() => {
        const block = this.rows[i].block;
        this.root.querySelectorAll(`.td-row[data-r]`).forEach((el) => {
          const r = this.rows[Number((el as HTMLElement).dataset.r)];
          if (r && r.block === block) {
            el.classList.remove('td-flash');
            void (el as HTMLElement).offsetWidth;
            el.classList.add('td-flash');
          }
        });
      });
    }
  }

  private schedule(): void {
    cancelAnimationFrame(this.raf);
    this.raf = requestAnimationFrame(() => {
      this.drawCenter();
      this.drawRuler();
      const t = this.topLine();
      if (t) this.opts.onScroll?.(t);
    });
  }

  // ---------------------------------------------------------------- decorations

  /** Ribbons and buttons in the gap: built when the rows change, translated on scroll. */
  private drawCenter(): void {
    const top = this.panes.new.scrollTop;
    const w = this.center.clientWidth;
    if (this.layers.dirty || this.layers.width !== w) {
      this.layers = { dirty: false, width: w };
      const m = w / 2;
      const y = (row: number) => row * this.lh;
      let out = '<g>';
      for (const r of this.ribbons) {
        const [a0, a1] = [y(r.o[0]), y(r.o[1])];
        const [b0, b1] = [y(r.n[0]), y(r.n[1])];
        const hl = r.change === this.highlighted ? ' td-hl' : '';
        out += `<path class="td-ribbon${hl}" data-c="${r.change}" d="M0,${a0} C${m},${a0} ${m},${b0} ${w},${b0} L${w},${b1} C${m},${b1} ${m},${a1} 0,${a1} Z"/>`;
      }
      this.center.innerHTML = out + '</g>';
      this.drawActions();
    }
    this.center.firstElementChild?.setAttribute('transform', `translate(0,${-top})`);
    const inner = this.acts.firstElementChild as HTMLElement | null;
    if (inner) inner.style.transform = `translateY(${-top}px)`;
    this.acts.classList.toggle('td-busy', this.busy);
  }

  private drawActions(): void {
    const actions = this.opts.actions ?? [];
    let out = '';
    this.hunks.forEach((hk, i) => {
      const y = hk.row * this.lh;
      actions.forEach((a, k) => {
        out += `<button class="td-act" data-h="${i}" data-a="${a.id}" title="${a.title}" style="top:${y + k * this.lh}px;height:${this.lh}px">${a.glyph}</button>`;
      });
    });
    this.acts.innerHTML = out ? `<div class="td-acts-in">${out}</div>` : '';
  }

  private drawRuler(): void {
    const c = this.ruler;
    const dpr = window.devicePixelRatio || 1;
    const w = c.clientWidth;
    const h = c.clientHeight;
    if (!w || !h) return;
    if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) {
      c.width = Math.round(w * dpr);
      c.height = Math.round(h * dpr);
    }
    const ctx = c.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const css = getComputedStyle(this.root);
    const color = (v: string) => css.getPropertyValue(v).trim() || 'gray';
    const colors = { del: color('--td-ruler-del'), ins: color('--td-ruler-ins'), mov: color('--td-ruler-mov'), fmt: color('--td-ruler-fmt') };
    const n = Math.max(this.rows.length, 1);
    const scale = h / n;
    const mark = (from: number, to: number, x: number, width: number, col: string) => {
      ctx.fillStyle = col;
      ctx.fillRect(x, from * scale, width, Math.max(2, (to - from) * scale));
    };
    const half = w / 2;
    for (const k of this.marks) {
      const [x, width] = k.x === 'all' ? [0, w] : k.x === 'left' ? [0, half] : [half, half];
      mark(k.from, k.to, x, width, colors[k.kind]);
    }
    // viewport
    const pane = this.panes.new;
    const vh = (pane.clientHeight / (n * this.lh)) * h;
    ctx.fillStyle = color('--td-ruler-view');
    ctx.fillRect(0, (pane.scrollTop / (n * this.lh)) * h, w, Math.max(vh, 4));
  }
}

export function mount(host: HTMLElement, view: FileView, opts?: DiffViewOptions): DiffView {
  return new DiffView(host, view, opts);
}

/** Overview-ruler marks: one per run of changed rows. */
function rulerMarks(rows: Row[]): Mark[] {
  const out: Mark[] = [];
  let i = 0;
  while (i < rows.length) {
    const r = rows[i];
    if (r.k !== 'chg' && r.k !== 'mov' && r.k !== 'fmt') {
      i++;
      continue;
    }
    let j = i;
    let o = false;
    let n = false;
    for (; j < rows.length && rows[j].block === r.block; j++) {
      o ||= rows[j].o !== null;
      n ||= rows[j].n !== null;
    }
    if (r.k !== 'chg') out.push({ from: i, to: j, x: 'all', kind: r.k });
    else {
      if (o) out.push({ from: i, to: j, x: 'left', kind: 'del' });
      if (n) out.push({ from: i, to: j, x: 'right', kind: 'ins' });
    }
    i = j;
  }
  return out;
}

/** Runs of changed rows as line ranges, for the stage/revert buttons. */
function hunksOf(rows: Row[]): (Hunk & { row: number })[] {
  const out: (Hunk & { row: number })[] = [];
  let nextO = 0;
  let nextN = 0;
  let cur: (Hunk & { row: number; ok: boolean }) | undefined;
  const close = () => {
    if (cur?.ok && (cur.o[1] > cur.o[0] || cur.n[1] > cur.n[0])) out.push({ row: cur.row, o: cur.o, n: cur.n });
    cur = undefined;
  };
  rows.forEach((r, i) => {
    const changed = r.k === 'chg' || r.k === 'mov' || r.k === 'fmt' || r.k === 'peerhead';
    if (!changed) close();
    else {
      cur ??= { row: i, o: [nextO, nextO], n: [nextN, nextN], ok: true };
      if (r.o !== null) {
        if (r.o !== cur.o[1]) cur.ok = false;
        cur.o = [cur.o[0], r.o + 1];
      }
      if (r.n !== null) {
        if (r.n !== cur.n[1]) cur.ok = false;
        cur.n = [cur.n[0], r.n + 1];
      }
    }
    if (r.o !== null) nextO = r.o + 1;
    if (r.n !== null) nextN = r.n + 1;
  });
  close();
  return out;
}
