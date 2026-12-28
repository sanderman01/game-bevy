//! The handle consumers hold, and the transaction they write through.

use crate::{
    BoxedFuture, Changes, FileEntry, Key, KeyDir, ReadSeek, StorageBackend, StorageError,
    SyncStatus,
};
use std::{any::Any, fmt, future, sync::Arc};

/// The app's user storage: a cheap, cloneable handle to whichever backend the app installed.
/// With the `bevy` feature it is the resource [`crate::StoragePlugin`] inserts.
///
/// Every method returns a `'static` future; poll it from a task ([`crate::StorageTask`] in a Bevy
/// app), never by blocking a frame.
#[derive(Clone)]
#[cfg_attr(feature = "bevy", derive(bevy::prelude::Resource))]
pub struct UserStorage(Arc<dyn StorageBackend>);

impl UserStorage {
    pub fn new(backend: impl StorageBackend) -> Self {
        Self(Arc::new(backend))
    }

    pub fn from_arc(backend: Arc<dyn StorageBackend>) -> Self {
        Self(backend)
    }

    pub fn backend(&self) -> &dyn StorageBackend {
        &*self.0
    }

    pub fn status(&self) -> SyncStatus {
        self.0.status()
    }

    /// Resolves once the backend has done what it can to be in sync; [`UserStorage::status`] then
    /// says how that went. A save list or "continue" waits on it.
    pub fn ready(&self) -> BoxedFuture<Result<(), StorageError>> {
        self.0.ready()
    }

    /// Resolves once every commit called before it has finished. [`crate::StoragePlugin`] waits
    /// for it when the app exits.
    pub fn idle(&self) -> BoxedFuture<()> {
        self.0.idle()
    }

    /// The files directly in `dir`, ordered by key, each with its size. Also the existence check:
    /// a file is there when it is listed.
    pub fn list(&self, dir: &KeyDir) -> BoxedFuture<Result<Vec<FileEntry>, StorageError>> {
        self.0.list(dir.clone())
    }

    /// The directories directly in `dir`, in order. One whose files were all deleted may be
    /// listed too: [`UserStorage::list`] says what it holds.
    pub fn list_directories(&self, dir: &KeyDir) -> BoxedFuture<Result<Vec<KeyDir>, StorageError>> {
        self.0.list_directories(dir.clone())
    }

    /// The whole file; `None` when it does not exist, [`StorageError::TooLarge`] when it holds
    /// more than `max_bytes`.
    pub fn read(
        &self,
        key: &Key,
        max_bytes: u64,
    ) -> BoxedFuture<Result<Option<Vec<u8>>, StorageError>> {
        self.0.read(key.clone(), max_bytes)
    }

    /// Runs `reader` on the open file, for a caller that needs only part of it (an archive's
    /// index), and returns its result; `None` when the file does not exist. Everything `reader`
    /// reads is from one version of the file. Keep it short: a commit may wait for it. Never wait
    /// on the store inside it (a read, or a commit's future), which deadlocks behind a queued
    /// commit; a commit may be called and its future dropped.
    pub fn read_with<T: Send + 'static>(
        &self,
        key: &Key,
        reader: impl FnOnce(&mut dyn ReadSeek) -> T + Send + 'static,
    ) -> BoxedFuture<Result<Option<T>, StorageError>> {
        let read = self.0.read_with(
            key.clone(),
            Box::new(move |file| Box::new(reader(file)) as Box<dyn Any + Send>),
        );
        Box::pin(async move {
            Ok(read.await?.map(|value| {
                *value
                    .downcast::<T>()
                    .expect("a backend returns what the reader returned")
            }))
        })
    }

    /// Starts a transaction. Nothing reaches the backend until [`Transaction::commit`]; dropping
    /// it uncommitted discards it.
    pub fn begin(&self) -> Transaction {
        Transaction {
            storage: self.clone(),
            changes: Changes::default(),
        }
    }
}

impl fmt::Debug for UserStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserStorage")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

/// File writes and deletes, committed all or nothing. Later calls win over earlier ones for the
/// same key.
#[must_use = "a transaction does nothing until it is committed"]
pub struct Transaction {
    storage: UserStorage,
    changes: Changes,
}

impl Transaction {
    /// Writes the whole file, replacing it if it exists.
    pub fn write(&mut self, key: &Key, bytes: impl Into<Vec<u8>>) -> &mut Self {
        self.changes.write(key, bytes.into());
        self
    }

    /// Deletes the file; one that does not exist is fine.
    pub fn delete(&mut self, key: &Key) -> &mut Self {
        self.changes.delete(key);
        self
    }

    pub fn changes(&self) -> &Changes {
        &self.changes
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Commits after every transaction committed before it. The commit starts now and runs even if
    /// the returned future is dropped; the future only reports the outcome.
    ///
    /// `Ok` once every change is committed. On an error none is, except for a
    /// [`StorageError::Fault`] past the commit point, which stands for a crash: the store then
    /// recovers to the new state when it is opened again. A transaction that names both a file
    /// and a path under it (`a` and `a/b`) fails with [`StorageError::FileDirClash`] at once.
    pub fn commit(self) -> BoxedFuture<Result<(), StorageError>> {
        if let Some(clash) = self.changes.clash() {
            return Box::pin(future::ready(Err(clash)));
        }
        self.storage.0.commit(self.changes)
    }
}

impl fmt::Debug for Transaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transaction")
            .field("changes", &self.changes)
            .finish_non_exhaustive()
    }
}
