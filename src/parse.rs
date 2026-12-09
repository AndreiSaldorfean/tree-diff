//! Turns source text into a flat token stream plus a tree of "entities"
//! (functions, classes, impls, ...) with fingerprints used for matching.

use crate::lang::{self, Lang};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use streaming_iterator::StreamingIterator;
use tree_sitter::{Node, Parser, Query, QueryCursor};

pub fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

#[derive(Clone, Debug)]
pub struct Token {
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub comment: bool,
    pub hash: u64,
    /// Syntax-highlight class ("kw", "fn", "str", ... or "").
    pub syn: &'static str,
}

#[derive(Debug)]
pub struct Entity {
    pub kind: &'static str,
    pub name: String,
    /// Fully qualified name (`Foo::bar`, `<Foo as Display>::fmt`, `Class.method`).
    pub qual: String,
    pub start: usize,
    pub end: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub toks: Range<usize>,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub depth: usize,
    /// Code tokens (no comments), including the name.
    pub code_hash: u64,
    /// Code tokens excluding the name: equal => same code, maybe renamed.
    pub body_hash: u64,
    /// Code tokens excluding name and nested entities: equal => not modified.
    pub own_hash: u64,
    pub own_comment_hash: u64,
    /// Token indices belonging to this entity but not to a nested entity.
    pub own: Vec<usize>,
    /// Number of non-comment tokens in the full range.
    pub ncode: usize,
}

pub struct ParsedFile {
    pub path: String,
    pub lang: Option<&'static Lang>,
    pub src: String,
    pub tokens: Vec<Token>,
    pub entities: Vec<Entity>,
    pub line_starts: Vec<usize>,
    /// Tokens outside every top-level entity (imports, module-level code...).
    pub residual: Vec<usize>,
}

impl ParsedFile {
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    pub fn line_of(&self, byte: usize) -> usize {
        self.line_starts.partition_point(|&s| s <= byte).saturating_sub(1)
    }

    /// Byte range of a line, excluding the line terminator.
    pub fn line_range(&self, line: usize) -> Range<usize> {
        let start = self.line_starts[line];
        let mut end = self.line_starts.get(line + 1).copied().unwrap_or(self.src.len());
        let b = self.src.as_bytes();
        while end > start && (b[end - 1] == b'\n' || b[end - 1] == b'\r') {
            end -= 1;
        }
        start..end
    }

    pub fn code_hashes(&self, toks: impl Iterator<Item = usize>) -> Vec<u64> {
        toks.filter(|&t| !self.tokens[t].comment).map(|t| self.tokens[t].hash).collect()
    }
}

struct RawEntity {
    kind: &'static str,
    named: lang::Named,
    start: usize,
    end: usize,
    start_line: usize,
    parent: Option<usize>,
}

pub fn parse_file(path: &str, src: String) -> ParsedFile {
    let lang = lang::for_path(path);
    let parsed = lang.and_then(|l| parse_tree_sitter(l, &src));
    let (tokens, raw) = match parsed {
        Some(x) => x,
        None => (lex_fallback(&src), Vec::new()),
    };
    build(path, lang, src, tokens, raw)
}

