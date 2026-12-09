// The tree-diff diff editor: a webview that looks like VS Code's side-by-side
// diff but is aligned and highlighted by tree-diff (see packages/diff-view).

import { ChildProcess } from 'child_process';
import * as path from 'path';
import * as vscode from 'vscode';
import { sideUri } from './content';
import { Comparison, FileView, refName } from './model';
import { CancelledError, Runner } from './runner';
import { Hunk, HunkActionId, StaleError, actionsFor, applyHunk } from './hunks';
import { themeCss } from './theme';

export const VIEW_TYPE = 'treeDiff.diff';

/** An edit made in the webview's editor (Monaco: 1-based, relative to the text before the batch). */
interface WebviewChange {
  range: { startLineNumber: number; startColumn: number; endLineNumber: number; endColumn: number };
  text: string;
}

export interface DiffTarget {
  /** repo-relative path (new side, or old side for deletions) */
  path: string;
  cmp: Comparison;
  /** move diff: the file code moved out of (old side); `path` is where it went (new side) */
  from?: string;
}

interface OpenOptions {
  preview?: boolean;
  viewColumn?: vscode.ViewColumn;
  preserveFocus?: boolean;
  reveal?: { side: 'old' | 'new'; line: number };
}

const key = (t: DiffTarget) => `${t.cmp.args.join(' ')}|${t.from ?? ''}|${t.path}`;

export class DiffEditorManager implements vscode.Disposable {
  private readonly panels = new Map<string, DiffPanel>();
  private preview: DiffPanel | undefined;
  active: DiffPanel | undefined;

  constructor(
    private readonly ctx: vscode.ExtensionContext,
    private readonly root: string,
    private readonly runner: Runner,
    /** opens VS Code's own diff for a target, bypassing interception */
    readonly openNative: (t: DiffTarget) => Thenable<unknown>,
  ) {
    ctx.subscriptions.push(
      vscode.window.registerWebviewPanelSerializer(VIEW_TYPE, {
        deserializeWebviewPanel: async (panel, state: { target?: DiffTarget } | undefined) => {
          if (state?.target) this.adopt(panel, state.target, {});
          else panel.dispose();
        },
      }),
      vscode.window.onDidChangeActiveColorTheme(() => this.forEach((p) => p.sendTheme())),
      vscode.workspace.onDidChangeConfiguration((e) => {
        if (e.affectsConfiguration('workbench.colorTheme') || e.affectsConfiguration('editor.tokenColorCustomizations')) {
          this.forEach((p) => p.sendTheme());
        }
        if (e.affectsConfiguration('treeDiff') || e.affectsConfiguration('editor')) this.forEach((p) => p.sendOptions());
      }),
    );
  }

  async open(target: DiffTarget, opts: OpenOptions = {}): Promise<DiffPanel> {
    const existing = this.panels.get(key(target));
    if (existing) {
      existing.panel.reveal(opts.viewColumn ?? existing.panel.viewColumn, opts.preserveFocus);
      if (opts.reveal) existing.reveal(opts.reveal);
      return existing;
    }
    // Like VS Code's preview editors: a preview diff replaces the previous one.
    if (opts.preview && this.preview && !this.preview.pinned) {
      const p = this.preview;
      this.panels.delete(key(p.target));
      p.retarget(target, opts.reveal);
      this.panels.set(key(target), p);
      p.panel.reveal(opts.viewColumn ?? p.panel.viewColumn, opts.preserveFocus);
      return p;
    }
    const panel = vscode.window.createWebviewPanel(
      VIEW_TYPE,
      title(target),
      { viewColumn: opts.viewColumn ?? vscode.ViewColumn.Active, preserveFocus: opts.preserveFocus },
      { enableScripts: true, retainContextWhenHidden: true, enableFindWidget: true, localResourceRoots: [this.media()] },
    );
    return this.adopt(panel, target, opts);
  }

  private adopt(panel: vscode.WebviewPanel, target: DiffTarget, opts: OpenOptions): DiffPanel {
    const p = new DiffPanel(panel, target, this.root, this.runner, this.media(), this, opts.reveal);
    p.pinned = !opts.preview;
    if (opts.preview) this.preview = p;
    this.panels.set(key(target), p);
    panel.onDidChangeViewState(() => {
      if (panel.active) this.active = p;
      else if (this.active === p) this.active = undefined;
      void vscode.commands.executeCommand('setContext', 'treeDiff.diffActive', !!this.active);
    });
    panel.onDidDispose(() => {
      this.panels.delete(key(p.target));
      if (this.preview === p) this.preview = undefined;
      if (this.active === p) this.active = undefined;
      p.dispose();
    });
    if (panel.active) this.active = p;
    return p;
  }

