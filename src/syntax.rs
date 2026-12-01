//! Syntax highlighting with tree-sitter: incremental parsing straight from the
//! piece table, and highlight queries evaluated only for the visible range.

use std::ops::Range;
use std::sync::OnceLock;

use streaming_iterator::StreamingIterator;
use tree_sitter::{InputEdit, Language as TsLanguage, Parser, Point, Query, QueryCursor, Tree};

use crate::document::{Document, TextChange};
use crate::language::Language;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HighlightKind {
    Keyword,
    String,
    Comment,
    Function,
    Type,
    Number,
    Constant,
    Variable,
    Property,
    Operator,
    Punctuation,
    Attribute,
    Tag,
    Escape,
    Namespace,
    Label,
    Heading,
    Emphasis,
    Link,
}

/// Maps a capture name like `keyword.function` or `markup.heading.1` to a kind.
fn kind_for_capture(name: &str) -> Option<HighlightKind> {
    use HighlightKind::*;
    let first = name.split('.').next().unwrap_or(name);
    Some(match first {
        "keyword" | "conditional" | "repeat" | "include" | "exception" | "storageclass" | "preproc" | "define" => Keyword,
        "string" | "character" => {
            if name.contains("escape") {
                Escape
            } else if name.contains("special.url") || name.contains("special.path") {
                Link
            } else {
                String
            }
        }
        "escape" => Escape,
        "comment" => Comment,
        "function" | "method" | "constructor" => Function,
        "type" | "structure" => Type,
        "number" | "float" => Number,
        "boolean" | "constant" => Constant,
        "variable" | "parameter" => {
            if name.contains("builtin") {
                Constant
            } else {
                Variable
            }
        }
        "property" | "field" => Property,
        "operator" => Operator,
        "punctuation" | "delimiter" => Punctuation,
        "attribute" | "annotation" | "decorator" => Attribute,
        "tag" => Tag,
        "namespace" | "module" => Namespace,
        "label" => Label,
        "embedded" => return None,
        "markup" | "text" => {
            let rest = name.split('.').nth(1).unwrap_or("");
            match rest {
                "heading" | "title" => Heading,
                "strong" | "emphasis" | "italic" | "bold" | "strikethrough" => Emphasis,
                "link" | "uri" | "reference" => Link,
                "raw" | "literal" => String,
                "quote" => Comment,
                "list" => Punctuation,
                _ => return None,
            }
        }
        _ => return None,
    })
}

struct LangDef {
    language: TsLanguage,
    query: Query,
    kinds: Vec<Option<HighlightKind>>,
}

