//! The write-ahead journal: checking and staging a commit, the commit point, applying it, and
//! recovering one that a crash interrupted. See `docs/user-storage.md` for the sequence and why
//! each step is safe to repeat.

use super::io::{
    check_writable, err, is_dir, remove_dir_all, remove_file, rename, sync_dir, write_synced,
};
use crate::{Changes, FaultPoint, FaultSwitch, Key, KeyDir, RESERVED_SEGMENT, StorageError};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

const STAGING: &str = "staging";
const JOURNAL: &str = "journal";
const JOURNAL_TMP: &str = "journal.tmp";
const LOCK: &str = "lock";
const HEADER: &str = "ename_storage journal 2";
const END: &str = "end";

/// Where a store keeps the files of its keys and its own.
#[derive(Clone, Debug)]
pub(super) struct Layout {
    root: PathBuf,
}

impl Layout {
    pub(super) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    /// A key's file: its segments as path components under the root.
    pub(super) fn file(&self, key: &Key) -> PathBuf {
        self.path(key.as_str())
    }

    pub(super) fn dir(&self, dir: &KeyDir) -> PathBuf {
        self.path(dir.as_str())
    }

    fn path(&self, relative: &str) -> PathBuf {
        let mut path = self.root.clone();
        path.extend(relative.split('/').filter(|segment| !segment.is_empty()));
        path
    }

    /// `storage/`, the store's own directory.
    pub(super) fn store(&self) -> PathBuf {
        self.root.join(RESERVED_SEGMENT)
    }

    fn staging(&self) -> PathBuf {
        self.store().join(STAGING)
    }

    fn staged_txn(&self, txn: u64) -> PathBuf {
        self.staging().join(txn.to_string())
    }

    fn staged(&self, txn: u64, index: usize) -> PathBuf {
        self.staged_txn(txn).join(index.to_string())
    }

    fn journal(&self) -> PathBuf {
        self.store().join(JOURNAL)
    }

    fn journal_tmp(&self) -> PathBuf {
        self.store().join(JOURNAL_TMP)
    }

    fn lock(&self) -> PathBuf {
        self.store().join(LOCK)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    /// Move `staging/<txn>/<index>` over the key's file.
    Write { index: usize, key: Key },
    /// Remove the key's file.
    Delete { key: Key },
}

impl Entry {
    fn key(&self) -> &Key {
        match self {
            Self::Write { key, .. } | Self::Delete { key } => key,
        }
    }
}

/// A committed transaction: which files to move in from staging and which to remove.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Journal {
    txn: u64,
    entries: Vec<Entry>,
}

impl Journal {
    /// One line per entry between a header and an end marker, so a cut-off file never parses.
    fn to_text(&self) -> String {
        let mut text = format!("{HEADER}\ntxn {}\n", self.txn);
        for entry in &self.entries {
            match entry {
                Entry::Write { index, key } => text.push_str(&format!("write {index} {key}\n")),
                Entry::Delete { key } => text.push_str(&format!("delete {key}\n")),
            }
        }
        text.push_str(END);
        text.push('\n');
        text
    }

    /// Every target is parsed as a [`Key`], so none climbs out of the root (`..`), is absolute,
    /// or lies under `storage/`.
    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()? != HEADER {
            return None;
        }
        let txn = lines.next()?.strip_prefix("txn ")?.parse().ok()?;
        let mut entries = Vec::new();
        while let Some(line) = lines.next() {
            if line == END {
                return lines.next().is_none().then_some(Self { txn, entries });
            }
            let mut words = line.split(' ');
            let entry = match words.next()? {
                "write" => Entry::Write {
                    index: words.next()?.parse().ok()?,
                    key: Key::new(words.next()?).ok()?,
                },
                "delete" => Entry::Delete {
                    key: Key::new(words.next()?).ok()?,
                },
                _ => return None,
            };
            if words.next().is_some() {
                return None;
            }
            entries.push(entry);
        }
        None
    }
}

/// Roots open in this process. The OS lock alone does not keep a second handle in the same
/// process off a store everywhere: where `flock` is emulated with locks a process shares (NFS),
/// the second would succeed, and dropping it would release the first one's lock.
static OPEN_ROOTS: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// A root claimed in [`OPEN_ROOTS`] until dropped.
struct RootClaim(PathBuf);

impl RootClaim {
    fn take(root: &Path) -> Result<Self, StorageError> {
        let canonical = fs::canonicalize(root).map_err(err("resolve", root))?;
        let mut roots = OPEN_ROOTS.lock().unwrap_or_else(PoisonError::into_inner);
        if !roots.insert(canonical.clone()) {
            return Err(StorageError::Locked(format!(
                "{} is already open in this process",
                root.display()
            )));
        }
        Ok(Self(canonical))
    }
}

