//! The filesystem backend: each key a file at its path under the root, made atomic across files
//! by a write-ahead journal in `storage/`. Desktop only.

mod io;
mod journal;
#[cfg(test)]
mod tests;

use crate::{
    BoxedFuture, Changes, FaultPoint, FaultSwitch, FileEntry, Key, KeyDir, RESERVED_SEGMENT,
    ReadFn, StorageBackend, StorageError, SyncStatus,
};
use async_lock::{RwLock, RwLockReadGuard, RwLockWriteGuardArc};
use journal::{Layout, Opened};
use std::{
    any::Any,
    collections::HashSet,
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::JoinHandle,
};

/// Files at their keys' paths under one root, with the store's own files in `storage/`. The lock
/// keeps a second process, or a second handle in this one, off `storage/`; nothing keeps other
/// programs off the files. The store only touches the files a commit names, and never removes a
/// directory.
///
/// One worker thread per store opens it, recovers an interrupted commit, and then runs commits one
/// at a time in the order `commit` was called. A commit is queued when `commit` is called and runs
/// whatever happens to its future. Reads and listings run on `blocking`'s thread pool. No future
/// blocks the thread that polls it.
///
/// Replacing a file is a rename, so a replaced file loses its Unix mode, owner and extended
/// attributes.
///
/// Dropping the last handle waits for the queued commits, then releases the store.
///
/// Implements every [`FaultPoint`].
#[derive(Clone)]
pub struct FsStorage {
    handle: Arc<Handle>,
}

/// What the handles share; dropping it stops the worker.
struct Handle {
    shared: Arc<Shared>,
    jobs: Mutex<Option<mpsc::Sender<Job>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

/// What the worker and the readers share.
struct Shared {
    layout: Layout,
    /// Readers share it; the moves of a commit take it alone, so a reader in this process never
    /// sees a commit half applied, nor a file replaced while it reads it.
    store: Arc<RwLock<Store>>,
    status: Mutex<SyncStatus>,
    next_txn: AtomicU64,
    faults: FaultSwitch,
    /// Paths a listing already warned about, so it warns once per file and run.
    warned: Mutex<HashSet<PathBuf>>,
}

enum Store {
    /// Only ever seen under the write lock the worker holds while it opens the store.
    Opening,
    Open {
        _opened: Opened,
        /// A commit passed its commit point but was not applied (an io error, or a journal flush
        /// that failed). The next operation applies the journal again before it reads.
        pending: bool,
    },
    /// `Locked` is tried again by the next operation; anything else stays.
    Failed(StorageError),
}

enum Job {
    Commit {
        changes: Changes,
        reply: async_channel::Sender<Result<(), StorageError>>,
    },
    Idle {
        reply: async_channel::Sender<()>,
    },
}

impl FsStorage {
    pub const FAULT_POINTS: [FaultPoint; 7] = FaultPoint::ALL;

    /// Opens the store at `root`, creating it if needed.
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self::open_with_faults(root, FaultSwitch::default())
    }

    /// As [`FsStorage::open`], with a switch the conformance suite arms to stop a commit or the
    /// recovery when the store opens.
    pub fn open_with_faults(root: impl Into<PathBuf>, faults: FaultSwitch) -> Self {
        let store = Arc::new(RwLock::new(Store::Opening));
        // Taken here, so no reader gets in before the worker has opened the store.
        let opening = store.try_write_arc().expect("a new lock is free");
        let shared = Arc::new(Shared {
            layout: Layout::new(root.into()),
            store,
            status: Mutex::new(SyncStatus::Syncing),
            next_txn: AtomicU64::new(0),
            faults,
            warned: Mutex::default(),
        });
        let (jobs, queue) = mpsc::channel();
        let worker = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("user-storage".into())
                .spawn(move || run_worker(&shared, opening, &queue))
                .expect("could not start the user storage thread")
        };
        Self {
            handle: Arc::new(Handle {
                shared,
                jobs: Mutex::new(Some(jobs)),
                worker: Mutex::new(Some(worker)),
            }),
        }
    }

    pub fn root(&self) -> &Path {
        self.handle.shared.layout.root()
    }
}

