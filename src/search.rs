//! Searching: Find options → Matcher (literal or regex), Quick open's fuzzy
//! matcher and file list, and the background Find in Project worker.

use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use memchr::memmem;
use regex::bytes::{Regex, RegexBuilder};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindOptions {
    pub query: String,
    pub match_case: bool,
    pub whole_word: bool,
    pub regex: bool,
}

impl FindOptions {
    /// Queries up to this size use the regex engine (fast and Unicode-aware).
    /// Longer literal queries use LiteralMatcher, which has no size limit.
    const REGEX_LITERAL_LIMIT: usize = 8 << 10;

    /// Builds a Matcher: a regex when `regex` is set (or the literal query is
    /// short), otherwise a literal search without a size limit.
    pub fn build(&self) -> Result<Matcher, String> {
        if self.query.is_empty() {
            return Err("Nothing to find".into());
        }
        if !self.regex && self.query.len() > Self::REGEX_LITERAL_LIMIT {
            return Ok(Matcher::Literal(LiteralMatcher::new(&self.query, !self.match_case, self.whole_word)));
        }
        let mut pattern = if self.regex { self.query.clone() } else { regex::escape(&self.query) };
        if self.whole_word {
            pattern = format!(r"\b(?:{pattern})\b");
        }
        RegexBuilder::new(&pattern)
            .case_insensitive(!self.match_case)
            .multi_line(true)
            .build()
            .map(|re| Matcher::Regex { re, expand: self.regex })
            .map_err(|e| format!("Invalid pattern: {e}"))
    }
}

/// A compiled Find query: a literal matcher for plain text or a regex.
#[derive(Clone, Debug)]
pub enum Matcher {
    Literal(LiteralMatcher),
    /// `expand` is true when the user asked for regex replacements.
    Regex {
        re: Regex,
        expand: bool,
    },
}

impl Matcher {
    /// Longest possible match in bytes, used to overlap search windows.
    pub fn max_len(&self) -> usize {
        match self {
            Matcher::Literal(m) => m.needle.len(),
            Matcher::Regex { .. } => 0,
        }
    }

    /// First match starting at or after `from`.
    pub fn find(&self, hay: &[u8], from: usize) -> Option<Range<usize>> {
        match self {
            Matcher::Literal(m) => m.find_from(hay, from),
            Matcher::Regex { re, .. } if from <= hay.len() => {
                re.find_iter(&hay[from..]).find(|m| !m.is_empty()).map(|m| from + m.start()..from + m.end())
            }
            Matcher::Regex { .. } => None,
        }
    }

    /// Last non-overlapping match in `hay`.
    pub fn find_last(&self, hay: &[u8]) -> Option<Range<usize>> {
        match self {
            Matcher::Literal(m) => m.find_last(hay),
            Matcher::Regex { re, .. } => re.find_iter(hay).filter(|m| !m.is_empty()).last().map(|m| m.range()),
        }
    }

    /// Every non-overlapping match in `hay`.
    pub fn find_all(&self, hay: &[u8]) -> Vec<Range<usize>> {
        match self {
            Matcher::Literal(m) => m.find_all(hay),
            Matcher::Regex { re, .. } => re.find_iter(hay).filter(|m| !m.is_empty()).map(|m| m.range()).collect(),
        }
    }

    /// Expands `$1`-style groups for a regex, or returns the literal text.
    pub fn replacement(&self, matched: &[u8], with: &str) -> Vec<u8> {
        match self {
            Matcher::Regex { re, expand: true } => {
                let mut out = Vec::new();
                if let Some(caps) = re.captures(matched) {
                    caps.expand(with.as_bytes(), &mut out);
                }
                out
            }
            Matcher::Literal(_) | Matcher::Regex { expand: false, .. } => with.as_bytes().to_vec(),
        }
    }
}

/// A literal byte search with optional case-insensitive matching. Unlike a
/// regex built from the query, this has no size limit and handles long text.
#[derive(Clone, Debug)]
pub struct LiteralMatcher {
    needle: Vec<u8>,
    /// The lowercased needle, used when `ignore_case`.
    folded: Vec<u8>,
    /// First and last chars of the query, for the whole-word boundary check.
    first: Option<char>,
    last: Option<char>,
    ignore_case: bool,
    whole_word: bool,
}

