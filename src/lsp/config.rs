//! Which language server runs for which language. Servers come only from the
//! config file's `[lsp.<name>]` tables: the editor never searches `PATH`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// One `[lsp.<name>]` table of the config file.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// Absolute path to the server (or `~/...`). May be empty in a project
    /// config that only tweaks a server defined in the user config.
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Languages (config keys like `"c"`, `"cpp"`, `"typescript"`) this server
    /// handles. Defaults to the table's name.
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Sent to the server when it asks for `workspace/configuration`, and with
    /// `workspace/didChangeConfiguration`.
    #[serde(default)]
    pub settings: serde_json::Value,
    /// Sent as `initializationOptions` in `initialize`.
    #[serde(default)]
    pub init_options: serde_json::Value,
}

fn yes() -> bool {
    true
}

/// Well-known servers, used only by `pe --init-config` to write a starter file:
/// (table name, command, args, languages).
pub const KNOWN_SERVERS: &[(&str, &str, &[&str], &[&str])] = &[
    ("rust", "rust-analyzer", &[], &["rust"]),
    ("go", "gopls", &[], &["go"]),
    ("python", "pyright-langserver", &["--stdio"], &["python"]),
    ("typescript", "typescript-language-server", &["--stdio"], &["typescript", "javascript"]),
    ("clangd", "clangd", &[], &["c", "cpp"]),
    ("lua", "lua-language-server", &[], &["lua"]),
    ("bash", "bash-language-server", &["start"], &["bash"]),
    ("html", "vscode-html-language-server", &["--stdio"], &["html"]),
    ("css", "vscode-css-language-server", &["--stdio"], &["css"]),
    ("json", "vscode-json-language-server", &["--stdio"], &["json"]),
    ("yaml", "yaml-language-server", &["--stdio"], &["yaml"]),
    ("toml", "taplo", &["lsp", "stdio"], &["toml"]),
    ("ruby", "solargraph", &["stdio"], &["ruby"]),
    ("java", "jdtls", &[], &["java"]),
    ("csharp", "csharp-ls", &[], &["csharp"]),
    ("php", "intelephense", &["--stdio"], &["php"]),
    ("markdown", "marksman", &["server"], &["markdown"]),
];

/// Expands the user's `[lsp.*]` tables into one entry per language config key,
/// validating them. Returns the map and human-readable errors.
pub fn servers_by_language(user: &HashMap<String, ServerConfig>) -> (HashMap<String, ServerConfig>, Vec<String>) {
    let valid_keys: Vec<&str> = crate::language::Language::config_keys();
    let mut out = HashMap::new();
    let mut errors = Vec::new();
    let mut names: Vec<&String> = user.keys().collect();
    names.sort();
    for name in names {
        let config = &user[name];
        if !config.enabled {
            continue;
        }
        let cmd = config.command.trim();
        if cmd.is_empty() {
            errors.push(format!("lsp.{name}: no command (set it in the user config)"));
            continue;
        }
        if !(cmd.starts_with('/') || cmd.starts_with("~/")) {
            errors.push(format!("lsp.{name}: command must be an absolute path (got \"{cmd}\")"));
            continue;
        }
        let languages = if config.languages.is_empty() { vec![name.clone()] } else { config.languages.clone() };
        for lang in languages {
            if !valid_keys.contains(&lang.as_str()) {
                errors.push(format!("lsp.{name}: unknown language \"{lang}\" (known: {})", valid_keys.join(", ")));
                continue;
            }
            out.insert(lang, config.clone());
        }
    }
    (out, errors)
}

/// Resolves a configured command (absolute path or `~/...`) if it exists and
/// is executable. Bare names are never looked up on `PATH`.
pub(crate) fn find_command(command: &str) -> Option<PathBuf> {
    let path = if let Some(rest) = command.strip_prefix("~/") {
        Path::new(&std::env::var_os("HOME")?).join(rest)
    } else if command.starts_with('/') {
        PathBuf::from(command)
    } else {
        return None;
    };
    is_executable(&path).then_some(path)
}

/// Searches `PATH` for `name`. Only used by `pe --init-config`, at the user's request.
pub fn search_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).map(|dir| dir.join(name)).find(|p| is_executable(p))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file() || path.with_extension("exe").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(command: &str, languages: &[&str]) -> ServerConfig {
        ServerConfig {
            command: command.into(),
            args: vec![],
            languages: languages.iter().map(|s| s.to_string()).collect(),
            enabled: true,
            settings: serde_json::Value::Null,
            init_options: serde_json::Value::Null,
        }
    }

    #[test]
    fn expands_languages_and_validates() {
        let user = HashMap::from([
            ("rust".to_string(), server("/opt/ra", &[])),
            ("clangd".to_string(), server("/usr/bin/clangd", &["c", "cpp"])),
            ("bad".to_string(), server("gopls", &["go"])),
            ("odd".to_string(), server("/x", &["klingon"])),
        ]);
        let (map, errors) = servers_by_language(&user);
        assert_eq!(map["rust"].command, "/opt/ra");
        assert_eq!(map["c"].command, "/usr/bin/clangd");
        assert_eq!(map["cpp"].command, "/usr/bin/clangd");
        assert!(!map.contains_key("go"));
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors.iter().any(|e| e.contains("absolute path")));
        assert!(errors.iter().any(|e| e.contains("klingon")));
    }

    #[test]
    fn disabled_servers_are_skipped() {
        let mut s = server("/opt/ra", &[]);
        s.enabled = false;
        let (map, errors) = servers_by_language(&HashMap::from([("rust".to_string(), s)]));
        assert!(map.is_empty() && errors.is_empty());
    }

    #[test]
    fn bare_names_are_never_resolved() {
        assert_eq!(find_command("sh"), None);
        assert!(find_command("/bin/sh").is_some());
        assert_eq!(find_command("/definitely/not/here"), None);
    }
}
