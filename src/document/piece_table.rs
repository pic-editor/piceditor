//! Piece table text storage.
//!
//! The original file contents are never copied: they live in an [`Original`]
//! (owned bytes or a memory map). Inserted text is appended to `add`, and the
//! document is described by an ordered list of [`Piece`]s pointing into either
//! buffer. Every piece caches its newline count so line lookups only scan
//! inside a single piece.

use std::io::{self, Write};
use std::ops::{Deref, Range};

use memmap2::Mmap;

/// Backing storage for the file contents as they were when opened.
pub enum Original {
    Owned(Vec<u8>),
    Mapped(Mmap),
}

impl Deref for Original {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Original::Owned(v) => v,
            Original::Mapped(m) => m,
        }
    }
}

/// The original buffer is indexed in fixed-size blocks, so rank/select queries
/// never scan more than one block.
const BLOCK: usize = 64 * 1024;

/// Buffers smaller than this are indexed on the calling thread.
const PARALLEL_MIN: usize = 16 * 1024 * 1024;

/// Block-level newline index over an immutable buffer.
struct NewlineIndex {
    /// `before[i]` is the number of newlines in `buf[..i * BLOCK]`; the last
    /// entry is the total.
    before: Vec<usize>,
}

impl NewlineIndex {
    fn build(buf: &[u8]) -> Self {
        let blocks: Vec<&[u8]> = buf.chunks(BLOCK).collect();
        let mut counts = vec![0usize; blocks.len()];
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        if buf.len() < PARALLEL_MIN || threads == 1 {
            for (c, b) in counts.iter_mut().zip(&blocks) {
                *c = count_newlines(b);
            }
        } else {
            let per_thread = blocks.len().div_ceil(threads);
            std::thread::scope(|s| {
                for (cs, bs) in counts.chunks_mut(per_thread).zip(blocks.chunks(per_thread)) {
                    s.spawn(move || {
                        for (c, b) in cs.iter_mut().zip(bs) {
                            *c = count_newlines(b);
                        }
                    });
                }
            });
        }
        let mut before = Vec::with_capacity(counts.len() + 1);
        let mut acc = 0;
        before.push(0);
        for c in counts {
            acc += c;
            before.push(acc);
        }
        NewlineIndex { before }
    }

    /// Number of newlines in `buf[..pos]`.
    fn rank(&self, buf: &[u8], pos: usize) -> usize {
        let b = pos / BLOCK;
        self.before[b] + count_newlines(&buf[b * BLOCK..pos])
    }

    /// Byte offset of newline number `k` (0-based). Caller guarantees it exists.
    fn select(&self, buf: &[u8], k: usize) -> usize {
        // Block `b` holds newline `k` when before[b] <= k < before[b + 1].
        let b = self.before.partition_point(|&c| c <= k) - 1;
        let start = b * BLOCK;
        start + nth_newline(&buf[start..], k - self.before[b]).expect("newline index out of sync")
    }
}

fn count_newlines(bytes: &[u8]) -> usize {
    bytecount::count(bytes, b'\n')
}

fn nth_newline(bytes: &[u8], n: usize) -> Option<usize> {
    memchr::memchr_iter(b'\n', bytes).nth(n)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Original,
    Add,
}

#[derive(Clone, Copy, Debug)]
struct Piece {
    source: Source,
    start: usize,
    len: usize,
    newlines: usize,
}

pub struct PieceTable {
    original: Original,
    original_index: NewlineIndex,
    add: Vec<u8>,
    pieces: Vec<Piece>,
    len: usize,
    newlines: usize,
}

