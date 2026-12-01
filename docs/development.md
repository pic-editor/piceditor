# Development

## Setup

You need Rust 1.89 or newer (with `rustfmt` and `clippy`) and a C compiler for the tree-sitter grammars.

```sh
git clone git@github.com:pic-editor/piceditor.git
cd piceditor
make check
```

The first build compiles 21 grammars and takes a couple of minutes. Later builds are incremental.

## Make targets

`make` with no arguments lists every target. The ones you'll use most:

| Target | Does |
|---|---|
| `make run ARGS=src/main.rs` | Debug build, then run |
| `make sandbox` | Release build, run with a throwaway config and state under `/tmp`, so your own files aren't touched |
| `make check` | Format check, clippy with warnings as errors, and tests. Run it before every commit |
| `make test-one T=journal` | Tests matching a filter, with output |
| `make budgets` | Performance budgets (see below) |
| `make bench` | Informational timings: 1 GB open, syntax highlighting |
| `make screenshots` | Regenerate `docs/images/screenshot*.svg` from the real UI |
| `make fmt` | Format the code |
| `make dist` | Release tarball for this machine in `dist/` |

## Tests

`cargo test` runs unit tests in every module plus a few integration-style tests:

- The UI tests in `ui.rs` render frames with ratatui's `TestBackend` and check the layout, rulers, current line highlight, theme preview and hidden-files toggle.
- The LSP tests talk to a fake language server, a small Python script, through the whole protocol flow. They are skipped when `python3` isn't installed.
- The git tests set up temporary repositories with the `git` command and are skipped when it isn't installed. The editor itself never runs `git`.

Ignored tests (run with `-- --ignored`) cover the slower checks: performance budgets, 1 GB timings, a rust-analyzer smoke test, and the screenshot generator.

CI runs formatting, clippy and the tests on Ubuntu, macOS and Fedora (the latest release, in a container).

When you fix a bug, add a test that fails without the fix.

## Performance budgets

`make budgets` measures, in release mode:

| Budget | Limit |
|---|---|
| Start the editor on a project and draw the first frame | < 50 ms |
| Open a 1 GB file and draw its first screen | < 100 ms |

CI runs them on macOS and Linux. When a change breaks a budget, look for new work on the UI thread or the startup path. File system walks, process spawns, `PATH` searches and grammar compilation are the usual causes, and they belong on a background thread.

## Style

- `rustfmt.toml` sets the style (140 columns). `make fmt` applies it and CI checks it.
- Clippy must pass with `-D warnings`.
- Comments explain why the code does what it does. Doc comments on public items say what the item is for.
- Error messages shown to users say what happened and what to do, in plain words.

## Screenshots

The images in `docs/images/` are generated from the real interface by `make screenshots`. They show this repository with `src/editor.rs` open in each theme. Regenerate them when the UI changes and commit the SVGs. Don't edit them by hand.

## Releasing

Releases go through a pull request like any other change, then a tag on `main` publishes them.

1. `make release-prep VERSION=X.Y.Z` starts from an up-to-date `main`, creates the branch `release-X.Y.Z`, sets the version in `Cargo.toml` and `Cargo.lock`, and moves the *Unreleased* entries of `CHANGELOG.md` under a `## [X.Y.Z] - date` heading. It commits that as "Release vX.Y.Z". Edit the changelog wording if needed and amend the commit.
2. Push the branch, open a pull request, wait for CI and merge it.
3. On `main`, after `git pull`, run `make tag PUSH=1`. It refuses to run unless you are on a clean `main` that matches `origin/main`, takes the version from `Cargo.toml`, creates the tag `vX.Y.Z` and pushes it. Without `PUSH=1` it only creates the tag locally.

Pushing the tag runs `.github/workflows/release.yml`. It first checks that the tag matches the `Cargo.toml` version and that `CHANGELOG.md` has a section for it. Then it builds macOS (arm64, x86_64) and static Linux (x86_64, arm64) binaries, turns the Linux ones into `.deb` and `.rpm` packages with `cargo-deb` and `cargo-generate-rpm` (their metadata is in `Cargo.toml`), and attaches everything, with checksums, to a GitHub release whose notes list the merged pull requests. `make dist-linux` builds the same packages locally.

Versions with a suffix such as `0.2.0-rc1` work the same way, which is handy for trying the workflow without making a final release. The workflow needs permission to create releases: in the repository's **Settings > Actions > General**, set *Workflow permissions* to *Read and write*. To publish to Homebrew, fill in the version and checksums in `packaging/homebrew/pic-editor.rb` and commit it to the tap repository.
