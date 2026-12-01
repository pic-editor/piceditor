//! User configuration (`~/.config/pic-editor/config.toml`) and the XDG-style
//! directories PIC Editor uses on every platform, including macOS.
//!
//! Parsing is lenient: an invalid key or value is reported and replaced by its
//! default, and the rest of the file still applies.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use toml::{Table, Value};

use crate::lsp::ServerConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndentStyle {
    Spaces,
    Tabs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalChange {
    /// Reload clean Documents silently; ask when there are unsaved changes.
    Reload,
    /// Always ask.
    Ask,
    /// Don't watch for external changes.
    Ignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardMode {
    /// The OS clipboard, falling back to OSC 52 when unavailable.
    System,
    /// Always send copies to the terminal via OSC 52 (e.g. over SSH).
    Osc52,
    /// Only an internal register.
    Internal,
}

#[derive(Clone, Debug)]
pub struct EditorConfig {
    pub tab_width: usize,
    pub indent_style: IndentStyle,
    pub indent_size: usize,
    pub soft_wrap: bool,
    pub line_numbers: bool,
    pub highlight_current_line: bool,
    /// Columns where Rulers are drawn (1-based), e.g. `[80, 120]`.
    pub rulers: Vec<usize>,
    pub trim_trailing_whitespace: bool,
    pub final_newline: bool,
    pub format_on_save: bool,
    pub large_file_threshold_mb: u64,
    pub on_external_change: ExternalChange,
}

/// `[language.<key>]`: overrides of the editor settings for one language.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LanguageConfig {
    pub indent_style: Option<IndentStyle>,
    pub indent_size: Option<usize>,
    pub trim_trailing_whitespace: Option<bool>,
    pub final_newline: Option<bool>,
    pub format_on_save: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct FilesConfig {
    pub show_hidden: bool,
    pub respect_gitignore: bool,
    /// Glob patterns hidden from the Explorer, Quick open and Find in Project.
    pub exclude: Vec<String>,
    /// Glob → language key, e.g. `"*.jsx" = "javascript"`.
    pub associations: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub theme: String,
    /// Color overrides applied on top of the theme, e.g. `keyword = "#c678dd"`.
    pub colors: Vec<(String, String)>,
    pub editor: EditorConfig,
    pub restore_session: bool,
    pub explorer_width: u16,
    pub explorer_visible: bool,
    pub files: FilesConfig,
    pub search_max_results: usize,
    pub clipboard: ClipboardMode,
    pub mouse: bool,
    pub scroll_lines: usize,
    pub git: bool,
    pub git_gutter: bool,
    pub git_explorer_colors: bool,
    pub keybindings: HashMap<String, String>,
    pub languages: HashMap<String, LanguageConfig>,
    /// `[lsp] enabled`: turns every language server on or off.
    pub lsp_enabled: bool,
    /// `[lsp.<name>]` tables, user config merged with the project config.
    pub lsp: HashMap<String, ServerConfig>,
    /// Servers whose `command`/`args` come from the project config. They only
    /// run once the user allows them (see `session::TrustStore`).
    pub lsp_from_project: Vec<String>,
    /// `command`/`args` of each server in the user config alone, used when a
    /// project command isn't allowed.
    pub lsp_user_commands: HashMap<String, (String, Vec<String>)>,
}

/// One project-defined server command waiting for (or given) the user's approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectCommand {
    pub server: String,
    pub command: String,
    pub args: Vec<String>,
    pub languages: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: "classic".into(),
            colors: Vec::new(),
            editor: EditorConfig {
                tab_width: 4,
                indent_style: IndentStyle::Spaces,
                indent_size: 4,
                soft_wrap: false,
                line_numbers: true,
                highlight_current_line: true,
                rulers: Vec::new(),
                trim_trailing_whitespace: false,
                final_newline: false,
                format_on_save: false,
                large_file_threshold_mb: crate::document::LARGE_FILE_THRESHOLD >> 20,
                on_external_change: ExternalChange::Reload,
            },
            restore_session: true,
            explorer_width: 30,
            explorer_visible: true,
            files: FilesConfig { show_hidden: true, respect_gitignore: true, exclude: Vec::new(), associations: Vec::new() },
            search_max_results: 5000,
            clipboard: ClipboardMode::System,
            mouse: true,
            scroll_lines: 3,
            git: true,
            git_gutter: true,
            git_explorer_colors: true,
            keybindings: HashMap::new(),
            languages: HashMap::new(),
            lsp_enabled: true,
            lsp: HashMap::new(),
            lsp_from_project: Vec::new(),
            lsp_user_commands: HashMap::new(),
        }
    }
}

