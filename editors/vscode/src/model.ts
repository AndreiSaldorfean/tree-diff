// Mirrors the JSON emitted by `tree-diff --json` (src/model.rs).

export interface Loc {
  file: string;
  kind: string;
  name: string;
  qual: string;
  /** 1-based, inclusive */
  start_line: number;
  end_line: number;
  depth: number;
}

export type Category =
  | 'moved' | 'moved-within' | 'renamed' | 'modified' | 'comments'
  | 'formatting' | 'added' | 'deleted' | 'toplevel' | 'unchanged';

export interface Change {
  id: number;
  category: Category;
  tags: string[];
  old: Loc | null;
  new: Loc | null;
  similarity: number | null;
  notes: string[];
  nested: boolean;
}

export interface FragLoc {
  file: string;
  context: string;
  start_line: number;
  end_line: number;
}

export interface Fragment {
  /** moved-block | extracted | inlined */
  kind: string;
  old: FragLoc;
  new: FragLoc;
  tokens: number;
  similarity: number;
  old_change: number;
  new_change: number;
}

export interface FileEntry {
  old_path: string | null;
  new_path: string | null;
  /** added | deleted | renamed | modified */
  status: string;
  language: string | null;
}

export interface Report {
  old_label: string;
  new_label: string;
  files: FileEntry[];
  changes: Change[];
  fragments: Fragment[];
  stats: Record<string, number>;
}

/** One file pair as aligned side-by-side rows; the full type lives in
 *  packages/diff-view/src/model.ts (the host only forwards it). */
export interface FileView {
  old_path: string | null;
  new_path: string | null;
  status: string;
  blocks: unknown[];
  old_lines: unknown[];
  new_lines: unknown[];
  /** cross-file moves: the other file and where the code is there */
  peers?: { side: 'old' | 'new'; file: string; start: number }[];
}

export interface ViewsReport extends Report {
  views: FileView[];
}

/** What is being compared. `null` new side = working tree, ':' = index. */
export interface Comparison {
  label: string;
  /** extra CLI args selecting the revisions */
  args: string[];
  oldRef: string;
  newRef: string | null;
}

export const WORKING: Comparison = { label: 'HEAD ↔ working tree', args: [], oldRef: 'HEAD', newRef: null };
export const STAGED: Comparison = { label: 'HEAD ↔ index', args: ['--staged'], oldRef: 'HEAD', newRef: ':' };
export const UNSTAGED: Comparison = { label: 'index ↔ working tree', args: ['--unstaged'], oldRef: ':', newRef: null };

export function sameComparison(a: Comparison, b: Comparison): boolean {
  return a.oldRef === b.oldRef && a.newRef === b.newRef && a.args.join('\0') === b.args.join('\0');
}

/** Labels like VS Code's own diff titles. */
export function refName(ref: string | null): string {
  return ref === null ? 'Working Tree' : ref === ':' ? 'Index' : /^[0-9a-f]{40}$/.test(ref) ? ref.slice(0, 8) : ref;
}

export interface CategoryStyle {
  title: string;
  icon: string;
  color: string;
  glyph: string;
  order: number;
}

export const STYLES: Record<Category, CategoryStyle> = {
  moved:          { title: 'Moved across files', icon: 'arrow-swap',      color: 'treeDiff.moved',       glyph: '⇄', order: 0 },
  'moved-within': { title: 'Moved within file',  icon: 'arrow-both',      color: 'treeDiff.movedWithin', glyph: '↕', order: 1 },
  renamed:        { title: 'Renamed',            icon: 'diff-renamed',    color: 'treeDiff.renamed',     glyph: '✎', order: 2 },
  modified:       { title: 'Modified',           icon: 'diff-modified',   color: 'treeDiff.modified',    glyph: '~', order: 3 },
  comments:       { title: 'Comments only',      icon: 'comment',         color: 'treeDiff.cosmetic',    glyph: '#', order: 4 },
  formatting:     { title: 'Formatting only',    icon: 'whitespace',      color: 'treeDiff.cosmetic',    glyph: '¶', order: 5 },
  added:          { title: 'Added',              icon: 'diff-added',      color: 'treeDiff.added',       glyph: '+', order: 6 },
  deleted:        { title: 'Deleted',            icon: 'diff-removed',    color: 'treeDiff.deleted',     glyph: '-', order: 7 },
  toplevel:       { title: 'Top-level code',     icon: 'symbol-file',     color: 'treeDiff.modified',    glyph: '~', order: 8 },
  unchanged:      { title: 'Unchanged',          icon: 'circle-outline',  color: 'treeDiff.cosmetic',    glyph: ' ', order: 9 },
};

/** Notes the CLI adds because we ask it for no embedded code. */
export function usefulNotes(c: Change): string[] {
  return c.notes.filter((n) => !n.startsWith('code omitted'));
}

export function displayName(c: Change): string {
  const l = (c.new ?? c.old)!;
  return l.kind === 'file' ? '(top level)' : `${l.kind} ${l.qual}`;
}

export function span(l: { file: string; start_line: number; end_line: number }): string {
  return l.start_line === l.end_line ? `${l.file}:${l.start_line}` : `${l.file}:${l.start_line}-${l.end_line}`;
}

/** One-line summary used in tree descriptions. */
export function summary(c: Change): string {
  const parts: string[] = [];
  switch (c.category) {
    case 'moved':
      parts.push(`moved from ${span(c.old!)}`);
      break;
    case 'moved-within':
      parts.push(`moved from line ${c.old!.start_line}`);
      break;
    case 'renamed':
      parts.push(`renamed from ${c.old!.name}`);
      break;
    case 'deleted':
      parts.push(`deleted from ${span(c.old!)}`);
      break;
    default:
      parts.push(c.category === 'toplevel' ? 'top-level code changed' : c.category);
  }
  if (c.old && c.new && c.old.name !== c.new.name && c.category !== 'renamed') {
    parts.push(`was ${c.old.name}`);
  }
  const extra = c.tags.filter((t) => t !== c.category && !(c.category === 'moved-within' && t === 'moved'));
  if (extra.length) parts.push(extra.join(', '));
  if (c.similarity !== null && c.similarity < 1 && c.category !== 'modified') {
    parts.push(`${Math.round(c.similarity * 100)}% similar`);
  }
  return parts.join(' · ');
}
