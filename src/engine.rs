//! The semantic diff engine.
//!
//! 1. Parse every changed file on both sides (in parallel).
//! 2. Match entities across *all* changed files in phases, from cheapest and
//!    most certain to fuzzy: same name in same file, identical code anywhere,
//!    same qualified name elsewhere, same body under a new name, similar code.
//! 3. Classify each match (moved across files, moved within the file,
//!    renamed, modified, comments/formatting only).
//! 4. Token-diff the modified entities and the top-level code of each file.
//! 5. Match leftover deleted/inserted token runs against each other to find
//!    moved blocks, extracted functions and inlined functions.

use crate::lang::family;
use crate::model::*;
use crate::parse::{parse_file, Entity, ParsedFile};
use crate::source::Input;
use rayon::prelude::*;
use similar::{capture_diff_slices_deadline, Algorithm, DiffOp, DiffTag};
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::ops::Range;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cls {
    Eq,
    Del,
    Ins,
    Moved,
}

impl Cls {
    pub fn name(self) -> &'static str {
        match self {
            Cls::Eq => "eq",
            Cls::Del => "del",
            Cls::Ins => "ins",
            Cls::Moved => "mov",
        }
    }
}

#[derive(Clone)]
pub struct Options {
    /// Minimum number of code tokens for a moved block to be reported.
    pub min_fragment: usize,
    /// Similarity needed to pair two differently-named entities.
    pub fuzzy: f64,
    /// Entities longer than this many lines only show their changed hunks.
    pub max_window_lines: usize,
    /// Total code lines embedded in HTML/JSON output.
    pub max_report_lines: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options { min_fragment: 12, fuzzy: 0.65, max_window_lines: 160, max_report_lines: 50_000 }
    }
}

pub struct Analysis {
    pub report: Report,
    pub old: Vec<ParsedFile>,
    pub new: Vec<ParsedFile>,
    pub old_cls: Vec<Vec<Cls>>,
    pub new_cls: Vec<Vec<Cls>>,
}

type Eid = (usize, usize);

struct Ctx<'a> {
    old: &'a [ParsedFile],
    new: &'a [ParsedFile],
    old_pair: Vec<usize>,
    new_pair: Vec<usize>,
    oents: Vec<Eid>,
    nents: Vec<Eid>,
    oidx: Vec<Vec<usize>>,
    nidx: Vec<Vec<usize>>,
    obag: Vec<Vec<u64>>,
    nbag: Vec<Vec<u64>>,
    om: Vec<Option<usize>>,
    nm: Vec<Option<usize>>,
}

fn common_count(a: &[u64], b: &[u64]) -> usize {
    let (mut i, mut j, mut n) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                n += 1;
                i += 1;
                j += 1;
            }
        }
    }
    n
}

fn dice(a: &[u64], b: &[u64]) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    2.0 * common_count(a, b) as f64 / (a.len() + b.len()) as f64
}

fn equal_count(a: &[u64], b: &[u64]) -> usize {
    let deadline = Instant::now() + Duration::from_millis(100);
    capture_diff_slices_deadline(Algorithm::Myers, a, b, Some(deadline))
        .iter()
        .map(|op| if let DiffOp::Equal { len, .. } = op { *len } else { 0 })
        .sum()
}

fn seq_ratio(a: &[u64], b: &[u64]) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    2.0 * equal_count(a, b) as f64 / (a.len() + b.len()) as f64
}

fn sorted_bag(f: &ParsedFile, e: &Entity) -> Vec<u64> {
    let mut v = f.code_hashes(e.toks.clone());
    v.sort_unstable();
    v
}

