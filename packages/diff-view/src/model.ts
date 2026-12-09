// The side-by-side view model emitted by `tree-diff --views` (src/view.rs).
// All line numbers are 0-based; ranges are half-open [start, end).

/** [text, diff class, syntax class] */
export type Seg = [string, 'eq' | 'del' | 'ins' | 'mov', string];

export type BlockKind = 'eq' | 'ws' | 'chg' | 'fmt' | 'mov';

export interface Block {
  k: BlockKind;
  o?: [number, number];
  n?: [number, number];
  /** for `mov` blocks: the change that moved */
  change?: number;
  /** for `mov` blocks of cross-file moves: index into `FileView.peers` */
  peer?: number;
}

/** The other end of a cross-file move, drawn in the pane the move left empty. */
export interface Peer {
  change: number;
  side: 'old' | 'new';
  file: string;
  start: number;
  end: number;
  /** highlighted lines start..end of the peer file */
  lines: Seg[][];
  /** aligned rows [local line, peer line] */
  rows: [number | null, number | null][];
  /** local lines covered by the move */
  local: [number, number];
  similarity: number | null;
  modified: boolean;
}

export interface Target {
  side: 'old' | 'new';
  file: string;
  line: number;
}

export interface Annotation {
  side: 'old' | 'new';
  line: number;
  kind: string;
  text: string;
  change?: number;
  target?: Target;
}

export interface FileView {
  old_path: string | null;
  new_path: string | null;
  status: string;
  language: string | null;
  old_lines: Seg[][];
  new_lines: Seg[][];
  blocks: Block[];
  annotations: Annotation[];
  peers?: Peer[];
}

export type Side = 'old' | 'new';
