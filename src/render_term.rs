//! Terminal output.

use crate::engine::{window, Analysis};
use crate::model::*;
use crate::parse::ParsedFile;
use std::fmt::Write;

#[derive(Clone, Copy)]
pub struct TermOpts {
    pub color: bool,
    /// Print code diffs (otherwise only the summary).
    pub code: bool,
    pub context: usize,
    /// Max lines printed for an added/deleted entity body.
    pub max_lines: usize,
}

struct P(bool);
impl P {
    fn s(&self, code: &str, text: &str) -> String {
        if self.0 && !text.is_empty() {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }
}

const SECTIONS: &[(&str, &str, &str)] = &[
    ("moved", "Moved across files", "⇄"),
    ("moved-within", "Moved within file", "↕"),
    ("renamed", "Renamed", "✎"),
    ("modified", "Modified", "~"),
    ("comments", "Comments changed", "#"),
    ("formatting", "Formatting only", "≈"),
    ("added", "Added", "+"),
    ("deleted", "Deleted", "-"),
    ("toplevel", "Top-level code", "·"),
];

fn cat_color(cat: &str) -> &'static str {
    match cat {
        "moved" => "1;35",
        "moved-within" => "1;34",
        "renamed" => "1;33",
        "modified" => "1;33",
        "added" => "1;32",
        "deleted" => "1;31",
        _ => "1;37",
    }
}

fn span(l: &Loc) -> String {
    if l.start_line == l.end_line {
        format!("{}:{}", l.file, l.start_line)
    } else {
        format!("{}:{}-{}", l.file, l.start_line, l.end_line)
    }
}

/// One plain-text line describing a change (used for notes and history).
pub fn describe(ch: &Change) -> String {
    let name = ch.display_name();
    let mut extra: Vec<String> = ch
        .tags
        .iter()
        .filter(|t| **t != ch.category && !matches!(**t, "moved" | "moved-within" | "added" | "deleted"))
        .map(|t| t.to_string())
        .collect();
    if ch.tags.contains(&"modified") {
        if let Some(s) = ch.similarity {
            extra.push(format!("{:.0}% similar", s * 100.0));
        }
    }
    let extra = if extra.is_empty() { String::new() } else { format!(" ({})", extra.join(", ")) };
    let (o, n) = (ch.old.as_ref(), ch.new.as_ref());
    let base = match ch.category {
        "moved" => format!("moved {name}: {} → {}{extra}", span(o.unwrap()), span(n.unwrap())),
        "moved-within" => format!(
            "moved {name} within {}: line {} → {}{extra}",
            n.unwrap().file,
            o.unwrap().start_line,
            n.unwrap().start_line
        ),
        "renamed" => format!(
            "renamed {} {} → {} ({}){extra}",
            o.unwrap().kind,
            o.unwrap().qual,
            n.unwrap().name,
            span(n.unwrap())
        ),
        "modified" => format!("modified {name} ({}){extra}", span(n.unwrap())),
        "comments" => format!("comments changed in {name} ({})", span(n.unwrap())),
        "formatting" => format!("reformatted {name} ({})", span(n.unwrap())),
        "added" => format!("added {name} ({})", span(n.unwrap())),
        "deleted" => format!("deleted {name} ({})", span(o.unwrap())),
        "toplevel" => format!("top-level code changed in {}", n.or(o).unwrap().file),
        _ => format!("{name} unchanged"),
    };
    if ch.notes.is_empty() {
        base
    } else {
        format!("{base} — {}", ch.notes.join("; "))
    }
}

pub fn describe_fragment(f: &Fragment) -> String {
    let side = |l: &FragLoc| format!("{} ({}:{}-{})", l.context, l.file, l.start_line, l.end_line);
    format!("{}: {} → {} [{} tokens]", f.kind, side(&f.old), side(&f.new), f.tokens)
}

