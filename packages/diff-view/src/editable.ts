// Editable side-by-side view: the same rows as the read-only renderer, drawn
// with two Monaco editors so the new side can be edited in place.
//
// Alignment uses Monaco view zones (filler, cross-file move peers, headers,
// folds) and hidden areas (folded lines); highlighting is tree-diff's own
// (syntax classes + diff classes) applied as decorations, so it matches the
// read-only renderer and the host theme. The host owns the real document:
// edits are reported through `onEdit`, and the host sends back fresh views
// (`update`) and external changes (`setText`).

import type * as Monaco from 'monaco-editor';
import { annotationIndex, caption, rowHtml, RowContext } from './html';
import { FileView, Seg, Side, Target } from './model';
import { Row, buildRows, changeStarts } from './rows';

export interface TextChange {
  /** 1-based Monaco range in the text before the change */
  range: { startLineNumber: number; startColumn: number; endLineNumber: number; endColumn: number };
  text: string;
}

export interface EditableOptions {
  monaco: typeof Monaco;
  /** Current text of the new side (defaults to the view's lines). */
  text?: string;
  /** Allow editing the new side. */
  editable?: boolean;
  lineHeight?: number;
  fontSize?: number;
  fontFamily?: string;
  tabSize?: number;
  collapseUnchanged?: boolean;
  contextLines?: number;
  reveal?: { side: Side; line: number };
  header?: { old: string; new: string };
  onEdit?: (changes: TextChange[], versionId: number) => void;
  onSave?: () => void;
  onOpen?: (side: Side, line: number) => void;
  onNavigate?: (target: Target) => void;
  onScroll?: (top: { side: Side; line: number }) => void;
}

type Ed = Monaco.editor.IStandaloneCodeEditor;

const segText = (segs: Seg[]) => segs.map((s) => s[0]).join('');

export class EditableDiffView implements RowContext {
  rows: Row[] = [];
  annos: Record<Side, Map<number, number[]>> = { old: new Map(), new: new Map() };
  private readonly m: typeof Monaco;
  private readonly root: HTMLElement;
  private readonly ed: Record<Side, Ed>;
  private readonly center: SVGSVGElement;
  private readonly ruler: HTMLCanvasElement;
  private readonly deco: Record<Side, Monaco.editor.IEditorDecorationsCollection>;
  private readonly flash: Record<Side, Monaco.editor.IEditorDecorationsCollection>;
  private zones: Record<Side, string[]> = { old: [], new: [] };
  private starts: number[] = [];
  private expanded = new Set<number>();
  private ribbons: { change: number; o: [number, number]; n: [number, number] }[] = [];
  private lh: number;
  private applying = false;
  /** a view that arrived while the text had moved on (applied when it matches) */
  private stale = false;
  private raf = 0;
  private highlighted: number | undefined;
  private disposables: Monaco.IDisposable[] = [];

