# Installation

`pe` runs on macOS and Linux in any terminal with 256 colors. Terminals with truecolor support, which includes most current ones, show the themes with their exact colors.

## From source

You need Rust 1.89 or newer and a C compiler, because the tree-sitter grammars are written in C. On macOS, `xcode-select --install` provides one. On Linux, install `build-essential` or your distribution's equivalent.

```sh
cargo install --git https://github.com/pic-editor/piceditor --locked
```

From a local checkout:

```sh
git clone git@github.com:pic-editor/piceditor.git
cd piceditor
make install        # same as: cargo install --path . --locked
```

The binary goes to `~/.cargo/bin/pe`. Make sure that folder is on your `PATH`.

## Linux packages

Each release on the [Releases](https://github.com/pic-editor/piceditor/releases) page has `.deb` and `.rpm` packages for x86_64 and arm64. They install `pe` to `/usr/bin` and have no dependencies, because the binary is statically linked.

Debian, Ubuntu and derivatives:

```sh
sudo apt install ./pic-editor_X.Y.Z-1_amd64.deb      # arm64: pic-editor_X.Y.Z-1_arm64.deb
```

Fedora, RHEL, openSUSE and derivatives:

```sh
sudo dnf install ./pic-editor-X.Y.Z-1.x86_64.rpm     # arm64: pic-editor-X.Y.Z-1.aarch64.rpm
```

Remove with `sudo apt remove pic-editor` or `sudo dnf remove pic-editor`.

## Release tarballs

For macOS, or a Linux system without `apt` or `dnf`, each release also has tarballs:

| Platform | File |
|---|---|
| macOS, Apple Silicon | `pe-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `pe-vX.Y.Z-x86_64-apple-darwin.tar.gz` |
| Linux x86_64 (static) | `pe-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz` |
| Linux arm64 (static) | `pe-vX.Y.Z-aarch64-unknown-linux-musl.tar.gz` |

Every file, packages included, has a matching `.sha256` file. To install a tarball:

```sh
shasum -a 256 -c pe-vX.Y.Z-aarch64-apple-darwin.tar.gz.sha256
tar xzf pe-vX.Y.Z-aarch64-apple-darwin.tar.gz
sudo mv pe-vX.Y.Z-aarch64-apple-darwin/pe /usr/local/bin/
```

The Linux binaries are statically linked and run on any distribution.

## Homebrew

The formula for the project tap is in [`packaging/homebrew/pic-editor.rb`](../packaging/homebrew/pic-editor.rb). When the tap is published, install with:

```sh
brew install pic-editor/tap/pic-editor
```

## After installing

```sh
pe --version
pe --init-config     # optional: writes ~/.config/pic-editor/config.toml with every setting commented
```

`--init-config` also looks for common language servers on your `PATH` and fills in their paths. See [Configuration](configuration.md) and [Language servers](language-servers.md).

## Uninstall

```sh
cargo uninstall pic-editor      # or delete the pe binary you copied
rm -rf ~/.config/pic-editor ~/.local/state/pic-editor   # settings, sessions, recovery journals
```