/// Collects errors while reading one table.
struct Reader<'t, 'e> {
    table: &'t Table,
    section: &'e str,
    errors: &'e mut Vec<String>,
    known: Vec<&'static str>,
}

impl<'t, 'e> Reader<'t, 'e> {
    fn new(table: &'t Table, section: &'e str, errors: &'e mut Vec<String>) -> Self {
        Reader { table, section, errors, known: Vec::new() }
    }

    fn name(&self, key: &str) -> String {
        if self.section.is_empty() { key.to_string() } else { format!("{}.{key}", self.section) }
    }

    fn get<T: DeserializeOwned>(&mut self, key: &'static str) -> Option<T> {
        self.known.push(key);
        let v = self.table.get(key)?;
        match v.clone().try_into::<T>() {
            Ok(t) => Some(t),
            Err(e) => {
                let msg = e.to_string();
                let msg = msg.lines().next().unwrap_or("invalid value").trim().to_string();
                self.errors.push(format!("{}: {msg}", self.name(key)));
                None
            }
        }
    }

    fn set<T: DeserializeOwned>(&mut self, key: &'static str, slot: &mut T) {
        if let Some(v) = self.get(key) {
            *slot = v;
        }
    }

    /// Reads an integer constrained to `range`.
    fn set_num<T: DeserializeOwned + PartialOrd + std::fmt::Display + Copy>(&mut self, key: &'static str, slot: &mut T, min: T, max: T) {
        if let Some(v) = self.get::<T>(key) {
            if v < min || v > max {
                self.errors.push(format!("{}: must be between {min} and {max}", self.name(key)));
            } else {
                *slot = v;
            }
        }
    }

    fn set_choice<T: Copy>(&mut self, key: &'static str, slot: &mut T, choices: &[(&str, T)]) {
        if let Some(s) = self.get::<String>(key) {
            match choices.iter().find(|(name, _)| *name == s) {
                Some((_, v)) => *slot = *v,
                None => {
                    let names: Vec<&str> = choices.iter().map(|(n, _)| *n).collect();
                    self.errors.push(format!("{}: expected one of {}", self.name(key), names.join(", ")));
                }
            }
        }
    }

    fn table(&mut self, key: &'static str) -> Option<&'t Table> {
        self.known.push(key);
        match self.table.get(key)? {
            Value::Table(t) => Some(t),
            _ => {
                self.errors.push(format!("{}: expected a table", self.name(key)));
                None
            }
        }
    }

    /// Reports keys that weren't read.
    fn finish(self) {
        let mut unknown: Vec<&String> = self.table.keys().filter(|k| !self.known.contains(&k.as_str())).collect();
        unknown.sort();
        for k in unknown {
            self.errors
                .push(format!("{}: unknown setting", if self.section.is_empty() { k.clone() } else { format!("{}.{k}", self.section) }));
        }
    }
}

const INDENT_STYLES: &[(&str, IndentStyle)] = &[("spaces", IndentStyle::Spaces), ("tabs", IndentStyle::Tabs)];

impl Config {
    pub fn path() -> PathBuf {
        config_dir().join("config.toml")
    }

    /// The Project config: `.pic-editor/config.toml` in the Project folder.
    pub fn project_path(project: &Path) -> PathBuf {
        project.join(".pic-editor").join("config.toml")
    }

    /// Loads the user config and, if given, the Project config on top of it
    /// (tables merge, other values are replaced). Missing files mean defaults.
    pub fn load_for(project: Option<&Path>) -> (Config, Vec<String>) {
        let mut errors = Vec::new();
        let mut merged = read_table(&Self::path(), "", &mut errors);
        let user_commands = server_commands(&merged);
        let mut from_project = Vec::new();
        if let Some(project) = project {
            let path = Self::project_path(project);
            let mut over = read_table(&path, ".pic-editor/config.toml: ", &mut errors);
            from_project = resolve_project_commands(&mut over, project);
            deep_merge(&mut merged, &over);
        }
        let mut c = Config::default();
        let mut ignored = Vec::new();
        Self::parse_into(&merged, &mut c, &mut ignored);
        c.lsp_user_commands = user_commands;
        c.lsp_from_project = from_project;
        (c, errors)
    }

