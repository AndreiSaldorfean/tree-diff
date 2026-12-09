//! Language registry: which tree-sitter grammar to use for a path, and which
//! syntax nodes count as "entities" (functions, types, ...) that we track.

use std::path::Path;
use tree_sitter::{Language, Node};

pub struct Lang {
    pub name: &'static str,
    pub exts: &'static [&'static str],
    pub language: fn() -> Language,
    /// (node kind, short label shown to the user)
    pub entities: &'static [(&'static str, &'static str)],
    /// Parent node kinds that should be folded into the entity's range when
    /// the entity is their only meaningful child (`export ...`, decorators,
    /// `const f = () => ...`).
    pub wrappers: &'static [&'static str],
    /// Sibling node kinds directly above an entity that belong to it
    /// (doc comments, attributes, annotations).
    pub leading: &'static [&'static str],
    /// Node kinds treated as a single token (string literals etc.).
    pub atomic: &'static [&'static str],
    /// Separator used for qualified names.
    pub sep: &'static str,
    /// tree-sitter highlight queries, most specific first (concatenated).
    pub highlights: &'static [&'static str],
}

fn rust() -> Language {
    tree_sitter_rust::LANGUAGE.into()
}
fn python() -> Language {
    tree_sitter_python::LANGUAGE.into()
}
fn javascript() -> Language {
    tree_sitter_javascript::LANGUAGE.into()
}
fn typescript() -> Language {
    tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
}
fn tsx() -> Language {
    tree_sitter_typescript::LANGUAGE_TSX.into()
}
fn go() -> Language {
    tree_sitter_go::LANGUAGE.into()
}
fn c() -> Language {
    tree_sitter_c::LANGUAGE.into()
}
fn java() -> Language {
    tree_sitter_java::LANGUAGE.into()
}

const JS_ENTITIES: &[(&str, &str)] = &[
    ("function_declaration", "function"),
    ("generator_function_declaration", "function"),
    ("class_declaration", "class"),
    ("abstract_class_declaration", "class"),
    ("method_definition", "method"),
    ("variable_declarator", "function"),
    ("interface_declaration", "interface"),
    ("type_alias_declaration", "type"),
    ("enum_declaration", "enum"),
    ("internal_module", "namespace"),
];
const JS_WRAPPERS: &[&str] = &["export_statement", "lexical_declaration", "variable_declaration"];
const JS_ATOMIC: &[&str] = &["string", "template_string", "regex"];

