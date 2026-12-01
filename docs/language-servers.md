# Language servers

`pe` talks to language servers (LSP) for diagnostics, completion, hover, go to definition and formatting. It doesn't install servers, and it only starts the ones you list in your config file.

## Setting one up

Add a `[lsp.<name>]` table to `~/.config/pic-editor/config.toml`:

```toml
[lsp.rust]
command = "/Users/me/.cargo/bin/rust-analyzer"

[lsp.clangd]
command = "/usr/bin/clangd"
languages = ["c", "cpp"]

[lsp.python]
command = "/opt/homebrew/bin/pyright-langserver"
args = ["--stdio"]
```

| Key | Meaning |
|---|---|
| `command` | Absolute path to the server, or a path starting with `~/` |
| `args` | Arguments, default `[]` |
| `languages` | Languages this server handles. Defaults to the table name |
| `enabled` | Set to `false` to turn a server off without deleting it |

`pe --init-config` writes these tables for common servers it finds on your `PATH`. Run `pe --check-config` to confirm that each configured `command` exists.

## Why absolute paths

`pe` never searches `PATH` while running, so the program that starts is always the one your config names, even if another binary with the same name comes first on `PATH` later. Searching was also slow: folders on network or automounted drives took tens of milliseconds each, which was enough to delay startup.

The one exception is `pe --init-config`, which searches `PATH` once to fill in the file.

## Servers and projects

Servers are started per project, the first time you open a file in one of their languages. One server process is shared by every language it handles: a single clangd serves both C and C++. Saving a config file restarts only the servers whose `command` or `args` changed; a server whose `settings` changed keeps running and receives the new settings.

## Turning servers on and off

`[lsp] enabled` turns every server on or off, and each `[lsp.<name>]` has its own `enabled`:

```toml
[lsp]
enabled = true

[lsp.python]
command = "/opt/homebrew/bin/pyright-langserver"
args = ["--stdio"]
enabled = false
```

## Server settings

`settings` is what the server receives when it asks for its configuration (`workspace/configuration`) and when the config changes (`workspace/didChangeConfiguration`). `init_options` is sent once, as `initializationOptions`, when the server starts. Their contents depend on the server; check its documentation.

```toml
[lsp.rust.settings.rust-analyzer]
check.command = "clippy"
cargo.features = ["full"]
```

## Per-project settings

The project config, `.pic-editor/config.toml`, can change any of this for one project. Its tables merge with yours key by key, so a project can turn a server off, turn one on that you keep off, or add `settings`, without repeating your `command`:

```toml
# .pic-editor/config.toml
[lsp.python]
enabled = true

[lsp.rust.settings.rust-analyzer]
cargo.features = ["server"]
```

A project config can also set `command` and `args`, for example to use a server installed in the project. A relative path is resolved against the project folder:

```toml
[lsp.typescript]
command = "./node_modules/.bin/typescript-language-server"
args = ["--stdio"]
languages = ["typescript", "javascript"]
```

Before running a command that comes from a project, `pe` shows it and asks whether to allow it. The answer is saved for that project outside the repository, in `~/.local/state/pic-editor/`, and `pe` asks again if the command or its arguments change. Until you allow it, the server from your own config is used, if you have one for that name. A repository can't approve its own commands.

`pe --check-config` lists the servers whose command comes from the project config.

## Commonly used servers

| Language | Server | Typical `args` |
|---|---|---|
| Rust | rust-analyzer | |
| Go | gopls | |
| Python | pyright-langserver | `["--stdio"]` |
| TypeScript / JavaScript | typescript-language-server | `["--stdio"]` |
| C / C++ | clangd | |
| Lua | lua-language-server | |
| Bash | bash-language-server | `["start"]` |
| HTML / CSS / JSON | vscode-html/css/json-language-server | `["--stdio"]` |
| YAML | yaml-language-server | `["--stdio"]` |
| TOML | taplo | `["lsp", "stdio"]` |
| Ruby | solargraph | `["stdio"]` |
| Java | jdtls | |
| C# | csharp-ls | |
| PHP | intelephense | `["--stdio"]` |
| Markdown | marksman | `["server"]` |

## What you get

| Feature | Key | Notes |
|---|---|---|
| Diagnostics | F8 | Errors and warnings are underlined, their line numbers are colored, and the status bar shows the counts. F8 lists them for all files |
| Completion | Ctrl+Space | Also opens after `.` and `::`. ↑/↓ choose, Enter or Tab accepts, Esc closes |
| Hover | Ctrl+K | Shows the type or documentation under the cursor |
| Go to definition | F12 | When there are several definitions, you pick one from a list |
| Formatting | Alt+Shift+F | Runs on every save with `format_on_save = true`. If the server takes more than 2 seconds, the file is saved unformatted |

## Status and troubleshooting

The status bar shows the language and the server state: `✓` running, `…` starting, `✗` failed.

If nothing happens, check that the language has an `[lsp.*]` entry and that `pe --check-config` reports no problems. If the server crashed, **Code > Restart Language Servers** starts it again. Files in Large file mode (50 MB and up by default) never use language servers.

A server's own output (stderr) is discarded, because anything it printed would end up on top of the editor.