/// Opens the store, then runs jobs in order until every handle is gone.
fn run_worker(
    shared: &Shared,
    mut opening: RwLockWriteGuardArc<Store>,
    queue: &mpsc::Receiver<Job>,
) {
    *opening = shared.open_store();
    drop(opening);
    for job in queue {
        match job {
            Job::Commit { changes, reply } => {
                // The caller may have dropped its future; the commit has run either way.
                let _ = reply.try_send(shared.commit(&changes));
            }
            Job::Idle { reply } => {
                let _ = reply.try_send(());
            }
        }
    }
}

impl Handle {
    /// Queues a job; false once the worker has stopped.
    fn send(&self, job: Job) -> bool {
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|jobs| jobs.send(job).is_ok())
    }
}

impl Drop for Handle {
    /// Closes the queue and waits for the worker to finish the commits in it, so the store is
    /// released when the last handle is gone. The worker never holds a handle, so this never runs
    /// on it.
    fn drop(&mut self) {
        drop(
            self.jobs
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        let worker = self
            .worker
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(worker) = worker
            && worker.join().is_err()
        {
            tracing::error!("user storage: the storage thread panicked");
        }
    }
}

impl Shared {
    fn set_status(&self, status: SyncStatus) {
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = status;
    }

    /// Opens the store and reports how that went. A fault in recovery stands for a crash: the
    /// store stays closed until it is opened again.
    fn open_store(&self) -> Store {
        match journal::open(&self.layout, &self.faults) {
            Ok(opened) => {
                self.set_status(SyncStatus::Synced);
                Store::Open {
                    _opened: opened,
                    pending: false,
                }
            }
            Err(error @ StorageError::Fault(_)) => self.dead(&error),
            Err(error) => {
                let root = self.layout.root().display();
                // A second game or editor on the same data directory is expected in
                // development; anything else is a real failure.
                if matches!(error, StorageError::Locked(_)) {
                    tracing::warn!("user storage at {root}: {error}");
                } else {
                    tracing::error!("user storage at {root}: {error}");
                }
                self.set_status(SyncStatus::Unavailable);
                Store::Failed(error)
            }
        }
    }

    /// The store after a fault: a dead process. Its lock is released with the open store, and
    /// every later call fails until the store is opened again.
    fn dead(&self, error: &StorageError) -> Store {
        self.set_status(SyncStatus::Unavailable);
        Store::Failed(StorageError::Unavailable(format!(
            "{error}; open the store again"
        )))
    }

    /// Waits for the store to open, opens it again if another process held it, and applies a
    /// pending commit; then holds it open for reading.
    fn open_for_reading(&self) -> Result<RwLockReadGuard<'_, Store>, StorageError> {
        loop {
            let store = self.store.read_blocking();
            let usable = match &*store {
                Store::Open { pending, .. } => !*pending,
                Store::Failed(StorageError::Locked(_)) => false,
                Store::Failed(error) => return Err(error.clone()),
                Store::Opening => {
                    return Err(StorageError::Unavailable("the store is not open".into()));
                }
            };
            if usable {
                return Ok(store);
            }
            drop(store);
            let mut store = self.store.write_blocking();
            if matches!(&*store, Store::Open { pending: true, .. }) {
                match journal::recover(&self.layout, &self.faults) {
                    Ok(()) => {
                        if let Store::Open { pending, .. } = &mut *store {
                            *pending = false;
                        }
                        self.set_status(SyncStatus::Synced);
                    }
                    Err(error @ StorageError::Fault(_)) => {
                        *store = self.dead(&error);
                        return Err(error);
                    }
                    Err(error) => return Err(error),
                }
            } else if matches!(&*store, Store::Failed(StorageError::Locked(_))) {
                *store = self.open_store();
                if let Store::Failed(error) = &*store {
                    return Err(error.clone());
                }
            }
        }
    }

    fn warn_once(&self, path: &Path) {
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        if warned.insert(path.to_path_buf()) {
            tracing::warn!(
                "user storage: ignoring {}, whose name is not a valid key",
                path.display()
            );
        }
    }

