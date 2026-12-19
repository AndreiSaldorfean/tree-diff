//! Side-by-side file views: a renderer-agnostic model of one file pair, used
//! by the editor integrations (VS Code, Neovim, the web viewer).
//!
//! The rows are aligned like a classic two-pane diff, with three differences
//! that come from the semantic analysis:
//!
//! * Entities that **moved** (to another file, or out of order within the
//!   file) are taken out of the alignment and shown as `mov` blocks that link
//!   to their counterpart, instead of being shown as an unrelated deletion
//!   and insertion that throws off the alignment around them.
//! * Line alignment ignores whitespace (except leading indentation in
//!   indentation-sensitive languages); re-indented lines are `ws` rows.
//! * Highlighting within a line comes from the token-level semantic diff, so a
//!   change block where no token changed (re-flowed code) is `fmt`, and code
//!   that moved between functions is marked `mov` at token level.
//!
//! All line numbers in this model are 0-based; ranges are half-open.

use crate::engine::{window_raw, Analysis, Cls};
use crate::model::{Change, Fragment, Seg};
use crate::parse::ParsedFile;
use serde::Serialize;
use similar::{capture_diff_slices_deadline, Algorithm, DiffTag};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

#[derive(Serialize)]
pub struct FileView {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    /// added | deleted | renamed | modified
    pub status: &'static str,
    pub language: Option<&'static str>,
    /// Each line as highlight segments `[text, diff class, syntax class]`;
    /// diff class is one of eq | del | ins | mov.
    pub old_lines: Vec<Vec<Seg>>,
    pub new_lines: Vec<Vec<Seg>>,
    /// Consecutive aligned blocks covering both files top to bottom.
    pub blocks: Vec<Block>,
    pub annotations: Vec<Annotation>,
    /// Code from *other* files shown next to `mov` blocks: the other end of
    /// an entity that moved across files, so both versions sit side by side.
    pub peers: Vec<Peer>,
}

/// The other end of a cross-file move, aligned with the local lines.
#[derive(Serialize)]
pub struct Peer {
    pub change: usize,
    /// Which side of the view the peer is drawn on (the side the local
    /// `mov` block leaves empty): old for code moved in, new for moved out.
    pub side: &'static str,
    pub file: String,
    /// The peer's line range in its own file.
    pub start: usize,
    pub end: usize,
    /// Highlighted lines `start..end` of the peer file.
    pub lines: Vec<Vec<Seg>>,
    /// Aligned rows `[local line, peer line]`; either may be null.
    pub rows: Vec<[Option<usize>; 2]>,
    /// Lines of the local file covered by the move.
    pub local: [usize; 2],
    pub similarity: Option<f64>,
    pub modified: bool,
}