pub static LANGS: &[Lang] = &[
    Lang {
        name: "rust",
        exts: &["rs"],
        language: rust,
        entities: &[
            ("function_item", "fn"),
            ("function_signature_item", "fn"),
            ("struct_item", "struct"),
            ("enum_item", "enum"),
            ("union_item", "union"),
            ("trait_item", "trait"),
            ("impl_item", "impl"),
            ("mod_item", "mod"),
            ("macro_definition", "macro"),
            ("const_item", "const"),
            ("static_item", "static"),
            ("type_item", "type"),
        ],
        wrappers: &[],
        leading: &["attribute_item", "line_comment", "block_comment"],
        atomic: &["string_literal", "raw_string_literal", "char_literal"],
        sep: "::",
        highlights: &[tree_sitter_rust::HIGHLIGHTS_QUERY],
    },
    Lang {
        name: "python",
        exts: &["py", "pyi"],
        language: python,
        entities: &[("function_definition", "def"), ("class_definition", "class")],
        wrappers: &["decorated_definition"],
        leading: &["comment"],
        atomic: &["string"],
        sep: ".",
        highlights: &[tree_sitter_python::HIGHLIGHTS_QUERY],
    },
    Lang {
        name: "javascript",
        exts: &["js", "mjs", "cjs", "jsx"],
        language: javascript,
        entities: JS_ENTITIES,
        wrappers: JS_WRAPPERS,
        leading: &["comment"],
        atomic: JS_ATOMIC,
        sep: ".",
        highlights: &[tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY],
    },
    Lang {
        name: "typescript",
        exts: &["ts", "mts", "cts"],
        language: typescript,
        entities: JS_ENTITIES,
        wrappers: JS_WRAPPERS,
        leading: &["comment"],
        atomic: JS_ATOMIC,
        sep: ".",
        highlights: &[tree_sitter_typescript::HIGHLIGHTS_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY],
    },
    Lang {
        name: "tsx",
        exts: &["tsx"],
        language: tsx,
        entities: JS_ENTITIES,
        wrappers: JS_WRAPPERS,
        leading: &["comment"],
        atomic: JS_ATOMIC,
        sep: ".",
        highlights: &[tree_sitter_typescript::HIGHLIGHTS_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_javascript::JSX_HIGHLIGHT_QUERY],
    },
    Lang {
        name: "go",
        exts: &["go"],
        language: go,
        entities: &[
            ("function_declaration", "func"),
            ("method_declaration", "method"),
            ("type_spec", "type"),
        ],
        wrappers: &["type_declaration"],
        leading: &["comment"],
        atomic: &["interpreted_string_literal", "raw_string_literal", "rune_literal"],
        sep: ".",
        highlights: &[tree_sitter_go::HIGHLIGHTS_QUERY],
    },
    Lang {
        name: "c",
        exts: &["c", "h"],
        language: c,
        entities: &[
            ("function_definition", "function"),
            ("struct_specifier", "struct"),
            ("enum_specifier", "enum"),
            ("union_specifier", "union"),
            ("type_definition", "typedef"),
        ],
        wrappers: &[],
        leading: &["comment"],
        atomic: &["string_literal", "char_literal", "system_lib_string"],
        sep: "::",
        highlights: &[tree_sitter_c::HIGHLIGHT_QUERY],
    },
    Lang {
        name: "java",
        exts: &["java"],
        language: java,
        entities: &[
            ("class_declaration", "class"),
            ("interface_declaration", "interface"),
            ("enum_declaration", "enum"),
            ("record_declaration", "record"),
            ("method_declaration", "method"),
            ("constructor_declaration", "constructor"),
        ],
        wrappers: &[],
        leading: &["line_comment", "block_comment"],
        atomic: &["string_literal", "character_literal"],
        sep: ".",
        highlights: &[tree_sitter_java::HIGHLIGHTS_QUERY],
    },
];

pub fn for_path(path: &str) -> Option<&'static Lang> {
    let ext = Path::new(path).extension()?.to_str()?;
    LANGS.iter().find(|l| l.exts.contains(&ext))
}

impl Lang {
    pub fn entity_label(&self, kind: &str) -> Option<&'static str> {
        self.entities.iter().find(|(k, _)| *k == kind).map(|(_, l)| *l)
    }
}

/// Coarse family used to decide whether two entities may be matched with each
/// other (a free function that becomes a method is still "the same code").
pub fn family(label: &str) -> &str {
    match label {
        "fn" | "def" | "function" | "func" | "method" | "constructor" => "callable",
        "struct" | "class" | "record" | "union" => "type",
        other => other,
    }
}

pub struct Named {
    pub name: String,
    /// Segment used when qualifying children (`Foo` for `impl Display for Foo`).
    pub qual: String,
    /// Byte range of the identifier, excluded from the rename-insensitive hash.
    pub name_range: Option<(usize, usize)>,
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn simple(n: Node, src: &[u8]) -> Option<Named> {
    let name = n.utf8_text(src).ok()?.to_string();
    Some(Named {
        qual: name.clone(),
        name,
        name_range: Some((n.start_byte(), n.end_byte())),
    })
}

fn find_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    if node.kind() == kind {
        return Some(node);
    }
    let mut cur = node.walk();
    for child in node.named_children(&mut cur) {
        if let Some(found) = find_kind(child, kind) {
            return Some(found);
        }
    }
    None
}

fn c_declarator_ident(mut node: Node) -> Option<Node> {
    for _ in 0..16 {
        match node.kind() {
            "identifier" | "field_identifier" | "type_identifier" => return Some(node),
            _ => {
                node = node
                    .child_by_field_name("declarator")
                    .or_else(|| find_kind(node, "identifier"))?
            }
        }
    }
    None
}

