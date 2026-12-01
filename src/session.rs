//! Sessions and per-Project state: which Tabs were open, where the cursors
//! were, and the lock that makes one instance the owner of a Project's
//! Session and Recovery journals.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq)]
pub struct TabState {
    pub path: Option<PathBuf>,
    /// Recovery journal holding this Tab's unsaved edits, if any.
    pub journal: Option<String>,
    pub cursor: usize,
    pub anchor: Option<usize>,
    pub scroll_line: usize,
    pub scroll_col: usize,
}

#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq)]
pub struct Session {
    /// False while running; set on a clean exit. A false value found at
    /// startup means the previous instance crashed.
    pub clean_exit: bool,
    pub tabs: Vec<TabState>,
    pub active: usize,
    pub explorer_visible: bool,
    pub explorer_expanded: Vec<PathBuf>,
}

/// The user's answers about language server commands that come from a
/// project config. Stored next to the Session, outside the project folder, so
/// a repository can't approve its own commands.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq)]
pub struct TrustStore {
    #[serde(default, rename = "command")]
    entries: Vec<TrustEntry>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
struct TrustEntry {
    server: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    allowed: bool,
}

impl TrustStore {
    pub fn path(state_root: &Path, project: &Path) -> PathBuf {
        state_root.join("projects").join(project_key(project)).join("trust.toml")
    }

    /// Missing or unreadable files mean "nothing decided yet".
    pub fn load(state_root: &Path, project: &Path) -> Self {
        fs::read_to_string(Self::path(state_root, project)).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, state_root: &Path, project: &Path) -> std::io::Result<()> {
        let path = Self::path(state_root, project);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = toml::to_string(self).map_err(|e| std::io::Error::other(e.to_string()))?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, format!("# Language server commands from {}/.pic-editor/config.toml\n{text}", project.display()))?;
        fs::rename(tmp, path)
    }

    /// The answer for this exact command, if the user gave one. A changed
    /// command or arguments count as a new question.
    pub fn decision(&self, server: &str, command: &str, args: &[String]) -> Option<bool> {
        self.entries.iter().find(|e| e.server == server && e.command == command && e.args == args).map(|e| e.allowed)
    }

    pub fn record(&mut self, server: &str, command: &str, args: &[String], allowed: bool) {
        self.entries.retain(|e| e.server != server);
        self.entries.push(TrustEntry { server: server.into(), command: command.into(), args: args.to_vec(), allowed });
    }
}

/// Where a Project's Session and journals live, and whether we own them.
pub struct ProjectState {
    pub dir: PathBuf,
    /// True for the first instance on a Project; later instances get a
    /// private, temporary directory and don't touch the Session.
    pub owner: bool,
    _lock: Option<File>,
}

impl ProjectState {
    pub fn acquire(state_root: &Path, project: &Path) -> std::io::Result<Self> {
        let dir = state_root.join("projects").join(project_key(project));
        fs::create_dir_all(dir.join("journals"))?;
        let lock = File::options().create(true).truncate(false).write(true).open(dir.join("lock"))?;
        match lock.try_lock() {
            Ok(()) => {
                let mut l = &lock;
                let _ = l.write_all(format!("{}\n", std::process::id()).as_bytes());
                // Remember which folder this is, for humans browsing the state dir.
                let _ = fs::write(dir.join("project"), project.to_string_lossy().as_bytes());
                Ok(ProjectState { dir, owner: true, _lock: Some(lock) })
            }
            Err(_) => {
                let dir = state_root.join("instances").join(std::process::id().to_string());
                fs::create_dir_all(dir.join("journals"))?;
                Ok(ProjectState { dir, owner: false, _lock: None })
            }
        }
    }

    pub fn journal_dir(&self) -> PathBuf {
        self.dir.join("journals")
    }

    pub fn journal_path(&self, id: &str) -> PathBuf {
        self.journal_dir().join(format!("{id}.journal"))
    }

