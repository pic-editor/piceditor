//! Searching: Find options → regex, Quick open's fuzzy matcher and file list,
//! and the background Find in Project worker.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use regex::bytes::{Regex, RegexBuilder};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindOptions {
    pub query: String,
    pub match_case: bool,
    pub whole_word: bool,
    pub regex: bool,
}

impl FindOptions {
    pub fn build(&self) -> Result<Regex, String> {
        if self.query.is_empty() {
            return Err("Nothing to find".into());
        }
        let mut pattern = if self.regex { self.query.clone() } else { regex::escape(&self.query) };
        if self.whole_word {
            pattern = format!(r"\b(?:{pattern})\b");
        }
        RegexBuilder::new(&pattern).case_insensitive(!self.match_case).multi_line(true).build().map_err(|e| format!("Invalid pattern: {e}"))
    }
}

/// Expands `$1`-style groups in a regex replacement, or returns the literal text.
pub fn replacement(opts: &FindOptions, re: &Regex, matched: &[u8], with: &str) -> Vec<u8> {
    if !opts.regex {
        return with.as_bytes().to_vec();
    }
    let mut out = Vec::new();
    if let Some(caps) = re.captures(matched) {
        caps.expand(with.as_bytes(), &mut out);
    }
    out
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
    re: &Regex,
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
            if let Some(m) = re.find(line) {
                let text = String::from_utf8_lossy(line).trim_end_matches('\r').to_string();
                batch.push(ProjectMatch { path: entry.path().to_path_buf(), line: line_no, col: m.start(), text });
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
        let re = o.build().unwrap();
        assert!(re.is_match(b"A.B"));
        assert!(!re.is_match(b"axb"));
        o.regex = true;
        assert!(o.build().unwrap().is_match(b"axb"));
        o.match_case = true;
        assert!(!o.build().unwrap().is_match(b"AxB"));
        let w = FindOptions { query: "cat".into(), whole_word: true, ..Default::default() }.build().unwrap();
        assert!(w.is_match(b"a cat."));
        assert!(!w.is_match(b"concatenate"));
        assert!(FindOptions { query: "(".into(), regex: true, ..Default::default() }.build().is_err());
    }

    #[test]
    fn regex_replacement_expands_groups() {
        let o = FindOptions { query: r"(\w+)@(\w+)".into(), regex: true, ..Default::default() };
        let re = o.build().unwrap();
        assert_eq!(replacement(&o, &re, b"me@host", "$2:$1"), b"host:me");
        let lit = FindOptions { query: "x".into(), ..Default::default() };
        assert_eq!(replacement(&lit, &re, b"x", "$1"), b"$1");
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
        let re = FindOptions { query: "needle".into(), ..Default::default() }.build().unwrap();
        let mut all = Vec::new();
        let n = search_project(root, &re, &FileFilter::default(), 100, u64::MAX, &AtomicBool::new(false), |b| all.extend(b));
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
