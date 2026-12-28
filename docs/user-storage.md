# User storage

Part of the [design record](design.md). The crate is `ename_storage`; where it sits is in
[crate layout](design/crate-layout.md).

Saves, custom presets, settings and anything else a player's game writes go through user storage.
No game code reads or writes user files directly. A consumer holds `UserStorage`, a handle to the
one backend the app installed, and never sees which backend that is.

## Files and keys

A key is a file's relative path, such as `saves/save_001.zip` or `settings/input.toml`, and its
value is the file's bytes. What a file holds is the caller's business: the store reads and writes
files reliably and does nothing else. The grammar is chosen so every backend can store any key:

| | Rule |
| --- | --- |
| Segment | 1 to 64 bytes of `a`-`z`, `0`-`9`, `-`, `_`; starts with a letter or digit |
| File name | the last segment, which may also hold `.` (`quicksave.tar.zip`) but does not end with one |
| Key | 1 to 8 segments joined by `/`, at most 128 bytes |
| Directory (`KeyDir`) | 0 to 7 segments without `.`; the empty one is the root |
| Never | uppercase, spaces, non-ASCII, a leading `.`, `..`, a first segment `storage` |
| Device names | no segment, nor the part of a file name before its first `.`, is a Windows device name (`con`, `nul.zip`, `com1.tar.zip`) |

Lowercase only, so two keys never differ only by case on a case-insensitive filesystem. No
segment starts with `.`, so `.` and `..` cannot occur; a file name never ends with one, which
Windows would strip. `storage` is the filesystem backend's own directory. A name the player types
belongs inside a file, not in the key. Keys sort by segments.

A path is never a file and a directory at once. A commit fails with `FileDirClash`, changing
nothing, when a target is a directory, when a parent of a target is a file, or when it names both
`a` and `a/b`. A directory made for a file stays when its files are deleted, so a key whose path
once held files cannot become a file.

## Operations

Every operation returns a `'static` future: it works on wasm and never blocks a frame.

| Call | Does |
| --- | --- |
| `list(dir)` | The files directly in `dir`, in order, each with its size; no subdirectories, no contents |
| `list_directories(dir)` | The directories directly in `dir`, in order; one whose files were all deleted may be listed too |
| `read(key, max_bytes)` | The file's bytes, `None` when absent, `TooLarge` when larger than `max_bytes` |
| `read_with(key, f)` | Runs `f` on the open file (`Read + Seek`) and returns what it returns, or `None` when absent |
| `begin()` | A `Transaction`: `write(key, bytes)`, `delete(key)`, then `commit` |
| `ready()` | Resolves once the backend has done what it can to be in sync |
| `status()` | `Syncing`, `Synced`, `Offline`, `Conflict`, `Volatile` or `Unavailable` |
| `idle()` | Resolves once every commit called before it has finished |

`list` is also the existence check, and the caller filters by extension. Both listings of the root
leave out the store's own files and directory.

`read` never reads past `max_bytes`: it reads through a cap of one byte more, so a file that grows
after its size was checked is caught too. Each caller names its own cap.

