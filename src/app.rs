//! The App: Tabs, Explorer, Dialogs, menus and every background service
//! (loading, search, git, LSP, Recovery journal, Session), driven by one event
//! channel.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use crate::clipboard::Clipboard;
use crate::command::Command;
use crate::config::{self, Config};
use crate::dialog::{Dialog, DialogAction, DialogKind, ListItem};
use crate::document::{Document, LineEnding};
use crate::editor::Editor;
use crate::explorer::{self, Explorer};
use crate::git::{FileStatus, GitRepo, LineMarker};
use crate::journal::{self, JournalWriter, Recovered};
use crate::keymap::{KeyChord, Keymap};
use crate::language::Language;
use crate::lsp::{self, CompletionItem, Diagnostic, LspManager, LspMessage, LspUpdate, ServerStatus};
use crate::menu::{self, Menu, OpenMenu};
use crate::search::{self, FindOptions, ProjectMatch, SearchJob};
use crate::session::{ProjectState, Session, TabState};
use crate::syntax::Syntax;
use crate::theme::Theme;

const JOURNAL_DEBOUNCE: Duration = Duration::from_secs(1);
const DISK_CHECK_EVERY: Duration = Duration::from_secs(2);
const GIT_REFRESH_EVERY: Duration = Duration::from_secs(5);
const MESSAGE_TTL: Duration = Duration::from_secs(5);
const PREVIEW_BYTES: usize = 256 * 1024;
const MAX_QUICK_OPEN_FILES: usize = 200_000;
/// Git markers are recomputed by diffing the whole text; skip huge files.
const MAX_MARKER_DIFF: usize = 8 << 20;

pub enum AppEvent {
    Term(Event),
    Loaded {
        tab: u64,
        result: Result<Box<Document>, String>,
    },
    Files {
        files: Vec<String>,
    },
    ProjectMatches {
        generation: u64,
        matches: Vec<ProjectMatch>,
        done: bool,
    },
    Lsp(LspMessage),
    Git {
        branch: Option<String>,
        statuses: HashMap<PathBuf, FileStatus>,
        heads: Vec<(PathBuf, Option<Vec<u8>>)>,
    },
    /// A language's grammar finished compiling in the background.
    SyntaxReady(Language),
}

pub struct Tab {
    pub id: u64,
    pub editor: Editor,
    pub language: Option<Language>,
    pub syntax: Option<Syntax>,
    /// A Large file still being indexed: the Document is a read-only preview.
    pub loading: bool,
    journal_id: String,
    journal: Option<JournalWriter>,
    git_base: Option<Vec<u8>>,
    pub git_markers: HashMap<usize, LineMarker>,
    markers_stale: bool,
    /// Indentation and save-time options after `.editorconfig` and config.
    pub settings: config::EffectiveSettings,
    lsp_open: bool,
    /// The user chose to keep their version after an external change.
    disk_conflict_seen: bool,
}

/// What to do after a save finishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterSave {
    Nothing,
    CloseTab,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SaveResult {
    Saved,
    /// Waiting for the language server to format first.
    Pending,
    Failed,
}

struct PendingSave {
    tab: u64,
    request: u64,
    started: Instant,
    then: AfterSave,
}

/// How long format-on-save may take before saving without it.
const FORMAT_ON_SAVE_TIMEOUT: Duration = Duration::from_secs(2);

/// Completion popup state.
pub struct Completion {
    pub tab: u64,
    pub items: Vec<CompletionItem>,
    pub filtered: Vec<usize>,
    pub selected: usize,
    /// Start of the word being completed.
    pub word_start: usize,
}

/// Screen regions from the last render, for mouse hit-testing.
#[derive(Default)]
pub struct Layout {
    pub menu_bar: Rect,
    pub tab_bar: Rect,
    pub tabs: Vec<(Rect, Rect, usize)>,
    pub explorer: Rect,
    pub editor: Rect,
    pub status: Rect,
    pub status_items: Vec<(Rect, Command)>,
    pub menu_dropdown: Rect,
    pub submenu: Rect,
    pub context_menu: Rect,
    /// The "File Explorer" title row.
    pub explorer_title: Rect,
}

pub struct App {
    pub config: Config,
    pub keymap: Keymap,
    pub theme: Theme,
    pub project: PathBuf,
    pub tabs: Vec<Tab>,
    pub active: usize,
    next_tab_id: u64,
    pub explorer: Explorer,
    pub dialog: Option<Dialog>,
    pub menus: Vec<Menu>,
    pub open_menu: Option<OpenMenu>,
    pub context_menu: Option<menu::ContextMenu>,
    message: Option<(String, Instant)>,
    clipboard: Option<Clipboard>,
    find: FindOptions,
    replace_with: String,
    tx: Sender<AppEvent>,
    state: Option<ProjectState>,
    git: Option<Arc<GitRepo>>,
    pub git_branch: Option<String>,
    pub git_statuses: HashMap<PathBuf, FileStatus>,
    git_refreshing: bool,
    last_git_refresh: Instant,
    pub lsp: LspManager,
    pub diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,
    pub completion: Option<Completion>,
    pub hover: Option<String>,
    pending_completion: Option<u64>,
    pending_hover: Option<u64>,
    pending_definition: Option<u64>,
    pending_format: Option<u64>,
    /// A save waiting for format-on-save edits.
    pending_save: Option<PendingSave>,
    /// "Save All" on quit is in progress.
    quitting: bool,
    definitions: Vec<(PathBuf, lsp::Range)>,
    quick_open_files: Option<Vec<String>>,
    files_requested: bool,
    search_job: Option<SearchJob>,
    search_generation: u64,
    search_query: Option<FindOptions>,
    project_matches: Vec<ProjectMatch>,
    problems: Vec<(PathBuf, Diagnostic)>,
    last_disk_check: Instant,
    pub layout: Layout,
    pub should_quit: bool,
    session_dirty: bool,
    pub second_instance: bool,
    recover_pending: Vec<String>,
    /// "Don't Save" was chosen on quit: drop every unsaved change.
    discard_all_unsaved: bool,
    /// The user's answers about language server commands from the project config.
    trust: crate::session::TrustStore,
    /// Started as `pe FILE`: show just that file. The File Explorer starts
    /// hidden and the project's Session is neither restored nor saved, so
    /// opening one file never replaces the folder's Tabs.
    pub single_file: bool,
    /// Project-defined server commands still waiting for an Allow/Deny answer.
    trust_queue: Vec<config::ProjectCommand>,
    /// Tabs waiting to be announced to their language server (done after the
    /// next frame so starting a server never delays drawing).
    lsp_pending: Vec<u64>,
    syntax_warming: std::collections::HashSet<Language>,
}

fn now_minus(d: Duration) -> Instant {
    Instant::now().checked_sub(d).unwrap_or_else(Instant::now)
}

impl App {
    pub fn new(project: PathBuf, file: Option<PathBuf>, tx: Sender<AppEvent>) -> App {
        let (config, mut config_errors) = Config::load_for(Some(&project));
        let (keymap, key_errors) = Keymap::new(&config.keybindings);
        config_errors.extend(key_errors.into_iter().map(|e| format!("keybindings: {e}")));
        let trust = crate::session::TrustStore::load(&config::state_dir(), &project);
        let (servers, trust_queue) = effective_servers(&config, &trust);
        let (lsp, lsp_errors) = Self::make_lsp(servers, &project, &tx);
        config_errors.extend(lsp_errors);
        crate::editor::set_tab_width(config.editor.tab_width);
        let state = ProjectState::acquire(&config::state_dir(), &project).ok();
        let second_instance = state.as_ref().is_some_and(|s| !s.owner);
        let git = if config.git { GitRepo::open(&project).map(Arc::new) } else { None };
        let mut explorer = Explorer::new(project.clone(), config.explorer_width, Self::file_filter(&config));
        explorer.visible = config.explorer_visible;
        let mut app = App {
            theme: Theme::new(&config.theme, &config.colors),
            explorer,
            keymap,
            project,
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 1,
            dialog: None,
            menus: menu::menus(),
            open_menu: None,
            context_menu: None,
            message: None,
            clipboard: None,
            find: FindOptions::default(),
            replace_with: String::new(),
            tx,
            state,
            git_branch: git.as_ref().and_then(|g| g.branch()),
            git,
            git_statuses: HashMap::new(),
            git_refreshing: false,
            last_git_refresh: now_minus(GIT_REFRESH_EVERY),
            lsp,
            diagnostics: HashMap::new(),
            completion: None,
            hover: None,
            pending_completion: None,
            pending_hover: None,
            pending_definition: None,
            pending_format: None,
            pending_save: None,
            definitions: Vec::new(),
            quick_open_files: None,
            files_requested: false,
            search_job: None,
            search_generation: 0,
            search_query: None,
            project_matches: Vec::new(),
            problems: Vec::new(),
            last_disk_check: Instant::now(),
            layout: Layout::default(),
            should_quit: false,
            session_dirty: false,
            second_instance,
            recover_pending: Vec::new(),
            discard_all_unsaved: false,
            lsp_pending: Vec::new(),
            trust,
            trust_queue,
            single_file: file.is_some(),
            syntax_warming: std::collections::HashSet::new(),
            quitting: false,
            config,
        };
        if let Some(f) = file {
            app.explorer.visible = false;
            app.open_path(&f);
        } else {
            app.restore_session();
        }
        if app.tabs.is_empty() {
            app.new_tab(Document::untitled());
        }
        if second_instance {
            app.notify("Another PIC Editor owns this Project's Session; this window won't save it");
        }
        if !config_errors.is_empty() && app.dialog.is_none() {
            app.show_config_errors(&config_errors);
        }
        app
    }

    fn make_lsp(servers: HashMap<String, lsp::ServerConfig>, project: &Path, tx: &Sender<AppEvent>) -> (LspManager, Vec<String>) {
        let (servers, errors) = lsp::servers_by_language(&servers);
        let lsp_tx = tx.clone();
        let lsp = LspManager::new(
            servers,
            project.to_path_buf(),
            Arc::new(move |m| {
                let _ = lsp_tx.send(AppEvent::Lsp(m));
            }),
        );
        (lsp, errors)
    }

    fn file_filter(config: &Config) -> search::FileFilter {
        search::FileFilter::new(config.files.show_hidden, config.files.respect_gitignore, &config.files.exclude)
    }