/// One aligned block.
///
/// * `eq`  – identical lines, `o` and `n` have the same length
/// * `ws`  – lines identical except for whitespace
/// * `chg` – changed lines; `o`/`n` may differ in length or be absent
///   (pure insertion/deletion); renderers pad the shorter side
/// * `fmt` – changed lines whose tokens are all unchanged (re-flowed code)
/// * `mov` – lines of an entity that moved; only one side is present and
///   `change` names the change (whose other side may be in another file)
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Block {
    pub k: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub o: Option<[usize; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<[usize; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<usize>,
    /// `mov` blocks of cross-file moves: index into `FileView::peers`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer: Option<usize>,
}

/// A label attached to a line ("moved to cli.rs:3", "renamed from foo").
#[derive(Serialize)]
pub struct Annotation {
    /// old | new
    pub side: &'static str,
    pub line: usize,
    /// change category, or the fragment kind (extracted | inlined | moved-block)
    pub kind: &'static str,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<usize>,
    /// Where clicking the label should go.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
}

#[derive(Serialize)]
pub struct Target {
    pub side: &'static str,
    pub file: String,
    pub line: usize,
}

/// Views for the changed files, optionally limited to `only` (matched
/// against either side's path).
pub fn build_views(a: &Analysis, only: &[String]) -> Vec<FileView> {
    use rayon::prelude::*;
    let set = MoveSet::new(a);
    a.report
        .files
        .par_iter()
        .filter(|fe| {
            only.is_empty()
                || only.iter().any(|p| fe.old_path.as_ref() == Some(p) || fe.new_path.as_ref() == Some(p))
        })
        .map(|fe| {
            let of = fe.old_path.as_ref().and_then(|p| a.old.iter().position(|f| &f.path == p));
            let nf = fe.new_path.as_ref().and_then(|p| a.new.iter().position(|f| &f.path == p));
            let mut v = file_view(a, &set, of, nf);
            v.status = fe.status;
            v.language = fe.language;
            v
        })
        .collect()
}

type SideRef<'a> = Option<(&'a ParsedFile, &'a [Cls])>;

/// One move: line ranges on both sides (trimmed to the lines that actually
/// correspond) and their line-by-line alignment.
struct Move {
    /// the engine's change, or (for moves found on lines) an id past them
    change: usize,
    old_file: usize,
    new_file: usize,
    old: [usize; 2],
    new: [usize; 2],
    rows: Vec<[Option<usize>; 2]>,
    similarity: Option<f64>,
    modified: bool,
    /// the moved entity's name, if the engine found it as one
    name: Option<String>,
}

/// Every move of the changeset, and the line keys of every file.
struct MoveSet {
    moves: Vec<Move>,
    old_keys: Vec<Vec<u64>>,
    new_keys: Vec<Vec<u64>>,
}

impl MoveSet {
    fn new(a: &Analysis) -> Self {
        let indent = |f: &ParsedFile| f.lang.is_some_and(|l| l.name == "python");
        let old_keys: Vec<Vec<u64>> = a.old.iter().map(|f| keys(f, indent(f))).collect();
        let new_keys: Vec<Vec<u64>> = a.new.iter().map(|f| keys(f, indent(f))).collect();

        // The plain line diff of every file pair: whatever the parser makes of
        // the code, a move takes lines out of one place and puts them in another.
        // Indentation never matters for telling that code moved.
        let ol: Vec<crate::linemove::Lines> = a.old.iter().map(crate::linemove::Lines::of_file).collect();
        let nl: Vec<crate::linemove::Lines> = a.new.iter().map(crate::linemove::Lines::of_file).collect();
        let pairs: Vec<(Option<usize>, Option<usize>)> = a
            .report
            .files
            .iter()
            .map(|fe| {
                let of = fe.old_path.as_ref().and_then(|p| a.old.iter().position(|f| &f.path == p));
                let nf = fe.new_path.as_ref().and_then(|p| a.new.iter().position(|f| &f.path == p));
                (of, nf)
            })
            .collect();
        let changed = crate::linemove::changed_lines(&ol, &nl, &pairs);

        let mut moves = entity_moves(a, &old_keys, &new_keys, &changed);

        // Moves the parser can't see (code in macros, `#if` blocks,
        // declarations, part of a function): found on lines alone.
        let mut taken_old: Vec<Vec<bool>> = old_keys.iter().map(|k| vec![false; k.len()]).collect();
        let mut taken_new: Vec<Vec<bool>> = new_keys.iter().map(|k| vec![false; k.len()]).collect();
        for m in &moves {
            for r in &m.rows {
                if let Some(o) = r[0] {
                    taken_old[m.old_file][o] = true;
                }
                if let Some(n) = r[1] {
                    taken_new[m.new_file][n] = true;
                }
            }
        }
        let first_id = a.report.changes.len();
        for (k, lm) in crate::linemove::find(&ol, &nl, changed, &taken_old, &taken_new).into_iter().enumerate() {
            moves.push(Move {
                change: first_id + k,
                old_file: lm.old_file,
                new_file: lm.new_file,
                old: lm.old,
                new: lm.new,
                modified: lm.similarity < 1.0,
                similarity: Some(lm.similarity),
                rows: lm.rows,
                name: None,
            });
        }
        // Smaller moves claim their lines first: a method that went elsewhere
        // inside a block that moved to another file shows where it really went.
        moves.sort_by_key(|m| (m.old[1] - m.old[0] + m.new[1] - m.new[0], m.change));
        MoveSet { moves, old_keys, new_keys }
    }
}

/// Entities matched across a move must be at least this similar to show as moved.
const MIN_MOVE_SIMILARITY: f64 = 0.5;

/// Entities the engine found moved (to another file, or out of order).
/// `changed`: the removed / added lines of the plain line diff.
fn entity_moves(a: &Analysis, old_keys: &[Vec<u64>], new_keys: &[Vec<u64>], changed: &(Vec<Vec<bool>>, Vec<Vec<bool>>)) -> Vec<Move> {
    let is_move = |c: &Change| !c.nested && (c.tags.contains(&"moved") || c.tags.contains(&"moved-within"));
    let candidates: Vec<&Change> = a.report.changes.iter().filter(|c| is_move(c) && c.old.is_some() && c.new.is_some()).collect();
    // A move inside another move between the same two files (a function of
    // a module that moved as a whole) is shown by the outer one; marking it
    // too would cut the outer move into pieces.
    let inside = |c: &Change, outer: &Change| {
        let within = |a: &crate::model::Loc, b: &crate::model::Loc| {
            a.file == b.file && b.start_line <= a.start_line && a.end_line <= b.end_line && (a.start_line, a.end_line) != (b.start_line, b.end_line)
        };
        let (Some(co), Some(cn), Some(oo), Some(on)) = (&c.old, &c.new, &outer.old, &outer.new) else { return false };
        within(co, oo) && within(cn, on)
    };
    let mut by_file: HashMap<(&str, &str), Vec<&Change>> = HashMap::new();
    for c in &candidates {
        by_file.entry((c.old.as_ref().unwrap().file.as_str(), c.new.as_ref().unwrap().file.as_str())).or_default().push(c);
    }
    let old_index: HashMap<&str, usize> = a.old.iter().enumerate().map(|(i, f)| (f.path.as_str(), i)).collect();
    let new_index: HashMap<&str, usize> = a.new.iter().enumerate().map(|(i, f)| (f.path.as_str(), i)).collect();
    let mut out = Vec::new();
    for c in &candidates {
        let (Some(o), Some(n)) = (&c.old, &c.new) else { continue };
        // a namesake rewritten beyond recognition didn't move: it was replaced
        if c.similarity.is_some_and(|s| s < MIN_MOVE_SIMILARITY) {
            continue;
        }
        if by_file[&(o.file.as_str(), n.file.as_str())].iter().any(|outer| outer.id != c.id && inside(c, outer)) {
            continue;
        }
        let (Some(&of), Some(&nf)) = (old_index.get(o.file.as_str()), new_index.get(n.file.as_str())) else { continue };
        let (ok, nk) = (&old_keys[of], &new_keys[nf]);
        let (or, nr) = ([o.start_line - 1, o.end_line.min(ok.len())], [n.start_line - 1, n.end_line.min(nk.len())]);
        if or[0] >= or[1] || nr[0] >= nr[1] {
            continue;
        }
        let pairs = pair_lines(&ok[or[0]..or[1]], &nk[nr[0]..nr[1]]);
        // Trim unmatched lines off both ends (stray comments attached to the
        // entity on one side only): they stay in the normal alignment.
        // A line of only punctuation (a lone `}`) matches anywhere: it only
        // counts once a real line matched too, else a rewritten function
        // trims down to its brace (and a moved one keeps its closing brace).
        let meaningful = |l: usize| a.old[of].src[a.old[of].line_range(l)].chars().any(|ch| ch.is_alphanumeric());
        let matched = |p: &[Option<usize>; 2]| p[0].is_some_and(|x| p[1].is_some_and(|y| ok[or[0] + x] == nk[nr[0] + y]));
        let real = pairs.iter().any(|p| matched(p) && p[0].is_some_and(|x| meaningful(or[0] + x)));
        let (mut first, mut last) = match (pairs.iter().position(matched), pairs.iter().rposition(matched)) {
            (Some(f), Some(l)) if real => (f, l),
            _ => (0, pairs.len().saturating_sub(1)),
        };
        // ...but a line edited on the way stays in (the function's head
        // turned `static inline`, a renamed parameter)
        let text_old = |x: usize| &a.old[of].src[a.old[of].line_range(or[0] + x)];
        let text_new = |y: usize| &a.new[nf].src[a.new[nf].line_range(nr[0] + y)];
        let edited = |p: &[Option<usize>; 2]| match *p {
            [Some(x), Some(y)] => crate::linemove::similar(&crate::linemove::tokens(text_old(x)), &crate::linemove::tokens(text_new(y))),
            _ => false,
        };
        if real {
            while first > 0 && edited(&pairs[first - 1]) {
                first -= 1;
            }
            while last + 1 < pairs.len() && edited(&pairs[last + 1]) {
                last += 1;
            }
        }
        // A function that changed its name as well as its place must still
        // be mostly the same lines: else it's one function deleted and
        // another, of the same shape, added (link_reset / link_close).
        if o.name != n.name {
            let lines: Vec<&[Option<usize>; 2]> = pairs.iter().filter(|p| p[0].is_some_and(|x| meaningful(or[0] + x))).collect();
            let same = lines.iter().filter(|p| matched(p)).count();
            if 2 * same < lines.len() {
                continue;
            }
        }
        let rows: Vec<[Option<usize>; 2]> = pairs
            .get(first..=last)
            .unwrap_or(&[])
            .iter()
            .map(|p| [p[0].map(|x| or[0] + x), p[1].map(|y| nr[0] + y)])
            .collect();
        let span = |i: usize, fallback: [usize; 2]| {
            let ls: Vec<usize> = rows.iter().filter_map(|r| r[i]).collect();
            match (ls.first(), ls.last()) {
                (Some(&s), Some(&e)) => [s, e + 1],
                _ => fallback,
            }
        };
        // The line diff must agree that the code left one place and arrived
        // at the other: a parser confused by a macro can see functions
        // reordered that never moved.
        let share = |lines: &mut dyn Iterator<Item = usize>, f: &ParsedFile, flags: &[bool]| {
            let (mut all, mut hit) = (0, 0);
            for l in lines.filter(|&l| f.src[f.line_range(l)].chars().any(|ch| ch.is_alphanumeric())) {
                all += 1;
                hit += flags[l] as usize;
            }
            if all == 0 { 0.0 } else { hit as f64 / all as f64 }
        };
        let gone = share(&mut rows.iter().filter_map(|r| r[0]), &a.old[of], &changed.0[of]);
        let came = share(&mut rows.iter().filter_map(|r| r[1]), &a.new[nf], &changed.1[nf]);
        if gone < 0.5 || came < 0.5 {
            continue;
        }
        out.push(Move {
            change: c.id,
            old_file: of,
            new_file: nf,
            old: span(0, or),
            new: span(1, nr),
            similarity: c.similarity,
            modified: c.tags.contains(&"modified"),
            name: Some(o.name.clone()),
            rows,
        });
    }
    out
}

/// Line pairs of two short ranges: equal lines matched, changed runs zipped.
fn pair_lines(a: &[u64], b: &[u64]) -> Vec<[Option<usize>; 2]> {
    let deadline = Instant::now() + Duration::from_millis(100);
    let mut out = Vec::new();
    for op in capture_diff_slices_deadline(Algorithm::Patience, a, b, Some(deadline)) {
        let (_, ro, rn) = op.as_tag_tuple();
        let (lo, ln): (Vec<usize>, Vec<usize>) = (ro.collect(), rn.collect());
        for k in 0..lo.len().max(ln.len()) {
            out.push([lo.get(k).copied(), ln.get(k).copied()]);
        }
    }
    out
}

fn file_view(a: &Analysis, set: &MoveSet, of: Option<usize>, nf: Option<usize>) -> FileView {
    let (changes, fragments) = (&a.report.changes[..], &a.report.fragments[..]);
    let old: SideRef = of.map(|i| (&a.old[i], a.old_cls[i].as_slice()));
    let new: SideRef = nf.map(|i| (&a.new[i], a.new_cls[i].as_slice()));
    let mvs: Vec<&Move> = set.moves.iter().filter(|m| of == Some(m.old_file) || nf == Some(m.new_file)).collect();
    let old_path = old.map(|(f, _)| f.path.clone());
    let new_path = new.map(|(f, _)| f.path.clone());
    let mut old_lines = old.map(|(f, c)| lines_in(f, c, 0, f.line_count())).unwrap_or_default();
    let mut new_lines = new.map(|(f, c)| lines_in(f, c, 0, f.line_count())).unwrap_or_default();
    let old_keys: &[u64] = of.map_or(&[], |i| set.old_keys[i].as_slice());
    let new_keys: &[u64] = nf.map_or(&[], |i| set.new_keys[i].as_slice());

    // Lines of moved entities, tagged with their change id.
    let mut old_moved: Vec<Option<usize>> = vec![None; old_lines.len()];
    let mut new_moved: Vec<Option<usize>> = vec![None; new_lines.len()];
    let mut peers: Vec<Peer> = Vec::new();
    // (change, the side the peer is drawn on, peer index)
    let mut peer_of: Vec<(usize, &'static str, usize)> = Vec::new();
    let mut within: Vec<&Move> = Vec::new();
    for &m in &mvs {
        let on_old = of == Some(m.old_file);
        let on_new = nf == Some(m.new_file);
        if on_old {
            mark(&mut old_moved, m.old[0], m.old[1], m.change);
        }
        if on_new {
            mark(&mut new_moved, m.new[0], m.new[1], m.change);
        }
        if !on_old && !on_new {
            continue;
        }
        // Each end of the move gets the other end as its peer, shown next to
        // it: from another file, or (moved within this file) from this one.
        let mut add_peer = |moved_out: bool| {
            let (pf, pcls, prange, side, local, local_i, peer_i) = if moved_out {
                (&a.new[m.new_file], &a.new_cls[m.new_file], m.new, "new", m.old, 0, 1)
            } else {
                (&a.old[m.old_file], &a.old_cls[m.old_file], m.old, "old", m.new, 1, 0)
            };
            peer_of.push((m.change, side, peers.len()));
            peers.push(Peer {
                change: m.change,
                side,
                file: pf.path.clone(),
                start: prange[0],
                end: prange[1],
                lines: lines_in(pf, pcls, prange[0], prange[1]),
                rows: m.rows.iter().map(|r| [r[local_i], r[peer_i]]).collect(),
                local,
                similarity: m.similarity,
                modified: m.modified,
            });
        };
        if on_old && on_new {
            within.push(m); // moved within this file: both ends are here
            add_peer(true);
            add_peer(false);
        } else {
            add_peer(on_old);
        }
    }

    // Entities matched within this file pair (and not moved) anchor the
    // alignment: lines are only ever aligned inside the same entity pair, or
    // in the gaps between pairs, never across unrelated code that happens to
    // look alike (e.g. a loop extracted into a new function).
    let mut anchors: Vec<Anchor> = Vec::new();
    for c in changes {
        let (Some(o), Some(n)) = (&c.old, &c.new) else { continue };
        if o.kind == "file"
            || c.tags.contains(&"moved")
            || c.tags.contains(&"moved-within")
            || old_path.as_deref() != Some(o.file.as_str())
            || new_path.as_deref() != Some(n.file.as_str())
        {
            continue;
        }
        let a = ([o.start_line - 1, o.end_line], [n.start_line - 1, n.end_line]);
        if a.0[1] <= old_lines.len() && a.1[1] <= new_lines.len() && !anchors.contains(&a) {
            anchors.push(a);
        }
    }
    let rows = align(old_keys, new_keys, &old_moved, &new_moved, &anchors);
    let raw_eq = |o: usize, n: usize| {
        let (of, nf) = (old.unwrap().0, new.unwrap().0);
        of.src[of.line_range(o)] == nf.src[nf.line_range(n)]
    };
    let changed = |segs: &[Seg]| segs.iter().any(|s| s.1 != "eq");

    // Rows -> blocks.
    let mut blocks: Vec<Block> = Vec::new();
    for row in rows {
        let (k, o, n, change) = match row {
            Row::Eq(o, n) => (if raw_eq(o, n) { "eq" } else { "ws" }, Some(o), Some(n), None),
            Row::Chg(o, n) => ("chg", o, n, None),
            Row::MovOld(o, c) => ("mov", Some(o), None, Some(c)),
            Row::MovNew(n, c) => ("mov", None, Some(n), Some(c)),
        };
        let extend = |r: &mut Option<[usize; 2]>, l: Option<usize>| -> bool {
            match (r.as_mut(), l) {
                (_, None) => true,
                (None, Some(l)) => {
                    *r = Some([l, l + 1]);
                    true
                }
                (Some(r), Some(l)) if r[1] == l => {
                    r[1] = l + 1;
                    true
                }
                _ => false,
            }
        };
        if let Some(b) = blocks.last_mut() {
            if b.k == k && b.change == change {
                let (mut bo, mut bn) = (b.o, b.n);
                // eq/ws rows must stay paired one to one
                let paired_ok = !matches!(k, "eq" | "ws") || (bo.is_some() && bn.is_some());
                // the two ends of a move within the file stay apart (each has its own peer)
                let same_end = k != "mov" || (bo.is_some() == o.is_some() && bn.is_some() == n.is_some());
                let paired_ok = paired_ok && same_end;
                if paired_ok && extend(&mut bo, o) && extend(&mut bn, n) {
                    b.o = bo;
                    b.n = bn;
                    continue;
                }
            }
        }
        // a block on one side has its peer on the other (the side it leaves empty)
        let empty = if o.is_some() { "new" } else { "old" };
        let peer = change.and_then(|c| peer_of.iter().find(|p| p.0 == c && p.1 == empty)).map(|p| p.2);
        blocks.push(Block { k, o: o.map(|l| [l, l + 1]), n: n.map(|l| [l, l + 1]), change, peer });
    }

    // Lines that align as equal show no token highlights, and change blocks
    // whose tokens are all unchanged were only re-flowed.
    for b in &mut blocks {
        match b.k {
            "eq" | "ws" => {
                for l in b.o.map_or(0..0, |r| r[0]..r[1]) {
                    clear_changes(&mut old_lines[l]);
                }
                for l in b.n.map_or(0..0, |r| r[0]..r[1]) {
                    clear_changes(&mut new_lines[l]);
                }
            }
            "chg" => {
                let any_old = b.o.map_or(0..0, |r| r[0]..r[1]).any(|l| changed(&old_lines[l]));
                let any_new = b.n.map_or(0..0, |r| r[0]..r[1]).any(|l| changed(&new_lines[l]));
                let blank = |lines: &[Vec<Seg>], r: Option<[usize; 2]>| {
                    r.map_or(0..0, |r| r[0]..r[1]).all(|l| lines[l].iter().all(|s| s.0.trim().is_empty()))
                };
                let both_sides = b.o.is_some() && b.n.is_some();
                let only_blank = blank(&old_lines, b.o) && blank(&new_lines, b.n);
                if both_sides && !any_old && !any_new && !only_blank {
                    b.k = "fmt";
                }
            }
            _ => {}
        }
    }

    let mut annotations = annotations(old_path.as_deref(), new_path.as_deref(), changes, fragments);
    // cross-file moves are labelled by their peer's header instead
    annotations.retain(|an| an.kind != "moved" || !peers.iter().any(|p| Some(p.change) == an.change));

    // a moved block shows where it went: token-level notes inside it are noise
    let moved_line = |side: &str, l: usize| if side == "old" { old_moved.get(l).is_some_and(|m| m.is_some()) } else { new_moved.get(l).is_some_and(|m| m.is_some()) };
    // (and blocks moved between functions show as moves now, found on lines)
    annotations.retain(|an| an.kind != "moved-block" && (!matches!(an.kind, "extracted" | "inlined") || !moved_line(an.side, an.line)));
    // moves within the file found on lines: say where each end went
    for m in within.iter().filter(|m| m.name.is_none()) {
        let (Some(op), Some(np)) = (&old_path, &new_path) else { continue };
        let up = m.new[0] < m.old[0];
        let arrow = if up { "↑" } else { "↓" };
        let span = |r: [usize; 2]| if r[1] - r[0] > 1 { format!("lines {}–{}", r[0] + 1, r[1]) } else { format!("line {}", r[0] + 1) };
        let modified = match m.similarity {
            Some(s) if s < 1.0 => format!(" · modified, {:.0}% similar", s * 100.0),
            _ => String::new(),
        };
        annotations.push(Annotation {
            side: "old",
            line: m.old[0],
            kind: "moved-within",
            text: format!("{arrow} moved to {}{modified}", span(m.new)),
            change: Some(m.change),
            target: Some(Target { side: "new", file: np.clone(), line: m.new[0] }),
        });
        annotations.push(Annotation {
            side: "new",
            line: m.new[0],
            kind: "moved-within",
            text: format!("{arrow} moved from {}{modified}", span(m.old)),
            change: Some(m.change),
            target: Some(Target { side: "old", file: op.clone(), line: m.old[0] }),
        });
    }
    annotations.sort_by_key(|a| (a.side, a.line));
    FileView { old_path, new_path, status: "modified", language: None, old_lines, new_lines, blocks, annotations, peers }
}

fn mark(v: &mut [Option<usize>], start: usize, end: usize, id: usize) {
    for slot in v.iter_mut().take(end).skip(start) {
        slot.get_or_insert(id);
    }
}

fn clear_changes(segs: &mut Vec<Seg>) {
    for s in segs.iter_mut() {
        if s.1 == "del" || s.1 == "ins" {
            s.1 = "eq";
        }
    }
    // re-merge neighbours that now share both classes
    let mut out: Vec<Seg> = Vec::with_capacity(segs.len());
    for s in segs.drain(..) {
        match out.last_mut() {
            Some(p) if p.1 == s.1 && p.2 == s.2 => p.0.push_str(&s.0),
            _ => out.push(s),
        }
    }
    *segs = out;
}

/// Highlighted segments for lines `from..to` of a file.
fn lines_in(f: &ParsedFile, cls: &[Cls], from: usize, to: usize) -> Vec<Vec<Seg>> {
    let to = to.min(f.line_count());
    if from >= to {
        return Vec::new();
    }
    let (start, end) = (f.line_starts[from], f.line_range(to - 1).end);
    let w = window_raw(f, cls, start, end, from);
    let mut out: Vec<Vec<Seg>> = vec![Vec::new()];
    for (text, c, syn) in w.segs {
        let mut parts = text.split('\n').peekable();
        while let Some(part) = parts.next() {
            let part = part.strip_suffix('\r').unwrap_or(part);
            if !part.is_empty() {
                out.last_mut().unwrap().push((part.to_string(), c, syn));
            }
            if parts.peek().is_some() {
                out.push(Vec::new());
            }
        }
    }
    out.resize_with(to - from, Vec::new);
    out
}

/// Alignment key per line: the text without whitespace (plus the leading
/// indentation width where indentation is syntax).
fn keys(f: &ParsedFile, indent: bool) -> Vec<u64> {
    (0..f.line_count())
        .map(|i| {
            let text = &f.src[f.line_range(i)];
            let mut h = DefaultHasher::new();
            if indent && !text.trim().is_empty() {
                text.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum::<usize>().hash(&mut h);
            }
            for c in text.chars().filter(|c| !c.is_whitespace()) {
                c.hash(&mut h);
            }
            h.finish()
        })
        .collect()
}

#[derive(Debug, PartialEq)]
enum Row {
    Eq(usize, usize),
    Chg(Option<usize>, Option<usize>),
    MovOld(usize, usize),
    MovNew(usize, usize),
}

/// (old lines, new lines) of a matched entity pair.
type Anchor = ([usize; 2], [usize; 2]);

/// Aligns both files: structurally through the anchors, then line by line in
/// the gaps between them. Moved lines are left out of the line alignment and
/// emitted at their own positions.
fn align(
    old_keys: &[u64],
    new_keys: &[u64],
    old_moved: &[Option<usize>],
    new_moved: &[Option<usize>],
    anchors: &[Anchor],
) -> Vec<Row> {
    let al = Aligner { old_keys, new_keys, old_moved, new_moved, deadline: Instant::now() + Duration::from_millis(500) };
    let mut rows = Vec::new();
    al.region([0, old_keys.len()], [0, new_keys.len()], anchors, &mut rows);
    rows
}

struct Aligner<'a> {
    old_keys: &'a [u64],
    new_keys: &'a [u64],
    old_moved: &'a [Option<usize>],
    new_moved: &'a [Option<usize>],
    deadline: Instant,
}

impl Aligner<'_> {
    fn region(&self, o: [usize; 2], n: [usize; 2], anchors: &[Anchor], rows: &mut Vec<Row>) {
        let within = |a: &Anchor, o: [usize; 2], n: [usize; 2]| o[0] <= a.0[0] && a.0[1] <= o[1] && n[0] <= a.1[0] && a.1[1] <= n[1];
        let inside: Vec<Anchor> = anchors.iter().copied().filter(|a| within(a, o, n) && *a != (o, n)).collect();
        let mut top: Vec<Anchor> = inside.iter().copied().filter(|a| !inside.iter().any(|b| b != a && within(a, b.0, b.1))).collect();
        top.sort();
        let (mut co, mut cn) = (o[0], n[0]);
        for a in top {
            // keep anchors in order on both sides (out-of-order ones are moves)
            if a.0[0] < co || a.1[0] < cn {
                continue;
            }
            self.gap([co, a.0[0]], [cn, a.1[0]], rows);
            self.region(a.0, a.1, &inside, rows);
            (co, cn) = (a.0[1], a.1[1]);
        }
        self.gap([co, o[1]], [cn, n[1]], rows);
    }

    /// Line-level alignment of a region without anchors.
    fn gap(&self, o: [usize; 2], n: [usize; 2], rows: &mut Vec<Row>) {
        let fo: Vec<usize> = (o[0]..o[1]).filter(|&i| self.old_moved[i].is_none()).collect();
        let fnw: Vec<usize> = (n[0]..n[1]).filter(|&i| self.new_moved[i].is_none()).collect();
        let a: Vec<u64> = fo.iter().map(|&i| self.old_keys[i]).collect();
        let b: Vec<u64> = fnw.iter().map(|&i| self.new_keys[i]).collect();
        let ops = capture_diff_slices_deadline(Algorithm::Patience, &a, &b, Some(self.deadline));

        let (mut io, mut inn) = (o[0], n[0]);
        // emit the moved lines that come before `to` on each side
        let mut flush = |rows: &mut Vec<Row>, to_o: Option<usize>, to_n: Option<usize>| {
            if let Some(to) = to_o {
                while io < to {
                    if let Some(c) = self.old_moved[io] {
                        rows.push(Row::MovOld(io, c));
                    }
                    io += 1;
                }
                io = io.max(to + 1);
            }
            if let Some(to) = to_n {
                while inn < to {
                    if let Some(c) = self.new_moved[inn] {
                        rows.push(Row::MovNew(inn, c));
                    }
                    inn += 1;
                }
                inn = inn.max(to + 1);
            }
        };
        for op in ops {
            let (tag, ro, rn) = op.as_tag_tuple();
            if tag == DiffTag::Equal {
                for (x, y) in ro.zip(rn) {
                    flush(rows, Some(fo[x]), Some(fnw[y]));
                    rows.push(Row::Eq(fo[x], fnw[y]));
                }
            } else {
                let lo: Vec<usize> = ro.map(|x| fo[x]).collect();
                let ln: Vec<usize> = rn.map(|y| fnw[y]).collect();
                for k in 0..lo.len().max(ln.len()) {
                    let (lo, ln) = (lo.get(k).copied(), ln.get(k).copied());
                    flush(rows, lo, ln);
                    rows.push(Row::Chg(lo, ln));
                }
            }
        }
        flush(rows, Some(o[1]), Some(n[1]));
    }
}

fn short(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn annotations(old_path: Option<&str>, new_path: Option<&str>, changes: &[Change], fragments: &[Fragment]) -> Vec<Annotation> {
    let mut out = Vec::new();
    let on_old = |file: &str| old_path == Some(file);
    let on_new = |file: &str| new_path == Some(file);
    let pct = |s: Option<f64>| match s {
        Some(s) if s < 1.0 => format!(" · {:.0}% similar", s * 100.0),
        _ => String::new(),
    };
    for c in changes {
        if c.nested || c.category == "unchanged" {
            continue;
        }
        let (o, n) = (c.old.as_ref(), c.new.as_ref());
        let modified = if c.tags.contains(&"modified") && c.category != "modified" { " · modified" } else { "" };
        match (c.category, o, n) {
            ("moved", Some(o), Some(n)) => {
                if on_old(&o.file) {
                    out.push(Annotation {
                        side: "old",
                        line: o.start_line - 1,
                        kind: "moved",
                        text: format!("⇄ {} moved to {}:{}{modified}", o.name, short(&n.file), n.start_line),
                        change: Some(c.id),
                        target: Some(Target { side: "new", file: n.file.clone(), line: n.start_line - 1 }),
                    });
                }
                if on_new(&n.file) {
                    out.push(Annotation {
                        side: "new",
                        line: n.start_line - 1,
                        kind: "moved",
                        text: format!("⇄ moved from {}:{}{modified}{}", short(&o.file), o.start_line, pct(c.similarity)),
                        change: Some(c.id),
                        target: Some(Target { side: "old", file: o.file.clone(), line: o.start_line - 1 }),
                    });
                }
            }
            ("moved-within", Some(o), Some(n)) => {
                let arrow = |up: bool| if up { "↑" } else { "↓" };
                if on_old(&o.file) {
                    out.push(Annotation {
                        side: "old",
                        line: o.start_line - 1,
                        kind: "moved-within",
                        text: format!("{} {} moved to line {}{modified}", arrow(n.start_line < o.start_line), o.name, n.start_line),
                        change: Some(c.id),
                        target: Some(Target { side: "new", file: n.file.clone(), line: n.start_line - 1 }),
                    });
                }
                if on_new(&n.file) {
                    out.push(Annotation {
                        side: "new",
                        line: n.start_line - 1,
                        kind: "moved-within",
                        text: format!("{} moved from line {}{modified}{}", arrow(n.start_line < o.start_line), o.start_line, pct(c.similarity)),
                        change: Some(c.id),
                        target: Some(Target { side: "old", file: o.file.clone(), line: o.start_line - 1 }),
                    });
                }
            }
            ("renamed", Some(o), Some(n)) if on_new(&n.file) => out.push(Annotation {
                side: "new",
                line: n.start_line - 1,
                kind: "renamed",
                text: format!("✎ renamed from {}{modified}", o.name),
                change: Some(c.id),
                target: None,
            }),
            ("comments", _, Some(n)) | ("formatting", _, Some(n)) if on_new(&n.file) => out.push(Annotation {
                side: "new",
                line: n.start_line - 1,
                kind: c.category,
                text: if c.category == "comments" { "comments only".into() } else { "formatting only".into() },
                change: Some(c.id),
                target: None,
            }),
            ("deleted", Some(o), None) if on_old(&o.file) && o.kind != "file" => out.push(Annotation {
                side: "old",
                line: o.start_line - 1,
                kind: "deleted",
                text: format!("− {} {} deleted", o.kind, o.qual),
                change: Some(c.id),
                target: None,
            }),
            _ => {}
        }
    }
    for f in fragments {
        let (to, from) = match f.kind {
            "extracted" => ("extracted into", "extracted from"),
            "inlined" => ("inlined into", "inlined from"),
            _ => ("moved to", "moved from"),
        };
        let place = |l: &crate::model::FragLoc, other: &crate::model::FragLoc| {
            if l.file == other.file {
                format!("{} (line {})", other.context, other.start_line)
            } else {
                format!("{} ({}:{})", other.context, short(&other.file), other.start_line)
            }
        };
        if on_old(&f.old.file) {
            out.push(Annotation {
                side: "old",
                line: f.old.start_line - 1,
                kind: f.kind,
                text: format!("↪ {to} {}", place(&f.old, &f.new)),
                change: Some(f.old_change),
                target: Some(Target { side: "new", file: f.new.file.clone(), line: f.new.start_line - 1 }),
            });
        }
        if on_new(&f.new.file) {
            out.push(Annotation {
                side: "new",
                line: f.new.start_line - 1,
                kind: f.kind,
                text: format!("↪ {from} {}", place(&f.new, &f.old)),
                change: Some(f.new_change),
                target: Some(Target { side: "old", file: f.old.file.clone(), line: f.old.start_line - 1 }),
            });
        }
    }
    out.sort_by_key(|a| (a.side, a.line));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moved_lines_leave_the_alignment() {
        // old: A B C  new: B C A  with A marked as moved
        let ok = [1, 2, 3];
        let nk = [2, 3, 1];
        let om = [Some(7), None, None];
        let nm = [None, None, Some(7)];
        let rows = align(&ok, &nk, &om, &nm, &[]);
        assert_eq!(rows, vec![Row::MovOld(0, 7), Row::Eq(1, 0), Row::Eq(2, 1), Row::MovNew(2, 7)]);
    }

    #[test]
    fn changes_pair_up_in_order() {
        let rows = align(&[1, 2, 9], &[1, 5, 6, 9], &[None; 3], &[None; 4], &[]);
        assert_eq!(rows, vec![Row::Eq(0, 0), Row::Chg(Some(1), Some(1)), Row::Chg(None, Some(2)), Row::Eq(2, 3)]);
    }

    #[test]
    fn anchors_keep_lookalike_code_apart() {
        // old: f{ X Y }      new: f{ Z } g{ X Y }
        // Without anchors X Y would align with g's body; with f anchored they
        // stay inside f and g is an insertion.
        let ok = [10, 1, 2, 11];
        let nk = [10, 3, 11, 20, 1, 2, 11];
        let anchors = [([0, 4], [0, 3])];
        let rows = align(&ok, &nk, &[None; 4], &[None; 7], &anchors);
        assert_eq!(
            rows,
            vec![
                Row::Eq(0, 0),
                Row::Chg(Some(1), Some(1)),
                Row::Chg(Some(2), None),
                Row::Eq(3, 2),
                Row::Chg(None, Some(3)),
                Row::Chg(None, Some(4)),
                Row::Chg(None, Some(5)),
                Row::Chg(None, Some(6)),
            ]
        );
    }
}