    /// Parses config text, returning the config and any errors.
    #[cfg(test)]
    pub fn parse(text: &str) -> (Config, Vec<String>) {
        let mut c = Config::default();
        let mut errors = Vec::new();
        let table: Table = match text.parse() {
            Ok(t) => t,
            Err(e) => {
                let msg = e.to_string().lines().next().unwrap_or("syntax error").to_string();
                return (c, vec![format!("syntax error: {msg}")]);
            }
        };
        Self::parse_into(&table, &mut c, &mut errors);
        (c, errors)
    }

    fn parse_into(table: &Table, c: &mut Config, errors: &mut Vec<String>) {
        let mut root = Reader::new(table, "", errors);
        if let Some(t) = root.get::<String>("theme") {
            if crate::theme::THEMES.contains(&t.as_str()) {
                c.theme = t;
            } else {
                root.errors.push(format!("theme: expected one of {}", crate::theme::THEMES.join(", ")));
            }
        }
        let editor = root.table("editor");
        let session = root.table("session");
        let explorer = root.table("explorer");
        let files = root.table("files");
        let search = root.table("search");
        let mouse = root.table("mouse");
        let git = root.table("git");
        let colors = root.table("colors");
        let keybindings = root.table("keybindings");
        let languages = root.table("language");
        let lsp = root.table("lsp");
        root.set_choice(
            "clipboard",
            &mut c.clipboard,
            &[("system", ClipboardMode::System), ("osc52", ClipboardMode::Osc52), ("internal", ClipboardMode::Internal)],
        );
        root.finish();

        if let Some(t) = editor {
            let e = &mut c.editor;
            let mut r = Reader::new(t, "editor", errors);
            r.set_num("tab_width", &mut e.tab_width, 1, 16);
            r.set_choice("indent_style", &mut e.indent_style, INDENT_STYLES);
            r.set_num("indent_size", &mut e.indent_size, 1, 16);
            r.set("soft_wrap", &mut e.soft_wrap);
            r.set("line_numbers", &mut e.line_numbers);
            r.set("highlight_current_line", &mut e.highlight_current_line);
            if let Some(cols) = r.get::<Vec<usize>>("rulers") {
                let (ok, bad): (Vec<usize>, Vec<usize>) = cols.into_iter().partition(|c| (1..=1000).contains(c));
                if !bad.is_empty() {
                    r.errors.push("editor.rulers: columns must be between 1 and 1000".into());
                }
                let mut ok = ok;
                ok.sort_unstable();
                ok.dedup();
                e.rulers = ok;
            }
            r.set("trim_trailing_whitespace", &mut e.trim_trailing_whitespace);
            r.set("final_newline", &mut e.final_newline);
            r.set("format_on_save", &mut e.format_on_save);
            r.set_num("large_file_threshold_mb", &mut e.large_file_threshold_mb, 1, 1 << 20);
            r.set_choice(
                "on_external_change",
                &mut e.on_external_change,
                &[("reload", ExternalChange::Reload), ("ask", ExternalChange::Ask), ("ignore", ExternalChange::Ignore)],
            );
            r.finish();
        }
        if let Some(t) = session {
            let mut r = Reader::new(t, "session", errors);
            r.set("restore", &mut c.restore_session);
            r.finish();
        }
        if let Some(t) = explorer {
            let mut r = Reader::new(t, "explorer", errors);
            r.set_num("width", &mut c.explorer_width, 12, 200);
            r.set("visible", &mut c.explorer_visible);
            r.finish();
        }
        if let Some(t) = files {
            let mut r = Reader::new(t, "files", errors);
            r.set("show_hidden", &mut c.files.show_hidden);
            r.set("respect_gitignore", &mut c.files.respect_gitignore);
            if let Some(ex) = r.get::<Vec<String>>("exclude") {
                for p in &ex {
                    if globset::Glob::new(p).is_err() {
                        r.errors.push(format!("files.exclude: invalid pattern \"{p}\""));
                    }
                }
                c.files.exclude = ex.into_iter().filter(|p| globset::Glob::new(p).is_ok()).collect();
            }
            if let Some(assoc) = r.table("associations") {
                let mut pairs: Vec<(String, String)> = Vec::new();
                for (pattern, v) in assoc {
                    match v.as_str() {
                        Some(lang) if crate::language::Language::from_key(lang).is_some() && globset::Glob::new(pattern).is_ok() => {
                            pairs.push((pattern.clone(), lang.to_string()))
                        }
                        Some(lang) if crate::language::Language::from_key(lang).is_none() => {
                            r.errors.push(format!("files.associations.\"{pattern}\": unknown language \"{lang}\""))
                        }
                        Some(_) => r.errors.push(format!("files.associations: invalid pattern \"{pattern}\"")),
                        None => r.errors.push(format!("files.associations.\"{pattern}\": expected a language name")),
                    }
                }
                pairs.sort();
                c.files.associations = pairs;
            }
            r.finish();
        }
        if let Some(t) = search {
            let mut r = Reader::new(t, "search", errors);
            r.set_num("max_results", &mut c.search_max_results, 1, 1_000_000);
            r.finish();
        }
        if let Some(t) = mouse {
            let mut r = Reader::new(t, "mouse", errors);
            r.set("enabled", &mut c.mouse);
            r.set_num("scroll_lines", &mut c.scroll_lines, 1, 100);
            r.finish();
        }
        if let Some(t) = git {
            let mut r = Reader::new(t, "git", errors);
            r.set("enabled", &mut c.git);
            r.set("gutter_markers", &mut c.git_gutter);
            r.set("explorer_colors", &mut c.git_explorer_colors);
            r.finish();
        }
        if let Some(t) = colors {
            let mut pairs = Vec::new();
            for (k, v) in t {
                match v.as_str() {
                    Some(s) if crate::theme::Theme::is_color_key(k) && crate::theme::parse_color(s).is_some() => {
                        pairs.push((k.clone(), s.to_string()))
                    }
                    Some(s) if crate::theme::parse_color(s).is_none() => {
                        errors.push(format!("colors.{k}: invalid color \"{s}\" (use \"#rrggbb\" or a name like \"red\")"))
                    }
                    Some(_) => {
                        errors.push(format!("colors.{k}: unknown color name (known: {})", crate::theme::Theme::color_keys().join(", ")))
                    }
                    None => errors.push(format!("colors.{k}: expected a string")),
                }
            }
            pairs.sort();
            c.colors = pairs;
        }
        if let Some(t) = keybindings {
            for (k, v) in t {
                match v.as_str() {
                    Some(s) => {
                        c.keybindings.insert(k.clone(), s.to_string());
                    }
                    None => errors.push(format!("keybindings.\"{k}\": expected a command name")),
                }
            }
        }
        if let Some(t) = languages {
            let keys = crate::language::Language::config_keys();
            for (lang, v) in t {
                let Value::Table(lt) = v else {
                    errors.push(format!("language.{lang}: expected a table"));
                    continue;
                };
                if !keys.contains(&lang.as_str()) {
                    errors.push(format!("language.{lang}: unknown language (known: {})", keys.join(", ")));
                    continue;
                }
                let section = format!("language.{lang}");
                let mut r = Reader::new(lt, &section, errors);
                let mut lc = LanguageConfig::default();
                if let Some(s) = r.get::<String>("indent_style") {
                    match INDENT_STYLES.iter().find(|(n, _)| *n == s) {
                        Some((_, v)) => lc.indent_style = Some(*v),
                        None => r.errors.push(format!("{section}.indent_style: expected one of spaces, tabs")),
                    }
                }
                if let Some(n) = r.get::<usize>("indent_size") {
                    if (1..=16).contains(&n) {
                        lc.indent_size = Some(n);
                    } else {
                        r.errors.push(format!("{section}.indent_size: must be between 1 and 16"));
                    }
                }
                lc.trim_trailing_whitespace = r.get("trim_trailing_whitespace");
                lc.final_newline = r.get("final_newline");
                lc.format_on_save = r.get("format_on_save");
                r.finish();
                c.languages.insert(lang.clone(), lc);
            }
        }
        if let Some(t) = lsp {
            for (name, v) in t {
                if name == "enabled" {
                    match v.as_bool() {
                        Some(b) => c.lsp_enabled = b,
                        None => errors.push("lsp.enabled: expected true or false".into()),
                    }
                    continue;
                }
                match v.clone().try_into::<ServerConfig>() {
                    Ok(s) => {
                        c.lsp.insert(name.clone(), s);
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        errors.push(format!("lsp.{name}: {}", msg.lines().next().unwrap_or("invalid").trim()));
                    }
                }
            }
        }
    }