impl Drop for RootClaim {
    fn drop(&mut self) {
        OPEN_ROOTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// An open store's hold on its root: the OS lock, then the claim in this process. Dropping it
/// releases both.
pub(super) struct Opened {
    _lock: File,
    _claim: RootClaim,
}

/// Opens a store: claims it, takes the lock, finishes a committed transaction, discards anything
/// uncommitted.
///
/// The lock is the OS's (`flock` on Unix, `LockFileEx` on Windows), held by the open file, so it
/// goes away with the process however it ends; a lock file left behind by a crash is not stale.
pub(super) fn open(layout: &Layout, faults: &FaultSwitch) -> Result<Opened, StorageError> {
    let root = layout.root();
    fs::create_dir_all(root).map_err(err("create", root))?;
    let claim = RootClaim::take(root)?;
    let store = layout.store();
    fs::create_dir_all(&store).map_err(err("create", &store))?;
    let lock_path = layout.lock();
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(err("open", &lock_path))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            return Err(StorageError::Locked(format!(
                "{} is open in another process",
                root.display()
            )));
        }
        Err(fs::TryLockError::Error(error)) => return Err(err("lock", &lock_path)(error)),
    }
    let staging = layout.staging();
    fs::create_dir_all(&staging).map_err(err("create", &staging))?;
    sync_dir(&store)?;
    sync_dir(root)?;
    recover(layout, faults)?;
    Ok(Opened {
        _lock: lock,
        _claim: claim,
    })
}

/// Applies a journal found on disk, then empties staging. Every step is safe to repeat, so a
/// crash during recovery is recovered the same way.
///
/// No file is moved until `storage/` has been flushed, so the journal is durable before any of
/// its changes: a commit whose journal flush failed must not be applied until one succeeds.
pub(super) fn recover(layout: &Layout, faults: &FaultSwitch) -> Result<(), StorageError> {
    // Never renamed into place, so never committed.
    remove_file(&layout.journal_tmp())?;
    let path = layout.journal();
    match fs::read_to_string(&path) {
        Ok(text) => {
            let journal = Journal::parse(&text).ok_or_else(|| {
                StorageError::Corrupt(format!(
                    "{} cannot be read; the store is left as it is",
                    path.display()
                ))
            })?;
            tracing::info!(
                "user storage: finishing a committed transaction ({} files)",
                journal.entries.len()
            );
            sync_dir(&layout.store())?;
            apply(layout, &journal, true, faults)?;
            finish(layout, &journal, faults)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(err("read", &path)(error)),
    }
    clear(&layout.staging());
    Ok(())
}

/// Removes everything inside `dir`. Leftovers only cost space and are tried again on the next
/// start, so a failure is a warning.
fn clear(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let removed = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove_dir_all(&path)
        } else {
            remove_file(&path).map(drop)
        };
        if let Err(error) = removed {
            tracing::warn!("user storage: could not clean up: {error}");
        }
    }
}

/// A transaction past its commit point.
pub(super) struct Committed {
    pub(super) journal: Journal,
    /// Whether the journal is known to be durable. Until it is, no file may be moved: a power cut
    /// could keep the moves and lose the journal.
    pub(super) durable: Result<(), StorageError>,
}

/// Checks every target, stages every written file under `storage/staging/<txn>`, makes them
/// durable, and writes the journal: the rename of `journal.tmp` to `journal` is the commit point.
/// `None` when the changes change nothing on disk.
///
/// An error is from before the commit point: the staging is removed and nothing is committed. A
/// fault leaves everything as it is, as a crash would.
pub(super) fn stage(
    layout: &Layout,
    txn: u64,
    changes: &Changes,
    faults: &FaultSwitch,
) -> Result<Option<Committed>, StorageError> {
    let entries = check(layout, changes)?;
    if entries.is_empty() {
        return Ok(None);
    }
    let dir = layout.staged_txn(txn);
    let staged = stage_files(layout, txn, changes).and_then(|()| faults.check(FaultPoint::Staged));
    match staged {
        Ok(()) => {}
        Err(error @ StorageError::Fault(_)) => return Err(error),
        Err(error) => {
            discard(&dir);
            return Err(error);
        }
    }

    let journal = Journal { txn, entries };
    let tmp = layout.journal_tmp();
    let written = remove_file(&tmp)
        .and_then(|_| write_synced(&tmp, journal.to_text().as_bytes()))
        .and_then(|()| faults.check(FaultPoint::JournalWritten))
        .and_then(|()| rename(&tmp, &layout.journal()));
    match written {
        Ok(()) => {}
        Err(error @ StorageError::Fault(_)) => return Err(error),
        Err(error) => {
            discard(&tmp);
            discard(&dir);
            return Err(error);
        }
    }
    let durable = sync_dir(&layout.store()).and_then(|()| faults.check(FaultPoint::Committed));
    Ok(Some(Committed { journal, durable }))
}