impl LiteralMatcher {
    fn new(query: &str, ignore_case: bool, whole_word: bool) -> Self {
        let needle = query.as_bytes().to_vec();
        let folded = if ignore_case { fold(&needle).bytes } else { Vec::new() };
        LiteralMatcher { needle, folded, first: query.chars().next(), last: query.chars().next_back(), ignore_case, whole_word }
    }

    fn find_from(&self, hay: &[u8], from: usize) -> Option<Range<usize>> {
        if self.needle.is_empty() || from > hay.len() {
            return None;
        }
        let mut found = None;
        self.scan(hay, from, |range| {
            found = Some(range);
            false
        });
        found
    }

    fn find_last(&self, hay: &[u8]) -> Option<Range<usize>> {
        if self.needle.is_empty() {
            return None;
        }
        let mut last = None;
        self.scan(hay, 0, |range| {
            last = Some(range);
            true
        });
        last
    }

    fn find_all(&self, hay: &[u8]) -> Vec<Range<usize>> {
        let mut all = Vec::new();
        if self.needle.is_empty() {
            return all;
        }
        self.scan(hay, 0, |range| {
            all.push(range);
            true
        });
        all
    }

    /// Calls `f` for each non-overlapping match starting at or after `from`.
    /// `f` returns false to stop.
    fn scan(&self, hay: &[u8], from: usize, mut f: impl FnMut(Range<usize>) -> bool) {
        if self.ignore_case {
            let folded = fold(hay);
            let finder = memmem::Finder::new(&self.folded);
            let mut pos = folded_offset(&folded, from);
            while pos <= folded.bytes.len() {
                let Some(rel) = finder.find(&folded.bytes[pos..]) else { break };
                let start = pos + rel;
                let range = source_start(&folded, start)..source_end(&folded, start + self.folded.len());
                if self.word_ok(hay, &range) {
                    if !f(range) {
                        return;
                    }
                    pos = start + self.folded.len();
                } else {
                    pos = start + 1;
                }
            }
        } else {
            let finder = memmem::Finder::new(&self.needle);
            let mut pos = from;
            while pos <= hay.len() {
                let Some(rel) = finder.find(&hay[pos..]) else { break };
                let start = pos + rel;
                let end = start + self.needle.len();
                let range = start..end;
                if self.word_ok(hay, &range) {
                    if !f(range) {
                        return;
                    }
                    pos = end;
                } else {
                    pos = start + 1;
                }
            }
        }
    }

    fn word_ok(&self, hay: &[u8], range: &Range<usize>) -> bool {
        if !self.whole_word {
            return true;
        }
        is_boundary(char_before(hay, range.start), self.first) && is_boundary(self.last, char_after(hay, range.end))
    }
}

/// A regex word boundary exists when one side is a word character and the other isn't.
fn is_boundary(left: Option<char>, right: Option<char>) -> bool {
    left.is_some_and(is_word_char) != right.is_some_and(is_word_char)
}

/// A lowercased haystack. Only characters whose lowercase form has a different
/// byte length need a map entry, so ordinary text keeps offsets 1:1.
struct Folded {
    bytes: Vec<u8>,
    /// `(folded start, folded end, source start, source end)` for characters
    /// whose lowercased form has a different byte length.
    map: Vec<(usize, usize, usize, usize)>,
}

