//! Moved code found on lines alone, whatever the language: runs of removed
//! lines that come back, in order, among the added lines of the same or
//! another file. This is the safety net under the entity-level moves of the
//! engine, which depend on the parser finding the same functions on both
//! sides (macros, `#ifdef`s and top-level declarations often defeat that).
//!
//! 1. Every file pair is line-diffed (whitespace ignored), giving the removed
//!    old lines and the added new lines of the whole changeset.
//! 2. Runs: maximal diagonals of equal lines, removed on one end and added
//!    on the other, seeded by meaningful lines (blank or brace-only lines
//!    only ever join a run, never start one).
//! 3. The heaviest runs claim their lines first; a run cut by lines already
//!    claimed goes on in pieces.
//! 4. Pieces close together in both files are chained into one move, the
//!    lines between them pairing up as changed on the way (moved and
//!    modified).
//! 5. Moves too small or too different to be telling are dropped.

use crate::parse::ParsedFile;
use similar::{capture_diff_slices_deadline, Algorithm, DiffTag};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// One file of the changeset, as lines.
pub struct Lines {
    /// whitespace-insensitive key per line
    pub keys: Vec<u64>,
    /// letters and digits per line (how much a line means)
    pub weights: Vec<u32>,
    /// the words and numbers of each line, hashed (to tell edited lines)
    pub tokens: Vec<Vec<u64>>,
}

impl Lines {
    /// The lines of a text (`\n`-separated, a trailing `\r` ignored).
    pub fn of_text(text: &str) -> Self {
        let mut lines: Vec<&str> = text.split('\n').collect();
        if text.ends_with('\n') {
            lines.pop();
        }
        Self::of_lines(lines.into_iter())
    }

    pub fn of_lines<'t>(lines: impl Iterator<Item = &'t str>) -> Self {
        let (mut keys, mut weights, mut toks) = (Vec::new(), Vec::new(), Vec::new());
        for l in lines {
            keys.push(key(l));
            weights.push(l.chars().filter(|c| c.is_alphanumeric()).count() as u32);
            toks.push(tokens(l));
        }
        Self { keys, weights, tokens: toks }
    }

    pub fn of_file(f: &ParsedFile) -> Self {
        Self::of_lines((0..f.line_count()).map(|i| &f.src[f.line_range(i)]))
    }
}

/// The words and numbers of a line, hashed, in order.
pub fn tokens(text: &str) -> Vec<u64> {
    use std::hash::{Hash, Hasher};
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            w.hash(&mut h);
            h.finish()
        })
        .collect()
}

/// Two lines are one line edited: most of their words are the same
/// (`static` -> `static inline`, a renamed variable), and they mean
/// something (no lone braces).
pub fn similar(a: &[u64], b: &[u64]) -> bool {
    if a.len() < 2 || b.len() < 2 {
        return false;
    }
    let mut rest: Vec<u64> = b.to_vec();
    let mut same = 0;
    for t in a {
        if let Some(i) = rest.iter().position(|x| x == t) {
            rest.swap_remove(i);
            same += 1;
        }
    }
    2 * same * 3 >= 2 * (a.len() + b.len()) // dice >= 2/3
}

/// Lines a move may take past its ends when they're similar.
const MAX_EDGE_EDITS: usize = 2;

/// A line's text without any whitespace, hashed.
pub fn key(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        c.hash(&mut h);
    }
    h.finish()
}

/// A block of lines that moved, from `old_file` to `new_file` (indices into
/// the old / new files given to [`find`]).
#[derive(Debug, Clone)]
pub struct LineMove {
    pub old_file: usize,
    pub new_file: usize,
    /// Aligned rows, absolute 0-based lines; one side is None for a line
    /// that only that end has (changed on the way).
    pub rows: Vec<[Option<usize>; 2]>,
    pub old: [usize; 2],
    pub new: [usize; 2],
    /// Share of the moved code that is identical at both ends.
    pub similarity: f64,
}

