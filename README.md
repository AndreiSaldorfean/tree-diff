# tree-diff

Semantic, move-aware diffs for git repositories, built on tree-sitter.

Where `git diff` says "these lines changed", tree-diff says:

```
⇄ fn parse_args   src/main.rs:5-14 → src/cli.rs:3-13   modified 93% similar
↕ fn helper_b     src/main.rs: line 35 → 6
✎ fn double_plus_one   was helper_a
~ fn main         ↳ code extracted into sum_weighted (src/main.rs:18)
↪ extracted  main src/main.rs:21-24 → sum_weighted src/main.rs:18-28
```

## Usage

```sh
tree-diff                       # HEAD vs working tree (includes untracked files)
tree-diff --staged              # HEAD vs index
tree-diff main..feature         # also: REV, A...B (merge-base), A B
tree-diff show HEAD~2           # one commit vs its first parent
tree-diff files old/ new/       # two files or directories, no git needed
tree-diff --html report.html --open   # interactive move map + side-by-side code
tree-diff --json                # machine-readable report
tree-diff -s                    # summary only, no code

tree-diff log src/cli.rs parse_args -p   # follow one function through history,
                                         # across file moves and renames
tree-diff annotate main..HEAD            # store semantic summaries as git notes
git log --notes=semantic                 # ...and read them back
```

Editor integrations use two more modes:

```sh
tree-diff --unstaged            # index vs working tree (what plain `git diff` shows)
tree-diff --views --view-file src/cli.rs          # side-by-side view model (JSON)
tree-diff --views --stdin-path src/cli.rs < buf   # ...with an unsaved buffer
```

Tuning: `--min-fragment N` (smallest moved block, in tokens), `--fuzzy 0.65`
(similarity needed to pair differently-named entities), `-U N` context lines,
`--max-report-lines N` (code budget for HTML/JSON). Set `TREE_DIFF_TIMING=1`
for per-phase timings.

Languages: Rust, Python, JavaScript, TypeScript/TSX, Go, C, Java. Other text
files still get token-level diffs and take part in moved-block detection.
Adding a language means adding a grammar crate and one entry in `src/lang.rs`.

## What it detects

| change | how |
|---|---|
| moved across files | same entity matched in a different file (git file renames are followed, so a renamed file isn't reported as N moves) |
| moved within file | entities that left the heaviest increasing subsequence of positions, so only the code that actually moved gets flagged |
| renamed | identical body (ignoring the name) or high similarity under a new name |
| modified | the entity's own tokens differ (nested entities are excluded, so a changed method doesn't mark its whole class) |
| comments / formatting only | code tokens identical; only comments or whitespace differ |
| extracted / inlined / moved block | leftover deleted and inserted token runs (≥ `--min-fragment` tokens) matched against each other and against whole added/deleted functions |

## How it works (`src/engine.rs`)

1. **Parse** every changed file on both sides in parallel with tree-sitter into a
   flat token stream plus a tree of entities (functions, methods, classes,
   impls...). Doc comments, attributes, decorators and `export` wrappers are kept
   with their entity.
2. **Fingerprint** each entity: hash of code tokens, hash without the name, hash
   of its own tokens without children, comment hash, and a sorted token multiset.
3. **Match** across *all* changed files, cheapest and most certain first: same
   file + qualified name → identical code anywhere → same qualified name
   elsewhere → same short name → same body under a new name → fuzzy similarity
   (Dice coefficient on token multisets, refined with a token LCS ratio).
4. **Token-diff** modified entities and each file's top-level code (Patience
   diff on token hashes, so whitespace and reflowed code don't show up as changes).
5. **Moved blocks**: match leftover deleted/inserted runs to find extract-function,
   inline-function, and code moved between functions or files.

Matching is hash-based and close to linear in practice. On a 200-commit range
of a 7k-commit C++ repo (206 files) it takes about 1s. On a 300-commit range of
a large TypeScript monorepo (2,300 files, about 200k changed lines) it takes
about 9s and 0.9 GB, including the HTML report.

## Front ends

```
src/                  Rust crate: library (lib.rs) + CLI (main.rs)
  view.rs             side-by-side view model: aligned blocks + token highlights
packages/diff-view/   framework-free TypeScript renderer for that model
editors/vscode/       VS Code extension (a thin host around diff-view)
```

Every front end gets its data the same way: run `tree-diff ... --views`
(or link the crate) and get, per file, the highlighted lines of both sides,
the aligned blocks (`eq`, `ws`, `chg`, `fmt`, `mov`) and labels such as
"moved to cli.rs:3" with link targets. Alignment uses the semantic analysis:
matched entities anchor it, moved entities are taken out of it and linked to
their new location, and highlighting within lines comes from the token diff.

- **VS Code**: `editors/vscode`. Replaces the diff editor that Source Control
  opens with `diff-view` in a webview that uses the VS Code theme.
- **Browser extension (GitHub / Bitbucket)**: can reuse `diff-view` as is. It
  needs the view model from a local `tree-diff` (native messaging) or a
  server, because tree-sitter grammars don't run in a content script yet.
- **Neovim**: read the same JSON and draw it with two scroll-bound windows,
  extmarks for highlights and virtual lines for filler.
- **Standalone app**: a Tauri/Electron shell around `diff-view` that links
  the Rust crate directly.

## Tests

[tree-diff-test-suite](https://github.com/AndreiSaldorfean/tree-diff-test-suite),
the `tests/suite` submodule, holds small real changes to C code, each with what
tree-diff should show, checked against numbered rules (its `SPEC.md`).

```sh
git submodule update --init
cargo test --release --test suite -- --nocapture
SUITE_CASE=05 cargo test --release --test suite -- --nocapture   # one case
```

A full run rewrites [`tests/suite-report.md`](tests/suite-report.md): one row
per case, and for each failure what was expected and what tree-diff showed.
The cases that fail today, the bugs still to fix, are listed in
`tests/suite-known-failures.txt`. Any other failure fails the test, and so does
a listed case that starts to pass.

## Why not just git? Why not difftastic?

Git alone gets part of the way:

* `git diff --color-moved=zebra --color-moved-ws=allow-indentation-change`
  colours moved *lines*, across files too.
* `git blame -M -C -C` attributes lines that were moved or copied from other files.
* `git log -L :funcname:file` follows a function's line range (regex based).
* `git log --follow` / `-M` follow file renames.

All of these work on lines, and none of them understands code. They can't tell
that a function moved *and* had one line edited, that something was renamed,
that a block was extracted into a new function, or that a change was
whitespace-only after a reformat. You need a parser for that, and tree-sitter
is the practical one. Git is still used here for what it's good at: revisions,
blobs, rename detection, and notes.

Difftastic is the wrong base to fork for this:

* It has **no move detection**, by design. Moved code shows up as a deletion plus an addition.
* It compares one file pair at a time, so it can't see moves *between* files.
* Its core is a Dijkstra search over a syntax graph. That gives very good
  in-file alignment, but it's expensive on big files, and above a size limit
  it falls back to a line diff.
* It isn't a library with a stable API, so you'd be maintaining a deep fork of
  internals that change.

The part worth borrowing, tree-sitter parsing, is easier to use directly.