impl<'a> Ctx<'a> {
    fn oe(&self, i: usize) -> &'a Entity {
        let (f, e) = self.oents[i];
        &self.old[f].entities[e]
    }
    fn ne(&self, j: usize) -> &'a Entity {
        let (f, e) = self.nents[j];
        &self.new[f].entities[e]
    }
    fn ofam(&self, i: usize) -> &'static str {
        family(self.oe(i).kind)
    }
    fn nfam(&self, j: usize) -> &'static str {
        family(self.ne(j).kind)
    }

    fn sim(&self, i: usize, j: usize) -> f64 {
        let d = dice(&self.obag[i], &self.nbag[j]);
        if d < 0.3 {
            return d;
        }
        let (of, oe) = (self.oents[i].0, self.oe(i));
        let (nf, ne) = (self.nents[j].0, self.ne(j));
        let a = self.old[of].code_hashes(oe.toks.clone());
        let b = self.new[nf].code_hashes(ne.toks.clone());
        if a.len() + b.len() > 8_000 {
            return d;
        }
        (d + seq_ratio(&a, &b)) / 2.0
    }

    fn link(&mut self, i: usize, j: usize) {
        self.om[i] = Some(j);
        self.nm[j] = Some(i);
    }

    fn greedy(&mut self, mut cands: Vec<(f64, usize, usize)>) {
        cands.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        for (_, i, j) in cands {
            if self.om[i].is_none() && self.nm[j].is_none() {
                self.link(i, j);
            }
        }
    }

    fn group_match<K: Hash + Eq>(
        &mut self,
        ko: impl Fn(&Self, usize) -> Option<K>,
        kn: impl Fn(&Self, usize) -> Option<K>,
        min_sim: f64,
    ) {
        let mut groups: HashMap<K, (Vec<usize>, Vec<usize>)> = HashMap::new();
        for i in 0..self.oents.len() {
            if self.om[i].is_none() {
                if let Some(k) = ko(self, i) {
                    groups.entry(k).or_default().0.push(i);
                }
            }
        }
        for j in 0..self.nents.len() {
            if self.nm[j].is_none() {
                if let Some(k) = kn(self, j) {
                    groups.entry(k).or_default().1.push(j);
                }
            }
        }
        let mut groups: Vec<_> =
            groups.into_values().filter(|(o, n)| !o.is_empty() && !n.is_empty()).collect();
        groups.sort_by_key(|(o, _)| o[0]);
        for (os, ns) in groups {
            if os.len() == 1 && ns.len() == 1 && min_sim <= 0.0 {
                self.link(os[0], ns[0]);
                continue;
            }
            let me: &Self = self;
            let big = os.len() * ns.len() > 64;
            let ns = &ns;
            let cands: Vec<_> = os
                .par_iter()
                .flat_map_iter(|&i| {
                    ns.iter().map(move |&j| {
                        let s = if big { dice(&me.obag[i], &me.nbag[j]) } else { me.sim(i, j) };
                        (s, i, j)
                    })
                })
                .filter(|c| c.0 >= min_sim)
                .collect();
            self.greedy(cands);
        }
    }

    fn fuzzy_match(&mut self, threshold: f64) {
        let os: Vec<usize> =
            (0..self.oents.len()).filter(|&i| self.om[i].is_none() && self.oe(i).ncode >= 8).collect();
        let ns: Vec<usize> =
            (0..self.nents.len()).filter(|&j| self.nm[j].is_none() && self.ne(j).ncode >= 8).collect();
        if os.is_empty() || ns.is_empty() || os.len() * ns.len() > 4_000_000 {
            return;
        }
        let me: &Self = self;
        let ns = &ns;
        let cands: Vec<(f64, usize, usize)> = os
            .par_iter()
            .flat_map_iter(|&i| {
                ns.iter()
                    .filter(move |&&j| me.ofam(i) == me.nfam(j))
                    .filter(move |&&j| dice(&me.obag[i], &me.nbag[j]) >= threshold - 0.1)
                    .map(move |&j| (me.sim(i, j), i, j))
                    .filter(move |c| c.0 >= threshold)
            })
            .collect();
        self.greedy(cands);
    }

    fn parents_together(&self, i: usize, j: usize) -> Option<bool> {
        let (of, _) = self.oents[i];
        let (nf, _) = self.nents[j];
        match (self.oe(i).parent, self.ne(j).parent) {
            (None, None) => None,
            (Some(a), Some(b)) => Some(self.om[self.oidx[of][a]] == Some(self.nidx[nf][b])),
            _ => Some(false),
        }
    }
}

/// Heaviest increasing subsequence; returns a keep-mask.
fn weighted_lis(vals: &[usize], weights: &[usize]) -> Vec<bool> {
    let n = vals.len();
    let mut best = vec![0usize; n];
    let mut prev = vec![usize::MAX; n];
    for i in 0..n {
        best[i] = weights[i];
        for j in 0..i {
            if vals[j] < vals[i] && best[j] + weights[i] > best[i] {
                best[i] = best[j] + weights[i];
                prev[i] = j;
            }
        }
    }
    let mut keep = vec![false; n];
    if let Some(mut k) = (0..n).max_by_key(|&i| best[i]) {
        loop {
            keep[k] = true;
            if prev[k] == usize::MAX {
                break;
            }
            k = prev[k];
        }
    }
    keep
}

type Ops = Vec<(DiffTag, Range<usize>, Range<usize>)>;

fn token_ops(of: &ParsedFile, ot: &[usize], nf: &ParsedFile, nt: &[usize]) -> Ops {
    let a: Vec<u64> = ot.iter().map(|&t| of.tokens[t].hash).collect();
    let b: Vec<u64> = nt.iter().map(|&t| nf.tokens[t].hash).collect();
    let deadline = Instant::now() + Duration::from_millis(300);
    capture_diff_slices_deadline(Algorithm::Patience, &a, &b, Some(deadline)).iter().map(|op| op.as_tag_tuple()).collect()
}

fn line_span(f: &ParsedFile, toks: &[usize], r: &Range<usize>) -> Range<usize> {
    if r.is_empty() {
        let anchor = if r.start < toks.len() {
            f.tokens[toks[r.start]].line
        } else if let Some(&last) = toks.last() {
            f.line_of(f.tokens[last].end - 1) + 1
        } else {
            0
        };
        return anchor..anchor;
    }
    let first = f.tokens[toks[r.start]].line;
    let last = f.line_of(f.tokens[toks[r.end - 1]].end - 1);
    first..last + 1
}

/// Hunk for one diff op. When one side is empty but the other side's change
/// sits inside a line that also has unchanged tokens, include the matching
/// line on the empty side so the edit is shown as `- old` / `+ new`.
fn op_hunk(of: &ParsedFile, ot: &[usize], ro: &Range<usize>, nf: &ParsedFile, nt: &[usize], rn: &Range<usize>) -> Hunk {
    let mut old = line_span(of, ot, ro);
    let mut new = line_span(nf, nt, rn);
    let line = |f: &ParsedFile, t: usize| f.tokens[t].line;
    let partner = |af: &ParsedFile, at: &[usize], ar: &Range<usize>, bf: &ParsedFile, bt: &[usize], b_at: usize| {
        // `ar` non-empty on side A; side B empty at position `b_at`.
        let mut lines = Vec::new();
        if ar.start > 0 && b_at > 0 && line(af, at[ar.start - 1]) == line(af, at[ar.start]) {
            lines.push(line(bf, bt[b_at - 1]));
        }
        let last = af.line_of(af.tokens[at[ar.end - 1]].end - 1);
        if ar.end < at.len() && b_at < bt.len() && line(af, at[ar.end]) == last {
            lines.push(line(bf, bt[b_at]));
        }
        lines
    };
    if ro.is_empty() && !rn.is_empty() {
        let ls = partner(nf, nt, rn, of, ot, ro.start);
        if let (Some(a), Some(b)) = (ls.iter().min(), ls.iter().max()) {
            old = *a..*b + 1;
        }
    } else if rn.is_empty() && !ro.is_empty() {
        let ls = partner(of, ot, ro, nf, nt, rn.start);
        if let (Some(a), Some(b)) = (ls.iter().min(), ls.iter().max()) {
            new = *a..*b + 1;
        }
    }
    Hunk { old, new }
}

