//! Serializable report (JSON output, HTML viewer data).

use serde::Serialize;
use std::collections::BTreeMap;
use std::ops::Range;

/// `[text, diff class, syntax class]`
pub type Seg = (String, &'static str, &'static str);

#[derive(Serialize)]
pub struct Report {
    pub old_label: String,
    pub new_label: String,
    pub files: Vec<FileEntry>,
    pub changes: Vec<Change>,
    pub fragments: Vec<Fragment>,
    pub stats: BTreeMap<&'static str, usize>,
    /// Full highlighted sources for the HTML code explorer.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
}

#[derive(Serialize)]
pub struct Source {
    /// "old" | "new"
    pub side: &'static str,
    pub path: String,
    pub segs: Vec<Seg>,
}

#[derive(Serialize)]
pub struct FileEntry {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    /// added | deleted | renamed | modified
    pub status: &'static str,
    pub language: Option<&'static str>,
    pub old_rows: Vec<MapRow>,
    pub new_rows: Vec<MapRow>,
}

/// One entity row in the move map.
#[derive(Serialize)]
pub struct MapRow {
    pub change: usize,
    pub kind: &'static str,
    pub name: String,
    pub depth: usize,
    pub line: usize,
}

#[derive(Serialize, Clone)]
pub struct Loc {
    pub file: String,
    pub kind: &'static str,
    pub name: String,
    pub qual: String,
    /// 1-based, inclusive
    pub start_line: usize,
    pub end_line: usize,
    pub depth: usize,
}

#[derive(Serialize)]
pub struct Change {
    pub id: usize,
    /// moved | moved-within | renamed | modified | comments | formatting |
    /// added | deleted | toplevel | unchanged
    pub category: &'static str,
    pub tags: Vec<&'static str>,
    pub old: Option<Loc>,
    pub new: Option<Loc>,
    pub similarity: Option<f64>,
    pub notes: Vec<String>,
    /// Nested inside an added/deleted parent: implied by the parent's change.
    pub nested: bool,
    pub old_code: Vec<Window>,
    pub new_code: Vec<Window>,

    #[serde(skip)]
    pub old_ref: Option<UnitRef>,
    #[serde(skip)]
    pub new_ref: Option<UnitRef>,
    #[serde(skip)]
    pub hunks: Vec<Hunk>,
}

/// A run of source lines with highlight segments `[text, class]`.
#[derive(Serialize)]
pub struct Window {
    pub start_line: usize,
    pub segs: Vec<Seg>,
}

#[derive(Clone, Copy, Debug)]
pub struct UnitRef {
    pub file: usize,
    /// `None` = the file's top-level (non-entity) code
    pub entity: Option<usize>,
}

/// 0-based line ranges (end exclusive) of a changed region.
#[derive(Clone, Debug)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

#[derive(Serialize)]
pub struct Fragment {
    /// moved-block | extracted | inlined
    pub kind: &'static str,
    pub old: FragLoc,
    pub new: FragLoc,
    pub tokens: usize,
    pub similarity: f64,
    pub old_change: usize,
    pub new_change: usize,
}

#[derive(Serialize)]
pub struct FragLoc {
    pub file: String,
    pub context: String,
    pub start_line: usize,
    pub end_line: usize,
}

impl Change {
    pub fn display_name(&self) -> String {
        let l = self.new.as_ref().or(self.old.as_ref()).unwrap();
        if l.kind == "file" {
            "(top level)".into()
        } else {
            format!("{} {}", l.kind, l.qual)
        }
    }
}
