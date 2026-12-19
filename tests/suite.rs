//! Runs tree-diff-test-suite: each case is a commit (`old/` -> `new/`) and a
//! `case.md` saying, in its ```expect block, what tree-diff should show.
//!
//!   cargo test --release --test suite -- --nocapture
//!   SUITE_CASE=05 cargo test --release --test suite -- --nocapture   (ids containing "05")
//!   TREE_DIFF_SUITE=~/Projects/tree-diff-test-suite cargo test --release --test suite
//!
//! The suite is the `tests/suite` submodule unless TREE_DIFF_SUITE says
//! otherwise. A full run writes `tests/suite-report.md`: every case, what it
//! expects, what tree-diff showed and why it failed.
//!
//! Failing cases listed in `tests/suite-known-failures.txt` don't fail the
//! test (they are the bugs still to fix); any other failure does, and so does
//! a listed case that passes (take it off the list).
//!
//! What is checked, and how, is in the suite's README ("How a case is judged").

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use tree_diff::engine::Analysis;
use tree_diff::view::FileView;

/// (file, 1-based line)
type Lines = BTreeSet<(String, usize)>;
/// path -> text
type Side = BTreeMap<String, String>;

// ------------------------------------------------------------------ expect

#[derive(Clone, Debug)]
struct Move {
    old_file: String,
    old: [usize; 2], // 1-based, inclusive
    new_file: String,
    new: [usize; 2],
}

impl std::fmt::Display for Move {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "move {}:{}-{} -> {}:{}-{}", self.old_file, self.old[0], self.old[1], self.new_file, self.new[0], self.new[1])
    }
}

#[derive(Debug)]
enum Check {
    /// the change list has `name` with this category (or tag); for renames
    /// `name` is the old name and `to` the new one; for `toplevel` the name
    /// is the file
    Change { category: String, name: String, to: Option<String> },
    /// `name` is not in the change list, or only as unchanged
    Unchanged(String),
    Fragment { kind: String, from: String, to: String },
    /// every non-blank line of the range sits in a block of this kind
    Lines { kind: String, old: bool, file: String, range: [usize; 2] },
    File { status: String, path: String, to: Option<String> },
}

struct Expect {
    /// alternative sets of moves: the one that fits best is judged
    alts: Vec<Vec<Move>>,
    /// only some of the moves show (any non-empty subset)
    some: bool,
    /// other checks, with the line they came from
    checks: Vec<(String, Check)>,
}

fn spot(s: &str) -> Result<(String, [usize; 2]), String> {
    let (f, r) = s.trim().rsplit_once(':').ok_or(format!("{s:?}: want file:line or file:a-b"))?;
    let (x, y) = r.split_once('-').unwrap_or((r, r));
    let n = |v: &str| v.parse::<usize>().map_err(|_| format!("{s:?}: {v:?} is not a line number"));
    Ok((f.to_string(), [n(x)?, n(y)?]))
}

fn arrow(s: &str) -> (String, Option<String>) {
    match s.split_once("->") {
        Some((a, b)) => (a.trim().to_string(), Some(b.trim().to_string())),
        None => (s.trim().to_string(), None),
    }
}

fn parse_expect(text: &str) -> Result<Expect, String> {
    let mut e = Expect { alts: vec![Vec::new()], some: false, checks: Vec::new() };
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        match word {
            "or" => e.alts.push(Vec::new()),
            "none" => {}
            "mode" if rest == "some" => e.some = true,
            "move" => {
                let (a, b) = rest.split_once("->").ok_or(format!("{line:?}: want move <file>:<a>-<b> -> <file>:<a>-<b>"))?;
                let ((old_file, old), (new_file, new)) = (spot(a)?, spot(b)?);
                e.alts.last_mut().unwrap().push(Move { old_file, old, new_file, new });
            }
            "change" => {
                let (category, name) = rest.split_once(' ').ok_or(format!("{line:?}: want change <category> <name>"))?;
                let (name, to) = arrow(name);
                e.checks.push((line.into(), Check::Change { category: category.into(), name, to }));
            }
            "unchanged" => e.checks.push((line.into(), Check::Unchanged(rest.into()))),
            "fragment" => {
                let (kind, rest) = rest.split_once(' ').ok_or(format!("{line:?}: want fragment <kind> <from> -> <to>"))?;
                let (from, to) = arrow(rest);
                let to = to.ok_or(format!("{line:?}: want fragment <kind> <from> -> <to>"))?;
                e.checks.push((line.into(), Check::Fragment { kind: kind.into(), from, to }));
            }
            "lines" => {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                let [kind, side, at] = parts[..] else { return Err(format!("{line:?}: want lines <kind> <old|new> <file>:<a>-<b>")) };
                if !["eq", "ws", "fmt", "chg", "mov"].contains(&kind) || !["old", "new"].contains(&side) {
                    return Err(format!("{line:?}: kind is eq|ws|fmt|chg|mov, side old|new"));
                }
                let (file, range) = spot(at)?;
                e.checks.push((line.into(), Check::Lines { kind: kind.into(), old: side == "old", file, range }));
            }
            "file" => {
                let (status, rest) = rest.split_once(' ').ok_or(format!("{line:?}: want file <status> <path> [-> <path>]"))?;
                let (path, to) = arrow(rest);
                e.checks.push((line.into(), Check::File { status: status.into(), path, to }));
            }
            _ => return Err(format!("can't read {line:?}")),
        }
    }
    Ok(e)
}