/// Lines a seed needs: enough letters or digits to mean something.
const SEED_WEIGHT: u32 = 4;
/// Keys that occur more often than this are too common to seed runs.
const MAX_SEED_FANOUT: usize = 48;
/// A move needs this much code (letters and digits) that is the same at both ends...
const MIN_WEIGHT: u32 = 20;
/// ...on at least this many meaningful lines, unless one line is this heavy.
const MIN_LINES: usize = 2;
const MIN_SINGLE_WEIGHT: u32 = 40;
/// Pieces of a move further apart than this (in lines) are separate moves.
const MAX_GAP: usize = 8;

/// `(removed old lines, added new lines)` per file, for file pairs
/// `(old index, new index)`; files on one side only are wholly removed / added.
pub fn changed_lines(old: &[Lines], new: &[Lines], pairs: &[(Option<usize>, Option<usize>)]) -> (Vec<Vec<bool>>, Vec<Vec<bool>>) {
    let mut removed: Vec<Vec<bool>> = old.iter().map(|l| vec![true; l.keys.len()]).collect();
    let mut added: Vec<Vec<bool>> = new.iter().map(|l| vec![true; l.keys.len()]).collect();
    use rayon::prelude::*;
    let equal: Vec<(usize, usize, Vec<(std::ops::Range<usize>, std::ops::Range<usize>)>)> = pairs
        .par_iter()
        .filter_map(|&(o, n)| {
            let (o, n) = (o?, n?);
            let deadline = Instant::now() + Duration::from_secs(2);
            // minimal (Myers): of a block and a line that swapped, the line moved
            let ops = capture_diff_slices_deadline(Algorithm::Myers, &old[o].keys, &new[n].keys, Some(deadline));
            Some((o, n, ops.iter().map(|op| op.as_tag_tuple()).filter(|t| t.0 == DiffTag::Equal).map(|t| (t.1, t.2)).collect()))
        })
        .collect();
    for (o, n, eq) in equal {
        for (ro, rn) in eq {
            ro.for_each(|l| removed[o][l] = false);
            rn.for_each(|l| added[n][l] = false);
        }
    }
    (removed, added)
}

#[derive(Clone)]
struct Run {
    of: usize,
    nf: usize,
    /// first lines on both sides; the run covers `len` lines of each
    o: usize,
    n: usize,
    len: usize,
}

