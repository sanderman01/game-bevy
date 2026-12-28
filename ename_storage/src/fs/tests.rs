use super::*;
use crate::UserStorage;
use futures_lite::future::block_on;
use std::collections::BTreeSet;

fn key(key: &str) -> Key {
    Key::new(key).unwrap()
}

fn open(root: &Path) -> UserStorage {
    let storage = UserStorage::new(FsStorage::open(root));
    block_on(storage.ready()).unwrap();
    storage
}

fn write(storage: &UserStorage, name: &str, bytes: &[u8]) -> Result<(), StorageError> {
    let mut txn = storage.begin();
    txn.write(&key(name), bytes);
    block_on(txn.commit())
}

fn read(storage: &UserStorage, name: &str) -> Result<Option<Vec<u8>>, StorageError> {
    block_on(storage.read(&key(name), 1 << 20))
}

/// Every path under `root`, relative, with `/` between components.
fn tree(root: &Path) -> BTreeSet<String> {
    fn walk(root: &Path, dir: &Path, paths: &mut BTreeSet<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap();
            let parts: Vec<_> = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            paths.insert(parts.join("/"));
            if path.is_dir() {
                walk(root, &path, paths);
            }
        }
    }
    let mut paths = BTreeSet::new();
    walk(root, root, &mut paths);
    paths
}

fn set(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|path| (*path).to_owned()).collect()
}

/// Makes writing `file` fail from outside until dropped: on Unix its directory is read-only, on
/// Windows the file is held open without `FILE_SHARE_DELETE`. `None` where that does not block
/// (running as root).
struct Blocker {
    #[cfg(unix)]
    dir: PathBuf,
    #[cfg(windows)]
    _file: File,
}

impl Blocker {
    #[cfg(unix)]
    fn new(file: &Path) -> Option<Self> {
        use std::os::unix::fs::PermissionsExt;
        let dir = file.parent().unwrap().to_path_buf();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let blocker = Self { dir };
        let probe = blocker.dir.join("probe");
        if File::create(&probe).is_ok() {
            fs::remove_file(probe).unwrap();
            return None;
        }
        Some(blocker)
    }

    #[cfg(windows)]
    fn new(file: &Path) -> Option<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(file)
            .unwrap();
        Some(Self { _file: file })
    }
}

#[cfg(unix)]
impl Drop for Blocker {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn files_are_at_their_keys_paths_and_nothing_else_is_made() {
    let root = tempfile::tempdir().unwrap();
    let storage = open(root.path());
    let mut txn = storage.begin();
    txn.write(&key("saves/save_001.zip"), b"zip".as_slice())
        .write(&key("settings/input.toml"), b"toml".as_slice())
        .write(&key("top.txt"), b"top".as_slice());
    block_on(txn.commit()).unwrap();
    assert_eq!(
        fs::read(root.path().join("saves").join("save_001.zip")).unwrap(),
        b"zip"
    );
    assert_eq!(
        tree(root.path()),
        set(&[
            "saves",
            "saves/save_001.zip",
            "settings",
            "settings/input.toml",
            "storage",
            "storage/lock",
            "storage/staging",
            "top.txt",
        ])
    );
    let mut txn = storage.begin();
    txn.delete(&key("saves/save_001.zip"))
        .delete(&key("missing/file"));
    block_on(txn.commit()).unwrap();
    assert!(
        !tree(root.path()).contains("saves/save_001.zip"),
        "deleted, its directory kept"
    );
    assert!(tree(root.path()).contains("saves"));
    assert!(!tree(root.path()).contains("missing"));
}

#[test]
fn a_second_handle_is_locked_out_until_the_first_is_dropped() {
    let root = tempfile::tempdir().unwrap();
    let first = open(root.path());
    write(&first, "a", b"1").unwrap();
    assert!(root.path().join("storage").join("lock").is_file());
    // The same directory by another spelling is the same store.
    let second = UserStorage::new(FsStorage::open(root.path().join(".")));
    let locked = block_on(second.ready()).unwrap_err();
    assert!(matches!(locked, StorageError::Locked(_)), "{locked}");
    assert!(locked.to_string().contains("this process"), "{locked}");
    assert_eq!(second.status(), SyncStatus::Unavailable);
    assert!(block_on(second.list(&KeyDir::root())).is_err());

    // Once the first is gone, the second opens on its next call.
    drop(first);
    assert_eq!(read(&second, "a").unwrap(), Some(b"1".to_vec()));
    assert_eq!(second.status(), SyncStatus::Synced);
}

#[test]
fn foreign_files_and_directories_are_never_changed() {
    let root = tempfile::tempdir().unwrap();
    let foreign = [
        "load_order.toml",
        "saves/steam_autocloud.vdf",
        "other/dir/x",
        "Saves Backup/save_001.zip",
    ];
    for path in foreign {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, path.to_string_lossy().as_bytes()).unwrap();
    }
    fs::create_dir_all(root.path().join("empty")).unwrap();
    let before = tree(root.path());

