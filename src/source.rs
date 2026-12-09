//! Producing the (old, new) file pairs to compare: from git revisions, the
//! index, the working tree, or plain files/directories.

use anyhow::{bail, Context, Result};
use git2::{Delta, Diff, DiffFindOptions, DiffOptions, FileMode, Oid, Repository, Tree};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_BYTES: usize = 4 << 20;

#[derive(Clone)]
pub struct Side {
    pub path: String,
    pub content: String,
}

#[derive(Clone)]
pub struct Pair {
    pub old: Option<Side>,
    pub new: Option<Side>,
}

pub struct Input {
    pub old_label: String,
    pub new_label: String,
    pub pairs: Vec<Pair>,
}

pub fn open_repo() -> Result<Repository> {
    Repository::discover(".").context("not inside a git repository (use `tree-diff files A B` instead)")
}

pub fn tree_of<'r>(repo: &'r Repository, rev: &str) -> Result<Tree<'r>> {
    let obj = repo.revparse_single(rev).with_context(|| format!("unknown revision `{rev}`"))?;
    obj.peel_to_tree().with_context(|| format!("`{rev}` does not name a tree"))
}

enum NewSide<'r> {
    Workdir,
    Index,
    Tree(Tree<'r>),
}

enum OldSide<'a, 'r> {
    Tree(Option<&'a Tree<'r>>),
    Index,
}

/// What `tree-diff [OLD] [NEW]` compares, before revisions are resolved.
#[derive(Default, Clone)]
pub struct RevSpec {
    pub old: Option<String>,
    pub new: Option<String>,
    /// HEAD (or OLD) vs the index
    pub staged: bool,
    /// the index vs the working tree (what `git diff` shows)
    pub unstaged: bool,
    /// Working-tree contents to use instead of the file on disk, as
    /// (repo-relative path, content): unsaved editor buffers.
    pub overrides: Vec<(String, String)>,
}

/// `tree-diff [OLD] [NEW]` semantics, mirroring `git diff`:
/// * no revs: HEAD vs working tree (or vs index with `--staged`, or index vs
///   working tree with `--unstaged`)
/// * one rev: REV vs working tree, `A..B` and `A...B` are understood
/// * two revs: A vs B
pub fn load_revs(repo: &Repository, spec: &RevSpec, paths: &[String]) -> Result<Input> {
    let (old, new): (Option<String>, Option<String>) = match (spec.old.as_deref(), spec.new.as_deref()) {
        (Some(o), None) if o.contains("...") => {
            let (a, b) = o.split_once("...").unwrap();
            let a = if a.is_empty() { "HEAD" } else { a };
            let b = if b.is_empty() { "HEAD" } else { b };
            let ca = repo.revparse_single(a)?.peel_to_commit()?.id();
            let cb = repo.revparse_single(b)?.peel_to_commit()?.id();
            let base = repo.merge_base(ca, cb)?;
            (Some(base.to_string()), Some(b.to_string()))
        }
        (Some(o), None) if o.contains("..") => {
            let (a, b) = o.split_once("..").unwrap();
            let a = if a.is_empty() { "HEAD" } else { a };
            let b = if b.is_empty() { "HEAD" } else { b };
            (Some(a.to_string()), Some(b.to_string()))
        }
        (o, n) => (o.map(str::to_string), n.map(str::to_string)),
    };
    if spec.unstaged && (old.is_some() || new.is_some() || spec.staged) {
        bail!("--unstaged compares the index with the working tree and takes no revisions");
    }

    let old_tree = match &old {
        Some(r) => Some(tree_of(repo, r)?),
        None => repo.head().ok().and_then(|h| h.peel_to_tree().ok()),
    };
    let old_label = match &old {
        _ if spec.unstaged => "index".into(),
        Some(r) if r.len() == 40 && Oid::from_str(r).is_ok() => r[..10].to_string(),
        Some(r) => r.clone(),
        None if old_tree.is_some() => "HEAD".into(),
        None => "(empty)".into(),
    };
    let (new_side, new_label) = match &new {
        Some(r) => (NewSide::Tree(tree_of(repo, r)?), r.clone()),
        None if spec.staged => (NewSide::Index, "index".to_string()),
        None => (NewSide::Workdir, "working tree".to_string()),
    };
    let old_side = if spec.unstaged { OldSide::Index } else { OldSide::Tree(old_tree.as_ref()) };
    let workdir = matches!(new_side, NewSide::Workdir);
    let mut pairs = diff_pairs(repo, &old_side, new_side, paths, &spec.overrides)?;
    if workdir {
        add_overridden(repo, &old_side, &spec.overrides, &mut pairs)?;
    }
    Ok(Input { old_label, new_label, pairs })
}

