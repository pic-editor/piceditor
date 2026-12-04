# Changelog

Notable changes to PIC Editor. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org).

## [Unreleased]

### Added

- Comment/Uncomment (Ctrl+/) in the Code menu: toggles the language's line comments on the selected lines, or wraps HTML/CSS/Markdown/JSON in a block comment.
- Long literal searches in Find in Project, including accented text, no longer hit the regex engine's size limit.

### Fixed

- Multi-line queries in Find in Project show a clear message instead of being silently turned into spaces and finding nothing.
- Pasting into a Dialog input is linear again, so long pastes don't freeze the editor.

## [0.1.0] - 2026-12-01

First public version, in development.

### Added

- Non-modal editing with Shift selection, Ctrl+C/Ctrl+V clipboard (system clipboard with OSC 52 fallback), undo/redo by word, smart Home, indent and dedent of selected lines.
- Mouse support: click, drag, Shift+click, double and triple click, wheel; clickable menus, Tabs, Dialogs and status bar items.
- Menu bar with submenus, Dialogs, Tabs, a File Explorer with git status colors, a context menu and file operations (deleting moves to the Trash).
- Quick open (fuzzy file search), Find and Replace with regex, Find in Project, Go to line.
- Files up to 1 GB open instantly: memory-mapped, with the line index built in the background. Large file mode above a configurable size.
- Syntax highlighting with tree-sitter for 21 languages.
- Language server support: diagnostics, completion, hover, go to definition, formatting and format on save. Servers are configured with absolute paths only.
- Git branch, file statuses and changed-line markers through `gix`.
- Recovery journal for unsaved edits, hot exit, per-project sessions, and a lock so a second instance doesn't overwrite the session.
- Reload of files changed on disk, asking first when there are unsaved changes.
- Configuration in `config.toml`, with lenient validation, reload on save, `pe --init-config` and `pe --check-config`.
- Project config in `.pic-editor/config.toml`, merged over the user config. Language server commands set there run only after the user allows them.
- `[lsp] enabled` switch, per-server `settings` and `init_options`, and config changes that restart only the servers that changed.
- `.editorconfig` support, per-language settings, file associations, trim trailing whitespace and final newline on save.
- Themes: classic, dark, light and high-contrast, with a picker that previews them live, and `[colors]` overrides.
- Rulers, current line highlight, soft wrap, optional line numbers.
- Performance budgets in CI: startup under 50 ms, first screen of a 1 GB file under 100 ms.
- `pe FILE` opens just that file, with the File Explorer hidden and without touching the folder's session.
- Releases include `.deb` and `.rpm` packages for Linux x86_64 and arm64, plus tarballs for macOS and Linux.