/// Extract the display name of an entity node, or `None` if the node should
/// not be tracked (anonymous structs, plain variables, ...).
pub fn entity_name(lang: &Lang, node: Node, src: &[u8]) -> Option<Named> {
    let text = |n: Node| n.utf8_text(src).ok().map(squash);
    match (lang.name, node.kind()) {
        ("rust", "impl_item") => {
            let ty = text(node.child_by_field_name("type")?)?;
            Some(match node.child_by_field_name("trait").and_then(text) {
                Some(tr) => Named {
                    name: format!("{tr} for {ty}"),
                    qual: format!("<{ty} as {tr}>"),
                    name_range: None,
                },
                None => Named { name: ty.clone(), qual: ty, name_range: None },
            })
        }
        ("c", kind) => {
            if matches!(kind, "struct_specifier" | "enum_specifier" | "union_specifier")
                && node.child_by_field_name("body").is_none()
            {
                return None;
            }
            let n = node
                .child_by_field_name("name")
                .or_else(|| node.child_by_field_name("declarator").and_then(c_declarator_ident))?;
            simple(n, src)
        }
        ("go", "method_declaration") => {
            let mut named = simple(node.child_by_field_name("name")?, src)?;
            if let Some(recv) = node
                .child_by_field_name("receiver")
                .and_then(|r| find_kind(r, "type_identifier"))
                .and_then(text)
            {
                named.name = format!("{recv}.{}", named.name);
                named.qual = named.name.clone();
            }
            Some(named)
        }
        (_, "variable_declarator") => {
            let value = node.child_by_field_name("value")?;
            if !matches!(
                value.kind(),
                "arrow_function" | "function_expression" | "function" | "generator_function"
            ) {
                return None;
            }
            simple(node.child_by_field_name("name")?, src)
        }
        _ => simple(node.child_by_field_name("name")?, src),
    }
}

/// Map a highlight capture name (and the token text) to a short syntax class
/// used by the renderers. Mirrors how VS Code themes split scopes.
pub fn syntax_class(capture: &str, text: &str) -> &'static str {
    const CONTROL: &[&str] = &[
        "if", "else", "elif", "for", "while", "loop", "do", "return", "break", "continue", "match", "switch",
        "case", "default", "yield", "await", "try", "catch", "except", "finally", "throw", "raise", "goto",
        "with", "in", "select", "defer", "go", "fallthrough", "pass", "import", "from", "export", "use",
        "#include", "#define", "#if", "#ifdef", "#ifndef", "#else", "#elif", "#endif", "#pragma", "#undef",
    ];
    let is = |p: &str| capture == p || (capture.starts_with(p) && capture.as_bytes().get(p.len()) == Some(&b'.'));
    if is("comment") {
        "com"
    } else if is("string.escape") || is("escape") {
        "esc"
    } else if is("string") || is("character") {
        "str"
    } else if is("number") || is("float") || is("constant.numeric") {
        "num"
    } else if is("constant.builtin") || is("boolean") || is("variable.builtin") {
        "bi"
    } else if is("constant") {
        "const"
    } else if is("function.macro") || is("macro") {
        "mac"
    } else if is("function") || is("method") {
        "fn"
    } else if is("type") || is("constructor") || is("class") || is("interface") || is("module") || is("namespace") {
        "ty"
    } else if is("variable.parameter") || is("parameter") {
        "par"
    } else if is("variable.member") || is("property") || is("field") {
        "prop"
    } else if is("variable") {
        "var"
    } else if is("keyword") || is("conditional") || is("repeat") || is("exception") || is("include") {
        if CONTROL.contains(&text) || is("conditional") || is("repeat") || is("exception") { "ctl" } else { "kw" }
    } else if is("storage") || is("tag") {
        "kw"
    } else if is("operator") {
        "op"
    } else if is("punctuation") || is("delimiter") {
        "punc"
    } else if is("attribute") || is("decorator") {
        "attr"
    } else if is("label") {
        "lbl"
    } else {
        ""
    }
}

/// Fallback class from the node kind, for tokens no query pattern captured.
pub fn kind_class(kind: &str) -> &'static str {
    match kind {
        "identifier" => "var",
        "field_identifier" | "property_identifier" | "shorthand_property_identifier" => "prop",
        "type_identifier" | "primitive_type" | "predefined_type" | "builtin_type" | "sized_type_specifier" => "ty",
        "true" | "false" | "null" | "nil" | "None" | "True" | "False" | "undefined" | "self" | "this" => "bi",
        k if k.contains("comment") => "com",
        k if k.contains("string") || k.contains("char_literal") || k.contains("rune") => "str",
        k if k.contains("integer") || k.contains("float") || k.contains("number") || k == "int_literal" => "num",
        _ => "",
    }
}
