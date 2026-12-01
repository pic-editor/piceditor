//! Text conversions: byte offsets <-> LSP positions (UTF-16 code units),
//! incremental change events, snippet and markup flattening.

use serde_json::{Value, json};

use super::types::{Position, Range};
use crate::document::{Document, TextChange};

/// Byte length and UTF-16 length of the character starting with `lead`.
/// Invalid bytes count as one unit each so conversions never get stuck.
fn char_len(lead: u8) -> (usize, u32) {
    match lead {
        0x00..=0x7F => (1, 1),
        0xC0..=0xDF => (2, 1),
        0xE0..=0xEF => (3, 1),
        0xF0..=0xF7 => (4, 2),
        _ => (1, 1),
    }
}

/// Number of UTF-16 code units in `bytes`.
pub(crate) fn utf16_len(bytes: &[u8]) -> u32 {
    let mut i = 0;
    let mut units = 0;
    while i < bytes.len() {
        let (n, u) = char_len(bytes[i]);
        i += n;
        units += u;
    }
    units
}

/// Byte offset within `line` of UTF-16 column `units`. A column past the end
/// clamps to the end; one inside a surrogate pair snaps to the character start.
fn utf16_to_byte_col(line: &[u8], units: u32) -> usize {
    let mut i = 0;
    let mut acc = 0;
    while i < line.len() {
        let (n, u) = char_len(line[i]);
        if acc + u > units {
            break;
        }
        acc += u;
        i = (i + n).min(line.len());
    }
    i
}

/// Byte offset of an LSP position in `doc`. Positions past the end of a line
/// clamp to its end (before the line terminator), past the last line to the
/// end of the document.
pub fn position_to_byte(doc: &Document, pos: Position) -> usize {
    let line = pos.line as usize;
    if line >= doc.line_count() {
        return doc.len();
    }
    let start = doc.line_start(line);
    let content = doc.slice(start..doc.content_end(line));
    start + utf16_to_byte_col(&content, pos.character)
}

/// LSP position of byte offset `byte` in `doc` (clamped to the document; an
/// offset inside a `\r\n` maps to the end of the line's content).
pub fn byte_to_position(doc: &Document, byte: usize) -> Position {
    let byte = byte.min(doc.len());
    let line = doc.line_of(byte);
    let start = doc.line_start(line);
    let end = byte.min(doc.content_end(line)).max(start);
    Position { line: line as u32, character: utf16_len(&doc.slice(start..end)) }
}

/// `TextDocumentContentChangeEvent` for `change`, which must be the only change
/// since the server last saw the document (so its start is still valid in `doc`).
pub(crate) fn change_event(doc: &Document, change: &TextChange) -> Value {
    let line_start = change.start - change.start_pos.col;
    let line = change.start_pos.line as u32;
    let character = utf16_len(&doc.slice(line_start..change.start));
    let start = Position { line, character };
    let end = match memchr::memrchr(b'\n', &change.removed) {
        None => Position { line, character: character + utf16_len(&change.removed) },
        Some(last) => {
            Position { line: line + bytecount::count(&change.removed, b'\n') as u32, character: utf16_len(&change.removed[last + 1..]) }
        }
    };
    json!({"range": Range { start, end }, "text": String::from_utf8_lossy(&change.inserted)})
}

