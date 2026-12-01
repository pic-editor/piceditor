//! The LSP data the App sees, and parsing it out of server JSON.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::text::{flatten_markup, strip_snippet};

/// A position in LSP coordinates: 0-based line and UTF-16 code unit column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

/// Replace `range` with `new_text`. A list of edits from one response refers
/// to the document as it was before any of them; apply them from last to first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextEdit {
    pub range: Range,
    pub new_text: String,
}

/// Diagnostic severity; ordered from most to least severe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
    Information,
    Hint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub range: Range,
    pub severity: Severity,
    pub message: String,
    /// E.g. `rustc`, `clippy`, `pyright`.
    pub source: Option<String>,
    pub code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub detail: Option<String>,
    /// LSP `CompletionItemKind` number; see [`CompletionItem::kind_name`].
    pub kind: Option<u32>,
    /// Text to match what the user typed against, when it differs from `label`.
    pub filter_text: Option<String>,
    /// Range to replace with `insert_text`. `None`: the server didn't say;
    /// replace the identifier prefix before the cursor.
    pub range: Option<Range>,
    /// Plain text to insert (snippets are already flattened).
    pub insert_text: String,
    /// Extra edits elsewhere in the document (e.g. an auto-import).
    pub additional_edits: Vec<TextEdit>,
}

impl CompletionItem {
    /// Short name of the item kind, for a completion list column.
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            Some(2) => "method",
            Some(3) => "fn",
            Some(4) => "ctor",
            Some(5) => "field",
            Some(6) => "var",
            Some(7) => "class",
            Some(8) => "interface",
            Some(9) => "module",
            Some(10) => "property",
            Some(11) => "unit",
            Some(12) => "value",
            Some(13) => "enum",
            Some(14) => "keyword",
            Some(15) => "snippet",
            Some(16) => "color",
            Some(17) => "file",
            Some(18) => "reference",
            Some(19) => "folder",
            Some(20) => "variant",
            Some(21) => "const",
            Some(22) => "struct",
            Some(23) => "event",
            Some(24) => "operator",
            Some(25) => "type",
            _ => "text",
        }
    }
}

#[derive(Deserialize)]
struct RawDiagnostic {
    range: Range,
    #[serde(default)]
    severity: Option<u8>,
    #[serde(default)]
    message: Value,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    code: Option<Value>,
}

pub(crate) fn parse_diagnostics(list: &Value) -> Vec<Diagnostic> {
    let Some(list) = list.as_array() else { return Vec::new() };
    list.iter()
        .filter_map(|d| serde_json::from_value::<RawDiagnostic>(d.clone()).ok())
        .map(|d| Diagnostic {
            range: d.range,
            severity: match d.severity {
                Some(2) => Severity::Warning,
                Some(3) => Severity::Information,
                Some(4) => Severity::Hint,
                _ => Severity::Error,
            },
            message: flatten_markup(&d.message),
            source: d.source,
            code: match d.code {
                Some(Value::String(s)) => Some(s),
                Some(Value::Number(n)) => Some(n.to_string()),
                _ => None,
            },
        })
        .collect()
}