    fn list(&self, dir: &KeyDir) -> Result<Vec<FileEntry>, StorageError> {
        let _store = self.open_for_reading()?;
        let mut listing = Vec::new();
        for (path, meta) in self.entries(dir)? {
            if !meta.is_file() {
                continue;
            }
            let Some(key) = file_name(&path).and_then(|name| dir.file(name).ok()) else {
                self.warn_once(&path);
                continue;
            };
            listing.push(FileEntry {
                key,
                size: meta.len(),
            });
        }
        listing.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(listing)
    }

    fn list_directories(&self, dir: &KeyDir) -> Result<Vec<KeyDir>, StorageError> {
        let _store = self.open_for_reading()?;
        let mut listing = Vec::new();
        for (path, meta) in self.entries(dir)? {
            let name = file_name(&path);
            if !meta.is_dir() || (dir.is_root() && name == Some(RESERVED_SEGMENT)) {
                continue;
            }
            let Some(child) = name.and_then(|name| dir.dir(name).ok()) else {
                self.warn_once(&path);
                continue;
            };
            listing.push(child);
        }
        listing.sort();
        Ok(listing)
    }

    /// What lies directly in `dir`, links followed, but for names that start with a `.`; nothing
    /// for an absent directory.
    fn entries(&self, dir: &KeyDir) -> Result<Vec<(PathBuf, fs::Metadata)>, StorageError> {
        let path = self.layout.dir(dir);
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(error) if io::is_absent(&error) => return Ok(Vec::new()),
            Err(error) => return Err(io::err("list", &path)(error)),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry.map_err(io::err("list", &path))?;
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let kind = entry.file_type().map_err(io::err("list", &entry.path()))?;
            let meta = if kind.is_symlink() {
                fs::metadata(entry.path())
            } else {
                entry.metadata()
            };
            // Gone since the directory was read, or a link to nothing.
            let Ok(meta) = meta else {
                continue;
            };
            found.push((entry.path(), meta));
        }
        Ok(found)
    }

    fn read(&self, key: &Key, max_bytes: u64) -> Result<Option<Vec<u8>>, StorageError> {
        let _store = self.open_for_reading()?;
        let path = self.layout.file(key);
        let Some(file) = open_file(&path)? else {
            return Ok(None);
        };
        let size = file.metadata().map_err(io::err("read", &path))?.len();
        let too_large = |size| StorageError::TooLarge {
            key: key.clone(),
            size,
            max: max_bytes,
        };
        if size > max_bytes {
            return Err(too_large(size));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        // One byte past the cap, to catch a file that grew since its size was read.
        file.take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(io::err("read", &path))?;
        let read = bytes.len() as u64;
        if read > max_bytes {
            return Err(too_large(read.max(size)));
        }
        Ok(Some(bytes))
    }

    /// `reader` runs under the read lock, so no commit in this process moves the file meanwhile.
    fn read_with(
        &self,
        key: &Key,
        reader: ReadFn,
    ) -> Result<Option<Box<dyn Any + Send>>, StorageError> {
        let _store = self.open_for_reading()?;
        let path = self.layout.file(key);
        let Some(file) = open_file(&path)? else {
            return Ok(None);
        };
        Ok(Some(reader(&mut BufReader::new(file))))
    }

    /// Runs on the worker only, so commits never overlap.
    fn commit(&self, changes: &Changes) -> Result<(), StorageError> {
        let store = self.open_for_reading()?;
        if changes.is_empty() {
            return Ok(());
        }
        let txn = self.next_txn.fetch_add(1, Ordering::Relaxed);
        let staged = journal::stage(&self.layout, txn, changes, &self.faults);
        drop(store);
        let committed = match staged {
            Ok(Some(committed)) => committed,
            Ok(None) => return Ok(()),
            Err(error @ StorageError::Fault(_)) => return Err(self.die(error)),
            Err(error) => return Err(error),
        };
        // Committed from here on.
        if let Err(error) = committed.durable {
            return self.leave_pending(error);
        }
        {
            let mut store = self.store.write_blocking();
            if let Err(error) = journal::apply(&self.layout, &committed.journal, &self.faults) {
                // Under the same guard, so no reader gets in to see the commit half applied.
                return self.mark_pending(&mut store, error);
            }
        }
        // The flushes run outside the write lock, so readers do not wait for them; readers may
        // see the new files before they are durable. The next commit waits, being on this thread.
        match journal::finish(&self.layout, &committed.journal, &self.faults) {
            Ok(()) => Ok(()),
            Err(error) => self.leave_pending(error),
        }
    }

    /// Past the commit point. A fault stands for a crash. Any other error leaves the journal to be
    /// applied again, from a flush of `storage/`, before the next read; the commit is committed, so
    /// it reports `Ok`.
    fn leave_pending(&self, error: StorageError) -> Result<(), StorageError> {
        self.mark_pending(&mut self.store.write_blocking(), error)
    }

    /// [`Shared::leave_pending`] with the write lock already held.
    fn mark_pending(&self, store: &mut Store, error: StorageError) -> Result<(), StorageError> {
        if matches!(error, StorageError::Fault(_)) {
            *store = self.dead(&error);
            return Err(error);
        }
        tracing::warn!("user storage: committed, not yet applied; retrying on next use: {error}");
        if let Store::Open { pending, .. } = store {
            *pending = true;
        }
        self.set_status(SyncStatus::Syncing);
        Ok(())
    }

    fn die(&self, error: StorageError) -> StorageError {
        *self.store.write_blocking() = self.dead(&error);
        error
    }
}