    let storage = open(root.path());
    write(&storage, "saves/save_001.zip", b"1").unwrap();
    let mut txn = storage.begin();
    txn.write(&key("saves/save_002.zip"), b"2".as_slice())
        .delete(&key("saves/save_001.zip"))
        .write(&key("other/new"), b"n".as_slice());
    block_on(txn.commit()).unwrap();
    drop(storage);
    drop(open(root.path()));

    let after = tree(root.path());
    assert!(before.is_subset(&after), "{before:?} in {after:?}");
    let added: BTreeSet<_> = after.difference(&before).cloned().collect();
    assert_eq!(
        added,
        set(&[
            "other/new",
            "saves/save_002.zip",
            "storage",
            "storage/lock",
            "storage/staging",
        ])
    );
    for path in foreign {
        let path = root.path().join(path);
        assert_eq!(fs::read(&path).unwrap(), path.to_string_lossy().as_bytes());
    }
}

#[test]
fn listing_skips_dotfiles_silently_and_warns_once_about_other_names() {
    let root = tempfile::tempdir().unwrap();
    let backend = FsStorage::open(root.path());
    let storage = UserStorage::new(backend.clone());
    block_on(storage.ready()).unwrap();
    write(&storage, "saves/a.zip", b"a").unwrap();
    let saves = root.path().join("saves");
    let mut invalid = vec!["Desktop.ini", "Save 1.zip", "STRAY"];
    // Windows opens the device instead.
    if cfg!(not(windows)) {
        invalid.push("nul.zip");
    }
    for name in invalid.iter().chain(&[".DS_Store"]) {
        if *name != "STRAY" {
            fs::write(saves.join(name), b"").unwrap();
        }
    }
    fs::create_dir(saves.join("sub")).unwrap();
    fs::write(root.path().join("STRAY"), b"").unwrap();

    for _ in 0..2 {
        let listing = block_on(storage.list(&KeyDir::new("saves").unwrap())).unwrap();
        assert_eq!(listing.len(), 1);
        assert_eq!(listing[0].key, key("saves/a.zip"));
        let root_listing = block_on(storage.list(&KeyDir::root())).unwrap();
        assert!(root_listing.is_empty(), "{root_listing:?}");
    }
    let warned = backend
        .handle
        .shared
        .warned
        .lock()
        .unwrap()
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        warned,
        set(&invalid),
        "one warning per file, none for dotfiles, directories or the store's own"
    );
}

#[test]
fn directories_made_by_others_are_listed_when_their_names_are_valid() {
    let root = tempfile::tempdir().unwrap();
    let backend = FsStorage::open(root.path());
    let storage = UserStorage::new(backend.clone());
    block_on(storage.ready()).unwrap();
    let saves = root.path().join("saves");
    for name in ["copied", "storage", "Old Saves", ".trash"] {
        fs::create_dir_all(saves.join(name)).unwrap();
    }

    let saves = KeyDir::new("saves").unwrap();
    for _ in 0..2 {
        assert_eq!(
            block_on(storage.list_directories(&saves)).unwrap(),
            [
                KeyDir::new("saves/copied").unwrap(),
                KeyDir::new("saves/storage").unwrap()
            ]
        );
    }
    assert_eq!(
        block_on(storage.list_directories(&KeyDir::root())).unwrap(),
        [saves],
        "not the store's own"
    );
    let warned = backend.handle.shared.warned.lock().unwrap().len();
    assert_eq!(warned, 1, "once, for the invalid name");
}

