import * as vscode from 'vscode';
import { GitContentProvider, SCHEME } from './content';
import { Change, Comparison, Fragment, Report, STAGED, STYLES, UNSTAGED, WORKING, Category, refName } from './model';
import { openOldSide } from './open';
import { DiffEditorManager, DiffTarget } from './diffEditor';
import { DiffInterceptor, targetFromDiff } from './intercept';
import { sideUri } from './content';
import * as path from 'path';
import { CancelledError, Runner, exec, gitRoot } from './runner';
import { ChangesTree, Grouping } from './tree';

export interface Api {
  diffs: DiffEditorManager;
}

export async function activate(ctx: vscode.ExtensionContext): Promise<Api | undefined> {
  const folder = vscode.workspace.workspaceFolders?.[0];
  if (!folder) return;
  const found = await gitRoot(folder.uri.fsPath);
  if (!found) return;
  const root: string = found;

  const runner = new Runner(root);
  const tree = new ChangesTree(root);
  const content = new GitContentProvider();
  const openNative = (t: DiffTarget) =>
    vscode.commands.executeCommand(
      'vscode.diff',
      sideUri(root, t.cmp, 'old', t.path),
      sideUri(root, t.cmp, 'new', t.path),
      `${path.basename(t.path)} (${refName(t.cmp.oldRef)} ↔ ${refName(t.cmp.newRef)})`,
    );
  const diffs = new DiffEditorManager(ctx, root, runner, openNative);
  const interceptor = new DiffInterceptor(root, diffs);
  const view = vscode.window.createTreeView('treeDiff.changes', { treeDataProvider: tree, showCollapseAll: true });
  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 50);
  status.command = 'treeDiff.compareWith';
  status.show();

  let cmp: Comparison = ctx.workspaceState.get<Comparison>('treeDiff.comparison') ?? WORKING;
  let report: Report | undefined;
  let grouping: Grouping = ctx.workspaceState.get<Grouping>('treeDiff.grouping') ?? 'file';
  tree.setGrouping(grouping);
  void vscode.commands.executeCommand('setContext', 'treeDiff.grouping', grouping);

  async function refresh(): Promise<void> {
    status.text = '$(sync~spin) tree-diff';
    view.description = cmp.label;
    try {
      report = await runner.report(cmp);
    } catch (e) {
      if (e instanceof CancelledError) return;
      report = undefined;
      tree.setReport(undefined);
      view.message = `tree-diff failed: ${(e as Error).message}`;
      status.text = '$(error) tree-diff';
      status.tooltip = (e as Error).message;
      return;
    }
    tree.setReport(report);
    diffs.refreshAll();
    content.refreshAll();
    const stats = Object.entries(report.stats)
      .filter(([k]) => k !== 'files')
      .map(([k, v]) => `${v} ${k}`)
      .join(' · ');
    view.message = tree.visibleChanges().length ? `${report.stats.files ?? 0} files · ${stats}` : undefined;
    view.badge = { value: tree.visibleChanges().length, tooltip: 'semantic changes' };
    status.text = `$(git-compare) ${statusText(report)}`;
    status.tooltip = `tree-diff: ${cmp.label}\n${stats || 'no changes'}\nClick to change the comparison`;
  }

  let timer: NodeJS.Timeout | undefined;
  function scheduleRefresh(): void {
    if (!vscode.workspace.getConfiguration('treeDiff').get('autoRefresh', true)) return;
    clearTimeout(timer);
    timer = setTimeout(() => void refresh(), 400);
  }

  async function setComparison(next: Comparison): Promise<void> {
    cmp = next;
    await ctx.workspaceState.update('treeDiff.comparison', cmp);
    await refresh();
  }

  async function compareWith(): Promise<void> {
    type Pick = vscode.QuickPickItem & { run: () => Promise<Comparison | undefined> };
    const picks: Pick[] = [
      { label: '$(edit) Working tree', description: 'HEAD ↔ working tree (incl. untracked)', run: async () => WORKING },
      { label: '$(check) Staged', description: 'HEAD ↔ index', run: async () => STAGED },
      { label: '$(diff) Unstaged', description: 'index ↔ working tree (plain `git diff`)', run: async () => UNSTAGED },
      { label: '$(git-branch) Working tree vs revision…', description: 'branch, tag or commit ↔ working tree', run: pickRevVsWorking },
      { label: '$(git-compare) Two revisions…', description: 'A..B, or A...B for the merge base', run: pickRange },
      { label: '$(git-commit) Single commit…', description: 'one commit vs its first parent', run: pickCommit },
    ];
    const choice = await vscode.window.showQuickPick(picks, { title: 'tree-diff: compare', placeHolder: `currently: ${cmp.label}` });
    const next = await choice?.run();
    if (next) await setComparison(next);
  }

  async function pickRevVsWorking(): Promise<Comparison | undefined> {
    const rev = await pickRef('Revision to compare the working tree against');
    return rev ? { label: `${rev} ↔ working tree`, args: [rev], oldRef: rev, newRef: null } : undefined;
  }

  async function pickRange(): Promise<Comparison | undefined> {
    const input = await vscode.window.showInputBox({
      title: 'tree-diff: two revisions',
      prompt: 'A..B compares A with B; A...B compares the merge base of A and B with B',
      value: 'main..HEAD',
    });
    if (!input) return;
    const m = /^(.+?)(\.\.\.?)(.+)$/.exec(input.trim());
    if (!m) {
      void vscode.window.showErrorMessage('Expected A..B or A...B');
      return;
    }
    const [, a, dots, b] = m;
    let oldRef = a;
    if (dots === '...') {
      try {
        oldRef = (await exec('git', ['merge-base', a, b], root)).trim();
      } catch (e) {
        void vscode.window.showErrorMessage(`git merge-base: ${(e as Error).message}`);
        return;
      }
    }
    return { label: `${a}${dots}${b}`, args: [`${a}${dots}${b}`], oldRef, newRef: b };
  }

  async function pickCommit(): Promise<Comparison | undefined> {
    const rev = await pickRef('Commit to show', true);
    if (!rev) return;
    let parent: string;
    try {
      parent = (await exec('git', ['rev-parse', '--verify', '--quiet', `${rev}^1`], root)).trim();
    } catch {
      parent = '4b825dc642cb6eb9a060e54bf8d69288fbee4904'; // empty tree: root commit
    }
    return { label: `show ${rev}`, args: ['show', rev], oldRef: parent, newRef: rev };
  }

  async function pickRef(title: string, commits = false): Promise<string | undefined> {
    type RefPick = vscode.QuickPickItem & { ref: string };
    const qp = vscode.window.createQuickPick<RefPick>();
    qp.title = `tree-diff: ${title}`;
    qp.placeholder = 'Pick or type a revision (e.g. HEAD~3, v1.2, origin/main)';
    qp.busy = true;
    qp.show();
    const items: RefPick[] = [];
    try {
      if (commits) {
        const log = await exec('git', ['log', '-n', '200', '--format=%h%x09%s%x09%cr'], root);
        for (const l of log.split('\n').filter(Boolean)) {
          const [h, s, when] = l.split('\t');
          items.push({ label: h, description: s, detail: when, ref: h });
        }
      } else {
        const refs = await exec('git', ['for-each-ref', '--sort=-committerdate', '--format=%(refname:short)%09%(objectname:short)%09%(subject)', 'refs/heads', 'refs/remotes', 'refs/tags'], root);
        for (const l of refs.split('\n').filter(Boolean)) {
          const [name, h, s] = l.split('\t');
          items.push({ label: name, description: `${h} ${s ?? ''}`, ref: name });
        }
      }
    } catch {
      // empty repo etc.: typing a revision still works
    }
    qp.items = items;
    qp.busy = false;
    return new Promise((resolve) => {
      qp.onDidAccept(() => {
        resolve(qp.selectedItems[0]?.ref ?? (qp.value.trim() || undefined));
        qp.hide();
      });
      qp.onDidHide(() => {
        resolve(undefined);
        qp.dispose();
      });
    });
  }

  let reportPanel: vscode.WebviewPanel | undefined;
  async function openReport(): Promise<void> {
    await vscode.window.withProgress(
      { location: vscode.ProgressLocation.Notification, title: 'tree-diff: building report…' },
      async () => {
        let html: string;
        try {
          html = await runner.html(cmp);
        } catch (e) {
          void vscode.window.showErrorMessage(`tree-diff: ${(e as Error).message}`);
          return;
        }
        if (!reportPanel) {
          reportPanel = vscode.window.createWebviewPanel('treeDiff.report', 'tree-diff report', vscode.ViewColumn.Active, {
            enableScripts: true,
            retainContextWhenHidden: true,
          });
          reportPanel.onDidDispose(() => (reportPanel = undefined));
        }
        reportPanel.title = `tree-diff: ${cmp.label}`;
        reportPanel.webview.html = html;
        reportPanel.reveal();
      },
    );
  }

  function setGrouping(g: Grouping): void {
    grouping = g;
    tree.setGrouping(g);
    void ctx.workspaceState.update('treeDiff.grouping', g);
    void vscode.commands.executeCommand('setContext', 'treeDiff.grouping', g);
  }

  // Watch for anything that can change the diff: saved/created/deleted files and git state.
  const watcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(root, '**/*'));
  const onFs = (uri: vscode.Uri) => {
    const p = uri.fsPath;
    if (/[\\/](node_modules|target|out|dist)[\\/]/.test(p)) return;
    if (/[\\/]\.git[\\/]/.test(p) && !/[\\/]\.git[\\/](HEAD|index|refs[\\/])/.test(p)) return;
    // Unsaved edits are caught on save; this covers external tools (git checkout, formatters, ...).
    if (vscode.workspace.textDocuments.some((d) => d.uri.fsPath === p && d.isDirty)) return;
    scheduleRefresh();
  };

  ctx.subscriptions.push(
    view,
    status,
    watcher,
    watcher.onDidChange(onFs),
    watcher.onDidCreate(onFs),
    watcher.onDidDelete(onFs),
    vscode.workspace.registerTextDocumentContentProvider(SCHEME, content),
    vscode.workspace.onDidSaveTextDocument(() => scheduleRefresh()),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration('treeDiff')) void refresh();
    }),
    vscode.commands.registerCommand('treeDiff.refresh', refresh),
    vscode.commands.registerCommand('treeDiff.compareWith', compareWith),
    vscode.commands.registerCommand('treeDiff.openReport', openReport),
    vscode.commands.registerCommand('treeDiff.groupByFile', () => setGrouping('file')),
    vscode.commands.registerCommand('treeDiff.groupByCategory', () => setGrouping('category')),
    diffs,
    interceptor,
    vscode.commands.registerCommand('treeDiff.openChange', (c: Change) => {
      const loc = (c.new ?? c.old)!;
      return diffs.open({ path: loc.file, cmp }, { preview: true, reveal: { side: c.new ? 'new' : 'old', line: loc.start_line - 1 } });
    }),
    vscode.commands.registerCommand('treeDiff.openOldSide', (c: Change) => openOldSide(root, cmp, c)),
    vscode.commands.registerCommand('treeDiff.openFragment', (f: Fragment) =>
      diffs.open({ path: f.new.file, cmp }, { preview: true, reveal: { side: 'new', line: f.new.start_line - 1 } }),
    ),
    // diff editor
    vscode.commands.registerCommand('treeDiff.diff.next', () => diffs.active?.post({ type: 'next' })),
    vscode.commands.registerCommand('treeDiff.diff.prev', () => diffs.active?.post({ type: 'prev' })),
    vscode.commands.registerCommand('treeDiff.diff.toggleCollapse', () => diffs.active?.toggleCollapse()),
    vscode.commands.registerCommand('treeDiff.diff.toggleMoves', () => diffs.active?.toggleMoves()),
    vscode.commands.registerCommand('treeDiff.diff.openFile', () => diffs.active?.openFileAtTop()),
    vscode.commands.registerCommand('treeDiff.diff.save', () => diffs.active?.save()),
    vscode.commands.registerCommand('treeDiff.diff.openNative', async () => {
      const p = diffs.active;
      if (!p) return;
      await openNative(p.target);
      p.panel.dispose();
    }),
    vscode.commands.registerCommand('treeDiff.openFileDiff', async (arg?: vscode.Uri | { resourceUri?: vscode.Uri; resourceGroupType?: number }) => {
      // from the Source Control context menu, an explorer/editor URI, or the active editor
      let uri: vscode.Uri | undefined;
      let c = cmp;
      if (arg instanceof vscode.Uri) uri = arg;
      else if (arg?.resourceUri) {
        uri = arg.resourceUri;
        // git extension resource groups: 1 = staged (index), 2 = working tree
        c = arg.resourceGroupType === 1 ? STAGED : arg.resourceGroupType === 2 ? UNSTAGED : cmp;
      }
      const tab = vscode.window.tabGroups.activeTabGroup.activeTab?.input;
      if (!uri && tab instanceof vscode.TabInputTextDiff) {
        const t = targetFromDiff(root, tab.original, tab.modified);
        if (t) {
          await diffs.open(t, {});
          return;
        }
        uri = tab.modified;
      }
      uri ??= vscode.window.activeTextEditor?.document.uri;
      if (!uri || uri.scheme !== 'file') return;
      const rel = path.relative(root, uri.fsPath).split(path.sep).join('/');
      const line = vscode.window.activeTextEditor?.document.uri.toString() === uri.toString() ? vscode.window.activeTextEditor.selection.active.line : undefined;
      await diffs.open({ path: rel, cmp: c }, { reveal: line !== undefined ? { side: 'new', line } : undefined });
    }),
    { dispose: () => clearTimeout(timer) },
  );

  await refresh();
  return { diffs };
}

function statusText(r: Report): string {
  const order: Category[] = ['moved', 'moved-within', 'renamed', 'modified', 'added', 'deleted'];
  const parts = order.filter((k) => r.stats[k]).map((k) => `${STYLES[k].glyph}${r.stats[k]}`);
  return parts.length ? parts.join(' ') : 'no changes';
}

export function deactivate(): void {}