/// Summary lines for every user-visible change.
pub fn summary_lines(r: &Report) -> Vec<String> {
    let mut out = Vec::new();
    for (cat, _, _) in SECTIONS {
        for ch in sorted(r, cat) {
            out.push(describe(ch));
        }
    }
    out.extend(r.fragments.iter().map(describe_fragment));
    out
}

fn sorted<'a>(r: &'a Report, cat: &str) -> Vec<&'a Change> {
    let mut v: Vec<&Change> = r.changes.iter().filter(|c| c.category == cat && !c.nested).collect();
    v.sort_by(|a, b| {
        let k = |c: &Change| {
            let l = c.new.as_ref().or(c.old.as_ref()).unwrap();
            (l.file.clone(), l.start_line)
        };
        k(a).cmp(&k(b))
    });
    v
}

/// VS Code Dark+ foreground for a syntax class (24-bit terminals only).
fn syn_rgb(syn: &str) -> Option<(u8, u8, u8)> {
    Some(match syn {
        "kw" | "bi" => (0x56, 0x9c, 0xd6),
        "ctl" => (0xc5, 0x86, 0xc0),
        "fn" | "mac" => (0xdc, 0xdc, 0xaa),
        "ty" | "attr" => (0x4e, 0xc9, 0xb0),
        "str" => (0xce, 0x91, 0x78),
        "esc" => (0xd7, 0xba, 0x7d),
        "num" => (0xb5, 0xce, 0xa8),
        "com" => (0x6a, 0x99, 0x55),
        "var" | "par" | "prop" => (0x9c, 0xdc, 0xfe),
        "const" => (0x4f, 0xc1, 0xff),
        _ => return None,
    })
}

fn truecolor() -> bool {
    std::env::var("COLORTERM").is_ok_and(|v| v.contains("truecolor") || v.contains("24bit"))
}

fn render_line(out: &mut String, p: &P, f: &ParsedFile, cls: &[crate::engine::Cls], line: usize, sign: char) {
    let w = window(f, cls, line..line + 1);
    let mut s = String::new();
    if p.0 && truecolor() {
        // syntax-coloured foreground + delta-style backgrounds
        let (line_bg, tok_bg) = match sign {
            '-' => (Some((0x3a, 0x16, 0x1a)), (0x7a, 0x26, 0x2c)),
            '+' => (Some((0x14, 0x33, 0x1e)), (0x22, 0x6b, 0x35)),
            _ => (None, (0, 0, 0)),
        };
        for (text, c, syn) in &w.segs {
            let text = text.replace('\t', "    ");
            let mut codes = Vec::new();
            if let Some((r, g, b)) = syn_rgb(syn) {
                codes.push(format!("38;2;{r};{g};{b}"));
            } else if sign == ' ' {
                codes.push("38;2;212;212;212".into());
            }
            let bg = match *c {
                "mov" => Some((0x45, 0x2c, 0x78)),
                "eq" => line_bg,
                _ if sign == ' ' => None,
                _ => Some(tok_bg),
            };
            if let Some((r, g, b)) = bg {
                codes.push(format!("48;2;{r};{g};{b}"));
            }
            s.push_str(&if codes.is_empty() { text } else { format!("\x1b[{}m{text}\x1b[0m", codes.join(";")) });
        }
    } else {
        let (base, hl) = match sign {
            '-' => ("31", "1;38;5;224;48;5;52"),
            '+' => ("32", "1;38;5;194;48;5;22"),
            _ => ("2", "1"),
        };
        for (text, c, _) in &w.segs {
            let text = text.replace('\t', "    ");
            s.push_str(&match *c {
                "eq" => p.s(base, &text),
                "mov" => p.s("1;38;5;189;48;5;54", &text),
                _ => p.s(hl, &text),
            });
        }
    }
    let gutter = p.s(match sign { '-' => "31", '+' => "32", _ => "2" }, &format!("{:>5} {sign} ", line + 1));
    let _ = writeln!(out, "    {gutter}{s}");
}