#[test]
fn a_dropped_commit_future_still_commits_before_the_store_closes() {
    let root = tempfile::tempdir().unwrap();
    {
        let storage = open(root.path());
        for n in 0..5u8 {
            let mut txn = storage.begin();
            txn.write(&key("a"), vec![n]);
            drop(txn.commit());
        }
        // Dropping the last handle waits for the queued commits.
    }
    let storage = open(root.path());
    assert_eq!(read(&storage, "a").unwrap(), Some(vec![4]));
}

/// A commit whose journal flush or moves failed is committed but pending: it is applied again
/// before the next read, and the next commit lands after it.
#[test]
fn a_commit_that_could_not_be_applied_is_applied_before_the_next_read() {
    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("storage").join("journal");
    let faults = FaultSwitch::default();
    let storage = UserStorage::new(FsStorage::open_with_faults(root.path(), faults.clone()));
    block_on(storage.ready()).unwrap();
    write(&storage, "a", b"1").unwrap();

    faults.arm_io_error(FaultPoint::Committed, 0);
    write(&storage, "a", b"2").unwrap();
    assert!(!faults.is_armed());
    assert_eq!(storage.status(), SyncStatus::Syncing);
    assert!(journal.exists(), "not applied yet");
    assert_eq!(read(&storage, "a").unwrap(), Some(b"2".to_vec()));
    assert_eq!(storage.status(), SyncStatus::Synced);
    assert!(!journal.exists());

    // Failing half way through the moves: the next commit applies the rest first.
    faults.arm_io_error(FaultPoint::Replaced, 0);
    write(&storage, "a", b"3").unwrap();
    write(&storage, "a", b"4").unwrap();
    assert_eq!(read(&storage, "a").unwrap(), Some(b"4".to_vec()));
}

/// A file something outside holds after the commit point keeps the commit pending: reads fail,
/// naming the file, until it can be moved in.
#[test]
fn a_target_blocked_after_the_commit_point_stays_pending_with_a_named_error() {
    let root = tempfile::tempdir().unwrap();
    let faults = FaultSwitch::default();
    let storage = UserStorage::new(FsStorage::open_with_faults(root.path(), faults.clone()));
    block_on(storage.ready()).unwrap();
    write(&storage, "saves/a.zip", b"1").unwrap();
    let target = root.path().join("saves").join("a.zip");

    // Stops the commit after its commit point, before it moves anything.
    faults.arm_io_error(FaultPoint::Committed, 0);
    write(&storage, "saves/a.zip", b"2").unwrap();
    let Some(blocker) = Blocker::new(&target) else {
        return;
    };
    let error = read(&storage, "saves/a.zip").unwrap_err();
    assert!(
        error.to_string().contains(&target.display().to_string()),
        "names the file: {error}"
    );
    assert_eq!(storage.status(), SyncStatus::Syncing);
    assert!(read(&storage, "saves/a.zip").is_err(), "still pending");
    drop(blocker);
    assert_eq!(read(&storage, "saves/a.zip").unwrap(), Some(b"2".to_vec()));
    assert_eq!(storage.status(), SyncStatus::Synced);
}

