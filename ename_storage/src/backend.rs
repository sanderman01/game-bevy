//! The trait a backend implements, and the values that cross it.

use crate::{FaultPoint, Key, KeyDir};
use std::{
    any::Any,
    collections::{BTreeMap, HashSet},
    fmt,
    future::Future,
    io,
    pin::Pin,
    sync::Arc,
};

/// A boxed future the caller can poll from a task. `Send` except on wasm, where there is one
/// thread and a browser backend's futures are not.
#[cfg(not(target_arch = "wasm32"))]
pub type BoxedFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// A boxed future the caller can poll from a task. `Send` except on wasm, where there is one
/// thread and a browser backend's futures are not.
#[cfg(target_arch = "wasm32")]
pub type BoxedFuture<T> = Pin<Box<dyn Future<Output = T> + 'static>>;

/// An open file a reader can seek in.
pub trait ReadSeek: io::Read + io::Seek {}

impl<T: io::Read + io::Seek + ?Sized> ReadSeek for T {}

/// The reader [`StorageBackend::read_with`] runs on an open file, type-erased so the trait stays
/// object-safe. [`crate::UserStorage::read_with`] builds it from a typed closure.
pub type ReadFn = Box<dyn FnOnce(&mut dyn ReadSeek) -> Box<dyn Any + Send> + Send>;

/// A store of files: the filesystem, memory, or a third-party backend.
///
/// A key is a file's relative path and its value is the file's bytes; what a file holds is the
/// caller's business. Consumers reach a backend as `dyn` through [`crate::UserStorage`], never by
/// its type. The backend owns any platform context, such as the signed-in Steam or console user;
/// no method carries a user.
///
/// Every method returns at once and does its work in the future, which never blocks the thread
/// that polls it. The futures are `'static`, so a caller can spawn them.
///
/// What a backend guarantees:
/// - A read sees one committed version of the file, and a listing one committed version of the
///   store.
/// - [`StorageBackend::commit`] applies all of its [`Changes`] or none of them, across files, also
///   when the process dies part way. `Ok` means the changes are committed and every read that
///   starts afterwards sees them.
/// - A path is never a file and a directory at once. A commit fails, changing nothing, with
///   [`StorageError::FileDirClash`] when a target is a directory or a parent of a target is a
///   file. A directory, once made for a file, stays when its files are deleted.
/// - Commits apply in the order `commit` was called.
/// - A commit runs once `commit` is called, whether or not its future is polled or kept;
///   [`StorageBackend::idle`] waits for it.
/// - [`StorageBackend::ready`] resolves once the backend has done what it can to be in sync;
///   [`StorageBackend::status`] then says how that went. Operations called earlier wait for it.
///
/// `ename_storage::conformance` checks these for any backend.
///
/// The trait is `Send + Sync` on wasm too, because the handle is a Bevy resource. A browser
/// backend whose JS handles are `!Send` keeps them in a `thread_local!` on the one thread wasm
/// has, and is itself a `Send + Sync` shell that reaches them from its futures, which need not be
/// `Send` there (see [`BoxedFuture`]).
pub trait StorageBackend: Send + Sync + 'static {
    fn status(&self) -> SyncStatus;

    fn ready(&self) -> BoxedFuture<Result<(), StorageError>>;

    /// The files directly in `dir`, ordered by key, each with its size. No subdirectories and no
    /// contents; an absent directory lists empty. Never opens a file.
    fn list(&self, dir: KeyDir) -> BoxedFuture<Result<Vec<FileEntry>, StorageError>>;

    /// The directories directly in `dir`, in order; an absent directory lists empty. One whose
    /// files were all deleted may be listed too. Never the store's own
    /// [`crate::RESERVED_SEGMENT`].
    fn list_directories(&self, dir: KeyDir) -> BoxedFuture<Result<Vec<KeyDir>, StorageError>>;

    /// The file's bytes; `None` when it does not exist. [`StorageError::TooLarge`] when it holds
    /// more than `max_bytes`, found without reading past `max_bytes`, also for a file that grows
    /// while it is read.
    fn read(&self, key: Key, max_bytes: u64) -> BoxedFuture<Result<Option<Vec<u8>>, StorageError>>;

    /// Runs `reader` on the open file and returns what it returned; `None`, without running it,
    /// when the file does not exist. Every byte `reader` reads is from one version of the file,
    /// even when a commit is called while it runs. `reader` should be quick: a commit may wait for
    /// it. It must never wait on the store, such as on a read or a commit's future, which may
    /// wait behind that commit: a deadlock. A backend may run it on another thread, or inline
    /// before returning the future, as the in-memory backend does.
    fn read_with(
        &self,
        key: Key,
        reader: ReadFn,
    ) -> BoxedFuture<Result<Option<Box<dyn Any + Send>>, StorageError>>;

    /// Applies all of `changes` or none of them, after every commit called before it. Starts at
    /// once; the future only reports the outcome.
    fn commit(&self, changes: Changes) -> BoxedFuture<Result<(), StorageError>>;

    /// Resolves once every commit called before it has finished, for an app about to exit.
    fn idle(&self) -> BoxedFuture<()>;
}

