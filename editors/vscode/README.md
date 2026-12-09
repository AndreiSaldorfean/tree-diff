# Tree Diff for VS Code

A diff editor for VS Code built on tree-diff, a semantic and move-aware diff
engine. It looks like VS Code's own side-by-side diff (theme colours, your
syntax theme, diagonal filler, overview ruler), but the alignment and the
highlighting come from tree-sitter:

- **Structure-aware alignment.** Lines are only aligned within the same
  function (or between functions), never with unrelated code that looks
  similar. When code is extracted into a new function, the old function
  still lines up with itself.
- **Moves.** A function that moved, within the file or to another file, is
  shown as one purple block with a link to where it went, not as an unrelated
  deletion and insertion. For moves within the file, a ribbon between the
  panes joins the two ends. Code moved between functions (extracted, inlined)
  is marked at token level.
- **Better changes.** Highlights within a line come from the token diff, so
  changes to whitespace or line breaks only are shown as `≈` (no red or
  green), and renames are labelled.

**Moves between files.** Diffs where code moved to or from another file are
opened as a *move diff*: the file the code left (old version) on the left,
the file it went to (new version) on the right, both whole, with the moved
code aligned and its edits highlighted. The ⇄ button in the title bar
switches to the file's own diff (moved code shown inline) and back;
`treeDiff.diffEditor.moves: "inline"` makes that the default.

**Editing.** Double-click a line to edit the file at that line in a normal
editor (Vim, IntelliSense, etc. all work there). Optionally,
`treeDiff.diffEditor.editable` lets you type straight into the right pane;
that uses an embedded editor, so other extensions don't work inside it.

When you open a diff from Source Control (Changes or Staged Changes, the
timeline, or anything else that uses `git:` URIs), the tree-diff editor
replaces VS Code's diff editor. The **Open in VS Code Diff Editor** button
switches back. The view updates as you type, without saving.

The Source Control sidebar also has a **Semantic Changes** view that lists
moves, renames and extractions across the whole change set.

## Diff editor controls

| | |
|---|---|
| ↑ / ↓ (title bar), `Alt+F5` / `Shift+Alt+F5`, `F7` | previous / next change |
| fold button | collapse unchanged regions (click `⋯` to expand one) |
| `→` / `+` / `−` between the panes | revert / stage / unstage that block (like VS Code's diff) |
| click a "moved from/to" header | move diff of the two files |
| double-click a line | open that file (old version on the left) at that line, to edit it |
| click a purple label | go to where the code moved |
| hover a moved block | highlights both ends |

## Requirements

The `tree-diff` binary, version 0.1 with `--views`. The extension looks for
`treeDiff.path`, then `~/.cargo/bin/tree-diff`, then `PATH`. To install
from the repo root:

```sh
cargo install --path .
```

## Settings

| setting | default | |
|---|---|---|
| `treeDiff.diffEditor.replaceScmDiff` | `supported` | `supported` (languages tree-diff parses), `always`, `never` |
| `treeDiff.diffEditor.moves` | `sideBySide` | open cross-file moves as a two-file diff, or `inline` |
| `treeDiff.diffEditor.editable` | `false` | type into the working-tree side (embedded editor, no Vim) |
| `treeDiff.diffEditor.showFileNames` | `true` | file path and revision above each pane |
| `treeDiff.diffEditor.collapseUnchanged` | `false` | fold long unchanged regions |
| `treeDiff.diffEditor.contextLines` | `3` | lines kept around changes when folding |
| `treeDiff.path` | `tree-diff` | executable |
| `treeDiff.minFragment` / `treeDiff.fuzzy` | `12` / `0.65` | engine tuning |
| `treeDiff.autoRefresh` | `true` | re-run on save / git changes |

## Build

From the repo root (npm workspaces):

```sh
npm install
cd editors/vscode
npm run compile      # bundles the webview (packages/diff-view) + tsc
npm run package      # -> tree-diff-0.1.0.vsix
```

Press F5 with `editors/vscode` open to start an Extension Development Host.

## Layout

- `src/diffEditor.ts`: webview panels, live refresh with unsaved buffers
- `src/intercept.ts`: replaces `git:` diff tabs with the tree-diff editor
- `src/theme.ts`: resolves the active theme's token colours for the webview
- `webview/main.ts`: webview glue around `packages/diff-view` (loads Monaco)
- `scripts/copy-monaco.js`: copies the Monaco editor core into `media/`
- `src/tree.ts`: Semantic Changes view
- `src/hunks.ts`: stage / unstage / revert one block