    /// Menu label for `cmd`, reflecting current state where it matters.
    pub fn command_label(&self, cmd: Command) -> &'static str {
        match cmd {
            Command::ToggleHiddenFiles if self.explorer.filter.show_hidden => "Hide Hidden Files",
            Command::ToggleHiddenFiles => "Show Hidden Files",
            other => menu::short_label(other),
        }
    }

    /// Flips hidden files for this Project and saves it in the Project config
    /// (`.pic-editor/config.toml`), so it can be shared through the repository.
    fn toggle_hidden_files(&mut self) {
        let show = !self.explorer.filter.show_hidden;
        let saved = Config::save_project_show_hidden(&self.project, show);
        self.config.files.show_hidden = show;
        self.explorer.filter = Self::file_filter(&self.config);
        self.explorer.refresh();
        self.quick_open_files = None;
        let what = if show { "Showing hidden files" } else { "Hiding hidden files" };
        match saved {
            Ok(()) => self.notify(format!("{what} (saved to .pic-editor/config.toml)")),
            Err(e) => self.notify(format!("{what} (couldn't save .pic-editor/config.toml: {e})")),
        }
    }

    fn show_config_errors(&mut self, errors: &[String]) {
        let mut lines = vec![format!("{} problem{} in the configuration:", errors.len(), if errors.len() == 1 { "" } else { "s" })];
        lines.extend(errors.iter().take(20).map(|e| format!("• {e}")));
        if errors.len() > 20 {
            lines.push(format!("…and {} more (run `pe --check-config`)", errors.len() - 20));
        }
        lines.push("Invalid settings use their defaults.".into());
        self.dialog = Some(Dialog::new(DialogKind::Message, "Configuration").message(lines).width(90));
    }

    /// Re-reads the config file and applies it to the running editor.
    pub fn reload_config(&mut self) {
        let (config, mut errors) = Config::load_for(Some(&self.project));
        let (keymap, key_errors) = Keymap::new(&config.keybindings);
        errors.extend(key_errors.into_iter().map(|e| format!("keybindings: {e}")));
        let lsp_changed = config.lsp != self.config.lsp
            || config.lsp_enabled != self.config.lsp_enabled
            || config.lsp_from_project != self.config.lsp_from_project
            || config.lsp_user_commands != self.config.lsp_user_commands;
        let git_changed = config.git != self.config.git;
        self.keymap = keymap;
        self.theme = Theme::new(&config.theme, &config.colors);
        crate::editor::set_tab_width(config.editor.tab_width);
        self.explorer.width = config.explorer_width;
        self.explorer.filter = Self::file_filter(&config);
        self.explorer.refresh();
        self.quick_open_files = None;
        self.clipboard = None;
        self.config = config;
        if git_changed {
            self.git = if self.config.git { GitRepo::open(&self.project).map(Arc::new) } else { None };
            self.git_branch = self.git.as_ref().and_then(|g| g.branch());
            self.git_statuses.clear();
            self.refresh_git();
        }
        errors.extend(if lsp_changed {
            self.apply_lsp_config()
        } else {
            lsp::servers_by_language(&effective_servers(&self.config, &self.trust).0).1
        });
        for i in 0..self.tabs.len() {
            let mut t = self.tabs.remove(i);
            t.editor.soft_wrap = self.config.editor.soft_wrap;
            t.editor.scroll_step = self.config.scroll_lines;
            t.markers_stale = true;
            self.apply_settings(&mut t);
            self.tabs.insert(i, t);
        }
        if errors.is_empty() {
            self.notify("Configuration reloaded");
        } else {
            self.show_config_errors(&errors);
        }
    }

    /// Applies the current `[lsp]` config: only servers whose command changed
    /// restart, and Documents are reconnected to their (new) servers.
    fn apply_lsp_config(&mut self) -> Vec<String> {
        let (servers, queue) = effective_servers(&self.config, &self.trust);
        self.queue_trust_questions(queue);
        let (servers, errors) = lsp::servers_by_language(&servers);
        let reopen = self.lsp.update_configs(servers);
        for t in &mut self.tabs {
            let moved = t.editor.doc.path().is_some_and(|p| reopen.iter().any(|r| r == p));
            if moved {
                t.lsp_open = false;
            }
            if !t.lsp_open && t.language.is_some() && t.editor.doc.path().is_some() && !t.lsp_pending_queued(&self.lsp_pending) {
                self.lsp_pending.push(t.id);
            }
        }
        errors
    }

    /// Whether `lang` would have a server from the project config if the user had allowed it.
    fn project_server_not_allowed(&self, lang: Language) -> bool {
        self.config.lsp_from_project.iter().any(|name| {
            self.config.lsp.get(name).is_some_and(|sc| {
                let serves =
                    if sc.languages.is_empty() { name == lang.config_key() } else { sc.languages.iter().any(|l| l == lang.config_key()) };
                serves && self.trust.decision(name, &sc.command, &sc.args) != Some(true)
            })
        })
    }

    fn queue_trust_questions(&mut self, queue: Vec<config::ProjectCommand>) {
        for q in queue {
            if !self.trust_queue.contains(&q) {
                self.trust_queue.push(q);
            }
        }
    }

    /// Asks about the next project-defined server command, when nothing else is on screen.
    fn ask_next_trust_question(&mut self) {
        if self.dialog.is_some() || self.trust_queue.is_empty() {
            return;
        }
        let q = self.trust_queue.remove(0);
        let mut cmd = q.command.clone();
        for a in &q.args {
            cmd.push(' ');
            cmd.push_str(a);
        }
        let langs = if q.languages.is_empty() { q.server.clone() } else { q.languages.join(", ") };
        let mut d = Dialog::new(DialogKind::TrustCommand(q.clone()), "Language Server")
            .message([
                "This project's .pic-editor/config.toml wants to start a language server:".to_string(),
                String::new(),
                format!("  {cmd}"),
                format!("  for: {langs}"),
                String::new(),
                "Allow it in this project? Your answer is saved outside the project, and you'll be asked again if the command changes."
                    .to_string(),
            ])
            .buttons(&["Allow", "Deny"])
            .width(84);
        d.focus = crate::dialog::Focus::Button(1);
        self.dialog = Some(d);
    }

    /// Stops every language server and reconnects the open Documents.
    fn restart_lsp(&mut self) -> Vec<String> {
        self.lsp.shutdown();
        let (servers, queue) = effective_servers(&self.config, &self.trust);
        self.queue_trust_questions(queue);
        let (lsp, errors) = Self::make_lsp(servers, &self.project, &self.tx);
        self.lsp = lsp;
        self.diagnostics.clear();
        for t in &mut self.tabs {
            if t.lsp_open || (t.language.is_some() && t.editor.doc.path().is_some()) {
                t.lsp_open = false;
                self.lsp_pending.push(t.id);
            }
        }
        errors
    }

    /// The Document's language: `[files.associations]` first, then the file name.
    fn language_for(&self, path: Option<&Path>) -> Option<Language> {
        let path = path?;
        let rel = path.strip_prefix(&self.project).unwrap_or(path);
        let name = path.file_name().map(Path::new);
        for (pattern, lang) in &self.config.files.associations {
            if let Ok(g) = globset::GlobBuilder::new(pattern).literal_separator(true).build() {
                let m = g.compile_matcher();
                if m.is_match(rel) || name.is_some_and(|n| m.is_match(n)) {
                    return Language::from_key(lang);
                }
            }
        }
        Language::from_path(path)
    }

    /// Resolves indentation, line endings and save-time options for a Tab:
    /// `.editorconfig` first, then the file's own style, then the config.
    fn apply_settings(&self, tab: &mut Tab) {
        let ec = tab.editor.doc.path().map(crate::editorconfig::for_file).unwrap_or_default();
        let mut s = self.config.for_language(tab.language);
        let doc = &mut tab.editor.doc;
        doc.indent = match (ec.indent_style, doc.detected_indent.clone()) {
            (Some(config::IndentStyle::Tabs), _) => crate::document::Indent::Tabs,
            (Some(config::IndentStyle::Spaces), _) => crate::document::Indent::Spaces(ec.indent_size.unwrap_or(s.indent_size)),
            (None, Some(found)) => found,
            (None, None) => match s.indent_style {
                config::IndentStyle::Tabs => crate::document::Indent::Tabs,
                config::IndentStyle::Spaces => crate::document::Indent::Spaces(ec.indent_size.unwrap_or(s.indent_size)),
            },
        };
        if let Some(eol) = ec.end_of_line
            && doc.len() == 0
        {
            doc.line_ending = eol;
        }
        if let Some(v) = ec.trim_trailing_whitespace {
            s.trim_trailing_whitespace = v;
        }
        if let Some(v) = ec.insert_final_newline {
            s.final_newline = v;
        }
        tab.settings = s;
    }

    // ---- small helpers -----------------------------------------------------

    pub fn notify(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), Instant::now()));
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_ref().filter(|(_, t)| t.elapsed() < MESSAGE_TTL).map(|(m, _)| m.as_str())
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    pub fn editor(&mut self) -> &mut Editor {
        &mut self.tabs[self.active].editor
    }

    fn tab_index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn clipboard(&mut self) -> &mut Clipboard {
        let mode = self.config.clipboard;
        self.clipboard.get_or_insert_with(|| Clipboard::new(mode))
    }

    /// Status of the language server for the active Tab.
    pub fn lsp_status(&self) -> Option<(Language, ServerStatus)> {
        let tab = self.tab();
        let lang = tab.language?;
        if tab.editor.doc.large {
            return None;
        }
        Some((lang, self.lsp.status(lang)))
    }

    pub fn active_diagnostics(&self) -> &[Diagnostic] {
        self.tab().editor.doc.path().and_then(|p| self.diagnostics.get(p)).map_or(&[], |v| v.as_slice())
    }

    fn resolve_path(&self, input: &str) -> PathBuf {
        let input = input.trim();
        let p = if let Some(rest) = input.strip_prefix("~/") {
            std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest)
        } else {
            PathBuf::from(input)
        };
        let p = if p.is_absolute() { p } else { self.project.join(p) };
        normalize(&p)
    }

    // ---- tabs and documents -------------------------------------------------

    fn new_tab(&mut self, doc: Document) -> usize {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let mut editor = Editor::new(doc);
        editor.soft_wrap = self.config.editor.soft_wrap;
        editor.scroll_step = self.config.scroll_lines;
        let mut tab = Tab {
            id,
            editor,
            language: None,
            syntax: None,
            loading: false,
            journal_id: journal::new_journal_id(id),
            journal: None,
            git_base: None,
            git_markers: HashMap::new(),
            markers_stale: true,
            settings: self.config.for_language(None),
            lsp_open: false,
            disk_conflict_seen: false,
        };
        self.attach_services(&mut tab);
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.session_dirty = true;
        self.active
    }

    /// (Re)connects a Tab to syntax highlighting, LSP and git after its
    /// Document or path changed.
    fn attach_services(&mut self, tab: &mut Tab) {
        if tab.lsp_open {
            if let Some(p) = tab.editor.doc.path() {
                self.lsp.did_close(p);
            }
            tab.lsp_open = false;
        }
        // Changes made before attaching (e.g. edits replayed from a Recovery
        // journal) are already in the text: start the new journal from them so
        // a second crash still recovers everything.
        let changes = tab.editor.doc.take_changes();
        if tab.editor.doc.is_dirty()
            && !changes.is_empty()
            && tab.journal.is_none()
            && let Some(state) = &self.state
        {
            tab.journal = Some(JournalWriter::start(state.journal_path(&tab.journal_id), &tab.editor.doc, &changes));
            self.session_dirty = true;
        }
        tab.language = self.language_for(tab.editor.doc.path());
        self.apply_settings(tab);
        let doc = &tab.editor.doc;
        tab.syntax = None;
        if !doc.large && !tab.loading {
            if let Some(lang) = tab.language {
                if crate::syntax::is_ready(lang) {
                    if let Some(mut s) = Syntax::new(lang) {
                        s.parse(doc);
                        tab.syntax = Some(s);
                    }
                } else if self.syntax_warming.insert(lang) {
                    // Compiling a grammar takes tens of ms: do it off the UI thread.
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        crate::syntax::warm(lang);
                        let _ = tx.send(AppEvent::SyntaxReady(lang));
                    });
                }
            }
            if tab.language.is_some() && doc.path().is_some() {
                self.lsp_pending.push(tab.id);
            }
        }
        tab.git_base = match (&self.git, doc.path()) {
            (Some(g), Some(p)) if !doc.large => g.head_content(p),
            _ => None,
        };
        tab.git_markers.clear();
        tab.markers_stale = true;
    }

    /// Opens `path` in a Tab (or focuses the existing one).
    pub fn open_path(&mut self, path: &Path) -> Option<usize> {
        let path = normalize(&if path.is_absolute() { path.to_path_buf() } else { self.project.join(path) });
        if let Some(i) = self.tabs.iter().position(|t| t.editor.doc.path() == Some(path.as_path())) {
            self.active = i;
            return Some(i);
        }
        if path.is_dir() {
            self.explorer.visible = true;
            self.explorer.select_path(&path);
            return None;
        }
        let threshold = self.config.large_threshold_bytes();
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        // Replace a pristine untitled Tab instead of piling up empty Tabs.
        let replace = self.tabs.len() == 1
            && self.tabs[0].editor.doc.path().is_none()
            && !self.tabs[0].editor.doc.is_dirty()
            && self.tabs[0].editor.doc.len() == 0;
        let idx = if size >= threshold {
            self.open_large(&path, threshold)
        } else {
            match Document::open_with(&path, threshold) {
                Ok(doc) => {
                    let ro = doc.read_only;
                    let i = self.new_tab(doc);
                    if ro {
                        self.notify("Opened read-only: the file is not valid UTF-8");
                    }
                    i
                }
                Err(e) => {
                    self.notify(format!("Can't open {}: {e:#}", path.display()));
                    return None;
                }
            }
        };
        if replace && self.tabs.len() > 1 {
            self.tabs.remove(0);
            self.active = self.tabs.len() - 1;
        }
        self.explorer.reveal(&path);
        Some(idx)
    }

    /// Shows the first screen of a Large file immediately while the line index
    /// is built on a background thread.
    fn open_large(&mut self, path: &Path, threshold: u64) -> usize {
        let mut preview = vec![0u8; PREVIEW_BYTES];
        let n = std::fs::File::open(path).and_then(|mut f| std::io::Read::read(&mut f, &mut preview)).unwrap_or(0);
        preview.truncate(n);
        if let Some(nl) = memchr::memrchr(b'\n', &preview) {
            preview.truncate(nl + 1);
        }
        let mut doc = Document::from_bytes(Some(path.to_path_buf()), preview);
        doc.read_only = true;
        doc.large = true;
        let idx = self.new_tab(doc);
        self.tabs[idx].loading = true;
        let id = self.tabs[idx].id;
        let tx = self.tx.clone();
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            let result = Document::open_with(&path, threshold).map(Box::new).map_err(|e| format!("{e:#}"));
            let _ = tx.send(AppEvent::Loaded { tab: id, result });
        });
        idx
    }

    fn finish_loading(&mut self, id: u64, result: Result<Box<Document>, String>) {
        let Some(i) = self.tab_index(id) else { return };
        match result {
            Ok(doc) => {
                let mut tab = self.tabs.remove(i);
                tab.loading = false;
                tab.editor.doc = *doc;
                tab.editor.clamp();
                self.attach_services(&mut tab);
                self.tabs.insert(i, tab);
            }
            Err(e) => {
                self.tabs[i].loading = false;
                self.notify(format!("Loading failed: {e}"));
            }
        }
    }

    fn replace_doc(&mut self, i: usize, doc: Document) {
        let mut tab = self.tabs.remove(i);
        tab.editor.doc = doc;
        tab.editor.clamp();
        self.attach_services(&mut tab);
        self.tabs.insert(i, tab);
    }

    /// Closes Tab `i` without asking.
    fn close_tab_now(&mut self, i: usize) {
        let tab = self.tabs.remove(i);
        if tab.lsp_open
            && let Some(p) = tab.editor.doc.path()
        {
            self.lsp.did_close(p);
        }
        if let Some(j) = tab.journal {
            j.discard();
        }
        if self.tabs.is_empty() {
            self.new_tab(Document::untitled());
        }
        self.active = self.active.min(self.tabs.len() - 1);
        if self.active > i {
            self.active -= 1;
        }
        self.completion = None;
        self.session_dirty = true;
    }

    fn request_close_tab(&mut self, i: usize) {
        if self.tabs[i].editor.doc.is_dirty() {
            self.active = i;
            let name = self.tabs[i].editor.doc.short_name();
            self.dialog = Some(
                Dialog::new(DialogKind::ConfirmClose { tab: self.tabs[i].id }, "Unsaved Changes")
                    .message([format!("Save changes to {name}?")])
                    .buttons(&["Save", "Don't Save", "Cancel"])
                    .width(50),
            );
        } else {
            self.close_tab_now(i);
        }
    }

    /// Saves Tab `i` (after save-time cleanups and, if configured, formatting).
    fn save_tab(&mut self, i: usize, then: AfterSave) -> SaveResult {
        if self.tabs[i].loading {
            self.notify("Still loading...");
            return SaveResult::Failed;
        }
        if self.tabs[i].editor.doc.path().is_none() {
            self.open_save_as(self.tabs[i].id, then);
            return SaveResult::Failed;
        }
        let s = self.tabs[i].settings;
        let cleanups = self.tabs[i].editor.doc.cleanup_edits(s.trim_trailing_whitespace, s.final_newline);
        if !cleanups.is_empty() {
            self.tabs[i].editor.apply_edits(cleanups);
        }
        if s.format_on_save && self.tabs[i].lsp_open {
            self.sync();
            let (size, spaces) = match self.tabs[i].editor.doc.indent {
                crate::document::Indent::Tabs => (crate::editor::tab_width() as u32, false),
                crate::document::Indent::Spaces(n) => (n as u32, true),
            };
            let path = self.tabs[i].editor.doc.path().unwrap().to_path_buf();
            if let Some(request) = self.lsp.formatting(&path, &self.tabs[i].editor.doc, size, spaces) {
                self.pending_save = Some(PendingSave { tab: self.tabs[i].id, request, started: Instant::now(), then });
                self.notify("Formatting...");
                return SaveResult::Pending;
            }
        }
        if self.write_tab(i) { SaveResult::Saved } else { SaveResult::Failed }
    }

    /// Writes Tab `i` to disk.
    fn write_tab(&mut self, i: usize) -> bool {
        match self.tabs[i].editor.doc.save() {
            Ok(()) => {
                let name = self.tabs[i].editor.doc.short_name();
                self.notify(format!("Saved {name}"));
                if let Some(j) = self.tabs[i].journal.take() {
                    j.discard();
                }
                let path = self.tabs[i].editor.doc.path().map(Path::to_path_buf);
                if let Some(p) = &path {
                    self.lsp.did_save(p, &self.tabs[i].editor.doc);
                }
                self.tabs[i].disk_conflict_seen = false;
                self.refresh_git();
                let is_config = |p: &PathBuf| {
                    normalize(p) == normalize(&Config::path()) || normalize(p) == normalize(&Config::project_path(&self.project))
                };
                if path.as_ref().is_some_and(is_config) {
                    self.reload_config();
                }
                true
            }
            Err(e) => {
                self.notify(format!("Save failed: {e:#}"));
                false
            }
        }
    }

    /// Finishes a save that waited for formatting (or gave up waiting).
    fn finish_pending_save(&mut self, edits: Option<Vec<lsp::TextEdit>>) {
        let Some(p) = self.pending_save.take() else { return };
        let Some(i) = self.tab_index(p.tab) else { return };
        if let Some(edits) = edits {
            let doc = &self.tabs[i].editor.doc;
            let edits: Vec<(Range<usize>, Vec<u8>)> = edits
                .into_iter()
                .map(|e| (lsp::position_to_byte(doc, e.range.start)..lsp::position_to_byte(doc, e.range.end), e.new_text.into_bytes()))
                .collect();
            if !edits.is_empty() {
                self.tabs[i].editor.apply_edits(edits);
            }
        }
        if self.write_tab(i) {
            self.after_save(i, p.then);
        }
    }

    fn after_save(&mut self, i: usize, then: AfterSave) {
        match then {
            AfterSave::Nothing => {}
            AfterSave::CloseTab => self.close_tab_now(i),
            AfterSave::Quit => self.save_all_then_quit(),
        }
    }

    /// "Save All" on quit: saves each dirty Tab in turn (asking for names of
    /// Untitled ones), then quits.
    fn save_all_then_quit(&mut self) {
        self.quitting = true;
        for i in 0..self.tabs.len() {
            if !self.tabs[i].editor.doc.is_dirty() {
                continue;
            }
            self.active = i;
            match self.save_tab(i, AfterSave::Quit) {
                SaveResult::Saved => {}
                // Save As or formatting will call back here when done.
                SaveResult::Pending => return,
                SaveResult::Failed => {
                    if self.dialog.is_none() {
                        self.quitting = false;
                    }
                    return;
                }
            }
        }
        self.should_quit = true;
    }

    fn open_save_as(&mut self, tab: u64, then: AfterSave) {
        let current = self.tab_index(tab).and_then(|i| self.tabs[i].editor.doc.path().map(|p| self.display_path(p))).unwrap_or_default();
        self.dialog = Some(
            Dialog::new(DialogKind::SaveAs { tab, then }, "Save As").input("File name:", &current).buttons(&["Save", "Cancel"]).width(70),
        );
    }

    /// Path relative to the Project when inside it.
    pub fn display_path(&self, p: &Path) -> String {
        p.strip_prefix(&self.project).map_or_else(|_| p.display().to_string(), |r| r.display().to_string())
    }

    // ---- event handling ----------------------------------------------------

    pub fn handle(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::Term(Event::Key(key)) if key.kind != KeyEventKind::Release => self.on_key(key),
            AppEvent::Term(Event::Mouse(m)) => self.on_mouse(m),
            AppEvent::Term(Event::Paste(text)) => {
                if let Some(d) = &mut self.dialog {
                    if d.kind == DialogKind::FindInProject && (text.contains('\n') || text.contains('\r')) {
                        d.message = vec!["Multi-line search isn't supported".into()];
                    } else if d.paste(&text) == DialogAction::Changed {
                        self.dialog_changed();
                    }
                } else if !self.explorer.focused {
                    self.editor().paste_text(&text);
                }
            }
            AppEvent::Term(Event::FocusGained) => {
                self.check_disk();
                self.refresh_git();
            }
            AppEvent::Term(_) => {}
            AppEvent::Loaded { tab, result } => self.finish_loading(tab, result),
            AppEvent::Files { files } => {
                self.quick_open_files = Some(files);
                self.files_requested = false;
                if matches!(self.dialog.as_ref().map(|d| &d.kind), Some(DialogKind::QuickOpen)) {
                    self.dialog_changed();
                }
            }
            AppEvent::ProjectMatches { generation, matches, done } => {
                if generation == self.search_generation {
                    self.project_matches.extend(matches);
                    self.update_project_results(done);
                }
            }
            AppEvent::Lsp(m) => {
                for update in self.lsp.handle(m) {
                    self.on_lsp(update);
                }
            }
            AppEvent::SyntaxReady(lang) => {
                self.syntax_warming.remove(&lang);
                // Deliver pending changes elsewhere first; the new tree parses the current text.
                self.sync();
                for t in &mut self.tabs {
                    if t.language == Some(lang)
                        && t.syntax.is_none()
                        && !t.editor.doc.large
                        && !t.loading
                        && let Some(mut s) = Syntax::new(lang)
                    {
                        s.parse(&t.editor.doc);
                        t.syntax = Some(s);
                    }
                }
            }
            AppEvent::Git { branch, statuses, heads } => {
                self.git_refreshing = false;
                self.git_branch = branch;
                self.git_statuses = statuses;
                for (path, head) in heads {
                    for t in self.tabs.iter_mut().filter(|t| t.editor.doc.path() == Some(path.as_path())) {
                        if t.git_base != head {
                            t.git_base = head.clone();
                            t.markers_stale = true;
                        }
                    }
                }
            }
        }
        self.sync();
    }

    fn on_key(&mut self, key: KeyEvent) {
        self.hover = None;
        if self.dialog.is_some() {
            return self.dialog_key(key);
        }
        if self.open_menu.is_some() {
            return self.menu_key(key);
        }
        if self.context_menu.is_some() {
            return self.context_menu_key(key);
        }
        let chord = KeyChord::from_event(&key);

        if self.completion.is_some() && self.completion_key(&key) {
            return;
        }
        if let Some(cmd) = self.keymap.get(&chord) {
            return self.execute(cmd);
        }
        // Alt+letter opens a menu; F10 opens the first one.
        if chord.mods == KeyModifiers::ALT
            && let KeyCode::Char(c) = chord.code
            && let Some(m) = menu::by_hotkey(&self.menus, c)
        {
            self.open_menu = Some(OpenMenu::new(&self.menus, m));
            return;
        }
        if chord.code == KeyCode::F(10) && chord.mods.is_empty() {
            self.open_menu = Some(OpenMenu::new(&self.menus, 0));
            return;
        }
        if self.explorer.focused && self.explorer.visible {
            return self.explorer_key(key);
        }
        if key.code == KeyCode::Esc {
            self.completion = None;
            return;
        }
        let typed = matches!(key.code, KeyCode::Char(_)) && !chord.mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let ed = self.editor();
        ed.handle_key(&key);
        if let Some(m) = ed.message.take() {
            self.notify(m);
        }
        if typed {
            self.after_typing(key.code);
        }
    }

    /// Keeps the completion popup in sync with typing, and auto-triggers it
    /// after `.` or `::`.
    fn after_typing(&mut self, code: KeyCode) {
        if self.completion.is_some() {
            self.refilter_completion();
        } else if let KeyCode::Char(c) = code {
            let cursor = self.tab().editor.cursor;
            let trigger = c == '.' || (c == ':' && cursor >= 2 && self.tab().editor.doc.byte_at(cursor - 2) == Some(b':'));
            if trigger {
                self.request_completion(false);
            }
        }
    }

    fn completion_key(&mut self, key: &KeyEvent) -> bool {
        let Some(c) = &mut self.completion else { return false };
        match key.code {
            KeyCode::Up => c.selected = c.selected.saturating_sub(1),
            KeyCode::Down => c.selected = (c.selected + 1).min(c.filtered.len().saturating_sub(1)),
            KeyCode::PageUp => c.selected = c.selected.saturating_sub(8),
            KeyCode::PageDown => c.selected = (c.selected + 8).min(c.filtered.len().saturating_sub(1)),
            KeyCode::Enter | KeyCode::Tab => self.accept_completion(),
            KeyCode::Esc => self.completion = None,
            _ => return false,
        }
        true
    }

    fn explorer_key(&mut self, key: KeyEvent) {
        let page = self.explorer.height.max(1) as isize;
        match key.code {
            KeyCode::Up => self.explorer.move_by(-1),
            KeyCode::Down => self.explorer.move_by(1),
            KeyCode::PageUp => self.explorer.move_by(-page),
            KeyCode::PageDown => self.explorer.move_by(page),
            KeyCode::Home => self.explorer.move_by(isize::MIN / 2),
            KeyCode::End => self.explorer.move_by(isize::MAX / 2),
            KeyCode::Left => self.explorer.collapse(),
            KeyCode::Right => self.explorer.expand(),
            KeyCode::Enter => self.explorer_activate(true),
            KeyCode::F(2) => self.execute(Command::RenameInProject),
            KeyCode::Delete => self.execute(Command::DeleteInProject),
            KeyCode::Esc => self.explorer.focused = false,
            KeyCode::Char(c) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {
                // Jump to the next entry starting with the typed letter.
                let n = self.explorer.nodes.len();
                let start = self.explorer.selected;
                let lc = c.to_ascii_lowercase();
                if let Some(off) = (1..=n).find(|o| self.explorer.nodes[(start + o) % n].name.to_ascii_lowercase().starts_with(lc)) {
                    self.explorer.selected = (start + off) % n;
                    self.explorer.keep_visible();
                }
            }
            _ => {}
        }
    }

    /// Opens the selected file (or toggles the selected folder).
    fn explorer_activate(&mut self, focus_editor: bool) {
        let Some(node) = self.explorer.selected_node().cloned() else { return };
        if node.is_dir {
            self.explorer.toggle(&node.path);
        } else {
            self.open_path(&node.path);
            if focus_editor {
                self.explorer.focused = false;
            }
        }
    }

    fn context_menu_key(&mut self, key: KeyEvent) {
        let Some(cm) = &mut self.context_menu else { return };
        match key.code {
            KeyCode::Esc => self.context_menu = None,
            KeyCode::Up => cm.move_by(-1),
            KeyCode::Down => cm.move_by(1),
            KeyCode::Enter | KeyCode::Char(' ') => {
                let cmd = cm.command();
                self.context_menu = None;
                if let Some(cmd) = cmd {
                    self.execute(cmd);
                }
            }
            _ => {}
        }
    }

    fn menu_key(&mut self, key: KeyEvent) {
        let Some(mut m) = self.open_menu else { return };
        match key.code {
            KeyCode::F(10) => self.open_menu = None,
            KeyCode::Esc => {
                if m.sub.is_some() {
                    m.sub = None;
                } else {
                    self.open_menu = None;
                }
            }
            KeyCode::Up => m.move_item(&self.menus, -1),
            KeyCode::Down => m.move_item(&self.menus, 1),
            KeyCode::Left => {
                if m.sub.is_some() {
                    m.sub = None;
                } else {
                    m.move_menu(&self.menus, -1);
                }
            }
            KeyCode::Right => {
                if m.sub.is_some() || !m.open_sub(&self.menus) {
                    m.move_menu(&self.menus, 1);
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(cmd) = m.command(&self.menus) {
                    self.open_menu = None;
                    self.execute(cmd);
                    return;
                }
                m.open_sub(&self.menus);
            }
            KeyCode::Char(c) => {
                if let Some(i) = menu::by_hotkey(&self.menus, c) {
                    m = OpenMenu::new(&self.menus, i);
                }
            }
            _ => {}
        }
        if self.open_menu.is_some() {
            self.open_menu = Some(m);
        }
    }

    fn on_mouse(&mut self, ev: MouseEvent) {
        let at = |r: Rect| ev.column >= r.x && ev.column < r.right() && ev.row >= r.y && ev.row < r.bottom();
        let click = matches!(ev.kind, MouseEventKind::Down(MouseButton::Left));
        if self.dialog.is_some() {
            let action = self.dialog.as_mut().unwrap().handle_mouse(&ev);
            self.dialog_action(action);
            return self.preview_theme();
        }
        if click {
            self.hover = None;
        }
        // Context menu.
        if let Some(cm) = &mut self.context_menu {
            let r = self.layout.context_menu;
            if at(r) {
                let row = (ev.row - r.y).saturating_sub(1) as usize;
                if row < cm.items.len() {
                    cm.selected = row;
                    if click {
                        let cmd = cm.items[row];
                        self.context_menu = None;
                        self.execute(cmd);
                    }
                }
                return;
            }
            if matches!(ev.kind, MouseEventKind::Down(_)) {
                self.context_menu = None;
                return;
            }
        }
        // Menu bar, dropdowns and Submenus.
        if let Some(m) = self.open_menu {
            let sub_rect = self.layout.submenu;
            if m.sub.is_some() && at(sub_rect) {
                let row = (ev.row - sub_rect.y).saturating_sub(1) as usize;
                if let Some(items) = m.submenu(&self.menus)
                    && row < items.len()
                {
                    if click {
                        let cmd = items[row];
                        self.open_menu = None;
                        self.execute(cmd);
                    } else {
                        self.open_menu = Some(OpenMenu { sub: Some(row), ..m });
                    }
                }
                return;
            }
            if at(self.layout.menu_dropdown) {
                let row = (ev.row - self.layout.menu_dropdown.y).saturating_sub(1) as usize;
                let hovering = matches!(ev.kind, MouseEventKind::Moved | MouseEventKind::Drag(_));
                match self.menus[m.menu].items.get(row) {
                    Some(menu::MenuItem::Command(cmd)) if click => {
                        let cmd = *cmd;
                        self.open_menu = None;
                        self.execute(cmd);
                    }
                    Some(menu::MenuItem::Command(_)) if hovering => self.open_menu = Some(OpenMenu { menu: m.menu, item: row, sub: None }),
                    // Hovering or clicking a Submenu item opens it.
                    Some(menu::MenuItem::Submenu { .. }) if click || hovering => {
                        let keep = if m.item == row { m.sub } else { None };
                        self.open_menu = Some(OpenMenu { menu: m.menu, item: row, sub: Some(keep.unwrap_or(0)) });
                    }
                    _ => {}
                }
                return;
            }
            if click && !at(self.layout.menu_bar) {
                self.open_menu = None;
                return;
            }
        }
        if click && at(self.layout.menu_bar) {
            let spans = menu::title_spans(&self.menus, self.layout.menu_bar.x);
            match spans.iter().position(|&(a, b)| ev.column >= a && ev.column < b) {
                Some(i) if self.open_menu.map(|m| m.menu) == Some(i) => self.open_menu = None,
                Some(i) => self.open_menu = Some(OpenMenu::new(&self.menus, i)),
                None => self.open_menu = None,
            }
            return;
        }
        if at(self.layout.tab_bar) && matches!(ev.kind, MouseEventKind::Down(_)) {
            if let Some(&(r, close, i)) = self.layout.tabs.iter().find(|(r, _, _)| at(*r)) {
                let _ = r;
                if at(close) || matches!(ev.kind, MouseEventKind::Down(MouseButton::Middle)) {
                    self.request_close_tab(i);
                } else {
                    self.active = i;
                    self.completion = None;
                }
            }
            return;
        }
        if click && at(self.layout.status) {
            if let Some(&(_, cmd)) = self.layout.status_items.iter().find(|(r, _)| at(*r)) {
                self.execute(cmd);
            }
            return;
        }
        if self.explorer.visible && click && at(self.layout.explorer_title) {
            self.explorer.focused = true;
            return;
        }
        if self.explorer.visible && at(self.layout.explorer) {
            match ev.kind {
                MouseEventKind::Down(MouseButton::Right) => {
                    self.explorer.focused = true;
                    let row = self.explorer.scroll + (ev.row - self.layout.explorer.y) as usize;
                    if row < self.explorer.nodes.len() {
                        self.explorer.selected = row;
                    }
                    self.context_menu = Some(menu::ContextMenu::new(menu::explorer_commands(), ev.column, ev.row));
                }
                MouseEventKind::ScrollUp => self.explorer.scroll = self.explorer.scroll.saturating_sub(3),
                MouseEventKind::ScrollDown => {
                    self.explorer.scroll =
                        (self.explorer.scroll + 3).min(self.explorer.nodes.len().saturating_sub(self.explorer.height.max(1)))
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    self.explorer.focused = true;
                    let row = self.explorer.scroll + (ev.row - self.layout.explorer.y) as usize;
                    if row < self.explorer.nodes.len() {
                        self.explorer.selected = row;
                        self.explorer_activate(false);
                    }
                }
                _ => {}
            }
            return;
        }
        if at(self.layout.editor) || matches!(ev.kind, MouseEventKind::Drag(_)) {
            if click {
                self.explorer.focused = false;
                self.completion = None;
            }
            self.editor().handle_mouse(&ev);
        }
    }

    // ---- commands ----------------------------------------------------------

    pub fn execute(&mut self, cmd: Command) {
        self.open_menu = None;
        if !matches!(cmd, Command::Completion) {
            self.completion = None;
        }
        match cmd {
            Command::NewDocument => {
                self.new_tab(Document::untitled());
            }
            Command::OpenFile => {
                self.dialog =
                    Some(Dialog::new(DialogKind::OpenFile, "Open File").input("File name:", "").buttons(&["Open", "Cancel"]).width(70))
            }
            Command::QuickOpen => self.open_quick_open(),
            Command::Save => {
                self.save_tab(self.active, AfterSave::Nothing);
            }
            Command::SaveAs => self.open_save_as(self.tab().id, AfterSave::Nothing),
            Command::CloseTab => self.request_close_tab(self.active),
            Command::Quit => self.request_quit(),
            Command::Undo => {
                if !self.editor().undo() {
                    self.notify("Nothing to undo");
                }
            }
            Command::Redo => {
                if !self.editor().redo() {
                    self.notify("Nothing to redo");
                }
            }
            Command::Copy => {
                if let Some(t) = self.tab().editor.selected_text() {
                    self.clipboard().set(t);
                }
            }
            Command::Cut => {
                if let Some(t) = self.editor().cut() {
                    self.clipboard().set(t);
                }
            }
            Command::Paste => {
                let text = self.clipboard().get();
                if !text.is_empty() {
                    if let Some(d) = &mut self.dialog {
                        if d.kind == DialogKind::FindInProject && (text.contains('\n') || text.contains('\r')) {
                            d.message = vec!["Multi-line search isn't supported".into()];
                        } else if d.paste(&text) == DialogAction::Changed {
                            self.dialog_changed();
                        }
                    } else {
                        self.editor().paste_text(&text);
                    }
                }
            }
            Command::SelectAll => self.editor().select_all(),
            Command::ToggleLineEnding => {
                let tab = self.tab_mut();
                if tab.editor.doc.large || tab.editor.doc.read_only {
                    self.notify("Can't convert line endings of this document");
                } else {
                    let to = if tab.editor.doc.line_ending == LineEnding::Lf { LineEnding::CrLf } else { LineEnding::Lf };
                    let cursor = tab.editor.cursor;
                    tab.editor.doc.convert_line_endings(to, cursor);
                    tab.editor.clamp();
                    self.notify(format!("Line endings: {}", to.label()));
                }
            }
            Command::ToggleComment => {
                let Some(lang) = self.tab().language else {
                    return self.notify("This language has no comment syntax");
                };
                let syntax = lang.comment_syntax();
                if syntax.line.is_none() && syntax.block.is_none() {
                    return self.notify("This language has no comment syntax");
                }
                let message = {
                    let ed = self.editor();
                    ed.toggle_comment(syntax);
                    ed.message.take()
                };
                if let Some(m) = message {
                    self.notify(m);
                }
            }
            Command::Find => self.open_find(false),
            Command::Replace => self.open_find(true),
            Command::FindNext => {
                self.find_next(false);
            }
            Command::FindPrevious => {
                self.find_next(true);
            }
            Command::FindInProject => self.open_project_search(),
            Command::GoToLine => {
                let line = self.tab().editor.cursor_line() + 1;
                self.dialog = Some(
                    Dialog::new(DialogKind::GoToLine, "Go to Line")
                        .input("Line[:column]:", &line.to_string())
                        .buttons(&["Go", "Cancel"])
                        .width(40),
                );
            }
            Command::GoToDefinition => self.lsp_request(|lsp, p, d, pos| lsp.definition(p, d, pos), |a, id| a.pending_definition = id),
            Command::Hover => self.lsp_request(|lsp, p, d, pos| lsp.hover(p, d, pos), |a, id| a.pending_hover = id),
            Command::Completion => self.request_completion(true),
            Command::FormatDocument => {
                let indent = self.tab().editor.doc.indent.clone();
                let (size, spaces) = match indent {
                    crate::document::Indent::Tabs => (crate::editor::tab_width() as u32, false),
                    crate::document::Indent::Spaces(n) => (n as u32, true),
                };
                self.lsp_request(move |lsp, p, d, _| lsp.formatting(p, d, size, spaces), |a, id| a.pending_format = id);
            }
            Command::Problems => self.open_problems(),
            Command::ToggleExplorer => {
                self.explorer.visible = !self.explorer.visible;
                self.explorer.focused = self.explorer.visible && self.explorer.focused;
                self.session_dirty = true;
            }
            Command::FocusExplorer => {
                if self.explorer.focused {
                    self.explorer.focused = false;
                } else {
                    self.explorer.visible = true;
                    self.explorer.focused = true;
                    if let Some(p) = self.tab().editor.doc.path().map(Path::to_path_buf) {
                        self.explorer.reveal(&p);
                    }
                }
            }
            Command::RefreshExplorer => {
                self.explorer.refresh();
                self.quick_open_files = None;
                self.refresh_git();
            }
            Command::ToggleWordWrap => {
                let wrap = !self.tab().editor.soft_wrap;
                for t in &mut self.tabs {
                    t.editor.soft_wrap = wrap;
                    t.editor.reveal_cursor();
                }
                let large = self.tab().editor.doc.large;
                self.notify(match (wrap, large) {
                    (true, true) => "Word wrap on (not available in Large file mode)",
                    (true, false) => "Word wrap on",
                    _ => "Word wrap off",
                });
            }
            Command::NextTab => {
                self.active = (self.active + 1) % self.tabs.len();
            }
            Command::PreviousTab => {
                self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
            }
            Command::ChooseTheme => {
                let current = self.theme.name.to_string();
                let items = crate::theme::THEMES.iter().map(|t| ListItem::new(*t, if *t == current { "current" } else { "" })).collect();
                let mut d = Dialog::new(DialogKind::Theme { original: current.clone() }, "Theme")
                    .message(["Move through the list to preview a theme."])
                    .list(items)
                    .buttons(&["Apply", "Cancel"])
                    .width(44);
                if let Some(l) = &mut d.list {
                    l.selected = crate::theme::THEMES.iter().position(|t| *t == current).unwrap_or(0);
                }
                self.dialog = Some(d);
            }
            Command::NewFileInProject | Command::NewFolderInProject => {
                let dir = self.explorer.target_dir();
                let (kind, title) = if cmd == Command::NewFileInProject {
                    (DialogKind::NewFile { dir: dir.clone() }, "New File")
                } else {
                    (DialogKind::NewFolder { dir: dir.clone() }, "New Folder")
                };
                let shown = self.display_path(&dir);
                self.dialog = Some(
                    Dialog::new(kind, title)
                        .message([format!("In: {}", if shown.is_empty() { ".".into() } else { shown })])
                        .input("Name:", "")
                        .buttons(&["Create", "Cancel"])
                        .width(60),
                );
            }
            Command::RenameInProject => {
                let Some(path) = self.explorer.selected_path().map(Path::to_path_buf) else { return };
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.dialog = Some(
                    Dialog::new(DialogKind::Rename { path }, "Rename").input("New name:", &name).buttons(&["Rename", "Cancel"]).width(60),
                );
            }
            Command::DeleteInProject => {
                let Some(path) = self.explorer.selected_path().map(Path::to_path_buf) else { return };
                let shown = self.display_path(&path);
                self.dialog = Some(
                    Dialog::new(DialogKind::Delete { path }, "Delete")
                        .message([format!("Move {shown} to the Trash?")])
                        .buttons(&["Delete", "Cancel"])
                        .width(60),
                );
                if let Some(d) = &mut self.dialog {
                    d.focus = crate::dialog::Focus::Button(1);
                }
            }
            Command::Help => self.open_help(),
            Command::ReloadConfig => self.reload_config(),
            Command::EditConfig => {
                let path = Config::path();
                if !path.exists() {
                    let _ = std::fs::create_dir_all(config::config_dir());
                    let (text, _) = config::starter_config(false);
                    if let Err(e) = std::fs::write(&path, text) {
                        return self.notify(format!("Can't create {}: {e}", path.display()));
                    }
                }
                self.open_path(&path);
            }
            Command::ToggleHiddenFiles => self.toggle_hidden_files(),
            Command::EditProjectConfig => {
                let path = Config::project_path(&self.project);
                if !path.exists() {
                    let created = path
                        .parent()
                        .map_or(Ok(()), std::fs::create_dir_all)
                        .and_then(|_| std::fs::write(&path, config::project_config_header()));
                    if let Err(e) = created {
                        return self.notify(format!("Can't create {}: {e}", path.display()));
                    }
                    self.explorer.refresh();
                }
                self.open_path(&path);
            }
            Command::RestartLanguageServers => {
                let errors = self.restart_lsp();
                if errors.is_empty() {
                    self.notify("Language servers restarted");
                } else {
                    self.show_config_errors(&errors);
                }
            }
            Command::About => {
                self.dialog = Some(
                    Dialog::new(DialogKind::About, "About")
                        .message([
                            format!("PIC Editor {}", env!("CARGO_PKG_VERSION")),
                            "A fast, non-modal terminal text editor.".into(),
                            String::new(),
                            "Developer: Fellipe Henrique <me@fhbash.com>".into(),
                            PROJECT_URL.into(),
                            String::new(),
                            "Apache License 2.0".into(),
                        ])
                        .buttons(&["Open GitHub", "Close"])
                        .width(56),
                )
            }
        }
    }

    fn request_quit(&mut self) {
        let dirty: Vec<usize> = (0..self.tabs.len()).filter(|&i| self.tabs[i].editor.doc.is_dirty()).collect();
        let hot_exit = self.config.restore_session && !self.single_file && self.state.as_ref().is_some_and(|s| s.owner);
        if dirty.is_empty() || hot_exit {
            self.should_quit = true;
            return;
        }
        let names: Vec<String> = dirty.iter().map(|&i| self.tabs[i].editor.doc.short_name()).collect();
        self.dialog = Some(
            Dialog::new(DialogKind::ConfirmQuit, "Unsaved Changes")
                .message([format!("Save changes to {}?", names.join(", "))])
                .buttons(&["Save All", "Don't Save", "Cancel"])
                .width(60),
        );
    }

    // ---- find / replace ----------------------------------------------------

    fn open_find(&mut self, replace: bool) {
        let ed = &self.tab().editor;
        // Only the current selection seeds the field; reopening Find starts empty
        // so the previous query doesn't have to be erased first.
        let query = ed.selected_text().filter(|t| !t.contains('\n') && t.len() < 200).unwrap_or_default();
        let mut d = if replace {
            Dialog::new(DialogKind::Replace, "Replace").input("Find:", &query).input("Replace with:", &self.replace_with).buttons(&[
                "Find Next",
                "Replace",
                "Replace All",
                "Close",
            ])
        } else {
            Dialog::new(DialogKind::Find, "Find").input("Find:", &query).buttons(&["Find Next", "Cancel"])
        };
        d = d.check("Match case", self.find.match_case).check("Whole word", self.find.whole_word).check("Regex", self.find.regex).width(64);
        self.dialog = Some(d);
    }

    fn read_find_options(&mut self, d: &Dialog) {
        self.find = FindOptions { query: d.text(0).to_string(), match_case: d.checked(0), whole_word: d.checked(1), regex: d.checked(2) };
    }

    /// Selects the next (or previous) match of the current Find options.
    fn find_next(&mut self, backward: bool) -> bool {
        if self.find.query.is_empty() {
            self.open_find(false);
            return false;
        }
        let matcher = match self.find.build() {
            Ok(m) => m,
            Err(e) => {
                self.notify(e);
                return false;
            }
        };
        let ed = &self.tab().editor;
        let from = match (ed.selection(), backward) {
            (Some(s), false) => s.end,
            (Some(s), true) => s.start,
            (None, _) => ed.cursor,
        };
        match ed.doc.find(&matcher, from, backward) {
            Some(m) => {
                let wrapped = if backward { m.start >= from } else { m.start < from };
                let ed = self.editor();
                ed.select(m);
                ed.center_cursor();
                if wrapped {
                    self.notify("Search wrapped");
                }
                true
            }
            None => {
                self.notify(format!("\"{}\" not found", self.find.query));
                false
            }
        }
    }

    fn replace_current(&mut self) {
        let Ok(matcher) = self.find.build() else { return };
        let ed = &self.tab().editor;
        if let Some(sel) = ed.selection() {
            let text = ed.doc.slice(sel.clone());
            if matcher.find(&text, 0).is_some_and(|m| m.start == 0 && m.end == text.len()) {
                let with = matcher.replacement(&text, &self.replace_with);
                self.editor().replace_range(sel, &with);
            }
        }
        self.find_next(false);
    }

    fn replace_all(&mut self) {
        let matcher = match self.find.build() {
            Ok(m) => m,
            Err(e) => return self.notify(e),
        };
        if self.tab().editor.doc.large {
            return self.notify("Replace All isn't available in Large file mode");
        }
        let doc = &self.tab().editor.doc;
        let edits: Vec<(Range<usize>, Vec<u8>)> = doc
            .find_all(&matcher)
            .into_iter()
            .map(|r| {
                let text = doc.slice(r.clone());
                let with = matcher.replacement(&text, &self.replace_with);
                (r, with)
            })
            .collect();
        let n = edits.len();
        self.editor().apply_edits(edits);
        self.notify(format!("Replaced {n} occurrence{}", if n == 1 { "" } else { "s" }));
    }

    // ---- quick open / project search / problems / help ---------------------

    fn open_quick_open(&mut self) {
        self.dialog = Some(Dialog::new(DialogKind::QuickOpen, "Quick Open").input("", "").list(Vec::new()).buttons(&[]).width(80));
        if self.quick_open_files.is_none() && !self.files_requested {
            self.files_requested = true;
            let root = self.project.clone();
            let filter = self.explorer.filter.clone();
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let files = search::list_files(&root, MAX_QUICK_OPEN_FILES, &filter);
                let _ = tx.send(AppEvent::Files { files });
            });
        }
        self.dialog_changed();
    }

    fn open_project_search(&mut self) {
        let selected = self.tab().editor.selected_text();
        let multiline = selected.as_deref().is_some_and(|t| t.contains('\n'));
        // Only the current selection seeds the field; reopening starts empty so
        // the previous query doesn't have to be erased first.
        let query = selected.filter(|t| !t.contains('\n')).unwrap_or_default();
        let mut d = Dialog::new(DialogKind::FindInProject, "Find in Project")
            .input("Find:", &query)
            .check("Match case", self.find.match_case)
            .check("Whole word", self.find.whole_word)
            .check("Regex", self.find.regex)
            .list(Vec::new())
            .buttons(&[])
            .width(100);
        if multiline {
            d = d.message(["Multi-line search isn't supported; enter a single-line query."]);
        }
        self.dialog = Some(d);
        self.search_generation += 1;
        self.search_job = None;
        self.search_query = None;
        self.project_matches.clear();
    }

    fn start_project_search(&mut self, opts: FindOptions) {
        let matcher = match opts.build() {
            Ok(m) => m,
            Err(e) => {
                // Cancel any running search so its results don't overwrite the error.
                self.search_generation += 1;
                self.search_job = None;
                self.project_matches.clear();
                if let Some(d) = &mut self.dialog {
                    d.message = vec![e];
                    if let Some(list) = &mut d.list {
                        list.set_items(Vec::new());
                    }
                }
                return;
            }
        };
        self.search_generation += 1;
        self.project_matches.clear();
        self.search_query = Some(opts);
        let generation = self.search_generation;
        let root = self.project.clone();
        let tx = self.tx.clone();
        let limit = self.config.large_threshold_bytes();
        let filter = self.explorer.filter.clone();
        let max = self.config.search_max_results;
        self.search_job = Some(SearchJob::spawn(move |cancel| {
            search::search_project(&root, &matcher, &filter, max, limit, cancel, |batch| {
                let _ = tx.send(AppEvent::ProjectMatches { generation, matches: batch, done: false });
            });
            let _ = tx.send(AppEvent::ProjectMatches { generation, matches: Vec::new(), done: true });
        }));
        self.update_project_results(false);
    }

    fn update_project_results(&mut self, done: bool) {
        let items: Vec<ListItem> = self
            .project_matches
            .iter()
            .map(|m| ListItem::new(format!("{}:{}", self.display_path(&m.path), m.line + 1), m.text.trim().to_string()))
            .collect();
        let n = items.len();
        if let Some(d) = &mut self.dialog
            && d.kind == DialogKind::FindInProject
            && let Some(list) = &mut d.list
        {
            let selected = list.selected.min(n.saturating_sub(1));
            list.items = items;
            list.selected = selected;
            d.message = vec![if done {
                format!(
                    "{n} match{}{}",
                    if n == 1 { "" } else { "es" },
                    if n >= self.config.search_max_results { " (limit reached)" } else { "" }
                )
            } else {
                format!("Searching... {n}")
            }];
        }
    }

    fn open_problems(&mut self) {
        let mut all: Vec<(PathBuf, Diagnostic)> =
            self.diagnostics.iter().flat_map(|(p, ds)| ds.iter().map(move |d| (p.clone(), d.clone()))).collect();
        all.sort_by(|a, b| a.1.severity.cmp(&b.1.severity).then_with(|| a.0.cmp(&b.0)).then(a.1.range.start.cmp(&b.1.range.start)));
        let items = all
            .iter()
            .map(|(p, d)| {
                let sev = match d.severity {
                    lsp::Severity::Error => "error",
                    lsp::Severity::Warning => "warning",
                    _ => "info",
                };
                ListItem::new(
                    format!("{}:{}: {sev}", self.display_path(p), d.range.start.line + 1),
                    d.message.lines().next().unwrap_or("").to_string(),
                )
            })
            .collect::<Vec<_>>();
        let empty = items.is_empty();
        let mut d = Dialog::new(DialogKind::Problems, "Problems").list(items).buttons(&["Go", "Close"]).width(100);
        if empty {
            d = d.message(["No problems reported by language servers."]);
        }
        self.problems = all;
        self.dialog = Some(d);
    }

    fn open_help(&mut self) {
        let items = Command::ALL
            .iter()
            .map(|&c| {
                let chord = self.keymap.chord_for(c).map(|k| format!("{k}  ")).unwrap_or_default();
                ListItem::new(c.label(), format!("{chord}{}", c.name()))
            })
            .collect();
        self.dialog = Some(
            Dialog::new(DialogKind::Help, "Keyboard Shortcuts")
                .message(["Enter runs the selected command. Rebind keys in ~/.config/pic-editor/config.toml"])
                .list(items)
                .buttons(&["Run", "Close"])
                .width(72),
        );
    }

    // ---- dialogs -------------------------------------------------------------

    fn dialog_key(&mut self, key: KeyEvent) {
        let chord = KeyChord::from_event(&key);
        // Clipboard shortcuts work inside Dialog inputs too.
        if let Some(Command::Paste) = self.keymap.get(&chord) {
            return self.execute(Command::Paste);
        }
        let action = self.dialog.as_mut().unwrap().handle_key(&key);
        self.dialog_action(action);
        self.preview_theme();
    }

    /// While the theme Dialog is open, show the highlighted theme.
    fn preview_theme(&mut self) {
        let Some(d) = &self.dialog else { return };
        if !matches!(d.kind, DialogKind::Theme { .. }) {
            return;
        }
        if let Some(name) = d.selected().and_then(|i| crate::theme::THEMES.get(i))
            && self.theme.name != *name
        {
            self.theme = Theme::new(name, &self.config.colors);
        }
    }

    fn dialog_action(&mut self, action: DialogAction) {
        match action {
            DialogAction::None => {}
            DialogAction::Close => {
                if let Some(d) = self.dialog.take() {
                    self.dialog_closed(d);
                }
            }
            DialogAction::Changed => self.dialog_changed(),
            DialogAction::Submit(b) => {
                if let Some(d) = self.dialog.take() {
                    self.dialog_submit(d, b);
                }
            }
        }
    }

    /// Escape / Cancel side effects.
    fn dialog_closed(&mut self, d: Dialog) {
        match d.kind {
            DialogKind::FindInProject => self.search_job = None,
            DialogKind::Recover => self.discard_recovery(),
            DialogKind::Theme { original } => self.theme = Theme::new(&original, &self.config.colors),
            DialogKind::ConfirmReload { tab } => {
                if let Some(i) = self.tab_index(tab) {
                    self.tabs[i].disk_conflict_seen = true;
                }
            }
            _ => {}
        }
    }

    /// Live updates while typing in a Dialog.
    fn dialog_changed(&mut self) {
        let Some(d) = &mut self.dialog else { return };
        match d.kind {
            DialogKind::QuickOpen => {
                let query = d.text(0).to_string();
                let items: Vec<ListItem> = match &self.quick_open_files {
                    None => vec![ListItem::new("Indexing files...", "")],
                    Some(files) => search::rank_files(&query, files, 200)
                        .into_iter()
                        .map(|(f, hl)| ListItem { text: f.to_string(), detail: String::new(), highlights: hl })
                        .collect(),
                };
                if let Some(l) = &mut d.list {
                    l.set_items(items);
                }
            }
            DialogKind::FindInProject => {
                d.message = vec!["Press Enter to search".into()];
            }
            _ => {}
        }
    }

    fn dialog_submit(&mut self, d: Dialog, button: usize) {
        match d.kind.clone() {
            DialogKind::Message => {}
            DialogKind::TrustCommand(q) => {
                let allowed = button == 0;
                self.trust.record(&q.server, &q.command, &q.args, allowed);
                if let Err(e) = self.trust.save(&config::state_dir(), &self.project) {
                    self.notify(format!("Couldn't save the answer: {e}"));
                }
                let errors = self.apply_lsp_config();
                if !errors.is_empty() {
                    self.show_config_errors(&errors);
                } else if allowed {
                    self.notify(format!("Allowed the project's {} language server", q.server));
                }
            }
            DialogKind::About => {
                if button == 0 {
                    match open_url(PROJECT_URL) {
                        Ok(()) => self.notify(format!("Opened {PROJECT_URL}")),
                        Err(e) => self.notify(format!("Couldn't open a browser ({e}); the link is {PROJECT_URL}")),
                    }
                }
            }
            DialogKind::Theme { original } => {
                let chosen = d.selected().and_then(|i| crate::theme::THEMES.get(i)).copied();
                match (button, chosen) {
                    (0, Some(name)) => {
                        self.theme = Theme::new(name, &self.config.colors);
                        self.config.theme = name.to_string();
                        match Config::save_theme(name) {
                            Ok(()) => self.notify(format!("Theme: {name} (saved to config.toml)")),
                            Err(e) => self.notify(format!("Theme: {name} (couldn't save to config.toml: {e})")),
                        }
                    }
                    _ => self.theme = Theme::new(&original, &self.config.colors),
                }
            }
            DialogKind::OpenFile => {
                if button == 0 && !d.text(0).trim().is_empty() {
                    let p = self.resolve_path(d.text(0));
                    self.open_path(&p);
                }
            }
            DialogKind::SaveAs { tab, then } => {
                if button != 0 || d.text(0).trim().is_empty() {
                    self.quitting = false;
                    return;
                }
                let Some(i) = self.tab_index(tab) else { return };
                let path = self.resolve_path(d.text(0));
                let mut t = self.tabs.remove(i);
                if t.lsp_open
                    && let Some(p) = t.editor.doc.path()
                {
                    self.lsp.did_close(p);
                    t.lsp_open = false;
                }
                t.editor.doc.set_path(path);
                self.attach_services(&mut t);
                self.tabs.insert(i, t);
                if self.save_tab(i, then) == SaveResult::Saved {
                    self.explorer.refresh();
                    self.after_save(i, then);
                }
            }
            DialogKind::GoToLine => {
                if button != 0 {
                    return;
                }
                let mut parts = d.text(0).trim().split(':');
                let line: usize = parts.next().and_then(|s| s.trim().parse().ok()).unwrap_or(1);
                let col: usize = parts.next().and_then(|s| s.trim().parse().ok()).unwrap_or(1);
                let ed = self.editor();
                let line = line.clamp(1, ed.doc.line_count()) - 1;
                let start = ed.doc.line_start(line);
                let bytes = ed.doc.line_bytes(line);
                let pos = start + crate::editor::byte_at_col(&bytes, col.saturating_sub(1));
                ed.go_to(pos);
                ed.center_cursor();
            }
            DialogKind::Find => {
                if button == 0 {
                    self.read_find_options(&d);
                    self.find_next(false);
                }
            }
            DialogKind::Replace => {
                self.read_find_options(&d);
                self.replace_with = d.text(1).to_string();
                match button {
                    0 => {
                        self.find_next(false);
                    }
                    1 => self.replace_current(),
                    2 => self.replace_all(),
                    _ => return,
                }
                self.dialog = Some(d);
            }
            DialogKind::QuickOpen => {
                if let Some(i) = d.selected()
                    && self.quick_open_files.is_some()
                {
                    let rel = d.list.as_ref().unwrap().items[i].text.clone();
                    let path = self.project.join(rel);
                    self.open_path(&path);
                }
            }
            DialogKind::FindInProject => {
                if d.text(0).contains('\n') || d.text(0).contains('\r') {
                    let mut d = d;
                    d.message = vec!["Multi-line search isn't supported".into()];
                    self.dialog = Some(d);
                    return;
                }
                let opts =
                    FindOptions { query: d.text(0).to_string(), match_case: d.checked(0), whole_word: d.checked(1), regex: d.checked(2) };
                if self.search_query.as_ref() != Some(&opts) || d.selected().is_none() {
                    self.find = opts.clone();
                    self.dialog = Some(d);
                    self.start_project_search(opts);
                    return;
                }
                let m = d.selected().and_then(|i| self.project_matches.get(i).cloned());
                self.search_job = None;
                if let Some(m) = m {
                    self.open_at(&m.path, m.line, Some(m.col), None);
                }
            }
            DialogKind::Problems => {
                if button == 0
                    && let Some(i) = d.selected()
                    && let Some((path, diag)) = self.problems.get(i).cloned()
                {
                    self.open_at_lsp(&path, diag.range);
                }
            }
            DialogKind::Definitions => {
                if let Some(i) = d.selected()
                    && let Some((path, range)) = self.definitions.get(i).cloned()
                {
                    self.open_at_lsp(&path, range);
                }
            }
            DialogKind::Help => {
                if button == 0
                    && let Some(i) = d.selected()
                {
                    self.execute(Command::ALL[i]);
                }
            }
            DialogKind::ConfirmClose { tab } => {
                let Some(i) = self.tab_index(tab) else { return };
                match button {
                    0 => {
                        if self.save_tab(i, AfterSave::CloseTab) == SaveResult::Saved {
                            self.close_tab_now(i);
                        }
                    }
                    1 => self.close_tab_now(i),
                    _ => {}
                }
            }
            DialogKind::ConfirmQuit => match button {
                0 => self.save_all_then_quit(),
                1 => {
                    for t in &mut self.tabs {
                        if let Some(j) = t.journal.take() {
                            j.discard();
                        }
                    }
                    self.discard_all_unsaved = true;
                    self.should_quit = true;
                }
                _ => {}
            },
            DialogKind::ConfirmReload { tab } => {
                let Some(i) = self.tab_index(tab) else { return };
                if button == 0 {
                    self.reload_tab(i);
                } else {
                    self.tabs[i].disk_conflict_seen = true;
                }
            }
            DialogKind::Recover => {
                if button == 0 {
                    self.apply_recovery();
                } else {
                    self.discard_recovery();
                }
            }
            DialogKind::NewFile { dir } | DialogKind::NewFolder { dir } => {
                if button != 0 {
                    return;
                }
                let is_file = matches!(d.kind, DialogKind::NewFile { .. });
                match explorer::child_path(&dir, d.text(0)) {
                    Err(e) => {
                        self.notify(e);
                        self.dialog = Some(d);
                    }
                    Ok(path) => {
                        let result = if is_file { explorer::create_file(&path) } else { explorer::create_folder(&path) };
                        match result {
                            Ok(()) => {
                                self.explorer.select_path(&path);
                                self.quick_open_files = None;
                                if is_file {
                                    self.open_path(&path);
                                }
                                self.refresh_git();
                            }
                            Err(e) => self.notify(format!("Can't create {}: {e}", self.display_path(&path))),
                        }
                    }
                }
            }
            DialogKind::Rename { path } => {
                if button != 0 {
                    return;
                }
                let Some(dir) = path.parent() else { return };
                match explorer::child_path(dir, d.text(0)) {
                    Err(e) => self.notify(e),
                    Ok(to) if to == path => {}
                    Ok(to) => match explorer::rename(&path, &to) {
                        Ok(()) => {
                            // Retarget open Tabs inside the renamed path.
                            for i in 0..self.tabs.len() {
                                let Some(old) = self.tabs[i].editor.doc.path().map(Path::to_path_buf) else { continue };
                                if let Ok(rest) = old.strip_prefix(&path) {
                                    let new = if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) };
                                    let mut t = self.tabs.remove(i);
                                    if t.lsp_open {
                                        self.lsp.did_close(&old);
                                        t.lsp_open = false;
                                    }
                                    t.editor.doc.set_path(new.clone());
                                    t.editor.doc.disk_identity = crate::document::FileIdentity::of(&new);
                                    self.attach_services(&mut t);
                                    self.tabs.insert(i, t);
                                }
                            }
                            self.explorer.select_path(&to);
                            self.quick_open_files = None;
                            self.refresh_git();
                        }
                        Err(e) => self.notify(format!("Rename failed: {e}")),
                    },
                }
            }
            DialogKind::Delete { path } => {
                if button != 0 {
                    return;
                }
                match explorer::delete_to_trash(&path) {
                    Ok(()) => {
                        self.notify(format!("Moved {} to the Trash", self.display_path(&path)));
                        let doomed: Vec<usize> = (0..self.tabs.len())
                            .filter(|&i| {
                                let doc = &self.tabs[i].editor.doc;
                                doc.path().is_some_and(|p| p.starts_with(&path)) && !doc.is_dirty()
                            })
                            .collect();
                        for i in doomed.into_iter().rev() {
                            self.close_tab_now(i);
                        }
                        self.explorer.refresh();
                        self.quick_open_files = None;
                        self.refresh_git();
                    }
                    Err(e) => self.notify(format!("Delete failed: {e}")),
                }
            }
        }
    }

    /// Opens `path` and moves the cursor to (line, byte column or char column).
    fn open_at(&mut self, path: &Path, line: usize, byte_col: Option<usize>, char_col: Option<usize>) {
        if self.open_path(path).is_none() {
            return;
        }
        let ed = self.editor();
        let line = line.min(ed.doc.line_count() - 1);
        let start = ed.doc.line_start(line);
        let len = ed.doc.line_bytes(line).len();
        let col = match (byte_col, char_col) {
            (Some(b), _) => b.min(len),
            (None, Some(c)) => crate::editor::byte_at_col(&ed.doc.line_bytes(line), c),
            _ => 0,
        };
        ed.go_to(start + col);
        ed.center_cursor();
    }

    fn open_at_lsp(&mut self, path: &Path, range: lsp::Range) {
        if self.open_path(path).is_none() {
            return;
        }
        let ed = self.editor();
        let pos = lsp::position_to_byte(&ed.doc, range.start);
        ed.go_to(pos);
        ed.center_cursor();
    }

    // ---- LSP ---------------------------------------------------------------

    fn lsp_request(
        &mut self,
        send: impl FnOnce(&mut LspManager, &Path, &Document, usize) -> Option<u64>,
        store: impl FnOnce(&mut App, Option<u64>),
    ) {
        // The server must see the latest text before answering.
        self.sync();
        let tab = &self.tabs[self.active];
        let (Some(path), Some(lang)) = (tab.editor.doc.path().map(Path::to_path_buf), tab.language) else {
            return self.notify("No language server for this file");
        };
        if tab.editor.doc.large {
            return self.notify("Language features are off in Large file mode");
        }
        let id = send(&mut self.lsp, &path, &self.tabs[self.active].editor.doc, self.tabs[self.active].editor.cursor);
        if id.is_none() {
            let why = match self.lsp.status(lang) {
                ServerStatus::NotConfigured if self.project_server_not_allowed(lang) => {
                    format!("The project's language server for {} wasn't allowed (answer is in ~/.local/state/pic-editor)", lang.name())
                }
                ServerStatus::NotConfigured => format!("No language server configured for {}", lang.name()),
                ServerStatus::NotInstalled => format!("Language server for {} is not installed", lang.name()),
                ServerStatus::Starting | ServerStatus::Idle => "Language server is starting...".into(),
                ServerStatus::Failed(e) => format!("Language server failed: {e}"),
                ServerStatus::Ready => "The language server doesn't support that".into(),
            };
            self.notify(why);
        }
        store(self, id);
    }

    fn request_completion(&mut self, explicit: bool) {
        self.sync();
        let tab = &self.tabs[self.active];
        if !tab.lsp_open {
            if explicit {
                // Explains why (not configured, not installed, not allowed...).
                self.lsp_request(|_, _, _, _| None, |_, _| {});
            }
            return;
        }
        let Some(path) = tab.editor.doc.path().map(Path::to_path_buf) else { return };
        let id = self.lsp.completion(&path, &self.tabs[self.active].editor.doc, self.tabs[self.active].editor.cursor);
        if id.is_none() && explicit {
            self.lsp_request(|_, _, _, _| None, |_, _| {});
        }
        self.pending_completion = id;
    }

    fn on_lsp(&mut self, update: LspUpdate) {
        match update {
            LspUpdate::Diagnostics { path, diagnostics } => {
                if diagnostics.is_empty() {
                    self.diagnostics.remove(&path);
                } else {
                    self.diagnostics.insert(path, diagnostics);
                }
            }
            LspUpdate::Completion { request, path, items } => {
                if self.pending_completion != Some(request) || self.tab().editor.doc.path() != Some(path.as_path()) {
                    return;
                }
                self.pending_completion = None;
                if items.is_empty() {
                    return;
                }
                let cursor = self.tab().editor.cursor;
                let word_start = self.tab().editor.word_before(cursor).start;
                self.completion = Some(Completion { tab: self.tab().id, items, filtered: Vec::new(), selected: 0, word_start });
                self.refilter_completion();
            }
            LspUpdate::Hover { request, text } => {
                if self.pending_hover == Some(request) {
                    self.pending_hover = None;
                    if text.trim().is_empty() {
                        self.notify("No information available");
                    } else {
                        self.hover = Some(text);
                    }
                }
            }
            LspUpdate::Definition { request, locations } => {
                if self.pending_definition != Some(request) {
                    return;
                }
                self.pending_definition = None;
                match locations.len() {
                    0 => self.notify("No definition found"),
                    1 => {
                        let (p, r) = locations[0].clone();
                        self.open_at_lsp(&p, r);
                    }
                    _ => {
                        let items = locations
                            .iter()
                            .map(|(p, r)| ListItem::new(format!("{}:{}", self.display_path(p), r.start.line + 1), ""))
                            .collect();
                        self.definitions = locations;
                        self.dialog =
                            Some(Dialog::new(DialogKind::Definitions, "Definitions").list(items).buttons(&["Go", "Cancel"]).width(80));
                    }
                }
            }
            LspUpdate::Formatting { request, path, edits } => {
                if self.pending_save.as_ref().is_some_and(|p| p.request == request) {
                    return self.finish_pending_save(Some(edits));
                }
                if self.pending_format != Some(request) {
                    return;
                }
                self.pending_format = None;
                let Some(i) = self.tabs.iter().position(|t| t.editor.doc.path() == Some(path.as_path())) else { return };
                let doc = &self.tabs[i].editor.doc;
                let edits: Vec<(Range<usize>, Vec<u8>)> = edits
                    .into_iter()
                    .map(|e| (lsp::position_to_byte(doc, e.range.start)..lsp::position_to_byte(doc, e.range.end), e.new_text.into_bytes()))
                    .collect();
                if edits.is_empty() {
                    self.notify("Already formatted");
                } else {
                    self.tabs[i].editor.apply_edits(edits);
                    self.notify("Formatted");
                }
            }
            LspUpdate::StatusChanged => {}
            LspUpdate::Error(e) => self.notify(e),
        }
    }

    fn refilter_completion(&mut self) {
        let Some(c) = &mut self.completion else { return };
        let tab = &self.tabs[self.active];
        if tab.id != c.tab || tab.editor.cursor < c.word_start {
            self.completion = None;
            return;
        }
        let prefix = String::from_utf8_lossy(&tab.editor.doc.slice(c.word_start..tab.editor.cursor)).to_lowercase();
        let mut scored: Vec<(i64, usize)> = c
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let key = item.filter_text.as_deref().unwrap_or(&item.label);
                search::fuzzy_match(&prefix, key).map(|(s, _)| (s, i))
            })
            .collect();
        // Keep the server's order for equal scores.
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        c.filtered = scored.into_iter().map(|(_, i)| i).collect();
        c.selected = 0;
        if c.filtered.is_empty() {
            self.completion = None;
        }
    }

    fn accept_completion(&mut self) {
        let Some(c) = self.completion.take() else { return };
        let Some(&idx) = c.filtered.get(c.selected) else { return };
        let item = c.items[idx].clone();
        let ed = &mut self.tabs[self.active].editor;
        let cursor = ed.cursor;
        let mut edits: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
        let main_range = match item.range {
            // The server's range was computed before the user kept typing:
            // extend it to the cursor.
            Some(r) => lsp::position_to_byte(&ed.doc, r.start)..cursor.max(lsp::position_to_byte(&ed.doc, r.end)),
            None => c.word_start..cursor,
        };
        for e in &item.additional_edits {
            edits.push((
                lsp::position_to_byte(&ed.doc, e.range.start)..lsp::position_to_byte(&ed.doc, e.range.end),
                e.new_text.clone().into_bytes(),
            ));
        }
        let main_start = main_range.start;
        edits.push((main_range, item.insert_text.clone().into_bytes()));
        // Place the cursor after the inserted text.
        let shift: isize = edits.iter().filter(|(r, _)| r.start < main_start).map(|(r, t)| t.len() as isize - r.len() as isize).sum();
        ed.apply_edits(edits);
        let target = (main_start as isize + shift) as usize + item.insert_text.len();
        ed.go_to(target.min(ed.doc.len()));
    }

    // ---- background sync -----------------------------------------------------

    /// Distributes Document changes to syntax, LSP, journal and git markers.
    fn sync(&mut self) {
        for i in 0..self.tabs.len() {
            let changes = self.tabs[i].editor.doc.take_changes();
            let tab = &mut self.tabs[i];
            if !changes.is_empty() {
                if let Some(s) = &mut tab.syntax {
                    for c in &changes {
                        s.edit(c);
                    }
                    s.update(&tab.editor.doc);
                }
                if tab.lsp_open
                    && let Some(p) = tab.editor.doc.path()
                {
                    self.lsp.did_change(p, &tab.editor.doc, &changes);
                }
                tab.markers_stale = true;
                if tab.editor.doc.is_dirty() && !tab.loading {
                    match &mut tab.journal {
                        Some(j) => j.record(&changes),
                        None => {
                            if let Some(state) = &self.state {
                                tab.journal = Some(JournalWriter::start(state.journal_path(&tab.journal_id), &tab.editor.doc, &changes));
                                self.session_dirty = true;
                            }
                        }
                    }
                }
            }
            if !tab.editor.doc.is_dirty()
                && let Some(j) = tab.journal.take()
            {
                j.discard();
                self.session_dirty = true;
            }
        }
        if self.completion.as_ref().is_some_and(|c| c.tab != self.tab().id) {
            self.completion = None;
        }
    }

    /// Work deferred until after a frame is on screen.
    pub fn after_frame(&mut self) {
        self.ask_next_trust_question();
        for id in std::mem::take(&mut self.lsp_pending) {
            let Some(i) = self.tab_index(id) else { continue };
            self.sync();
            let tab = &mut self.tabs[i];
            let doc = &tab.editor.doc;
            if tab.lsp_open || doc.large || tab.loading {
                continue;
            }
            if let (Some(lang), Some(path)) = (tab.language, doc.path()) {
                self.lsp.did_open(path, lang, doc);
                // Only when a server actually took the Document; otherwise it
                // is retried when the config (or a trust answer) changes.
                tab.lsp_open = self.lsp.is_open(path);
            }
        }
    }

    /// Periodic work: journal flushes, git markers, disk checks, Session.
    pub fn tick(&mut self) {
        if self.pending_save.as_ref().is_some_and(|p| p.started.elapsed() >= FORMAT_ON_SAVE_TIMEOUT) {
            self.notify("Formatter didn't answer; saved without formatting");
            self.finish_pending_save(None);
        }
        let mut flushed = false;
        for t in &mut self.tabs {
            if let Some(j) = &mut t.journal
                && j.has_pending()
                && j.last_change.is_none_or(|c| c.elapsed() >= JOURNAL_DEBOUNCE)
            {
                if let Err(e) = j.flush() {
                    self.message = Some((format!("Recovery journal: {e:#}"), Instant::now()));
                }
                flushed = true;
            }
        }
        if flushed || self.session_dirty {
            self.save_session(false);
        }
        self.update_markers();
        if self.last_disk_check.elapsed() >= DISK_CHECK_EVERY {
            self.check_disk();
        }
        if self.last_git_refresh.elapsed() >= GIT_REFRESH_EVERY {
            self.refresh_git();
        }
    }

    fn update_markers(&mut self) {
        let tab = &mut self.tabs[self.active];
        if !tab.markers_stale {
            return;
        }
        tab.markers_stale = false;
        tab.git_markers.clear();
        let doc = &tab.editor.doc;
        if !self.config.git_gutter || doc.large || doc.len() > MAX_MARKER_DIFF || doc.path().is_none() || self.git.is_none() {
            return;
        }
        let base = tab.git_base.as_deref().unwrap_or(b"");
        let in_repo = doc.path().is_some_and(|p| self.git.as_ref().is_some_and(|g| p.starts_with(g.workdir())));
        if !in_repo || (tab.git_base.is_none() && self.git_statuses.get(doc.path().unwrap()) == Some(&FileStatus::Ignored)) {
            return;
        }
        tab.git_markers = crate::git::line_markers(base, &doc.text_bytes()).into_iter().collect();
    }

    fn refresh_git(&mut self) {
        self.last_git_refresh = Instant::now();
        let Some(git) = self.git.clone() else { return };
        if self.git_refreshing {
            return;
        }
        self.git_refreshing = true;
        let paths: Vec<PathBuf> =
            self.tabs.iter().filter(|t| !t.editor.doc.large).filter_map(|t| t.editor.doc.path().map(Path::to_path_buf)).collect();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let statuses = git.statuses();
            let branch = git.branch();
            let heads = paths
                .into_iter()
                .map(|p| {
                    let h = git.head_content(&p);
                    (p, h)
                })
                .collect();
            let _ = tx.send(AppEvent::Git { branch, statuses, heads });
        });
    }

    /// Reloads files changed on disk, or asks when the Tab has unsaved changes.
    fn check_disk(&mut self) {
        self.last_disk_check = Instant::now();
        let mode = self.config.editor.on_external_change;
        if mode == config::ExternalChange::Ignore {
            return;
        }
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            if t.loading || t.disk_conflict_seen || !t.editor.doc.changed_on_disk() {
                continue;
            }
            if t.editor.doc.path().is_some_and(|p| !p.exists()) {
                continue; // deleted: keep the buffer; saving recreates it
            }
            if t.editor.doc.is_dirty() || mode == config::ExternalChange::Ask {
                if self.dialog.is_none() {
                    let name = t.editor.doc.short_name();
                    let question = if t.editor.doc.is_dirty() {
                        [format!("{name} changed on disk, and you have unsaved changes."), "Reload it and lose your changes?".to_string()]
                    } else {
                        [format!("{name} changed on disk."), "Reload it?".to_string()]
                    };
                    self.dialog = Some(
                        Dialog::new(DialogKind::ConfirmReload { tab: t.id }, "File Changed")
                            .message(question)
                            .buttons(&["Reload", "Keep Mine"])
                            .width(64),
                    );
                    if let Some(d) = &mut self.dialog {
                        d.focus = crate::dialog::Focus::Button(1);
                    }
                }
            } else {
                self.reload_tab(i);
                let name = self.tabs[i].editor.doc.short_name();
                self.notify(format!("Reloaded {name} (changed on disk)"));
            }
        }
    }

    fn reload_tab(&mut self, i: usize) {
        let Some(path) = self.tabs[i].editor.doc.path().map(Path::to_path_buf) else { return };
        if let Some(j) = self.tabs[i].journal.take() {
            j.discard();
        }
        self.tabs[i].disk_conflict_seen = false;
        let threshold = self.config.large_threshold_bytes();
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size >= threshold {
            let id = self.tabs[i].id;
            self.tabs[i].loading = true;
            self.tabs[i].editor.doc.read_only = true;
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let result = Document::open_with(&path, threshold).map(Box::new).map_err(|e| format!("{e:#}"));
                let _ = tx.send(AppEvent::Loaded { tab: id, result });
            });
            return;
        }
        match Document::open_with(&path, threshold) {
            Ok(doc) => self.replace_doc(i, doc),
            Err(e) => self.notify(format!("Reload failed: {e:#}")),
        }
    }

    // ---- Session and recovery -------------------------------------------------

    fn session(&self, clean_exit: bool) -> Session {
        Session {
            clean_exit,
            tabs: self
                .tabs
                .iter()
                .filter(|t| t.editor.doc.path().is_some() || t.journal.is_some())
                .map(|t| TabState {
                    path: t.editor.doc.path().map(Path::to_path_buf),
                    journal: t.journal.as_ref().map(|_| t.journal_id.clone()),
                    cursor: t.editor.cursor,
                    anchor: t.editor.anchor,
                    scroll_line: t.editor.scroll_line,
                    scroll_col: t.editor.scroll_col,
                })
                .collect(),
            active: self.active,
            explorer_visible: self.explorer.visible,
            explorer_expanded: {
                let mut v: Vec<PathBuf> = self.explorer.expanded.iter().cloned().collect();
                v.sort();
                v
            },
        }
    }

    fn save_session(&mut self, clean_exit: bool) {
        self.session_dirty = false;
        if self.single_file {
            return;
        }
        if let Some(state) = &self.state {
            let s = self.session(clean_exit);
            let _ = state.save_session(&s);
        }
    }

    /// Restores the previous Session (with unsaved edits after a Hot exit), or
    /// offers recovery when the previous run crashed.
    fn restore_session(&mut self) {
        let Some(state) = &self.state else { return };
        if !state.owner {
            return;
        }
        let session = state.load_session();
        let journals = state.journals();
        let crashed = session.as_ref().is_none_or(|s| !s.clean_exit) && !journals.is_empty();
        let restore = self.config.restore_session;
        let Some(session) = session.filter(|_| restore).or_else(|| crashed.then(Session::default)) else {
            return;
        };
        if restore {
            self.explorer.visible = session.explorer_visible || session.tabs.is_empty();
            self.explorer.expanded = session.explorer_expanded.iter().filter(|p| p.is_dir()).cloned().collect();
            self.explorer.refresh();
        }
        let mut referenced = std::collections::HashSet::new();
        for ts in &session.tabs {
            if let Some(j) = &ts.journal {
                referenced.insert(j.clone());
            }
            if !restore {
                continue;
            }
            let journal = ts.journal.clone().filter(|j| journals.contains(j));
            let idx = match (&journal, &ts.path) {
                // Hot exit: reopen with unsaved edits applied silently.
                (Some(j), _) if !crashed => self.open_recovered(j),
                (_, Some(p)) if p.exists() => self.open_path(p),
                _ => None,
            };
            if let Some(i) = idx {
                let ed = &mut self.tabs[i].editor;
                ed.cursor = ts.cursor.min(ed.doc.len());
                ed.anchor = ts.anchor.map(|a| a.min(ed.doc.len()));
                ed.scroll_line = ts.scroll_line.min(ed.doc.line_count() - 1);
                ed.scroll_col = ts.scroll_col;
            }
        }
        if restore && !self.tabs.is_empty() {
            self.active = session.active.min(self.tabs.len() - 1);
        }
        let leftover: Vec<String> = journals.iter().filter(|j| crashed || !referenced.contains(*j)).cloned().collect();
        if !leftover.is_empty() {
            self.recover_pending = leftover;
            let n = self.recover_pending.len();
            self.dialog = Some(
                Dialog::new(DialogKind::Recover, "Recover Unsaved Changes")
                    .message([
                        format!(
                            "PIC Editor didn't exit cleanly last time. Unsaved changes to {n} document{} were found.",
                            if n == 1 { "" } else { "s" }
                        ),
                        "Recover them?".into(),
                    ])
                    .buttons(&["Recover", "Discard"])
                    .width(70),
            );
        }
    }

    /// Opens a journal's recovered Document in a Tab (replacing a clean Tab of the same file).
    fn open_recovered(&mut self, id: &str) -> Option<usize> {
        let state = self.state.as_ref()?;
        let path = state.journal_path(id);
        let result = journal::recover(&path, self.config.large_threshold_bytes());
        let _ = std::fs::remove_file(&path);
        match result {
            Ok(Recovered::File(doc)) => {
                let file = doc.path().map(Path::to_path_buf);
                if let Some(i) = file.as_ref().and_then(|f| self.tabs.iter().position(|t| t.editor.doc.path() == Some(f.as_path()))) {
                    self.replace_doc(i, doc);
                    self.active = i;
                    Some(i)
                } else {
                    Some(self.new_tab(doc))
                }
            }
            Ok(Recovered::Detached { original, doc }) => {
                let i = self.new_tab(doc);
                if let Some(o) = original {
                    self.notify(format!("{} changed on disk; recovered text opened as Untitled", o.display()));
                }
                Some(i)
            }
            Err(e) => {
                self.notify(format!("Recovery failed: {e:#}"));
                None
            }
        }
    }

    fn apply_recovery(&mut self) {
        let ids = std::mem::take(&mut self.recover_pending);
        let mut n = 0;
        for id in ids {
            if self.open_recovered(&id).is_some() {
                n += 1;
            }
        }
        self.notify(format!("Recovered {n} document{}", if n == 1 { "" } else { "s" }));
    }

    fn discard_recovery(&mut self) {
        if let Some(state) = &self.state {
            for id in std::mem::take(&mut self.recover_pending) {
                let _ = std::fs::remove_file(state.journal_path(&id));
            }
        }
    }

    /// Final cleanup on exit: flush journals (Hot exit) or drop them, save the
    /// Session, stop language servers.
    pub fn shutdown(&mut self) {
        let hot_exit =
            self.config.restore_session && !self.single_file && self.state.as_ref().is_some_and(|s| s.owner) && !self.discard_all_unsaved;
        for t in &mut self.tabs {
            if let Some(mut j) = t.journal.take() {
                if hot_exit && t.editor.doc.is_dirty() {
                    let _ = j.flush();
                    t.journal = Some(j);
                } else {
                    j.discard();
                }
            }
        }
        self.save_session(true);
        self.lsp.shutdown();
        if let Some(s) = &self.state {
            s.cleanup();
        }
    }
}

