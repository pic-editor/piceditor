//! The Explorer: a toggleable side panel with the Project's file tree.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

#[derive(Clone, Debug)]
pub struct Node {
    pub path: PathBuf,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub ignored: bool,
}

pub struct Explorer {
    pub root: PathBuf,
    pub visible: bool,
    pub focused: bool,
    pub width: u16,
    pub nodes: Vec<Node>,
    pub expanded: HashSet<PathBuf>,
    pub selected: usize,
    pub scroll: usize,
    /// Visible rows, set by the renderer.
    pub height: usize,
    gitignore: Gitignore,
    pub filter: crate::search::FileFilter,
}

impl Explorer {
    pub fn new(root: PathBuf, width: u16, filter: crate::search::FileFilter) -> Self {
        let mut e = Explorer {
            filter,
            gitignore: load_gitignore(&root),
            root,
            visible: true,
            focused: false,
            width,
            nodes: Vec::new(),
            expanded: HashSet::new(),
            selected: 0,
            scroll: 0,
            height: 0,
        };
        e.refresh();
        e
    }

    /// Rebuilds the visible tree from disk, keeping the selection on the same path.
    pub fn refresh(&mut self) {
        let keep = self.selected_path().map(Path::to_path_buf);
        self.gitignore = load_gitignore(&self.root);
        self.nodes.clear();
        let root = self.root.clone();
        self.add_children(&root, 0);
        self.selected = keep.and_then(|p| self.nodes.iter().position(|n| n.path == p)).unwrap_or(0).min(self.nodes.len().saturating_sub(1));
        self.keep_visible();
    }

    fn add_children(&mut self, dir: &Path, depth: usize) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut children: Vec<Node> = entries
            .filter_map(Result::ok)
            .filter(|e| !self.filter.excluded(e.path().strip_prefix(&self.root).unwrap_or(&e.path())))
            .map(|e| {
                let path = e.path();
                let is_dir = e.file_type().is_ok_and(|t| t.is_dir()) || (path.is_dir());
                let ignored = self.gitignore.matched_path_or_any_parents(&path, is_dir).is_ignore();
                Node { name: e.file_name().to_string_lossy().into_owned(), path, depth, is_dir, ignored }
            })
            .collect();
        children.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        for child in children {
            let expand = child.is_dir && self.expanded.contains(&child.path);
            let path = child.path.clone();
            self.nodes.push(child);
            if expand {
                self.add_children(&path, depth + 1);
            }
        }
    }

    pub fn selected_node(&self) -> Option<&Node> {
        self.nodes.get(self.selected)
    }

    pub fn selected_path(&self) -> Option<&Path> {
        self.selected_node().map(|n| n.path.as_path())
    }

    /// Directory where "New File/Folder" should create things: the selected
    /// directory, the selected file's directory, or the Project root.
    pub fn target_dir(&self) -> PathBuf {
        match self.selected_node() {
            Some(n) if n.is_dir => n.path.clone(),
            Some(n) => n.path.parent().map_or_else(|| self.root.clone(), Path::to_path_buf),
            None => self.root.clone(),
        }
    }

    pub fn move_by(&mut self, delta: isize) {
        if self.nodes.is_empty() {
            return;
        }
        self.selected = self.selected.saturating_add_signed(delta).min(self.nodes.len() - 1);
        self.keep_visible();
    }

    pub fn keep_visible(&mut self) {
        // Before the first render the height is unknown; scrolling now would
        // push the selection to the top for no reason.
        if self.height == 0 {
            return;
        }
        let h = self.height;
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + h {
            self.scroll = self.selected + 1 - h;
        }
    }

    pub fn toggle(&mut self, path: &Path) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_path_buf());
        }
        self.refresh();
    }

    /// Collapses the selected directory, or jumps to the parent directory.
    pub fn collapse(&mut self) {
        let Some(node) = self.selected_node().cloned() else { return };
        if node.is_dir && self.expanded.contains(&node.path) {
            self.toggle(&node.path);
        } else if let Some(parent) = node.path.parent()
            && let Some(i) = self.nodes.iter().position(|n| n.path == parent)
        {
            self.selected = i;
            self.keep_visible();
        }
    }

    pub fn expand(&mut self) {
        if let Some(node) = self.selected_node().cloned()
            && node.is_dir
            && !self.expanded.contains(&node.path)
        {
            self.toggle(&node.path);
        }
    }

    /// Expands the ancestors of `path` and selects it.
    pub fn reveal(&mut self, path: &Path) {
        let mut changed = false;
        for ancestor in path.ancestors().skip(1) {
            if ancestor == self.root || !ancestor.starts_with(&self.root) {
                break;
            }
            changed |= self.expanded.insert(ancestor.to_path_buf());
        }
        if changed {
            self.refresh();
        }
        if let Some(i) = self.nodes.iter().position(|n| n.path == path) {
            self.selected = i;
            self.keep_visible();
        }
    }

    pub fn select_path(&mut self, path: &Path) {
        self.refresh();
        self.reveal(path);
    }
}