/// Unsaved buffers for files that are unchanged on disk aren't in the git
/// diff: pair them with their old side here.
fn add_overridden(repo: &Repository, old: &OldSide, overrides: &[(String, String)], pairs: &mut Vec<Pair>) -> Result<()> {
    for (path, content) in overrides {
        if pairs.iter().any(|p| p.new.as_ref().is_some_and(|n| &n.path == path)) {
            continue;
        }
        let id = match old {
            OldSide::Tree(Some(t)) => t.get_path(Path::new(path)).ok().map(|e| e.id()),
            OldSide::Tree(None) => None,
            OldSide::Index => repo.index()?.get_path(Path::new(path), 0).map(|e| e.id),
        };
        let old_content = id.and_then(|id| read_blob(repo, id));
        if old_content.as_deref() == Some(content.as_str()) {
            continue;
        }
        pairs.push(Pair {
            old: old_content.map(|c| Side { path: path.clone(), content: c }),
            new: Some(Side { path: path.clone(), content: content.clone() }),
        });
    }
    Ok(())
}

/// A commit against its first parent.
pub fn load_commit(repo: &Repository, rev: &str, paths: &[String]) -> Result<Input> {
    let commit = repo.revparse_single(rev)?.peel_to_commit()?;
    let parent_tree = commit.parent(0).ok().map(|p| p.tree()).transpose()?;
    let id = commit.id().to_string();
    let pairs = diff_pairs(repo, &OldSide::Tree(parent_tree.as_ref()), NewSide::Tree(commit.tree()?), paths, &[])?;
    Ok(Input { old_label: format!("{}^", &id[..10]), new_label: id[..10].to_string(), pairs })
}

pub fn load_trees(repo: &Repository, old: Option<&Tree>, new: &Tree, paths: &[String]) -> Result<Vec<Pair>> {
    diff_pairs(repo, &OldSide::Tree(old), NewSide::Tree(new.clone()), paths, &[])
}

fn diff_pairs(
    repo: &Repository,
    old: &OldSide,
    new: NewSide,
    paths: &[String],
    overrides: &[(String, String)],
) -> Result<Vec<Pair>> {
    let mut opts = DiffOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(true);
    for p in paths {
        opts.pathspec(p);
    }
    let workdir = matches!(new, NewSide::Workdir);
    let mut diff = match (old, &new) {
        (OldSide::Index, NewSide::Workdir) => repo.diff_index_to_workdir(None, Some(&mut opts))?,
        (OldSide::Index, _) => bail!("the index can only be compared with the working tree"),
        (OldSide::Tree(old), NewSide::Tree(t)) => repo.diff_tree_to_tree(*old, Some(t), Some(&mut opts))?,
        (OldSide::Tree(old), NewSide::Index) => repo.diff_tree_to_index(*old, None, Some(&mut opts))?,
        (OldSide::Tree(old), NewSide::Workdir) => repo.diff_tree_to_workdir_with_index(*old, Some(&mut opts))?,
    };
    let mut find = DiffFindOptions::new();
    find.renames(true).for_untracked(true);
    diff.find_similar(Some(&mut find))?;
    collect(repo, &diff, workdir, overrides)
}