  constructor(host: HTMLElement, public view: FileView, private opts: EditableOptions) {
    this.m = opts.monaco;
    this.lh = opts.lineHeight ?? 19;
    this.root = document.createElement('div');
    this.root.className = 'td-root td-editable';
    this.root.style.setProperty('--td-lh', `${this.lh}px`);
    this.root.innerHTML = `
      <div class="td-head" hidden><div class="td-h-old"></div><div></div><div class="td-h-new"></div><div></div></div>
      <div class="td-body">
        <div class="td-ed td-old"></div>
        <svg class="td-center"></svg>
        <div class="td-ed td-new"></div>
        <canvas class="td-ruler"></canvas>
      </div>`;
    host.appendChild(this.root);
    this.center = this.root.querySelector('.td-center') as SVGSVGElement;
    this.ruler = this.root.querySelector('.td-ruler') as HTMLCanvasElement;
    this.setHeader(opts.header);

    defineTheme(this.m);
    const base: Monaco.editor.IStandaloneEditorConstructionOptions = {
      language: 'plaintext',
      theme: 'tree-diff',
      fontFamily: opts.fontFamily,
      fontSize: opts.fontSize,
      lineHeight: this.lh,
      tabSize: opts.tabSize ?? 4,
      minimap: { enabled: false },
      glyphMargin: false,
      folding: false,
      lineDecorationsWidth: 18,
      scrollBeyondLastLine: true,
      automaticLayout: true,
      overviewRulerLanes: 0,
      overviewRulerBorder: false,
      hideCursorInOverviewRuler: true,
      occurrencesHighlight: 'off',
      selectionHighlight: false,
      links: false,
      wordBasedSuggestions: 'off',
      quickSuggestions: false,
      suggestOnTriggerCharacters: false,
      parameterHints: { enabled: false },
      codeLens: false,
      stickyScroll: { enabled: false },
      unicodeHighlight: { ambiguousCharacters: false, invisibleCharacters: false },
      renderWhitespace: 'none',
      guides: { indentation: false },
      fixedOverflowWidgets: true,
      scrollbar: { verticalScrollbarSize: 14, horizontalScrollbarSize: 12, alwaysConsumeMouseWheel: false },
    };
    const oldModel = this.m.editor.createModel(view.old_lines.map(segText).join('\n'), 'plaintext');
    const newModel = this.m.editor.createModel(opts.text ?? view.new_lines.map(segText).join('\n'), 'plaintext');
    this.ed = {
      old: this.m.editor.create(this.root.querySelector('.td-old') as HTMLElement, {
        ...base,
        model: oldModel,
        readOnly: true,
        domReadOnly: true,
        renderLineHighlight: 'none',
        scrollbar: { ...base.scrollbar, vertical: 'hidden' },
      }),
      new: this.m.editor.create(this.root.querySelector('.td-new') as HTMLElement, {
        ...base,
        model: newModel,
        readOnly: !opts.editable,
      }),
    };
    this.deco = { old: this.ed.old.createDecorationsCollection(), new: this.ed.new.createDecorationsCollection() };
    this.flash = { old: this.ed.old.createDecorationsCollection(), new: this.ed.new.createDecorationsCollection() };
    this.bind();
    this.rebuild();
    if (opts.reveal) this.reveal(opts.reveal.side, opts.reveal.line, false);
    else if (this.starts.length) this.scrollToRow(this.starts[0], false);
  }

  // ---------------------------------------------------------------- public

  /** A fresh analysis. Ignored while it doesn't match the current text. */
  update(view: FileView): void {
    this.view = view;
    const oldText = view.old_lines.map(segText).join('\n');
    const om = this.ed.old.getModel()!;
    if (om.getValue() !== oldText) om.setValue(oldText);
    if (!this.matches(view)) {
      this.stale = true;
      return;
    }
    this.stale = false;
    this.rebuild();
  }

  /** The document changed outside the view (another editor, a formatter, git). */
  setText(text: string): void {
    const model = this.ed.new.getModel()!;
    const cur = model.getValue();
    if (cur === text) return;
    // replace only the differing middle so the cursor and scroll stay put
    let a = 0;
    while (a < cur.length && a < text.length && cur[a] === text[a]) a++;
    let b = 0;
    while (b < cur.length - a && b < text.length - a && cur[cur.length - 1 - b] === text[text.length - 1 - b]) b++;
    const range = this.m.Range.fromPositions(model.getPositionAt(a), model.getPositionAt(cur.length - b));
    this.applying = true;
    try {
      model.pushEditOperations([], [{ range, text: text.slice(a, text.length - b) }], () => null);
    } finally {
      this.applying = false;
    }
  }

  setHeader(h: { old: string; new: string } | undefined): void {
    this.opts.header = h;
    const head = this.root.querySelector('.td-head') as HTMLElement;
    head.hidden = !h;
    if (!h) return;
    for (const side of ['old', 'new'] as Side[]) {
      const el = head.querySelector(`.td-h-${side}`) as HTMLElement;
      el.innerHTML = caption(h[side]);
      el.title = h[side];
    }
  }