fn parse_tree_sitter(l: &'static Lang, src: &str) -> Option<(Vec<Token>, Vec<RawEntity>)> {
    let mut parser = Parser::new();
    parser.set_language(&(l.language)()).ok()?;
    let tree = parser.parse(src, None)?;
    let bytes = src.as_bytes();

    let mut tokens = Vec::new();
    let mut ents: Vec<RawEntity> = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new(); // (node end byte, entity index)
    let mut cursor = tree.walk();

    'walk: loop {
        let node = cursor.node();
        while let Some(&(end, _)) = stack.last() {
            if node.start_byte() >= end {
                stack.pop();
            } else {
                break;
            }
        }

        let kind = node.kind();
        let is_comment = kind.contains("comment");
        let leaf = node.child_count() == 0 || is_comment || l.atomic.contains(&kind);
        if leaf {
            if node.end_byte() > node.start_byte() {
                let text = &src[node.start_byte()..node.end_byte()];
                tokens.push(Token {
                    start: node.start_byte(),
                    end: node.end_byte(),
                    line: node.start_position().row,
                    comment: is_comment,
                    hash: hash_str(text),
                    syn: lang::kind_class(kind),
                });
            }
        } else if let Some(label) = l.entity_label(kind) {
            if let Some(named) = lang::entity_name(l, node, bytes) {
                let (start, end, start_line) = extended_range(l, node, bytes);
                ents.push(RawEntity {
                    kind: label,
                    named,
                    start,
                    end,
                    start_line,
                    parent: stack.last().map(|s| s.1),
                });
                stack.push((node.end_byte(), ents.len() - 1));
            }
        }

        if !leaf && cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    highlight(l, &tree, src, &mut tokens);
    Some((tokens, ents))
}

/// A compiled highlight query plus its precedence convention.
struct Highlighter {
    query: Query,
    /// Query opens with a catch-all `(identifier) @variable`, i.e. it was
    /// written for "later patterns override earlier ones".
    last_wins: bool,
}

fn highlight_query(l: &'static Lang) -> Option<Arc<Highlighter>> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Option<Arc<Highlighter>>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    cache
        .entry(l.name)
        .or_insert_with(|| {
            let lang = (l.language)();
            let full = l.highlights.concat();
            let mut used = full.clone();
            let q = Query::new(&lang, &full).or_else(|e| match l.highlights.first() {
                Some(first) if l.highlights.len() > 1 => {
                    used = first.to_string();
                    Query::new(&lang, first)
                }
                _ => Err(e),
            });
            if let Err(e) = &q {
                if std::env::var_os("TREE_DIFF_TIMING").is_some() {
                    eprintln!("highlight query for {} failed: {e}", l.name);
                }
            }
            q.ok().map(|query| {
                let n = query.pattern_count();
                let last_wins = (0..n.min(6)).any(|i| {
                    let a = query.start_byte_for_pattern(i);
                    let b = if i + 1 < n { query.start_byte_for_pattern(i + 1) } else { used.len() };
                    let text = &used[a..b];
                    text.matches('@').count() == 1 && text.contains("@variable") && !text.contains('#')
                });
                Arc::new(Highlighter { query, last_wins })
            })
        })
        .clone()
}

/// Run the grammar's highlight query and give each token a syntax class.
/// Like tree-sitter-highlight: the innermost captured node wins, and for the
/// same node the earliest pattern wins.
fn highlight(l: &'static Lang, tree: &tree_sitter::Tree, src: &str, tokens: &mut [Token]) {
    let Some(hl) = highlight_query(l) else { return };
    let query = &hl.query;
    let names = query.capture_names();
    let mut best: Vec<(usize, u8, usize)> = vec![(usize::MAX, u8::MAX, usize::MAX); tokens.len()];
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), src.as_bytes());
    while let Some(m) = matches.next() {
        for cap in m.captures {
            let name = names[cap.index as usize];
            let (s, e) = (cap.node.start_byte(), cap.node.end_byte());
            let text = &src[s..e];
            let mut class = lang::syntax_class(name, text);
            if class.is_empty() {
                continue;
            }
            if matches!(class, "bi" | "const") && text.starts_with(|c: char| c.is_ascii_digit()) {
                class = "num";
            }
            if class == "var" && matches!(text, "self" | "this" | "cls" | "super") {
                class = "bi";
            }
            // innermost node, then specific over generic, then pattern order
            let order = if hl.last_wins { usize::MAX - m.pattern_index } else { m.pattern_index };
            let generic = match class {
                "var" => 2,
                "prop" => 1,
                _ => 0,
            };
            let key = (e - s, generic, order);
            let mut t = tokens.partition_point(|t| t.start < s);
            while t < tokens.len() && tokens[t].end <= e {
                if key < best[t] {
                    best[t] = key;
                    tokens[t].syn = class;
                }
                t += 1;
            }
        }
    }
}

