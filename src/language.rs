//! Languages PIC Editor knows about, detected from file names. Shared by syntax
//! highlighting, LSP and the Status bar.

use std::path::Path;

/// Comment delimiters for a Language, used by the Comment/Uncomment command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommentSyntax {
    /// Prefix for a whole-line comment, e.g. `//`.
    pub line: Option<&'static str>,
    /// `(open, close)` for wrapping a block, e.g. `("/*", "*/")`.
    pub block: Option<(&'static str, &'static str)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    C,
    Cpp,
    Go,
    Python,
    JavaScript,
    TypeScript,
    Tsx,
    Java,
    CSharp,
    Ruby,
    Php,
    Bash,
    Html,
    Css,
    Json,
    Yaml,
    Toml,
    Markdown,
    Sql,
    Lua,
}

impl Language {
    pub const ALL: [Language; 21] = [
        Language::Rust,
        Language::C,
        Language::Cpp,
        Language::Go,
        Language::Python,
        Language::JavaScript,
        Language::TypeScript,
        Language::Tsx,
        Language::Java,
        Language::CSharp,
        Language::Ruby,
        Language::Php,
        Language::Bash,
        Language::Html,
        Language::Css,
        Language::Json,
        Language::Yaml,
        Language::Toml,
        Language::Markdown,
        Language::Sql,
        Language::Lua,
    ];

    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        let by_name = match name {
            ".bashrc" | ".bash_profile" | ".zshrc" | ".profile" | "PKGBUILD" => Some(Language::Bash),
            "Cargo.lock" | "Pipfile" => Some(Language::Toml),
            "Gemfile" | "Rakefile" => Some(Language::Ruby),
            _ => None,
        };
        if by_name.is_some() {
            return by_name;
        }
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "rs" => Language::Rust,
            "c" | "h" => Language::C,
            "cc" | "cpp" | "cxx" | "c++" | "hh" | "hpp" | "hxx" | "h++" => Language::Cpp,
            "go" => Language::Go,
            "py" | "pyi" | "pyw" => Language::Python,
            "js" | "mjs" | "cjs" | "jsx" => Language::JavaScript,
            "ts" | "mts" | "cts" => Language::TypeScript,
            "tsx" => Language::Tsx,
            "java" => Language::Java,
            "cs" => Language::CSharp,
            "rb" | "gemspec" | "rake" => Language::Ruby,
            "php" => Language::Php,
            "sh" | "bash" | "zsh" => Language::Bash,
            "html" | "htm" | "xhtml" => Language::Html,
            "css" => Language::Css,
            "json" | "jsonc" => Language::Json,
            "yaml" | "yml" => Language::Yaml,
            "toml" => Language::Toml,
            "md" | "markdown" => Language::Markdown,
            "sql" => Language::Sql,
            "lua" => Language::Lua,
            _ => return None,
        })
    }

    /// Distinct config keys (`[lsp.*] languages`, `[language.*]`, file associations).
    pub fn config_keys() -> Vec<&'static str> {
        let mut keys: Vec<&str> = Self::ALL.iter().map(|l| l.config_key()).collect();
        keys.sort();
        keys.dedup();
        keys
    }

    /// Parses a config key, LSP id or display name (`"cpp"`, `"C++"`, `"tsx"`, `"shellscript"`).
    pub fn from_key(key: &str) -> Option<Language> {
        let k = key.trim().to_ascii_lowercase();
        if k == "tsx" {
            return Some(Language::Tsx);
        }
        Self::ALL.iter().copied().find(|l| l.config_key() == k || l.lsp_id() == k || l.name().to_ascii_lowercase() == k)
    }

    /// LSP `languageId`.
    pub fn lsp_id(self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::C => "c",
            Language::Cpp => "cpp",
            Language::Go => "go",
            Language::Python => "python",
            Language::JavaScript => "javascript",
            Language::TypeScript => "typescript",
            Language::Tsx => "typescriptreact",
            Language::Java => "java",
            Language::CSharp => "csharp",
            Language::Ruby => "ruby",
            Language::Php => "php",
            Language::Bash => "shellscript",
            Language::Html => "html",
            Language::Css => "css",
            Language::Json => "json",
            Language::Yaml => "yaml",
            Language::Toml => "toml",
            Language::Markdown => "markdown",
            Language::Sql => "sql",
            Language::Lua => "lua",
        }
    }

    /// Key used in the config file, e.g. `[lsp.rust]`. TSX shares TypeScript's server.
    pub fn config_key(self) -> &'static str {
        match self {
            Language::Tsx => "typescript",
            Language::Bash => "bash",
            other => other.lsp_id(),
        }
    }

    /// Delimiters for Comment/Uncomment. Languages with a line comment use it
    /// even for multi-line selections; the block form is only used by languages
    /// without one (HTML, CSS, Markdown, JSON).
    pub fn comment_syntax(self) -> CommentSyntax {
        let (line, block) = match self {
            Language::Rust
            | Language::C
            | Language::Cpp
            | Language::Go
            | Language::JavaScript
            | Language::TypeScript
            | Language::Tsx
            | Language::Java
            | Language::CSharp
            | Language::Php => (Some("//"), Some(("/*", "*/"))),
            Language::Python | Language::Ruby | Language::Bash | Language::Yaml | Language::Toml => (Some("#"), None),
            Language::Sql => (Some("--"), Some(("/*", "*/"))),
            Language::Lua => (Some("--"), Some(("--[[", "]]"))),
            Language::Html | Language::Markdown => (None, Some(("<!--", "-->"))),
            Language::Css | Language::Json => (None, Some(("/*", "*/"))),
        };
        CommentSyntax { line, block }
    }

    /// Human-readable name for the Status bar.
    pub fn name(self) -> &'static str {
        match self {
            Language::Rust => "Rust",
            Language::C => "C",
            Language::Cpp => "C++",
            Language::Go => "Go",
            Language::Python => "Python",
            Language::JavaScript => "JavaScript",
            Language::TypeScript => "TypeScript",
            Language::Tsx => "TSX",
            Language::Java => "Java",
            Language::CSharp => "C#",
            Language::Ruby => "Ruby",
            Language::Php => "PHP",
            Language::Bash => "Bash",
            Language::Html => "HTML",
            Language::Css => "CSS",
            Language::Json => "JSON",
            Language::Yaml => "YAML",
            Language::Toml => "TOML",
            Language::Markdown => "Markdown",
            Language::Sql => "SQL",
            Language::Lua => "Lua",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_by_extension_and_name() {
        assert_eq!(Language::from_path(Path::new("src/main.rs")), Some(Language::Rust));
        assert_eq!(Language::from_path(Path::new("App.TSX")), Some(Language::Tsx));
        assert_eq!(Language::from_path(Path::new("/home/u/.zshrc")), Some(Language::Bash));
        assert_eq!(Language::from_path(Path::new("Cargo.lock")), Some(Language::Toml));
        assert_eq!(Language::from_path(Path::new("notes.txt")), None);
        assert_eq!(Language::from_path(Path::new("Makefile")), None);
    }

    #[test]
    fn tsx_shares_typescript_config() {
        assert_eq!(Language::Tsx.config_key(), "typescript");
        assert_eq!(Language::Tsx.lsp_id(), "typescriptreact");
    }

    #[test]
    fn every_language_has_a_comment_form() {
        for lang in Language::ALL {
            let syntax = lang.comment_syntax();
            assert!(syntax.line.is_some() || syntax.block.is_some(), "{lang:?}");
        }
        assert_eq!(Language::Rust.comment_syntax().line, Some("//"));
        assert_eq!(Language::Python.comment_syntax().line, Some("#"));
        assert_eq!(Language::Html.comment_syntax().line, None);
        assert_eq!(Language::Html.comment_syntax().block, Some(("<!--", "-->")));
        assert_eq!(Language::Css.comment_syntax().block, Some(("/*", "*/")));
    }
}