/// Where a backend stands with the place it keeps files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyncStatus {
    /// Starting up, recovering, or reconciling with a remote. Operations wait.
    Syncing,
    /// Durable and in sync.
    Synced,
    /// Working from a local copy; the remote cannot be reached.
    Offline,
    /// The local and remote copies disagree and the backend cannot settle it alone.
    Conflict,
    /// Works, but nothing outlives the process: the in-memory backend.
    Volatile,
    /// Cannot be used: another process holds the store, or it could not be opened or recovered.
    /// [`StorageBackend::ready`] says why.
    Unavailable,
}

impl fmt::Display for SyncStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Syncing => "syncing",
            Self::Synced => "synced",
            Self::Offline => "offline",
            Self::Conflict => "conflict",
            Self::Volatile => "volatile",
            Self::Unavailable => "unavailable",
        })
    }
}

/// Why a storage operation failed.
#[derive(Clone, Debug, thiserror::Error)]
pub enum StorageError {
    /// Another process, or another open handle in this one, is using the store. The message says
    /// which.
    #[error("the store is in use: {0}")]
    Locked(String),
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: Arc<io::Error>,
    },
    /// The store holds something the backend cannot read. It leaves it untouched.
    #[error("the store is damaged: {0}")]
    Corrupt(String),
    #[error("the store is unavailable: {0}")]
    Unavailable(String),
    /// A commit stopped at an armed fault point, as if the process had died there.
    #[error("stopped at fault point {0}")]
    Fault(FaultPoint),
    /// The file holds more than the read allowed.
    #[error("{key} holds {size} bytes, more than the {max} allowed")]
    TooLarge { key: Key, size: u64, max: u64 },
    /// A commit would write or delete `key`, but a file or directory on its path is named
    /// differently only by case: `on_disk`, relative to the root (`Saves` for `saves/a.zip`).
    /// Nothing is committed.
    #[error("{key} clashes with {on_disk}, which differs only by case")]
    NameClash { key: Key, on_disk: String },
    /// A commit would make `at` a file and a directory at once: `key` is a directory, a parent of
    /// it is a file, or the same commit also names a file under it. Nothing is committed.
    #[error("{key} cannot be written: {at} would be both a file and a directory")]
    FileDirClash { key: Key, at: String },
}

impl StorageError {
    pub fn io(context: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source: Arc::new(source),
        }
    }

    /// The disk, or the user's quota, is full: something the player can fix by freeing space. A
    /// backend reports a full store as an [`StorageError::Io`] of kind `StorageFull` or
    /// `QuotaExceeded`.
    pub fn is_storage_full(&self) -> bool {
        let Self::Io { source, .. } = self else {
            return false;
        };
        matches!(
            source.kind(),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
        )
    }
}

/// One file of a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub key: Key,
    /// In bytes.
    pub size: u64,
}

/// What a transaction writes (`Some`) and deletes (`None`), per file, in key order. Built by
/// [`crate::Transaction`], which never lets one target be a parent directory of another; a
/// backend reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    files: BTreeMap<Key, Option<Vec<u8>>>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Each target: the new bytes, or `None` to delete it.
    pub fn iter(&self) -> impl Iterator<Item = (&Key, Option<&[u8]>)> {
        self.files
            .iter()
            .map(|(key, bytes)| (key, bytes.as_deref()))
    }

    pub(crate) fn write(&mut self, key: &Key, bytes: Vec<u8>) {
        self.files.insert(key.clone(), Some(bytes));
    }

    pub(crate) fn delete(&mut self, key: &Key) {
        self.files.insert(key.clone(), None);
    }

    /// The first target that sits under another target, which would have to be a directory.
    pub(crate) fn clash(&self) -> Option<StorageError> {
        let targets: HashSet<&str> = self.files.keys().map(Key::as_str).collect();
        self.files.keys().find_map(|key| {
            key.ancestors()
                .find(|dir| targets.contains(dir))
                .map(|dir| StorageError::FileDirClash {
                    key: key.clone(),
                    at: dir.to_owned(),
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_disk_is_storage_full() {
        let full = StorageError::io("write", io::Error::from(io::ErrorKind::StorageFull));
        assert!(full.is_storage_full());
        let quota = StorageError::io("write", io::Error::from(io::ErrorKind::QuotaExceeded));
        assert!(quota.is_storage_full());
        let other = StorageError::io("write", io::Error::from(io::ErrorKind::NotFound));
        assert!(!other.is_storage_full());
        assert!(!StorageError::Corrupt("x".into()).is_storage_full());
    }

    #[test]
    fn a_target_under_another_clashes() {
        let key = |key: &str| Key::new(key).unwrap();
        let mut changes = Changes::default();
        changes.write(&key("a/b.txt"), Vec::new());
        changes.write(&key("a-b"), Vec::new());
        assert!(changes.clash().is_none());
        changes.delete(&key("a"));
        let Some(StorageError::FileDirClash { key: clashing, at }) = changes.clash() else {
            panic!("a and a/b.txt clash");
        };
        assert_eq!((clashing.as_str(), at.as_str()), ("a/b.txt", "a"));
    }
}
