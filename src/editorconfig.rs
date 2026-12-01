//! `.editorconfig` support: indentation, line endings and save-time cleanups
//! declared by the project. See https://editorconfig.org for the format.

use std::path::{Path, PathBuf};

use globset::GlobBuilder;

use crate::config::IndentStyle;
use crate::document::LineEnding;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Props {
    pub indent_style: Option<IndentStyle>,
    pub indent_size: Option<usize>,
    pub tab_width: Option<usize>,
    pub end_of_line: Option<LineEnding>,
    pub trim_trailing_whitespace: Option<bool>,
    pub insert_final_newline: Option<bool>,
}

impl Props {
    /// Applies one property; unknown values (including `unset`) clear it.
    fn apply(&mut self, key: &str, value: &str) {
        let flag = || match value {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        };
        match key {
            "indent_style" => {
                self.indent_style = match value {
                    "space" => Some(IndentStyle::Spaces),
                    "tab" => Some(IndentStyle::Tabs),
                    _ => None,
                }
            }
            "indent_size" => {
                self.indent_size = if value == "tab" { self.tab_width.or(Some(0)) } else { value.parse().ok().filter(|n| *n > 0) }
            }
            "tab_width" => self.tab_width = value.parse().ok().filter(|n| *n > 0),
            "end_of_line" => {
                self.end_of_line = match value {
                    "lf" => Some(LineEnding::Lf),
                    "crlf" => Some(LineEnding::CrLf),
                    _ => None,
                }
            }
            "trim_trailing_whitespace" => self.trim_trailing_whitespace = flag(),
            "insert_final_newline" => self.insert_final_newline = flag(),
            _ => {}
        }
    }

    /// `indent_size = tab` means "use tab_width" (resolved after all files are read).
    fn finish(mut self) -> Self {
        if self.indent_size == Some(0) {
            self.indent_size = self.tab_width;
        }
        if self.tab_width.is_none() {
            self.tab_width = self.indent_size;
        }
        self
    }
}

struct Section {
    glob: globset::GlobMatcher,
    props: Vec<(String, String)>,
}

struct File {
    dir: PathBuf,
    root: bool,
    sections: Vec<Section>,
}

fn parse(dir: &Path, text: &str) -> File {
    let mut file = File { dir: dir.to_path_buf(), root: false, sections: Vec::new() };
    let mut current: Option<Section> = None;
    let mut skipping = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if let Some(s) = current.take() {
                file.sections.push(s);
            }
            let pattern = &line[1..line.len() - 1];
            // Patterns without a slash match at any depth; others are relative
            // to the .editorconfig's folder.
            let pattern = if pattern.contains('/') { pattern.trim_start_matches('/').to_string() } else { format!("**/{pattern}") };
            match GlobBuilder::new(&pattern).literal_separator(true).build() {
                Ok(g) => {
                    current = Some(Section { glob: g.compile_matcher(), props: Vec::new() });
                    skipping = false;
                }
                Err(_) => skipping = true,
            }
            continue;
        }
        let Some((k, v)) = line.split_once(['=', ':']) else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase());
        match &mut current {
            Some(s) if !skipping => s.props.push((k, v)),
            None if k == "root" => file.root = v == "true",
            _ => {}
        }
    }
    if let Some(s) = current {
        file.sections.push(s);
    }
    file
}

/// Properties that apply to `path`, from every `.editorconfig` between the
/// file and the nearest one marked `root = true`.
pub fn for_file(path: &Path) -> Props {
    let mut files = Vec::new();
    let mut dir = path.parent();
    while let Some(d) = dir {
        if let Ok(text) = std::fs::read_to_string(d.join(".editorconfig")) {
            let f = parse(d, &text);
            let root = f.root;
            files.push(f);
            if root {
                break;
            }
        }
        dir = d.parent();
    }
    let mut props = Props::default();
    for f in files.iter().rev() {
        let Ok(rel) = path.strip_prefix(&f.dir) else { continue };
        for s in &f.sections {
            if s.glob.is_match(rel) {
                for (k, v) in &s.props {
                    props.apply(k, v);
                }
            }
        }
    }
    props.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_file_wins_and_root_stops_the_search() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("proj/web")).unwrap();
        std::fs::write(root.join(".editorconfig"), "[*]\nindent_size = 8\n").unwrap();
        std::fs::write(
            root.join("proj/.editorconfig"),
            "root = true\n\n[*]\nindent_style = space\nindent_size = 4\nend_of_line = lf\ninsert_final_newline = true\n\n[*.{js,ts}]\nindent_size = 2\n\n[Makefile]\nindent_style = tab\n\n[web/*.html]\ntrim_trailing_whitespace = true\n",
        )
        .unwrap();
        std::fs::write(root.join("proj/web/.editorconfig"), "[*.js]\nindent_size = 3\n").unwrap();

        let rs = for_file(&root.join("proj/src/main.rs"));
        assert_eq!(rs.indent_size, Some(4), "outer file ignored after root = true");
        assert_eq!(rs.indent_style, Some(IndentStyle::Spaces));
        assert_eq!(rs.end_of_line, Some(LineEnding::Lf));
        assert_eq!(rs.insert_final_newline, Some(true));
        assert_eq!(for_file(&root.join("proj/app.ts")).indent_size, Some(2));
        assert_eq!(for_file(&root.join("proj/web/app.js")).indent_size, Some(3), "nearest file wins");
        assert_eq!(for_file(&root.join("proj/Makefile")).indent_style, Some(IndentStyle::Tabs));
        assert_eq!(for_file(&root.join("proj/web/index.html")).trim_trailing_whitespace, Some(true));
        assert_eq!(for_file(&root.join("proj/index.html")).trim_trailing_whitespace, None, "path globs are anchored");
    }

    #[test]
    fn indent_size_tab_uses_tab_width() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".editorconfig"), "root=true\n[*]\nindent_style=tab\nindent_size=tab\ntab_width=8\n").unwrap();
        let p = for_file(&tmp.path().join("x.c"));
        assert_eq!((p.indent_style, p.indent_size, p.tab_width), (Some(IndentStyle::Tabs), Some(8), Some(8)));
    }

    #[test]
    fn unset_clears_a_value() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".editorconfig"), "root=true\n[*]\nindent_size=2\n[*.md]\nindent_size=unset\n").unwrap();
        assert_eq!(for_file(&tmp.path().join("a.md")).indent_size, None);
        assert_eq!(for_file(&tmp.path().join("a.rs")).indent_size, Some(2));
    }
}