fn merge_hunks(hunks: Vec<Hunk>) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = Vec::new();
    for h in hunks {
        if let Some(p) = out.last_mut() {
            if h.old.start <= p.old.end || h.new.start <= p.new.end {
                p.old = p.old.start.min(h.old.start)..p.old.end.max(h.old.end);
                p.new = p.new.start.min(h.new.start)..p.new.end.max(h.new.end);
                continue;
            }
        }
        out.push(h);
    }
    out
}

struct Chunk {
    old: bool,
    file: usize,
    toks: Vec<usize>,
    change: usize,
    op: Option<usize>,
    whole: bool,
    context: String,
}

/// Largest single window, so minified one-line files can't explode output.
const MAX_WINDOW_BYTES: usize = 64 * 1024;

pub fn window(f: &ParsedFile, cls: &[Cls], lines: Range<usize>) -> Window {
    let lines = lines.start.min(f.line_count().saturating_sub(1))..lines.end.min(f.line_count());
    if lines.is_empty() {
        return Window { start_line: lines.start + 1, segs: Vec::new() };
    }
    window_span(f, cls, f.line_starts[lines.start], f.line_range(lines.end - 1).end)
}

/// Window over a byte span; widened to whole lines unless lines are huge.
pub fn window_span(f: &ParsedFile, cls: &[Cls], start: usize, end: usize) -> Window {
    let first = f.line_of(start);
    let ls = f.line_starts[first];
    let start = if start - ls <= 400 { ls } else { start };
    let le = f.line_range(f.line_of(end.saturating_sub(1).max(start))).end;
    let end = if le >= end && le - end <= 400 { le } else { end };
    let mut end = end.min(start + MAX_WINDOW_BYTES);
    while !f.src.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = end < le.max(end) && end - start == MAX_WINDOW_BYTES;
    let w = window_raw(f, cls, start, end, first);
    if truncated {
        let mut w = w;
        w.segs.push(("  … (truncated)".into(), "eq", "com"));
        return w;
    }
    w
}

pub fn window_raw(f: &ParsedFile, cls: &[Cls], start: usize, end: usize, first: usize) -> Window {
    let mut segs: Vec<Seg> = Vec::new();
    let mut push = |text: &str, c: Cls, syn: &'static str| {
        if text.is_empty() {
            return;
        }
        match segs.last_mut() {
            Some(seg) if seg.1 == c.name() && seg.2 == syn => seg.0.push_str(text),
            _ => segs.push((text.to_string(), c.name(), syn)),
        }
    };
    let mut pos = start;
    let mut prev: Option<(Cls, &'static str)> = None;
    let mut t = f.tokens.partition_point(|t| t.end <= start);
    while t < f.tokens.len() && f.tokens[t].start < end {
        let tok = &f.tokens[t];
        let (ts, te) = (tok.start.max(start), tok.end.min(end));
        let c = cls[t];
        if ts > pos {
            // whitespace between tokens joins its neighbours' run when both agree
            let gap = &f.src[pos..ts];
            let inline = !gap.contains('\n');
            let gc = if inline && prev.is_some_and(|p| p.0 == c) && c != Cls::Eq { c } else { Cls::Eq };
            let gs = if inline && prev.is_some_and(|p| p.1 == tok.syn) { tok.syn } else { "" };
            push(gap, gc, gs);
        }
        push(&f.src[ts.max(pos)..te], c, tok.syn);
        pos = te.max(pos);
        prev = Some((c, tok.syn));
        t += 1;
    }
    if pos < end {
        push(&f.src[pos..end], Cls::Eq, "");
    }
    Window { start_line: first + 1, segs }
}

fn loc(f: &ParsedFile, e: &Entity) -> Loc {
    Loc {
        file: f.path.clone(),
        kind: e.kind,
        name: e.name.clone(),
        qual: e.qual.clone(),
        start_line: e.start_line + 1,
        end_line: e.end_line + 1,
        depth: e.depth,
    }
}

fn toplevel_loc(f: &ParsedFile, lines: Range<usize>) -> Loc {
    Loc {
        file: f.path.clone(),
        kind: "file",
        name: "(top level)".into(),
        qual: "(top level)".into(),
        start_line: lines.start + 1,
        end_line: lines.end.max(lines.start + 1),
        depth: 0,
    }
}

fn blank_change(id: usize, category: &'static str) -> Change {
    Change {
        id,
        category,
        tags: Vec::new(),
        old: None,
        new: None,
        similarity: None,
        notes: Vec::new(),
        nested: false,
        old_code: Vec::new(),
        new_code: Vec::new(),
        old_ref: None,
        new_ref: None,
        hunks: Vec::new(),
    }
}