/// Moved blocks among the lines not `taken` yet (lines already shown as
/// moved by the engine). `pairs`: the file pairs of the changeset.
/// `removed` / `added`: from [`changed_lines`].
pub fn find(
    old: &[Lines],
    new: &[Lines],
    (mut removed, mut added): (Vec<Vec<bool>>, Vec<Vec<bool>>),
    taken_old: &[Vec<bool>],
    taken_new: &[Vec<bool>],
) -> Vec<LineMove> {
    for (r, t) in removed.iter_mut().zip(taken_old) {
        r.iter_mut().zip(t).for_each(|(r, &t)| *r &= !t);
    }
    for (a, t) in added.iter_mut().zip(taken_new) {
        a.iter_mut().zip(t).for_each(|(a, &t)| *a &= !t);
    }
    let ow: Vec<&[u32]> = old.iter().map(|l| l.weights.as_slice()).collect();
    let nw: Vec<&[u32]> = new.iter().map(|l| l.weights.as_slice()).collect();

    // Where each meaningful added line is.
    let mut index: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
    for (nf, l) in new.iter().enumerate() {
        for (n, &k) in l.keys.iter().enumerate() {
            if added[nf][n] && nw[nf][n] >= SEED_WEIGHT {
                index.entry(k).or_default().push((nf, n));
            }
        }
    }
    let mut seeds_per_key: HashMap<u64, usize> = HashMap::new();
    for (of, l) in old.iter().enumerate() {
        for (o, &k) in l.keys.iter().enumerate() {
            if removed[of][o] && ow[of][o] >= SEED_WEIGHT {
                *seeds_per_key.entry(k).or_default() += 1;
            }
        }
    }

    // A pair of lines a run may go through: equal, and either removed /
    // added (`strict`), or blank / punctuation only (`loose`, which joins
    // runs but never ends one).
    let strict = |of: usize, o: usize, nf: usize, n: usize| old[of].keys[o] == new[nf].keys[n] && removed[of][o] && added[nf][n];
    let loose = |of: usize, o: usize, nf: usize, n: usize| {
        old[of].keys[o] == new[nf].keys[n] && ow[of][o] == 0 && !taken_old[of][o] && !taken_new[nf][n]
    };
    let step = |of: usize, o: usize, nf: usize, n: usize| strict(of, o, nf, n) || loose(of, o, nf, n);

    // ---- runs ----------------------------------------------------------
    let mut runs: Vec<Run> = Vec::new();
    // per diagonal (old file, new file, o - n): where the last run found on it ends
    let mut reached: HashMap<(usize, usize, isize), usize> = HashMap::new();
    for (of, l) in old.iter().enumerate() {
        for (o, &k) in l.keys.iter().enumerate() {
            if !removed[of][o] || ow[of][o] < SEED_WEIGHT {
                continue;
            }
            let Some(cands) = index.get(&k) else { continue };
            if cands.len() > MAX_SEED_FANOUT || seeds_per_key[&k] > MAX_SEED_FANOUT {
                continue;
            }
            for &(nf, n) in cands {
                let diagonal = (of, nf, o as isize - n as isize);
                if reached.get(&diagonal).is_some_and(|&end| o < end) {
                    continue; // inside a run found already
                }
                // back to where the diagonal starts
                let (mut so, mut sn) = (o, n);
                while so > 0 && sn > 0 && step(of, so - 1, nf, sn - 1) {
                    so -= 1;
                    sn -= 1;
                }
                let mut len = 0;
                while so + len < l.keys.len() && sn + len < new[nf].keys.len() && step(of, so + len, nf, sn + len) {
                    len += 1;
                }
                reached.insert(diagonal, so + len);
                runs.extend(trim(Run { of, nf, o: so, n: sn, len }, &strict));
            }
        }
    }

    // ---- the heaviest runs claim their lines first -----------------------
    let run_weight = |r: &Run| (0..r.len).filter(|&k| strict(r.of, r.o + k, r.nf, r.n + k)).map(|k| ow[r.of][r.o + k]).sum::<u32>();
    let mut scored: Vec<(u32, Run)> = runs.into_iter().map(|r| (run_weight(&r), r)).collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.of.cmp(&b.1.of)).then(a.1.o.cmp(&b.1.o)).then(a.1.nf.cmp(&b.1.nf)).then(a.1.n.cmp(&b.1.n)));
    let mut used_old: Vec<Vec<bool>> = taken_old.to_vec();
    let mut used_new: Vec<Vec<bool>> = taken_new.to_vec();
    let mut pieces: Vec<Run> = Vec::new();
    for (_, r) in scored {
        // split around lines claimed already
        let mut k = 0;
        while k < r.len {
            while k < r.len && (used_old[r.of][r.o + k] || used_new[r.nf][r.n + k]) {
                k += 1;
            }
            let start = k;
            while k < r.len && !used_old[r.of][r.o + k] && !used_new[r.nf][r.n + k] {
                k += 1;
            }
            if k > start {
                if let Some(piece) = trim(Run { o: r.o + start, n: r.n + start, len: k - start, ..r }, &strict) {
                    for j in 0..piece.len {
                        used_old[piece.of][piece.o + j] = true;
                        used_new[piece.nf][piece.n + j] = true;
                    }
                    pieces.push(piece);
                }
            }
        }
    }

    // ---- chain pieces into moves ------------------------------------------
    pieces.sort_by_key(|p| (p.of, p.nf, p.o, p.n));
    let mut groups: Vec<Vec<Run>> = Vec::new();
    for p in pieces {
        if let Some(g) = groups.last_mut() {
            let last = g.last().unwrap();
            let (oe, ne) = (last.o + last.len, last.n + last.len);
            let chains = last.of == p.of
                && last.nf == p.nf
                && p.o >= oe
                && p.n >= ne
                && (p.o - oe).max(p.n - ne) <= MAX_GAP
                // the lines between are free, and changed (or blank) on both ends
                && (oe..p.o).all(|l| !used_old[p.of][l] && (removed[p.of][l] || ow[p.of][l] == 0))
                && (ne..p.n).all(|l| !used_new[p.nf][l] && (added[p.nf][l] || nw[p.nf][l] == 0));
            if chains {
                g.push(p);
                continue;
            }
        }
        groups.push(vec![p]);
    }

    // ---- keep the telling ones ---------------------------------------------
    let mut out = Vec::new();
    for g in groups {
        let (of, nf) = (g[0].of, g[0].nf);
        let mut rows: Vec<[Option<usize>; 2]> = Vec::new();
        let (mut same, mut lines, mut heaviest) = (0u32, 0usize, 0u32);
        for (i, p) in g.iter().enumerate() {
            if i > 0 {
                let prev = &g[i - 1];
                let (go, gn) = (prev.o + prev.len..p.o, prev.n + prev.len..p.n);
                for k in 0..go.len().max(gn.len()) {
                    let o = (go.start + k < go.end).then_some(go.start + k);
                    let n = (gn.start + k < gn.end).then_some(gn.start + k);
                    rows.push([o, n]);
                }
            }
            for k in 0..p.len {
                rows.push([Some(p.o + k), Some(p.n + k)]);
                if strict(of, p.o + k, nf, p.n + k) {
                    let w = ow[of][p.o + k];
                    same += w;
                    heaviest = heaviest.max(w);
                    if w >= SEED_WEIGHT {
                        lines += 1;
                    }
                }
            }
        }
        let total_old: u32 = rows.iter().filter_map(|r| r[0]).map(|l| ow[of][l]).sum();
        let total_new: u32 = rows.iter().filter_map(|r| r[1]).map(|l| nw[nf][l]).sum();
        let similarity = 2.0 * same as f64 / (total_old + total_new).max(1) as f64;
        let big_enough = (lines >= MIN_LINES && same >= MIN_WEIGHT) || heaviest >= MIN_SINGLE_WEIGHT;
        if !big_enough || similarity < 0.5 {
            continue;
        }
        let span = |i: usize| {
            let ls: Vec<usize> = rows.iter().filter_map(|r| r[i]).collect();
            [ls[0], ls[ls.len() - 1] + 1]
        };
        out.push(LineMove { old_file: of, new_file: nf, old: span(0), new: span(1), rows, similarity: (similarity * 1000.0).round() / 1000.0 });
    }
    // ---- grow the moves at their ends -------------------------------------
    // Lines the moves kept hold (the pieces of dropped groups are free again).
    let mut held_old: Vec<Vec<bool>> = taken_old.to_vec();
    let mut held_new: Vec<Vec<bool>> = taken_new.to_vec();
    for m in &out {
        for r in &m.rows {
            if let Some(o) = r[0] {
                held_old[m.old_file][o] = true;
            }
            if let Some(n) = r[1] {
                held_new[m.new_file][n] = true;
            }
        }
    }
    for m in &mut out {
        grow(m, old, new, &removed, &added, &mut held_old, &mut held_new);
    }
    out.sort_by_key(|m| (m.old_file, m.old[0]));
    out
}

