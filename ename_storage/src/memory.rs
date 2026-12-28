//! The in-memory backend, for targets with no persistent directory (the browser today) and for
//! tests. Nothing outlives the process, and it says so: its status is always `Volatile`.

use crate::{
    BoxedFuture, Changes, FaultPoint, FaultSwitch, FileEntry, Key, KeyDir, ReadFn, StorageBackend,
    StorageError, SyncStatus,
};
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    future,
    io::Cursor,
    sync::{Arc, PoisonError, RwLock},
};

/// Files in a map behind one lock, so every read and listing sees whole commits. Each operation
/// completes before its future is returned, so commits apply in call order and `idle` has nothing
/// to wait for.
///
/// It keeps the directories its files were written in, as the filesystem does, so a path that
/// held a file's directory stays a directory after the file is deleted.
///
/// Implements [`FaultPoint::Staged`], the only point its commit has.
#[derive(Clone, Default)]
pub struct MemoryStorage {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    store: RwLock<Store>,
    faults: FaultSwitch,
}

#[derive(Default)]
struct Store {
    /// Shared, so a reader keeps its version while a commit replaces it.
    files: BTreeMap<Key, Arc<[u8]>>,
    dirs: BTreeSet<String>,
}

impl Store {
    /// The rule the filesystem enforces: no target is a directory, and no parent of one a file.
    fn check(&self, key: &Key) -> Result<(), StorageError> {
        let clash = |at: &str| StorageError::FileDirClash {
            key: key.clone(),
            at: at.to_owned(),
        };
        if self.dirs.contains(key.as_str()) {
            return Err(clash(key.as_str()));
        }
        for dir in key.ancestors() {
            if Key::new(dir).is_ok_and(|dir| self.files.contains_key(&dir)) {
                return Err(clash(dir));
            }
        }
        Ok(())
    }
}

impl MemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_faults(faults: FaultSwitch) -> Self {
        Self {
            inner: Arc::new(Inner {
                store: RwLock::default(),
                faults,
            }),
        }
    }

    pub const FAULT_POINTS: [FaultPoint; 1] = [FaultPoint::Staged];

    fn commit_now(&self, changes: &Changes) -> Result<(), StorageError> {
        let mut store = self
            .inner
            .store
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        // Also here, for changes that reached the backend without a `Transaction`.
        if let Some(clash) = changes.clash() {
            return Err(clash);
        }
        for (key, _) in changes.iter() {
            store.check(key)?;
        }
        self.inner.faults.check(FaultPoint::Staged)?;
        for (key, bytes) in changes.iter() {
            match bytes {
                Some(bytes) => {
                    store.dirs.extend(key.ancestors().map(str::to_owned));
                    store.files.insert(key.clone(), bytes.into());
                }
                None => {
                    store.files.remove(key);
                }
            }
        }
        Ok(())
    }

    fn file(&self, key: &Key) -> Option<Arc<[u8]>> {
        self.inner
            .store
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .files
            .get(key)
            .cloned()
    }
}

impl StorageBackend for MemoryStorage {
    fn status(&self) -> SyncStatus {
        SyncStatus::Volatile
    }

    fn ready(&self) -> BoxedFuture<Result<(), StorageError>> {
        Box::pin(future::ready(Ok::<_, StorageError>(())))
    }

    fn list(&self, dir: KeyDir) -> BoxedFuture<Result<Vec<FileEntry>, StorageError>> {
        let store = self
            .inner
            .store
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let listing: Vec<FileEntry> = store
            .files
            .iter()
            .filter(|(key, _)| key.dir() == dir)
            .map(|(key, bytes)| FileEntry {
                key: key.clone(),
                size: bytes.len() as u64,
            })
            .collect();
        Box::pin(future::ready(Ok::<_, StorageError>(listing)))
    }

    fn list_directories(&self, dir: KeyDir) -> BoxedFuture<Result<Vec<KeyDir>, StorageError>> {
        let store = self
            .inner
            .store
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let listing: Vec<KeyDir> = store
            .dirs
            .iter()
            .filter(|path| path.rsplit_once('/').map_or("", |(parent, _)| parent) == dir.as_str())
            .filter_map(|path| KeyDir::new(path.as_str()).ok())
            .collect();
        Box::pin(future::ready(Ok::<_, StorageError>(listing)))
    }

    fn read(&self, key: Key, max_bytes: u64) -> BoxedFuture<Result<Option<Vec<u8>>, StorageError>> {
        let result = match self.file(&key) {
            Some(bytes) if bytes.len() as u64 > max_bytes => Err(StorageError::TooLarge {
                key,
                size: bytes.len() as u64,
                max: max_bytes,
            }),
            file => Ok(file.map(|bytes| bytes.to_vec())),
        };
        Box::pin(future::ready(result))
    }

    fn read_with(
        &self,
        key: Key,
        reader: ReadFn,
    ) -> BoxedFuture<Result<Option<Box<dyn Any + Send>>, StorageError>> {
        // Runs outside the lock, on this version, so a reader that commits does not deadlock.
        let output = self
            .file(&key)
            .map(|bytes| reader(&mut Cursor::new(&bytes[..])));
        Box::pin(future::ready(Ok::<_, StorageError>(output)))
    }

    fn commit(&self, changes: Changes) -> BoxedFuture<Result<(), StorageError>> {
        Box::pin(future::ready(self.commit_now(&changes)))
    }

    fn idle(&self) -> BoxedFuture<()> {
        Box::pin(future::ready(()))
    }
}
