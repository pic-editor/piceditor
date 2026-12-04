# Using the editor

## Starting

```sh
pe                 # the current folder is the project
pe some/folder     # that folder is the project
pe file.rs         # opens file.rs; the current folder is the project
```

The *project* is the folder the File Explorer shows. Quick open and Find in Project search inside it, and `pe` remembers your Tabs separately for each project.

`pe FILE` opens just that file, with the File Explorer hidden (Ctrl+B shows it). It doesn't reopen or save the folder's Tabs, so editing something like `~/.zshrc` leaves the session of the folder you started from untouched. Without a session, quitting with unsaved changes asks whether to save them.

## The screen

```
 File  Edit  Search  Code  View  Help                      ← menu bar
 File Explorer       │ main.rs ●  ×  lib.rs  ×             ← Explorer title, Tabs
 ▾ src               │   1 fn main() {
     main.rs         │ ▎ 2     println!("hi");             ← git marker, line numbers
     lib.rs          │   3 }
 src/main.rs ●                 │ ⎇ main │ Rust ✓ │ LF │ UTF-8 │ Ln 2, Col 5   ← status bar
```

A `●` after a name means unsaved changes.

## Keys

Every command, its key and its config name are listed in **Help > Keyboard Shortcuts** (F1). You can run commands from that list with Enter. To change keys, see [Configuration](configuration.md#keybindings).

### Files and Tabs

| Key | Command |
|---|---|
| Ctrl+N | New untitled document |
| Ctrl+O | Open a file by path |
| Ctrl+P | Quick open: find a file in the project by name |
| Ctrl+S | Save (Save As is in the File menu) |
| Ctrl+W | Close Tab |
| Ctrl+PgUp / Ctrl+PgDn | Previous / next Tab |
| Ctrl+Q | Quit |

### Editing

| Key | Command |
|---|---|
| Ctrl+Z / Ctrl+Y | Undo / Redo |
| Ctrl+X / Ctrl+C / Ctrl+V | Cut / Copy / Paste |
| Ctrl+A | Select all |
| Tab / Shift+Tab | Indent / dedent (whole lines when the selection spans lines) |
| Ctrl+/ | Comment / uncomment the selected lines (or the cursor line) |
| Enter | New line, keeping the current indentation |

Comment/Uncomment uses the language's line comment (`//`, `#`, `--`) and preserves indentation; blank lines are skipped. Languages without a line comment (HTML, CSS, Markdown, JSON) are wrapped in a block comment instead. Press it again to undo the comment.

Undo works in steps: a typed word, a paste or a replace is one step. Undo history is kept until you close the file, including across saves.

### Moving and selecting

| Key | Moves |
|---|---|
| Arrows | One character or line |
| Ctrl+← / Ctrl+→ | One word |
| Home | First non-blank character; press again for column 1 |
| End | End of line |
| PgUp / PgDn | One screen |
| Ctrl+Home / Ctrl+End | Start / end of file |

Hold Shift with any of these to select.

### Search

| Key | Command |
|---|---|
| Ctrl+F | Find |
| F3 / Shift+F3 | Next / previous match |
| Ctrl+H | Replace (Find Next, Replace, Replace All) |
| Ctrl+T | Find in Project |
| Ctrl+G | Go to line (`120` or `120:8` for a column) |

Find and Replace support *Match case*, *Whole word* and *Regex*. With Regex on, the replacement can use groups like `$1`. Find in Project respects `.gitignore` and skips binary files, and handles long literal queries (including accented text) without the regex size limit. Multi-line queries aren't supported; a note says so instead of searching for something else.

### Code

| Key | Command |
|---|---|
| Ctrl+Space | Completion (also opens after typing `.` or `::`) |
| Ctrl+K | Hover information |
| F12 | Go to definition |
| Alt+Shift+F | Format document |
| F8 | Problems (diagnostics from language servers) |

These need a language server for the file's language. See [Language servers](language-servers.md).

### View

| Key | Command |
|---|---|
| Ctrl+B | Show / hide the File Explorer |
| Ctrl+E | Move focus to / from the File Explorer |
| Alt+Z | Word wrap |
| Alt+letter or F10 | Open a menu |

### macOS and the Cmd key

Most macOS terminals keep Cmd for themselves, so `pe` uses Ctrl for everything. In terminals that support the kitty keyboard protocol (kitty, WezTerm, Ghostty, and iTerm2 with the option enabled), Cmd works as an alias for Ctrl: Cmd+S saves, Cmd+C copies, and so on.

## Mouse

- Click to place the cursor, drag to select, Shift+click to extend the selection.
- Double-click selects a word, triple-click selects a line.
- The wheel scrolls.
- Menus, Tabs, Dialog buttons and the File Explorer are clickable. Click `×` on a Tab, or middle-click it, to close it.
- In the status bar, click `LF`/`CRLF` to convert line endings, `Ln, Col` to go to a line, or the error count to open Problems.

Mouse support can be turned off with `[mouse] enabled = false`.

## Menus

<img src="images/screenshot-menu.svg" alt="The File menu with its Explorer submenu open">

Every command is in a menu. Items with `▸` open a submenu with → or Enter, and close it with ← or Esc. **File > Explorer ▸** holds the File Explorer actions.

## File Explorer

Ctrl+E moves the keyboard focus to the File Explorer. While it has focus:

| Key | Does |
|---|---|
| ↑ / ↓, PgUp / PgDn, Home / End | Move |
| → / ← | Expand / collapse a folder (← on a file jumps to its folder) |
| Enter | Open the file, or toggle the folder |
| F2 | Rename |
| Del | Delete (moves to the system Trash, after asking) |
| A letter | Jump to the next entry starting with it |
| Esc | Back to the text |

Right-click an entry for its context menu: New File, New Folder, Rename, Delete, Refresh, and Show/Hide Hidden Files. The hidden-files choice is saved in the project config, so it can be shared through the repository.

Names are colored by git status: modified, added, untracked, deleted, conflicted. Files ignored by `.gitignore` are dimmed.

## Saving, closing and quitting

- Closing a Tab with unsaved changes asks: Save, Don't Save or Cancel.
- Quitting with unsaved changes doesn't ask by default. The changes are kept and come back, still unsaved, the next time you open the project. See [Large files, recovery and sessions](files-and-recovery.md).
- If a file changes on disk while it is open, `pe` reloads it. When you also have unsaved changes, it asks first. This is configurable with `on_external_change`.

Files that aren't valid UTF-8 open read-only, so they can't be corrupted by saving.
