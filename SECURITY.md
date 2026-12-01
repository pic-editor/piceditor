# Security policy

## Reporting a vulnerability

Please don't open a public issue for security problems. Report them privately, in either of these ways:

- GitHub: **Security > Report a vulnerability** on the [repository](https://github.com/pic-editor/piceditor/security/advisories/new)
- Email: me@fhbash.com

Include the version (`pe --version`), your OS, and steps or a file that reproduces the problem. You'll get an answer within a week. Once a fix is released, you'll be credited in the release notes, unless you'd rather not be.

## Supported versions

Fixes go into the latest release only.

## Scope

Examples of what counts as a security problem:

- Opening a file or a project that makes `pe` run a program, write outside the project, or read files it shouldn't
- A project config (`.pic-editor/config.toml`) starting a language server command without the user allowing it
- Crafted file contents that corrupt other files or the recovery journal

Some behavior is by design and not a vulnerability:

- Language servers listed in *your own* config run with your permissions.
- Truncating a file while it is open in Large file mode can crash the editor, because the file is memory-mapped. See [Large files](docs/files-and-recovery.md#large-files).