/// A target the OS says cannot be written is refused before the commit point, naming it, and
/// nothing is committed.
#[test]
fn a_blocked_target_is_refused_before_the_commit_point() {
    let root = tempfile::tempdir().unwrap();
    let storage = open(root.path());
    write(&storage, "saves/a.zip", b"1").unwrap();
    let target = root.path().join("saves").join("a.zip");
    let Some(blocker) = Blocker::new(&target) else {
        return;
    };
    let mut txn = storage.begin();
    txn.write(&key("other.txt"), b"x".as_slice())
        .write(&key("saves/a.zip"), b"2".as_slice());
    let error = block_on(txn.commit()).unwrap_err();
    assert!(matches!(error, StorageError::Io { .. }), "{error}");
    let named = target.display().to_string();
    assert!(error.to_string().contains(&named), "names {named}: {error}");
    drop(blocker);
    assert_eq!(read(&storage, "saves/a.zip").unwrap(), Some(b"1".to_vec()));
    assert_eq!(read(&storage, "other.txt").unwrap(), None);
    let store = root.path().join("storage");
    assert!(!store.join("journal").exists());
    assert_eq!(fs::read_dir(store.join("staging")).unwrap().count(), 0);
    assert_eq!(storage.status(), SyncStatus::Synced);
}

/// On Windows a read-only file; on Unix a read-only directory, which is what stops a rename there.
#[test]
fn a_read_only_target_is_refused_before_the_commit_point() {
    let root = tempfile::tempdir().unwrap();
    let storage = open(root.path());
    write(&storage, "saves/a.zip", b"1").unwrap();
    let target = root.path().join("saves").join("a.zip");
    let read_only = if cfg!(windows) {
        target.clone()
    } else {
        target.parent().unwrap().to_path_buf()
    };
    let original = fs::metadata(&read_only).unwrap().permissions();
    let mut permissions = original.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&read_only, permissions).unwrap();
    let refused = write(&storage, "saves/a.zip", b"2");
    fs::set_permissions(&read_only, original).unwrap();
    // Root writes anyway on Unix.
    if fs::read(&target).unwrap() == b"2" {
        return;
    }
    assert!(
        matches!(refused, Err(StorageError::Io { .. })),
        "{refused:?}"
    );
    assert_eq!(read(&storage, "saves/a.zip").unwrap(), Some(b"1".to_vec()));
    assert!(!root.path().join("storage").join("journal").exists());
}

#[test]
fn a_case_variant_on_disk_is_a_name_clash() {
    let root = tempfile::tempdir().unwrap();
    let storage = open(root.path());
    fs::create_dir(root.path().join("saves")).unwrap();
    fs::write(root.path().join("saves").join("Save_001.zip"), b"theirs").unwrap();
    for delete in [false, true] {
        let mut txn = storage.begin();
        if delete {
            txn.delete(&key("saves/save_001.zip"));
        } else {
            txn.write(&key("saves/save_001.zip"), b"ours".as_slice());
        }
        match block_on(txn.commit()) {
            Err(StorageError::NameClash {
                key: clashing,
                on_disk,
            }) => {
                assert_eq!(clashing, key("saves/save_001.zip"));
                assert_eq!(on_disk, "saves/Save_001.zip");
            }
            other => panic!("delete {delete}: {other:?}"),
        }
    }
    assert_eq!(
        fs::read(root.path().join("saves").join("Save_001.zip")).unwrap(),
        b"theirs"
    );
    assert_eq!(
        tree(&root.path().join("saves")),
        set(&["Save_001.zip"]),
        "nothing written"
    );

    // A directory on the path counts too.
    fs::create_dir_all(root.path().join("Settings")).unwrap();
    fs::create_dir_all(root.path().join("saves").join("Old")).unwrap();
    for (target, want) in [
        ("settings/input.toml", "Settings"),
        ("saves/old/save_001.zip", "saves/Old"),
    ] {
        match write(&storage, target, b"x") {
            Err(StorageError::NameClash { on_disk, .. }) => assert_eq!(on_disk, want),
            other => panic!("{target}: {other:?}"),
        }
    }
    // By the names on disk, which a case-insensitive filesystem would match either way.
    let names = tree(root.path());
    assert!(names.contains("Settings") && !names.contains("settings"));
    assert!(names.contains("saves/Old") && !names.contains("saves/old"));
    assert!(
        names
            .iter()
            .all(|name| !name.starts_with("Settings/") && !name.starts_with("saves/Old/")),
        "nothing written: {names:?}"
    );
}

