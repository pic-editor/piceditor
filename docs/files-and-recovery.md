# Large files, recovery and sessions

## Large files

`pe` can open files of a gigabyte or more without loading them into memory.

Files below the *large file threshold* (`[editor] large_file_threshold_mb`, 50 MB by default) are read into memory and get every feature.

Files at or above it open in *Large file mode*:

- The file is memory-mapped, not copied. Your edits are kept separately, on top of it.
- The first screen appears immediately from the first 256 KB, marked *Indexing large file…*. A background thread counts lines across all CPU cores, and editing unlocks when it finishes. On a laptop, a 1 GB file shows its first screen in about 2 ms and is fully indexed after about 200 ms more.
- Editing, selection, Find, Go to line, undo and saving all work.
- Syntax highlighting, language servers, word wrap and git markers are off. Replace All isn't available.
- The status bar shows `LARGE FILE`.

Saving writes a new file next to the original and renames it into place. The original is never overwritten while it is still mapped.

Don't let another program truncate a file while it is open in Large file mode. With a memory-mapped file, that can crash the editor. Smaller files are read fully into memory and don't have this risk.

## Recovery journal

While a document has unsaved changes, `pe` writes the changes (only the edits, so the journal stays small even for huge files) to a *recovery journal* in `~/.local/state/pic-editor/`. It writes about a second after you stop typing and flushes to disk each time. Your real file is only written when you save.

If `pe` crashes, the terminal is closed or the machine loses power, the next start in the same project shows:

> PIC Editor didn't exit cleanly last time. Unsaved changes to N documents were found. Recover them?

**Recover** reopens those documents with the changes applied, still unsaved. **Discard** deletes the journals.

If the file was changed on disk in the meantime, for example by a `git checkout`, the edits aren't replayed onto the new content. The recovered text opens as an untitled document next to the current file, so you can compare the two.

For files in Large file mode, the journal records only the edits. If such a file changes on disk before recovery, its edits can't be recovered.

## Hot exit

With `[session] restore = true` (the default), quitting doesn't ask about unsaved changes. They are kept in their journals and come back, still unsaved, the next time you open the project.

With `restore = false`, quitting asks **Save All / Don't Save / Cancel**. Untitled documents get a Save As dialog.

## Sessions

Each project remembers its open Tabs, the cursor and scroll position in each one, the active Tab, and which File Explorer folders are expanded. They are restored the next time you open that project with `pe` or `pe FOLDER`. Turn this off with `[session] restore = false`.

`pe FILE` doesn't use the session: it opens only that file and doesn't save its Tabs over the folder's session.

## Two editors on one project

The first `pe` opened on a project owns its session and journals. A second one on the same project works normally but shows `2ND INSTANCE` in the status bar. It doesn't restore or save the session, and its journals are temporary and deleted when it exits.

## Where things are stored

```
~/.local/state/pic-editor/
  projects/<folder-name>-<hash>/
    session.json      open Tabs and positions
    journals/         recovery journals for unsaved documents
    lock              held by the instance that owns the project
  instances/<pid>/    temporary journals of a second instance
```

`XDG_STATE_HOME` is honored. Deleting this folder only loses the sessions and any unsaved changes stored in it.