/// The `[lsp.*]` servers that may run: everything when `[lsp] enabled` is on,
/// except project-defined commands the user hasn't allowed, which fall back to
/// the user config's command (or are dropped). Also returns the project
/// commands that still need an answer.
pub fn effective_servers(
    config: &Config,
    trust: &crate::session::TrustStore,
) -> (HashMap<String, lsp::ServerConfig>, Vec<config::ProjectCommand>) {
    let mut ask = Vec::new();
    if !config.lsp_enabled {
        return (HashMap::new(), ask);
    }
    let mut servers = config.lsp.clone();
    for name in &config.lsp_from_project {
        let Some(sc) = servers.get_mut(name) else { continue };
        if !sc.enabled {
            continue;
        }
        match trust.decision(name, &sc.command, &sc.args) {
            Some(true) => continue,
            None => ask.push(config::ProjectCommand {
                server: name.clone(),
                command: sc.command.clone(),
                args: sc.args.clone(),
                languages: sc.languages.clone(),
            }),
            Some(false) => {}
        }
        match config.lsp_user_commands.get(name) {
            Some((cmd, args)) => {
                sc.command = cmd.clone();
                sc.args = args.clone();
            }
            None => {
                servers.remove(name);
            }
        }
    }
    (servers, ask)
}

/// The project's home page, shown in About and `--help`.
pub const PROJECT_URL: &str = "https://github.com/pic-editor/piceditor";