#[cfg(unix)]
#[test]
fn deleting_nothing_in_a_read_only_directory_is_fine() {
    let root = tempfile::tempdir().unwrap();
    let storage = open(root.path());
    write(&storage, "saves/a.zip", b"1").unwrap();
    let Some(_blocker) = Blocker::new(&root.path().join("saves").join("a.zip")) else {
        return;
    };
    let mut txn = storage.begin();
    txn.delete(&key("saves/missing.zip"));
    block_on(txn.commit()).unwrap();
}

/// A sanity check, not a reproduction of the race: a reader started while a commit waits to move
/// its files, which then fails half way, sees the whole new state once recovery finishes it.
#[test]
fn a_reader_queued_behind_a_failed_apply_never_sees_it_half_done() {
    let root = tempfile::tempdir().unwrap();
    let faults = FaultSwitch::default();
    let backend = FsStorage::open_with_faults(root.path(), faults.clone());
    let storage = UserStorage::new(backend.clone());
    block_on(storage.ready()).unwrap();
    let mut txn = storage.begin();
    txn.write(&key("pair/1"), vec![0])
        .write(&key("pair/2"), vec![0]);
    block_on(txn.commit()).unwrap();

    // Fails after the first of the two moves.
    faults.arm_io_error(FaultPoint::Replaced, 0);
    let writer = storage.clone();
    let lister = storage.clone();
    // Holding the reader lock, so the commit stages and then waits for it, and the listing waits
    // behind the commit.
    let queued = block_on(storage.read_with(&key("pair/1"), move |_| {
        let mut txn = writer.begin();
        txn.write(&key("pair/1"), vec![1; 2])
            .write(&key("pair/2"), vec![1; 2]);
        drop(txn.commit());
        // Until the commit has staged and waits for the write lock, which turns new readers away.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while backend.handle.shared.store.try_read().is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "the commit never queued"
            );
            std::thread::yield_now();
        }
        let queued =
            std::thread::spawn(move || block_on(lister.list(&KeyDir::new("pair").unwrap())));
        // Only makes it likely the listing queues before the commit runs; either way it may see
        // only a whole state.
        std::thread::sleep(std::time::Duration::from_millis(20));
        queued
    }))
    .unwrap()
    .unwrap();
    let sizes: Vec<u64> = queued
        .join()
        .unwrap()
        .unwrap()
        .iter()
        .map(|entry| entry.size)
        .collect();
    assert!(!faults.is_armed(), "the move failed");
    assert_eq!(sizes, [2, 2]);
    assert_eq!(storage.status(), SyncStatus::Synced);
}