fn grammar(lang: Language) -> Option<(TsLanguage, String)> {
    use Language as L;
    let (language, query): (TsLanguage, String) = match lang {
        L::Rust => (tree_sitter_rust::LANGUAGE.into(), tree_sitter_rust::HIGHLIGHTS_QUERY.into()),
        L::C => (tree_sitter_c::LANGUAGE.into(), tree_sitter_c::HIGHLIGHT_QUERY.into()),
        // C++ highlights extend C's.
        L::Cpp => (tree_sitter_cpp::LANGUAGE.into(), format!("{}\n{}", tree_sitter_cpp::HIGHLIGHT_QUERY, tree_sitter_c::HIGHLIGHT_QUERY)),
        L::Go => (tree_sitter_go::LANGUAGE.into(), tree_sitter_go::HIGHLIGHTS_QUERY.into()),
        L::Python => (tree_sitter_python::LANGUAGE.into(), tree_sitter_python::HIGHLIGHTS_QUERY.into()),
        L::JavaScript => (
            tree_sitter_javascript::LANGUAGE.into(),
            format!("{}\n{}", tree_sitter_javascript::JSX_HIGHLIGHT_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY),
        ),
        // TypeScript highlights extend JavaScript's.
        L::TypeScript => (
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            format!("{}\n{}", tree_sitter_typescript::HIGHLIGHTS_QUERY, tree_sitter_javascript::HIGHLIGHT_QUERY),
        ),
        L::Tsx => (
            tree_sitter_typescript::LANGUAGE_TSX.into(),
            format!(
                "{}\n{}\n{}",
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                tree_sitter_javascript::HIGHLIGHT_QUERY
            ),
        ),
        L::Java => (tree_sitter_java::LANGUAGE.into(), tree_sitter_java::HIGHLIGHTS_QUERY.into()),
        L::CSharp => (tree_sitter_c_sharp::LANGUAGE.into(), tree_sitter_c_sharp::HIGHLIGHTS_QUERY.into()),
        L::Ruby => (tree_sitter_ruby::LANGUAGE.into(), tree_sitter_ruby::HIGHLIGHTS_QUERY.into()),
        L::Php => (tree_sitter_php::LANGUAGE_PHP.into(), tree_sitter_php::HIGHLIGHTS_QUERY.into()),
        L::Bash => (tree_sitter_bash::LANGUAGE.into(), tree_sitter_bash::HIGHLIGHT_QUERY.into()),
        L::Html => (tree_sitter_html::LANGUAGE.into(), tree_sitter_html::HIGHLIGHTS_QUERY.into()),
        L::Css => (tree_sitter_css::LANGUAGE.into(), tree_sitter_css::HIGHLIGHTS_QUERY.into()),
        L::Json => (tree_sitter_json::LANGUAGE.into(), tree_sitter_json::HIGHLIGHTS_QUERY.into()),
        L::Yaml => (tree_sitter_yaml::LANGUAGE.into(), tree_sitter_yaml::HIGHLIGHTS_QUERY.into()),
        L::Toml => (tree_sitter_toml_ng::LANGUAGE.into(), tree_sitter_toml_ng::HIGHLIGHTS_QUERY.into()),
        L::Markdown => (tree_sitter_md::LANGUAGE.into(), tree_sitter_md::HIGHLIGHT_QUERY_BLOCK.into()),
        L::Sql => (tree_sitter_sequel::LANGUAGE.into(), tree_sitter_sequel::HIGHLIGHTS_QUERY.into()),
        L::Lua => (tree_sitter_lua::LANGUAGE.into(), tree_sitter_lua::HIGHLIGHTS_QUERY.into()),
    };
    Some((language, query))
}

type DefCache = std::sync::Mutex<std::collections::HashMap<Language, Option<&'static LangDef>>>;

fn cache() -> &'static DefCache {
    static DEFS: OnceLock<DefCache> = OnceLock::new();
    DEFS.get_or_init(Default::default)
}

/// Compiled grammars and queries, built once per language on first use.
/// Compilation happens outside the lock so a background warm-up never blocks
/// the UI thread.
fn lang_def(lang: Language) -> Option<&'static LangDef> {
    if let Some(def) = cache().lock().unwrap().get(&lang) {
        return *def;
    }
    let def = (|| {
        let (language, source) = grammar(lang)?;
        let query = Query::new(&language, &source).ok()?;
        let kinds = query.capture_names().iter().map(|n| kind_for_capture(n)).collect();
        Some(&*Box::leak(Box::new(LangDef { language, query, kinds })))
    })();
    *cache().lock().unwrap().entry(lang).or_insert(def)
}

/// Whether `lang`'s grammar is already compiled (so `Syntax::new` is instant).
pub fn is_ready(lang: Language) -> bool {
    cache().lock().unwrap().contains_key(&lang)
}

/// Compiles `lang`'s grammar and query (call from a background thread).
pub fn warm(lang: Language) {
    lang_def(lang);
}

/// Why a language has no highlighting (for diagnostics/tests).
#[cfg(test)]
fn query_error(lang: Language) -> Option<String> {
    let (language, source) = grammar(lang)?;
    Query::new(&language, &source).err().map(|e| format!("{e}"))
}

pub struct Syntax {
    def: &'static LangDef,
    parser: Parser,
    tree: Option<Tree>,
}

fn point(p: crate::document::LinePos) -> Point {
    Point { row: p.line, column: p.col }
}

impl Syntax {
    /// None when the language isn't supported.
    pub fn new(language: Language) -> Option<Syntax> {
        let def = lang_def(language)?;
        let mut parser = Parser::new();
        parser.set_language(&def.language).ok()?;
        Some(Syntax { def, parser, tree: None })
    }

    /// Full (re)parse of the Document.
    pub fn parse(&mut self, doc: &Document) {
        self.tree = None;
        self.update(doc);
    }

