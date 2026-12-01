<p align="center">
  <img src="docs/images/logo.svg" width="112" alt="PIC Editor icon">
</p>

<h1 align="center">PIC Editor</h1>

<p align="center">
  A fast terminal text editor with the keys you already know.<br>
  Written in Rust for macOS and Linux.
</p>

<p align="center">
  <a href="https://github.com/pic-editor/piceditor/actions/workflows/ci.yml"><img src="https://github.com/pic-editor/piceditor/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-blue.svg" alt="Apache License 2.0"></a>
</p>

<p align="center">
  <img src="docs/images/screenshot.svg" alt="PIC Editor with the File Explorer open and a Rust file in the classic theme">
</p>

PIC Editor (`pe`) has no modes. You type to insert text, select with Shift and the arrow keys, and copy and paste with Ctrl+C and Ctrl+V, the same as in a text field. Menus open with Alt+letter or the mouse.

> PIC Editor is in early development. Please report the rough edges you find.

## Highlights

- A 1 GB file shows its first screen in about 2 ms on a laptop. The line index is built in the background, and editing unlocks a fraction of a second later.
- Unsaved edits go to a recovery journal as you type, so they survive a crash or a closed terminal. `pe` offers to restore them the next time you open the project.
- The File Explorer shows git status, Quick open (Ctrl+P) finds files by fuzzy name, Find in Project searches every file, and your Tabs reopen the next time you open the folder.
- Syntax highlighting covers 21 languages. Diagnostics, completion, hover, go to definition and formatting come from the language servers you configure.
- Settings live in a `config.toml` for you and an optional `.pic-editor/config.toml` per project, which you can commit for your team.

## Install

With a recent Rust toolchain:

```sh
cargo install --git https://github.com/pic-editor/piceditor --locked
```

This installs the `pe` binary. Releases also have `.deb` and `.rpm` packages for Linux and binaries for macOS; see [Installation](docs/installation.md).

## Quick start

```sh
pe                 # open the current folder
pe ~/code/app      # open another folder
pe notes.md        # open a file; the current folder is the project
```

Keys to start with (F1 lists every command):

| Key | Does |
|---|---|
| Ctrl+P | Open a file by name |
| Ctrl+S | Save |
| Ctrl+F / Ctrl+H | Find / Replace |
| Ctrl+B | Show or hide the File Explorer |
| Ctrl+Space | Completion |
| Ctrl+Q | Quit (unsaved changes are kept) |

## Documentation

- [Installation](docs/installation.md)
- [Using the editor](docs/usage.md): keys, mouse, menus, File Explorer, search
- [Configuration](docs/configuration.md): every setting, project config, `.editorconfig`
- [Language servers](docs/language-servers.md)
- [Themes](docs/themes.md)
- [Large files, recovery and sessions](docs/files-and-recovery.md)
- [Architecture](docs/architecture.md): how the code is organized
- [Development](docs/development.md): building, testing, releasing

## Contributing

Bug reports, ideas and pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) first and follow the [Code of Conduct](CODE_OF_CONDUCT.md). Report security problems as described in [SECURITY.md](SECURITY.md), not in public issues.

## License

[Apache License 2.0](LICENSE) © Fellipe Henrique
