//! A Document: the contents of one file open in a Tab, including unsaved changes.

mod piece_table;

use std::fs::{self, File};
use std::io::BufWriter;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use memmap2::Mmap;

pub use piece_table::{Original, PieceTable};

/// Default size at or above which files open in Large file mode (and are memory-mapped).
pub const LARGE_FILE_THRESHOLD: u64 = 50 * 1024 * 1024;

/// How much of a file is sampled to detect line endings, indentation and encoding
/// when the file is too large to inspect fully.
const SAMPLE_LEN: usize = 1024 * 1024;

/// Typing pauses longer than this start a new undo step.
const UNDO_PAUSE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn as_bytes(self) -> &'static [u8] {
        match self {
            LineEnding::Lf => b"\n",
            LineEnding::CrLf => b"\r\n",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::CrLf => "CRLF",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Indent {
    Tabs,
    Spaces(usize),
}

impl Indent {
    pub fn unit(&self) -> Vec<u8> {
        match self {
            Indent::Tabs => b"\t".to_vec(),
            Indent::Spaces(n) => vec![b' '; *n],
        }
    }
}

#[derive(Clone, Debug)]
enum Edit {
    Insert { pos: usize, text: Vec<u8> },
    Delete { pos: usize, text: Vec<u8> },
}

#[derive(Debug)]
struct UndoGroup {
    edits: Vec<Edit>,
    cursor_before: usize,
}

#[derive(Default)]
struct History {
    undo: Vec<UndoGroup>,
    redo: Vec<UndoGroup>,
    /// Whether the last undo group still accepts edits.
    open: bool,
    last_edit_at: Option<Instant>,
    /// Undo depth at which the document matches the file on disk, if any.
    saved_at: Option<usize>,
}

/// A (line, byte column) position, as tree-sitter's `Point`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LinePos {
    pub line: usize,
    pub col: usize,
}

/// One change to the text, in the shape tree-sitter, LSP and the Recovery
/// journal need. `start..old_end` was replaced by `inserted`, which now spans
/// `start..new_end`.
#[derive(Clone, Debug)]
pub struct TextChange {
    pub start: usize,
    pub old_end: usize,
    pub new_end: usize,
    pub start_pos: LinePos,
    pub old_end_pos: LinePos,
    pub new_end_pos: LinePos,
    pub removed: Vec<u8>,
    pub inserted: Vec<u8>,
}

/// What a file on disk looked like when we last read or wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileIdentity {
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl FileIdentity {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(FileIdentity { size: meta.len(), modified: meta.modified().ok() })
    }
}

/// End position of `text` inserted at `start`.
fn advance(start: LinePos, text: &[u8]) -> LinePos {
    match memchr::memrchr(b'\n', text) {
        Some(last) => LinePos { line: start.line + bytecount::count(text, b'\n'), col: text.len() - last - 1 },
        None => LinePos { line: start.line, col: start.col + text.len() },
    }
}

pub struct Document {
    path: Option<PathBuf>,
    text: PieceTable,
    history: History,
    /// Changes not yet consumed by the App (syntax, LSP, journal, git markers).
    changes: Vec<TextChange>,
    /// Incremented on every text change (used as the LSP document version).
    pub version: i32,
    /// The file on disk as of the last open/save/reload.
    pub disk_identity: Option<FileIdentity>,
    pub line_ending: LineEnding,
    /// Indentation used when inserting (resolved by the App from
    /// `.editorconfig`, the file's own style and the config).
    pub indent: Indent,
    /// Indentation style found in the file itself, if it had any indented lines.
    pub detected_indent: Option<Indent>,
    /// True when the file was opened in Large file mode.
    pub large: bool,
    /// Set when the file is not valid UTF-8; saving is refused.
    pub read_only: bool,
}

impl Document {
    pub fn untitled() -> Self {
        Self::from_piece_table(None, PieceTable::from_bytes(Vec::new()), false)
    }