/// Takes the lines next to a move into it when the diff could as well have
/// put them in it:
///
/// * an equal line past one end that matches the line past the other end
///   of the changed lines it's in: the diff marked one of two identical
///   lines changed (a `break;` before a moved `case`, not the one after),
///   which is the same diff with the change slid over by a line;
/// * a line edited on the way (`static` -> `static inline`), changed on both
///   sides and mostly the same words.
fn grow(m: &mut LineMove, old: &[Lines], new: &[Lines], removed: &[Vec<bool>], added: &[Vec<bool>], held_old: &mut [Vec<bool>], held_new: &mut [Vec<bool>]) {
    let (of, nf) = (m.old_file, m.new_file);
    let (ok, nk) = (&old[of].keys, &new[nf].keys);
    let blank = key("");
    // Whether line `l` (unheld) can join a move spanning `start..end`, going
    // forward or back: Some(None) if it's changed itself; Some(Some(p)) if
    // the changed run on the move's other side starts (ends) with a line `p`
    // like it, so the change slides over by one: `p` becomes the equal line.
    let can = |keys: &[u64], changed: &[bool], held: &[bool], l: usize, start: usize, end: usize, fwd: bool| -> Option<Option<usize>> {
        if held[l] {
            return None;
        }
        if changed[l] {
            return Some(None);
        }
        let free = |x: usize| changed[x] && !held[x];
        let p = if fwd {
            let mut a = start;
            while a > 0 && free(a - 1) {
                a -= 1;
            }
            (a < start).then_some(a)?
        } else {
            let mut b = end;
            while b < keys.len() && free(b) {
                b += 1;
            }
            (b > end).then_some(b - 1)?
        };
        (keys[p] == keys[l]).then_some(Some(p))
    };
    for fwd in [true, false] {
        let mut edits = 0;
        loop {
            let (o, n) = if fwd {
                (m.old[1], m.new[1])
            } else {
                match (m.old[0].checked_sub(1), m.new[0].checked_sub(1)) {
                    (Some(o), Some(n)) => (o, n),
                    _ => break,
                }
            };
            // a blank line at a move's edge is noise either way
            if o >= ok.len() || n >= nk.len() || ok[o] == blank || nk[n] == blank {
                break;
            }
            let joined = if ok[o] == nk[n] {
                match (can(ok, &removed[of], &held_old[of], o, m.old[0], m.old[1], fwd), can(nk, &added[nf], &held_new[nf], n, m.new[0], m.new[1], fwd)) {
                    (Some(po), Some(pn)) => {
                        // the lines it slid past are equal lines now
                        po.into_iter().for_each(|p| held_old[of][p] = true);
                        pn.into_iter().for_each(|p| held_new[nf][p] = true);
                        true
                    }
                    _ => false,
                }
            } else {
                let ok_edit = edits < MAX_EDGE_EDITS && removed[of][o] && added[nf][n] && !held_old[of][o] && !held_new[nf][n] && similar(&old[of].tokens[o], &new[nf].tokens[n]);
                edits += ok_edit as usize;
                ok_edit
            };
            if !joined {
                break;
            }
            held_old[of][o] = true;
            held_new[nf][n] = true;
            if fwd {
                m.rows.push([Some(o), Some(n)]);
                m.old[1] += 1;
                m.new[1] += 1;
            } else {
                m.rows.insert(0, [Some(o), Some(n)]);
                m.old[0] -= 1;
                m.new[0] -= 1;
            }
        }
    }
}

/// The run without the loose (unchanged) lines at its ends; none if
/// nothing strict is left.
fn trim(r: Run, strict: &impl Fn(usize, usize, usize, usize) -> bool) -> Option<Run> {
    let is = |k: usize| strict(r.of, r.o + k, r.nf, r.n + k);
    let first = (0..r.len).find(|&k| is(k))?;
    let last = (0..r.len).rev().find(|&k| is(k))?;
    Some(Run { o: r.o + first, n: r.n + first, len: last + 1 - first, ..r })
}
