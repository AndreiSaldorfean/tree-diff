import * as vscode from 'vscode';
import { Change, Comparison } from './model';
import { sideUri } from './content';

/** Opens the old side of a change (e.g. "where did this come from?"). */
export async function openOldSide(root: string, cmp: Comparison, c: Change): Promise<void> {
  if (!c.old) return;
  await vscode.window.showTextDocument(sideUri(root, cmp, 'old', c.old.file), {
    selection: new vscode.Range(c.old.start_line - 1, 0, c.old.end_line, 0),
    preview: true,
  });
}
