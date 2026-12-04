//! Editing state for one Document: cursor, selection, scrolling and soft wrap,
//! plus the editing keys (typing and navigation). Commands bound in the keymap
//! (save, clipboard, find...) are dispatched by the App.

use std::ops::Range;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthChar;

use crate::document::{Document, Indent};
use crate::language::CommentSyntax;

static TAB_WIDTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(4);

/// Display width of a tab character (from the config).
pub fn tab_width() -> usize {
    TAB_WIDTH.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_tab_width(w: usize) {
    TAB_WIDTH.store(w.clamp(1, 16), std::sync::atomic::Ordering::Relaxed);
}
const MULTI_CLICK: Duration = Duration::from_millis(400);

/// One display cell's worth of a line: its byte offset, the char shown, and the
/// number of source bytes it covers. Invalid UTF-8 bytes become U+FFFD.
pub fn cells(line: &[u8]) -> impl Iterator<Item = (usize, char, usize)> + '_ {
    let mut offset = 0;
    line.utf8_chunks().flat_map(move |chunk| {
        let start = offset;
        offset += chunk.valid().len() + chunk.invalid().len();
        let valid = chunk.valid().char_indices().map(move |(i, c)| (start + i, c, c.len_utf8()));
        let invalid_at = start + chunk.valid().len();
        let invalid = (0..chunk.invalid().len()).map(move |i| (invalid_at + i, char::REPLACEMENT_CHARACTER, 1));
        valid.chain(invalid)
    })
}

/// Display width of `c` when it starts at visual column `col`.
pub fn char_width(c: char, col: usize) -> usize {
    if c == '\t' {
        let w = tab_width();
        w - col % w
    } else {
        c.width().unwrap_or(1)
    }
}

/// Visual column of byte offset `byte` within `line`.
pub fn visual_col(line: &[u8], byte: usize) -> usize {
    let mut col = 0;
    for (off, c, _) in cells(line) {
        if off >= byte {
            break;
        }
        col += char_width(c, col);
    }
    col
}

/// Byte offset within `line` of the char boundary closest to visual column `target`.
pub fn byte_at_col(line: &[u8], target: usize) -> usize {
    let mut col = 0;
    for (off, c, len) in cells(line) {
        let w = char_width(c, col);
        if target < col + w {
            // Clicking on the right half of a wide cell lands after it.
            return if target - col > w / 2 { off + len } else { off };
        }
        col += w;
    }
    line.len()
}

/// Byte offsets where each soft-wrapped row of `line` starts (the first is 0).
/// Rows break before the char that would overflow `width`, preferring to break
/// after a space.
pub fn wrap_rows(line: &[u8], width: usize) -> Vec<usize> {
    let width = width.max(2);
    let mut rows = vec![0];
    let mut col = 0;
    let mut last_space: Option<(usize, usize)> = None; // (byte after space, col after space)
    for (off, c, len) in cells(line) {
        let w = char_width(c, col);
        // A space may hang past the edge; the row breaks after it.
        if col + w > width && col > 0 && c != ' ' {
            match last_space {
                Some((brk, brk_col)) if brk > *rows.last().unwrap() && brk_col > width / 3 => {
                    rows.push(brk);
                    col -= brk_col;
                }
                _ => {
                    rows.push(off);
                    col = 0;
                }
            }
            last_space = None;
        }
        col += char_width(c, col);
        if c == ' ' {
            last_space = Some((off + len, col));
        }
    }
    rows
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Punct,
    Newline,
}

fn class(b: u8) -> CharClass {
    match b {
        b'\n' | b'\r' => CharClass::Newline,
        b' ' | b'\t' => CharClass::Space,
        b'_' => CharClass::Word,
        b if b.is_ascii_alphanumeric() || b >= 0x80 => CharClass::Word,
        _ => CharClass::Punct,
    }
}

fn leading_whitespace(bytes: &[u8]) -> usize {
    bytes.iter().take_while(|&&b| b == b' ' || b == b'\t').count()
}

/// Where `pos` ends up after deleting `range`.
fn map_delete(pos: usize, range: Range<usize>) -> usize {
    if pos <= range.start {
        pos
    } else if pos >= range.end {
        pos - range.len()
    } else {
        range.start
    }
}

/// The bytes between `open` and `close` when `text` is wrapped by them,
/// allowing one space after `open` and before `close`.
fn block_inner(text: &[u8], open: &[u8], close: &[u8]) -> Option<Range<usize>> {
    if text.len() < open.len() + close.len() || !text.starts_with(open) || !text.ends_with(close) {
        return None;
    }
    let mut start = open.len();
    if text.get(start) == Some(&b' ') {
        start += 1;
    }
    let mut end = text.len() - close.len();
    if end > start && text.get(end - 1) == Some(&b' ') {
        end -= 1;
    }
    Some(start..end)
}

