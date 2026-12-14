//! `ename_storage` -- user storage: saves, custom presets and other files a player's game writes.
//!
//! No game code reads or writes user files directly. It goes through [`UserStorage`], a handle to
//! one [`StorageBackend`] the app installs. A [`Key`] is a file's relative path
//! (`saves/save_001.zip`) and its value is the file's bytes; what a file holds is the caller's
//! business. Writes and deletes go in transactions that commit all or nothing, across files.
//! Every operation returns a future, so it works on wasm and never blocks a frame.
//!
//! Backends: [`FsStorage`] (desktop: each key a file at its path, a write-ahead journal in
//! `storage/` makes multi-file commits atomic), [`MemoryStorage`] (volatile, for the browser and
//! tests), and any a project writes itself. [`conformance`] checks a backend, including recovery
//! from a commit stopped at each [`FaultPoint`]. With the `bevy` feature, [`StoragePlugin`]
//! installs one.
//!
//! A leaf crate: no first-party dependencies. `ename_engine` adds the plugin with the persistent
//! data directory. See `docs/user-storage.md` and `docs/design/crate-layout.md`.

mod backend;
pub mod conformance;
mod fault;
#[cfg(not(target_arch = "wasm32"))]
mod fs;
mod key;
mod memory;
#[cfg(feature = "bevy")]
mod plugin;
mod storage;

pub use crate::{
    backend::{
        BoxedFuture, Changes, FileEntry, ReadFn, ReadSeek, StorageBackend, StorageError, SyncStatus,
    },
    fault::{FaultPoint, FaultSwitch},
    key::{
        InvalidName, Key, KeyDir, MAX_KEY_DEPTH, MAX_KEY_LEN, MAX_SEGMENT_LEN, NameError,
        RESERVED_SEGMENT,
    },
    memory::MemoryStorage,
    storage::{Transaction, UserStorage},
};

#[cfg(not(target_arch = "wasm32"))]
pub use crate::fs::FsStorage;
#[cfg(feature = "bevy")]
pub use crate::plugin::{StoragePlugin, StorageTask};