/// Build the highlighted code views used by the HTML/JSON output. Kept out of
/// `analyze` because terminal output renders straight from the token classes.
/// Embed whole files (with token highlights) for the side-by-side explorer.
/// Files touched by moves come first; the rest fill the byte budget.
pub fn fill_sources(a: &mut Analysis, max_bytes: usize) {
    const MAX_FILE: usize = 4 << 20;
    let mut wanted: Vec<(bool, String)> = Vec::new();
    for ch in &a.report.changes {
        if ch.nested || !(ch.tags.contains(&"moved") || ch.tags.contains(&"moved-within")) {
            continue;
        }
        if let (Some(o), Some(n)) = (&ch.old, &ch.new) {
            wanted.push((true, o.file.clone()));
            wanted.push((false, n.file.clone()));
        }
    }
    for f in &a.report.fragments {
        wanted.push((true, f.old.file.clone()));
        wanted.push((false, f.new.file.clone()));
    }
    for fe in &a.report.files {
        if let Some(p) = &fe.old_path {
            wanted.push((true, p.clone()));
        }
        if let Some(p) = &fe.new_path {
            wanted.push((false, p.clone()));
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut used = 0;
    let mut out = Vec::new();
    for (is_old, path) in wanted {
        if !seen.insert((is_old, path.clone())) {
            continue;
        }
        let (files, cls) = if is_old { (&a.old, &a.old_cls) } else { (&a.new, &a.new_cls) };
        let Some(i) = files.iter().position(|f| f.path == path) else { continue };
        let f = &files[i];
        if f.src.len() > MAX_FILE || used + f.src.len() > max_bytes {
            continue;
        }
        used += f.src.len();
        let w = window_raw(f, &cls[i], 0, f.src.len(), 0);
        out.push(Source { side: if is_old { "old" } else { "new" }, path, segs: w.segs });
    }
    a.report.sources = out;
}

pub fn fill_windows(a: &mut Analysis, opts: &Options) {
    let max = opts.max_window_lines.max(10);
    let (old, new, old_cls, new_cls) = (&a.old, &a.new, &a.old_cls, &a.new_cls);
    let ctx = 2;
    let hunk_ranges = |f: &ParsedFile, hunks: &[Hunk], old_side: bool| {
        let mut ws: Vec<Range<usize>> = Vec::new();
        let mut budget = max * 4;
        for h in hunks {
            let r = if old_side { h.old.clone() } else { h.new.clone() };
            if r.is_empty() || budget == 0 {
                continue;
            }
            let mut r = r.start.saturating_sub(ctx)..(r.end + ctx).min(f.line_count());
            if r.len() > budget {
                r.end = r.start + budget;
            }
            match ws.last_mut() {
                Some(last) if r.start <= last.end => {
                    budget = budget.saturating_sub(r.end.saturating_sub(last.end));
                    last.end = last.end.max(r.end);
                }
                _ => {
                    budget = budget.saturating_sub(r.len());
                    ws.push(r);
                }
            }
        }
        ws
    };
    let views = |f: &ParsedFile, cls: &[Cls], r: &UnitRef, hunks: &[Hunk], old_side: bool| -> Vec<Window> {
        match r.entity.map(|e| &f.entities[e]) {
            Some(e) if e.end_line + 1 - e.start_line <= max => vec![window_span(f, cls, e.start, e.end)],
            Some(e) if hunks.is_empty() => {
                let cut = f.line_starts.get(e.start_line + max).copied().unwrap_or(e.end).min(e.end);
                vec![window_span(f, cls, e.start, cut)]
            }
            _ => hunk_ranges(f, hunks, old_side).into_iter().map(|r| window(f, cls, r)).collect(),
        }
    };
    // Global budget so huge ranges stay bounded; most interesting first.
    let budget = std::sync::atomic::AtomicUsize::new(opts.max_report_lines);
    let rank = |c: &str| match c {
        "moved" => 0,
        "moved-within" | "renamed" => 1,
        "modified" | "comments" => 2,
        "added" | "deleted" => 3,
        _ => 4,
    };
    let mut order: Vec<usize> = (0..a.report.changes.len()).collect();
    order.sort_by_key(|&i| rank(a.report.changes[i].category));
    let mut slots: Vec<Option<&mut Change>> = a.report.changes.iter_mut().map(Some).collect();
    let ordered: Vec<&mut Change> = order.iter().filter_map(|&i| slots[i].take()).collect();
    ordered.into_iter().for_each(|ch| {
        if ch.category == "unchanged" || ch.nested {
            return;
        }
        let take = |ws: Vec<Window>| -> Option<Vec<Window>> {
            // cost in "lines": newlines, or ~100 bytes per line for long lines
            let n: usize = ws
                .iter()
                .map(|w| {
                    let (nl, bytes) = w.segs.iter().fold((1, 0), |(n, b), s| (n + s.0.matches('\n').count(), b + s.0.len()));
                    nl.max(bytes / 100)
                })
                .sum();
            let ok = budget
                .fetch_update(std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed, |b| b.checked_sub(n))
                .is_ok();
            ok.then_some(ws)
        };
        let mut omitted = false;
        if let Some(r) = ch.old_ref {
            match take(views(&old[r.file], &old_cls[r.file], &r, &ch.hunks, true)) {
                Some(ws) => ch.old_code = ws,
                None => omitted = true,
            }
        }
        if let Some(r) = ch.new_ref {
            match take(views(&new[r.file], &new_cls[r.file], &r, &ch.hunks, false)) {
                Some(ws) => ch.new_code = ws,
                None => omitted = true,
            }
        }
        if omitted {
            ch.notes.push("code omitted: report size budget reached (raise --max-report-lines)".into());
        }
    });
}

pub fn analyze(input: Input, opts: &Options) -> Analysis {
    let t0 = Instant::now();
    let timing = std::env::var_os("TREE_DIFF_TIMING").is_some();
    let tick = |what: &str| if timing { eprintln!("[{:>8.1?}] {what}", t0.elapsed()) };
    // ---- 1. parse -------------------------------------------------------
    let mut jobs = Vec::new();
    for (p, pair) in input.pairs.into_iter().enumerate() {
        if let Some(s) = pair.old {
            jobs.push((true, p, s));
        }
        if let Some(s) = pair.new {
            jobs.push((false, p, s));
        }
    }
    let npairs = jobs.iter().map(|j| j.1 + 1).max().unwrap_or(0);
    let parsed: Vec<(bool, usize, ParsedFile)> =
        jobs.into_par_iter().map(|(o, p, s)| (o, p, parse_file(&s.path, s.content))).collect();
    let (mut old, mut new) = (Vec::new(), Vec::new());
    let (mut old_pair, mut new_pair) = (Vec::new(), Vec::new());
    let mut pair_old = vec![None; npairs];
    let mut pair_new = vec![None; npairs];
    for (is_old, p, f) in parsed {
        if is_old {
            pair_old[p] = Some(old.len());
            old_pair.push(p);
            old.push(f);
        } else {
            pair_new[p] = Some(new.len());
            new_pair.push(p);
            new.push(f);
        }
    }

    let mut oents = Vec::new();
    let mut oidx = Vec::new();
    for (fi, f) in old.iter().enumerate() {
        oidx.push((0..f.entities.len()).map(|e| oents.len() + e).collect::<Vec<_>>());
        oents.extend((0..f.entities.len()).map(|e| (fi, e)));
    }
    let mut nents = Vec::new();
    let mut nidx = Vec::new();
    for (fi, f) in new.iter().enumerate() {
        nidx.push((0..f.entities.len()).map(|e| nents.len() + e).collect::<Vec<_>>());
        nents.extend((0..f.entities.len()).map(|e| (fi, e)));
    }
    let obag = oents.par_iter().map(|&(f, e)| sorted_bag(&old[f], &old[f].entities[e])).collect();
    let nbag = nents.par_iter().map(|&(f, e)| sorted_bag(&new[f], &new[f].entities[e])).collect();

    let mut cx = Ctx {
        old: &old,
        new: &new,
        om: vec![None; oents.len()],
        nm: vec![None; nents.len()],
        old_pair,
        new_pair,
        oents,
        nents,
        oidx,
        nidx,
        obag,
        nbag,
    };

    tick("parsed");
    // ---- 2. match entities ---------------------------------------------
    // same file, same qualified name
    cx.group_match(
        |c, i| Some((c.old_pair[c.oents[i].0], c.ofam(i), c.oe(i).qual.clone())),
        |c, j| Some((c.new_pair[c.nents[j].0], c.nfam(j), c.ne(j).qual.clone())),
        0.0,
    );
    // identical code anywhere
    cx.group_match(
        |c, i| (c.oe(i).ncode >= 3).then(|| (c.ofam(i), c.oe(i).code_hash)),
        |c, j| (c.ne(j).ncode >= 3).then(|| (c.nfam(j), c.ne(j).code_hash)),
        0.0,
    );
    tick("phase1+2");
    // same qualified name, other file
    cx.group_match(
        |c, i| Some((c.ofam(i), c.oe(i).qual.clone())),
        |c, j| Some((c.nfam(j), c.ne(j).qual.clone())),
        0.3,
    );
    // same short name, other container
    cx.group_match(
        |c, i| Some((c.ofam(i), c.oe(i).name.clone())),
        |c, j| Some((c.nfam(j), c.ne(j).name.clone())),
        0.5,
    );
    tick("phase3");
    // same body, new name
    cx.group_match(
        |c, i| (c.oe(i).ncode >= 4).then(|| (c.ofam(i), c.oe(i).body_hash)),
        |c, j| (c.ne(j).ncode >= 4).then(|| (c.nfam(j), c.ne(j).body_hash)),
        0.0,
    );
    tick("phase4");
    // similar code
    cx.fuzzy_match(opts.fuzzy);

    tick("fuzzy");
    // ---- 3. reorders within a file ---------------------------------------
    let mut moved_within = vec![false; cx.oents.len()];
    {
        let mut groups: BTreeMap<(usize, Option<usize>), Vec<(usize, usize)>> = BTreeMap::new();
        for i in 0..cx.oents.len() {
            let Some(j) = cx.om[i] else { continue };
            if cx.old_pair[cx.oents[i].0] != cx.new_pair[cx.nents[j].0] {
                continue;
            }
            if cx.parents_together(i, j) == Some(false) {
                continue;
            }
            groups.entry((cx.old_pair[cx.oents[i].0], cx.oe(i).parent)).or_default().push((i, j));
        }
        for (_, mut g) in groups {
            if g.len() < 2 || g.len() > 4000 {
                continue;
            }
            g.sort_by_key(|&(i, _)| cx.oe(i).start);
            let vals: Vec<usize> = g.iter().map(|&(_, j)| cx.ne(j).start).collect();
            let weights: Vec<usize> = g.iter().map(|&(i, _)| cx.oe(i).ncode + 1).collect();
            let keep = weighted_lis(&vals, &weights);
            for (k, &(i, _)) in g.iter().enumerate() {
                if !keep[k] {
                    moved_within[i] = true;
                }
            }
        }
    }

    tick("reorders");
    // ---- 4. build changes + token diffs ---------------------------------
    let mut old_cls: Vec<Vec<Cls>> = old.iter().map(|f| vec![Cls::Eq; f.tokens.len()]).collect();
    let mut new_cls: Vec<Vec<Cls>> = new.iter().map(|f| vec![Cls::Eq; f.tokens.len()]).collect();
    let mut changes: Vec<Change> = Vec::new();
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut ochange = vec![usize::MAX; cx.oents.len()];
    let mut nchange = vec![usize::MAX; cx.nents.len()];

    let push_op_chunks = |chunks: &mut Vec<Chunk>,
                          ops: &Ops,
                          (of, ot, octx): (usize, &[usize], &str),
                          (nf, nt, nctx): (usize, &[usize], &str),
                          change: usize| {
        for (k, (tag, ro, rn)) in ops.iter().enumerate() {
            if *tag == DiffTag::Equal {
                continue;
            }
            let a: Vec<usize> = ot[ro.clone()].iter().copied().filter(|&t| !old[of].tokens[t].comment).collect();
            let b: Vec<usize> = nt[rn.clone()].iter().copied().filter(|&t| !new[nf].tokens[t].comment).collect();
            if a.len() >= opts.min_fragment {
                chunks.push(Chunk { old: true, file: of, toks: a, change, op: Some(k), whole: false, context: octx.into() });
            }
            if b.len() >= opts.min_fragment {
                chunks.push(Chunk { old: false, file: nf, toks: b, change, op: Some(k), whole: false, context: nctx.into() });
            }
        }
    };

    for i in 0..cx.oents.len() {
        let Some(j) = cx.om[i] else { continue };
        let (of, oe_i) = cx.oents[i];
        let (nf, ne_j) = cx.nents[j];
        let (oe, ne) = (cx.oe(i), cx.ne(j));
        let same_pair = cx.old_pair[of] == cx.new_pair[nf];
        let together = cx.parents_together(i, j);
        let moved_file = !same_pair && together != Some(true);
        let within = same_pair && (moved_within[i] || together == Some(false));
        let renamed = oe.name != ne.name;
        let modified = oe.own_hash != ne.own_hash;
        let comments = oe.own_comment_hash != ne.own_comment_hash;
        let leaf = oe.children.is_empty() && ne.children.is_empty();
        let formatting = !modified
            && !comments
            && !renamed
            && leaf
            && old[of].src[oe.start..oe.end] != new[nf].src[ne.start..ne.end];

        let mut tags = Vec::new();
        if moved_file {
            tags.push("moved");
        }
        if within {
            tags.push("moved-within");
        }
        if renamed {
            tags.push("renamed");
        }
        if modified {
            tags.push("modified");
        }
        if comments {
            tags.push("comments");
        }
        if formatting {
            tags.push("formatting");
        }
        let category = tags.first().copied().unwrap_or("unchanged");
        let id = changes.len();
        let mut ch = blank_change(id, category);
        ch.tags = tags;
        ch.old = Some(loc(&old[of], oe));
        ch.new = Some(loc(&new[nf], ne));
        ch.old_ref = Some(UnitRef { file: of, entity: Some(oe_i) });
        ch.new_ref = Some(UnitRef { file: nf, entity: Some(ne_j) });
        ch.similarity = Some(if modified { (cx.sim(i, j) * 1000.0).round() / 1000.0 } else { 1.0 });

        if modified || comments || renamed {
            let ops = token_ops(&old[of], &oe.own, &new[nf], &ne.own);
            let mut hunks = Vec::new();
            for (tag, ro, rn) in &ops {
                if *tag == DiffTag::Equal {
                    continue;
                }
                for &t in &oe.own[ro.clone()] {
                    old_cls[of][t] = Cls::Del;
                }
                for &t in &ne.own[rn.clone()] {
                    new_cls[nf][t] = Cls::Ins;
                }
                hunks.push(op_hunk(&old[of], &oe.own, ro, &new[nf], &ne.own, rn));
            }
            ch.hunks = merge_hunks(hunks);
            push_op_chunks(&mut chunks, &ops, (of, &oe.own, &oe.qual), (nf, &ne.own, &ne.qual), id);
        }
        ochange[i] = id;
        nchange[j] = id;
        changes.push(ch);
    }

    for i in 0..cx.oents.len() {
        if cx.om[i].is_some() {
            continue;
        }
        let (of, oe_i) = cx.oents[i];
        let oe = cx.oe(i);
        let nested = oe.parent.is_some_and(|p| cx.om[cx.oidx[of][p]].is_none());
        let id = changes.len();
        let mut ch = blank_change(id, "deleted");
        ch.tags = vec!["deleted"];
        ch.nested = nested;
        ch.old = Some(loc(&old[of], oe));
        ch.old_ref = Some(UnitRef { file: of, entity: Some(oe_i) });
        ch.hunks = vec![Hunk { old: oe.start_line..oe.end_line + 1, new: 0..0 }];
        if !nested {
            for t in oe.toks.clone() {
                old_cls[of][t] = Cls::Del;
            }
            if oe.ncode >= opts.min_fragment {
                let toks = oe.toks.clone().filter(|&t| !old[of].tokens[t].comment).collect();
                chunks.push(Chunk { old: true, file: of, toks, change: id, op: None, whole: true, context: oe.qual.clone() });
            }
        }
        ochange[i] = id;
        changes.push(ch);
    }
    for j in 0..cx.nents.len() {
        if cx.nm[j].is_some() {
            continue;
        }
        let (nf, ne_j) = cx.nents[j];
        let ne = cx.ne(j);
        let nested = ne.parent.is_some_and(|p| cx.nm[cx.nidx[nf][p]].is_none());
        let id = changes.len();
        let mut ch = blank_change(id, "added");
        ch.tags = vec!["added"];
        ch.nested = nested;
        ch.new = Some(loc(&new[nf], ne));
        ch.new_ref = Some(UnitRef { file: nf, entity: Some(ne_j) });
        ch.hunks = vec![Hunk { old: 0..0, new: ne.start_line..ne.end_line + 1 }];
        if !nested {
            for t in ne.toks.clone() {
                new_cls[nf][t] = Cls::Ins;
            }
            if ne.ncode >= opts.min_fragment {
                let toks = ne.toks.clone().filter(|&t| !new[nf].tokens[t].comment).collect();
                chunks.push(Chunk { old: false, file: nf, toks, change: id, op: None, whole: true, context: ne.qual.clone() });
            }
        }
        nchange[j] = id;
        changes.push(ch);
    }

    tick("entity diffs");
    // top-level (non-entity) code per file pair
    for p in 0..npairs {
        let (of, nf) = (pair_old[p], pair_new[p]);
        let empty: Vec<usize> = Vec::new();
        let ot = of.map_or(&empty, |f| &old[f].residual);
        let nt = nf.map_or(&empty, |f| &new[f].residual);
        let same = ot.len() == nt.len()
            && ot.iter().zip(nt.iter()).all(|(&a, &b)| old[of.unwrap()].tokens[a].hash == new[nf.unwrap()].tokens[b].hash);
        if same {
            continue;
        }
        let id = changes.len();
        let mut ch = blank_change(id, "toplevel");
        let mut hunks = Vec::new();
        match (of, nf) {
            (Some(of), Some(nf)) => {
                let ops = token_ops(&old[of], ot, &new[nf], nt);
                for (tag, ro, rn) in &ops {
                    if *tag == DiffTag::Equal {
                        continue;
                    }
                    for &t in &ot[ro.clone()] {
                        old_cls[of][t] = Cls::Del;
                    }
                    for &t in &nt[rn.clone()] {
                        new_cls[nf][t] = Cls::Ins;
                    }
                    hunks.push(op_hunk(&old[of], ot, ro, &new[nf], nt, rn));
                }
                push_op_chunks(&mut chunks, &ops, (of, ot, "(top level)"), (nf, nt, "(top level)"), id);
                ch.tags = vec!["modified"];
            }
            (Some(of), None) => {
                for &t in ot {
                    old_cls[of][t] = Cls::Del;
                }
                let ops = vec![(DiffTag::Delete, 0..ot.len(), 0..0)];
                hunks.push(Hunk { old: line_span(&old[of], ot, &(0..ot.len())), new: 0..0 });
                push_op_chunks(&mut chunks, &ops, (of, ot, "(top level)"), (0, &[], ""), id);
                ch.tags = vec!["deleted"];
            }
            (None, Some(nf)) => {
                for &t in nt {
                    new_cls[nf][t] = Cls::Ins;
                }
                let ops = vec![(DiffTag::Insert, 0..0, 0..nt.len())];
                hunks.push(Hunk { old: 0..0, new: line_span(&new[nf], nt, &(0..nt.len())) });
                push_op_chunks(&mut chunks, &ops, (0, &[], ""), (nf, nt, "(top level)"), id);
                ch.tags = vec!["added"];
            }
            (None, None) => continue,
        }
        ch.hunks = merge_hunks(hunks);
        if ch.hunks.is_empty() {
            continue;
        }
        let span = |sel: fn(&Hunk) -> &Range<usize>| {
            let lo = ch.hunks.iter().map(|h| sel(h).start).min().unwrap_or(0);
            let hi = ch.hunks.iter().map(|h| sel(h).end).max().unwrap_or(0);
            lo..hi
        };
        if let Some(of) = of {
            ch.old = Some(toplevel_loc(&old[of], span(|h| &h.old)));
            ch.old_ref = Some(UnitRef { file: of, entity: None });
        }
        if let Some(nf) = nf {
            ch.new = Some(toplevel_loc(&new[nf], span(|h| &h.new)));
            ch.new_ref = Some(UnitRef { file: nf, entity: None });
        }
        changes.push(ch);
    }

    tick("toplevel");
    // ---- 5. moved fragments ----------------------------------------------
    let mut fragments = Vec::new();
    {
        let dels: Vec<&Chunk> = chunks.iter().filter(|c| c.old).collect();
        let inss: Vec<&Chunk> = chunks.iter().filter(|c| !c.old).collect();
        let hashes = |c: &Chunk| -> Vec<u64> {
            let f = if c.old { &old[c.file] } else { &new[c.file] };
            c.toks.iter().map(|&t| f.tokens[t].hash).collect()
        };
        let dh: Vec<Vec<u64>> = dels.iter().map(|c| hashes(c)).collect();
        let ih: Vec<Vec<u64>> = inss.iter().map(|c| hashes(c)).collect();
        let sort = |v: &Vec<u64>| {
            let mut s = v.clone();
            s.sort_unstable();
            s
        };
        let dbag: Vec<Vec<u64>> = dh.iter().map(sort).collect();
        let ibag: Vec<Vec<u64>> = ih.iter().map(sort).collect();
        let mut cands: Vec<(usize, f64, usize, usize)> = if dels.len() * inss.len() <= 1_000_000 {
            (0..dels.len())
                .into_par_iter()
                .flat_map_iter(|d| {
                    let (dels, inss, dh, ih, dbag, ibag) = (&dels, &inss, &dh, &ih, &dbag, &ibag);
                    (0..inss.len()).filter_map(move |i| {
                        let (a, b) = (dels[d], inss[i]);
                        if a.whole && b.whole {
                            return None;
                        }
                        if a.change == b.change && a.op.is_some() && a.op == b.op {
                            return None;
                        }
                        let min = dh[d].len().min(ih[i].len());
                        if (common_count(&dbag[d], &ibag[i]) as f64) < 0.7 * min as f64 {
                            return None;
                        }
                        let eq = equal_count(&dh[d], &ih[i]);
                        let contain = eq as f64 / min as f64;
                        (eq >= opts.min_fragment && contain >= 0.8).then_some((eq, contain, d, i))
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        cands.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));
        let mut dused = vec![false; dels.len()];
        let mut iused = vec![false; inss.len()];
        let mut notes: Vec<(usize, String)> = Vec::new();
        let mut tags: Vec<(usize, &'static str)> = Vec::new();
        for (eq, contain, d, i) in cands {
            if dused[d] || iused[i] {
                continue;
            }
            dused[d] = true;
            iused[i] = true;
            let (a, b) = (dels[d], inss[i]);
            let (fa, fb) = (&old[a.file], &new[b.file]);
            let deadline = Instant::now() + Duration::from_millis(100);
            for op in capture_diff_slices_deadline(Algorithm::Myers, &dh[d], &ih[i], Some(deadline)) {
                if let DiffOp::Equal { old_index, new_index, len } = op {
                    for k in 0..len {
                        old_cls[a.file][a.toks[old_index + k]] = Cls::Moved;
                        new_cls[b.file][b.toks[new_index + k]] = Cls::Moved;
                    }
                }
            }
            let floc = |f: &ParsedFile, c: &Chunk| FragLoc {
                file: f.path.clone(),
                context: c.context.clone(),
                start_line: f.tokens[c.toks[0]].line + 1,
                end_line: f.line_of(f.tokens[*c.toks.last().unwrap()].end - 1) + 1,
            };
            let (lo, ln) = (floc(fa, a), floc(fb, b));
            let kind = if b.whole {
                notes.push((b.change, format!("extracted from {} ({}:{})", a.context, lo.file, lo.start_line)));
                notes.push((a.change, format!("code extracted into {} ({}:{})", b.context, ln.file, ln.start_line)));
                tags.push((b.change, "extracted"));
                "extracted"
            } else if a.whole {
                notes.push((a.change, format!("inlined into {} ({}:{})", b.context, ln.file, ln.start_line)));
                notes.push((b.change, format!("inlined code from {} ({}:{})", a.context, lo.file, lo.start_line)));
                tags.push((a.change, "inlined"));
                "inlined"
            } else {
                notes.push((a.change, format!("block moved to {} ({}:{})", b.context, ln.file, ln.start_line)));
                notes.push((b.change, format!("block moved from {} ({}:{})", a.context, lo.file, lo.start_line)));
                "moved-block"
            };
            fragments.push(Fragment {
                kind,
                old: lo,
                new: ln,
                tokens: eq,
                similarity: (contain * 1000.0).round() / 1000.0,
                old_change: a.change,
                new_change: b.change,
            });
        }
        for (c, n) in notes {
            changes[c].notes.push(n);
        }
        for (c, t) in tags {
            changes[c].tags.push(t);
        }
    }

    tick("fragments");
    // ---- 7. files + stats --------------------------------------------------
    let mut files = Vec::new();
    for p in 0..npairs {
        let (of, nf) = (pair_old[p], pair_new[p]);
        if of.is_none() && nf.is_none() {
            continue;
        }
        let rows = |f: &ParsedFile, idx: &[usize], chmap: &[usize]| -> Vec<MapRow> {
            let mut v: Vec<(usize, MapRow)> = f
                .entities
                .iter()
                .enumerate()
                .map(|(e, ent)| {
                    (
                        ent.start,
                        MapRow {
                            change: chmap[idx[e]],
                            kind: ent.kind,
                            name: ent.name.clone(),
                            depth: ent.depth,
                            line: ent.start_line + 1,
                        },
                    )
                })
                .collect();
            v.sort_by_key(|x| x.0);
            v.into_iter().map(|x| x.1).collect()
        };
        let op = of.map(|f| old[f].path.clone());
        let np = nf.map(|f| new[f].path.clone());
        let status = match (&op, &np) {
            (None, _) => "added",
            (_, None) => "deleted",
            (Some(a), Some(b)) if a != b => "renamed",
            _ => "modified",
        };
        files.push(FileEntry {
            language: of.map(|f| &old[f]).or(nf.map(|f| &new[f])).and_then(|f| f.lang).map(|l| l.name),
            old_rows: of.map_or(Vec::new(), |f| rows(&old[f], &cx.oidx[f], &ochange)),
            new_rows: nf.map_or(Vec::new(), |f| rows(&new[f], &cx.nidx[f], &nchange)),
            old_path: op,
            new_path: np,
            status,
        });
    }

    let mut stats: BTreeMap<&'static str, usize> = BTreeMap::new();
    for ch in &changes {
        if !ch.nested && ch.category != "unchanged" {
            *stats.entry(ch.category).or_default() += 1;
        }
    }
    for f in &fragments {
        *stats.entry(f.kind).or_default() += 1;
    }
    stats.insert("files", files.len());

    Analysis {
        report: Report {
            old_label: input.old_label,
            new_label: input.new_label,
            files,
            changes,
            fragments,
            stats,
            sources: Vec::new(),
        },
        old,
        new,
        old_cls,
        new_cls,
    }
}