    /// Journal ids currently on disk.
    pub fn journals(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.journal_dir()) else { return Vec::new() };
        let mut ids: Vec<String> =
            entries.filter_map(Result::ok).filter_map(|e| e.file_name().to_str()?.strip_suffix(".journal").map(String::from)).collect();
        ids.sort();
        ids
    }

    pub fn load_session(&self) -> Option<Session> {
        if !self.owner {
            return None;
        }
        serde_json::from_slice(&fs::read(self.dir.join("session.json")).ok()?).ok()
    }

    /// Writes the Session atomically.
    pub fn save_session(&self, session: &Session) -> std::io::Result<()> {
        if !self.owner {
            return Ok(());
        }
        let tmp = self.dir.join("session.json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(session)?)?;
        fs::rename(tmp, self.dir.join("session.json"))
    }

    /// Removes a non-owner instance's private directory on exit.
    pub fn cleanup(&self) {
        if !self.owner {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

/// Stable directory name for a Project path.
fn project_key(project: &Path) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in project.to_string_lossy().bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let name: String = project
        .file_name()
        .map(|n| n.to_string_lossy().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(32).collect())
        .unwrap_or_default();
    format!("{name}-{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_instance_is_not_owner() {
        let state = tempfile::tempdir().unwrap();
        let project = Path::new("/some/project");
        let a = ProjectState::acquire(state.path(), project).unwrap();
        assert!(a.owner);
        let b = ProjectState::acquire(state.path(), project).unwrap();
        assert!(!b.owner);
        assert_ne!(a.dir, b.dir);
        assert!(b.load_session().is_none());
        b.cleanup();
        assert!(!b.dir.exists());
        drop(a);
        // A child process spawned by another test can briefly share the lock's
        // file description between fork and exec, so allow a moment.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut owner = false;
        while !owner && std::time::Instant::now() < deadline {
            owner = ProjectState::acquire(state.path(), project).unwrap().owner;
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(owner, "lock released on drop");
    }

    #[test]
    fn session_round_trips() {
        let state = tempfile::tempdir().unwrap();
        let ps = ProjectState::acquire(state.path(), Path::new("/p")).unwrap();
        let s = Session {
            clean_exit: true,
            tabs: vec![TabState { path: Some("/p/a.rs".into()), journal: Some("j1".into()), cursor: 5, ..Default::default() }],
            active: 0,
            explorer_visible: true,
            explorer_expanded: vec!["/p/src".into()],
        };
        ps.save_session(&s).unwrap();
        assert_eq!(ps.load_session(), Some(s));
        fs::write(ps.journal_path("j1"), "").unwrap();
        assert_eq!(ps.journals(), vec!["j1"]);
    }

    #[test]
    fn trust_is_per_project_and_per_exact_command() {
        let state = tempfile::tempdir().unwrap();
        let (p, q) = (Path::new("/p"), Path::new("/q"));
        let mut t = TrustStore::load(state.path(), p);
        assert_eq!(t.decision("ts", "/p/node_modules/.bin/tsls", &["--stdio".into()]), None);
        t.record("ts", "/p/node_modules/.bin/tsls", &["--stdio".into()], true);
        t.save(state.path(), p).unwrap();
        let t = TrustStore::load(state.path(), p);
        assert_eq!(t.decision("ts", "/p/node_modules/.bin/tsls", &["--stdio".into()]), Some(true));
        assert_eq!(t.decision("ts", "/p/node_modules/.bin/tsls", &[]), None, "changed args ask again");
        assert_eq!(t.decision("ts", "/other", &["--stdio".into()]), None, "changed command asks again");
        assert_eq!(TrustStore::load(state.path(), q).decision("ts", "/p/node_modules/.bin/tsls", &["--stdio".into()]), None);
    }

    #[test]
    fn project_keys_differ_by_path() {
        assert_ne!(project_key(Path::new("/a/x")), project_key(Path::new("/b/x")));
        assert!(project_key(Path::new("/a/my proj")).starts_with("myproj-"));
    }
}