    /// Opens `path` with the default Large file mode threshold.
    #[cfg(test)]
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, LARGE_FILE_THRESHOLD)
    }

    /// Opens `path`. A path that doesn't exist yet becomes an empty Document
    /// that will be created on first save. Files of `large_threshold` bytes or
    /// more open in Large file mode.
    pub fn open_with(path: &Path, large_threshold: u64) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::from_piece_table(Some(path.to_path_buf()), PieceTable::from_bytes(Vec::new()), false));
        }
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let size = file.metadata()?.len();
        let large = size >= large_threshold;
        let original = if large {
            // SAFETY: the map stays valid while the file isn't truncated by another
            // process; the risk is confined to Large file mode.
            Original::Mapped(unsafe { Mmap::map(&file) }.with_context(|| format!("mapping {}", path.display()))?)
        } else {
            Original::Owned(fs::read(path).with_context(|| format!("reading {}", path.display()))?)
        };
        let mut doc = Self::from_piece_table(Some(path.to_path_buf()), PieceTable::new(original), large);
        doc.disk_identity = FileIdentity::of(path);
        Ok(doc)
    }

    /// Builds an in-memory Document (used for recovered and new content).
    pub fn from_bytes(path: Option<PathBuf>, bytes: Vec<u8>) -> Self {
        Self::from_piece_table(path, PieceTable::from_bytes(bytes), false)
    }

    fn from_piece_table(path: Option<PathBuf>, text: PieceTable, large: bool) -> Self {
        let sample = text.slice(0..text.len().min(SAMPLE_LEN));
        let read_only = !is_utf8_prefix(&sample, sample.len() < text.len());
        Document {
            path,
            line_ending: detect_line_ending(&sample),
            indent: detect_indent(&sample).unwrap_or(Indent::Spaces(4)),
            detected_indent: detect_indent(&sample),
            history: History { saved_at: Some(0), ..Default::default() },
            changes: Vec::new(),
            version: 0,
            disk_identity: None,
            text,
            large,
            read_only,
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn set_path(&mut self, path: PathBuf) {
        self.path = Some(path);
        self.disk_identity = None;
    }

    /// File name without directories, for Tabs.
    pub fn short_name(&self) -> String {
        match &self.path {
            Some(p) => p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned()),
            None => "Untitled".to_string(),
        }
    }

    /// Whether the file on disk changed since we last read or wrote it.
    pub fn changed_on_disk(&self) -> bool {
        match (&self.path, self.disk_identity) {
            (Some(p), Some(id)) => FileIdentity::of(p) != Some(id),
            _ => false,
        }
    }

    /// Marks the Document as unsaved even though its text matches what was
    /// loaded (used for recovered content).
    pub fn mark_dirty(&mut self) {
        self.history.saved_at = None;
    }

    /// Takes the changes made since the last call.
    pub fn take_changes(&mut self) -> Vec<TextChange> {
        std::mem::take(&mut self.changes)
    }

    /// The whole text (for LSP full sync and small-file operations).
    pub fn text_bytes(&self) -> Vec<u8> {
        self.text.slice(0..self.text.len())
    }

    /// The longest contiguous run of bytes starting at `pos` (for tree-sitter).
    pub fn chunk_at(&self, pos: usize) -> &[u8] {
        self.text.chunk_at(pos)
    }

    /// Line and byte column of `pos`.
    pub fn line_pos(&self, pos: usize) -> LinePos {
        let line = self.text.line_of(pos);
        LinePos { line, col: pos - self.text.line_start(line) }
    }

    pub fn is_dirty(&self) -> bool {
        self.history.saved_at != Some(self.history.undo.len())
    }

    // ---- read access -------------------------------------------------------

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn line_count(&self) -> usize {
        self.text.line_count()
    }

    pub fn line_of(&self, pos: usize) -> usize {
        self.text.line_of(pos)
    }

    pub fn line_start(&self, line: usize) -> usize {
        self.text.line_start(line)
    }

    /// End of the visible content of `line`: before its `\r\n` or `\n`.
    pub fn content_end(&self, line: usize) -> usize {
        let start = self.text.line_start(line);
        let end = self.text.line_end(line);
        if end > start && self.text.byte_at(end - 1) == Some(b'\r') && end < self.text.len() { end - 1 } else { end }
    }

    pub fn byte_at(&self, pos: usize) -> Option<u8> {
        self.text.byte_at(pos)
    }

    pub fn slice(&self, range: Range<usize>) -> Vec<u8> {
        self.text.slice(range)
    }

    /// The visible content of `line` (no line terminator).
    pub fn line_bytes(&self, line: usize) -> Vec<u8> {
        self.text.slice(self.text.line_start(line)..self.content_end(line))
    }

    /// Next character boundary after `pos`; a `\r\n` pair counts as one step.
    pub fn next_boundary(&self, pos: usize) -> usize {
        let Some(b) = self.text.byte_at(pos) else { return pos };
        if b == b'\r' && self.text.byte_at(pos + 1) == Some(b'\n') {
            return pos + 2;
        }
        let mut p = pos + 1;
        while p < self.text.len() && is_continuation(self.text.byte_at(p).unwrap()) {
            p += 1;
        }
        p
    }

    /// Previous character boundary before `pos`; a `\r\n` pair counts as one step.
    pub fn prev_boundary(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }
        let mut p = pos - 1;
        if self.text.byte_at(p) == Some(b'\n') && p > 0 && self.text.byte_at(p - 1) == Some(b'\r') {
            return p - 1;
        }
        while p > 0 && is_continuation(self.text.byte_at(p).unwrap()) {
            p -= 1;
        }
        p
    }

    // ---- editing -----------------------------------------------------------

    pub fn insert(&mut self, pos: usize, text: &[u8], cursor_before: usize) {
        if text.is_empty() {
            return;
        }
        self.raw_insert(pos, text);
        self.record(Edit::Insert { pos, text: text.to_vec() }, cursor_before);
    }

    pub fn delete(&mut self, range: Range<usize>, cursor_before: usize) {
        if range.is_empty() {
            return;
        }
        let removed = self.raw_delete(range.clone());
        self.record(Edit::Delete { pos: range.start, text: removed }, cursor_before);
    }

    /// Replaces `range` with `text` as part of the current undo step.
    pub fn replace(&mut self, range: Range<usize>, text: &[u8], cursor_before: usize) {
        self.delete(range.clone(), cursor_before);
        self.insert(range.start, text, cursor_before);
    }

    fn raw_insert(&mut self, pos: usize, text: &[u8]) {
        let start_pos = self.line_pos(pos);
        self.text.insert(pos, text);
        self.version += 1;
        self.changes.push(TextChange {
            start: pos,
            old_end: pos,
            new_end: pos + text.len(),
            start_pos,
            old_end_pos: start_pos,
            new_end_pos: advance(start_pos, text),
            removed: Vec::new(),
            inserted: text.to_vec(),
        });
    }

    fn raw_delete(&mut self, range: Range<usize>) -> Vec<u8> {
        let start_pos = self.line_pos(range.start);
        let removed = self.text.slice(range.clone());
        let old_end_pos = advance(start_pos, &removed);
        self.text.delete(range.clone());
        self.version += 1;
        self.changes.push(TextChange {
            start: range.start,
            old_end: range.end,
            new_end: range.start,
            start_pos,
            old_end_pos,
            new_end_pos: start_pos,
            removed: removed.clone(),
            inserted: Vec::new(),
        });
        removed
    }

    fn record(&mut self, edit: Edit, cursor_before: usize) {
        let h = &mut self.history;
        let now = Instant::now();
        let paused = h.last_edit_at.is_none_or(|t| now - t > UNDO_PAUSE);
        h.last_edit_at = Some(now);
        if !h.redo.is_empty() {
            h.redo.clear();
            if h.saved_at.is_some_and(|s| s > h.undo.len()) {
                h.saved_at = None;
            }
        }
        if h.open && !paused {
            h.undo.last_mut().expect("open group exists").edits.push(edit);
        } else {
            if h.saved_at.is_some_and(|s| s > h.undo.len()) {
                h.saved_at = None;
            }
            h.undo.push(UndoGroup { edits: vec![edit], cursor_before });
            h.open = true;
        }
    }

    /// Closes the current undo step so the next edit starts a new one.
    pub fn break_undo_group(&mut self) {
        self.history.open = false;
    }

    /// Reverts the last undo step. Returns where the cursor should go.
    pub fn undo(&mut self) -> Option<usize> {
        self.history.open = false;
        let group = self.history.undo.pop()?;
        for edit in group.edits.iter().rev() {
            match edit {
                Edit::Insert { pos, text } => {
                    self.raw_delete(*pos..*pos + text.len());
                }
                Edit::Delete { pos, text } => self.raw_insert(*pos, text),
            }
        }
        let cursor = group.cursor_before.min(self.text.len());
        self.history.redo.push(group);
        Some(cursor)
    }

    /// Re-applies the last undone step. Returns where the cursor should go.
    pub fn redo(&mut self) -> Option<usize> {
        self.history.open = false;
        let group = self.history.redo.pop()?;
        let mut cursor = 0;
        for edit in &group.edits {
            match edit {
                Edit::Insert { pos, text } => {
                    self.raw_insert(*pos, text);
                    cursor = pos + text.len();
                }
                Edit::Delete { pos, text } => {
                    self.raw_delete(*pos..*pos + text.len());
                    cursor = *pos;
                }
            }
        }
        self.history.undo.push(group);
        Some(cursor)
    }

    // ---- saving ------------------------------------------------------------

    /// Writes the Document to its path atomically (temp file + rename), so a
    /// memory-mapped original is never overwritten in place.
    pub fn save(&mut self) -> Result<()> {
        anyhow::ensure!(!self.read_only, "file is read-only (not valid UTF-8)");
        let path = self.path.clone().context("document has no file name")?;
        let dir = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let file_name = path.file_name().context("invalid file name")?.to_string_lossy();
        let tmp = dir.join(format!(".{file_name}.pe-{}.tmp", std::process::id()));

        let result = (|| -> Result<()> {
            let file = File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
            let mut w = BufWriter::with_capacity(1 << 20, file);
            self.text.write_to(&mut w)?;
            let file = w.into_inner().map_err(|e| e.into_error())?;
            file.sync_all()?;
            if let Ok(meta) = fs::metadata(&path) {
                fs::set_permissions(&tmp, meta.permissions())?;
            }
            fs::rename(&tmp, &path).with_context(|| format!("replacing {}", path.display()))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result?;

        self.history.open = false;
        self.history.saved_at = Some(self.history.undo.len());
        self.disk_identity = FileIdentity::of(&path);
        Ok(())
    }

    /// Edits that remove trailing spaces/tabs from every line and/or make the
    /// text end with exactly one line break (for save-time cleanups).
    pub fn cleanup_edits(&self, trim: bool, final_newline: bool) -> Vec<(Range<usize>, Vec<u8>)> {
        let mut edits = Vec::new();
        if self.large || self.text.is_empty_doc() {
            return edits;
        }
        let text = self.text_bytes();
        if trim {
            let mut start = 0;
            for line in text.split(|&b| b == b'\n') {
                let content = line.strip_suffix(b"\r").unwrap_or(line);
                let kept = content.iter().rposition(|&b| b != b' ' && b != b'\t').map_or(0, |i| i + 1);
                if kept < content.len() {
                    edits.push((start + kept..start + content.len(), Vec::new()));
                }
                start += line.len() + 1;
            }
        }
        if final_newline && !text.ends_with(b"\n") {
            edits.push((text.len()..text.len(), self.line_ending.as_bytes().to_vec()));
        }
        edits
    }

    /// Converts every line break to `to` as one undo step. Not available in
    /// Large file mode.
    pub fn convert_line_endings(&mut self, to: LineEnding, cursor_before: usize) {
        let text = self.text_bytes();
        let mut out = Vec::with_capacity(text.len());
        let mut i = 0;
        while i < text.len() {
            match text[i] {
                b'\r' if text.get(i + 1) == Some(&b'\n') => {
                    out.extend_from_slice(to.as_bytes());
                    i += 2;
                }
                b'\n' => {
                    out.extend_from_slice(to.as_bytes());
                    i += 1;
                }
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        self.line_ending = to;
        if out != text {
            self.break_undo_group();
            self.replace(0..text.len(), &out, cursor_before);
            self.break_undo_group();
        }
    }

    /// Finds the first match of `matcher` at or after `from` (wrapping around),
    /// or with `backward`, the last match ending at or before `from`.
    pub fn find(&self, matcher: &crate::search::Matcher, from: usize, backward: bool) -> Option<Range<usize>> {
        let len = self.text.len();
        if len == 0 {
            return None;
        }
        // Search in overlapping windows so huge Documents are never copied whole.
        // The overlap covers the longest possible match, so long queries also
        // match across a window boundary.
        const WINDOW: usize = 4 << 20;
        const BASE_OVERLAP: usize = 64 << 10;
        let window = WINDOW.max(matcher.max_len().saturating_mul(2));
        let overlap = BASE_OVERLAP.max(matcher.max_len().saturating_sub(1));
        let step = window.saturating_sub(overlap).max(1);
        let search = |range: Range<usize>, backward: bool| -> Option<Range<usize>> {
            if backward {
                let mut end = range.end;
                while end > range.start {
                    let start = end.saturating_sub(window).max(range.start);
                    let bytes = self.text.slice(start..end);
                    if let Some(m) = matcher.find_last(&bytes) {
                        return Some(start + m.start..start + m.end);
                    }
                    if start == range.start {
                        break;
                    }
                    end = (start + overlap).min(range.end);
                }
                None
            } else {
                let mut start = range.start;
                while start < range.end {
                    let end = (start + window).min(range.end);
                    let bytes = self.text.slice(start..end);
                    if let Some(m) = matcher.find(&bytes, 0) {
                        return Some(start + m.start..start + m.end);
                    }
                    if end == range.end {
                        break;
                    }
                    start += step;
                }
                None
            }
        };
        let from = from.min(len);
        if backward {
            search(0..from, true).or_else(|| search(from..len, true))
        } else {
            search(from..len, false).or_else(|| search(0..from, false))
        }
    }

    /// All matches of `matcher` (non-overlapping), for Replace All.
    pub fn find_all(&self, matcher: &crate::search::Matcher) -> Vec<Range<usize>> {
        let text = self.text_bytes();
        matcher.find_all(&text)
    }
}

fn is_continuation(b: u8) -> bool {
    b & 0b1100_0000 == 0b1000_0000
}

/// Whether `bytes` is valid UTF-8. When `truncated`, a character cut off at the
/// end of the sample is tolerated.
fn is_utf8_prefix(bytes: &[u8], truncated: bool) -> bool {
    match std::str::from_utf8(bytes) {
        Ok(_) => true,
        Err(e) => truncated && e.error_len().is_none(),
    }
}

fn detect_line_ending(sample: &[u8]) -> LineEnding {
    match memchr::memchr(b'\n', sample) {
        Some(i) if i > 0 && sample[i - 1] == b'\r' => LineEnding::CrLf,
        _ => LineEnding::Lf,
    }
}

/// Picks the indentation style used by most indented lines in `sample`, or
/// None when no line is indented.
fn detect_indent(sample: &[u8]) -> Option<Indent> {
    let mut tabs = 0;
    let mut space_widths = [0usize; 9];
    for line in sample.split(|&b| b == b'\n') {
        match line.first() {
            Some(b'\t') => tabs += 1,
            Some(b' ') => {
                let n = line.iter().take_while(|&&b| b == b' ').count();
                if line.get(n).is_some_and(|b| !b.is_ascii_whitespace()) {
                    for (w, count) in space_widths.iter_mut().enumerate().skip(2) {
                        if n % w == 0 {
                            *count += 1;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let spaced = space_widths[2];
    if tabs > spaced {
        return Some(Indent::Tabs);
    }
    if spaced == 0 {
        return None;
    }
    // Largest width that still explains (nearly) every space-indented line.
    let width = [8, 4, 2].into_iter().find(|&w| space_widths[w] * 10 >= spaced * 9).unwrap_or(4);
    Some(Indent::Spaces(width))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(s: &str) -> Document {
        Document::from_piece_table(None, PieceTable::from_bytes(s.as_bytes().to_vec()), false)
    }

    fn text(d: &Document) -> String {
        String::from_utf8(d.slice(0..d.len())).unwrap()
    }

    #[test]
    fn detects_line_endings() {
        assert_eq!(doc("a\r\nb").line_ending, LineEnding::CrLf);
        assert_eq!(doc("a\nb").line_ending, LineEnding::Lf);
        assert_eq!(doc("ab").line_ending, LineEnding::Lf);
    }

    #[test]
    fn detects_indentation() {
        assert_eq!(doc("fn a() {\n\tx;\n\ty;\n}").indent, Indent::Tabs);
        assert_eq!(doc("a:\n  b:\n    c: 1\n  d: 2\n").indent, Indent::Spaces(2));
        assert_eq!(doc("x\n    y\n        z\n    w\n").indent, Indent::Spaces(4));
        assert_eq!(doc("plain\ntext\n").indent, Indent::Spaces(4));
        assert_eq!(doc("plain\ntext\n").detected_indent, None);
        assert_eq!(doc("x\n\ty\n").detected_indent, Some(Indent::Tabs));
    }

    #[test]
    fn invalid_utf8_is_read_only() {
        let d = Document::from_piece_table(None, PieceTable::from_bytes(vec![b'a', 0xff, b'b']), false);
        assert!(d.read_only);
        assert!(!doc("ação").read_only);
    }

    #[test]
    fn crlf_lines_hide_terminator() {
        let d = doc("ab\r\ncd\r\n");
        assert_eq!(d.line_count(), 3);
        assert_eq!(d.line_bytes(0), b"ab");
        assert_eq!(d.content_end(0), 2);
        assert_eq!(d.next_boundary(2), 4);
        assert_eq!(d.prev_boundary(4), 2);
    }

    #[test]
    fn boundaries_skip_utf8_continuations() {
        let d = doc("aç€b");
        assert_eq!(d.next_boundary(0), 1);
        assert_eq!(d.next_boundary(1), 3);
        assert_eq!(d.next_boundary(3), 6);
        assert_eq!(d.prev_boundary(6), 3);
        assert_eq!(d.prev_boundary(3), 1);
    }

    #[test]
    fn undo_redo_and_dirty_tracking() {
        let mut d = doc("hello");
        assert!(!d.is_dirty());
        d.insert(5, b" ", 5);
        d.insert(6, b"world", 6);
        assert!(d.is_dirty());
        assert_eq!(text(&d), "hello world");

        // Both inserts happened without a break, so they form one step.
        assert_eq!(d.undo(), Some(5));
        assert_eq!(text(&d), "hello");
        assert!(!d.is_dirty());

        assert_eq!(d.redo(), Some(11));
        assert_eq!(text(&d), "hello world");

        d.break_undo_group();
        d.delete(0..6, 0);
        assert_eq!(text(&d), "world");
        d.undo();
        assert_eq!(text(&d), "hello world");
        d.undo();
        assert_eq!(text(&d), "hello");
        assert_eq!(d.undo(), None);
    }

    #[test]
    fn branching_history_keeps_the_save_point_when_still_reachable() {
        let mut d = doc("a");
        d.insert(1, b"b", 1);
        d.break_undo_group();
        d.undo();
        assert!(!d.is_dirty());
        d.insert(1, b"c", 1);
        assert!(d.is_dirty());
        d.undo();
        assert!(!d.is_dirty(), "back at the saved text");
    }

    #[test]
    fn save_point_lost_when_its_branch_is_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        fs::write(&path, "a").unwrap();
        let mut d = Document::open(&path).unwrap();
        d.insert(1, b"b", 1);
        d.save().unwrap(); // saved at depth 1: "ab"
        d.undo(); // "a"
        d.insert(1, b"c", 1); // "ac": the saved "ab" is no longer reachable
        d.undo(); // "a"
        assert!(d.is_dirty(), "\"a\" differs from the saved \"ab\"");
    }

    #[test]
    fn changes_report_positions_for_inserts_deletes_and_undo() {
        let mut d = doc("ab\ncd");
        d.insert(4, b"X\nY", 4);
        let c = d.take_changes();
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].start, c[0].old_end, c[0].new_end), (4, 4, 7));
        assert_eq!(c[0].start_pos, LinePos { line: 1, col: 1 });
        assert_eq!(c[0].new_end_pos, LinePos { line: 2, col: 1 });

        d.delete(1..5, 0); // removes "b\ncX"
        let c = d.take_changes();
        assert_eq!(c[0].old_end_pos, LinePos { line: 1, col: 2 });
        assert_eq!(c[0].removed, b"b\ncX");

        d.undo();
        let c = d.take_changes();
        assert_eq!(c.len(), 2, "undo reports each reverted edit");
        assert!(d.version >= 4);
    }

    #[test]
    fn find_wraps_and_goes_backward() {
        let d = doc("foo bar foo baz");
        let m = crate::search::FindOptions { query: "foo".into(), match_case: true, ..Default::default() }.build().unwrap();
        assert_eq!(d.find(&m, 1, false), Some(8..11));
        assert_eq!(d.find(&m, 12, false), Some(0..3), "wraps to the start");
        assert_eq!(d.find(&m, 8, true), Some(0..3));
        assert_eq!(d.find(&m, 2, true), Some(8..11), "wraps to the end");
        assert_eq!(d.find_all(&m), vec![0..3, 8..11]);
    }

    #[test]
    fn convert_line_endings_is_one_undo_step() {
        let mut d = doc("a\nb\r\nc");
        d.convert_line_endings(LineEnding::CrLf, 0);
        assert_eq!(text(&d), "a\r\nb\r\nc");
        d.undo();
        assert_eq!(text(&d), "a\nb\r\nc");
    }

    #[test]
    fn save_is_atomic_and_clears_dirty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        fs::write(&path, "one\n").unwrap();
        let mut d = Document::open(&path).unwrap();
        d.insert(4, b"two\n", 4);
        assert!(d.is_dirty());
        d.save().unwrap();
        assert!(!d.is_dirty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        let leftovers: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "temp file must be renamed away");
    }

    #[test]
    fn opening_missing_file_creates_it_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.txt");
        let mut d = Document::open(&path).unwrap();
        assert_eq!(d.len(), 0);
        d.insert(0, b"hi", 0);
        d.save().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "hi");
    }

    #[test]
    fn read_only_documents_refuse_to_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bin");
        fs::write(&path, [0xffu8, 0xfe]).unwrap();
        let mut d = Document::open(&path).unwrap();
        assert!(d.read_only);
        assert!(d.save().is_err());
    }

    /// Opens a 1 GB file and reports timings. Run with:
    /// `cargo test --release -- --ignored --nocapture open_1gb`
    #[test]
    #[ignore]
    fn open_1gb_timing() {
        use std::io::Write as _;
        // Set PE_BENCH_FILE to reuse an existing file (and test a warm page cache).
        let dir = tempfile::tempdir().unwrap();
        let path = match std::env::var_os("PE_BENCH_FILE") {
            Some(p) => PathBuf::from(p),
            None => {
                let path = dir.path().join("big.txt");
                let mut w = BufWriter::new(File::create(&path).unwrap());
                let line = b"The quick brown fox jumps over the lazy dog, 0123456789 abcdefghij\n";
                for _ in 0..(1usize << 30) / line.len() {
                    w.write_all(line).unwrap();
                }
                path
            }
        };
        let t = Instant::now();
        let map = unsafe { Mmap::map(&File::open(&path).unwrap()) }.unwrap();
        let mapped = t.elapsed();
        let t = Instant::now();
        drop(PieceTable::new(Original::Mapped(map)));
        eprintln!("mmap {mapped:?}, index {:?}", t.elapsed());
        let t = Instant::now();
        let d = Document::open(&path).unwrap();
        let opened = t.elapsed();
        let t = Instant::now();
        let first_screen: usize = (0..50).map(|l| d.line_bytes(l).len()).sum();
        let screen = t.elapsed();
        let t = Instant::now();
        let last = d.line_count() - 1;
        let end_screen: usize = (last - 50..last).map(|l| d.line_bytes(l).len()).sum();
        let jump = t.elapsed();
        assert!(d.large && first_screen > 0 && end_screen > 0);
        eprintln!("1 GB, {} lines: open {opened:?}, first screen {screen:?}, last screen {jump:?}", d.line_count());
    }
}
