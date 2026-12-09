//! Git-history features: following one entity back through commits (across
//! renames and moves), and writing semantic summaries as git notes.

use crate::engine::{analyze, Options};
use crate::lang;
use crate::parse::parse_file;
use crate::render_term::{self, describe, TermOpts};
use crate::source::{load_commit, load_trees, Input};
use anyhow::{bail, Context, Result};
use git2::{Oid, Repository, Signature};
use std::fmt::Write;
use std::path::Path;

/// Days-since-epoch to civil date (Howard Hinnant's algorithm).
fn ymd(secs: i64) -> String {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn entity_log(
    repo: &Repository,
    rev: &str,
    file: &str,
    entity: &str,
    max: usize,
    opts: &Options,
    term: &TermOpts,
    patch: bool,
) -> Result<String> {
    let c = |code: &str, s: &str| if term.color { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() };
    let mut commit = repo.revparse_single(rev)?.peel_to_commit()?;
    let tree = commit.tree()?;
    let blob = tree
        .get_path(Path::new(file))
        .with_context(|| format!("`{file}` does not exist at {rev}"))?
        .to_object(repo)?
        .peel_to_blob()?;
    let src = String::from_utf8_lossy(blob.content()).into_owned();
    let parsed = parse_file(file, src);
    let found = parsed
        .entities
        .iter()
        .find(|e| e.qual == entity)
        .or_else(|| parsed.entities.iter().find(|e| e.name == entity));
    let Some(found) = found else {
        let names: Vec<&str> = parsed.entities.iter().map(|e| e.qual.as_str()).collect();
        bail!("no entity `{entity}` in {file} at {rev}. Known: {}", names.join(", "));
    };
    let (mut cur_path, mut cur_qual, mut cur_name) = (file.to_string(), found.qual.clone(), found.name.clone());

    let mut out = String::new();
    let _ = writeln!(out, "{} {}  {}", c("1", found.kind), c("1", &found.qual), c("2", &format!("history from {rev}, newest first")));
    let mut events = 0;
    let mut visited = 0;
    loop {
        visited += 1;
        let tree = commit.tree()?;
        let parent = commit.parent(0).ok();
        let ptree = parent.as_ref().map(|p| p.tree()).transpose()?;
        let here = tree.get_path(Path::new(&cur_path)).ok().map(|e| e.id());
        let there = ptree.as_ref().and_then(|t| t.get_path(Path::new(&cur_path)).ok()).map(|e| e.id());
        if parent.is_some() && here == there {
            commit = parent.unwrap();
            continue;
        }
        let mut pairs = load_trees(repo, ptree.as_ref(), &tree, &[])?;
        pairs.retain(|p| {
            let path = p.new.as_ref().or(p.old.as_ref()).map(|s| s.path.as_str()).unwrap_or("");
            lang::for_path(path).is_some()
        });
        let an = analyze(Input { old_label: String::new(), new_label: String::new(), pairs }, opts);
        let hit = an
            .report
            .changes
            .iter()
            .filter(|ch| ch.category != "toplevel")
            .find(|ch| ch.new.as_ref().is_some_and(|l| l.file == cur_path && l.qual == cur_qual))
            .or_else(|| {
                an.report
                    .changes
                    .iter()
                    .filter(|ch| ch.category != "toplevel")
                    .find(|ch| ch.new.as_ref().is_some_and(|l| l.file == cur_path && l.name == cur_name))
            });

        if let Some(ch) = hit {
            if ch.category != "unchanged" {
                events += 1;
                let id = commit.id().to_string();
                let summary = commit.summary().ok().flatten().unwrap_or("").to_string();
                let author = commit.author().name().unwrap_or("?").to_string();
                let _ = writeln!(
                    out,
                    "\n  {}  {}  {}  {}",
                    c("33", &id[..10]),
                    c("2", &ymd(commit.time().seconds())),
                    c("36", &author),
                    summary
                );
                let text = if ch.category == "added" {
                    format!("introduced at {}:{}", cur_path, ch.new.as_ref().unwrap().start_line)
                } else {
                    describe(ch)
                };
                let _ = writeln!(out, "      {}", c(if ch.category == "added" { "32" } else { "1" }, &text));
                if patch && ch.category != "added" {
                    let t = TermOpts { code: true, ..*term };
                    out.push_str(&render_term::render_one(&an, ch, &t));
                }
            }
            if ch.category == "added" {
                break;
            }
            if let Some(old) = &ch.old {
                cur_path = old.file.clone();
                cur_qual = old.qual.clone();
                cur_name = old.name.clone();
            }
        }
        match parent {
            Some(p) if events < max => commit = p,
            _ => break,
        }
    }
    let _ = writeln!(out, "\n  {}", c("2", &format!("{events} events, {visited} commits inspected (first-parent)")));
    Ok(out)
}

fn note_text(input: Input, opts: &Options) -> Option<String> {
    let an = analyze(input, opts);
    let lines = render_term::summary_lines(&an.report);
    if lines.is_empty() {
        return None;
    }
    let mut s = String::from("tree-diff:\n");
    for l in lines {
        s.push_str("  ");
        s.push_str(&l);
        s.push('\n');
    }
    Some(s)
}

/// Attach a semantic summary to each commit as a git note.
pub fn annotate(repo: &Repository, range: &str, notes_ref: &str, dry_run: bool, opts: &Options) -> Result<()> {
    let ids: Vec<Oid> = if range.contains("..") {
        let mut walk = repo.revwalk()?;
        walk.push_range(range)?;
        walk.collect::<std::result::Result<_, _>>()?
    } else {
        vec![repo.revparse_single(range)?.peel_to_commit()?.id()]
    };
    let sig = repo.signature().or_else(|_| Signature::now("tree-diff", "tree-diff@localhost"))?;
    let mut written = 0;
    for id in ids {
        let input = load_commit(repo, &id.to_string(), &[])?;
        let Some(text) = note_text(input, opts) else { continue };
        let short = &id.to_string()[..10];
        if dry_run {
            println!("{short}\n{text}");
        } else {
            repo.note(&sig, &sig, Some(notes_ref), id, &text, true)?;
            written += 1;
        }
    }
    if !dry_run {
        eprintln!("wrote {written} notes to {notes_ref}  (view: git log --notes={})", notes_ref.trim_start_matches("refs/notes/"));
    }
    Ok(())
}