    /// Applies one change to the old tree; call [`update`](Self::update) after a batch.
    pub fn edit(&mut self, change: &TextChange) {
        if let Some(tree) = &mut self.tree {
            tree.edit(&InputEdit {
                start_byte: change.start,
                old_end_byte: change.old_end,
                new_end_byte: change.new_end,
                start_position: point(change.start_pos),
                old_end_position: point(change.old_end_pos),
                new_end_position: point(change.new_end_pos),
            });
        }
    }

    /// Incremental reparse after `edit` calls. Reads text straight from the
    /// piece table, chunk by chunk.
    pub fn update(&mut self, doc: &Document) {
        let mut read = |byte: usize, _: Point| doc.chunk_at(byte);
        self.tree = self.parser.parse_with_options(&mut read, self.tree.as_ref(), None);
    }

    /// Highlight spans intersecting `range`, sorted and non-overlapping. When
    /// captures nest, the innermost wins; for the same node, the first pattern wins.
    pub fn highlights(&self, doc: &Document, range: Range<usize>) -> Vec<(Range<usize>, HighlightKind)> {
        let Some(tree) = &self.tree else { return Vec::new() };
        if range.is_empty() {
            return Vec::new();
        }
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(range.clone());
        cursor.set_match_limit(256);
        let text = |node: tree_sitter::Node| std::iter::once(doc.slice(node.byte_range()));
        let mut captures = cursor.captures(&self.def.query, tree.root_node(), text);

        let mut found: Vec<(Range<usize>, usize, HighlightKind)> = Vec::new();
        while let Some((m, idx)) = captures.next() {
            let cap = m.captures()[*idx];
            if let Some(kind) = self.def.kinds[cap.index as usize] {
                let r = cap.node.byte_range();
                let r = r.start.max(range.start)..r.end.min(range.end);
                if !r.is_empty() {
                    found.push((r, m.pattern_index, kind));
                }
            }
        }
        // Paint widest first (and later patterns first), so inner nodes and
        // earlier patterns end up on top.
        found.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(b.1.cmp(&a.1)));
        let mut paint: Vec<Option<HighlightKind>> = vec![None; range.len()];
        for (r, _, kind) in &found {
            for slot in &mut paint[r.start - range.start..r.end - range.start] {
                *slot = Some(*kind);
            }
        }
        let mut spans: Vec<(Range<usize>, HighlightKind)> = Vec::new();
        for (i, k) in paint.into_iter().enumerate() {
            let Some(k) = k else { continue };
            let pos = range.start + i;
            match spans.last_mut() {
                Some((r, last)) if *last == k && r.end == pos => r.end += 1,
                _ => spans.push((pos..pos + 1, k)),
            }
        }
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HighlightKind::{Comment, Escape, Heading, Keyword, Tag};

    fn kinds(lang: Language, src: &str) -> Vec<(String, HighlightKind)> {
        let doc = Document::from_bytes(None, src.as_bytes().to_vec());
        let mut s = Syntax::new(lang).unwrap_or_else(|| panic!("{lang:?}: {:?}", query_error(lang)));
        s.parse(&doc);
        s.highlights(&doc, 0..doc.len()).into_iter().map(|(r, k)| (String::from_utf8_lossy(&doc.slice(r)).into_owned(), k)).collect()
    }

    fn has(lang: Language, src: &str, want: HighlightKind) {
        let k = kinds(lang, src);
        assert!(k.iter().any(|(_, kind)| *kind == want), "{lang:?}: no {want:?} in {k:?}");
    }

