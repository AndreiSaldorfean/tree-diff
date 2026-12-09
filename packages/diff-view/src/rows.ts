import { Block, BlockKind, FileView } from './model';

/** One display row: a line on each side (null = filler), or a fold marker. */
export interface Row {
  o: number | null;
  n: number | null;
  k: BlockKind | 'fold' | 'peerhead';
  block: number;
  change?: number;
  /** fold rows: number of hidden lines */
  hidden?: number;
  /** rows of a cross-file move: index into view.peers */
  peer?: number;
  /** line of the peer file shown on the empty side (null = filler) */
  pl?: number | null;
}

export interface RowOptions {
  collapseUnchanged: boolean;
  contextLines: number;
  /** blocks the user expanded */
  expanded: Set<number>;
}

const len = (r?: [number, number]) => (r ? r[1] - r[0] : 0);

/** Expands aligned blocks into display rows, padding the shorter side. */
export function buildRows(view: FileView, opts: RowOptions): Row[] {
  const rows: Row[] = [];
  const last = view.blocks.length - 1;
  view.blocks.forEach((b: Block, i: number) => {
    const no = len(b.o);
    const nn = len(b.n);
    const count = Math.max(no, nn);
    const line = (r: [number, number] | undefined, k: number) => (r && k < r[1] - r[0] ? r[0] + k : null);
    const push = (k: number) => rows.push({ o: line(b.o, k), n: line(b.n, k), k: b.k, block: i, change: b.change });

    if (b.k === 'mov' && b.peer !== undefined && view.peers?.[b.peer]) {
      const p = view.peers[b.peer];
      const local = b.o ?? b.n!;
      const localIsOld = b.o !== undefined;
      // the whole move is in this block: include peer-only rows too
      const whole = p.local[0] >= local[0] && p.local[1] <= local[1];
      rows.push({ o: null, n: null, k: 'peerhead', block: i, change: b.change, peer: b.peer });
      for (const [l, pl] of p.rows) {
        if (l === null ? !whole : l < local[0] || l >= local[1]) continue;
        rows.push({ o: localIsOld ? l : null, n: localIsOld ? null : l, k: 'mov', block: i, change: b.change, peer: b.peer, pl });
      }
      return;
    }
    const foldable = (b.k === 'eq' || b.k === 'ws') && opts.collapseUnchanged && !opts.expanded.has(i);
    const ctx = opts.contextLines;
    const head = i === 0 ? 0 : ctx;
    const tail = i === last ? 0 : ctx;
    if (foldable && count > head + tail + 3) {
      for (let k = 0; k < head; k++) push(k);
      rows.push({ o: null, n: null, k: 'fold', block: i, hidden: count - head - tail });
      for (let k = count - tail; k < count; k++) push(k);
    } else {
      for (let k = 0; k < count; k++) push(k);
    }
  });
  return rows;
}

/** Row indices where a run of changes starts (for next/previous change). */
export function changeStarts(rows: Row[]): number[] {
  const out: number[] = [];
  let prevBlock = -1;
  rows.forEach((r, i) => {
    const changed = r.k === 'chg' || r.k === 'mov' || r.k === 'fmt' || r.k === 'peerhead';
    if (changed && r.block !== prevBlock) {
      // adjacent change blocks (e.g. mov right after chg) count as one stop
      const before = rows[i - 1];
      const contiguous = before && r.k !== 'peerhead' && (before.k === 'chg' || before.k === 'mov' || before.k === 'fmt');
      if (!contiguous) out.push(i);
    }
    prevBlock = r.block;
  });
  return out;
}
