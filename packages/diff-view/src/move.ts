// A "move diff": the file a hunk left (old side) against the file it went to
// (new side), both shown whole, with the moved code aligned and its edits
// highlighted. Built from the two per-file views of a cross-file move.

import { Block, FileView, Peer, Seg } from './model';

/** [old line in `from`, new line in `to`], either may be null */
type Pair = [number | null, number | null];

interface Move {
  change: number;
  pairs: Pair[];
  /** highlighted moved lines, by line number */
  oldSegs: Map<number, Seg[]>;
  newSegs: Map<number, Seg[]>;
}

const first = (pairs: Pair[], i: 0 | 1) => pairs.find((p) => p[i] !== null)?.[i] ?? null;
const lastOf = (pairs: Pair[], i: 0 | 1) => [...pairs].reverse().find((p) => p[i] !== null)?.[i] ?? null;

/**
 * Combines the view of the file code moved out of (`from`, its old side) and
 * the view of the file it moved into (`to`, its new side). Returns undefined
 * when the two views share no move.
 */
export function moveView(from: FileView, to: FileView): FileView | undefined {
  const fromPath = from.old_path;
  const toPath = to.new_path;
  if (!fromPath || !toPath) return undefined;

  const moves: Move[] = [];
  // the destination's peers: local = new line in `to`, peer = old line in `from`
  for (const p of to.peers ?? []) {
    if (p.side !== 'old' || p.file !== fromPath) continue;
    moves.push(fromPeer(p, (local, peer) => [peer, local], to.new_lines, 'new'));
  }
  if (!moves.length) {
    // or the source's peers: local = old line in `from`, peer = new line in `to`
    for (const p of from.peers ?? []) {
      if (p.side !== 'new' || p.file !== toPath) continue;
      moves.push(fromPeer(p, (local, peer) => [local, peer], from.old_lines, 'old'));
    }
  }
  if (!moves.length) return undefined;

  // keep moves that appear in the same order in both files
  moves.sort((a, b) => (first(a.pairs, 0) ?? 0) - (first(b.pairs, 0) ?? 0));
  const kept: Move[] = [];
  for (const m of moves) {
    const prev = kept[kept.length - 1];
    if (!prev || ((first(m.pairs, 0) ?? 0) > (lastOf(prev.pairs, 0) ?? -1) && (first(m.pairs, 1) ?? 0) > (lastOf(prev.pairs, 1) ?? -1))) kept.push(m);
  }

  // the rest of each file keeps its own change highlights
  const oldLines = from.old_lines.slice();
  const newLines = to.new_lines.slice();
  const blocks: Block[] = [];
  let o = 0;
  let n = 0;
  for (const m of kept) {
    const o0 = first(m.pairs, 0) ?? o;
    const n0 = first(m.pairs, 1) ?? n;
    context(blocks, [o, o0], [n, n0], true);
    for (const [l, segs] of m.oldSegs) oldLines[l] = segs;
    for (const [l, segs] of m.newSegs) newLines[l] = segs;
    moved(blocks, m);
    o = (lastOf(m.pairs, 0) ?? o0 - 1) + 1;
    n = (lastOf(m.pairs, 1) ?? n0 - 1) + 1;
  }
  context(blocks, [o, oldLines.length], [n, newLines.length], false);

  return {
    old_path: fromPath,
    new_path: toPath,
    status: 'moved',
    language: to.language ?? from.language,
    old_lines: oldLines,
    new_lines: newLines,
    blocks,
    annotations: [],
  };
}

function fromPeer(
  p: Peer,
  pair: (local: number | null, peer: number | null) => Pair,
  localLines: Seg[][],
  localSide: 'old' | 'new',
): Move {
  const pairs = p.rows.map(([local, peer]) => pair(local, peer));
  const oldSegs = new Map<number, Seg[]>();
  const newSegs = new Map<number, Seg[]>();
  for (const [local, peer] of p.rows) {
    const peerSegs = peer !== null ? p.lines[peer - p.start] : undefined;
    const localSegs = local !== null ? localLines[local] : undefined;
    const [oldL, newL] = pair(local, peer);
    const [oS, nS] = localSide === 'new' ? [peerSegs, localSegs] : [localSegs, peerSegs];
    if (oldL !== null && oS) oldSegs.set(oldL, oS);
    if (newL !== null && nS) newSegs.set(newL, nS);
  }
  return { change: p.change, pairs, oldSegs, newSegs };
}

/** Unrelated lines of the two files; before a move they line up at its top. */
function context(blocks: Block[], o: [number, number], n: [number, number], bottom: boolean): void {
  const lo = o[1] - o[0];
  const ln = n[1] - n[0];
  if (!lo && !ln) return;
  const both = Math.min(lo, ln);
  if (bottom) {
    if (lo > both) blocks.push({ k: 'eq', o: [o[0], o[1] - both] });
    if (ln > both) blocks.push({ k: 'eq', n: [n[0], n[1] - both] });
    if (both) blocks.push({ k: 'eq', o: [o[1] - both, o[1]], n: [n[1] - both, n[1]] });
  } else {
    if (both) blocks.push({ k: 'eq', o: [o[0], o[0] + both], n: [n[0], n[0] + both] });
    if (lo > both) blocks.push({ k: 'eq', o: [o[0] + both, o[1]] });
    if (ln > both) blocks.push({ k: 'eq', n: [n[0] + both, n[1]] });
  }
}

/** The moved lines: runs of paired lines, and lines only one side has. */
function moved(blocks: Block[], m: Move): void {
  let i = 0;
  while (i < m.pairs.length) {
    const [a, b] = m.pairs[i];
    let j = i + 1;
    const shape = (p: Pair) => (p[0] !== null ? 1 : 0) + (p[1] !== null ? 2 : 0);
    const next = (p: Pair, d: number) => (a === null || p[0] === a + d) && (b === null || p[1] === b + d);
    while (j < m.pairs.length && shape(m.pairs[j]) === shape(m.pairs[i]) && next(m.pairs[j], j - i)) j++;
    const k = j - i;
    blocks.push({
      k: 'mov',
      change: m.change,
      ...(a !== null ? { o: [a, a + k] as [number, number] } : {}),
      ...(b !== null ? { n: [b, b + k] as [number, number] } : {}),
    });
    i = j;
  }
}