/// Grow an entity node to include wrappers (`export`, decorators) and the doc
/// comments / attributes sitting directly above it.
fn extended_range(l: &Lang, node: Node, bytes: &[u8]) -> (usize, usize, usize) {
    let mut n = node;
    while let Some(p) = n.parent() {
        if !l.wrappers.contains(&p.kind()) {
            break;
        }
        let mut c = p.walk();
        let meaningful = p
            .named_children(&mut c)
            .filter(|ch| ch.kind() != "decorator" && !ch.kind().contains("comment"))
            .count();
        if meaningful != 1 {
            break;
        }
        n = p;
    }
    let end = n.end_byte();
    let mut start = n.start_byte();
    let mut row = n.start_position().row;
    let mut prev = n.prev_sibling();
    // Whether a comment is already attached, and whether it was a block
    // comment: one `/* doc */` block belongs to the entity, but a second block
    // above it is usually a section banner (`/* ==== FUNCTIONS ==== */`) that
    // belongs to the file. Runs of line comments (`///`, `//`, `#`) chain.
    let mut attached: Option<bool> = None;
    while let Some(p) = prev {
        if !l.leading.contains(&p.kind()) || p.end_position().row + 1 < row {
            break;
        }
        if p.kind().contains("comment") {
            let block = bytes[p.start_byte()..].starts_with(b"/*");
            if attached == Some(true) || (block && attached.is_some()) {
                break;
            }
            attached = Some(block);
        }
        let line_start = bytes[..p.start_byte()]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        if !bytes[line_start..p.start_byte()].iter().all(|&b| b == b' ' || b == b'\t') {
            break; // trailing comment of the previous statement
        }
        start = p.start_byte();
        row = p.start_position().row;
        prev = p.prev_sibling();
    }
    (start, end, row)
}

/// Generic tokenizer for files without a grammar: identifiers, numbers and
/// single punctuation characters.
fn lex_fallback(src: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut line = 0;
    let mut it = src.char_indices().peekable();
    while let Some((i, ch)) = it.next() {
        if ch == '\n' {
            line += 1;
            continue;
        }
        if ch.is_whitespace() {
            continue;
        }
        let mut end = i + ch.len_utf8();
        if ch.is_alphanumeric() || ch == '_' {
            while let Some(&(j, c)) = it.peek() {
                if c.is_alphanumeric() || c == '_' {
                    end = j + c.len_utf8();
                    it.next();
                } else {
                    break;
                }
            }
        }
        out.push(Token { start: i, end, line, comment: false, hash: hash_str(&src[i..end]), syn: "" });
    }
    out
}

