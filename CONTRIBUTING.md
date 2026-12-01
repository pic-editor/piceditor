# Contributing to PIC Editor

By taking part in the project you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Reporting a bug

Open an issue with the **Bug report** template. The most useful reports include:

- `pe --version`, your OS, and your terminal (name and version)
- What you did, what you expected, and what happened
- The smallest file or steps that reproduce it
- Your config, if it matters (`~/.config/pic-editor/config.toml`, and `.pic-editor/config.toml` if the project has one)

For a crash, include the message printed after the editor exits.

Security problems go through [SECURITY.md](SECURITY.md), not public issues.

## Suggesting a feature

Open an issue with the **Feature request** template before writing code for anything bigger than a small fix. Describe the problem you have, not only the solution you picture. Some ideas don't fit the project's direction (see [Design rules](docs/architecture.md#design-rules)), and agreeing on that early saves everyone time.

## Making a change

1. Fork the repository and create a branch from `main` with a short, descriptive name, like `fix-crlf-paste` or `explorer-sort-option`.
2. Read [Architecture](docs/architecture.md) for where things live, and [Development](docs/development.md) for building and testing.
3. Make the change. Keep it focused: one bug or one feature per pull request.
4. Add or update tests. A bug fix needs a test that fails without the fix.
5. Update the documentation in `docs/` when you change behavior, keys or settings, and add an entry under *Unreleased* in `CHANGELOG.md`.
6. Run `make check`. It must pass. If you touched startup, file loading or anything on the UI thread, also run `make budgets`.
7. Open a pull request and fill in the template.

## Pull request checklist

Your pull request is ready for review when:

- [ ] `make check` passes (formatting, clippy with `-D warnings`, tests)
- [ ] New behavior has tests, and a bug fix has a regression test
- [ ] User-facing changes are documented in `docs/` and listed in `CHANGELOG.md`
- [ ] New settings follow the config conventions: lenient parsing, a line in the starter config, and docs
- [ ] Nothing slow runs on the UI thread, and `make budgets` passes if startup or loading changed
- [ ] The UI change was tried in a real terminal, and screenshots were regenerated with `make screenshots` if the look changed

## Commit messages

- First line: a short summary in the imperative mood, under about 72 characters. For example: "Keep the cursor column when moving through wrapped lines".
- Then a blank line and, when useful, a body explaining *why*, and anything a reviewer should know.
- One logical change per commit. Squash "fix typo" commits before asking for review.

## Code style

- `make fmt` formats the code; CI rejects unformatted code.
- Prefer clear names and small functions over comments. Comments should explain *why*.
- Messages shown to users should say what happened and what to do next.
- Add dependencies only when they clearly pay for themselves. Mention new ones in the pull request.

## Review

A maintainer will review your pull request, usually within a few days. Expect questions and requests for changes; that's normal. Once it's approved and CI is green, a maintainer merges it, usually by squashing.

## License

PIC Editor is licensed under the Apache License 2.0. Under its section 5, anything you submit for inclusion is licensed under the same terms unless you state otherwise.