pub struct Editor {
    pub doc: Document,
    pub cursor: usize,
    /// The other end of the selection, if any.
    pub anchor: Option<usize>,
    /// Visual column kept while moving vertically through shorter lines.
    preferred_col: Option<usize>,
    pub scroll_line: usize,
    /// First visible soft-wrapped row of `scroll_line` (soft wrap only).
    pub scroll_row: usize,
    pub scroll_col: usize,
    /// Text area on screen (excluding the Gutter), set by the renderer.
    pub view: Rect,
    pub soft_wrap: bool,
    /// Lines per mouse wheel step.
    pub scroll_step: usize,
    follow_cursor: bool,
    /// Set when an edit was refused (e.g. read-only); shown in the Status bar.
    pub message: Option<String>,
    last_click: Option<(Instant, usize, u8)>,
}

impl Editor {
    pub fn new(doc: Document) -> Self {
        Editor {
            doc,
            cursor: 0,
            anchor: None,
            preferred_col: None,
            scroll_line: 0,
            scroll_row: 0,
            scroll_col: 0,
            view: Rect::default(),
            soft_wrap: false,
            scroll_step: 3,
            follow_cursor: true,
            message: None,
            last_click: None,
        }
    }

    /// Soft wrap applies unless the Document is in Large file mode.
    pub fn wrapping(&self) -> bool {
        self.soft_wrap && !self.doc.large
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        let a = self.anchor?;
        (a != self.cursor).then(|| a.min(self.cursor)..a.max(self.cursor))
    }

    pub fn selected_text(&self) -> Option<String> {
        self.selection().map(|s| String::from_utf8_lossy(&self.doc.slice(s)).into_owned())
    }

    pub fn cursor_line(&self) -> usize {
        self.doc.line_of(self.cursor)
    }

    pub fn cursor_col(&self) -> usize {
        let line = self.cursor_line();
        let start = self.doc.line_start(line);
        visual_col(&self.doc.line_bytes(line), self.cursor - start)
    }

    /// Clamps cursor/selection after the Document was replaced or shrank.
    pub fn clamp(&mut self) {
        let len = self.doc.len();
        self.cursor = self.cursor.min(len);
        self.anchor = self.anchor.map(|a| a.min(len));
        self.scroll_line = self.scroll_line.min(self.doc.line_count() - 1);
        self.scroll_row = 0;
        self.follow_cursor = true;
    }

    /// Makes the next render scroll to the cursor.
    pub fn reveal_cursor(&mut self) {
        self.follow_cursor = true;
    }

    /// Scrolls so the cursor line sits near the top third of the view.
    pub fn center_cursor(&mut self) {
        let line = self.cursor_line();
        self.scroll_line = line.saturating_sub(self.view.height as usize / 3);
        self.scroll_row = 0;
        self.follow_cursor = true;
    }

    // ---- cursor movement ---------------------------------------------------