fn build(
    path: &str,
    lang: Option<&'static Lang>,
    src: String,
    tokens: Vec<Token>,
    raw: Vec<RawEntity>,
) -> ParsedFile {
    let mut line_starts = vec![0];
    line_starts.extend(src.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i + 1));
    if line_starts.len() > 1 && *line_starts.last().unwrap() == src.len() {
        line_starts.pop();
    }
    let sep = lang.map_or("::", |l| l.sep);

    let mut entities: Vec<Entity> = Vec::with_capacity(raw.len());
    let mut qual_paths: Vec<String> = Vec::with_capacity(raw.len());
    let mut name_ranges: Vec<Option<(usize, usize)>> = Vec::with_capacity(raw.len());
    for r in raw {
        let (qual, qual_path, depth) = match r.parent {
            Some(p) => (
                format!("{}{sep}{}", qual_paths[p], r.named.name),
                format!("{}{sep}{}", qual_paths[p], r.named.qual),
                entities[p].depth + 1,
            ),
            None => (r.named.name.clone(), r.named.qual.clone(), 0),
        };
        let lo = tokens.partition_point(|t| t.start < r.start);
        let hi = tokens.partition_point(|t| t.start < r.end);
        let end_line = line_starts.partition_point(|&s| s < r.end).saturating_sub(1);
        let name_range = r.named.name_range;
        let mut code = DefaultHasher::new();
        let mut body = DefaultHasher::new();
        let mut ncode = 0;
        for t in &tokens[lo..hi] {
            if t.comment {
                continue;
            }
            ncode += 1;
            t.hash.hash(&mut code);
            let in_name = name_range.is_some_and(|(s, e)| t.start >= s && t.end <= e);
            if !in_name {
                t.hash.hash(&mut body);
            }
        }
        qual_paths.push(qual_path);
        entities.push(Entity {
            kind: r.kind,
            name: r.named.name,
            qual,
            start: r.start,
            end: r.end,
            start_line: r.start_line,
            end_line,
            toks: lo..hi,
            parent: r.parent,
            children: Vec::new(),
            depth,
            code_hash: code.finish(),
            body_hash: body.finish(),
            own_hash: 0,
            own_comment_hash: 0,
            own: Vec::new(),
            ncode,
        });
        let idx = entities.len() - 1;
        if let Some(p) = entities[idx].parent {
            entities[p].children.push(idx);
        }
        name_ranges.push(name_range);
    }

    // Own tokens & hashes (excluding nested entities).
    for i in 0..entities.len() {
        let child_ranges: Vec<Range<usize>> =
            entities[i].children.iter().map(|&c| entities[c].toks.clone()).collect();
        let mut own = Vec::new();
        let mut ci = 0;
        let mut t = entities[i].toks.start;
        while t < entities[i].toks.end {
            if ci < child_ranges.len() && t >= child_ranges[ci].start {
                t = t.max(child_ranges[ci].end);
                ci += 1;
                continue;
            }
            own.push(t);
            t += 1;
        }
        let mut code = DefaultHasher::new();
        let mut comm = DefaultHasher::new();
        for &t in &own {
            let tok = &tokens[t];
            if tok.comment {
                tok.hash.hash(&mut comm);
            } else if !name_ranges[i].is_some_and(|(s, e)| tok.start >= s && tok.end <= e) {
                tok.hash.hash(&mut code);
            }
        }
        let e = &mut entities[i];
        e.own_hash = code.finish();
        e.own_comment_hash = comm.finish();
        e.own = own;
    }

    // Residual tokens: outside every top-level entity.
    let mut top: Vec<Range<usize>> =
        entities.iter().filter(|e| e.parent.is_none()).map(|e| e.toks.clone()).collect();
    top.sort_by_key(|r| r.start);
    let mut residual = Vec::new();
    let mut ti = 0;
    let mut t = 0;
    while t < tokens.len() {
        if ti < top.len() && t >= top[ti].start {
            t = t.max(top[ti].end);
            ti += 1;
            continue;
        }
        residual.push(t);
        t += 1;
    }

    ParsedFile { path: path.to_string(), lang, src, tokens, entities, line_starts, residual }
}

#[cfg(test)]
mod leading_comment_tests {
    use super::parse_file;

    #[test]
    fn section_banner_is_not_part_of_the_next_function() {
        let src = "int x;\n\n/* ===== LOCAL FUNCTION DEFINITIONS ===== */\n/**\n * doc\n */\nint f(void)\n{\n    return 0;\n}\n";
        let f = parse_file("a.c", src.to_string());
        let e = f.entities.iter().find(|e| e.name == "f").unwrap();
        assert_eq!(e.start_line, 3, "starts at the doc comment, not the banner");
    }

    #[test]
    fn line_comment_runs_still_attach() {
        let src = "/// one\n/// two\nfn f() {}\n";
        let f = parse_file("a.rs", src.to_string());
        assert_eq!(f.entities[0].start_line, 0);
    }
}
