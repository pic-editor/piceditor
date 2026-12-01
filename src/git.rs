//! Git integration via `gix` (pure Rust, no libgit2 and no `git` binary):
//! branch name, per-file status for the Explorer, and Git markers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use similar::{Algorithm, DiffOp};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileStatus {
    // Ordered by display priority (highest last) when merging into folders.
    Ignored,
    Deleted,
    Renamed,
    Modified,
    Added,
    Untracked,
    Conflicted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineMarker {
    Added,
    Modified,
    DeletedAbove,
}

/// A repository location that can be shared with background threads; each
/// query opens the repository fresh (cheap) so it sees the latest state.
pub struct GitRepo {
    git_dir: PathBuf,
    workdir: PathBuf,
}

impl GitRepo {
    /// Discovers the repository containing `project_root`.
    pub fn open(project_root: &Path) -> Option<GitRepo> {
        let repo = gix::discover(project_root).ok()?;
        let workdir = repo.workdir()?.canonicalize().ok()?;
        Some(GitRepo { git_dir: repo.git_dir().to_path_buf(), workdir })
    }

    fn repo(&self) -> Option<gix::Repository> {
        gix::open(&self.git_dir).ok()
    }

    pub fn workdir(&self) -> &Path {
        &self.workdir
    }

    /// Branch name, or the short commit id when HEAD is detached.
    pub fn branch(&self) -> Option<String> {
        let repo = self.repo()?;
        match repo.head_name().ok()? {
            Some(name) => Some(name.shorten().to_string()),
            None => repo.head_id().ok().map(|id| id.shorten_or_id().to_string()),
        }
    }

    /// Status of changed, untracked and ignored paths, keyed by absolute path.
    /// Parent directories of changed files get the most important status of
    /// their contents so collapsed folders can be colored.
    pub fn statuses(&self) -> HashMap<PathBuf, FileStatus> {
        let mut out: HashMap<PathBuf, FileStatus> = HashMap::new();
        let Some(repo) = self.repo() else { return out };
        let Ok(platform) = repo.status(gix::progress::Discard) else { return out };
        let iter = platform
            .untracked_files(gix::status::UntrackedFiles::Collapsed)
            .dirwalk_options(|o| o.emit_ignored(Some(gix::dir::walk::EmissionMode::CollapseDirectory)))
            .into_iter(None);
        let Ok(iter) = iter else { return out };
        for item in iter.flatten() {
            let (rela, status) = match &item {
                gix::status::Item::IndexWorktree(i) => {
                    use gix::status::index_worktree::iter::Summary;
                    let status = match i.summary() {
                        Some(Summary::Added) => FileStatus::Untracked,
                        Some(Summary::Removed) => FileStatus::Deleted,
                        Some(Summary::Modified | Summary::TypeChange) => FileStatus::Modified,
                        Some(Summary::Renamed) => FileStatus::Renamed,
                        Some(Summary::Copied | Summary::IntentToAdd) => FileStatus::Added,
                        Some(Summary::Conflict) => FileStatus::Conflicted,
                        None => match i {
                            gix::status::index_worktree::Item::DirectoryContents { entry, .. }
                                if matches!(entry.status, gix::dir::entry::Status::Ignored(_)) =>
                            {
                                FileStatus::Ignored
                            }
                            _ => continue,
                        },
                    };
                    (i.rela_path().to_string(), status)
                }
                gix::status::Item::TreeIndex(change) => {
                    use gix::diff::index::ChangeRef;
                    let status = match change {
                        ChangeRef::Addition { .. } => FileStatus::Added,
                        ChangeRef::Deletion { .. } => FileStatus::Deleted,
                        ChangeRef::Modification { .. } => FileStatus::Modified,
                        ChangeRef::Rewrite { .. } => FileStatus::Renamed,
                    };
                    (change.location().to_string(), status)
                }
            };
            let path = self.workdir.join(rela.trim_end_matches('/'));
            merge(&mut out, path.clone(), status);
            if status != FileStatus::Ignored {
                let folder_status = if status == FileStatus::Deleted { FileStatus::Modified } else { status };
                for parent in path.ancestors().skip(1) {
                    if parent == self.workdir || !parent.starts_with(&self.workdir) {
                        break;
                    }
                    merge(&mut out, parent.to_path_buf(), folder_status);
                }
            }
        }
        out
    }

    /// Content of `path` (absolute) at HEAD.
    pub fn head_content(&self, path: &Path) -> Option<Vec<u8>> {
        let rel = path.canonicalize().ok()?.strip_prefix(&self.workdir).ok()?.to_path_buf();
        let repo = self.repo()?;
        let tree = repo.head_tree().ok()?;
        let entry = tree.lookup_entry_by_path(&rel).ok()??;
        let object = entry.object().ok()?;
        Some(object.data.clone())
    }
}

fn merge(map: &mut HashMap<PathBuf, FileStatus>, path: PathBuf, status: FileStatus) {
    map.entry(path).and_modify(|s| *s = (*s).max(status)).or_insert(status);
}

