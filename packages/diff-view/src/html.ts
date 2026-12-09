// HTML for display rows, shared by the read-only renderer (index.ts) and
// the view zones of the editable Monaco renderer (editable.ts).

import { FileView, Peer, Seg, Side } from './model';
import { Row } from './rows';

export interface RowContext {
  view: FileView;
  rows: Row[];
  /** side -> line -> indices into view.annotations */
  annos: Record<Side, Map<number, number[]>>;
}

export function annotationIndex(view: FileView): Record<Side, Map<number, number[]>> {
  const annos: Record<Side, Map<number, number[]>> = { old: new Map(), new: new Map() };
  view.annotations.forEach((a, i) => {
    const m = annos[a.side];
    m.set(a.line, [...(m.get(a.line) ?? []), i]);
  });
  return annos;
}

export function rowHtml(ctx: RowContext, side: Side, i: number): string {
  const lines = side === 'old' ? ctx.view.old_lines : ctx.view.new_lines;
  const r = ctx.rows[i];
  if (r.k === 'fold') {
    return `<div class="td-row td-fold" data-b="${r.block}"><span class="td-g"></span><span class="td-fold-label">⋯ ${r.hidden} unchanged lines</span></div>`;
  }
  const line = side === 'old' ? r.o : r.n;
  const changeAttr = r.change !== undefined ? ` data-c="${r.change}"` : '';
  const peer = r.peer !== undefined ? ctx.view.peers?.[r.peer] : undefined;
  if (r.k === 'peerhead' && peer) return peerHead(ctx, side, peer, r.peer!);
  if (line === null && peer && peer.side === side && r.pl !== undefined && r.pl !== null) {
    // a line of the other file, next to the local end of the move
    const segs = peer.lines[r.pl - peer.start] ?? [];
    return `<div class="td-row t-mov td-peer" data-peer="${r.peer}" data-pl="${r.pl}"${changeAttr}><span class="td-g"><span class="td-ln">${r.pl + 1}</span><span class="td-sign">⇄</span></span><span class="td-c">${segsHtml(segs)}</span></div>`;
  }
  if (line === null) {
    const fill = r.k === 'mov' ? ' td-fill-mov' : '';
    return `<div class="td-row td-fill${fill}"${changeAttr}></div>`;
  }
  let tint = '';
  let sign = '';
  switch (r.k) {
    case 'chg':
      tint = side === 'old' ? 't-del' : 't-ins';
      sign = side === 'old' ? '−' : '+';
      break;
    case 'mov':
      tint = 't-mov';
      sign = '⇄';
      break;
    case 'fmt':
      tint = 't-fmt';
      sign = '≈';
      break;
    case 'ws':
      tint = 't-ws';
      break;
  }
  const code = segsHtml(lines[line] ?? []);
  let anno = '';
  for (const ai of ctx.annos[side].get(line) ?? []) {
    const a = ctx.view.annotations[ai];
    anno += `<span class="td-anno k-${a.kind}${a.target ? ' td-link' : ''}" data-a="${ai}"${a.change !== undefined ? ` data-c="${a.change}"` : ''}>${esc(a.text)}</span>`;
  }
  return `<div class="td-row ${tint}" data-r="${i}"${changeAttr}><span class="td-g"><span class="td-ln">${line + 1}</span><span class="td-sign">${sign}</span></span><span class="td-c">${code}</span>${anno}</div>`;
}

/** Header band above a cross-file move: each side names its own file. */
export function peerHead(ctx: RowContext, side: Side, p: Peer, idx: number): string {
  const lines = (a: number, b: number) => (b - a > 1 ? `${a + 1}–${b}` : `${a + 1}`);
  const localPath = (side === 'old' ? ctx.view.old_path : ctx.view.new_path) ?? '';
  let text: string;
  let link = '';
  if (side === p.side) {
    const verb = p.side === 'old' ? 'moved from' : 'moved to';
    const sim = p.modified && p.similarity !== null ? ` · modified, ${Math.round(p.similarity * 100)}% similar` : '';
    text = `<span class="td-ph-verb">⇄ ${verb}</span> ${caption(p.file)}<span class="td-ph-lines">:${lines(p.start, p.end)}</span><span class="td-ph-sim">${sim}</span>`;
    link = ` td-link" data-peer="${idx}`;
  } else {
    text = `${caption(localPath)}<span class="td-ph-lines">:${lines(p.local[0], p.local[1])}</span>`;
  }
  return `<div class="td-row td-peerhead${link}" data-c="${p.change}" title="${esc(side === p.side ? p.file : localPath)}"><span class="td-ph">${text}</span></div>`;
}

export function segsHtml(segs: Seg[]): string {
  let code = '';
  for (const [text, d, syn] of segs) {
    const cls = (syn ? `s-${syn}` : '') + (d !== 'eq' ? ` d-${d}` : '');
    code += cls ? `<span class="${cls}">${esc(text)}</span>` : esc(text);
  }
  return code;
}

/** `dir/name.c · rest` with the directory dimmed and the name emphasised. */
export function caption(text: string): string {
  const [path, ...rest] = text.split(' · ');
  const cut = path.lastIndexOf('/') + 1;
  const tail = rest.length ? `<span class="td-cap-rest"> · ${esc(rest.join(' · '))}</span>` : '';
  return `<span class="td-cap-dir">${esc(path.slice(0, cut))}</span><span class="td-cap-name">${esc(path.slice(cut))}</span>${tail}`;
}

export function esc(s: string): string {
  return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
}

/** Display width of a line, with tabs as 4 columns. */
export function cols(segs: Seg[]): number {
  let n = 0;
  for (const [t] of segs) for (const ch of t) n += ch === '\t' ? 4 - (n % 4) : 1;
  return n;
}