/// Step 1: every target must be absent or a regular file named exactly as its key, under
/// directories that are directories, and writable as far as the OS can tell. A delete of a file
/// that is not there is left out of the journal.
fn check(layout: &Layout, changes: &Changes) -> Result<Vec<Entry>, StorageError> {
    // Also here, for changes that reached the backend without a `Transaction`.
    if let Some(clash) = changes.clash() {
        return Err(clash);
    }
    let mut names: HashMap<PathBuf, Vec<String>> = HashMap::new();
    let mut entries = Vec::new();
    for (index, (key, bytes)) in changes.iter().enumerate() {
        let exists = check_target(layout, key, bytes.is_some(), &mut names)?;
        match bytes {
            Some(_) => entries.push(Entry::Write {
                index,
                key: key.clone(),
            }),
            None if exists => entries.push(Entry::Delete { key: key.clone() }),
            None => {}
        }
    }
    Ok(entries)
}

/// Whether the target exists. Walks the key from the root, segment by segment: each must be
/// named exactly on disk, never only up to case, and each directory a directory. `names` caches
/// each directory's entries.
fn check_target(
    layout: &Layout,
    key: &Key,
    write: bool,
    names: &mut HashMap<PathBuf, Vec<String>>,
) -> Result<bool, StorageError> {
    let target = layout.file(key);
    let segments: Vec<&str> = key.segments().collect();
    let mut parent = layout.root().to_path_buf();
    let mut relative = String::new();
    for (i, segment) in segments.iter().copied().enumerate() {
        let on_disk = |name: &str| {
            if relative.is_empty() {
                name.to_owned()
            } else {
                format!("{relative}/{name}")
            }
        };
        if !names.contains_key(&parent) {
            names.insert(parent.clone(), names_in(&parent)?);
        }
        let in_dir = &names[&parent];
        if let Some(other) = in_dir
            .iter()
            .find(|other| *other != segment && other.eq_ignore_ascii_case(segment))
        {
            return Err(StorageError::NameClash {
                key: key.clone(),
                on_disk: on_disk(other),
            });
        }
        if !in_dir.iter().any(|other| other == segment) {
            // A delete of nothing needs nothing written.
            if write {
                check_writable(&parent, &target, false)?;
            }
            return Ok(false);
        }
        let path = parent.join(segment);
        let here = on_disk(segment);
        let meta = fs::metadata(&path).map_err(err("check", &path))?;
        let clash = || StorageError::FileDirClash {
            key: key.clone(),
            at: here.clone(),
        };
        if i + 1 < segments.len() {
            if !meta.is_dir() {
                return Err(clash());
            }
            parent = path;
            relative = here;
            continue;
        }
        if meta.is_dir() {
            return Err(clash());
        }
        if !meta.is_file() {
            return Err(err("replace", &path)(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a regular file",
            )));
        }
        check_writable(&parent, &target, true)?;
        return Ok(true);
    }
    unreachable!("a key has at least one segment")
}

/// The names in a directory. Ones that are not UTF-8 never match a key, nor differ from one only
/// by ASCII case.
fn names_in(dir: &Path) -> Result<Vec<String>, StorageError> {
    let entries = fs::read_dir(dir).map_err(err("list", dir))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(err("list", dir))?;
        if let Ok(name) = entry.file_name().into_string() {
            names.push(name);
        }
    }
    Ok(names)
}

fn stage_files(layout: &Layout, txn: u64, changes: &Changes) -> Result<(), StorageError> {
    let dir = layout.staged_txn(txn);
    // A leftover from a run whose cleanup failed.
    remove_dir_all(&dir)?;
    fs::create_dir(&dir).map_err(err("create", &dir))?;
    // Every write is in the journal, under its index in `changes`.
    for (index, (_, bytes)) in changes.iter().enumerate() {
        if let Some(bytes) = bytes {
            write_synced(&layout.staged(txn, index), bytes)?;
        }
    }
    sync_dir(&dir)?;
    sync_dir(&layout.staging())
}

fn discard(path: &Path) {
    let removed = if is_dir(path) {
        remove_dir_all(path)
    } else {
        remove_file(path).map(drop)
    };
    if let Err(error) = removed {
        tracing::warn!("user storage: could not discard an uncommitted transaction: {error}");
    }
}