`read_with` is for a caller that needs part of a file, such as an archive's index at its end: it
opens the file once and hands `f` a reader over it, so every byte `f` reads is from one version,
even when a commit is called while `f` runs. `f` should be quick: a commit may wait for it. It
must never wait on the store (a read, or a commit's future): that waits behind the queued commit,
which waits for `f`, a deadlock. The in-memory backend runs `f` inline, before it returns the
future.

A transaction holds its changes until `commit`, which applies all of them or none, across files.
Later calls win for the same key. A delete of a file that is not there is fine. Dropping an
uncommitted transaction discards it.

Commits apply in the order `commit` was called. A commit starts when `commit` is called and runs
whatever happens to its future, which only reports the outcome; so dropping the future, or the
task polling it, never loses a save. `StoragePlugin` waits up to 10 s for `idle()` when the app
exits, on desktop; a commit still running then is logged as an error. In the browser nothing can
block: the in-memory backend has nothing outstanding, and a browser backend flushes on its own.

Every operation waits for `ready()`. A save list or "continue" waits on it explicitly, and reads
`status()` to tell the player when saves are volatile, offline or in conflict.
`StorageError::is_storage_full()` tells a full disk or quota from other errors.

In a Bevy app, poll a future from a system with `StorageTask`:

```rust
let mut task = StorageTask::spawn(storage.list(&saves));
// each frame:
if let Some(result) = task.poll() { /* ... */ }
```

## Backends

`EnginePlugins` adds `StoragePlugin::local` with the persistent data directory: the filesystem
backend with that directory as its root, or the in-memory backend where there is none (the
browser), so game code never branches. A target installs another backend with
`.set(StoragePlugin::with_backend(..))`.

A backend implements the object-safe `StorageBackend` trait in its own crate. Platform context,
such as the signed-in Steam or console user, is the backend's: the app constructs it with that
context, and no call or key carries a user. `read_with` takes a boxed reader returning
`Box<dyn Any + Send>`, which keeps the trait object-safe; `UserStorage::read_with` is the typed
form callers use. A backend that fetches files, such as a cloud or browser one, can fetch the
file and hand the reader a `Cursor` over it, as the in-memory backend does.

The trait is `Send + Sync` on wasm too, because the handle is a Bevy resource. A browser backend
keeps its JS handles, which are `!Send`, in a `thread_local!` on the one thread wasm has, and is
itself a `Send + Sync` shell that reaches them from its futures; those need not be `Send` on
wasm.

## The filesystem backend

```
<persistent data>/            `~/.local/share/<project>/` on Linux
  storage/lock                held by the open store
  storage/journal(.tmp)       the transaction being committed
  storage/staging/<txn>/<i>   new files being prepared
  saves/save_001.zip          each file at its key's path
  settings/input.toml
  load_order.toml, ...        files the store was never asked to write, which it leaves alone
```

The store keeps its own files in `storage/` and touches only the files a transaction names:
anything else under the root, such as `saves/steam_autocloud.vdf`, is never changed or deleted.
Directories are never removed.

A listing skips names starting with `.` (`.DS_Store`) silently, and warns once per file about any
other name that is not a valid key (`Desktop.ini`, `Save 1.zip`), which it skips too.
`list` gives the files directly in a directory and `list_directories` the directories directly in
it, never `storage/`; neither opens a file. A directory whose files were all deleted is still
listed.

Replacing a file is a rename, so the new file does not keep the old one's Unix mode, owner or
extended attributes.

One worker thread per store opens it and runs the commits, one at a time in call order. Reads and
listings run on a blocking thread pool. Dropping the last handle waits for the queued commits,
then releases the store.

### Commit

Fault points (below) are in brackets.

1. **Check** each target. It must be absent, or a regular file named exactly as its key: a file
   or directory on its path whose name differs only by case (`Saves/` for `saves/a.zip`) fails
   the commit with `NameClash`, on every OS, so the same files work on a case-insensitive
   filesystem. It must pass the file and directory
   rule, and be writable as far as the OS can tell beforehand: on Unix its directory is writable;
   on Windows the file has no read-only attribute and opens with `DELETE` access, so nothing
   outside holds it without `FILE_SHARE_DELETE`. A failed check fails the commit, naming the
   file; nothing is committed.
2. **Stage** each written file as `storage/staging/<txn>/<i>`. Flush the files and the staging
   directory. *[staged]*
3. **Write** `storage/journal.tmp`: each staged file with its target, and each target to delete.
   Flush it. *[journal_written]*
4. **Rename** it to `storage/journal`: **the commit point**. Flush `storage/`. *[committed]* If
   that flush fails, stop here: the commit is pending.
5. **Apply**, under the write lock, so no reader in the process sees a commit half applied:
   create each target's missing parent directories, rename each staged file over its target
   *[replaced]*, and delete each removed target *[removed]*.
6. **Finish**: flush every directory from each target's up to the root, which covers each
   directory step 5 made and its parent, and the staging directory *[applied]*. Remove the
   journal, flush `storage/` *[journal_removed]*, then remove the staging directory. Readers may
   see the new files before this; the next commit waits for it.

The journal's targets are relative paths, parsed as keys when the journal is read: one with `..`,
an absolute part, or a path under `storage/` makes the journal unreadable.

An error before step 4 removes the staging and commits nothing. An error from step 4's flush on
leaves the commit committed and pending: `commit` reports `Ok`, and the next read or commit runs
recovery first. Until that recovery succeeds, reads fail rather than show the old state. Step 1
makes this rare: it happens when something outside blocks a rename after the check and beyond
the retries below, and then the error names the file.

Windows relies only on `std::fs::rename` replacing an existing file atomically on NTFS.

### Recovery

On open, and for a pending commit:

1. Delete `storage/journal.tmp` (never committed).
2. If `storage/journal` exists: flush `storage/`, so the journal is durable before any file moves;
   then steps 5 and 6 of the commit.
3. Empty `storage/staging/`.

Each step is safe to repeat: a staged file still there has not been moved in, deleting a file
that is gone succeeds, and creating a directory that exists succeeds. So a crash during recovery
is recovered the same way, and a target directory removed by hand in between is made again. A
journal that does not parse (it ends with a marker, so a cut-off one never does) leaves the store
untouched and `Unavailable`. The store is `Synced` once recovery has run.

### Readers and other programs

In the process, readers are kept out of step 5 by the store's reader lock, and a file is replaced
whole, so a read sees one version. `read_with` holds the reader lock while `f` runs, so a commit
waits rather than replacing the file under it. On Windows, std opens files with
`FILE_SHARE_DELETE`, so on NTFS (Windows 10 1607 and later, which rename with POSIX semantics) a
reader's open handle does not block a rename. On FAT, exFAT and some network shares it can, and
the commit then goes pending until the handle closes.

The lock keeps a second store off `storage/`, not other programs off the files. A file edited by
hand while the game runs is overwritten by the game's next write of that file.

### The lock

`storage/lock` is held with the OS's file lock (`flock`, `LockFileEx`) for as long as the store
is open, and a process-wide set of open roots (canonical paths) keeps a second handle in the same
process off it even where `flock` is emulated per process (NFS). A second process or handle gets
`Locked`, and the message says which. The store is then `Unavailable`, and the next operation or
`ready()` tries to open it again, so it works once the other one closes. The OS drops the lock
when the process ends, however it ends, so a lock file left behind is never stale. A filesystem
without file locks fails to open rather than open unguarded.

### What each platform guarantees

A crash of the process never leaves a commit half applied, on every platform. Power loss
depends on how the OS makes renames durable:

| | Files | Directories | After a power cut |
| --- | --- | --- | --- |
| Linux | `fsync` | `fsync` | the last commit is kept |
| macOS | `F_FULLFSYNC`, flushing the drive cache | the same | the last commit is kept |
| Windows | `FlushFileBuffers` | no flush exists | all or nothing; the last commit may be lost |

On Linux and macOS no file moves until the journal's rename is flushed, so after a power cut
either the journal is there and recovery finishes the commit, or none of its files moved.

Windows has no directory flush, so the journal's rename is not forced to disk. NTFS logs metadata
changes in order, so if a file rename survived a power cut, the journal rename before it did
too: all or nothing still holds, but the last commits may be lost.

A virus scanner, the search indexer or a backup tool may briefly hold a file open, which makes
renaming or removing it fail; renames, removals and step 1's `DELETE` check retry for about a
second on sharing and access errors. Long paths are fine: Rust passes long absolute paths to
Windows as `\\?\` paths.

### An old layout

Stores written before this layout kept `lock`, `journal`, `records/`, `staging/` and `trash/` at
the root. Nothing reads, migrates or removes them; delete them by hand.

## The in-memory backend

Files in a map behind one lock, with the directories their writes made, so it keeps the file and
directory rule as the filesystem does. Its status is always `Volatile`, `ready()` resolves at
once, and each commit is done when `commit` returns. `read_with` hands the reader a `Cursor` over
the file's current version. Used where there is no persistent path, and in tests.

## Conformance suite

`ename_storage::conformance` checks any backend: reads, listings and sizes (the root included),
transactions across files, `TooLarge`, `read_with` (seeks, partial reads, absent files, and a read
never torn by a commit called while it runs), the key grammar, the file and directory rule, sync
state, survival of a restart, readers that never see a torn file, commits in call order, commits
whose futures are dropped, and recovery. A backend's test implements `conformance::Harness`
(open, reset, whether it is persistent, which fault points it has) and calls `run_all`.

A real crash cannot be tested, so a backend takes a `FaultSwitch` and calls `check(point)` as its
commit, or its recovery, passes each `FaultPoint`. The suite:

- stops the commit at each point and occurrence, reopens the store as a restart would, and
  expects the whole old state before the commit point and the whole new state after it;
- stops a commit past its commit point, then the recovery at each of its points, then recovers
  fully, and expects the new state;
- arms an io error instead at each point (`arm_io_error`): before the commit point the commit
  fails and changes nothing; after it the commit reports `Ok` and the next read sees it.

The filesystem backend implements every point; the in-memory one `staged`, the only one its
commit has.