    /// Writes `theme = "<name>"` into the user config, keeping its comments and
    /// layout (creating the file from the starter template if needed).
    pub fn save_theme(name: &str) -> std::io::Result<()> {
        set_in_file(&Self::path(), None, "theme", toml_edit::Value::from(name), || starter_config(false).0)
    }

    /// Writes `[files] show_hidden` into the Project config.
    pub fn save_project_show_hidden(project: &Path, show: bool) -> std::io::Result<()> {
        set_in_file(&Self::project_path(project), Some("files"), "show_hidden", toml_edit::Value::from(show), project_config_header)
    }

    pub fn large_threshold_bytes(&self) -> u64 {
        self.editor.large_file_threshold_mb.max(1) * 1024 * 1024
    }

    /// Effective settings for a language (language table over editor defaults).
    pub fn for_language(&self, lang: Option<crate::language::Language>) -> EffectiveSettings {
        let lc = lang.and_then(|l| self.languages.get(l.config_key())).cloned().unwrap_or_default();
        let e = &self.editor;
        EffectiveSettings {
            indent_style: lc.indent_style.unwrap_or(e.indent_style),
            indent_size: lc.indent_size.unwrap_or(e.indent_size),
            trim_trailing_whitespace: lc.trim_trailing_whitespace.unwrap_or(e.trim_trailing_whitespace),
            final_newline: lc.final_newline.unwrap_or(e.final_newline),
            format_on_save: lc.format_on_save.unwrap_or(e.format_on_save),
        }
    }
}

/// Settings for one Document after combining editor defaults, the language
/// table and `.editorconfig`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectiveSettings {
    pub indent_style: IndentStyle,
    pub indent_size: usize,
    pub trim_trailing_whitespace: bool,
    pub final_newline: bool,
    pub format_on_save: bool,
}