fn unit_lines(a: &Analysis, r: Option<UnitRef>, old: bool) -> Option<std::ops::Range<usize>> {
    let r = r?;
    let f = if old { &a.old[r.file] } else { &a.new[r.file] };
    Some(match r.entity {
        Some(e) => f.entities[e].start_line..f.entities[e].end_line + 1,
        None => 0..f.line_count(),
    })
}

fn render_hunks(out: &mut String, a: &Analysis, ch: &Change, o: &TermOpts, p: &P) {
    let old = ch.old_ref.map(|r| (&a.old[r.file], &a.old_cls[r.file][..]));
    let new = ch.new_ref.map(|r| (&a.new[r.file], &a.new_cls[r.file][..]));
    let bounds = unit_lines(a, ch.new_ref, false).or_else(|| unit_lines(a, ch.old_ref, true)).unwrap_or(0..0);
    let ctx_side = new.or(old);
    let ctx_old = new.is_none();
    let mut printed_to: Option<usize> = None;
    let mut budget = o.max_lines;

    for h in &ch.hunks {
        let ctx_range = if ctx_old { &h.old } else { &h.new };
        let from = ctx_range.start.saturating_sub(o.context).max(bounds.start);
        let from = printed_to.map_or(from, |pt| from.max(pt));
        if let Some(pt) = printed_to {
            if from > pt {
                let _ = writeln!(out, "    {}", p.s("2", "      ⋯"));
            }
        } else if from > bounds.start {
            let _ = writeln!(out, "    {}", p.s("2", "      ⋯"));
        }
        if let Some((f, cls)) = ctx_side {
            for l in from..ctx_range.start {
                render_line(out, p, f, cls, l, ' ');
            }
        }
        let one_sided = h.old.is_empty() || h.new.is_empty();
        for (side, range, sign) in [(old, &h.old, '-'), (new, &h.new, '+')] {
            let Some((f, cls)) = side else { continue };
            for (k, l) in range.clone().enumerate() {
                if one_sided && k >= budget {
                    let _ = writeln!(out, "    {}", p.s("2", &format!("      … {} more lines", range.len() - k)));
                    break;
                }
                render_line(out, p, f, cls, l, sign);
            }
        }
        if one_sided {
            budget = budget.saturating_sub(h.old.len().max(h.new.len()));
        }
        printed_to = Some(ctx_range.end);
    }
    if let (Some(pt), Some((f, cls))) = (printed_to, ctx_side) {
        let to = (pt + o.context).min(bounds.end);
        for l in pt..to {
            render_line(out, p, f, cls, l, ' ');
        }
        if to < bounds.end {
            let _ = writeln!(out, "    {}", p.s("2", "      ⋯"));
        }
    }
}

/// Render a single change (header line, notes, code) on its own.
pub fn render_one(a: &Analysis, ch: &Change, o: &TermOpts) -> String {
    let icon = SECTIONS.iter().find(|s| s.0 == ch.category).map_or("·", |s| s.2);
    let mut out = String::new();
    render_change(&mut out, a, ch, icon, o, &P(o.color));
    out
}