/// `/proc` files say they are empty, so the size check passes and only the capped read catches
/// one, as it would a file that grew after its size was read.
#[cfg(target_os = "linux")]
#[test]
fn a_file_larger_than_its_size_said_is_still_too_large() {
    let root = tempfile::tempdir().unwrap();
    let storage = open(root.path());
    std::os::unix::fs::symlink("/proc/self/status", root.path().join("status.txt")).unwrap();
    let listing = block_on(storage.list(&KeyDir::root())).unwrap();
    assert_eq!(listing[0].size, 0);
    match block_on(storage.read(&key("status.txt"), 10)) {
        Err(StorageError::TooLarge { size, max, .. }) => assert_eq!((size, max), (11, 10)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn recovery_recreates_a_target_directory_removed_after_a_crash() {
    let root = tempfile::tempdir().unwrap();
    let faults = FaultSwitch::default();
    {
        let storage = UserStorage::new(FsStorage::open_with_faults(root.path(), faults.clone()));
        block_on(storage.ready()).unwrap();
        write(&storage, "saves/old.zip", b"old").unwrap();
        faults.arm(FaultPoint::Committed, 0);
        let mut txn = storage.begin();
        txn.write(&key("saves/new.zip"), b"new".as_slice())
            .delete(&key("saves/old.zip"));
        assert!(matches!(
            block_on(txn.commit()),
            Err(StorageError::Fault(FaultPoint::Committed))
        ));
    }
    fs::remove_dir_all(root.path().join("saves")).unwrap();
    let storage = open(root.path());
    assert_eq!(
        read(&storage, "saves/new.zip").unwrap(),
        Some(b"new".to_vec())
    );
    assert_eq!(read(&storage, "saves/old.zip").unwrap(), None);
}

#[test]
fn uncommitted_staging_is_discarded_on_open() {
    let root = tempfile::tempdir().unwrap();
    drop(open(root.path()));
    let store = root.path().join("storage");
    let staged = store.join("staging").join("0");
    fs::create_dir_all(&staged).unwrap();
    fs::write(staged.join("0"), b"never committed").unwrap();
    fs::write(store.join("journal.tmp"), b"half").unwrap();

    let storage = open(root.path());
    assert!(block_on(storage.list(&KeyDir::root())).unwrap().is_empty());
    assert!(!store.join("journal.tmp").exists());
    assert_eq!(fs::read_dir(store.join("staging")).unwrap().count(), 0);
}

#[test]
fn a_damaged_journal_leaves_the_store_untouched() {
    let root = tempfile::tempdir().unwrap();
    {
        let storage = open(root.path());
        write(&storage, "a", b"1").unwrap();
    }
    let store = root.path().join("storage");
    let staged = store.join("staging").join("0");
    fs::create_dir_all(&staged).unwrap();
    fs::write(staged.join("0"), b"staged").unwrap();
    fs::write(store.join("journal"), b"ename_storage journal 2\ntxn 0\n").unwrap();

    let storage = UserStorage::new(FsStorage::open(root.path()));
    assert!(matches!(
        block_on(storage.ready()),
        Err(StorageError::Corrupt(_))
    ));
    assert_eq!(storage.status(), SyncStatus::Unavailable);
    assert!(store.join("journal").exists());
    assert!(staged.join("0").exists());
    assert_eq!(fs::read(root.path().join("a")).unwrap(), b"1");
}

/// A journal naming a path outside the keys is damaged: nothing is moved there.
#[test]
fn a_journal_with_a_path_outside_the_keys_is_refused() {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("data");
    drop(open(&root));
    let store = root.join("storage");
    let absolute = outer.path().join("absolute");
    for target in [
        "../escaped".to_owned(),
        absolute.display().to_string(),
        "storage/lock".to_owned(),
    ] {
        let staged = store.join("staging").join("0");
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("0"), b"staged").unwrap();
        fs::write(
            store.join("journal"),
            format!("ename_storage journal 2\ntxn 0\nwrite 0 {target}\nend\n"),
        )
        .unwrap();
        let storage = UserStorage::new(FsStorage::open(&root));
        assert!(
            matches!(block_on(storage.ready()), Err(StorageError::Corrupt(_))),
            "{target}"
        );
        drop(storage);
        assert!(staged.join("0").exists(), "{target}");
        fs::remove_file(store.join("journal")).unwrap();
    }
    assert_eq!(tree(outer.path()), {
        let mut want = tree(&root)
            .into_iter()
            .map(|path| format!("data/{path}"))
            .collect::<BTreeSet<_>>();
        want.insert("data".to_owned());
        want
    });
}

#[test]
fn a_file_that_holds_more_than_the_cap_is_never_read_whole() {
    let root = tempfile::tempdir().unwrap();
    let storage = open(root.path());
    write(&storage, "big.bin", &[0; 1000]).unwrap();
    match block_on(storage.read(&key("big.bin"), 10)) {
        Err(StorageError::TooLarge { size, max, .. }) => assert_eq!((size, max), (1000, 10)),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        block_on(storage.read_with(&key("big.bin"), |file| {
            file.seek(std::io::SeekFrom::End(0)).unwrap()
        }))
        .unwrap(),
        Some(1000)
    );
}