/// Header written into a new Project config.
pub fn project_config_header() -> String {
    "# PIC Editor settings for this Project. Same format as\n\
     # ~/.config/pic-editor/config.toml, and these values win over it.\n\
     # Commit this file to share the settings. A language server command set here\n\
     # only runs after you allow it in the editor.\n\n"
        .to_string()
}

/// Reads a TOML file into a table; missing files are empty, broken ones are
/// reported (with `label` prefixed) and treated as empty. Each key is also
/// validated so errors name the file they came from.
fn read_table(path: &Path, label: &str, errors: &mut Vec<String>) -> Table {
    let Ok(text) = std::fs::read_to_string(path) else { return Table::new() };
    match text.parse::<Table>() {
        Ok(t) => {
            let mut check = Config::default();
            let mut errs = Vec::new();
            Config::parse_into(&t, &mut check, &mut errs);
            errors.extend(errs.into_iter().map(|e| format!("{label}{e}")));
            t
        }
        Err(e) => {
            errors.push(format!("{label}syntax error: {}", e.to_string().lines().next().unwrap_or("")));
            Table::new()
        }
    }
}

/// `command`/`args` of every `[lsp.<name>]` table that has a command.
fn server_commands(table: &Table) -> HashMap<String, (String, Vec<String>)> {
    let mut out = HashMap::new();
    let Some(Value::Table(lsp)) = table.get("lsp") else { return out };
    for (name, v) in lsp {
        let Value::Table(t) = v else { continue };
        if let Some(cmd) = t.get("command").and_then(Value::as_str) {
            let args = t.get("args").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect());
            out.insert(name.clone(), (cmd.to_string(), args.unwrap_or_default()));
        }
    }
    out
}

/// Finds project servers that set `command` or `args` (which need the user's
/// approval) and makes relative commands absolute, against the project folder.
fn resolve_project_commands(project_table: &mut Table, project: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let Some(Value::Table(lsp)) = project_table.get_mut("lsp") else { return names };
    for (name, v) in lsp.iter_mut() {
        let Value::Table(t) = v else { continue };
        if let Some(Value::String(cmd)) = t.get_mut("command") {
            let is_path_like = cmd.contains('/');
            if is_path_like && !cmd.starts_with('/') && !cmd.starts_with("~/") {
                *cmd = project.join(cmd.trim_start_matches("./")).to_string_lossy().into_owned();
            }
        }
        if t.contains_key("command") || t.contains_key("args") {
            names.push(name.clone());
        }
    }
    names.sort();
    names
}