// ------------------------------------------------------------------ a case

struct Case {
    id: String,
    title: String,
    rules: String,
    expect_text: String,
    old: Side,
    new: Side,
}

fn read_side(dir: &Path) -> Side {
    fn walk(base: &Path, dir: &Path, out: &mut Side) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(rel, std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    let mut out = Side::new();
    walk(dir, dir, &mut out);
    out
}

fn read_case(dir: &Path, id: String) -> Result<Case, String> {
    let md = std::fs::read_to_string(dir.join("case.md")).map_err(|e| format!("case.md: {e}"))?;
    let title = md.lines().next().unwrap_or("").trim_start_matches('#').trim().to_string();
    let rules = md.lines().find_map(|l| l.strip_prefix("**Rules:**")).unwrap_or("").trim().to_string();
    let start = md.find("```expect").ok_or("case.md has no ```expect block")?;
    let body = &md[start + "```expect".len()..];
    let end = body.find("```").ok_or("the ```expect block isn't closed")?;
    Ok(Case { id, title, rules, expect_text: body[..end].trim().to_string(), old: read_side(&dir.join("old")), new: read_side(&dir.join("new")) })
}

/// Commits `old` then `new` in a throwaway repository and analyses the
/// second commit the way Graphite does (git's rename detection included).
fn analyse(id: &str, old: &Side, new: &Side) -> (Analysis, Vec<FileView>) {
    let dir = std::env::temp_dir().join(format!("tree-diff-suite-{}-{}", id.replace('/', "-"), std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = git2::Repository::init_bare(&dir).unwrap();
    let sig = git2::Signature::now("suite", "suite@tree-diff.invalid").unwrap();
    let mut parent: Option<git2::Oid> = None;
    for files in [old, new] {
        let mut idx = git2::Index::new().unwrap();
        for (path, text) in files {
            let id = repo.blob(text.as_bytes()).unwrap();
            let mut entry = git2::IndexEntry {
                ctime: git2::IndexTime::new(0, 0),
                mtime: git2::IndexTime::new(0, 0),
                dev: 0,
                ino: 0,
                mode: 0o100644,
                uid: 0,
                gid: 0,
                file_size: text.len() as u32,
                id,
                flags: 0,
                flags_extended: 0,
                path: path.as_bytes().to_vec(),
            };
            entry.flags = (path.len().min(0xfff)) as u16;
            idx.add(&entry).unwrap();
        }
        let tree = repo.find_tree(idx.write_tree_to(&repo).unwrap()).unwrap();
        let parents: Vec<git2::Commit> = parent.iter().map(|p| repo.find_commit(*p).unwrap()).collect();
        let refs: Vec<&git2::Commit> = parents.iter().collect();
        parent = Some(repo.commit(Some("HEAD"), &sig, &sig, "c", &tree, &refs).unwrap());
    }
    let input = tree_diff::source::load_commit(&repo, "HEAD", &[]).unwrap();
    let a = tree_diff::engine::analyze(input, &tree_diff::engine::Options::default());
    let v = tree_diff::view::build_views(&a, &[]);
    std::fs::remove_dir_all(&dir).unwrap();
    (a, v)
}

// ------------------------------------------------------------------ what shows

struct Shown {
    /// lines in `mov` blocks, per side
    old: Lines,
    new: Lines,
    /// cross-file moves, from the views' peers (where each end links to)
    moves: Vec<Move>,
    /// (file, old side?, 1-based line) -> block kind
    kinds: BTreeMap<(String, bool, usize), &'static str>,
    /// V1 problems
    integrity: Vec<String>,
}

fn shown(views: &[FileView]) -> Shown {
    let mut s = Shown { old: Lines::new(), new: Lines::new(), moves: Vec::new(), kinds: BTreeMap::new(), integrity: Vec::new() };
    for v in views {
        let (op, np) = (v.old_path.clone().unwrap_or_default(), v.new_path.clone().unwrap_or_default());
        let (mut seen_old, mut seen_new) = (vec![0usize; v.old_lines.len()], vec![0usize; v.new_lines.len()]);
        for b in &v.blocks {
            for (r, old) in [(b.o, true), (b.n, false)] {
                let Some(r) = r else { continue };
                let (file, seen) = if old { (&op, &mut seen_old) } else { (&np, &mut seen_new) };
                for l in r[0]..r[1] {
                    if let Some(n) = seen.get_mut(l) {
                        *n += 1;
                    }
                    s.kinds.insert((file.clone(), old, l + 1), b.k);
                    if b.k == "mov" {
                        if old { &mut s.old } else { &mut s.new }.insert((file.clone(), l + 1));
                    }
                }
            }
        }
        for (file, seen) in [(&op, &seen_old), (&np, &seen_new)] {
            for (l, n) in seen.iter().enumerate().filter(|(_, n)| **n != 1) {
                s.integrity.push(format!("V1: {file} line {} shows {n} times", l + 1));
            }
        }
        for p in &v.peers {
            let (local, there) = ([p.local[0] + 1, p.local[1]], [p.start + 1, p.end]);
            s.moves.push(if p.side == "new" {
                Move { old_file: op.clone(), old: local, new_file: p.file.clone(), new: there }
            } else {
                Move { old_file: p.file.clone(), old: there, new_file: np.clone(), new: local }
            });
        }
    }
    s.moves.sort_by_key(|m| m.to_string());
    s.moves.dedup_by_key(|m| m.to_string());
    s
}

/// The non-blank lines of `file:range` (whether a blank line at a block's
/// edge goes with it is a matter of taste).
fn lines_of(file: &str, r: [usize; 2], text: &Side) -> Lines {
    let t = text.get(file).map(String::as_str).unwrap_or("");
    let ls: Vec<&str> = t.lines().collect();
    (r[0]..=r[1]).filter(|&l| ls.get(l - 1).is_some_and(|s| !s.trim().is_empty())).map(|l| (file.to_string(), l)).collect()
}

/// A range that doesn't fit its file is a mistake in the case.
fn check_range(file: &str, r: [usize; 2], text: &Side, side: &str, out: &mut Vec<String>) {
    match text.get(file) {
        None => out.push(format!("case error: {file} is not on the {side} side")),
        Some(t) if r[0] == 0 || r[1] < r[0] || r[1] > t.lines().count() => {
            out.push(format!("case error: {file}:{}-{} is outside the {side} file ({} lines)", r[0], r[1], t.lines().count()))
        }
        _ => {}
    }
}

fn non_blank(lines: &Lines, text: &Side) -> Lines {
    lines.iter().filter(|(f, l)| !lines_of(f, [*l, *l], text).is_empty()).cloned().collect()
}

/// "a.c:3-5, 9" for a set of lines.
fn spans(lines: &Lines) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut it = lines.iter().peekable();
    while let Some((f, a)) = it.next() {
        let mut b = *a;
        while it.peek().is_some_and(|(g, c)| g == f && *c == b + 1) {
            b = it.next().unwrap().1;
        }
        out.push(if b > *a { format!("{f}:{a}-{b}") } else { format!("{f}:{a}") });
    }
    out.join(", ")
}

// ------------------------------------------------------------------ judging

/// Problems with the moves shown, against one alternative of the expectation.
fn judge_moves(exp: &[Move], some: bool, got: &Shown, old_text: &Side, new_text: &Side) -> Vec<String> {
    let (old, new) = (non_blank(&got.old, old_text), non_blank(&got.new, new_text));
    let ends = |m: &Move| (lines_of(&m.old_file, m.old, old_text), lines_of(&m.new_file, m.new, new_text));
    let mut problems = Vec::new();
    for m in exp {
        check_range(&m.old_file, m.old, old_text, "old", &mut problems);
        check_range(&m.new_file, m.new, new_text, "new", &mut problems);
    }
    // the moves that should show: all of them, or (mode some) those touched
    let chosen: Vec<&Move> = exp
        .iter()
        .filter(|m| {
            let (o, n) = ends(m);
            !some || o.iter().any(|l| old.contains(l)) || n.iter().any(|l| new.contains(l))
        })
        .collect();
    if some && chosen.is_empty() && !exp.is_empty() {
        problems.push("M: nothing shows as moved".into());
    }
    let (mut want_old, mut want_new) = (Lines::new(), Lines::new());
    for m in &chosen {
        let (o, n) = ends(m);
        want_old.extend(o);
        want_new.extend(n);
    }
    let mut report = |what: &str, side: &str, lines: Lines| {
        if !lines.is_empty() {
            problems.push(format!("M: {what} ({side} side): {}", spans(&lines)));
        }
    };
    report("not shown as moved", "old", want_old.difference(&old).cloned().collect());
    report("not shown as moved", "new", want_new.difference(&new).cloned().collect());
    report("shown as moved but didn't move", "old", old.difference(&want_old).cloned().collect());
    report("shown as moved but didn't move", "new", new.difference(&want_new).cloned().collect());
    // each move shown points from where it was to where it went
    for m in &got.moves {
        let (o, n) = (lines_of(&m.old_file, m.old, old_text), lines_of(&m.new_file, m.new, new_text));
        let fits = chosen.iter().any(|e| {
            let (eo, en) = ends(e);
            e.old_file == m.old_file && e.new_file == m.new_file && o.is_subset(&eo) && n.is_subset(&en)
        });
        if !fits && !(o.is_empty() && n.is_empty()) {
            problems.push(format!("M: links to the wrong place: {m}"));
        }
    }
    problems
}

fn qual(l: &Option<tree_diff::model::Loc>) -> Option<&str> {
    l.as_ref().filter(|l| l.kind != "file").map(|l| l.qual.as_str())
}

fn judge_check(line: &str, check: &Check, a: &Analysis, got: &Shown, old_text: &Side, new_text: &Side) -> Option<String> {
    let r = &a.report;
    let ok = match check {
        Check::Change { category, name, to } => r.changes.iter().any(|c| {
            let cat = c.category == category || c.tags.iter().any(|t| t == category);
            let named = if category == "toplevel" {
                [&c.old, &c.new].iter().any(|l| l.as_ref().is_some_and(|l| l.kind == "file" && &l.file == name))
            } else {
                match to {
                    Some(to) => qual(&c.old) == Some(name) && qual(&c.new) == Some(to),
                    None => qual(&c.old) == Some(name) || qual(&c.new) == Some(name),
                }
            };
            cat && named
        }),
        Check::Unchanged(name) => !r.changes.iter().any(|c| c.category != "unchanged" && (qual(&c.old) == Some(name) || qual(&c.new) == Some(name))),
        Check::Fragment { kind, from, to } => r.fragments.iter().any(|f| &f.kind == kind && &f.old.context == from && &f.new.context == to),
        Check::Lines { kind, old, file, range } => {
            let text = if *old { old_text } else { new_text };
            let mut p = Vec::new();
            check_range(file, *range, text, if *old { "old" } else { "new" }, &mut p);
            if let Some(e) = p.pop() {
                return Some(e);
            }
            let wrong: Vec<String> = lines_of(file, *range, text)
                .into_iter()
                .filter_map(|(f, l)| {
                    let k = got.kinds.get(&(f, *old, l)).copied().unwrap_or("none");
                    (k != kind).then(|| format!("{l} is {k}"))
                })
                .collect();
            if wrong.is_empty() {
                return None;
            }
            return Some(format!("`{line}`: line {}", wrong.join(", line ")));
        }
        Check::File { status, path, to } => r.files.iter().any(|f| {
            &f.status == status
                && match to {
                    Some(to) => f.old_path.as_deref() == Some(path) && f.new_path.as_deref() == Some(to),
                    None => f.old_path.as_deref() == Some(path) || f.new_path.as_deref() == Some(path),
                }
        }),
    };
    (!ok).then(|| format!("`{line}`: not so"))
}

/// What tree-diff showed, in the expect language (plus the change list).
fn describe(a: &Analysis, got: &Shown) -> Vec<String> {
    let mut out = Vec::new();
    for m in &got.moves {
        out.push(m.to_string());
    }
    let cross: (Lines, Lines) = got.moves.iter().fold((Lines::new(), Lines::new()), |(mut o, mut n), m| {
        o.extend((m.old[0]..=m.old[1]).map(|l| (m.old_file.clone(), l)));
        n.extend((m.new[0]..=m.new[1]).map(|l| (m.new_file.clone(), l)));
        (o, n)
    });
    let (o, n): (Lines, Lines) = (got.old.difference(&cross.0).cloned().collect(), got.new.difference(&cross.1).cloned().collect());
    if !o.is_empty() || !n.is_empty() {
        out.push(format!("moved lines  old: {}  new: {}", if o.is_empty() { "-".into() } else { spans(&o) }, if n.is_empty() { "-".into() } else { spans(&n) }));
    }
    if got.old.is_empty() && got.new.is_empty() {
        out.push("none".into());
    }
    for f in &a.report.files {
        match (&f.old_path, &f.new_path) {
            (Some(o), Some(n)) if o != n => out.push(format!("file {} {o} -> {n}", f.status)),
            (o, n) => out.push(format!("file {} {}", f.status, n.as_ref().or(o.as_ref()).unwrap())),
        }
    }
    for c in a.report.changes.iter().filter(|c| c.category != "unchanged" && !c.nested) {
        let name = match (qual(&c.old), qual(&c.new)) {
            (Some(o), Some(n)) if o != n => format!("{o} -> {n}"),
            (o, n) => n.or(o).map(str::to_string).unwrap_or_else(|| c.new.as_ref().or(c.old.as_ref()).unwrap().file.clone()),
        };
        let tags: Vec<&str> = c.tags.iter().copied().filter(|t| *t != c.category).collect();
        out.push(format!("change {} {name}{}", c.category, if tags.is_empty() { String::new() } else { format!("  ({})", tags.join(", ")) }));
    }
    for f in &a.report.fragments {
        out.push(format!("fragment {} {} -> {}", f.kind, f.old.context, f.new.context));
    }
    out
}

struct Outcome {
    case: Case,
    problems: Vec<String>,
    shown: Vec<String>,
}

fn run_case(case: Case) -> Outcome {
    let exp = match parse_expect(&case.expect_text) {
        Ok(e) => e,
        Err(e) => return Outcome { case, problems: vec![format!("case error: {e}")], shown: Vec::new() },
    };
    let (a, views) = analyse(&case.id, &case.old, &case.new);
    let got = shown(&views);
    let mut problems = got.integrity.clone();
    // the alternative that fits best
    problems.extend(exp.alts.iter().map(|alt| judge_moves(alt, exp.some, &got, &case.old, &case.new)).min_by_key(Vec::len).unwrap());
    for (line, check) in &exp.checks {
        problems.extend(judge_check(line, check, &a, &got, &case.old, &case.new));
    }
    problems.sort();
    problems.dedup();
    Outcome { shown: describe(&a, &got), case, problems }
}

// ------------------------------------------------------------------ report

fn git_line(dir: &Path, args: &[&str]) -> String {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "?".into())
}

fn report(outcomes: &[Outcome], suite: &Path, known: &BTreeSet<String>) -> String {
    let passed = outcomes.iter().filter(|o| o.problems.is_empty()).count();
    let mut s = String::new();
    let _ = writeln!(s, "# tree-diff suite report\n");
    let _ = writeln!(s, "Written by `cargo test --release --test suite`. Do not edit by hand.\n");
    let _ = writeln!(s, "Suite: `{}`", git_line(suite, &["describe", "--always", "--dirty"]));
    let _ = writeln!(s, "\n**{passed} of {} cases pass.**\n", outcomes.len());
    let _ = writeln!(s, "| case | rules | result |\n|---|---|---|");
    for o in outcomes {
        let result = match (o.problems.is_empty(), known.contains(&o.case.id)) {
            (true, _) => "pass".to_string(),
            (false, true) => format!("**fail** ({}) · known", o.problems.len()),
            (false, false) => format!("**FAIL** ({}) · new", o.problems.len()),
        };
        let anchor = o.case.id.replace('/', "");
        let name = if o.problems.is_empty() { format!("{} {}", o.case.id, o.case.title) } else { format!("[{} {}](#{anchor})", o.case.id, o.case.title) };
        let _ = writeln!(s, "| {name} | {} | {result} |", o.case.rules);
    }
    let failed: Vec<&Outcome> = outcomes.iter().filter(|o| !o.problems.is_empty()).collect();
    if !failed.is_empty() {
        let _ = writeln!(s, "\n## Failures\n");
    }
    for o in failed {
        let _ = writeln!(s, "### {}\n", o.case.id.replace('/', ""));
        let _ = writeln!(s, "**{}** · rules {} · [case](https://github.com/AndreiSaldorfean/tree-diff-test-suite/tree/main/cases/{})\n", o.case.title, o.case.rules, o.case.id);
        let _ = writeln!(s, "Problems:\n");
        for p in &o.problems {
            let _ = writeln!(s, "- {p}");
        }
        let _ = writeln!(s, "\nExpected:\n\n```\n{}\n```\n", o.case.expect_text);
        let _ = writeln!(s, "tree-diff showed:\n\n```\n{}\n```\n", o.shown.join("\n"));
    }
    s
}

// ------------------------------------------------------------------ the test

fn suite_dir() -> PathBuf {
    match std::env::var_os("TREE_DIFF_SUITE") {
        Some(p) => PathBuf::from(p),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/suite"),
    }
}

fn case_dirs(suite: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(langs) = std::fs::read_dir(suite.join("cases")) else { return out };
    for lang in langs.flatten().filter(|e| e.path().is_dir()) {
        for c in std::fs::read_dir(lang.path()).unwrap().flatten().filter(|e| e.path().join("case.md").exists()) {
            out.push((format!("{}/{}", lang.file_name().to_string_lossy(), c.file_name().to_string_lossy()), c.path()));
        }
    }
    out.sort();
    out
}

#[test]
fn suite() {
    let suite = suite_dir();
    let cases = case_dirs(&suite);
    assert!(!cases.is_empty(), "no cases in {}: run `git submodule update --init` or set TREE_DIFF_SUITE", suite.display());
    let filter = std::env::var("SUITE_CASE").unwrap_or_default();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let known: BTreeSet<String> = std::fs::read_to_string(manifest.join("tests/suite-known-failures.txt"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.split('#').next().unwrap().trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();

    let outcomes: Vec<Outcome> = cases
        .into_iter()
        .filter(|(id, _)| id.contains(&filter))
        .map(|(id, dir)| match read_case(&dir, id.clone()) {
            Ok(c) => run_case(c),
            Err(e) => Outcome { case: Case { id, title: "?".into(), rules: String::new(), expect_text: String::new(), old: Side::new(), new: Side::new() }, problems: vec![format!("case error: {e}")], shown: Vec::new() },
        })
        .collect();

    let (mut new_failures, mut fixed) = (Vec::new(), Vec::new());
    for o in &outcomes {
        let id = &o.case.id;
        if o.problems.is_empty() {
            println!("ok    {id}");
            if known.contains(id) {
                fixed.push(id.clone());
            }
        } else {
            println!("FAIL  {id}{}", if known.contains(id) { "   (known)" } else { "" });
            for p in &o.problems {
                println!("        {p}");
            }
            if !known.contains(id) {
                new_failures.push(id.clone());
            }
        }
    }
    let passed = outcomes.iter().filter(|o| o.problems.is_empty()).count();
    println!("\n{passed} of {} cases pass", outcomes.len());
    if filter.is_empty() {
        std::fs::write(manifest.join("tests/suite-report.md"), report(&outcomes, &suite, &known)).unwrap();
        println!("report: tests/suite-report.md");
    }
    let mut msg = String::new();
    if !new_failures.is_empty() {
        msg += &format!("failing, and not in tests/suite-known-failures.txt: {new_failures:?}. ");
    }
    if !fixed.is_empty() {
        msg += &format!("passing now, take them off tests/suite-known-failures.txt: {fixed:?}");
    }
    assert!(msg.is_empty(), "{msg}");
}
