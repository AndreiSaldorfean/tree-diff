import * as path from 'path';
import * as vscode from 'vscode';
import { Category, Change, Fragment, Report, STYLES, displayName, span, summary, usefulNotes } from './model';

export type Grouping = 'file' | 'category';

type Node =
  | { type: 'file'; file: string; status: string; changes: Change[] }
  | { type: 'category'; category: Category; changes: Change[] }
  | { type: 'change'; change: Change; showFile: boolean }
  | { type: 'fragment'; fragment: Fragment; side: 'old' | 'new' };

const STATUS_LETTER: Record<string, string> = { added: 'A', deleted: 'D', renamed: 'R', modified: 'M' };

export class ChangesTree implements vscode.TreeDataProvider<Node> {
  private readonly emitter = new vscode.EventEmitter<Node | undefined>();
  readonly onDidChangeTreeData = this.emitter.event;

  private report: Report | undefined;
  private fragmentsByChange = new Map<number, { fragment: Fragment; side: 'old' | 'new' }[]>();
  grouping: Grouping = 'file';

  constructor(private readonly root: string) {}

  setReport(report: Report | undefined): void {
    this.report = report;
    this.fragmentsByChange.clear();
    for (const f of report?.fragments ?? []) {
      this.push(f.new_change, { fragment: f, side: 'new' });
      if (f.old_change !== f.new_change) this.push(f.old_change, { fragment: f, side: 'old' });
    }
    this.emitter.fire(undefined);
  }

  setGrouping(g: Grouping): void {
    this.grouping = g;
    this.emitter.fire(undefined);
  }

  private push(id: number, v: { fragment: Fragment; side: 'old' | 'new' }): void {
    const list = this.fragmentsByChange.get(id) ?? [];
    list.push(v);
    this.fragmentsByChange.set(id, list);
  }

  /** Changes worth listing, given the user's settings. */
  visibleChanges(): Change[] {
    const cfg = vscode.workspace.getConfiguration('treeDiff');
    const nested = cfg.get('showNested', false);
    const top = cfg.get('showTopLevel', true);
    return (this.report?.changes ?? []).filter(
      (c) => c.category !== 'unchanged' && (nested || !c.nested) && (top || c.category !== 'toplevel'),
    );
  }

  getChildren(node?: Node): Node[] {
    if (!this.report) return [];
    if (!node) return this.grouping === 'file' ? this.fileNodes() : this.categoryNodes();
    switch (node.type) {
      case 'file':
        return node.changes.map((change) => ({ type: 'change', change, showFile: false }));
      case 'category':
        return node.changes.map((change) => ({ type: 'change', change, showFile: true }));
      case 'change':
        return (this.fragmentsByChange.get(node.change.id) ?? []).map(({ fragment, side }) => ({ type: 'fragment', fragment, side }));
      case 'fragment':
        return [];
    }
  }

  private fileNodes(): Node[] {
    const status = new Map<string, string>();
    for (const f of this.report!.files) {
      status.set((f.new_path ?? f.old_path)!, f.status);
    }
    const groups = new Map<string, Change[]>();
    for (const c of this.visibleChanges()) {
      const file = (c.new ?? c.old)!.file;
      if (!groups.has(file)) groups.set(file, []);
      groups.get(file)!.push(c);
    }
    // Keep the CLI's file order, then anything left over.
    const order = [...status.keys(), ...[...groups.keys()].filter((f) => !status.has(f))];
    return order
      .filter((f) => groups.has(f))
      .map((file) => ({
        type: 'file' as const,
        file,
        status: status.get(file) ?? 'modified',
        changes: groups.get(file)!.sort((a, b) => line(a) - line(b)),
      }));
  }

