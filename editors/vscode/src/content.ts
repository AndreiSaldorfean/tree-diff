import * as path from 'path';
import * as fs from 'fs';
import * as vscode from 'vscode';
import { exec } from './runner';
import { Comparison } from './model';

export const SCHEME = 'tree-diff';

interface Query {
  root: string;
  /** git revision, ':' for the index, null for the working tree */
  ref: string | null;
  /** 1-based inclusive line range: show only this slice */
  start?: number;
  end?: number;
}

/** Serves file contents at a git revision (or a slice of them) as read-only documents. */
export class GitContentProvider implements vscode.TextDocumentContentProvider {
  private readonly emitter = new vscode.EventEmitter<vscode.Uri>();
  readonly onDidChange = this.emitter.event;

  /** Re-read every open virtual document (refs like HEAD or the index may have moved). */
  refreshAll(): void {
    for (const d of vscode.workspace.textDocuments) {
      if (d.uri.scheme === SCHEME) this.emitter.fire(d.uri);
    }
  }

  async provideTextDocumentContent(uri: vscode.Uri): Promise<string> {
    const q = JSON.parse(uri.query) as Query;
    const rel = uri.path.replace(/^\//, '');
    let text: string;
    if (q.ref === null) {
      const fileUri = vscode.Uri.file(path.join(q.root, rel));
      const open = vscode.workspace.textDocuments.find((d) => d.uri.toString() === fileUri.toString());
      text = open ? open.getText() : await fs.promises.readFile(fileUri.fsPath, 'utf8');
    } else {
      const spec = q.ref === ':' ? `:${rel}` : `${q.ref}:${rel}`;
      try {
        text = await exec('git', ['show', spec], q.root);
      } catch {
        text = '';
      }
    }
    if (q.start !== undefined && q.end !== undefined) {
      text = text.split(/\r?\n/).slice(q.start - 1, q.end).join('\n') + '\n';
    }
    return text;
  }
}

function gitUri(root: string, rel: string, ref: string | null, range?: [number, number]): vscode.Uri {
  const q: Query = { root, ref };
  if (range) [q.start, q.end] = range;
  const tag = ref === null ? 'working tree' : ref === ':' ? 'index' : ref;
  // The fragment only makes the tab title unique/readable; the path keeps the extension for language detection.
  return vscode.Uri.from({ scheme: SCHEME, path: '/' + rel, query: JSON.stringify(q), fragment: tag });
}

/** URI for a whole file on one side of the comparison. */
export function sideUri(root: string, cmp: Comparison, side: 'old' | 'new', rel: string): vscode.Uri {
  if (side === 'new' && cmp.newRef === null) return vscode.Uri.file(path.join(root, rel));
  return gitUri(root, rel, side === 'old' ? cmp.oldRef : cmp.newRef);
}

/** URI for a slice of a file on one side of the comparison. */
export function sliceUri(root: string, cmp: Comparison, side: 'old' | 'new', rel: string, start: number, end: number): vscode.Uri {
  return gitUri(root, rel, side === 'old' ? cmp.oldRef : cmp.newRef, [start, end]);
}

export function refLabel(cmp: Comparison, side: 'old' | 'new'): string {
  const r = side === 'old' ? cmp.oldRef : cmp.newRef;
  return r === null ? 'working tree' : r === ':' ? 'index' : r;
}
