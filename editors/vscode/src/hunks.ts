// Stage / unstage / revert one changed block of a diff, like the buttons in
// VS Code's own diff editor. Staging writes the index directly (the same way
// VS Code's git extension stages a selection); reverting edits the document.

import * as fs from 'fs';
import * as path from 'path';
import * as vscode from 'vscode';
import { Comparison } from './model';
import { exec } from './runner';

export type HunkActionId = 'revert' | 'stage' | 'unstage';

/** 0-based, half-open line ranges; an empty range is an insertion point. */
export interface Hunk {
  o: [number, number];
  n: [number, number];
}

const BUTTONS: Record<HunkActionId, { glyph: string; title: string }> = {
  revert: { glyph: '→', title: 'Revert Block' },
  stage: { glyph: '+', title: 'Stage Block' },
  unstage: { glyph: '−', title: 'Unstage Block' },
};

/** The buttons that make sense for a comparison, in VS Code's order. */
export function actionsFor(cmp: Comparison): { id: HunkActionId; glyph: string; title: string }[] {
  let ids: HunkActionId[] = [];
  if (cmp.newRef === null) ids = cmp.oldRef === ':' ? ['revert', 'stage'] : ['revert'];
  else if (cmp.newRef === ':' && cmp.oldRef === 'HEAD') ids = ['unstage'];
  return ids.map((id) => ({ id, ...BUTTONS[id] }));
}

interface Lines {
  lines: string[];
  eol: string;
  /** ends with a newline */
  final: boolean;
}

export function splitLines(text: string): Lines {
  const eol = text.includes('\r\n') ? '\r\n' : '\n';
  const final = text.endsWith('\n');
  const body = final ? text.slice(0, text.endsWith('\r\n') ? -2 : -1) : text;
  return { lines: text === '' ? [] : body.split(/\r?\n/), eol, final: final || text === '' };
}

export function joinLines(l: Lines): string {
  return l.lines.length ? l.lines.join(l.eol) + (l.final ? l.eol : '') : '';
}

/** `target` with lines [a, b) replaced by `with`. */
function splice(target: Lines, [a, b]: [number, number], lines: string[]): Lines {
  const out = target.lines.slice();
  out.splice(a, b - a, ...lines);
  return { ...target, lines: out, final: target.final || (b >= target.lines.length && lines.length > 0) };
}

async function blob(root: string, ref: string, rel: string): Promise<Lines> {
  try {
    return splitLines(await exec('git', ['show', ref === ':' ? `:${rel}` : `${ref}:${rel}`], root));
  } catch {
    return splitLines(''); // not in that revision (added / untracked file)
  }
}

async function writeIndex(root: string, rel: string, text: string): Promise<void> {
  const sha = (await exec('git', ['hash-object', '-w', '--stdin', '--no-filters'], root, undefined, text)).trim();
  let mode = (await exec('git', ['ls-files', '-s', '--', rel], root)).split(' ')[0];
  if (!/^1[0-7]{5}$/.test(mode)) {
    const exe = (() => {
      try {
        return (fs.statSync(path.join(root, rel)).mode & 0o111) !== 0;
      } catch {
        return false;
      }
    })();
    mode = exe ? '100755' : '100644';
  }
  await exec('git', ['update-index', '--add', '--cacheinfo', `${mode},${sha},${rel}`], root);
}

/** Replaces the document's text, touching only the part that differs. */
async function setText(doc: vscode.TextDocument, text: string): Promise<boolean> {
  const cur = doc.getText();
  if (cur === text) return true;
  let a = 0;
  while (a < cur.length && a < text.length && cur[a] === text[a]) a++;
  let b = 0;
  while (b < cur.length - a && b < text.length - a && cur[cur.length - 1 - b] === text[text.length - 1 - b]) b++;
  const edit = new vscode.WorkspaceEdit();
  edit.replace(doc.uri, new vscode.Range(doc.positionAt(a), doc.positionAt(cur.length - b)), text.slice(a, text.length - b));
  return vscode.workspace.applyEdit(edit);
}

export class StaleError extends Error {
  constructor() {
    super('The file changed since the diff was computed. The diff was refreshed; try again.');
  }
}

/**
 * Applies `action` to `hunk` of `rel` in comparison `cmp`. `oldCount` /
 * `newCount` are the line counts the diff was computed on (to refuse
 * acting on stale line numbers).
 */
export async function applyHunk(
  root: string,
  cmp: Comparison,
  rel: string,
  action: HunkActionId,
  hunk: Hunk,
  counts: { old: number; new: number },
): Promise<void> {
  const oldSide = await blob(root, cmp.oldRef, rel);
  if (oldSide.lines.length !== counts.old) throw new StaleError();
  const taken = oldSide.lines.slice(hunk.o[0], hunk.o[1]);

  if (action === 'unstage') {
    const index = await blob(root, ':', rel);
    if (index.lines.length !== counts.new) throw new StaleError();
    await writeIndex(root, rel, joinLines(splice(index, hunk.n, taken)));
    return;
  }

  // the working-tree side: the open document (with unsaved edits) or the file
  const uri = vscode.Uri.file(path.join(root, rel));
  const doc = await Promise.resolve(vscode.workspace.openTextDocument(uri)).catch(() => undefined);
  const work = splitLines(doc ? doc.getText() : fs.existsSync(uri.fsPath) ? fs.readFileSync(uri.fsPath, 'utf8') : '');
  if (work.lines.length !== counts.new) throw new StaleError();

  if (action === 'stage') {
    const added = work.lines.slice(hunk.n[0], hunk.n[1]);
    const next = splice(oldSide, hunk.o, added);
    if (!oldSide.lines.length) next.eol = work.eol;
    await writeIndex(root, rel, joinLines(next));
    return;
  }

  // revert: put the old lines back in the working copy
  if (!doc) throw new Error(`Can't open ${rel}.`);
  const wasDirty = doc.isDirty;
  const next = splice(work, hunk.n, taken);
  if (!(await setText(doc, joinLines(next)))) throw new Error(`Couldn't edit ${rel}.`);
  // like VS Code's revert, don't leave an unseen file with unsaved changes
  if (!wasDirty) await doc.save();
}