/// Git markers for `current` relative to `base`, as (line in `current`, marker).
/// Replaced lines are `Modified`; when a replacement is longer than what it
/// replaced, the extra lines are `Added`.
pub fn line_markers(base: &[u8], current: &[u8]) -> Vec<(usize, LineMarker)> {
    let split = |t: &[u8]| -> Vec<Vec<u8>> {
        if t.is_empty() {
            return Vec::new();
        }
        let t = t.strip_suffix(b"\n").unwrap_or(t);
        t.split(|&b| b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l).to_vec()).collect()
    };
    let old = split(base);
    let new = split(current);
    let ops = similar::capture_diff_slices(Algorithm::Myers, &old, &new);
    let mut markers = Vec::new();
    for op in ops {
        match op {
            DiffOp::Equal { .. } => {}
            DiffOp::Insert { new_index, new_len, .. } => {
                markers.extend((new_index..new_index + new_len).map(|l| (l, LineMarker::Added)));
            }
            DiffOp::Delete { new_index, .. } => {
                let line = if new.is_empty() { 0 } else { new_index.min(new.len() - 1) };
                markers.push((line, LineMarker::DeletedAbove));
            }
            DiffOp::Replace { old_len, new_index, new_len, .. } => {
                for (i, l) in (new_index..new_index + new_len).enumerate() {
                    markers.push((l, if i < old_len { LineMarker::Modified } else { LineMarker::Added }));
                }
            }
        }
    }
    markers.sort_by_key(|m| m.0);
    markers.dedup_by_key(|m| m.0);
    markers
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> bool {
        Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// A repo with one commit, or None when `git` isn't installed.
    fn repo() -> Option<(tempfile::TempDir, PathBuf)> {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        if !git(&root, &["init", "-q", "-b", "main"]) {
            return None;
        }
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.rs"), "one\ntwo\n").unwrap();
        std::fs::write(root.join("keep.txt"), "k\n").unwrap();
        std::fs::write(root.join("gone.txt"), "g\n").unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
        assert!(git(&root, &["add", "."]));
        assert!(git(&root, &["commit", "-q", "-m", "init"]));
        Some((dir, root))
    }

    #[test]
    fn branch_and_detached_head() {
        let Some((_d, root)) = repo() else { return };
        let g = GitRepo::open(&root.join("src")).unwrap();
        assert_eq!(g.workdir(), root);
        assert_eq!(g.branch().as_deref(), Some("main"));
        assert!(git(&root, &["checkout", "-q", "--detach"]));
        let b = GitRepo::open(&root).unwrap().branch().unwrap();
        assert!(b.len() >= 7 && b.chars().all(|c| c.is_ascii_hexdigit()), "{b}");
    }

    #[test]
    fn statuses_cover_common_cases() {
        let Some((_d, root)) = repo() else { return };
        std::fs::write(root.join("src/a.rs"), "one\nTWO\n").unwrap();
        std::fs::write(root.join("new.txt"), "n\n").unwrap();
        std::fs::write(root.join("staged.txt"), "s\n").unwrap();
        assert!(git(&root, &["add", "staged.txt"]));
        std::fs::remove_file(root.join("gone.txt")).unwrap();
        std::fs::create_dir(root.join("target")).unwrap();
        std::fs::write(root.join("target/x"), "x").unwrap();
        std::fs::write(root.join("debug.log"), "x").unwrap();

        let s = GitRepo::open(&root).unwrap().statuses();
        assert_eq!(s.get(&root.join("src/a.rs")), Some(&FileStatus::Modified));
        assert_eq!(s.get(&root.join("src")), Some(&FileStatus::Modified), "folder propagation");
        assert_eq!(s.get(&root.join("new.txt")), Some(&FileStatus::Untracked));
        assert_eq!(s.get(&root.join("staged.txt")), Some(&FileStatus::Added));
        assert_eq!(s.get(&root.join("gone.txt")), Some(&FileStatus::Deleted));
        assert_eq!(s.get(&root.join("target")), Some(&FileStatus::Ignored));
        assert_eq!(s.get(&root.join("debug.log")), Some(&FileStatus::Ignored));
        assert_eq!(s.get(&root.join("keep.txt")), None);
    }

    #[test]
    fn head_content_for_tracked_and_untracked() {
        let Some((_d, root)) = repo() else { return };
        std::fs::write(root.join("src/a.rs"), "changed").unwrap();
        std::fs::write(root.join("u.txt"), "u").unwrap();
        let g = GitRepo::open(&root).unwrap();
        assert_eq!(g.head_content(&root.join("src/a.rs")).unwrap(), b"one\ntwo\n");
        assert_eq!(g.head_content(&root.join("u.txt")), None);
    }

    #[test]
    fn markers_for_adds_modifications_and_deletions() {
        use LineMarker::*;
        let base = b"a\nb\nc\nd\n";
        assert_eq!(line_markers(base, base), vec![]);
        assert_eq!(line_markers(base, b"a\nb\nX\nc\nd\n"), vec![(2, Added)]);
        assert_eq!(line_markers(base, b"a\nB\nc\nd\n"), vec![(1, Modified)]);
        assert_eq!(line_markers(base, b"a\nB\nB2\nc\nd\n"), vec![(1, Modified), (2, Added)]);
        assert_eq!(line_markers(base, b"a\nc\nd\n"), vec![(1, DeletedAbove)]);
        assert_eq!(line_markers(base, b"a\nb\nc\n"), vec![(2, DeletedAbove)], "delete at EOF marks the last line");
        assert_eq!(line_markers(b"", b"x\ny\n"), vec![(0, Added), (1, Added)]);
        assert_eq!(line_markers(b"a\r\nb\r\n", b"a\nb\n"), vec![], "line endings alone aren't changes");
    }
}
