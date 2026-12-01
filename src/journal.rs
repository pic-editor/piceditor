//! Recovery journal: unsaved edits of a Document, written apart from
//! its file so they survive crashes and Hot exits.
//!
//! Format: JSON lines. The first line is a [`Header`] describing the base text
//! the edits apply to; every following line is one [`Op`]. Ops are appended
//! (debounced by the App) and fsynced.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::document::{Document, FileIdentity, LineEnding, TextChange};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredIdentity {
    pub size: u64,
    pub modified_ns: Option<u128>,
}

impl From<FileIdentity> for StoredIdentity {
    fn from(id: FileIdentity) -> Self {
        StoredIdentity { size: id.size, modified_ns: id.modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()) }
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Header {
    pub v: u32,
    pub path: Option<PathBuf>,
    /// Identity of the file the ops apply to, when they apply to a file on disk.
    pub identity: Option<StoredIdentity>,
    /// The base text itself (base64), kept for files below the Large file mode
    /// threshold so edits can be recovered even if the file changed.
    pub base: Option<String>,
    pub crlf: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Op {
    /// Start byte.
    pub s: usize,
    /// Number of bytes removed.
    pub r: usize,
    /// Inserted bytes (base64).
    pub i: String,
}

impl Op {
    fn from_change(c: &TextChange) -> Self {
        Op { s: c.start, r: c.old_end - c.start, i: crate::clipboard::base64(&c.inserted) }
    }
}

/// Reconstructs the text before `changes` were applied to `now`.
fn text_before(now: &[u8], changes: &[TextChange]) -> Vec<u8> {
    let mut text = now.to_vec();
    for c in changes.iter().rev() {
        text.splice(c.start..c.new_end, c.removed.iter().copied());
    }
    text
}

/// Appends a Document's edits to its journal file.
pub struct JournalWriter {
    path: PathBuf,
    file: Option<File>,
    header: Option<Header>,
    pending: Vec<Op>,
    pub last_change: Option<Instant>,
}

impl JournalWriter {
    /// Prepares a journal for `doc`, whose `changes` were just drained. Nothing
    /// is written until [`flush`](Self::flush).
    pub fn start(path: PathBuf, doc: &Document, changes: &[TextChange]) -> Self {
        let base = (!doc.large).then(|| crate::clipboard::base64(&text_before(&doc.text_bytes(), changes)));
        let header = Header {
            v: 1,
            path: doc.path().map(Path::to_path_buf),
            identity: doc.disk_identity.map(Into::into),
            base,
            crlf: doc.line_ending == LineEnding::CrLf,
        };
        let mut w = JournalWriter { path, file: None, header: Some(header), pending: Vec::new(), last_change: None };
        w.record(changes);
        w
    }

    pub fn record(&mut self, changes: &[TextChange]) {
        if changes.is_empty() {
            return;
        }
        self.pending.extend(changes.iter().map(Op::from_change));
        self.last_change = Some(Instant::now());
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty() || self.header.is_some()
    }

    /// Writes pending ops and fsyncs.
    pub fn flush(&mut self) -> Result<()> {
        if !self.has_pending() {
            return Ok(());
        }
        if self.file.is_none() {
            if let Some(dir) = self.path.parent() {
                fs::create_dir_all(dir)?;
            }
            self.file = Some(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)
                    .with_context(|| format!("opening {}", self.path.display()))?,
            );
        }
        let mut buf = Vec::new();
        if let Some(h) = self.header.take() {
            serde_json::to_writer(&mut buf, &h)?;
            buf.push(b'\n');
        }
        for op in self.pending.drain(..) {
            serde_json::to_writer(&mut buf, &op)?;
            buf.push(b'\n');
        }
        let file = self.file.as_mut().unwrap();
        file.write_all(&buf)?;
        file.sync_data()?;
        Ok(())
    }

    /// Deletes the journal (the Document was saved or is clean again).
    pub fn discard(self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Result of reading a journal back.
pub enum Recovered {
    /// Edits replayed onto the file they were made against.
    File(Document),
    /// The file changed since; the recovered text opens as an Untitled document.
    Detached { original: Option<PathBuf>, doc: Document },
}

/// Rebuilds the Document a journal describes.
pub fn recover(journal: &Path, large_threshold: u64) -> Result<Recovered> {
    let reader = BufReader::new(File::open(journal)?);
    let mut lines = reader.lines();
    let header: Header = serde_json::from_str(&lines.next().context("empty journal")??)?;
    let mut ops = Vec::new();
    for line in lines {
        // A torn final line (crash mid-write) is skipped.
        match line.ok().and_then(|l| serde_json::from_str::<Op>(&l).ok()) {
            Some(op) => ops.push(op),
            None => break,
        }
    }

    let on_disk = header.path.as_deref().and_then(FileIdentity::of).map(StoredIdentity::from);
    let matches_disk = header.path.is_some() && header.identity.is_some() && on_disk == header.identity;
    let new_unsaved_file = header.path.is_some() && header.identity.is_none() && on_disk.is_none();

    let mut doc = if matches_disk {
        Document::open_with(header.path.as_deref().unwrap(), large_threshold)?
    } else if let Some(base) = &header.base {
        Document::from_bytes(None, crate::clipboard::base64_decode(base).context("corrupt journal base")?)
    } else {
        anyhow::bail!(
            "{} changed on disk; its unsaved edits can't be replayed",
            header.path.as_deref().map_or_else(|| "file".into(), |p| p.display().to_string())
        );
    };
    for op in &ops {
        let inserted = crate::clipboard::base64_decode(&op.i).context("corrupt journal op")?;
        anyhow::ensure!(op.s + op.r <= doc.len(), "journal op out of range");
        doc.replace(op.s..op.s + op.r, &inserted, op.s);
    }
    doc.break_undo_group();
    if header.crlf {
        doc.line_ending = LineEnding::CrLf;
    }
    doc.mark_dirty();
    if matches_disk || new_unsaved_file {
        if let Some(p) = header.path {
            doc.set_path(p);
            if matches_disk {
                doc.disk_identity = FileIdentity::of(doc.path().unwrap());
            }
        }
        Ok(Recovered::File(doc))
    } else {
        Ok(Recovered::Detached { original: header.path, doc })
    }
}

/// A unique name for a new journal file.
pub fn new_journal_id(tab: u64) -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{}-{}-{}", std::process::id(), tab, nanos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_and_recover(doc: &mut Document, dir: &Path, edit: impl FnOnce(&mut Document)) -> Recovered {
        edit(doc);
        let changes = doc.take_changes();
        let jpath = dir.join("j.journal");
        let mut w = JournalWriter::start(jpath.clone(), doc, &changes);
        w.flush().unwrap();
        doc.insert(0, b">", 0);
        w.record(&doc.take_changes());
        w.flush().unwrap();
        recover(&jpath, 50 << 20).unwrap()
    }

    #[test]
    fn replays_onto_unchanged_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "hello\n").unwrap();
        let mut doc = Document::open(&file).unwrap();
        let r = write_and_recover(&mut doc, dir.path(), |d| d.insert(5, b" world", 5));
        let Recovered::File(d) = r else { panic!("expected File") };
        assert_eq!(d.text_bytes(), b">hello world\n");
        assert_eq!(d.path(), Some(file.as_path()));
        assert!(d.is_dirty());
    }

    #[test]
    fn detaches_when_file_changed_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "one").unwrap();
        let mut doc = Document::open(&file).unwrap();
        let r = {
            doc.insert(3, b" two", 3);
            let changes = doc.take_changes();
            let jpath = dir.path().join("j.journal");
            let mut w = JournalWriter::start(jpath.clone(), &doc, &changes);
            w.flush().unwrap();
            fs::write(&file, "something else entirely").unwrap();
            recover(&jpath, 50 << 20).unwrap()
        };
        let Recovered::Detached { original, doc } = r else { panic!("expected Detached") };
        assert_eq!(original.as_deref(), Some(file.as_path()));
        assert_eq!(doc.text_bytes(), b"one two");
        assert_eq!(doc.path(), None);
    }

    #[test]
    fn recovers_untitled_documents_and_ignores_torn_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mut doc = Document::untitled();
        let jpath = dir.path().join("u.journal");
        doc.insert(0, b"draft", 0);
        let changes = doc.take_changes();
        let mut w = JournalWriter::start(jpath.clone(), &doc, &changes);
        w.flush().unwrap();
        OpenOptions::new().append(true).open(&jpath).unwrap().write_all(b"{\"s\":0,\"r\"").unwrap();
        let Recovered::Detached { doc, .. } = recover(&jpath, 50 << 20).unwrap() else { panic!() };
        assert_eq!(doc.text_bytes(), b"draft");
    }

    #[test]
    fn deletes_and_undo_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "abcdef").unwrap();
        let mut doc = Document::open(&file).unwrap();
        let r = write_and_recover(&mut doc, dir.path(), |d| {
            d.delete(1..3, 1);
            d.break_undo_group();
            d.insert(0, b"X", 0);
            d.undo();
        });
        let Recovered::File(d) = r else { panic!() };
        assert_eq!(d.text_bytes(), b">adef");
    }
}