/// Opens `url` in the default browser without touching the terminal.
fn open_url(url: &str) -> std::io::Result<()> {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Lexically normalizes `.` and `..` components.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

impl Tab {
    /// Whether this Tab is already waiting to be announced to its language server.
    fn lsp_pending_queued(&self, pending: &[u64]) -> bool {
        pending.contains(&self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::TrustStore;

    fn server(command: &str) -> lsp::ServerConfig {
        lsp::ServerConfig {
            command: command.into(),
            args: vec![],
            languages: vec![],
            enabled: true,
            settings: serde_json::Value::Null,
            init_options: serde_json::Value::Null,
        }
    }

    fn config_with(project_rust: &str) -> Config {
        let mut c = Config::default();
        c.lsp.insert("rust".into(), server(project_rust));
        c.lsp.insert("go".into(), server("/opt/gopls"));
        c.lsp.insert("ts".into(), server("/p/node_modules/.bin/tsls"));
        c.lsp_from_project = vec!["rust".into(), "ts".into()];
        c.lsp_user_commands.insert("rust".into(), ("/opt/ra".into(), vec![]));
        c.lsp_user_commands.insert("go".into(), ("/opt/gopls".into(), vec![]));
        c
    }

    #[test]
    fn project_commands_need_approval() {
        let c = config_with("/p/tools/ra");
        let mut trust = TrustStore::default();

        // Nothing decided: fall back to the user's command, drop project-only servers, and ask.
        let (servers, ask) = effective_servers(&c, &trust);
        assert_eq!(servers["rust"].command, "/opt/ra");
        assert!(!servers.contains_key("ts"));
        assert_eq!(servers["go"].command, "/opt/gopls", "user-defined servers are unaffected");
        assert_eq!(ask.iter().map(|q| q.server.as_str()).collect::<Vec<_>>(), vec!["rust", "ts"]);

        // Allowed: the project command runs. Denied: fall back, and don't ask again.
        trust.record("rust", "/p/tools/ra", &[], true);
        trust.record("ts", "/p/node_modules/.bin/tsls", &[], false);
        let (servers, ask) = effective_servers(&c, &trust);
        assert_eq!(servers["rust"].command, "/p/tools/ra");
        assert!(!servers.contains_key("ts"));
        assert!(ask.is_empty());

        // A changed command is a new question.
        let (servers, ask) = effective_servers(&config_with("/p/tools/ra2"), &trust);
        assert_eq!(servers["rust"].command, "/opt/ra");
        assert_eq!(ask.len(), 1);
    }

    #[test]
    fn master_switch_turns_everything_off() {
        let mut c = config_with("/opt/ra");
        c.lsp_enabled = false;
        let (servers, ask) = effective_servers(&c, &TrustStore::default());
        assert!(servers.is_empty() && ask.is_empty());
    }
}