fn render_change(out: &mut String, a: &Analysis, ch: &Change, icon: &str, o: &TermOpts, p: &P) {
    let cat = &ch.category;
    let mut line = format!("  {} {}", p.s(cat_color(cat), icon), p.s("1", &ch.display_name()));
    let (ol, nl) = (ch.old.as_ref(), ch.new.as_ref());
    let where_ = match *cat {
        "moved" => format!("{} → {}", span(ol.unwrap()), span(nl.unwrap())),
        "moved-within" => format!("{}: line {} → {}", nl.unwrap().file, ol.unwrap().start_line, nl.unwrap().start_line),
        "renamed" => format!("was {}  {}", ol.unwrap().name, span(nl.unwrap())),
        "deleted" => span(ol.unwrap()),
        "toplevel" => nl.or(ol).unwrap().file.clone(),
        _ => span(nl.unwrap()),
    };
    let _ = write!(line, "  {}", p.s("36", &where_));
    let extra: Vec<&str> = ch.tags.iter().copied().filter(|t| t != cat).collect();
    if !extra.is_empty() {
        let _ = write!(line, "  {}", p.s("33", &extra.join(", ")));
    }
    if ch.tags.contains(&"modified") && *cat != "modified" && *cat != "toplevel" {
        if let Some(s) = ch.similarity {
            let _ = write!(line, " {}", p.s("2", &format!("{:.0}% similar", s * 100.0)));
        }
    }
    let _ = writeln!(out, "{line}");
    for n in &ch.notes {
        let _ = writeln!(out, "      {}", p.s("35", &format!("↳ {n}")));
    }
    if o.code && !ch.hunks.is_empty() && !matches!(*cat, "formatting" | "unchanged") {
        render_hunks(out, a, ch, o, p);
    }
}

pub fn render(a: &Analysis, o: &TermOpts) -> String {
    let p = P(o.color);
    let r = &a.report;
    let mut out = String::new();

    let _ = writeln!(
        out,
        "{} {} {} {}",
        p.s("1", "tree-diff"),
        p.s("36", &r.old_label),
        p.s("2", "→"),
        p.s("36", &r.new_label)
    );
    let order = ["files", "moved", "moved-within", "renamed", "modified", "comments", "formatting", "added",
        "deleted", "toplevel", "extracted", "inlined", "moved-block"];
    let stats: Vec<String> =
        order.iter().filter_map(|k| r.stats.get(k).map(|v| format!("{v} {k}"))).collect();
    let _ = writeln!(out, "  {}\n", p.s("2", &stats.join(" · ")));

    if r.files.is_empty() {
        let _ = writeln!(out, "  no changes");
        return out;
    }
    let _ = writeln!(out, "{}", p.s("1;4", "Files"));
    for f in &r.files {
        let (letter, col) = match f.status {
            "added" => ("A", "32"),
            "deleted" => ("D", "31"),
            "renamed" => ("R", "35"),
            _ => ("M", "33"),
        };
        let path = match (&f.old_path, &f.new_path) {
            (Some(a), Some(b)) if a != b => format!("{a} → {b}"),
            (_, Some(b)) => b.clone(),
            (Some(a), None) => a.clone(),
            _ => String::new(),
        };
        let lang = f.language.unwrap_or("text");
        let _ = writeln!(out, "  {}  {path}  {}", p.s(col, letter), p.s("2", lang));
    }
    let _ = writeln!(out);

    for (cat, title, icon) in SECTIONS {
        let items = sorted(r, cat);
        if items.is_empty() {
            continue;
        }
        let _ = writeln!(out, "{} {}", p.s("1;4", title), p.s("2", &format!("({})", items.len())));
        for ch in items {
            render_change(&mut out, a, ch, icon, o, &p);
        }
        let _ = writeln!(out);
    }

    if !r.fragments.is_empty() {
        let _ = writeln!(out, "{} {}", p.s("1;4", "Moved code blocks"), p.s("2", &format!("({})", r.fragments.len())));
        for f in &r.fragments {
            let side = |l: &FragLoc| format!("{} {}", l.context, p.s("36", &format!("{}:{}-{}", l.file, l.start_line, l.end_line)));
            let _ = writeln!(
                out,
                "  {} {}  {} {} {}  {}",
                p.s("1;35", "↪"),
                p.s("1", f.kind),
                side(&f.old),
                p.s("2", "→"),
                side(&f.new),
                p.s("2", &format!("{} tokens, {:.0}%", f.tokens, f.similarity * 100.0))
            );
        }
        let _ = writeln!(out);
    }
    out
}