/// Items of a `CompletionItem[] | CompletionList | null` result, in the
/// server's preferred order.
pub(crate) fn parse_completion(result: &Value) -> Vec<CompletionItem> {
    let items = match result {
        Value::Array(items) => items,
        Value::Object(list) => match list.get("items") {
            Some(Value::Array(items)) => items,
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    let mut parsed: Vec<(String, CompletionItem)> = items
        .iter()
        .filter_map(|item| {
            let parsed = parse_completion_item(item)?;
            let sort = item.get("sortText").and_then(Value::as_str).unwrap_or(parsed.label.as_str()).to_string();
            Some((sort, parsed))
        })
        .collect();
    parsed.sort_by(|a, b| a.0.cmp(&b.0));
    parsed.into_iter().map(|(_, item)| item).collect()
}

fn parse_completion_item(item: &Value) -> Option<CompletionItem> {
    let str_field = |name: &str| item.get(name).and_then(Value::as_str).map(str::to_string);
    let label = str_field("label")?;
    let (range, text) = match item.get("textEdit") {
        Some(edit) => {
            // TextEdit has `range`; InsertReplaceEdit has `insert` and `replace`.
            let range = edit.get("range").or_else(|| edit.get("insert"));
            let range = range.and_then(|r| serde_json::from_value::<Range>(r.clone()).ok());
            let text = edit.get("newText").and_then(Value::as_str).map(str::to_string);
            (range, text.unwrap_or_else(|| label.clone()))
        }
        None => (None, str_field("insertText").unwrap_or_else(|| label.clone())),
    };
    let snippet = item.get("insertTextFormat").and_then(Value::as_u64) == Some(2);
    Some(CompletionItem {
        detail: str_field("detail"),
        kind: item.get("kind").and_then(Value::as_u64).map(|k| k as u32),
        filter_text: str_field("filterText"),
        range,
        insert_text: if snippet { strip_snippet(&text) } else { text },
        additional_edits: parse_text_edits(item.get("additionalTextEdits").unwrap_or(&Value::Null)),
        label,
    })
}

/// Plain text of a `Hover | null` result; empty when there is nothing to show.
pub(crate) fn parse_hover(result: &Value) -> String {
    match result.get("contents") {
        Some(contents) => flatten_markup(contents),
        None => String::new(),
    }
}

/// `(uri, range)` pairs of a `Location | Location[] | LocationLink[] | null` result.
pub(crate) fn parse_locations(result: &Value) -> Vec<(String, Range)> {
    let one = |v: &Value| -> Option<(String, Range)> {
        let (uri, range) = match v.get("targetUri") {
            Some(uri) => (uri, v.get("targetSelectionRange").or_else(|| v.get("targetRange"))?),
            None => (v.get("uri")?, v.get("range")?),
        };
        Some((uri.as_str()?.to_string(), serde_json::from_value(range.clone()).ok()?))
    };
    match result {
        Value::Array(list) => list.iter().filter_map(one).collect(),
        Value::Object(_) => one(result).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// A `TextEdit[] | null` result.
pub(crate) fn parse_text_edits(result: &Value) -> Vec<TextEdit> {
    let Some(list) = result.as_array() else { return Vec::new() };
    list.iter().filter_map(|e| serde_json::from_value(e.clone()).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn range(l1: u32, c1: u32, l2: u32, c2: u32) -> Range {
        Range { start: Position { line: l1, character: c1 }, end: Position { line: l2, character: c2 } }
    }

    #[test]
    fn parses_diagnostics() {
        let d = parse_diagnostics(&json!([
            {"range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 5}},
             "severity": 2, "message": "unused", "source": "rustc", "code": 42},
            {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "message": "bad"},
            {"message": "no range is skipped"}
        ]));
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].range, range(1, 2, 1, 5));
        assert_eq!(d[0].severity, Severity::Warning);
        assert_eq!(d[0].source.as_deref(), Some("rustc"));
        assert_eq!(d[0].code.as_deref(), Some("42"));
        assert_eq!(d[1].severity, Severity::Error);
        assert_eq!(d[1].message, "bad");
    }

    #[test]
    fn parses_completion_edits() {
        let r = json!({"start": {"line": 0, "character": 1}, "end": {"line": 0, "character": 3}});
        let items = parse_completion(&json!({"isIncomplete": false, "items": [
            {"label": "c", "sortText": "3"},
            {"label": "b", "sortText": "2", "insertText": "b()", "kind": 3},
            {"label": "a", "sortText": "1", "textEdit": {"range": r, "newText": "alpha"}},
            {"label": "d", "sortText": "4", "textEdit": {"insert": r, "replace": r, "newText": "delta(${1:x})$0"},
             "insertTextFormat": 2, "additionalTextEdits": [{"range": r, "newText": "use d;\n"}]}
        ]}));
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["a", "b", "c", "d"]);
        assert_eq!(items[0].range, Some(range(0, 1, 0, 3)));
        assert_eq!(items[0].insert_text, "alpha");
        assert_eq!(items[1].range, None);
        assert_eq!(items[1].insert_text, "b()");
        assert_eq!(items[1].kind_name(), "fn");
        assert_eq!(items[2].insert_text, "c");
        assert_eq!(items[3].insert_text, "delta(x)");
        assert_eq!(items[3].range, Some(range(0, 1, 0, 3)));
        assert_eq!(items[3].additional_edits[0].new_text, "use d;\n");
        assert_eq!(parse_completion(&json!([{"label": "x"}]))[0].insert_text, "x");
        assert!(parse_completion(&Value::Null).is_empty());
    }

    #[test]
    fn parses_hover_variants() {
        assert_eq!(parse_hover(&json!({"contents": {"kind": "markdown", "value": "```rust\nfn f()\n```\n\nDoc"}})), "fn f()\n\nDoc");
        assert_eq!(parse_hover(&json!({"contents": {"kind": "plaintext", "value": "x: i32"}})), "x: i32");
        assert_eq!(parse_hover(&json!({"contents": ["a", {"language": "c", "value": "int x"}]})), "a\n\nint x");
        assert_eq!(parse_hover(&Value::Null), "");
    }

    #[test]
    fn parses_locations() {
        let r = json!({"start": {"line": 3, "character": 0}, "end": {"line": 3, "character": 4}});
        let full = json!({"start": {"line": 2, "character": 0}, "end": {"line": 5, "character": 1}});
        assert_eq!(parse_locations(&json!({"uri": "file:///a", "range": r})), vec![("file:///a".to_string(), range(3, 0, 3, 4))]);
        assert_eq!(
            parse_locations(&json!([{"targetUri": "file:///b", "targetRange": full, "targetSelectionRange": r}])),
            vec![("file:///b".to_string(), range(3, 0, 3, 4))]
        );
        assert!(parse_locations(&Value::Null).is_empty());
    }
}