/// Plain text of a snippet: `$1`/`$0`/`${1}` vanish, `${1:foo}` becomes `foo`,
/// `${1|a,b|}` becomes `a`, variables become their default (or nothing).
pub(crate) fn strip_snippet(snippet: &str) -> String {
    let chars: Vec<char> = snippet.chars().collect();
    let mut out = String::with_capacity(snippet.len());
    let mut i = 0;
    snippet_text(&chars, &mut i, &mut out, false);
    out
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Copies text up to the end, or up to an unmatched `}` when `nested`.
fn snippet_text(c: &[char], i: &mut usize, out: &mut String, nested: bool) {
    while *i < c.len() {
        match c[*i] {
            '\\' if *i + 1 < c.len() && matches!(c[*i + 1], '$' | '}' | '\\') => {
                out.push(c[*i + 1]);
                *i += 2;
            }
            '}' if nested => return,
            '$' => {
                *i += 1;
                snippet_dollar(c, i, out);
            }
            ch => {
                out.push(ch);
                *i += 1;
            }
        }
    }
}

/// Handles what follows a `$`.
fn snippet_dollar(c: &[char], i: &mut usize, out: &mut String) {
    let skip_name = |i: &mut usize| {
        while *i < c.len() && is_name_char(c[*i]) {
            *i += 1;
        }
    };
    match c.get(*i) {
        Some(&ch) if is_name_char(ch) => skip_name(i),
        Some(&'{') => {
            *i += 1;
            skip_name(i);
            match c.get(*i) {
                Some(&':') => {
                    *i += 1;
                    snippet_text(c, i, out, true);
                    if c.get(*i) == Some(&'}') {
                        *i += 1;
                    }
                }
                Some(&'|') => {
                    *i += 1;
                    let mut first = true;
                    while *i < c.len() {
                        match c[*i] {
                            '\\' if *i + 1 < c.len() => {
                                if first {
                                    out.push(c[*i + 1]);
                                }
                                *i += 2;
                                continue;
                            }
                            '|' => {
                                *i += 1;
                                if c.get(*i) == Some(&'}') {
                                    *i += 1;
                                }
                                break;
                            }
                            ',' => first = false,
                            ch if first => out.push(ch),
                            _ => {}
                        }
                        *i += 1;
                    }
                }
                Some(&'}') => *i += 1,
                // `${var/regex/format/}` and anything unexpected: skip to the `}`.
                _ => {
                    while *i < c.len() && c[*i] != '}' {
                        *i += if c[*i] == '\\' { 2 } else { 1 };
                    }
                    *i = (*i + 1).min(c.len());
                }
            }
        }
        _ => out.push('$'),
    }
}

/// Plain text of hover-style content: `MarkupContent`, `MarkedString` or a
/// list of those. Markdown code fences are dropped; parts are separated by a
/// blank line.
pub(crate) fn flatten_markup(content: &Value) -> String {
    match content {
        Value::String(s) => strip_fences(s),
        Value::Array(parts) => {
            let parts: Vec<String> = parts.iter().map(flatten_markup).filter(|p| !p.is_empty()).collect();
            parts.join("\n\n")
        }
        Value::Object(o) => {
            let value = o.get("value").and_then(Value::as_str).unwrap_or("");
            match o.get("kind").and_then(Value::as_str) {
                Some("plaintext") => value.trim().to_string(),
                Some(_) => strip_fences(value),
                // MarkedString `{language, value}` is code already.
                None => value.trim().to_string(),
            }
        }
        _ => String::new(),
    }
}

fn strip_fences(markdown: &str) -> String {
    let lines: Vec<&str> = markdown.lines().filter(|l| !l.trim_start().starts_with("```")).collect();
    lines.join("\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn doc(text: &str) -> Document {
        Document::from_bytes(Some(PathBuf::from("/tmp/t.rs")), text.as_bytes().to_vec())
    }

    fn p(line: u32, character: u32) -> Position {
        Position { line, character }
    }

    #[test]
    fn utf16_lengths() {
        assert_eq!(utf16_len(b"abc"), 3);
        assert_eq!(utf16_len("é".as_bytes()), 1);
        assert_eq!(utf16_len("漢".as_bytes()), 1);
        assert_eq!(utf16_len("😀".as_bytes()), 2);
        assert_eq!(utf16_len(b"\xffa"), 2);
    }

    #[test]
    fn byte_to_position_handles_multibyte_and_crlf() {
        // a=0 é=1..3 漢=3..6 😀=6..10 b=10 \r=11 \n=12 x=13 y z, len 16
        let d = doc("aé漢😀b\r\nxyz");
        assert_eq!(byte_to_position(&d, 0), p(0, 0));
        assert_eq!(byte_to_position(&d, 1), p(0, 1));
        assert_eq!(byte_to_position(&d, 3), p(0, 2));
        assert_eq!(byte_to_position(&d, 6), p(0, 3));
        assert_eq!(byte_to_position(&d, 10), p(0, 5));
        assert_eq!(byte_to_position(&d, 11), p(0, 6));
        assert_eq!(byte_to_position(&d, 12), p(0, 6));
        assert_eq!(byte_to_position(&d, 13), p(1, 0));
        assert_eq!(byte_to_position(&d, 16), p(1, 3));
        assert_eq!(byte_to_position(&d, 99), p(1, 3));
    }

    #[test]
    fn position_to_byte_handles_multibyte_and_crlf() {
        let d = doc("aé漢😀b\r\nxyz");
        assert_eq!(position_to_byte(&d, p(0, 0)), 0);
        assert_eq!(position_to_byte(&d, p(0, 1)), 1);
        assert_eq!(position_to_byte(&d, p(0, 2)), 3);
        assert_eq!(position_to_byte(&d, p(0, 3)), 6);
        // Inside the emoji's surrogate pair: snap to its start.
        assert_eq!(position_to_byte(&d, p(0, 4)), 6);
        assert_eq!(position_to_byte(&d, p(0, 5)), 10);
        assert_eq!(position_to_byte(&d, p(0, 6)), 11);
        assert_eq!(position_to_byte(&d, p(0, 99)), 11);
        assert_eq!(position_to_byte(&d, p(1, 1)), 14);
        assert_eq!(position_to_byte(&d, p(1, 99)), 16);
        assert_eq!(position_to_byte(&d, p(5, 0)), 16);
    }

    #[test]
    fn conversions_round_trip_on_lf_text() {
        let d = doc("héllo\n漢字 😀!\n\nend");
        for byte in [0, 1, 3, 5, 6, 7, 10, 13, 14, 18, 19, 20, 21, 24] {
            assert_eq!(position_to_byte(&d, byte_to_position(&d, byte)), byte, "byte {byte}");
        }
    }

    fn single_change(d: &mut Document) -> Value {
        let changes = d.take_changes();
        assert_eq!(changes.len(), 1);
        change_event(d, &changes[0])
    }

    #[test]
    fn incremental_events_use_utf16_and_old_end() {
        // a=0 😀=1..5 b=5 \r=6 \n=7 c=8
        let mut d = doc("a😀b\r\nc");
        d.delete(5..8, 0);
        assert_eq!(
            single_change(&mut d),
            json!({"range": {"start": {"line": 0, "character": 3}, "end": {"line": 1, "character": 0}}, "text": ""})
        );
        // Now "a😀c"; insert at the end.
        d.insert(6, "\n漢".as_bytes(), 0);
        assert_eq!(
            single_change(&mut d),
            json!({"range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 4}}, "text": "\n漢"})
        );
        // Now "a😀c\n漢"; replace "漢" on line 1.
        d.delete(7..10, 0);
        assert_eq!(
            single_change(&mut d),
            json!({"range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 1}}, "text": ""})
        );
    }

    #[test]
    fn incremental_delete_within_line() {
        // x=0 \n=1 é=2..4 漢=4..7 😀=7..11 z=11
        let mut d = doc("x\né漢😀z");
        d.delete(4..11, 0);
        assert_eq!(
            single_change(&mut d),
            json!({"range": {"start": {"line": 1, "character": 1}, "end": {"line": 1, "character": 4}}, "text": ""})
        );
        d.insert(4, "é".as_bytes(), 0);
        assert_eq!(
            single_change(&mut d),
            json!({"range": {"start": {"line": 1, "character": 1}, "end": {"line": 1, "character": 1}}, "text": "é"})
        );
        assert_eq!(d.text_bytes(), "x\nééz".as_bytes());
    }

    #[test]
    fn strips_snippets() {
        assert_eq!(strip_snippet("foo(${1:x}, $2)$0"), "foo(x, )");
        assert_eq!(strip_snippet("${1|a,b,c|} end"), "a end");
        assert_eq!(strip_snippet("\\$x \\} y"), "$x } y");
        assert_eq!(strip_snippet("${1:a${2:b}c}d"), "abcd");
        assert_eq!(strip_snippet("${TM_FILENAME} ${HOME:~} $"), " ~ $");
        assert_eq!(strip_snippet("${1/(.*)/$1/g}x"), "x");
        assert_eq!(strip_snippet("plain"), "plain");
    }
}