/// The file at `path`, open for reading; `None` when there is none, or a directory is there.
fn open_file(path: &Path) -> Result<Option<File>, StorageError> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(None),
        Err(error) if io::is_absent(&error) => return Ok(None),
        Err(error) => return Err(io::err("read", path)(error)),
    }
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if io::is_absent(&error) => Ok(None),
        Err(error) => Err(io::err("read", path)(error)),
    }
}

fn stopped() -> StorageError {
    StorageError::Unavailable("the storage thread has stopped".into())
}

/// The last part of `path`, when it is UTF-8.
fn file_name(path: &Path) -> Option<&str> {
    path.file_name()?.to_str()
}

impl StorageBackend for FsStorage {
    fn status(&self) -> SyncStatus {
        *self
            .handle
            .shared
            .status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn ready(&self) -> BoxedFuture<Result<(), StorageError>> {
        let shared = self.handle.shared.clone();
        Box::pin(blocking::unblock(move || {
            shared.open_for_reading().map(|_| ())
        }))
    }

    fn list(&self, dir: KeyDir) -> BoxedFuture<Result<Vec<FileEntry>, StorageError>> {
        let shared = self.handle.shared.clone();
        Box::pin(blocking::unblock(move || shared.list(&dir)))
    }

    fn list_directories(&self, dir: KeyDir) -> BoxedFuture<Result<Vec<KeyDir>, StorageError>> {
        let shared = self.handle.shared.clone();
        Box::pin(blocking::unblock(move || shared.list_directories(&dir)))
    }

    fn read(&self, key: Key, max_bytes: u64) -> BoxedFuture<Result<Option<Vec<u8>>, StorageError>> {
        let shared = self.handle.shared.clone();
        Box::pin(blocking::unblock(move || shared.read(&key, max_bytes)))
    }

    fn read_with(
        &self,
        key: Key,
        reader: ReadFn,
    ) -> BoxedFuture<Result<Option<Box<dyn Any + Send>>, StorageError>> {
        let shared = self.handle.shared.clone();
        Box::pin(blocking::unblock(move || shared.read_with(&key, reader)))
    }

    fn commit(&self, changes: Changes) -> BoxedFuture<Result<(), StorageError>> {
        let (reply, result) = async_channel::bounded(1);
        let queued = self.handle.send(Job::Commit { changes, reply });
        Box::pin(async move {
            if !queued {
                return Err(stopped());
            }
            result.recv().await.unwrap_or_else(|_| Err(stopped()))
        })
    }

    fn idle(&self) -> BoxedFuture<()> {
        let (reply, done) = async_channel::bounded(1);
        let queued = self.handle.send(Job::Idle { reply });
        Box::pin(async move {
            if queued {
                // An error means the worker stopped, which is idle too.
                let _ = done.recv().await;
            }
        })
    }
}