  /** a panel's target changed: keep the lookup key in step */
  rekey(p: DiffPanel, oldKey: string): void {
    if (this.panels.get(oldKey) === p) this.panels.delete(oldKey);
    this.panels.set(key(p.target), p);
  }

  refreshAll(): void {
    this.forEach((p) => p.refresh());
  }

  private forEach(f: (p: DiffPanel) => void): void {
    for (const p of this.panels.values()) f(p);
  }

  private media(): vscode.Uri {
    return vscode.Uri.joinPath(this.ctx.extensionUri, 'media');
  }

  dispose(): void {
    for (const p of [...this.panels.values()]) p.panel.dispose();
  }
}

function title(t: DiffTarget): string {
  if (t.from) return `${path.basename(t.from)} → ${path.basename(t.path)} (moved)`;
  return `${path.basename(t.path)} (${refName(t.cmp.oldRef)} ↔ ${refName(t.cmp.newRef)})`;
}

export class DiffPanel {
  pinned = true;
  /** last model sent to the webview (used by tests) */
  lastView: FileView | undefined;
  lastError: string | undefined;
  /** which renderer the webview mounted: 'monaco' (editable) or 'plain' */
  renderer: string | undefined;
  private disposables: vscode.Disposable[] = [];
  private proc: ChildProcess | undefined;
  private timer: NodeJS.Timeout | undefined;
  private ready = false;
  private collapse: boolean;
  /** The text the webview's editor holds (editable mode), to tell our own
   *  edits apart from changes made elsewhere. */
  private mirror: string | undefined;
  private edits: Promise<void> = Promise.resolve();
  /** what the webview shows: a refresh that finds the same diff doesn't re-render
   *  (saves and git changes refresh every open panel, usually to no effect) */
  private shown: string | undefined;
  /** last line at the top of the view (for "Open File") */
  private top: { side: 'old' | 'new'; line: number } | undefined;

  constructor(
    readonly panel: vscode.WebviewPanel,
    public target: DiffTarget,
    private readonly root: string,
    private readonly runner: Runner,
    private readonly media: vscode.Uri,
    private readonly manager: DiffEditorManager,
    private pendingReveal?: { side: 'old' | 'new'; line: number },
  ) {
    this.collapse = vscode.workspace.getConfiguration('treeDiff').get('diffEditor.collapseUnchanged', false);
    panel.iconPath = vscode.Uri.joinPath(media, 'icon.svg');
    panel.webview.html = this.html();
    this.disposables.push(
      panel.webview.onDidReceiveMessage((m) => this.onMessage(m)),
      vscode.workspace.onDidChangeTextDocument((e) => {
        if (!this.isOurDocument(e.document) || !e.contentChanges.length) return;
        const text = e.document.getText();
        if (this.mirror !== undefined && text !== this.mirror) {
          // changed outside the diff view: bring the view's editor up to date
          this.mirror = text;
          this.post({ type: 'setText', text });
        }
        this.updateTitle(e.document);
        this.schedule(250);
      }),
      vscode.workspace.onDidSaveTextDocument((d) => {
        if (!this.isOurDocument(d)) return;
        this.updateTitle(d);
        this.schedule(50);
      }),
      vscode.workspace.onDidCloseTextDocument((d) => {
        if (this.isOurDocument(d)) this.schedule(50);
      }),
    );
  }

  /** The editable file on the new side, when that side is the working tree. */
  private get fileUri(): vscode.Uri | undefined {
    return this.target.cmp.newRef === null ? vscode.Uri.file(path.join(this.root, this.target.path)) : undefined;
  }

  private isOurDocument(d: vscode.TextDocument): boolean {
    return !!this.fileUri && d.uri.toString() === this.fileUri.toString();
  }

  /** Editable when the new side is the working tree (and the setting allows it). */
  get editable(): boolean {
    return this.target.cmp.newRef === null && vscode.workspace.getConfiguration('treeDiff').get('diffEditor.editable', false);
  }