    #[test]
    fn every_language_compiles_and_highlights() {
        use Language as L;
        let samples: &[(L, &str, HighlightKind)] = &[
            (L::Rust, "fn main() { let x = \"hi\"; } // c", Keyword),
            (L::C, "int main(void) { return 0; } /* c */", Comment),
            (L::Cpp, "class A { public: int x; }; // c", Keyword),
            (L::Go, "package main\nfunc main() { s := \"x\" }", Keyword),
            (L::Python, "def f():\n    return 'x'  # c", Keyword),
            (L::JavaScript, "function f() { return `x`; } // c", Keyword),
            (L::TypeScript, "interface A { x: number }\nconst a: A = { x: 1 };", Keyword),
            (L::Tsx, "const A = () => <div className=\"x\">hi</div>;", Keyword),
            (L::Java, "class A { void f() { String s = \"x\"; } }", Keyword),
            (L::CSharp, "class A { void F() { var s = \"x\"; } }", Keyword),
            (L::Ruby, "def f\n  'x'\nend # c", Keyword),
            (L::Php, "<?php function f() { return 'x'; } ?>", Keyword),
            (L::Bash, "if [ -f x ]; then echo \"hi\"; fi # c", Keyword),
            (L::Html, "<div class=\"x\">hi</div><!-- c -->", Tag),
            (L::Css, "a { color: red; } /* c */", Comment),
            (L::Json, "{\"a\": [1, true, null]}", HighlightKind::String),
            (L::Yaml, "a: 'x'\nb: 1 # c", Comment),
            (L::Toml, "[a]\nb = \"x\" # c", Comment),
            (L::Markdown, "# Title\n\nsome text\n", Heading),
            (L::Sql, "SELECT a FROM t WHERE b = 'x';", Keyword),
            (L::Lua, "local function f() return 'x' end -- c", Keyword),
        ];
        assert_eq!(samples.len(), Language::ALL.len());
        for (lang, src, want) in samples {
            has(*lang, src, *want);
        }
    }

    #[test]
    fn spans_are_sorted_and_disjoint() {
        let k = Syntax::new(Language::Rust).unwrap();
        let doc = Document::from_bytes(None, b"fn f() -> u8 { \"a\\nb\".len() as u8 }".to_vec());
        let mut k = k;
        k.parse(&doc);
        let spans = k.highlights(&doc, 0..doc.len());
        for w in spans.windows(2) {
            assert!(w[0].0.end <= w[1].0.start);
        }
        // The escape inside the string beats the string itself.
        let esc = spans.iter().find(|(_, kind)| *kind == Escape).expect("escape highlighted");
        assert_eq!(doc.slice(esc.0.clone()), b"\\n");
    }

    #[test]
    fn incremental_matches_fresh_parse() {
        let mut doc = Document::from_bytes(None, b"fn main() {\n    let a = 1;\n}\n".to_vec());
        let mut s = Syntax::new(Language::Rust).unwrap();
        s.parse(&doc);
        doc.insert(16, b"mut ", 16);
        doc.insert(0, b"// header\n", 0);
        doc.delete(13..15, 13);
        doc.insert(doc.len(), b"struct S { x: String }\n", 0);
        for c in doc.take_changes() {
            s.edit(&c);
        }
        s.update(&doc);
        let mut fresh = Syntax::new(Language::Rust).unwrap();
        fresh.parse(&doc);
        assert_eq!(s.highlights(&doc, 0..doc.len()), fresh.highlights(&doc, 0..doc.len()));
    }

    #[test]
    fn range_queries_clip_to_range() {
        let doc = Document::from_bytes(None, b"// a long comment here\nfn x() {}".to_vec());
        let mut s = Syntax::new(Language::Rust).unwrap();
        s.parse(&doc);
        let spans = s.highlights(&doc, 5..10);
        assert_eq!(spans, vec![(5..10, Comment)]);
    }

    /// `cargo test --release -- --ignored --nocapture syntax_timing`
    #[test]
    #[ignore]
    fn syntax_timing() {
        let mut src = String::new();
        while src.len() < 1 << 20 {
            src.push_str("/// Docs.\npub fn item(a: u32, b: &str) -> Result<String, Error> {\n    let s = format!(\"{a}-{b}\");\n    if a > 10 { return Ok(s); }\n    Err(Error::new(\"x\"))\n}\n\n");
        }
        let mut doc = Document::from_bytes(None, src.into_bytes());
        let mut s = Syntax::new(Language::Rust).unwrap();
        let t = std::time::Instant::now();
        s.parse(&doc);
        let full = t.elapsed();
        let mid = doc.len() / 2;
        doc.insert(mid, b"x", mid);
        let t = std::time::Instant::now();
        for c in doc.take_changes() {
            s.edit(&c);
        }
        s.update(&doc);
        let incr = t.elapsed();
        let start = doc.line_start(doc.line_of(mid));
        let end = doc.line_start((doc.line_of(mid) + 60).min(doc.line_count() - 1));
        let t = std::time::Instant::now();
        let n = s.highlights(&doc, start..end).len();
        eprintln!("1 MB Rust: full parse {full:?}, incremental {incr:?}, screen highlights {:?} ({n} spans)", t.elapsed());
    }
}