fn fold(bytes: &[u8]) -> Folded {
    let mut out = Vec::with_capacity(bytes.len());
    let mut map = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match next_char(bytes, i) {
            Some((c, len)) => {
                let start = out.len();
                if c.is_ascii() {
                    out.push(c.to_ascii_lowercase() as u8);
                } else {
                    for lc in c.to_lowercase() {
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(lc.encode_utf8(&mut buf).as_bytes());
                    }
                }
                if out.len() - start != len {
                    map.push((start, out.len(), i, i + len));
                }
                i += len;
            }
            None => {
                // Invalid byte: keep it as-is so exact searches still work.
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    Folded { bytes: out, map }
}

/// Decodes one UTF-8 char at `i` without validating the rest of the input.
fn next_char(bytes: &[u8], i: usize) -> Option<(char, usize)> {
    let b = bytes[i];
    if b < 0x80 {
        return Some((b as char, 1));
    }
    let len = if b & 0xE0 == 0xC0 {
        2
    } else if b & 0xF0 == 0xE0 {
        3
    } else if b & 0xF8 == 0xF0 {
        4
    } else {
        return None;
    };
    let end = i + len;
    if end > bytes.len() {
        return None;
    }
    std::str::from_utf8(&bytes[i..end]).ok()?.chars().next().map(|c| (c, len))
}

/// Folded offset of the first character starting at or after `source`.
fn folded_offset(folded: &Folded, source: usize) -> usize {
    let i = folded.map.partition_point(|(_, _, ss, _)| *ss <= source);
    if i == 0 {
        return source;
    }
    let (fs, fe, ss, se) = folded.map[i - 1];
    if source < se {
        // Inside an expanded character: skip it.
        if source > ss { fe } else { fs }
    } else {
        source + (fe - se)
    }
}

fn source_start(folded: &Folded, folded_off: usize) -> usize {
    let i = folded.map.partition_point(|(fs, _, _, _)| *fs <= folded_off);
    if i == 0 {
        return folded_off;
    }
    let (_, fe, ss, se) = folded.map[i - 1];
    if folded_off < fe { ss } else { folded_off - (fe - se) }
}

fn source_end(folded: &Folded, folded_off: usize) -> usize {
    let i = folded.map.partition_point(|(fs, _, _, _)| *fs <= folded_off);
    if i == 0 {
        return folded_off;
    }
    let (fs, fe, ss, se) = folded.map[i - 1];
    if folded_off <= fs {
        ss
    } else if folded_off <= fe {
        se
    } else {
        folded_off - (fe - se)
    }
}

fn char_before(hay: &[u8], pos: usize) -> Option<char> {
    let first = pos.saturating_sub(4);
    (first..pos).find_map(|start| std::str::from_utf8(&hay[start..pos]).ok()?.chars().next_back())
}

fn char_after(hay: &[u8], pos: usize) -> Option<char> {
    if pos >= hay.len() {
        return None;
    }
    let last = (pos + 4).min(hay.len());
    (pos + 1..=last).find_map(|end| std::str::from_utf8(&hay[pos..end]).ok()?.chars().next())
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Scores `candidate` against `query` as a case-insensitive subsequence.
/// Returns the score (higher is better) and matched char positions.
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<(i64, Vec<usize>)> {
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    let cand: Vec<char> = candidate.chars().collect();
    let lower: Vec<char> = cand.iter().map(|c| c.to_ascii_lowercase()).collect();
    let name_start = candidate.rfind('/').map_or(0, |i| candidate[..=i].chars().count());
    let mut positions = Vec::new();
    let mut score: i64 = 0;
    let mut ci = 0;
    let mut prev: Option<usize> = None;
    for q in query.chars().filter(|c| !c.is_whitespace()) {
        let q = q.to_ascii_lowercase();
        let found = (ci..lower.len()).find(|&i| lower[i] == q)?;
        score += 10;
        if prev == Some(found.wrapping_sub(1)) {
            score += 15; // consecutive
        }
        let at_boundary = found == 0
            || matches!(cand[found - 1], '/' | '_' | '-' | '.' | ' ')
            || (cand[found].is_uppercase() && cand[found - 1].is_lowercase());
        if at_boundary {
            score += 20;
        }
        if found >= name_start {
            score += 5; // matches in the file name beat matches in directories
        }
        positions.push(found);
        prev = Some(found);
        ci = found + 1;
    }
    score -= cand.len() as i64 / 4;
    Some((score, positions))
}

/// Ranks `files` (paths relative to the Project) for Quick open.
pub fn rank_files<'a>(query: &str, files: &'a [String], limit: usize) -> Vec<(&'a str, Vec<usize>)> {
    let mut scored: Vec<(i64, &str, Vec<usize>)> = files
        .iter()
        .filter_map(|f| {
            let (mut score, mut pos) = fuzzy_match(query, f)?;
            // Greedy matching can spend the query on directory names; prefer a
            // match that fits entirely in the file name.
            let name_at = f.rfind('/').map_or(0, |i| i + 1);
            if let Some((s, p)) = fuzzy_match(query, &f[name_at..]) {
                let offset = f[..name_at].chars().count();
                let name_score = s + 40;
                if name_score > score {
                    score = name_score;
                    pos = p.into_iter().map(|i| i + offset).collect();
                }
            }
            Some((score, f.as_str(), pos))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())).then_with(|| a.1.cmp(b.1)));
    scored.into_iter().take(limit).map(|(_, f, p)| (f, p)).collect()
}

/// Which files the Explorer, Quick open and Find in Project show.
#[derive(Clone)]
pub struct FileFilter {
    pub show_hidden: bool,
    pub respect_gitignore: bool,
    /// Patterns without a `/`, matched against every path component.
    names: globset::GlobSet,
    /// Patterns with a `/`, matched against the path relative to the Project.
    paths: globset::GlobSet,
}

impl Default for FileFilter {
    fn default() -> Self {
        FileFilter::new(true, true, &[])
    }
}

impl FileFilter {
    pub fn new(show_hidden: bool, respect_gitignore: bool, exclude: &[String]) -> Self {
        let mut names = globset::GlobSetBuilder::new();
        let mut paths = globset::GlobSetBuilder::new();
        for p in exclude {
            let target = if p.contains('/') { &mut paths } else { &mut names };
            if let Ok(g) = globset::GlobBuilder::new(p.trim_start_matches('/')).literal_separator(true).build() {
                target.add(g);
            }
        }
        FileFilter {
            show_hidden,
            respect_gitignore,
            names: names.build().unwrap_or_else(|_| globset::GlobSet::empty()),
            paths: paths.build().unwrap_or_else(|_| globset::GlobSet::empty()),
        }
    }

    /// Whether `rel` (relative to the Project) is hidden by `exclude` or the
    /// hidden-files setting. `.git` is always hidden.
    pub fn excluded(&self, rel: &Path) -> bool {
        for c in rel.components() {
            if let Component::Normal(name) = c {
                let n = name.to_string_lossy();
                if n == ".git" || (!self.show_hidden && n.starts_with('.')) || self.names.is_match(name) {
                    return true;
                }
            }
        }
        !self.paths.is_empty() && self.paths.is_match(rel)
    }

    fn walker(&self, root: &Path) -> ignore::WalkBuilder {
        let mut w = ignore::WalkBuilder::new(root);
        let respect = self.respect_gitignore;
        w.hidden(false).git_ignore(respect).git_global(respect).git_exclude(respect).ignore(respect).parents(respect);
        let filter = self.clone();
        let root = root.to_path_buf();
        w.filter_entry(move |e| e.path().strip_prefix(&root).map_or(true, |rel| rel.as_os_str().is_empty() || !filter.excluded(rel)));
        w
    }
}

/// Lists the Project's files (honoring the filter), relative to `root`.
pub fn list_files(root: &Path, max: usize, filter: &FileFilter) -> Vec<String> {
    let mut files = Vec::new();
    for entry in filter.walker(root).build().flatten() {
        if entry.file_type().is_some_and(|t| t.is_file())
            && let Ok(rel) = entry.path().strip_prefix(root)
        {
            files.push(rel.to_string_lossy().into_owned());
            if files.len() >= max {
                break;
            }
        }
    }
    files.sort();
    files
}

#[derive(Clone, Debug)]
pub struct ProjectMatch {
    pub path: PathBuf,
    /// 0-based line.
    pub line: usize,
    /// Byte column of the match within the line.
    pub col: usize,
    pub text: String,
}

/// Searches every non-ignored, non-binary file under `root`, calling `found`
/// with batches of matches. Stops early when `cancel` is set or `max` is hit.
pub fn search_project(
    root: &Path,
    matcher: &Matcher,
    filter: &FileFilter,
    max: usize,
    skip_larger_than: u64,
    cancel: &AtomicBool,
    mut found: impl FnMut(Vec<ProjectMatch>),
) -> usize {
    let mut total = 0;
    for entry in filter.walker(root).build().flatten() {
        if cancel.load(Ordering::Relaxed) || total >= max {
            break;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) || entry.metadata().is_ok_and(|m| m.len() > skip_larger_than) {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else { continue };
        if memchr::memchr(0, &bytes[..bytes.len().min(8192)]).is_some() {
            continue; // binary
        }
        let mut batch = Vec::new();
        for (line_no, line) in bytes.split(|&b| b == b'\n').enumerate() {
            if let Some(m) = matcher.find(line, 0) {
                let text = String::from_utf8_lossy(line).trim_end_matches('\r').to_string();
                batch.push(ProjectMatch { path: entry.path().to_path_buf(), line: line_no, col: m.start, text });
                total += 1;
                if total >= max {
                    break;
                }
            }
        }
        if !batch.is_empty() {
            found(batch);
        }
    }
    total
}

/// Handle to a running background search; dropping it cancels the search.
pub struct SearchJob {
    cancel: Arc<AtomicBool>,
}

impl SearchJob {
    pub fn spawn(f: impl FnOnce(&AtomicBool) + Send + 'static) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::spawn(move || f(&flag));
        SearchJob { cancel }
    }
}

impl Drop for SearchJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_options_build_patterns() {
        let mut o = FindOptions { query: "a.b".into(), ..Default::default() };
        let m = o.build().unwrap();
        assert!(m.find(b"A.B", 0).is_some(), "literal dots are escaped");
        assert!(m.find(b"axb", 0).is_none());
        o.regex = true;
        assert!(o.build().unwrap().find(b"axb", 0).is_some());
        o.match_case = true;
        assert!(o.build().unwrap().find(b"AxB", 0).is_none());
        let w = FindOptions { query: "cat".into(), whole_word: true, ..Default::default() }.build().unwrap();
        assert!(w.find(b"a cat.", 0).is_some());
        assert!(w.find(b"concatenate", 0).is_none());
        assert!(FindOptions { query: "(".into(), regex: true, ..Default::default() }.build().is_err());
    }

    #[test]
    fn regex_find_skips_empty_matches() {
        let m = FindOptions { query: "a*".into(), regex: true, ..Default::default() }.build().unwrap();
        assert_eq!(m.find(b"ba", 0), Some(1..2));
        assert_eq!(m.find(b"bbb", 0), None);
    }

    #[test]
    fn literal_matcher_maps_expanding_characters() {
        // 'İ' lowercases to two chars (3 bytes from 2), so offsets shift.
        let query = "İ".repeat(5_000);
        let m = FindOptions { query: query.clone(), ..Default::default() }.build().unwrap();
        let hay = format!("x{query}y");
        let found = m.find(hay.as_bytes(), 0).expect("match");
        assert_eq!(found, 1..1 + query.len());
        assert_eq!(&hay[found], query);
    }

    #[test]
    fn literal_whole_word_checks_boundaries() {
        let query = "Ação".repeat(2_500);
        let m = FindOptions { query: query.clone(), whole_word: true, ..Default::default() }.build().unwrap();
        assert!(m.find(format!("x{query}x").as_bytes(), 0).is_none(), "word neighbors");
        assert!(m.find(format!(" {query} ").as_bytes(), 0).is_some(), "punctuation neighbors");
    }

    #[test]
    fn regex_replacement_expands_groups() {
        let o = FindOptions { query: r"(\w+)@(\w+)".into(), regex: true, ..Default::default() };
        let re = o.build().unwrap();
        assert_eq!(re.replacement(b"me@host", "$2:$1"), b"host:me");
        let lit = FindOptions { query: "x".into(), ..Default::default() }.build().unwrap();
        assert_eq!(lit.replacement(b"x", "$1"), b"$1");
    }

    #[test]
    fn literal_matcher_handles_long_accented_queries() {
        let query = "Ação coração pão maçã não é você. ".repeat(4_000);
        assert!(query.len() > 150_000, "long enough to exceed the regex size limit");
        let m = FindOptions { query: query.clone(), ..Default::default() }.build().unwrap();
        let hay = format!("antes {query} depois");
        assert_eq!(m.find(hay.as_bytes(), 0), Some(6..6 + query.len()));
        let upper = hay.to_uppercase();
        let found = m.find(upper.as_bytes(), 0).expect("case-insensitive");
        assert_eq!(&upper[found], query.to_uppercase());
    }

    #[test]
    fn fuzzy_prefers_file_names_and_boundaries() {
        let files: Vec<String> =
            ["src/editor.rs", "src/document/mod.rs", "docs/notes/0001-piece-table.md", "src/explorer.rs"].map(String::from).to_vec();
        let ranked = rank_files("edr", &files, 10);
        assert_eq!(ranked[0].0, "src/editor.rs");
        assert_eq!(rank_files("srchrs", &["src/theme.rs".to_string(), "src/search.rs".to_string()], 10)[0].0, "src/search.rs");
        let ranked = rank_files("ptab", &files, 10);
        assert_eq!(ranked[0].0, "docs/notes/0001-piece-table.md");
        assert!(rank_files("zzz", &files, 10).is_empty());
        assert_eq!(rank_files("", &files, 2).len(), 2);
    }

    #[test]
    fn project_search_respects_gitignore_and_skips_binary() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir(root.join("target")).unwrap();
        std::fs::write(root.join("target/out.txt"), "needle\n").unwrap();
        std::fs::write(root.join("a.txt"), "hay\nneedle here\r\n").unwrap();
        std::fs::write(root.join("bin.dat"), b"needle\0\x01").unwrap();
        // ignore only honors .gitignore inside a git repo unless told otherwise.
        std::fs::create_dir(root.join(".git")).unwrap();
        let m = FindOptions { query: "needle".into(), ..Default::default() }.build().unwrap();
        let mut all = Vec::new();
        let n = search_project(root, &m, &FileFilter::default(), 100, u64::MAX, &AtomicBool::new(false), |b| all.extend(b));
        assert_eq!(n, 1);
        assert_eq!(all[0].path, root.join("a.txt"));
        assert_eq!((all[0].line, all[0].col), (1, 0));
        assert_eq!(all[0].text, "needle here");
        assert_eq!(list_files(root, 100, &FileFilter::default()), vec![".gitignore", "a.txt", "bin.dat"]);
        // Not respecting .gitignore includes target/.
        let all = FileFilter::new(true, false, &[]);
        assert!(list_files(root, 100, &all).contains(&"target/out.txt".to_string()));
    }

    #[test]
    fn project_search_finds_a_long_literal_query() {
        let dir = tempfile::tempdir().unwrap();
        let long = "Ação coração pão maçã não é você. ".repeat(5_000);
        let prefix = "x".repeat(1_000);
        let content = format!("{prefix}{long}");
        std::fs::write(dir.path().join("long.txt"), &content).unwrap();
        let m = FindOptions { query: long.clone(), ..Default::default() }.build().unwrap();
        let mut all = Vec::new();
        let n = search_project(dir.path(), &m, &FileFilter::default(), 10, u64::MAX, &AtomicBool::new(false), |b| all.extend(b));
        assert_eq!(n, 1);
        assert_eq!((all[0].line, all[0].col), (0, prefix.len()));
        assert_eq!(all[0].text, content);
    }

    #[test]
    fn filter_excludes_names_paths_and_hidden_files() {
        let f = FileFilter::new(false, true, &["node_modules".into(), "*.min.js".into(), "docs/build".into()]);
        assert!(f.excluded(Path::new("web/node_modules/x/index.js")));
        assert!(f.excluded(Path::new("dist/app.min.js")));
        assert!(f.excluded(Path::new("docs/build")));
        assert!(!f.excluded(Path::new("other/docs/build")));
        assert!(f.excluded(Path::new(".env")));
        assert!(f.excluded(Path::new(".git")));
        assert!(!f.excluded(Path::new("src/app.js")));
        assert!(!FileFilter::default().excluded(Path::new(".env")));
    }
}