  private updateTitle(d?: vscode.TextDocument): void {
    // the dirty flag is updated after change events fire: read it on the next tick
    setTimeout(() => {
      this.panel.title = (d?.isDirty ? '● ' : '') + title(this.target);
    }, 0);
  }

  /** the user asked for the file's own diff instead of the move diff */
  private ownDiff = false;
  /** the file this panel was opened for, before switching to a move diff */
  private origin: string | undefined;

  retarget(target: DiffTarget, reveal?: { side: 'old' | 'new'; line: number }): void {
    this.warnUnsaved();
    const oldKey = key(this.target);
    this.target = target;
    this.manager.rekey(this, oldKey);
    this.mirror = undefined;
    this.shown = undefined;
    this.pendingReveal = reveal;
    this.panel.title = title(target);
    void this.panel.webview.postMessage({ type: 'reset' });
    void this.refresh();
  }

  reveal(r: { side: 'old' | 'new'; line: number }): void {
    void this.panel.webview.postMessage({ type: 'reveal', ...r });
  }

  post(message: unknown): void {
    const type = (message as { type: string }).type;
    if (type === 'error' || type === 'empty' || type === 'reset') this.shown = undefined;
    void this.panel.webview.postMessage(message);
  }

  private schedule(ms: number): void {
    clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.refresh(), ms);
  }

  async refresh(): Promise<void> {
    if (!this.ready) return;
    this.proc?.kill();
    let doc = vscode.workspace.textDocuments.find((d) => this.isOurDocument(d));
    if (!doc && this.editable && this.fileUri) {
      // load the document so edits in the view go through VS Code (dirty state, save, undo)
      doc = await Promise.resolve(vscode.workspace.openTextDocument(this.fileUri)).catch(() => undefined);
    }
    const buffer = doc?.isDirty ? { path: this.target.path, text: doc.getText() } : undefined;
    let view: FileView | undefined;
    let source: FileView | undefined;
    let label: { old: string; new: string };
    try {
      const from = this.target.from;
      const files = from ? [from, this.target.path] : [this.target.path];
      const r = await this.runner.views(this.target.cmp, files, buffer, (p) => (this.proc = p));
      view = r.views.find((v) => v.new_path === this.target.path) ?? r.views.find((v) => v.old_path === this.target.path) ?? r.views[0];
      if (from) {
        source = r.views.find((v) => v.old_path === from);
        if (!source || !view || view.new_path !== this.target.path) view = undefined;
      }
      label = { old: r.old_label, new: r.new_label };
    } catch (e) {
      if (e instanceof CancelledError) return;
      this.lastError = (e as Error).message;
      this.post({ type: 'error', message: (e as Error).message });
      return;
    }
    if (!view && this.target.from) {
      this.showOwnDiff();
      return;
    }
    if (!view) {
      this.post({ type: 'empty', message: `No changes in ${this.target.path} (${label.old} ↔ ${label.new}).` });
      return;
    }
    const moves = vscode.workspace.getConfiguration('treeDiff').get('diffEditor.moves', 'sideBySide');
    const peer = view.peers?.[0];
    if (!this.target.from && !this.ownDiff && peer && moves === 'sideBySide') {
      // code moved to/from another file: show that file on the other side
      this.origin = this.target.path;
      const move = peer.side === 'old' ? { from: peer.file, path: this.target.path } : { from: this.target.path, path: peer.file };
      this.retarget({ ...move, cmp: this.target.cmp }, this.pendingReveal ?? { side: peer.side, line: peer.start });
      return;
    }
    this.lastView = view;
    const labels = { old: refName(this.target.cmp.oldRef), new: refName(this.target.cmp.newRef) };
    const header = vscode.workspace.getConfiguration('treeDiff').get('diffEditor.showFileNames', true);
    const editable = this.editable && !!doc;
    // the editor's text is only (re)set on the first render; later renders only restyle it
    const text = editable && this.mirror === undefined ? doc!.getText() : undefined;
    if (text !== undefined) this.mirror = text;
    this.updateTitle(doc);
    const actions = this.target.from ? [] : actionsFor(this.target.cmp);
    const msg = { type: 'render', view, source, actions, labels: header ? labels : undefined, editable };
    const key = JSON.stringify(msg);
    if (key === this.shown && !this.pendingReveal && text === undefined) return;
    this.post({ ...msg, reveal: this.pendingReveal, text });
    this.shown = key;
    this.pendingReveal = undefined;
  }

  sendTheme(): void {
    this.post({ type: 'theme', css: themeCss() });
  }

  sendOptions(): void {
    const editor = vscode.workspace.getConfiguration('editor');
    const fontSize = editor.get<number>('fontSize', 14);
    const lh = editor.get<number>('lineHeight', 0);
    const lineHeight = lh === 0 ? Math.round(fontSize * (process.platform === 'darwin' ? 1.5 : 1.35)) : lh < 8 ? Math.round(lh * fontSize) : lh;
    this.post({
      type: 'options',
      lineHeight,
      tabSize: editor.get<number>('tabSize', 4),
      collapseUnchanged: this.collapse,
      contextLines: vscode.workspace.getConfiguration('treeDiff').get('diffEditor.contextLines', 3),
    });
  }

  /** Switches between the move diff (two files) and the file's own diff. */
  toggleMoves(): void {
    if (this.target.from) this.showOwnDiff();
    else {
      this.ownDiff = false;
      void this.refresh();
    }
  }

  private showOwnDiff(): void {
    if (!this.target.from) return;
    this.ownDiff = true;
    this.retarget({ path: this.origin ?? this.target.path, cmp: this.target.cmp });
  }

  toggleCollapse(): void {
    this.collapse = !this.collapse;
    this.post({ type: 'collapse', value: this.collapse });
  }

  /** Applies edits made in the webview to the real document, one batch at a time. */
  private applyEdits(changes: WebviewChange[]): Promise<void> {
    this.edits = this.edits.then(async () => {
      const doc = vscode.workspace.textDocuments.find((d) => this.isOurDocument(d));
      if (!doc) return;
      // ranges are relative to the text before this batch, which is the document's current text
      const text = doc.getText();
      const offsets = changes.map((c) => ({
        start: doc.offsetAt(new vscode.Position(c.range.startLineNumber - 1, c.range.startColumn - 1)),
        end: doc.offsetAt(new vscode.Position(c.range.endLineNumber - 1, c.range.endColumn - 1)),
        text: c.text,
      }));
      let expected = text;
      for (const o of [...offsets].sort((a, b) => b.start - a.start)) {
        expected = expected.slice(0, o.start) + o.text + expected.slice(o.end);
      }
      this.mirror = expected;
      const edit = new vscode.WorkspaceEdit();
      for (const o of offsets) edit.replace(doc.uri, new vscode.Range(doc.positionAt(o.start), doc.positionAt(o.end)), o.text);
      const ok = await vscode.workspace.applyEdit(edit);
      if (!ok || doc.getText() !== expected) {
        // rejected or raced with another change: resync the view to the document
        this.mirror = doc.getText();
        this.post({ type: 'setText', text: this.mirror });
      }
    });
    return this.edits;
  }

  private async hunk(action: HunkActionId, hunk: Hunk): Promise<void> {
    const v = this.lastView;
    try {
      if (!v || this.target.from) throw new Error('Nothing to apply.');
      this.pinned = true;
      await this.edits;
      await applyHunk(this.root, this.target.cmp, this.target.path, action, hunk, { old: v.old_lines.length, new: v.new_lines.length });
      this.lastError = undefined;
    } catch (e) {
      this.lastError = (e as Error).message;
      if (!(e instanceof StaleError)) void vscode.window.showErrorMessage(`tree-diff: ${(e as Error).message}`);
      else void vscode.window.showWarningMessage((e as Error).message);
    }
    // the diff changed (or the action failed): re-render either way, which
    // also re-enables the buttons
    this.shown = undefined;
    await this.refresh();
  }

  async save(): Promise<void> {
    await this.edits;
    const doc = vscode.workspace.textDocuments.find((d) => this.isOurDocument(d));
    if (doc?.isDirty) await doc.save();
  }

  /** Edits made here live in a document no editor may be showing: don't let them go unnoticed. */
  private warnUnsaved(): void {
    const doc = vscode.workspace.textDocuments.find((d) => this.isOurDocument(d));
    if (!doc?.isDirty) return;
    const shown = vscode.window.tabGroups.all.some((g) => g.tabs.some((t) => t.input instanceof vscode.TabInputText && t.input.uri.toString() === doc.uri.toString()));
    if (shown) return;
    const name = path.basename(doc.uri.fsPath);
    void vscode.window.showWarningMessage(`${name} has unsaved changes made in the tree-diff editor.`, 'Save', 'Show').then((a) => {
      if (a === 'Save') void doc.save();
      if (a === 'Show') void vscode.window.showTextDocument(doc);
    });
  }

  private async onMessage(m: {
    type: string;
    side?: 'old' | 'new';
    line?: number;
    target?: { side: 'old' | 'new'; file: string; line: number };
    changes?: WebviewChange[];
    renderer?: string;
    action?: string;
    hunk?: Hunk;
  }): Promise<void> {
    switch (m.type) {
      case 'edit':
        this.pinned = true;
        await this.applyEdits(m.changes ?? []);
        break;
      case 'hunk':
        await this.hunk(m.action as HunkActionId, m.hunk!);
        break;
      case 'save':
        await this.save();
        break;
      case 'mounted':
        this.renderer = m.renderer;
        break;
      case 'top':
        this.top = { side: m.side!, line: m.line! };
        break;
      case 'ready':
        this.ready = true;
        this.shown = undefined;
        this.sendTheme();
        this.sendOptions();
        this.post({ type: 'state', target: this.target });
        await this.refresh();
        break;
      case 'open':
        await this.openSide(m.side!, m.line!);
        break;
      case 'navigate': {
        const t = m.target!;
        const here = this.target.from ? undefined : this.target.path;
        if (here && t.file !== here) {
          // code moved to/from another file: show the two files side by side
          const move = t.side === 'old' ? { from: t.file, path: here } : { from: here, path: t.file };
          await this.manager.open({ ...move, cmp: this.target.cmp }, { reveal: { side: t.side, line: t.line } });
        } else {
          await this.manager.open({ path: t.file, cmp: this.target.cmp }, { reveal: { side: t.side, line: t.line } });
        }
        break;
      }
      case 'unmatched':
        // the move is gone (e.g. edited away): fall back to the file's own diff
        this.showOwnDiff();
        break;
      case 'interacted':
        // like VS Code: interacting with a preview editor keeps it open
        this.pinned = true;
        break;
    }
  }

  /** Opens the working file (or the old version) at the line shown at the top of the view. */
  openFileAtTop(): Promise<void> {
    const t = this.top ?? { side: 'new' as const, line: 0 };
    return this.openSide(this.target.cmp.newRef === null || t.side === 'new' ? 'new' : 'old', t.line);
  }

  async openSide(side: 'old' | 'new', line: number): Promise<void> {
    const file = side === 'old' && this.target.from ? this.target.from : this.target.path;
    const uri = sideUri(this.root, this.target.cmp, side, file);
    const pos = new vscode.Position(line, 0);
    await vscode.window.showTextDocument(uri, { selection: new vscode.Range(pos, pos), viewColumn: this.panel.viewColumn });
  }

  private html(): string {
    const w = this.panel.webview;
    const nonce = Math.random().toString(36).slice(2) + Math.random().toString(36).slice(2);
    const css = w.asWebviewUri(vscode.Uri.joinPath(this.media, 'diff-view.css'));
    const js = w.asWebviewUri(vscode.Uri.joinPath(this.media, 'webview.js'));
    const monaco = w.asWebviewUri(vscode.Uri.joinPath(this.media, 'monaco', 'vs'));
    return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${w.cspSource} 'unsafe-inline'; script-src 'nonce-${nonce}' ${w.cspSource}; font-src ${w.cspSource}; worker-src blob: data:; connect-src ${w.cspSource};">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<link rel="stylesheet" href="${css}">
<style>
  html, body { height: 100%; margin: 0; padding: 0; overflow: hidden; background: var(--vscode-editor-background); }
  #app { height: 100%; }
  .msg { padding: 24px; font: 13px var(--vscode-font-family); color: var(--vscode-descriptionForeground); }
  .msg.error { color: var(--vscode-errorForeground); white-space: pre-wrap; }
</style>
</head>
<body>
<div id="app"><div class="msg">Running tree-diff…</div></div>
<script nonce="${nonce}">window.MONACO_BASE = ${JSON.stringify(monaco.toString())};</script>
<script nonce="${nonce}" src="${monaco}/loader.js"></script>
<script nonce="${nonce}" src="${js}"></script>
</body>
</html>`;
  }

  dispose(): void {
    clearTimeout(this.timer);
    this.proc?.kill();
    this.warnUnsaved();
    for (const d of this.disposables) d.dispose();
  }
}