fn collect(repo: &Repository, diff: &Diff, workdir: bool, overrides: &[(String, String)]) -> Result<Vec<Pair>> {
    let root = repo.workdir().map(Path::to_path_buf);
    let mut pairs = Vec::new();
    for delta in diff.deltas() {
        let (has_old, has_new) = match delta.status() {
            Delta::Added | Delta::Untracked => (false, true),
            Delta::Deleted => (true, false),
            Delta::Unmodified | Delta::Ignored | Delta::Unreadable => continue,
            _ => (true, true),
        };
        let path_of = |f: git2::DiffFile| f.path().map(|p| p.to_string_lossy().into_owned());
        let old = if has_old && delta.old_file().mode() != FileMode::Commit {
            path_of(delta.old_file())
                .and_then(|p| read_blob(repo, delta.old_file().id()).map(|c| Side { path: p, content: c }))
        } else {
            None
        };
        let new = if has_new && delta.new_file().mode() != FileMode::Commit {
            path_of(delta.new_file()).and_then(|p| {
                let content = if let Some((_, c)) = overrides.iter().find(|(o, _)| workdir && *o == p) {
                    Some(c.clone())
                } else if workdir {
                    root.as_ref().and_then(|r| read_disk(&r.join(&p)))
                } else {
                    read_blob(repo, delta.new_file().id())
                };
                content.map(|c| Side { path: p, content: c })
            })
        } else {
            None
        };
        if old.is_some() || new.is_some() {
            pairs.push(Pair { old, new });
        }
    }
    Ok(pairs)
}

fn text_ok(bytes: Vec<u8>) -> Option<String> {
    if bytes.len() > MAX_BYTES || bytes.iter().take(8000).any(|&b| b == 0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn read_blob(repo: &Repository, id: Oid) -> Option<String> {
    if id.is_zero() {
        return None;
    }
    let blob = repo.find_blob(id).ok()?;
    if blob.is_binary() {
        return None;
    }
    text_ok(blob.content().to_vec())
}

fn read_disk(path: &Path) -> Option<String> {
    text_ok(fs::read(path).ok()?)
}

/// Compare two files, or two directory trees (paired by relative path).
pub fn load_paths(a: &Path, b: &Path) -> Result<Input> {
    let label = |p: &Path| p.display().to_string();
    if a.is_file() && b.is_file() {
        let old = read_disk(a).with_context(|| format!("cannot read {} as text", a.display()))?;
        let new = read_disk(b).with_context(|| format!("cannot read {} as text", b.display()))?;
        // Use the new name for both sides so they are treated as one file.
        let name = b.display().to_string();
        let old_name = a.display().to_string();
        return Ok(Input {
            old_label: label(a),
            new_label: label(b),
            pairs: vec![Pair {
                old: Some(Side { path: old_name, content: old }),
                new: Some(Side { path: name, content: new }),
            }],
        });
    }
    if !(a.is_dir() && b.is_dir()) {
        bail!("both arguments must be files or both must be directories");
    }
    let mut rel = BTreeSet::new();
    let (mut fa, mut fb) = (Vec::new(), Vec::new());
    walk(a, a, &mut fa);
    walk(b, b, &mut fb);
    rel.extend(fa.iter().cloned());
    rel.extend(fb.iter().cloned());
    let mut pairs = Vec::new();
    for r in rel {
        let old = read_disk(&a.join(&r)).map(|c| Side { path: r.display().to_string(), content: c });
        let new = read_disk(&b.join(&r)).map(|c| Side { path: r.display().to_string(), content: c });
        match (&old, &new) {
            (Some(o), Some(n)) if o.content == n.content => continue,
            (None, None) => continue,
            _ => pairs.push(Pair { old, new }),
        }
    }
    Ok(Input { old_label: label(a), new_label: label(b), pairs })
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            walk(root, &p, out);
        } else if let Ok(r) = p.strip_prefix(root) {
            out.push(r.to_path_buf());
        }
    }
}
