# Configuration

Everything is set in TOML files. There is no settings screen.

| File | Applies to |
|---|---|
| `~/.config/pic-editor/config.toml` | You, in every project (the same path on macOS and Linux) |
| `<project>/.pic-editor/config.toml` | One project. Overrides your file and can be committed |
| `.editorconfig` | Indentation and whitespace, if the project has one |

`XDG_CONFIG_HOME` is honored if set.

## Getting started

```sh
pe --init-config     # writes the user config with every setting, commented
pe --check-config    # validates it, plus the project config in the current folder
```

Inside the editor:

- **View > Edit Config File** opens your config, creating it if needed.
- **View > Edit Project Config** opens `.pic-editor/config.toml`.
- Saving either file inside the editor applies it right away. **View > Reload Config** does the same after editing elsewhere.

If a setting is invalid, `pe` shows which one and why, uses the default for that setting, and applies the rest of the file.

## All settings

The values below are the defaults.

```toml
theme = "classic"              # "classic", "dark", "light" or "high-contrast"
clipboard = "system"           # "system", "osc52" or "internal"

[editor]
tab_width = 4                  # display width of a tab character
indent_style = "spaces"        # "spaces" or "tabs", when nothing else decides (see below)
indent_size = 4
soft_wrap = false
line_numbers = true
highlight_current_line = true
rulers = []                    # columns for vertical guides, e.g. [80, 120]
trim_trailing_whitespace = false   # on save
final_newline = false              # on save
format_on_save = false             # needs a language server
large_file_threshold_mb = 50       # Large file mode at or above this size
on_external_change = "reload"      # "reload", "ask" or "ignore"

[session]
restore = true                 # reopen Tabs and unsaved changes per project

[explorer]
width = 30
visible = true

[files]
show_hidden = true
respect_gitignore = true       # Quick open and Find in Project skip ignored files
exclude = []                   # hidden from the File Explorer, Quick open and Find in Project

[files.associations]           # file pattern = language

[search]
max_results = 5000             # Find in Project stops here

[mouse]
enabled = true
scroll_lines = 3

[git]
enabled = true
gutter_markers = true
explorer_colors = true

[colors]                       # see Themes

[keybindings]                  # see below

[language.<name>]              # see below

[lsp.<name>]                   # see Language servers
```

### Notes on some settings

- `clipboard`: `system` uses the OS clipboard and falls back to OSC 52 when there is none, for example over SSH. `osc52` always sends copies to the terminal, which then puts them on your local clipboard. `internal` keeps copies inside `pe` only.
- `rulers`: a thin vertical line at each column, from the top of the editing area to the bottom.
- `exclude`: patterns without a `/` match a file or folder name anywhere, like `node_modules` or `*.min.js`. Patterns with a `/` match a path from the project root, like `docs/build`. `.git` is always hidden.
- `on_external_change`: with `reload`, an unchanged Tab reloads silently and a Tab with unsaved changes asks first. With `ask`, it always asks. With `ignore`, `pe` doesn't watch for changes.
- `large_file_threshold_mb`: see [Large files](files-and-recovery.md#large-files).

## Project config

`.pic-editor/config.toml` in the project folder uses the same format as your file. Its values win: tables are merged key by key, and other values, including lists, are replaced. Commit it to share settings with your team, like `.vscode/settings.json`.

```toml
# .pic-editor/config.toml
[editor]
rulers = [100]
format_on_save = true

[files]
exclude = ["target", "node_modules"]
```

Language servers can be configured per project too; see [Language servers](language-servers.md#per-project-settings). A `command` set in a project config only runs after you allow it, so a repository you clone can't start a program by itself.

**File > Explorer ▸ Show/Hide Hidden Files** writes `[files] show_hidden` into this file and leaves the rest of it as you wrote it.

## Indentation

When you press Tab or Enter, the indentation for a file comes from, in order:

1. `.editorconfig`: `indent_style` and `indent_size`
2. The file's own indentation, detected when it opens
3. `[language.<name>]`
4. `[editor]`

`.editorconfig` also controls `end_of_line` for new files, `trim_trailing_whitespace` and `insert_final_newline`. Its `tab_width` is read, but the tab display width is always `[editor] tab_width`.

## Per-language settings

`[language.<name>]` overrides these `[editor]` settings for one language: `indent_style`, `indent_size`, `trim_trailing_whitespace`, `final_newline` and `format_on_save`.

```toml
[language.go]
indent_style = "tabs"

[language.python]
format_on_save = true
```

Language names: `bash`, `c`, `cpp`, `csharp`, `css`, `go`, `html`, `java`, `javascript`, `json`, `lua`, `markdown`, `php`, `python`, `ruby`, `rust`, `sql`, `toml`, `typescript` (also used for TSX), `yaml`.

## File associations

```toml
[files.associations]
"*.jsx" = "javascript"
"Jenkinsfile" = "bash"
"config/*.conf" = "toml"
```

The pattern is matched against the file name and against the path from the project root.

## Keybindings

```toml
[keybindings]
"ctrl+t" = "quick_open"          # rebind
"ctrl+shift+f" = "find_in_project"
"ctrl+/" = "toggle_comment"
"f5" = ""                        # unbind
```

Write a key as `ctrl+`, `alt+` and `shift+` followed by a letter or a key name: `f1` to `f24`, `enter`, `tab`, `esc`, `space`, `backspace`, `delete`, `home`, `end`, `pageup`, `pagedown`, `up`, `down`, `left`, `right`. `cmd+` means the same as `ctrl+`. Help (F1) shows the config name of every command.

Most terminals send the same thing for Ctrl+Shift+F and Ctrl+F, so Ctrl+Shift bindings only work in terminals with the kitty keyboard protocol. None of the defaults use them.

## Files PIC Editor writes

| Path | What |
|---|---|
| `~/.config/pic-editor/config.toml` | Only when you run `--init-config`, use Edit Config File, or pick a theme |
| `<project>/.pic-editor/config.toml` | Only when you use Edit Project Config or Show/Hide Hidden Files |
| `~/.local/state/pic-editor/` | Sessions and recovery journals (`XDG_STATE_HOME` is honored) |