/// Overlays `over` onto `base`: nested tables merge, everything else is replaced.
fn deep_merge(base: &mut Table, over: &Table) {
    for (k, v) in over {
        match (base.get_mut(k), v) {
            (Some(Value::Table(b)), Value::Table(o)) => deep_merge(b, o),
            _ => {
                base.insert(k.clone(), v.clone());
            }
        }
    }
}

/// Sets `key` (inside `[section]` if given) in a TOML file, keeping comments,
/// layout and any trailing comment on that key's line. Creates the file with
/// `initial()` when it doesn't exist.
fn set_in_file(
    path: &Path,
    section: Option<&str>,
    key: &str,
    value: toml_edit::Value,
    initial: impl FnOnce() -> String,
) -> std::io::Result<()> {
    // For a new file, `initial()` is kept verbatim above the generated TOML
    // (a comment-only document would otherwise end up after new tables).
    let (text, preamble) = match std::fs::read_to_string(path) {
        Ok(t) => (t, String::new()),
        Err(_) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let initial = initial();
            if initial.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with('#')) {
                (String::new(), initial)
            } else {
                (initial, String::new())
            }
        }
    };
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{e}")))?;
    let table = match section {
        None => doc.as_table_mut(),
        Some(s) => {
            if !doc.contains_table(s) {
                doc[s] = toml_edit::table();
            }
            doc[s].as_table_mut().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("[{s}] isn't a table")))?
        }
    };
    set_preserving_comment(table, key, value);
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, format!("{preamble}{doc}"))?;
    std::fs::rename(tmp, path)
}

/// Sets a key, keeping any trailing comment on its line.
fn set_preserving_comment(table: &mut toml_edit::Table, key: &str, mut value: toml_edit::Value) {
    let suffix = table.get(key).and_then(|i| i.as_value()).and_then(|v| v.decor().suffix()).and_then(|s| s.as_str()).map(String::from);
    if let Some(suffix) = suffix {
        value.decor_mut().set_suffix(suffix);
    }
    table[key] = toml_edit::Item::Value(value);
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var).map(PathBuf::from) {
        Some(p) if p.is_absolute() => p,
        _ => home().join(fallback),
    }
    .join("pic-editor")
}

pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}

/// Sessions and Recovery journals.
pub fn state_dir() -> PathBuf {
    xdg("XDG_STATE_HOME", ".local/state")
}

