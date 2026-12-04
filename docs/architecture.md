# Architecture

This page maps the code for contributors. Everything is in one binary crate, `pic-editor`, which builds the `pe` executable.

## The main loop

`main.rs` sets up the terminal (raw mode, alternate screen, mouse, bracketed paste and the kitty keyboard protocol when available) and runs one loop:

```
draw a frame → run work deferred past the frame → wait for one event (or 250 ms) → handle it and anything else queued → periodic tick
```

Every event goes through one `std::sync::mpsc` channel as an `AppEvent`. A dedicated thread reads terminal input and sends it into the channel. Background work sends its results into the same channel:

| Event | From |
|---|---|
| `Term` | The input thread: keys, mouse, paste, focus |
| `Loaded` | A large file finished indexing |
| `Files` | The Quick open file list is ready |
| `ProjectMatches` | Find in Project results, in batches |
| `Lsp` | A language server message (handled on the main thread) |
| `Git` | Refreshed branch, file statuses and HEAD contents |
| `SyntaxReady` | A tree-sitter grammar finished compiling |

The UI thread never blocks on disk scans, git, language servers or `PATH` lookups. The performance budgets in CI enforce this (see [Development](development.md#performance-budgets)).

## Modules

| Module | Responsibility |
|---|---|
| `document/piece_table.rs` | Text storage: a piece table over the original file (owned bytes or a memory map) plus an append buffer. Keeps a per-64 KB newline index, built in parallel |
| `document/mod.rs` | `Document`: open and save (atomic rename), UTF-8 / line ending / indentation detection, undo groups, the `TextChange` log, find |
| `editor.rs` | `Editor`: cursor, selection, scrolling, soft wrap, and the typing and navigation keys for one Document |
| `app.rs` | `App`: Tabs, Dialogs, menus, commands, and the glue to every service below. Handles `AppEvent`s |
| `ui.rs` | Rendering with ratatui: menu bar, File Explorer, Tabs, gutter, text, status bar, popups, Dialogs |
| `command.rs`, `keymap.rs`, `menu.rs` | Command list with config names, key chords and bindings, menus with submenus and context menus |
| `dialog.rs` | A generic Dialog: inputs, checkboxes, a list, buttons, focus and mouse handling |
| `explorer.rs` | File tree model and file operations (create, rename, move to Trash) |
| `search.rs` | Find options to a literal or regex matcher, fuzzy matching for Quick open, the project file walker and filter, Find in Project |
| `syntax.rs` | tree-sitter: incremental parsing straight from the piece table, highlight queries for the visible range only |
| `lsp/` | Language server client: JSON-RPC framing, UTF-16 position conversion, requests and responses |
| `git.rs` | Branch, file statuses and line markers with `gix` (pure Rust, no `git` binary) |
| `journal.rs` | Recovery journal: appends unsaved edits, replays them on recovery |
| `session.rs` | Per-project session file and the lock that decides which instance owns it |
| `config.rs`, `editorconfig.rs` | User and project config (layered, lenient parsing), `.editorconfig` |
| `theme.rs` | The four themes and `[colors]` overrides |
| `clipboard.rs` | System clipboard with OSC 52 fallback |
| `language.rs` | Language detection from file names |
| `bench.rs`, `screenshot.rs` | Test-only: performance budgets and the documentation screenshots |

## How an edit flows

1. A key reaches `App::on_key`. If it isn't bound to a command, `Editor::handle_key` handles it and calls `Document::insert` or `Document::delete`.
2. `Document` changes the piece table, records an undo step, and appends a `TextChange`. Each change carries byte offsets and line/column positions before and after the edit.
3. After every event, `App::sync` drains those changes and hands the same list to:
   - `Syntax::edit` and `Syntax::update`, for incremental reparsing,
   - `LspManager::did_change`,
   - the Tab's `JournalWriter`,
   - the git markers, which are marked stale and recomputed on the next tick.
4. The next frame draws the visible lines. Only that byte range is queried for highlights.

## Design rules

Please keep to these when changing code.

- Don't copy a whole file on the hot path. Large files are memory-mapped, tree-sitter reads through `Document::chunk_at`, and line lookups use the block index.
- Keep slow work off the UI thread: file walks, git, server processes, `PATH` searches and grammar compilation run on a thread that sends an `AppEvent` when done.
- Put new user-facing behavior behind a setting in `config.rs`. Parse it leniently (a bad value is reported and falls back to the default), add a line to `starter_config`, and document it in `docs/configuration.md`.
- Language servers come only from the user config, with absolute paths. Don't add `PATH` lookups at runtime or accept `[lsp]` from project configs.
- Never lose user text. Saving writes a temp file and renames it, edits are journaled before they are saved, and a file that isn't valid UTF-8 opens read-only.
- Default keys must work in every terminal, so they use Ctrl and never Ctrl+Shift, which only works with the kitty keyboard protocol.