fn load_gitignore(root: &Path) -> Gitignore {
    let mut b = GitignoreBuilder::new(root);
    b.add(root.join(".gitignore"));
    b.build().unwrap_or_else(|_| Gitignore::empty())
}

/// Validates a single file/folder name typed by the user. Nested paths like
/// `src/new.rs` are allowed; escaping the parent is not.
pub fn child_path(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Name can't be empty".into());
    }
    let rel = Path::new(name);
    if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err("Name must stay inside the folder".into());
    }
    Ok(dir.join(rel))
}

pub fn create_file(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new().write(true).create_new(true).open(path).map(|_| ())
}

pub fn create_folder(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "a file with that name already exists"));
    }
    std::fs::rename(from, to)
}

/// Moves `path` to the system trash.
pub fn delete_to_trash(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Explorer) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::write(root.join("src/main.rs"), "").unwrap();
        std::fs::write(root.join("src/deep/x.rs"), "").unwrap();
        std::fs::write(root.join("README.md"), "").unwrap();
        std::fs::write(root.join("build.log"), "").unwrap();
        std::fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        std::fs::create_dir(root.join(".git")).unwrap();
        let e = Explorer::new(root, 30, crate::search::FileFilter::default());
        (dir, e)
    }

    fn names(e: &Explorer) -> Vec<String> {
        e.nodes.iter().map(|n| format!("{}{}", "  ".repeat(n.depth), n.name)).collect()
    }

    #[test]
    fn lists_dirs_first_and_hides_git() {
        let (_d, e) = setup();
        assert_eq!(names(&e), vec!["src", ".gitignore", "build.log", "README.md"]);
        assert!(e.nodes.iter().find(|n| n.name == "build.log").unwrap().ignored);
    }

    #[test]
    fn expand_collapse_and_reveal() {
        let (_d, mut e) = setup();
        e.expand();
        assert_eq!(names(&e)[..3], ["src", "  deep", "  main.rs"]);
        let target = e.root.join("src/deep/x.rs");
        e.collapse();
        assert_eq!(e.nodes.len(), 4);
        e.reveal(&target);
        assert_eq!(e.selected_path(), Some(target.as_path()));
        e.collapse(); // on a file: jump to its parent
        assert_eq!(e.selected_node().unwrap().name, "deep");
    }

    #[test]
    fn honors_the_file_filter() {
        let (_d, e) = setup();
        let e = Explorer::new(e.root.clone(), 30, crate::search::FileFilter::new(false, true, &["*.log".into()]));
        assert_eq!(names(&e), vec!["src", "README.md"]);
    }

    #[test]
    fn child_path_rejects_escapes() {
        let d = Path::new("/p");
        assert_eq!(child_path(d, "a/b.rs").unwrap(), Path::new("/p/a/b.rs"));
        assert!(child_path(d, "../x").is_err());
        assert!(child_path(d, "  ").is_err());
    }
}