impl PieceTable {
    pub fn new(original: Original) -> Self {
        let original_index = NewlineIndex::build(&original);
        let len = original.len();
        let newlines = original_index.rank(&original, len);
        let pieces = if len == 0 { Vec::new() } else { vec![Piece { source: Source::Original, start: 0, len, newlines }] };
        PieceTable { original, original_index, add: Vec::new(), pieces, len, newlines }
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self::new(Original::Owned(bytes))
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty_doc(&self) -> bool {
        self.len == 0
    }

    /// Number of lines; an empty document has one (empty) line.
    pub fn line_count(&self) -> usize {
        self.newlines + 1
    }

    fn buf(&self, source: Source) -> &[u8] {
        match source {
            Source::Original => &self.original,
            Source::Add => &self.add,
        }
    }

    fn piece_bytes(&self, p: &Piece) -> &[u8] {
        &self.buf(p.source)[p.start..p.start + p.len]
    }

    /// Newlines inside `p` within its first `upto` bytes.
    fn piece_rank(&self, p: &Piece, upto: usize) -> usize {
        match p.source {
            Source::Original => {
                self.original_index.rank(&self.original, p.start + upto) - self.original_index.rank(&self.original, p.start)
            }
            Source::Add => count_newlines(&self.add[p.start..p.start + upto]),
        }
    }

    /// Offset within `p` of its `n`-th newline (0-based). Caller guarantees `n < p.newlines`.
    fn piece_select(&self, p: &Piece, n: usize) -> usize {
        match p.source {
            Source::Original => {
                let before = self.original_index.rank(&self.original, p.start);
                self.original_index.select(&self.original, before + n) - p.start
            }
            Source::Add => nth_newline(self.piece_bytes(p), n).expect("piece newline count out of sync"),
        }
    }

    fn make_piece(&self, source: Source, start: usize, len: usize) -> Piece {
        let mut p = Piece { source, start, len, newlines: 0 };
        p.newlines = self.piece_rank(&p, len);
        p
    }

    /// Finds the piece containing `pos`: returns (piece index, offset inside it).
    /// `pos == len` maps to (pieces.len(), 0).
    fn locate(&self, pos: usize) -> (usize, usize) {
        let mut acc = 0;
        for (i, p) in self.pieces.iter().enumerate() {
            if pos < acc + p.len {
                return (i, pos - acc);
            }
            acc += p.len;
        }
        (self.pieces.len(), 0)
    }

    pub fn insert(&mut self, pos: usize, text: &[u8]) {
        assert!(pos <= self.len, "insert out of bounds");
        if text.is_empty() {
            return;
        }
        let add_start = self.add.len();
        self.add.extend_from_slice(text);
        let inserted_newlines = count_newlines(text);
        self.len += text.len();
        self.newlines += inserted_newlines;

        let (idx, offset) = self.locate(pos);

        // Fast path for typing: extend the previous piece if it ends exactly
        // where we are inserting and at the end of the add buffer.
        if offset == 0 && idx > 0 {
            let prev = &mut self.pieces[idx - 1];
            if prev.source == Source::Add && prev.start + prev.len == add_start {
                prev.len += text.len();
                prev.newlines += inserted_newlines;
                return;
            }
        }

        let new_piece = Piece { source: Source::Add, start: add_start, len: text.len(), newlines: inserted_newlines };
        if offset == 0 {
            self.pieces.insert(idx, new_piece);
        } else {
            let p = self.pieces[idx];
            let left = self.make_piece(p.source, p.start, offset);
            let right = Piece { source: p.source, start: p.start + offset, len: p.len - offset, newlines: p.newlines - left.newlines };
            self.pieces.splice(idx..=idx, [left, new_piece, right]);
        }
    }

    pub fn delete(&mut self, range: Range<usize>) {
        assert!(range.start <= range.end && range.end <= self.len, "delete out of bounds");
        if range.is_empty() {
            return;
        }
        let (first, first_off) = self.locate(range.start);
        let (last, last_off) = self.locate(range.end);

        let mut replacement = Vec::with_capacity(2);
        if first_off > 0 {
            let p = self.pieces[first];
            replacement.push(self.make_piece(p.source, p.start, first_off));
        }
        // If `range.end` falls inside a piece, keep that piece's tail. Otherwise
        // `last` is the first untouched piece (or pieces.len() at the end).
        let removed_end = if last_off > 0 {
            let p = self.pieces[last];
            replacement.push(self.make_piece(p.source, p.start + last_off, p.len - last_off));
            last + 1
        } else {
            last
        };

        let removed_newlines: usize = self.pieces[first..removed_end].iter().map(|p| p.newlines).sum::<usize>()
            - replacement.iter().map(|p| p.newlines).sum::<usize>();
        self.pieces.splice(first..removed_end, replacement);
        self.len -= range.len();
        self.newlines -= removed_newlines;
    }

    /// Calls `f` with each contiguous chunk of bytes in `range`, in order.
    pub fn for_each_chunk(&self, range: Range<usize>, mut f: impl FnMut(&[u8])) {
        assert!(range.start <= range.end && range.end <= self.len, "range out of bounds");
        if range.is_empty() {
            return;
        }
        let (mut idx, mut offset) = self.locate(range.start);
        let mut remaining = range.len();
        while remaining > 0 {
            let p = &self.pieces[idx];
            let bytes = self.piece_bytes(p);
            let take = (p.len - offset).min(remaining);
            f(&bytes[offset..offset + take]);
            remaining -= take;
            idx += 1;
            offset = 0;
        }
    }

    pub fn slice(&self, range: Range<usize>) -> Vec<u8> {
        let mut out = Vec::with_capacity(range.len());
        self.for_each_chunk(range, |c| out.extend_from_slice(c));
        out
    }

    /// The bytes from `pos` to the end of the piece containing it.
    pub fn chunk_at(&self, pos: usize) -> &[u8] {
        if pos >= self.len {
            return &[];
        }
        let (idx, off) = self.locate(pos);
        &self.piece_bytes(&self.pieces[idx])[off..]
    }

    pub fn byte_at(&self, pos: usize) -> Option<u8> {
        if pos >= self.len {
            return None;
        }
        let (idx, off) = self.locate(pos);
        Some(self.piece_bytes(&self.pieces[idx])[off])
    }

    /// Byte offset where `line` (0-based) starts. `line` is clamped to the last line.
    pub fn line_start(&self, line: usize) -> usize {
        if line == 0 {
            return 0;
        }
        let line = line.min(self.newlines);
        // We need the position right after newline number `line - 1`.
        let mut want = line - 1;
        let mut acc = 0;
        for p in &self.pieces {
            if want < p.newlines {
                return acc + self.piece_select(p, want) + 1;
            }
            want -= p.newlines;
            acc += p.len;
        }
        unreachable!("line index out of sync")
    }

    /// Byte offset of the end of `line`, excluding its `\n` (but including any `\r`).
    pub fn line_end(&self, line: usize) -> usize {
        if line >= self.newlines { self.len } else { self.line_start(line + 1) - 1 }
    }

    /// Line (0-based) containing byte offset `pos`.
    pub fn line_of(&self, pos: usize) -> usize {
        let pos = pos.min(self.len);
        let mut acc = 0;
        let mut lines = 0;
        for p in &self.pieces {
            if pos < acc + p.len {
                return lines + self.piece_rank(p, pos - acc);
            }
            acc += p.len;
            lines += p.newlines;
        }
        lines
    }

    pub fn write_to(&self, w: &mut impl Write) -> io::Result<()> {
        for p in &self.pieces {
            w.write_all(self.piece_bytes(p))?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn to_vec(&self) -> Vec<u8> {
        self.slice(0..self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(s: &str) -> PieceTable {
        PieceTable::from_bytes(s.as_bytes().to_vec())
    }

    fn text(t: &PieceTable) -> String {
        String::from_utf8(t.to_vec()).unwrap()
    }

    #[test]
    fn empty_document_has_one_line() {
        let t = pt("");
        assert_eq!(t.len(), 0);
        assert_eq!(t.line_count(), 1);
        assert_eq!(t.line_start(0), 0);
        assert_eq!(t.line_end(0), 0);
    }

    #[test]
    fn insert_middle_start_end() {
        let mut t = pt("hello world");
        t.insert(5, b",");
        t.insert(0, b">> ");
        t.insert(t.len(), b"!");
        assert_eq!(text(&t), ">> hello, world!");
    }

    #[test]
    fn sequential_typing_extends_one_piece() {
        let mut t = pt("ab");
        for (i, c) in "xyz".bytes().enumerate() {
            t.insert(1 + i, &[c]);
        }
        assert_eq!(text(&t), "axyzb");
        assert_eq!(t.pieces.len(), 3);
    }

    #[test]
    fn delete_across_pieces() {
        let mut t = pt("0123456789");
        t.insert(5, b"abc"); // 01234abc56789
        t.delete(3..9); // 012 + 6789
        assert_eq!(text(&t), "0126789");
        t.delete(0..t.len());
        assert_eq!(text(&t), "");
        assert_eq!(t.line_count(), 1);
    }

    #[test]
    fn delete_to_end_and_from_start() {
        let mut t = pt("abc\ndef\nghi");
        t.delete(7..11);
        assert_eq!(text(&t), "abc\ndef");
        t.delete(0..4);
        assert_eq!(text(&t), "def");
        assert_eq!(t.line_count(), 1);
    }

    #[test]
    fn line_queries_track_edits() {
        let mut t = pt("one\ntwo\nthree");
        assert_eq!(t.line_count(), 3);
        assert_eq!(t.line_start(1), 4);
        assert_eq!(t.line_end(1), 7);
        assert_eq!(t.line_start(2), 8);
        assert_eq!(t.line_end(2), 13);
        assert_eq!(t.line_of(0), 0);
        assert_eq!(t.line_of(4), 1);
        assert_eq!(t.line_of(3), 0); // the '\n' belongs to line 0
        assert_eq!(t.line_of(13), 2);

        t.insert(4, b"1.5\n");
        assert_eq!(text(&t), "one\n1.5\ntwo\nthree");
        assert_eq!(t.line_count(), 4);
        assert_eq!(t.line_start(2), 8);
        assert_eq!(t.line_of(9), 2);

        t.delete(3..8); // join "one" + "two"
        assert_eq!(text(&t), "onetwo\nthree");
        assert_eq!(t.line_count(), 2);
        assert_eq!(t.line_start(1), 7);
    }

    #[test]
    fn index_works_across_many_blocks() {
        // ~10 bytes per line, so this spans several index blocks.
        let n = BLOCK / 2 + 17;
        let s: String = (0..n).map(|i| format!("line {i}\n")).collect();
        assert!(s.len() > BLOCK * 3);
        let mut t = pt(&s);
        assert_eq!(t.line_count(), n + 1);
        let at_block_edge = t.line_of(BLOCK);
        for line in [0, 1, at_block_edge - 1, at_block_edge, at_block_edge + 1, n / 2, n - 1] {
            let start = t.line_start(line);
            let end = t.line_end(line);
            assert_eq!(t.slice(start..end), format!("line {line}").into_bytes());
            assert_eq!(t.line_of(start), line);
            assert_eq!(t.line_of(end), line);
        }
        // Split the original piece deep inside the file and re-check.
        let l = n / 2;
        let mid = t.line_start(l);
        t.insert(mid, b"inserted\n");
        assert_eq!(t.slice(t.line_start(l)..t.line_end(l)), b"inserted");
        assert_eq!(t.slice(t.line_start(l + 1)..t.line_end(l + 1)), format!("line {l}").into_bytes());
        assert_eq!(t.line_count(), n + 2);
    }

    /// Random edits checked against a plain `Vec<u8>` model.
    #[test]
    fn matches_vec_model_under_random_edits() {
        let mut seed: u64 = 0x9E3779B97F4A7C15;
        let mut rand = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n.max(1) as u64) as usize
        };
        let initial = b"alpha\nbeta\ngamma\n\ndelta".to_vec();
        let mut model = initial.clone();
        let mut t = PieceTable::from_bytes(initial);
        let alphabet = b"ab\nc\r\n";
        for _ in 0..2000 {
            if rand(3) > 0 || model.is_empty() {
                let pos = rand(model.len() + 1);
                let len = 1 + rand(4);
                let ins: Vec<u8> = (0..len).map(|_| alphabet[rand(alphabet.len())]).collect();
                model.splice(pos..pos, ins.iter().copied());
                t.insert(pos, &ins);
            } else {
                let a = rand(model.len());
                let b = (a + 1 + rand(6)).min(model.len());
                model.drain(a..b);
                t.delete(a..b);
            }
            assert_eq!(t.len(), model.len());
        }
        assert_eq!(t.to_vec(), model);
        let lines: Vec<&[u8]> = model.split(|&b| b == b'\n').collect();
        assert_eq!(t.line_count(), lines.len());
        for (i, l) in lines.iter().enumerate() {
            assert_eq!(&t.slice(t.line_start(i)..t.line_end(i)), l, "line {i}");
        }
    }
}