  setCollapseUnchanged(on: boolean): void {
    this.opts.collapseUnchanged = on;
    this.expanded.clear();
    this.rebuild();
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

  reveal(side: Side, line: number, flash = true): void {
    let i = this.rowOf(side, line);
    if (i < 0) {
      const b = this.view.blocks.findIndex((bl) => {
        const r = side === 'old' ? bl.o : bl.n;
        return r && line >= r[0] && line < r[1];
      });
      if (b >= 0 && !this.expanded.has(b)) {
        this.expanded.add(b);
        this.rebuild();
        i = this.rowOf(side, line);
      }
    }
    if (i >= 0) this.scrollToRow(i, flash);
    if (side === 'new') this.ed.new.setPosition({ lineNumber: line + 1, column: 1 });
  }

  focus(): void {
    this.ed.new.focus();
  }

  destroy(): void {
    cancelAnimationFrame(this.raf);
    for (const d of this.disposables) d.dispose();
    for (const side of ['old', 'new'] as Side[]) {
      const model = this.ed[side].getModel();
      this.ed[side].dispose();
      model?.dispose();
    }
    this.root.remove();
  }

  // ---------------------------------------------------------------- build

  /** Does the view describe the text currently in the editor? */
  private matches(view: FileView): boolean {
    const model = this.ed.new.getModel()!;
    const n = view.new_lines.length;
    const count = model.getLineCount();
    if (count !== n && !(count === n + 1 && model.getLineContent(count) === '')) return false;
    for (let i = 0; i < n; i++) if (model.getLineContent(i + 1) !== segText(view.new_lines[i])) return false;
    return true;
  }

  private rebuild(): void {
    this.rows = buildRows(this.view, {
      collapseUnchanged: !!this.opts.collapseUnchanged,
      contextLines: this.opts.contextLines ?? 3,
      expanded: this.expanded,
    });
    this.starts = changeStarts(this.rows);
    this.annos = annotationIndex(this.view);

    const spans = new Map<number, { o?: [number, number]; n?: [number, number] }>();
    this.rows.forEach((r, i) => {
      if (r.k !== 'mov' || r.change === undefined || r.peer !== undefined) return;
      const s = spans.get(r.change) ?? {};
      if (r.o !== null) s.o = s.o ? [s.o[0], i + 1] : [i, i + 1];
      if (r.n !== null) s.n = s.n ? [s.n[0], i + 1] : [i, i + 1];
      spans.set(r.change, s);
    });
    this.ribbons = [...spans.entries()].filter(([, s]) => s.o && s.n).map(([change, s]) => ({ change, o: s.o!, n: s.n! }));

    for (const side of ['old', 'new'] as Side[]) {
      this.decorate(side);
      this.layoutZones(side);
    }
    this.schedule();
  }

  private decorate(side: Side): void {
    const m = this.m;
    const lines = side === 'old' ? this.view.old_lines : this.view.new_lines;
    const decos: Monaco.editor.IModelDeltaDecoration[] = [];
    const kindOf = new Map<number, Row['k']>();
    for (const r of this.rows) {
      const l = side === 'old' ? r.o : r.n;
      if (l !== null) kindOf.set(l, r.k);
    }
    lines.forEach((segs, l) => {
      const ln = l + 1;
      const k = kindOf.get(l);
      const tint =
        k === 'chg' ? (side === 'old' ? 't-del' : 't-ins') : k === 'mov' ? 't-mov' : k === 'fmt' ? 't-fmt' : k === 'ws' ? 't-ws' : '';
      if (tint) {
        decos.push({
          range: new m.Range(ln, 1, ln, 1),
          options: { isWholeLine: true, className: `td-line ${tint}`, marginClassName: `td-margin ${tint}`, linesDecorationsClassName: `td-sign ${tint}` },
        });
      }
      let col = 1;
      for (const [text, d, syn] of segs) {
        const cls = (syn ? `s-${syn}` : '') + (d !== 'eq' ? ` d-${d}` : '');
        if (cls && text.trim()) {
          decos.push({ range: new m.Range(ln, col, ln, col + text.length), options: { inlineClassName: cls.trim() } });
        }
        col += text.length;
      }
      for (const ai of this.annos[side].get(l) ?? []) {
        const a = this.view.annotations[ai];
        decos.push({
          range: new m.Range(ln, col, ln, col),
          options: {
            after: {
              content: a.text,
              inlineClassName: `td-anno k-${a.kind}${a.target ? ' td-link' : ''} td-a-${ai}`,
              cursorStops: m.editor.InjectedTextCursorStops.None,
            },
            stickiness: m.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges,
          },
        });
      }
    });
    this.deco[side].set(decos);
  }

  /** View zones for every row this side has no line for; hidden areas for folded lines. */
  private layoutZones(side: Side): void {
    const ed = this.ed[side];
    const groups: { after: number; rows: number[] }[] = [];
    const used = new Set<number>();
    let last = 0; // 1-based line the next zone goes after
    this.rows.forEach((r, i) => {
      const l = side === 'old' ? r.o : r.n;
      if (l !== null) {
        used.add(l);
        last = l + 1;
        return;
      }
      const g = groups[groups.length - 1];
      if (g && g.after === last && g.rows[g.rows.length - 1] === i - 1) g.rows.push(i);
      else groups.push({ after: last, rows: [i] });
    });

    ed.changeViewZones((acc) => {
      for (const id of this.zones[side]) acc.removeZone(id);
      this.zones[side] = groups.map((g) => {
        const dom = document.createElement('div');
        dom.className = 'td-zone';
        dom.innerHTML = g.rows.map((i) => rowHtml(this, side, i)).join('');
        const margin = document.createElement('div');
        margin.className = 'td-zone-margin';
        margin.innerHTML = g.rows.map((i) => marginHtml(this, side, i)).join('');
        this.bindZone(dom, side);
        return acc.addZone({ afterLineNumber: g.after, heightInPx: g.rows.length * this.lh, domNode: dom, marginDomNode: margin });
      });
    });

    // lines no row shows are folded away
    const count = side === 'old' ? this.view.old_lines.length : this.view.new_lines.length;
    const hidden: Monaco.IRange[] = [];
    for (let l = 0; l < count; l++) {
      if (used.has(l)) continue;
      const start = l;
      while (l + 1 < count && !used.has(l + 1)) l++;
      hidden.push(new this.m.Range(start + 1, 1, l + 1, 1));
    }
    (ed as unknown as { setHiddenAreas(r: Monaco.IRange[]): void }).setHiddenAreas(hidden);
  }

  private bindZone(dom: HTMLElement, side: Side): void {
    dom.addEventListener('click', (e) => {
      const t = e.target as HTMLElement;
      const fold = t.closest('.td-fold') as HTMLElement | null;
      if (fold) {
        const top = this.ed.new.getScrollTop();
        this.expanded.add(Number(fold.dataset.b));
        this.rebuild();
        this.ed.new.setScrollTop(top);
        return;
      }
      const head = t.closest('.td-peerhead.td-link') as HTMLElement | null;
      const p = head && this.view.peers?.[Number(head.dataset.peer)];
      if (p) this.opts.onNavigate?.({ side: p.side, file: p.file, line: p.start });
    });
    dom.addEventListener('dblclick', (e) => {
      const row = (e.target as HTMLElement).closest('.td-peer') as HTMLElement | null;
      const p = row && this.view.peers?.[Number(row.dataset.peer)];
      if (p) this.opts.onNavigate?.({ side: p.side, file: p.file, line: Number(row!.dataset.pl) });
    });
    dom.addEventListener('mouseover', (e) => {
      const el = (e.target as HTMLElement).closest('[data-c]') as HTMLElement | null;
      this.highlight(el ? Number(el.dataset.c) : undefined);
    });
    void side;
  }

  // ---------------------------------------------------------------- events

  private bind(): void {
    const { old, new: nw } = this.ed;
    const sync = (from: Ed, to: Ed) =>
      from.onDidScrollChange((e) => {
        if (e.scrollTopChanged && to.getScrollTop() !== e.scrollTop) to.setScrollTop(e.scrollTop);
        this.schedule();
      });
    this.disposables.push(sync(old, nw), sync(nw, old));

    this.disposables.push(
      nw.getModel()!.onDidChangeContent((e) => {
        if (this.applying) return;
        this.opts.onEdit?.(
          e.changes.map((c) => ({ range: c.range, text: c.text })),
          e.versionId,
        );
      }),
    );
    nw.addCommand(this.m.KeyMod.CtrlCmd | this.m.KeyCode.KeyS, () => this.opts.onSave?.());

    for (const side of ['old', 'new'] as Side[]) {
      const ed = this.ed[side];
      this.disposables.push(
        ed.onMouseDown((e) => {
          const el = e.target.element;
          if (!el?.classList.contains('td-anno') || !el.classList.contains('td-link')) return;
          const idx = /td-a-(\d+)/.exec(el.className);
          const a = idx && this.view.annotations[Number(idx[1])];
          if (a?.target) {
            const here = a.target.side === 'old' ? this.view.old_path : this.view.new_path;
            if (here === a.target.file) this.reveal(a.target.side, a.target.line);
            else this.opts.onNavigate?.(a.target);
          }
        }),
        ed.onMouseMove((e) => {
          const line = e.target.position?.lineNumber;
          if (line === undefined) return;
          const r = this.rows[this.rowOf(side, line - 1)];
          this.highlight(r?.k === 'mov' ? r.change : undefined);
        }),
        ed.onMouseLeave(() => this.highlight(undefined)),
      );
      if (side === 'old') {
        this.disposables.push(
          ed.onMouseDown((e) => {
            if (e.event.detail === 2 && e.target.position) this.opts.onOpen?.('old', e.target.position.lineNumber - 1);
          }),
        );
      }
    }

    this.center.addEventListener('wheel', (e) => nw.setScrollTop(nw.getScrollTop() + e.deltaY), { passive: true });
    this.ruler.addEventListener('mousedown', (e) => {
      const jump = (ev: MouseEvent) => {
        const rect = this.ruler.getBoundingClientRect();
        const frac = Math.min(1, Math.max(0, (ev.clientY - rect.top) / rect.height));
        nw.setScrollTop(frac * nw.getScrollHeight() - nw.getLayoutInfo().height / 2);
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
      if (e.key === 'F7' || (e.altKey && e.key === 'F5')) {
        e.shiftKey ? this.prev() : this.next();
        e.preventDefault();
        e.stopPropagation();
      }
    });
    new ResizeObserver(() => this.schedule()).observe(this.root);
  }

  private highlight(change: number | undefined): void {
    if (change === this.highlighted) return;
    this.highlighted = change;
    this.root.querySelectorAll('.td-hl').forEach((el) => el.classList.remove('td-hl'));
    if (change !== undefined) this.root.querySelectorAll(`.td-zone [data-c="${change}"]`).forEach((el) => el.classList.add('td-hl'));
    this.drawCenter();
  }

  // ---------------------------------------------------------------- geometry

  private rowOf(side: Side, line: number): number {
    return this.rows.findIndex((r) => (side === 'old' ? r.o : r.n) === line);
  }

  /** Top of row `i` in content coordinates (both editors share them). */
  private rowTop(i: number): number {
    // nearest row at or before i that has a real line on some side
    for (let j = i; j >= 0; j--) {
      const r = this.rows[j];
      if (r.n !== null) return this.ed.new.getTopForLineNumber(r.n + 1) + (i - j) * this.lh;
      if (r.o !== null) return this.ed.old.getTopForLineNumber(r.o + 1) + (i - j) * this.lh;
    }
    return i * this.lh;
  }

  private topRow(): number {
    const top = this.ed.new.getScrollTop();
    let lo = 0;
    let hi = this.rows.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (this.rowTop(mid) <= top + 1) lo = mid;
      else hi = mid - 1;
    }
    return lo;
  }

  private scrollToRow(i: number, flash = true): void {
    const top = Math.max(0, this.rowTop(i) - 3 * this.lh);
    this.ed.new.setScrollTop(top);
    this.ed.old.setScrollTop(top);
    if (!flash) return;
    const block = this.rows[i].block;
    for (const side of ['old', 'new'] as Side[]) {
      const lines = this.rows.filter((r) => r.block === block).map((r) => (side === 'old' ? r.o : r.n)).filter((l): l is number => l !== null);
      this.flash[side].set(lines.map((l) => ({ range: new this.m.Range(l + 1, 1, l + 1, 1), options: { isWholeLine: true, className: 'td-flash' } })));
    }
    setTimeout(() => {
      this.flash.old.clear();
      this.flash.new.clear();
    }, 1100);
  }

  private schedule(): void {
    cancelAnimationFrame(this.raf);
    this.raf = requestAnimationFrame(() => {
      this.drawCenter();
      this.drawRuler();
      const r = this.rows[this.topRow()];
      if (r?.n !== null && r) this.opts.onScroll?.({ side: 'new', line: r.n });
      else if (r?.o !== null && r) this.opts.onScroll?.({ side: 'old', line: r.o });
    });
  }

  private drawCenter(): void {
    const svg = this.center;
    const w = svg.clientWidth;
    const h = svg.clientHeight;
    const top = this.ed.new.getScrollTop();
    let out = '';
    for (const r of this.ribbons) {
      const [a0, a1] = [this.rowTop(r.o[0]) - top, this.rowTop(r.o[1] - 1) + this.lh - top];
      const [b0, b1] = [this.rowTop(r.n[0]) - top, this.rowTop(r.n[1] - 1) + this.lh - top];
      if (Math.max(a1, b1) < 0 || Math.min(a0, b0) > h) continue;
      const mid = w / 2;
      const hl = r.change === this.highlighted ? ' td-hl' : '';
      out += `<path class="td-ribbon${hl}" d="M0,${a0} C${mid},${a0} ${mid},${b0} ${w},${b0} L${w},${b1} C${mid},${b1} ${mid},${a1} 0,${a1} Z"/>`;
    }
    svg.innerHTML = out;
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
    const total = Math.max(this.ed.new.getScrollHeight(), 1);
    const y = (i: number) => (this.rowTop(i) / total) * h;
    let i = 0;
    while (i < this.rows.length) {
      const r = this.rows[i];
      if (r.k !== 'chg' && r.k !== 'mov' && r.k !== 'fmt') {
        i++;
        continue;
      }
      let j = i;
      while (j < this.rows.length && this.rows[j].block === r.block) j++;
      const y0 = y(i);
      const hh = Math.max(2, y(j - 1) + (this.lh / total) * h - y0);
      if (r.k === 'mov' || r.k === 'fmt') {
        ctx.fillStyle = color(r.k === 'mov' ? '--td-ruler-mov' : '--td-ruler-fmt');
        ctx.fillRect(0, y0, w, hh);
      } else {
        const rows = this.rows.slice(i, j);
        ctx.fillStyle = color('--td-ruler-del');
        if (rows.some((x) => x.o !== null)) ctx.fillRect(0, y0, w / 2, hh);
        ctx.fillStyle = color('--td-ruler-ins');
        if (rows.some((x) => x.n !== null)) ctx.fillRect(w / 2, y0, w / 2, hh);
      }
      i = j;
    }
    const ed = this.ed.new;
    ctx.fillStyle = color('--td-ruler-view');
    ctx.fillRect(0, (ed.getScrollTop() / total) * h, w, Math.max(4, (ed.getLayoutInfo().height / total) * h));
  }
}

/** Margin content of a zone row: the peer file's line number, or nothing. */
function marginHtml(ctx: RowContext, side: Side, i: number): string {
  const r = ctx.rows[i];
  const peer = r.peer !== undefined ? ctx.view.peers?.[r.peer] : undefined;
  if (peer && peer.side === side && r.k === 'mov' && r.pl !== undefined && r.pl !== null) {
    return `<div class="td-zm t-mov td-peer"><span class="td-ln">${r.pl + 1}</span><span class="td-sign">⇄</span></div>`;
  }
  const cls = r.k === 'peerhead' ? ' td-peerhead' : r.k === 'fold' ? ' td-fold' : '';
  return `<div class="td-zm${cls}"></div>`;
}

/** A Monaco theme built from the host's CSS variables (VS Code's theme in a webview). */
function defineTheme(m: typeof Monaco): void {
  const css = getComputedStyle(document.body);
  const dark = document.body.classList.contains('vscode-dark') || document.body.classList.contains('vscode-high-contrast')
    || (!document.body.classList.contains('vscode-light') && matchMedia('(prefers-color-scheme: dark)').matches);
  const colors: Record<string, string> = {};
  const map: Record<string, string> = {
    'editor.background': '--vscode-editor-background',
    'editor.foreground': '--vscode-editor-foreground',
    'editorLineNumber.foreground': '--vscode-editorLineNumber-foreground',
    'editorLineNumber.activeForeground': '--vscode-editorLineNumber-activeForeground',
    'editorCursor.foreground': '--vscode-editorCursor-foreground',
    'editor.selectionBackground': '--vscode-editor-selectionBackground',
    'editor.inactiveSelectionBackground': '--vscode-editor-inactiveSelectionBackground',
    'editor.lineHighlightBackground': '--vscode-editor-lineHighlightBackground',
    'editor.lineHighlightBorder': '--vscode-editor-lineHighlightBorder',
    'editor.findMatchBackground': '--vscode-editor-findMatchBackground',
    'editor.findMatchHighlightBackground': '--vscode-editor-findMatchHighlightBackground',
    'editorBracketMatch.background': '--vscode-editorBracketMatch-background',
    'editorBracketMatch.border': '--vscode-editorBracketMatch-border',
    'editorWidget.background': '--vscode-editorWidget-background',
    'editorWidget.border': '--vscode-editorWidget-border',
    'input.background': '--vscode-input-background',
    'input.foreground': '--vscode-input-foreground',
    'scrollbarSlider.background': '--vscode-scrollbarSlider-background',
    'scrollbarSlider.hoverBackground': '--vscode-scrollbarSlider-hoverBackground',
    'scrollbarSlider.activeBackground': '--vscode-scrollbarSlider-activeBackground',
  };
  for (const [key, v] of Object.entries(map)) {
    const hex = toHex(css.getPropertyValue(v).trim());
    if (hex) colors[key] = hex;
  }
  m.editor.defineTheme('tree-diff', { base: dark ? 'vs-dark' : 'vs', inherit: true, rules: [], colors });
}

/** `#rgb`, `#rrggbb(aa)` or `rgb(a)(...)` -> `#rrggbbaa`, as Monaco themes want. */
function toHex(c: string): string | undefined {
  if (!c) return undefined;
  if (/^#[0-9a-f]{3}$/i.test(c)) return '#' + [...c.slice(1)].map((x) => x + x).join('');
  if (/^#[0-9a-f]{6}([0-9a-f]{2})?$/i.test(c)) return c;
  const m = /^rgba?\(([^)]+)\)$/.exec(c);
  if (!m) return undefined;
  const [r, g, b, a = '1'] = m[1].split(',').map((x) => x.trim());
  const h = (n: number) => Math.round(Math.min(255, Math.max(0, n))).toString(16).padStart(2, '0');
  return `#${h(+r)}${h(+g)}${h(+b)}${h(parseFloat(a) * 255)}`;
}