    fn move_to(&mut self, pos: usize, extend: bool) {
        if extend {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = pos.min(self.doc.len());
        self.follow_cursor = true;
        self.doc.break_undo_group();
    }

    /// Moves the cursor to `pos`, clearing the selection.
    pub fn go_to(&mut self, pos: usize) {
        self.preferred_col = None;
        self.move_to(pos, false);
    }

    fn move_horizontal(&mut self, pos: usize, extend: bool) {
        self.preferred_col = None;
        self.move_to(pos, extend);
    }

    fn move_vertical(&mut self, delta: isize, extend: bool) {
        if self.wrapping() {
            return self.move_visual_rows(delta, extend);
        }
        let col = self.preferred_col.unwrap_or_else(|| self.cursor_col());
        let line = self.cursor_line();
        let last = self.doc.line_count() - 1;
        let target = line.saturating_add_signed(delta).min(last);
        let pos = if delta < 0 && line == 0 {
            0
        } else if delta > 0 && line == last {
            self.doc.len()
        } else {
            self.doc.line_start(target) + byte_at_col(&self.doc.line_bytes(target), col)
        };
        self.move_to(pos, extend);
        self.preferred_col = Some(col);
    }

    /// The bytes of `line` and the start offsets of its soft-wrapped rows.
    fn rows_of(&self, line: usize) -> (Vec<u8>, Vec<usize>) {
        let bytes = self.doc.line_bytes(line);
        let rows = wrap_rows(&bytes, self.view.width as usize);
        (bytes, rows)
    }

    fn row_containing(rows: &[usize], byte: usize) -> usize {
        rows.partition_point(|&s| s <= byte).saturating_sub(1)
    }

    /// Byte (within the line) at visual column `col` of soft-wrapped row `row`.
    fn byte_in_row(&self, line: usize, bytes: &[u8], rows: &[usize], row: usize, col: usize) -> usize {
        let start = rows[row];
        let end = rows.get(row + 1).copied().unwrap_or(bytes.len());
        let byte = start + byte_at_col(&bytes[start..end], col);
        // Landing exactly on a wrap point would show the cursor on the next row.
        if row + 1 < rows.len() && byte >= end && end > start {
            let line_start = self.doc.line_start(line);
            return self.doc.prev_boundary(line_start + end) - line_start;
        }
        byte
    }

    fn move_visual_rows(&mut self, delta: isize, extend: bool) {
        let mut line = self.cursor_line();
        let (mut bytes, mut rows) = self.rows_of(line);
        let in_line = self.cursor - self.doc.line_start(line);
        let mut row = Self::row_containing(&rows, in_line);
        let col = self.preferred_col.unwrap_or_else(|| visual_col(&bytes, in_line) - visual_col(&bytes, rows[row]));
        let last_line = self.doc.line_count() - 1;
        for _ in 0..delta.unsigned_abs() {
            if delta < 0 {
                if row > 0 {
                    row -= 1;
                } else if line > 0 {
                    line -= 1;
                    (bytes, rows) = self.rows_of(line);
                    row = rows.len() - 1;
                } else {
                    self.move_to(0, extend);
                    self.preferred_col = Some(col);
                    return;
                }
            } else if row + 1 < rows.len() {
                row += 1;
            } else if line < last_line {
                line += 1;
                (bytes, rows) = self.rows_of(line);
                row = 0;
            } else {
                self.move_to(self.doc.len(), extend);
                self.preferred_col = Some(col);
                return;
            }
        }
        let byte = self.byte_in_row(line, &bytes, &rows, row, col);
        self.move_to(self.doc.line_start(line) + byte, extend);
        self.preferred_col = Some(col);
    }

    fn word_right(&self, pos: usize) -> usize {
        let len = self.doc.len();
        let Some(b) = self.doc.byte_at(pos) else { return len };
        let c = class(b);
        if c == CharClass::Newline {
            return self.doc.next_boundary(pos);
        }
        let mut p = pos;
        while p < len && self.doc.byte_at(p).map(class) == Some(c) {
            p += 1;
        }
        while p < len && self.doc.byte_at(p).map(class) == Some(CharClass::Space) {
            p += 1;
        }
        p
    }

    fn word_left(&self, pos: usize) -> usize {
        let mut p = pos;
        while p > 0 && self.doc.byte_at(p - 1).map(class) == Some(CharClass::Space) {
            p -= 1;
        }
        if p == 0 {
            return 0;
        }
        let c = class(self.doc.byte_at(p - 1).unwrap());
        if c == CharClass::Newline {
            return if p == pos { self.doc.prev_boundary(p) } else { p };
        }
        while p > 0 && self.doc.byte_at(p - 1).map(class) == Some(c) {
            p -= 1;
        }
        p
    }

    /// Range of the word (or run of spaces/punctuation) around `pos`.
    pub fn word_range(&self, pos: usize) -> Range<usize> {
        let at = self.doc.byte_at(pos).or_else(|| pos.checked_sub(1).and_then(|p| self.doc.byte_at(p)));
        let Some(c) = at.map(class).filter(|&c| c != CharClass::Newline) else { return pos..pos };
        let (mut a, mut b) = (pos, pos);
        while a > 0 && self.doc.byte_at(a - 1).map(class) == Some(c) {
            a -= 1;
        }
        while self.doc.byte_at(b).map(class) == Some(c) {
            b += 1;
        }
        a..b
    }

    /// The identifier-like word right before `pos` (for completion filtering).
    pub fn word_before(&self, pos: usize) -> Range<usize> {
        let mut a = pos;
        while a > 0 && self.doc.byte_at(a - 1).map(class) == Some(CharClass::Word) {
            a -= 1;
        }
        a..pos
    }

    fn line_range(&self, line: usize) -> Range<usize> {
        let next = if line + 1 < self.doc.line_count() { self.doc.line_start(line + 1) } else { self.doc.len() };
        self.doc.line_start(line)..next
    }

    /// Selects `range` with the cursor at its end.
    pub fn select(&mut self, range: Range<usize>) {
        self.preferred_col = None;
        self.move_to(range.start, false);
        self.anchor = Some(range.start);
        self.cursor = range.end.min(self.doc.len());
    }

    pub fn select_all(&mut self) {
        self.select(0..self.doc.len());
    }

    // ---- editing -----------------------------------------------------------

    fn check_writable(&mut self) -> bool {
        if self.doc.read_only {
            self.message = Some("Read-only document".into());
        }
        !self.doc.read_only
    }

    fn delete_selection(&mut self) -> bool {
        let Some(sel) = self.selection() else { return false };
        self.doc.delete(sel.clone(), self.cursor);
        self.cursor = sel.start;
        self.anchor = None;
        true
    }

    /// Replaces the selection (if any) with `text` and moves the cursor after it.
    pub fn insert_text(&mut self, text: &[u8]) {
        if !self.check_writable() {
            return;
        }
        self.delete_selection();
        let before = self.cursor;
        self.doc.insert(self.cursor, text, before);
        self.cursor += text.len();
        self.anchor = None;
        self.preferred_col = None;
        self.follow_cursor = true;
    }

    /// Replaces `range` with `text` as its own undo step and puts the cursor after it.
    pub fn replace_range(&mut self, range: Range<usize>, text: &[u8]) {
        if !self.check_writable() {
            return;
        }
        self.doc.break_undo_group();
        self.doc.replace(range.clone(), text, self.cursor);
        self.doc.break_undo_group();
        self.anchor = None;
        self.cursor = range.start + text.len();
        self.preferred_col = None;
        self.follow_cursor = true;
    }

    /// Applies several non-overlapping replacements as one undo step, keeping
    /// the cursor at the same logical place.
    pub fn apply_edits(&mut self, mut edits: Vec<(Range<usize>, Vec<u8>)>) {
        if !self.check_writable() || edits.is_empty() {
            return;
        }
        edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        self.doc.break_undo_group();
        let mut cursor = self.cursor;
        for (range, text) in edits {
            if range.end <= cursor {
                cursor = cursor - range.len() + text.len();
            } else if range.start < cursor {
                cursor = range.start + text.len();
            }
            self.doc.replace(range, &text, self.cursor);
        }
        self.doc.break_undo_group();
        self.anchor = None;
        self.cursor = cursor.min(self.doc.len());
        self.follow_cursor = true;
    }

    fn type_char(&mut self, c: char) {
        let mut buf = [0; 4];
        let replacing = self.selection().is_some();
        if replacing {
            self.doc.break_undo_group();
        }
        self.insert_text(c.encode_utf8(&mut buf).as_bytes());
        // Undo steps end at word boundaries (and after replacing a selection).
        if c.is_whitespace() || replacing {
            self.doc.break_undo_group();
        }
    }

    /// Inserts pasted or clipboard text, converting its line endings to the Document's.
    pub fn paste_text(&mut self, text: &str) {
        let eol = std::str::from_utf8(self.doc.line_ending.as_bytes()).unwrap();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', eol);
        self.doc.break_undo_group();
        self.insert_text(normalized.as_bytes());
        self.doc.break_undo_group();
    }

    fn newline(&mut self) {
        if !self.check_writable() {
            return;
        }
        self.doc.break_undo_group();
        let line = self.cursor_line();
        let start = self.doc.line_start(line);
        let leading: Vec<u8> = self
            .doc
            .line_bytes(line)
            .into_iter()
            .take(self.cursor.saturating_sub(start))
            .take_while(|&b| b == b' ' || b == b'\t')
            .collect();
        let mut text = self.doc.line_ending.as_bytes().to_vec();
        text.extend(leading);
        self.insert_text(&text);
    }

    fn backspace(&mut self) {
        if !self.check_writable() || self.delete_selection() {
            return;
        }
        let prev = self.doc.prev_boundary(self.cursor);
        self.doc.delete(prev..self.cursor, self.cursor);
        self.cursor = prev;
        self.preferred_col = None;
        self.follow_cursor = true;
    }

    fn delete_forward(&mut self) {
        if !self.check_writable() || self.delete_selection() {
            return;
        }
        let next = self.doc.next_boundary(self.cursor);
        self.doc.delete(self.cursor..next, self.cursor);
        self.preferred_col = None;
        self.follow_cursor = true;
    }

    /// Lines touched by the selection (or the cursor line without one).
    fn selected_lines(&self) -> Range<usize> {
        match self.selection() {
            None => {
                let l = self.cursor_line();
                l..l + 1
            }
            Some(sel) => {
                let first = self.doc.line_of(sel.start);
                let mut last = self.doc.line_of(sel.end);
                // A selection ending at the very start of a line doesn't include it.
                if last > first && self.doc.line_start(last) == sel.end {
                    last -= 1;
                }
                first..last + 1
            }
        }
    }

    fn select_lines(&mut self, lines: Range<usize>) {
        self.anchor = Some(self.doc.line_start(lines.start));
        self.cursor = self.doc.content_end(lines.end - 1);
        self.follow_cursor = true;
    }

    pub fn indent(&mut self) {
        if !self.check_writable() {
            return;
        }
        // A selection spanning a line break indents whole lines; otherwise Tab
        // inserts one indent unit (replacing any selection).
        let multi_line = self.selection().is_some_and(|s| self.doc.line_of(s.start) != self.doc.line_of(s.end));
        if !multi_line {
            self.doc.break_undo_group();
            self.insert_text(&self.doc.indent.unit());
            self.doc.break_undo_group();
            return;
        }
        let lines = self.selected_lines();
        let unit = self.doc.indent.unit();
        self.doc.break_undo_group();
        for line in lines.clone().rev() {
            if !self.doc.line_bytes(line).is_empty() {
                let at = self.doc.line_start(line);
                self.doc.insert(at, &unit, self.cursor);
            }
        }
        self.doc.break_undo_group();
        self.select_lines(lines);
    }

    pub fn dedent(&mut self) {
        if !self.check_writable() {
            return;
        }
        let lines = self.selected_lines();
        let had_selection = self.selection().is_some();
        let width = match self.doc.indent {
            Indent::Tabs => tab_width(),
            Indent::Spaces(n) => n,
        };
        self.doc.break_undo_group();
        let mut removed_on_cursor_line = 0;
        let cursor_line = self.cursor_line();
        for line in lines.clone().rev() {
            let bytes = self.doc.line_bytes(line);
            let n = if bytes.first() == Some(&b'\t') { 1 } else { bytes.iter().take(width).take_while(|&&b| b == b' ').count() };
            if n > 0 {
                let at = self.doc.line_start(line);
                self.doc.delete(at..at + n, self.cursor);
                if line == cursor_line {
                    removed_on_cursor_line = n;
                }
            }
        }
        self.doc.break_undo_group();
        if had_selection {
            self.select_lines(lines);
        } else {
            let start = self.doc.line_start(cursor_line);
            self.cursor = self.cursor.saturating_sub(removed_on_cursor_line).max(start);
            self.follow_cursor = true;
        }
    }

    /// Adds or removes the Language's comment markers on the selected lines
    /// (or the cursor line). A line comment wins when the Language has one;
    /// otherwise the selection is wrapped in a block comment.
    pub fn toggle_comment(&mut self, syntax: CommentSyntax) {
        if !self.check_writable() {
            return;
        }
        if let Some(token) = syntax.line {
            self.toggle_line_comment(token);
        } else if let Some((open, close)) = syntax.block {
            self.toggle_block_comment(open, close);
        } else {
            self.message = Some("This language has no comment syntax".into());
        }
    }

    fn toggle_line_comment(&mut self, token: &str) {
        let lines = self.selected_lines();
        let had_selection = self.selection().is_some();
        let cursor_line = self.cursor_line();
        let marker = token.as_bytes();

        // Blank lines take no part in the comment/uncomment decision.
        let mut saw_content = false;
        let mut all_commented = true;
        for line in lines.clone() {
            let bytes = self.doc.line_bytes(line);
            let indent = leading_whitespace(&bytes);
            if indent == bytes.len() {
                continue;
            }
            saw_content = true;
            if !bytes[indent..].starts_with(marker) {
                all_commented = false;
            }
        }
        if !saw_content {
            return;
        }

        self.doc.break_undo_group();
        let mut cursor = self.cursor;
        if all_commented {
            for line in lines.clone().rev() {
                let bytes = self.doc.line_bytes(line);
                let indent = leading_whitespace(&bytes);
                if indent == bytes.len() {
                    continue;
                }
                let at = self.doc.line_start(line) + indent;
                let mut remove = marker.len();
                if bytes.get(indent + remove) == Some(&b' ') {
                    remove += 1;
                }
                if line == cursor_line {
                    cursor = map_delete(cursor, at..at + remove);
                }
                self.doc.delete(at..at + remove, self.cursor);
            }
        } else {
            let mut insert = marker.to_vec();
            insert.push(b' ');
            for line in lines.clone().rev() {
                let bytes = self.doc.line_bytes(line);
                let indent = leading_whitespace(&bytes);
                if indent == bytes.len() || bytes[indent..].starts_with(marker) {
                    continue;
                }
                let at = self.doc.line_start(line) + indent;
                if line == cursor_line && cursor >= at {
                    cursor += insert.len();
                }
                self.doc.insert(at, &insert, self.cursor);
            }
        }
        self.doc.break_undo_group();

        if had_selection {
            self.select_lines(lines);
        } else {
            self.cursor = cursor.min(self.doc.len());
            self.preferred_col = None;
            self.follow_cursor = true;
        }
    }

    fn toggle_block_comment(&mut self, open: &str, close: &str) {
        let (range, had_selection) = match self.selection() {
            Some(sel) => (sel, true),
            None => {
                let line = self.cursor_line();
                let bytes = self.doc.line_bytes(line);
                let start = self.doc.line_start(line) + leading_whitespace(&bytes);
                (start..self.doc.content_end(line), false)
            }
        };
        if range.is_empty() {
            return;
        }

        let text = self.doc.slice(range.clone());
        let (open_b, close_b) = (open.as_bytes(), close.as_bytes());
        self.doc.break_undo_group();
        match block_inner(&text, open_b, close_b) {
            Some(inner) => {
                // Unwrap: remove the close side first so the open offsets stay valid.
                let open_end = range.start + inner.start;
                let close_start = range.start + inner.end;
                let mut cursor = map_delete(self.cursor, close_start..range.end);
                cursor = map_delete(cursor, range.start..open_end);
                self.doc.delete(close_start..range.end, self.cursor);
                self.doc.delete(range.start..open_end, self.cursor);
                if had_selection {
                    self.select(range.start..range.start + inner.len());
                } else {
                    self.cursor = cursor.min(self.doc.len());
                    self.preferred_col = None;
                    self.follow_cursor = true;
                }
            }
            None => {
                let prefix = format!("{open} ");
                let suffix = format!(" {close}");
                self.doc.insert(range.end, suffix.as_bytes(), self.cursor);
                self.doc.insert(range.start, prefix.as_bytes(), self.cursor);
                if had_selection {
                    self.select(range.start..range.end + prefix.len() + suffix.len());
                } else {
                    if self.cursor >= range.start {
                        self.cursor += prefix.len();
                    }
                    self.preferred_col = None;
                    self.follow_cursor = true;
                }
            }
        }
        self.doc.break_undo_group();
    }

    /// Removes the selection, returning its text (for Cut).
    pub fn cut(&mut self) -> Option<String> {
        let text = self.selected_text()?;
        if !self.check_writable() {
            return None;
        }
        self.doc.break_undo_group();
        self.delete_selection();
        self.doc.break_undo_group();
        self.follow_cursor = true;
        Some(text)
    }

    pub fn undo(&mut self) -> bool {
        match self.doc.undo() {
            Some(pos) => {
                self.move_horizontal(pos, false);
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.doc.redo() {
            Some(pos) => {
                self.move_horizontal(pos, false);
                true
            }
            None => false,
        }
    }

    // ---- input -------------------------------------------------------------

    /// Handles typing and navigation keys. Returns false if the key isn't an
    /// editing key (so the App can try other bindings).
    pub fn handle_key(&mut self, key: &KeyEvent) -> bool {
        let mut mods = key.modifiers;
        // Cmd (reported as SUPER by kitty-protocol terminals) aliases Ctrl.
        if mods.contains(KeyModifiers::SUPER) {
            mods.remove(KeyModifiers::SUPER);
            mods.insert(KeyModifiers::CONTROL);
        }
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        let shift = mods.contains(KeyModifiers::SHIFT);
        let alt = mods.contains(KeyModifiers::ALT);
        self.message = None;

        match key.code {
            KeyCode::Char(c) if !ctrl && !alt => self.type_char(c),
            KeyCode::Enter if !ctrl && !alt => self.newline(),
            KeyCode::Tab if !ctrl && !alt => {
                if shift {
                    self.dedent()
                } else {
                    self.indent()
                }
            }
            KeyCode::BackTab if !ctrl && !alt => self.dedent(),
            KeyCode::Backspace if !alt => self.backspace(),
            KeyCode::Delete if !alt => self.delete_forward(),
            KeyCode::Left if !alt => {
                let pos = match self.selection() {
                    Some(sel) if !shift => sel.start,
                    _ if ctrl => self.word_left(self.cursor),
                    _ => self.doc.prev_boundary(self.cursor),
                };
                self.move_horizontal(pos, shift);
            }
            KeyCode::Right if !alt => {
                let pos = match self.selection() {
                    Some(sel) if !shift => sel.end,
                    _ if ctrl => self.word_right(self.cursor),
                    _ => self.doc.next_boundary(self.cursor),
                };
                self.move_horizontal(pos, shift);
            }
            KeyCode::Up if !alt && !ctrl => self.move_vertical(-1, shift),
            KeyCode::Down if !alt && !ctrl => self.move_vertical(1, shift),
            KeyCode::PageUp if !alt && !ctrl => self.move_vertical(-(self.page_height() as isize), shift),
            KeyCode::PageDown if !alt && !ctrl => self.move_vertical(self.page_height() as isize, shift),
            KeyCode::Home if ctrl && !alt => self.move_horizontal(0, shift),
            KeyCode::End if ctrl && !alt => self.move_horizontal(self.doc.len(), shift),
            KeyCode::Home if !alt => {
                // Smart Home: first non-blank char, then column 0.
                let line = self.cursor_line();
                let start = self.doc.line_start(line);
                let indent = self.doc.line_bytes(line).iter().take_while(|&&b| b == b' ' || b == b'\t').count();
                let target = if self.cursor == start + indent { start } else { start + indent };
                self.move_horizontal(target, shift);
            }
            KeyCode::End if !alt => {
                let line = self.cursor_line();
                self.move_horizontal(self.doc.content_end(line), shift);
            }
            _ => return false,
        }
        true
    }

    fn page_height(&self) -> usize {
        (self.view.height as usize).saturating_sub(1).max(1)
    }

    /// Document position under screen cell (`x`, `y`), clamped to the text area.
    pub fn pos_at(&self, x: u16, y: u16) -> usize {
        let row = y.saturating_sub(self.view.y) as usize;
        let col = x.saturating_sub(self.view.x) as usize;
        if self.wrapping() {
            // Walk visual rows from the top of the view.
            let mut line = self.scroll_line;
            let mut r = self.scroll_row;
            let mut remaining = row;
            loop {
                if line >= self.doc.line_count() {
                    return self.doc.len();
                }
                let (bytes, rows) = self.rows_of(line);
                if r + remaining < rows.len() {
                    return self.doc.line_start(line) + self.byte_in_row(line, &bytes, &rows, r + remaining, col);
                }
                remaining -= rows.len() - r;
                r = 0;
                line += 1;
            }
        }
        let line = self.scroll_line + row;
        if line >= self.doc.line_count() {
            return self.doc.len();
        }
        self.doc.line_start(line) + byte_at_col(&self.doc.line_bytes(line), self.scroll_col + col)
    }

    pub fn scroll_by(&mut self, lines: isize) {
        self.scroll_row = 0;
        self.scroll_line = self.scroll_line.saturating_add_signed(lines).min(self.doc.line_count() - 1);
        self.follow_cursor = false;
    }

    pub fn handle_mouse(&mut self, ev: &MouseEvent) {
        let in_view = ev.row >= self.view.y && ev.row < self.view.bottom() && ev.column < self.view.right();
        match ev.kind {
            MouseEventKind::ScrollUp => self.scroll_by(-(self.scroll_step as isize)),
            MouseEventKind::ScrollDown => self.scroll_by(self.scroll_step as isize),
            MouseEventKind::Down(MouseButton::Left) if in_view => {
                let pos = self.pos_at(ev.column, ev.row);
                let now = Instant::now();
                let clicks = match self.last_click {
                    Some((t, p, n)) if p == pos && now - t < MULTI_CLICK => n % 3 + 1,
                    _ => 1,
                };
                self.last_click = Some((now, pos, clicks));
                match clicks {
                    2 => self.select(self.word_range(pos)),
                    3 => self.select(self.line_range(self.doc.line_of(pos))),
                    _ => self.move_horizontal(pos, ev.modifiers.contains(KeyModifiers::SHIFT)),
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let y = ev.row.clamp(self.view.y, self.view.bottom().saturating_sub(1));
                let pos = self.pos_at(ev.column.max(self.view.x), y);
                self.move_horizontal(pos, true);
            }
            _ => {}
        }
    }

    /// Adjusts scrolling so the cursor is on screen, unless the user scrolled away
    /// with the mouse since the cursor last moved.
    pub fn scroll_to_cursor(&mut self) {
        if !self.follow_cursor {
            return;
        }
        let (h, w) = (self.view.height as usize, self.view.width as usize);
        if h == 0 {
            return;
        }
        let line = self.cursor_line();
        if self.wrapping() {
            self.scroll_col = 0;
            let (_, rows) = self.rows_of(line);
            let row = Self::row_containing(&rows, self.cursor - self.doc.line_start(line));
            if (line, row) < (self.scroll_line, self.scroll_row) {
                self.scroll_line = line;
                self.scroll_row = row;
                return;
            }
            // Count visual rows from the top of the view to the cursor row.
            let mut count = 0;
            let mut l = self.scroll_line;
            let mut r = self.scroll_row;
            while l < line && count < h {
                count += self.rows_of(l).1.len() - r;
                r = 0;
                l += 1;
            }
            if l == line && count + row.saturating_sub(r) < h {
                return;
            }
            // Put the cursor row at the bottom: walk back h-1 rows.
            let (mut sl, mut sr, mut back) = (line, row, h - 1);
            while back > 0 {
                if sr >= back {
                    sr -= back;
                    back = 0;
                } else {
                    back -= sr + 1;
                    if sl == 0 {
                        sr = 0;
                        break;
                    }
                    sl -= 1;
                    sr = self.rows_of(sl).1.len() - 1;
                }
            }
            self.scroll_line = sl;
            self.scroll_row = sr;
            return;
        }
        self.scroll_row = 0;
        if line < self.scroll_line {
            self.scroll_line = line;
        } else if line >= self.scroll_line + h {
            self.scroll_line = line + 1 - h;
        }
        let col = self.cursor_col();
        if col < self.scroll_col {
            self.scroll_col = col;
        } else if w > 0 && col >= self.scroll_col + w {
            self.scroll_col = col + 1 - w;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str) -> Editor {
        let mut e = Editor::new(Document::from_bytes(None, text.as_bytes().to_vec()));
        e.view = Rect::new(4, 1, 40, 10);
        e
    }

    fn key(e: &mut Editor, code: KeyCode, mods: KeyModifiers) {
        e.handle_key(&KeyEvent::new(code, mods));
    }

    fn typ(e: &mut Editor, s: &str) {
        for c in s.chars() {
            key(e, KeyCode::Char(c), KeyModifiers::NONE);
        }
    }

    fn text(e: &Editor) -> String {
        String::from_utf8(e.doc.text_bytes()).unwrap()
    }

    #[test]
    fn visual_columns_expand_tabs_and_wide_chars() {
        assert_eq!(visual_col(b"\tx", 1), 4);
        assert_eq!(visual_col("a漢b".as_bytes(), 4), 3);
        assert_eq!(byte_at_col(b"\tx", 4), 1);
        assert_eq!(byte_at_col(b"ab", 10), 2);
    }

    #[test]
    fn wrap_rows_prefer_spaces() {
        assert_eq!(wrap_rows(b"hello world foo", 11), vec![0, 12]);
        assert_eq!(wrap_rows(b"abcdefghij", 4), vec![0, 4, 8]);
        assert_eq!(wrap_rows(b"", 10), vec![0]);
        assert_eq!(wrap_rows("漢漢漢".as_bytes(), 5), vec![0, 6]);
    }

    #[test]
    fn shift_arrows_select_and_typing_replaces() {
        let mut e = editor("hello world");
        key(&mut e, KeyCode::Right, KeyModifiers::SHIFT | KeyModifiers::CONTROL);
        assert_eq!(e.selection(), Some(0..6));
        typ(&mut e, "bye ");
        assert_eq!(text(&e), "bye world");
    }

    #[test]
    fn vertical_moves_keep_preferred_column() {
        let mut e = editor("abcdef\nab\nabcdef");
        key(&mut e, KeyCode::End, KeyModifiers::NONE);
        key(&mut e, KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(e.cursor, 9);
        key(&mut e, KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(e.cursor, 16);
    }

    #[test]
    fn soft_wrap_moves_by_visual_rows() {
        let mut e = editor("aaaa bbbb cccc\nx");
        e.view.width = 5;
        e.soft_wrap = true;
        // Rows: "aaaa " | "bbbb " | "cccc"
        key(&mut e, KeyCode::Right, KeyModifiers::NONE);
        key(&mut e, KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(e.cursor, 6);
        key(&mut e, KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(e.cursor, 11);
        key(&mut e, KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(e.cursor, 16, "next logical line");
        key(&mut e, KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(e.cursor, 11);
    }

    #[test]
    fn smart_home_toggles_between_indent_and_column_zero() {
        let mut e = editor("    foo");
        key(&mut e, KeyCode::End, KeyModifiers::NONE);
        key(&mut e, KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(e.cursor, 4);
        key(&mut e, KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(e.cursor, 0);
    }

    #[test]
    fn enter_keeps_indentation_and_line_ending() {
        let mut e = editor("    foo\r\n");
        key(&mut e, KeyCode::End, KeyModifiers::NONE);
        key(&mut e, KeyCode::Enter, KeyModifiers::NONE);
        typ(&mut e, "bar");
        assert_eq!(text(&e), "    foo\r\n    bar\r\n");
    }

    #[test]
    fn tab_indents_selected_lines_and_backtab_dedents() {
        let mut e = editor("a\nb\nc");
        key(&mut e, KeyCode::Down, KeyModifiers::SHIFT);
        key(&mut e, KeyCode::End, KeyModifiers::SHIFT);
        key(&mut e, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(text(&e), "    a\n    b\nc");
        key(&mut e, KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(text(&e), "a\nb\nc");
        e.undo();
        assert_eq!(text(&e), "    a\n    b\nc");
    }

    fn line_comments() -> CommentSyntax {
        CommentSyntax { line: Some("//"), block: None }
    }

    #[test]
    fn toggle_line_comment_skips_blank_lines_and_is_one_undo_step() {
        let mut e = editor("    foo\nbar\n\nbaz");
        e.toggle_comment(line_comments());
        assert_eq!(text(&e), "    // foo\nbar\n\nbaz");
        e.toggle_comment(line_comments());
        assert_eq!(text(&e), "    foo\nbar\n\nbaz");
        e.undo();
        assert_eq!(text(&e), "    // foo\nbar\n\nbaz", "the toggle is one undo step");

        e.select_all();
        e.toggle_comment(line_comments());
        assert_eq!(text(&e), "    // foo\n// bar\n\n// baz");
        e.toggle_comment(line_comments());
        assert_eq!(text(&e), "    foo\nbar\n\nbaz", "all commented lines are uncommented");
    }

    #[test]
    fn toggle_line_comment_keeps_the_cursor_in_place() {
        let mut e = editor("foo bar");
        e.go_to(4);
        e.toggle_comment(line_comments());
        assert_eq!(text(&e), "// foo bar");
        assert_eq!(e.cursor, 7);
        e.toggle_comment(line_comments());
        assert_eq!(text(&e), "foo bar");
        assert_eq!(e.cursor, 4);
    }

    #[test]
    fn toggle_block_comment_wraps_and_unwraps() {
        let syntax = CommentSyntax { line: None, block: Some(("<!--", "-->")) };
        let mut e = editor("    <p>hi</p>");
        e.toggle_comment(syntax);
        assert_eq!(text(&e), "    <!-- <p>hi</p> -->");
        e.toggle_comment(syntax);
        assert_eq!(text(&e), "    <p>hi</p>");
        e.undo();
        assert_eq!(text(&e), "    <!-- <p>hi</p> -->");
    }

    #[test]
    fn toggle_block_comment_wraps_a_multi_line_selection() {
        let syntax = CommentSyntax { line: None, block: Some(("/*", "*/")) };
        let mut e = editor("a\nb");
        e.select_all();
        e.toggle_comment(syntax);
        assert_eq!(text(&e), "/* a\nb */");
        assert_eq!(e.selection(), Some(0..9));
        e.toggle_comment(syntax);
        assert_eq!(text(&e), "a\nb");
        assert_eq!(e.selection(), Some(0..3));
    }

    #[test]
    fn undo_groups_by_word() {
        let mut e = editor("");
        typ(&mut e, "one two");
        e.undo();
        assert_eq!(text(&e), "one ");
        e.undo();
        assert_eq!(text(&e), "");
    }

    #[test]
    fn paste_normalizes_line_endings() {
        let mut e = editor("x\r\n");
        e.paste_text("a\nb\rc");
        assert_eq!(text(&e), "a\r\nb\r\ncx\r\n");
    }

    #[test]
    fn backspace_removes_whole_utf8_char_and_crlf() {
        let mut e = editor("ç\r\nx");
        key(&mut e, KeyCode::End, KeyModifiers::CONTROL);
        key(&mut e, KeyCode::Left, KeyModifiers::NONE);
        key(&mut e, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(text(&e), "çx");
        key(&mut e, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(text(&e), "x");
    }

    #[test]
    fn apply_edits_keeps_cursor_in_place() {
        let mut e = editor("a b c d");
        e.go_to(6); // before "d"
        e.apply_edits(vec![(0..1, b"AAA".to_vec()), (4..5, b"".to_vec())]);
        assert_eq!(text(&e), "AAA b  d");
        assert_eq!(e.cursor, 7);
        e.undo();
        assert_eq!(text(&e), "a b c d");
    }

    #[test]
    fn mouse_click_maps_to_position_and_double_click_selects_word() {
        let mut e = editor("foo bar\nbaz");
        let click = |e: &mut Editor, x, y| {
            e.handle_mouse(&MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x, row: y, modifiers: KeyModifiers::NONE })
        };
        click(&mut e, 4 + 5, 1);
        assert_eq!(e.cursor, 5);
        click(&mut e, 4 + 5, 1);
        assert_eq!(e.selection(), Some(4..7));
        click(&mut e, 4 + 1, 2);
        assert_eq!(e.cursor, 9);
    }
}
