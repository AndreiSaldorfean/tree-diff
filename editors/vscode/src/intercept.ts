// Replaces the diff editors that the built-in Git extension opens (clicking a
// file in Source Control, timeline entries, ...) with the tree-diff editor.

import * as path from 'path';
import * as vscode from 'vscode';
import { DiffEditorManager, DiffTarget } from './diffEditor';
import { Comparison, STAGED, UNSTAGED, WORKING } from './model';

/** Extensions tree-diff parses with tree-sitter (src/lang.rs). */
const PARSED = new Set(['rs', 'py', 'pyi', 'js', 'mjs', 'cjs', 'jsx', 'ts', 'mts', 'cts', 'tsx', 'go', 'c', 'h', 'java']);

interface GitQuery {
  path: string;
  ref: string;
}

function gitQuery(uri: vscode.Uri): GitQuery | undefined {
  if (uri.scheme !== 'git') return undefined;
  try {
    const q = JSON.parse(uri.query) as GitQuery;
    return typeof q.path === 'string' && typeof q.ref === 'string' ? q : undefined;
  } catch {
    return undefined;
  }
}

/** The git extension's refs: '' and '~' read the index; '~1'..'~3' are merge stages. */
function ref(r: string): string | undefined {
  if (r === '' || r === '~') return ':';
  if (/^~\d$/.test(r)) return undefined;
  return r;
}

/** Maps a (git: / file:) diff pair onto a tree-diff comparison. */
export function targetFromDiff(root: string, original: vscode.Uri, modified: vscode.Uri): DiffTarget | undefined {
  const o = gitQuery(original);
  if (!o) return undefined;
  const oldRef = ref(o.ref);
  if (oldRef === undefined) return undefined;
  let newRef: string | null;
  let file: string;
  if (modified.scheme === 'file') {
    newRef = null;
    file = modified.fsPath;
  } else {
    const m = gitQuery(modified);
    if (!m) return undefined;
    const r = ref(m.ref);
    if (r === undefined) return undefined;
    newRef = r;
    file = m.path;
  }
  const rel = path.relative(root, file).split(path.sep).join('/');
  if (rel.startsWith('..')) return undefined;

  let cmp: Comparison | undefined;
  if (oldRef === ':' && newRef === null) cmp = UNSTAGED;
  else if (oldRef === 'HEAD' && newRef === ':') cmp = STAGED;
  else if (oldRef === 'HEAD' && newRef === null) cmp = WORKING;
  else if (oldRef === ':' || newRef === ':') cmp = undefined; // index vs a commit: not a tree-diff mode
  else if (newRef === null) cmp = { label: `${oldRef} ↔ working tree`, args: [oldRef], oldRef, newRef: null };
  else cmp = { label: `${oldRef} ↔ ${newRef}`, args: [oldRef, newRef], oldRef, newRef };
  return cmp ? { path: rel, cmp } : undefined;
}

export function shouldIntercept(rel: string): boolean {
  const mode = vscode.workspace.getConfiguration('treeDiff').get<string>('diffEditor.replaceScmDiff', 'supported');
  if (mode === 'never') return false;
  if (mode === 'always') return true;
  return PARSED.has(path.extname(rel).slice(1).toLowerCase());
}

export class DiffInterceptor implements vscode.Disposable {
  /** native diffs we opened on purpose ("Open Native Diff"): leave them alone */
  private readonly bypass = new Set<string>();
  private readonly sub: vscode.Disposable;

  constructor(private readonly root: string, private readonly manager: DiffEditorManager) {
    this.sub = vscode.window.tabGroups.onDidChangeTabs((e) => {
      for (const tab of [...e.opened, ...e.changed]) void this.handle(tab);
    });
  }

  allowNative(original: vscode.Uri, modified: vscode.Uri): void {
    const k = original.toString() + '|' + modified.toString();
    this.bypass.add(k);
    setTimeout(() => this.bypass.delete(k), 3000);
  }

  private async handle(tab: vscode.Tab): Promise<void> {
    const input = tab.input;
    if (!(input instanceof vscode.TabInputTextDiff)) return;
    if (this.bypass.has(input.original.toString() + '|' + input.modified.toString())) return;
    const target = targetFromDiff(this.root, input.original, input.modified);
    if (!target || !shouldIntercept(target.path)) return;
    const column = tab.group.viewColumn;
    const preview = tab.isPreview;
    const focus = tab.isActive;
    // the tab may have been closed or replaced in the meantime
    const still = tab.group.tabs.find((t) => t.input instanceof vscode.TabInputTextDiff && t.input.modified.toString() === input.modified.toString() && t.input.original.toString() === input.original.toString());
    if (!still) return;
    await this.manager.open(target, { preview, viewColumn: column, preserveFocus: !focus });
    await vscode.window.tabGroups.close(still, true);
  }

  dispose(): void {
    this.sub.dispose();
  }
}