  private categoryNodes(): Node[] {
    const groups = new Map<Category, Change[]>();
    for (const c of this.visibleChanges()) {
      if (!groups.has(c.category)) groups.set(c.category, []);
      groups.get(c.category)!.push(c);
    }
    return [...groups.entries()]
      .sort(([a], [b]) => STYLES[a].order - STYLES[b].order)
      .map(([category, changes]) => ({ type: 'category' as const, category, changes }));
  }

  getTreeItem(node: Node): vscode.TreeItem {
    switch (node.type) {
      case 'file': {
        const item = new vscode.TreeItem(path.basename(node.file), vscode.TreeItemCollapsibleState.Expanded);
        item.resourceUri = vscode.Uri.file(path.join(this.root, node.file));
        const dir = path.dirname(node.file);
        item.description = `${dir === '.' ? '' : dir + '  '}${STATUS_LETTER[node.status] ?? ''} · ${node.changes.length}`;
        item.tooltip = `${node.file} (${node.status})`;
        item.contextValue = 'file';
        return item;
      }
      case 'category': {
        const s = STYLES[node.category];
        const item = new vscode.TreeItem(s.title, vscode.TreeItemCollapsibleState.Expanded);
        item.iconPath = new vscode.ThemeIcon(s.icon, new vscode.ThemeColor(s.color));
        item.description = String(node.changes.length);
        item.contextValue = 'category';
        return item;
      }
      case 'change': {
        const c = node.change;
        const s = STYLES[c.category];
        const frags = this.fragmentsByChange.get(c.id)?.length ?? 0;
        const item = new vscode.TreeItem(
          displayName(c),
          frags ? vscode.TreeItemCollapsibleState.Collapsed : vscode.TreeItemCollapsibleState.None,
        );
        item.iconPath = new vscode.ThemeIcon(s.icon, new vscode.ThemeColor(s.color));
        const where = node.showFile ? span((c.new ?? c.old)!) : `:${(c.new ?? c.old)!.start_line}`;
        item.description = `${summary(c)}  ${where}`;
        item.tooltip = changeTooltip(c);
        item.command = { command: 'treeDiff.openChange', title: 'Open Change', arguments: [c] };
        item.contextValue = 'change';
        return item;
      }
      case 'fragment': {
        const f = node.fragment;
        const other = node.side === 'new' ? f.old : f.new;
        const verb =
          f.kind === 'extracted' ? (node.side === 'new' ? 'extracted from' : 'extracted into')
          : f.kind === 'inlined' ? (node.side === 'new' ? 'inlined from' : 'inlined into')
          : node.side === 'new' ? 'block moved from' : 'block moved to';
        const item = new vscode.TreeItem(`${verb} ${other.context}`, vscode.TreeItemCollapsibleState.None);
        item.iconPath = new vscode.ThemeIcon('git-pull-request-go-to-changes', new vscode.ThemeColor('treeDiff.moved'));
        item.description = `${span(other)} · ${f.tokens} tokens · ${Math.round(f.similarity * 100)}%`;
        item.tooltip = `${f.kind}: ${f.old.context} ${span(f.old)} → ${f.new.context} ${span(f.new)}`;
        item.command = { command: 'treeDiff.openFragment', title: 'Open Moved Block', arguments: [f] };
        return item;
      }
    }
  }
}

function line(c: Change): number {
  return (c.new ?? c.old)!.start_line;
}

export function changeTooltip(c: Change): vscode.MarkdownString {
  const md = new vscode.MarkdownString();
  const s = STYLES[c.category];
  md.appendMarkdown(`**${s.glyph} ${escape(displayName(c))}** — ${escape(summary(c))}\n\n`);
  if (c.old) md.appendMarkdown(`old: \`${span(c.old)}\`  \n`);
  if (c.new) md.appendMarkdown(`new: \`${span(c.new)}\`  \n`);
  for (const n of usefulNotes(c)) md.appendMarkdown(`\n↳ ${escape(n)}  `);
  return md;
}

function escape(s: string): string {
  return s.replace(/[\\`*_{}[\]()#+\-.!|<>]/g, '\\$&');
}