/// Moves the staged files over their targets, creating missing directories, and removes the
/// deleted ones. The caller holds the write lock for this part alone, and [`finish`] makes it
/// durable afterwards.
///
/// Safe to repeat from the top after a stop anywhere (`redo`): a staged file that is not there
/// any more has been moved in already, a file already removed is not there to remove, and a
/// directory already made is kept. In a first run every staged file must be there.
pub(super) fn apply(
    layout: &Layout,
    journal: &Journal,
    redo: bool,
    faults: &FaultSwitch,
) -> Result<(), StorageError> {
    for entry in &journal.entries {
        let target = layout.file(entry.key());
        match entry {
            Entry::Write { index, .. } => {
                let staged = layout.staged(journal.txn, *index);
                if !fs::symlink_metadata(&staged).is_ok_and(|meta| meta.is_file()) {
                    if redo {
                        continue;
                    }
                    return Err(StorageError::Corrupt(format!(
                        "{} went missing before it was moved in",
                        staged.display()
                    )));
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(err("create", parent))?;
                }
                rename(&staged, &target)?;
                faults.check(FaultPoint::Replaced)?;
            }
            Entry::Delete { .. } => {
                if remove_file(&target)? {
                    faults.check(FaultPoint::Removed)?;
                }
            }
        }
    }
    Ok(())
}

/// Makes the moves durable, removes the journal, and cleans up. Until the journal is removed, a
/// stop here is recovered by applying the journal again.
///
/// Flushes every directory from each target's up to the root: that covers each target's own
/// directory and every directory [`apply`] made with its parent, also in a recovery, which cannot
/// tell which ones the interrupted run made.
pub(super) fn finish(
    layout: &Layout,
    journal: &Journal,
    faults: &FaultSwitch,
) -> Result<(), StorageError> {
    let mut dirs = BTreeSet::from([layout.root().to_path_buf()]);
    for entry in &journal.entries {
        dirs.extend(entry.key().ancestors().map(|dir| layout.path(dir)));
    }
    for dir in &dirs {
        // One removed from outside has nothing left to flush.
        if fs::metadata(dir).is_ok_and(|meta| meta.is_dir()) {
            sync_dir(dir)?;
        }
    }
    let staged = layout.staged_txn(journal.txn);
    if is_dir(&staged) {
        sync_dir(&staged)?;
    }
    faults.check(FaultPoint::Applied)?;

    remove_file(&layout.journal())?;
    sync_dir(&layout.store())?;
    faults.check(FaultPoint::JournalRemoved)?;

    if let Err(error) = remove_dir_all(&staged) {
        tracing::warn!("user storage: could not clean up: {error}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn journal() -> Journal {
        Journal {
            txn: 7,
            entries: vec![
                Entry::Write {
                    index: 0,
                    key: Key::new("saves/save_001.zip").unwrap(),
                },
                Entry::Delete {
                    key: Key::new("difficulty/hard.ron").unwrap(),
                },
            ],
        }
    }

    #[test]
    fn journal_round_trips() {
        let journal = journal();
        assert_eq!(Journal::parse(&journal.to_text()), Some(journal));
    }

    #[test]
    fn a_cut_off_journal_does_not_parse() {
        let text = journal().to_text();
        for cut in 0..text.len() - 1 {
            assert_eq!(Journal::parse(&text[..cut]), None, "cut at {cut}");
        }
    }

    #[test]
    fn junk_after_the_end_does_not_parse() {
        let text = format!("{}junk\n", journal().to_text());
        assert_eq!(Journal::parse(&text), None);
    }

    #[test]
    fn a_target_outside_the_keys_does_not_parse() {
        for target in [
            "../x",
            "saves/../../x",
            "/etc/passwd",
            "C:/x",
            "saves\\..\\x",
            "storage/lock",
            "storage/staging/0/0",
        ] {
            for line in [format!("write 0 {target}"), format!("delete {target}")] {
                let text = format!("{HEADER}\ntxn 1\n{line}\n{END}\n");
                assert_eq!(Journal::parse(&text), None, "{line}");
            }
        }
    }

    #[test]
    fn the_old_journal_format_does_not_parse() {
        let text = "ename_storage journal 1\ntxn 0\nreplace 0 a\nend\n";
        assert_eq!(Journal::parse(text), None);
    }

    #[test]
    fn keys_are_paths_under_the_root() {
        let layout = Layout::new(PathBuf::from("root"));
        let key = Key::new("saves/old/save_001.zip").unwrap();
        assert_eq!(
            layout.file(&key),
            Path::new("root")
                .join("saves")
                .join("old")
                .join("save_001.zip")
        );
        assert_eq!(layout.dir(&KeyDir::root()), Path::new("root"));
        assert_eq!(
            layout.lock(),
            Path::new("root").join("storage").join("lock")
        );
    }
}