/// A commented starter config. With `detect`, language servers found on PATH
/// are written as active entries with their absolute paths.
pub fn starter_config(detect: bool) -> (String, Vec<String>) {
    let mut found = Vec::new();
    let mut lsp = String::new();
    for (name, cmd, args, langs) in crate::lsp::KNOWN_SERVERS {
        let path = if detect { crate::lsp::search_path(cmd) } else { None };
        let args = args.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(", ");
        let langs = langs.iter().map(|l| format!("\"{l}\"")).collect::<Vec<_>>().join(", ");
        match path {
            Some(p) => {
                found.push(format!("{name}: {}", p.display()));
                lsp.push_str(&format!("[lsp.{name}]\ncommand = \"{}\"\nargs = [{args}]\nlanguages = [{langs}]\n\n", p.display()));
            }
            None => {
                lsp.push_str(&format!("# [lsp.{name}]\n# command = \"/path/to/{cmd}\"\n# args = [{args}]\n# languages = [{langs}]\n\n"))
            }
        }
    }
    let text = format!(
        r##"# PIC Editor configuration. Every setting is optional; the values shown are
# the defaults. Run `pe --check-config` to validate this file. Changes apply
# when you save this file inside the editor (or with View > Reload Config).

theme = "classic"            # "classic", "dark", "light" or "high-contrast"
clipboard = "system"         # "system", "osc52" (e.g. over SSH) or "internal"

[editor]
tab_width = 4                # display width of a tab character
indent_style = "spaces"      # "spaces" or "tabs" (used when a file gives no hint)
indent_size = 4
soft_wrap = false
line_numbers = true
highlight_current_line = true
rulers = []                  # columns of vertical guides, e.g. [80, 120]
trim_trailing_whitespace = false   # on save
final_newline = false              # on save
format_on_save = false             # needs a language server
large_file_threshold_mb = 50       # Large file mode at or above this size
on_external_change = "reload"      # "reload", "ask" or "ignore"

[session]
restore = true               # reopen Tabs and unsaved changes per Project

[explorer]
width = 30
visible = true

[files]
show_hidden = true
respect_gitignore = true     # Quick open and Find in Project skip ignored files
exclude = []                 # e.g. ["node_modules", "*.min.js"]

[files.associations]
# "*.jsx" = "javascript"
# "Jenkinsfile" = "bash"

[search]
max_results = 5000

[mouse]
enabled = true
scroll_lines = 3

[git]
enabled = true
gutter_markers = true
explorer_colors = true

[colors]
# Overrides on top of the theme ("#rrggbb" or names like "red", "lightblue"):
# keyword = "#c678dd"
# comment = "#7f848e"
# text_bg = "#1e1f22"

[keybindings]
# "ctrl+t" = "quick_open"    # command names are listed in Help (F1)
# "f5" = ""                  # unbind

# Per-language overrides of the [editor] settings:
# [language.python]
# indent_size = 4
# format_on_save = true
#
# [language.go]
# indent_style = "tabs"

# Language servers. Only servers listed here are used, and `command` must be
# an absolute path: PIC Editor never searches PATH. A project's
# .pic-editor/config.toml can turn servers on or off and change their settings.
[lsp]
enabled = true               # turns every language server on or off

{lsp}"##
    );
    (text, found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_partial_config() {
        let (c, errors) = Config::parse(
            r#"
            theme = "dark"
            [editor]
            indent_size = 2
            rulers = [120, 80, 80]
            [session]
            restore = false
            [keybindings]
            "ctrl+t" = "quick_open"
            [language.python]
            indent_size = 4
            format_on_save = true
            [lsp.rust]
            command = "/opt/ra"
            "#,
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(c.theme, "dark");
        assert_eq!(c.editor.indent_size, 2);
        assert_eq!(c.editor.rulers, vec![80, 120], "sorted and deduplicated");
        assert!(!c.restore_session);
        assert_eq!(c.keybindings["ctrl+t"], "quick_open");
        assert_eq!(c.lsp["rust"].command, "/opt/ra");
        let py = c.for_language(Some(crate::language::Language::Python));
        assert_eq!(py.indent_size, 4);
        assert!(py.format_on_save);
        let rs = c.for_language(Some(crate::language::Language::Rust));
        assert_eq!(rs.indent_size, 2);
        assert!(!rs.format_on_save);
    }

    #[test]
    fn bad_values_are_reported_and_the_rest_still_applies() {
        let (c, errors) = Config::parse(
            r##"
            theme = "neon"
            colour = 1
            [editor]
            tab_width = 0
            soft_wrap = "yes"
            rulers = [80, 0]
            indent_style = "both"
            [files]
            exclude = ["target", "[bad"]
            [files.associations]
            "*.jsx" = "javascript"
            "*.zz" = "klingon"
            [colors]
            keyword = "#ff00ff"
            comment = "not-a-color"
            [language.cobol]
            indent_size = 2
            "##,
        );
        assert_eq!(c.editor.rulers, vec![80], "valid keys still apply");
        assert_eq!(c.editor.tab_width, 4, "invalid value falls back to the default");
        assert_eq!(c.files.exclude, vec!["target"]);
        assert_eq!(c.files.associations, vec![("*.jsx".to_string(), "javascript".to_string())]);
        assert_eq!(c.colors, vec![("keyword".to_string(), "#ff00ff".to_string())]);
        let joined = errors.join("\n");
        for needle in
            ["theme", "rulers", "colour: unknown", "tab_width", "soft_wrap", "indent_style", "[bad", "klingon", "not-a-color", "cobol"]
        {
            assert!(joined.contains(needle), "missing error about {needle}:\n{joined}");
        }
    }

    #[test]
    fn syntax_errors_fall_back_to_defaults() {
        let (c, errors) = Config::parse("theme = ");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("syntax error"));
        assert_eq!(c.theme, "classic");
    }

    #[test]
    fn saving_a_theme_keeps_comments() {
        let mut doc: toml_edit::DocumentMut = "# top\ntheme = \"classic\"   # pick one\n\n[editor]\nrulers = [80]\n".parse().unwrap();
        set_preserving_comment(doc.as_table_mut(), "theme", toml_edit::Value::from("light"));
        let out = doc.to_string();
        assert!(out.contains("theme = \"light\"   # pick one"), "{out}");
        assert!(out.contains("# top") && out.contains("rulers = [80]"));
        let (c, errors) = Config::parse(&out);
        assert!(errors.is_empty());
        assert_eq!(c.theme, "light");
    }

    #[test]
    fn project_config_overrides_user_config() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("p");
        std::fs::create_dir_all(project.join(".pic-editor")).unwrap();
        let mut base: Table =
            "theme = \"dark\"\n[editor]\nrulers = [80]\ntab_width = 8\n[lsp.rust]\ncommand = \"/opt/ra\"\n".parse().unwrap();
        let over: Table = "[editor]\nrulers = [100, 120]\n".parse().unwrap();
        deep_merge(&mut base, &over);
        let mut c = Config::default();
        Config::parse_into(&base, &mut c, &mut Vec::new());
        assert_eq!(c.editor.rulers, vec![100, 120], "project value wins");
        assert_eq!(c.editor.tab_width, 8, "untouched user values stay");
        assert_eq!(c.theme, "dark");

        // Writing a value into a missing Project config creates it with a header.
        let other = tmp.path().join("q");
        std::fs::create_dir_all(&other).unwrap();
        Config::save_project_show_hidden(&other, false).unwrap();
        let text = std::fs::read_to_string(Config::project_path(&other)).unwrap();
        assert!(text.starts_with("# PIC Editor settings for this Project"));
        assert!(text.contains("[files]\nshow_hidden = false"), "{text}");
        Config::save_project_show_hidden(&other, true).unwrap();
        assert_eq!(std::fs::read_to_string(Config::project_path(&other)).unwrap().matches("show_hidden").count(), 1);
    }

    #[test]
    fn project_lsp_merges_and_marks_project_commands() {
        let project = Path::new("/work/app");
        let mut user: Table = r#"
            [lsp]
            enabled = true
            [lsp.rust]
            command = "/opt/ra"
            [lsp.rust.settings.rust-analyzer]
            check.command = "check"
            [lsp.python]
            command = "/opt/pyright"
            args = ["--stdio"]
            enabled = false
        "#
        .parse()
        .unwrap();
        let mut over: Table = r#"
            [lsp.python]
            enabled = true
            [lsp.rust.settings.rust-analyzer]
            cargo.features = ["full"]
            [lsp.typescript]
            command = "./node_modules/.bin/tsls"
            args = ["--stdio"]
            languages = ["typescript", "javascript"]
        "#
        .parse()
        .unwrap();
        let user_commands = server_commands(&user);
        let from_project = resolve_project_commands(&mut over, project);
        deep_merge(&mut user, &over);
        let mut c = Config::default();
        let mut errors = Vec::new();
        Config::parse_into(&user, &mut c, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");

        assert_eq!(from_project, vec!["typescript"], "only tables that set command/args need approval");
        assert_eq!(c.lsp["typescript"].command, "/work/app/node_modules/.bin/tsls", "relative to the project");
        assert!(c.lsp["python"].enabled, "the project turned on a server the user keeps off");
        assert_eq!(c.lsp["python"].command, "/opt/pyright", "without repeating the command");
        let ra = &c.lsp["rust"].settings["rust-analyzer"];
        assert_eq!(ra["check"]["command"], "check");
        assert_eq!(ra["cargo"]["features"][0], "full", "settings merge key by key");
        assert_eq!(user_commands["rust"], ("/opt/ra".to_string(), vec![]));
        assert!(!user_commands.contains_key("typescript"));
    }

    #[test]
    fn lsp_master_switch() {
        let (c, errors) = Config::parse("[lsp]\nenabled = false\n[lsp.rust]\ncommand = \"/opt/ra\"\n");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!c.lsp_enabled);
        assert!(c.lsp.contains_key("rust"), "\"enabled\" isn't taken as a server name");
        assert!(Config::parse("[lsp]\nenabled = \"yes\"\n").1[0].contains("lsp.enabled"));
    }

    #[test]
    fn starter_config_is_valid() {
        let (text, _) = starter_config(false);
        let (_, errors) = Config::parse(&text);
        assert!(errors.is_empty(), "{errors:?}");
    }
}
