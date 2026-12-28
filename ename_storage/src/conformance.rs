//! A conformance suite any backend can run, a third-party one included: reads, listing, bounded
//! and partial reads, transaction atomicity, the file and directory rule, sync state, and recovery
//! from a commit stopped at each fault point the backend implements.
//!
//! ```ignore
//! struct MyHarness { /* a fresh store per `reset` */ }
//! impl ename_storage::conformance::Harness for MyHarness { /* ... */ }
//!
//! #[test]
//! fn my_backend_conforms() {
//!     ename_storage::conformance::run_all(&mut MyHarness::new());
//! }
//! ```
//!
//! The checks block on the backend's futures with `futures_lite::future::block_on`, so a backend
//! whose futures need a particular runtime runs its harness inside one.

use crate::{FaultPoint, FaultSwitch, Key, KeyDir, StorageError, SyncStatus, UserStorage};
use futures_lite::future::block_on;
use std::{
    collections::BTreeMap,
    io::SeekFrom,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

/// What the suite needs from a backend under test.
pub trait Harness {
    /// Empties the store, for the next check. Every handle from earlier checks is dropped by then.
    fn reset(&mut self);

    /// Opens the store as it is now. The suite arms `faults` before a commit it means to stop.
    fn open(&mut self, faults: FaultSwitch) -> UserStorage;

    /// Whether the files outlive their handles: dropping every handle and opening again stands
    /// for a restart. False for the in-memory backend, whose fault checks then go on with the
    /// same handle.
    fn persistent(&self) -> bool;

    /// The fault points the backend implements. A backend that is not persistent can only
    /// implement points before the commit point.
    fn fault_points(&self) -> Vec<FaultPoint>;
}

/// One named check.
pub struct Check {
    pub name: &'static str,
    pub run: fn(&mut dyn Harness),
}

/// Every check, in order.
pub const CHECKS: &[Check] = &[
    Check {
        name: "an empty store",
        run: empty_store,
    },
    Check {
        name: "files read back, and list with their sizes",
        run: files_read_back,
    },
    Check {
        name: "files are replaced and deleted",
        run: files_change,
    },
    Check {
        name: "later changes in a transaction win",
        run: later_changes_win,
    },
    Check {
        name: "a transaction spans files",
        run: transaction_spans_files,
    },
    Check {
        name: "listing",
        run: listing,
    },
    Check {
        name: "directory listing",
        run: directory_listing,
    },
    Check {
        name: "reads are bounded",
        run: bounded_reads,
    },
    Check {
        name: "read_with seeks and reads part of a file",
        run: partial_reads,
    },
    Check {
        name: "read_with reads one version while a commit runs",
        run: partial_reads_are_never_torn,
    },
    Check {
        name: "every valid key can be stored",
        run: key_grammar,
    },
    Check {
        name: "a path is never a file and a directory at once",
        run: file_dir_clashes,
    },
    Check {
        name: "sync state",
        run: sync_state,
    },
    Check {
        name: "files survive a restart",
        run: survives_restart,
    },
    Check {
        name: "readers see whole commits",
        run: readers_see_whole_commits,
    },
    Check {
        name: "commits apply in call order",
        run: commits_apply_in_call_order,
    },
    Check {
        name: "a commit runs whatever happens to its future",
        run: dropped_commit_still_lands,
    },
    Check {
        name: "an interrupted commit recovers to all or nothing",
        run: interrupted_commits,
    },
    Check {
        name: "an interrupted recovery recovers to the new state",
        run: interrupted_recoveries,
    },
    Check {
        name: "an io error in a commit leaves all or nothing, and the store working",
        run: io_errors_in_commits,
    },
];

/// Runs every check against a fresh store, naming each on stderr so a failure says which.
pub fn run_all(harness: &mut dyn Harness) {
    for check in CHECKS {
        eprintln!("storage conformance: {}", check.name);
        harness.reset();
        (check.run)(harness);
    }
}

/// Large enough for any file the suite writes.
const MAX: u64 = 4 << 20;

fn key(key: &str) -> Key {
    Key::new(key).expect("the suite's keys are valid")
}

fn dir(dir: &str) -> KeyDir {
    KeyDir::new(dir).expect("the suite's directories are valid")
}

fn open_ready(harness: &mut dyn Harness) -> UserStorage {
    let storage = harness.open(FaultSwitch::default());
    block_on(storage.ready()).expect("a fresh store becomes ready");
    storage
}

type Contents = BTreeMap<String, Vec<u8>>;

/// Every file in `dirs`, read whole.
fn contents_of(storage: &UserStorage, dirs: &[&str]) -> Contents {
    let mut contents = Contents::new();
    for name in dirs {
        for entry in block_on(storage.list(&dir(name))).expect("list") {
            let bytes = block_on(storage.read(&entry.key, MAX))
                .expect("read")
                .expect("a listed file exists");
            assert_eq!(
                bytes.len() as u64,
                entry.size,
                "{} is listed with its size",
                entry.key
            );
            contents.insert(entry.key.to_string(), bytes);
        }
    }
    contents
}

/// Files with text contents, in the shape [`contents_of`] returns.
fn expected(files: &[(&str, &str)]) -> Contents {
    files
        .iter()
        .map(|(key, text)| (key.to_string(), text.as_bytes().to_vec()))
        .collect()
}

fn read(storage: &UserStorage, name: &str) -> Option<Vec<u8>> {
    block_on(storage.read(&key(name), MAX)).expect("read")
}

fn listed(storage: &UserStorage, name: &str) -> Vec<(String, u64)> {
    block_on(storage.list(&dir(name)))
        .expect("list")
        .into_iter()
        .map(|entry| (entry.key.to_string(), entry.size))
        .collect()
}

fn commit(storage: &UserStorage, build: impl FnOnce(&mut crate::Transaction)) {
    let mut txn = storage.begin();
    build(&mut txn);
    block_on(txn.commit()).expect("commit");
}

fn try_commit(
    storage: &UserStorage,
    build: impl FnOnce(&mut crate::Transaction),
) -> Result<(), StorageError> {
    let mut txn = storage.begin();
    build(&mut txn);
    block_on(txn.commit())
}

fn empty_store(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    assert!(listed(&storage, "").is_empty(), "the root lists empty");
    assert!(listed(&storage, "saves").is_empty());
    assert_eq!(read(&storage, "a"), None);
    let ran = Arc::new(AtomicBool::new(false));
    let reader = {
        let ran = ran.clone();
        move |_: &mut dyn crate::ReadSeek| ran.store(true, Ordering::Relaxed)
    };
    assert_eq!(
        block_on(storage.read_with(&key("a"), reader)).unwrap(),
        None
    );
    assert!(
        !ran.load(Ordering::Relaxed),
        "no reader runs for a missing file"
    );
    block_on(storage.begin().commit()).expect("an empty transaction commits");
}

fn files_read_back(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    let big: Vec<u8> = (0..1 << 20).map(|i: u32| (i % 251) as u8).collect();
    commit(&storage, |txn| {
        txn.write(&key("saves/save_001.zip"), big.clone())
            .write(&key("saves/empty.bin"), Vec::new())
            .write(&key("settings/input.toml"), b"keys".as_slice())
            .write(&key("top.txt"), b"top".as_slice());
    });
    assert_eq!(read(&storage, "saves/save_001.zip"), Some(big.clone()));
    assert_eq!(
        read(&storage, "saves/empty.bin"),
        Some(Vec::new()),
        "an empty file is a file"
    );
    assert_eq!(
        read(&storage, "settings/input.toml"),
        Some(b"keys".to_vec())
    );
    assert_eq!(
        listed(&storage, "saves"),
        [
            ("saves/empty.bin".to_owned(), 0),
            ("saves/save_001.zip".to_owned(), big.len() as u64)
        ]
    );
    assert_eq!(
        listed(&storage, ""),
        [("top.txt".to_owned(), 3)],
        "the root lists its own files only, and nothing of the store's"
    );
    assert_eq!(read(&storage, "saves/other.zip"), None);
}

fn files_change(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    commit(&storage, |txn| {
        txn.write(&key("a"), b"a1".as_slice())
            .write(&key("b"), b"b1".as_slice());
    });
    commit(&storage, |txn| {
        txn.write(&key("a"), b"a2 longer".as_slice());
    });
    assert_eq!(
        contents_of(&storage, &[""]),
        expected(&[("a", "a2 longer"), ("b", "b1")]),
        "a write replaces the whole file and keeps the others"
    );
    commit(&storage, |txn| {
        txn.write(&key("a"), b"x".as_slice());
    });
    assert_eq!(read(&storage, "a"), Some(b"x".to_vec()), "a shorter file");
    commit(&storage, |txn| {
        txn.delete(&key("a"));
    });
    assert_eq!(contents_of(&storage, &[""]), expected(&[("b", "b1")]));
    commit(&storage, |txn| {
        txn.delete(&key("missing")).delete(&key("nothing/here"));
    });
    assert_eq!(
        contents_of(&storage, &[""]),
        expected(&[("b", "b1")]),
        "deleting nothing is fine"
    );
}

fn later_changes_win(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    commit(&storage, |txn| {
        txn.write(&key("a"), b"old".as_slice());
    });
    commit(&storage, |txn| {
        txn.delete(&key("a"))
            .write(&key("a"), b"new".as_slice())
            .write(&key("b"), b"first".as_slice())
            .delete(&key("b"))
            .write(&key("c"), b"first".as_slice())
            .write(&key("c"), b"second".as_slice());
    });
    assert_eq!(
        contents_of(&storage, &[""]),
        expected(&[("a", "new"), ("c", "second")]),
    );
}

fn transaction_spans_files(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    commit(&storage, |txn| {
        txn.write(&key("saves/old.zip"), b"old".as_slice());
    });
    // Rotating an autosave: the new one and the removal of the oldest in one commit.
    commit(&storage, |txn| {
        txn.write(&key("saves/new.zip"), b"new".as_slice())
            .delete(&key("saves/old.zip"))
            .write(&key("difficulty/custom.ron"), b"d".as_slice());
    });
    assert_eq!(
        contents_of(&storage, &["saves", "difficulty"]),
        expected(&[("difficulty/custom.ron", "d"), ("saves/new.zip", "new")]),
    );
    let mut dropped = storage.begin();
    dropped.write(&key("never"), b"x".as_slice());
    drop(dropped);
    assert_eq!(read(&storage, "never"), None);
}

fn listing(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    commit(&storage, |txn| {
        txn.write(&key("saves/b.zip"), b"bb".as_slice())
            .write(&key("saves/a.zip"), b"a".as_slice())
            .write(&key("saves/a/nested.zip"), b"nested".as_slice())
            .write(&key("saves/a-b.zip"), b"abc".as_slice())
            .write(&key("savesx/1"), b"other".as_slice())
            .write(&key("top"), Vec::new());
    });
    assert_eq!(
        listed(&storage, "saves"),
        [
            ("saves/a-b.zip".to_owned(), 3),
            ("saves/a.zip".to_owned(), 1),
            ("saves/b.zip".to_owned(), 2),
        ],
        "the files directly in the directory, ordered, with sizes, no subdirectories"
    );
    assert_eq!(
        listed(&storage, "saves/a"),
        [("saves/a/nested.zip".to_owned(), 6)]
    );
    assert_eq!(listed(&storage, ""), [("top".to_owned(), 0)]);
    assert!(
        listed(&storage, "nothing").is_empty(),
        "an absent directory"
    );
    assert!(
        listed(&storage, "top").is_empty(),
        "a file is not a directory"
    );
}

fn directory_listing(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    commit(&storage, |txn| {
        txn.write(&key("saves/b/1.zip"), Vec::new())
            .write(&key("saves/a/1.zip"), Vec::new())
            .write(&key("saves/a/deep/1.zip"), Vec::new())
            .write(&key("saves/top.zip"), Vec::new())
            .write(&key("savesx/other/1"), Vec::new());
    });
    let directories = |name: &str| -> Vec<String> {
        block_on(storage.list_directories(&dir(name)))
            .expect("list directories")
            .into_iter()
            .map(|dir| dir.to_string())
            .collect()
    };
    assert_eq!(
        directories("saves"),
        ["saves/a", "saves/b"],
        "the directories directly in it, ordered, no files"
    );
    assert_eq!(directories("saves/a"), ["saves/a/deep"]);
    assert_eq!(
        directories(""),
        ["saves", "savesx"],
        "never the store's own directory"
    );
    assert!(directories("saves/b").is_empty(), "files alone");
    assert!(directories("nothing").is_empty(), "an absent directory");
    assert!(
        block_on(storage.list_directories(&dir("saves/top"))).is_ok_and(|found| found.is_empty())
    );
}

fn bounded_reads(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    commit(&storage, |txn| {
        txn.write(&key("f"), vec![7; 100])
            .write(&key("empty"), Vec::new());
    });
    match block_on(storage.read(&key("f"), 99)) {
        Err(StorageError::TooLarge { key: at, size, max }) => {
            assert_eq!((at, size, max), (key("f"), 100, 99));
        }
        other => panic!("a read past its cap: {other:?}"),
    }
    assert_eq!(
        block_on(storage.read(&key("f"), 100)).unwrap(),
        Some(vec![7; 100])
    );
    assert_eq!(
        block_on(storage.read(&key("empty"), 0)).unwrap(),
        Some(Vec::new())
    );
    assert!(matches!(
        block_on(storage.read(&key("f"), 0)),
        Err(StorageError::TooLarge { .. })
    ));
    assert_eq!(block_on(storage.read(&key("missing"), 0)).unwrap(), None);
}

fn partial_reads(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    let bytes: Vec<u8> = (0..65536).map(|i: u32| (i % 253) as u8).collect();
    commit(&storage, |txn| {
        txn.write(&key("saves/save_001.zip"), bytes.clone())
            .write(&key("saves/dir/inner"), b"x".as_slice());
    });
    let read = block_on(storage.read_with(&key("saves/save_001.zip"), |file| {
        let end = file.seek(SeekFrom::End(-16)).unwrap();
        let mut tail = [0; 16];
        file.read_exact(&mut tail).unwrap();
        file.seek(SeekFrom::Start(100)).unwrap();
        let mut middle = [0; 10];
        file.read_exact(&mut middle).unwrap();
        (end, tail, middle, file.stream_position().unwrap())
    }))
    .unwrap()
    .expect("the file exists");
    assert_eq!(read.0, 65536 - 16);
    assert_eq!(read.1[..], bytes[65536 - 16..]);
    assert_eq!(read.2[..], bytes[100..110]);
    assert_eq!(read.3, 110);
    assert_eq!(
        block_on(storage.read_with(&key("saves/dir"), |_| ())).unwrap(),
        None,
        "a directory is not a file"
    );
    let all = block_on(storage.read_with(&key("saves/save_001.zip"), |file| {
        let mut all = Vec::new();
        file.read_to_end(&mut all).map(|_| all)
    }))
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(all, bytes);
}

/// Reads half the file, commits a new version from inside the reader, waits, then reads the rest:
/// all of it is the old version.
fn partial_reads_are_never_torn(harness: &mut dyn Harness) {
    const LEN: usize = 256 << 10;
    let storage = open_ready(harness);
    commit(&storage, |txn| {
        txn.write(&key("t"), vec![1; LEN]);
    });
    let writer = storage.clone();
    let read = block_on(storage.read_with(&key("t"), move |file| {
        let mut bytes = vec![0; LEN / 2];
        file.read_exact(&mut bytes).unwrap();
        let mut txn = writer.begin();
        txn.write(&key("t"), vec![2; LEN]);
        // The commit runs without its future; a backend may hold it until this reader is done.
        drop(txn.commit());
        thread::sleep(Duration::from_millis(50));
        file.read_to_end(&mut bytes).unwrap();
        bytes
    }))
    .unwrap()
    .unwrap();
    assert_eq!(read.len(), LEN);
    assert!(
        read.iter().all(|&byte| byte == 1),
        "a read torn by a commit"
    );
    block_on(storage.idle());
    assert_eq!(read_whole(&storage, "t"), vec![2; LEN]);
}

fn read_whole(storage: &UserStorage, name: &str) -> Vec<u8> {
    read(storage, name).expect("the file exists")
}

/// The edges of the key grammar store, list and read back on every backend.
fn key_grammar(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    let long_name = format!("{}.zip", "n".repeat(60));
    let longest = format!("{}/{}/{}", "a".repeat(63), "b".repeat(30), "c".repeat(32));
    assert_eq!(longest.len(), 127);
    let keys = [
        "saves/quicksave.tar.zip".to_owned(),
        "saves/a..b".to_owned(),
        "saves/0-x_y.v2.ron".to_owned(),
        format!("saves/{long_name}"),
        "k1/k2/k3/k4/k5/k6/k7/deep.bin".to_owned(),
        "console.zip".to_owned(),
        "storage.txt".to_owned(),
        "my/storage".to_owned(),
        longest,
    ];
    commit(&storage, |txn| {
        for name in &keys {
            txn.write(&key(name), name.as_bytes());
        }
    });
    for name in &keys {
        assert_eq!(read_whole(&storage, name), name.as_bytes(), "{name}");
        let key = key(name);
        let entries = block_on(storage.list(&key.dir())).unwrap();
        assert!(
            entries.iter().any(|entry| entry.key == key),
            "{name} is listed"
        );
    }
    for invalid in [
        "nul.zip",
        "saves/con.tar.zip",
        "saves/aux",
        "storage",
        "storage/lock",
        "saves/Save 1.zip",
        "saves/.hidden",
        "saves/a.",
        "../x",
    ] {
        assert!(Key::new(invalid).is_err(), "{invalid} is not a key");
    }
}

fn file_dir_clashes(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    let assert_clash =
        |result: Result<(), StorageError>, want_key: &str, want_at: &str| match result {
            Err(StorageError::FileDirClash { key: at_key, at }) => {
                assert_eq!((at_key.as_str(), at.as_str()), (want_key, want_at));
            }
            other => panic!("{want_key} against {want_at}: {other:?}"),
        };
    commit(&storage, |txn| {
        txn.write(&key("x/y"), b"y".as_slice())
            .write(&key("f"), b"f".as_slice());
    });
    assert_clash(
        try_commit(&storage, |txn| {
            txn.write(&key("ok"), b"ok".as_slice())
                .write(&key("x"), b"x".as_slice());
        }),
        "x",
        "x",
    );
    assert_eq!(
        read(&storage, "ok"),
        None,
        "a refused commit commits nothing"
    );
    assert_clash(
        try_commit(&storage, |txn| {
            txn.delete(&key("x"));
        }),
        "x",
        "x",
    );
    assert_clash(
        try_commit(&storage, |txn| {
            txn.write(&key("f/g/h"), b"h".as_slice());
        }),
        "f/g/h",
        "f",
    );
    assert_clash(
        try_commit(&storage, |txn| {
            txn.delete(&key("f/g"));
        }),
        "f/g",
        "f",
    );
    assert_clash(
        try_commit(&storage, |txn| {
            txn.write(&key("p"), b"p".as_slice())
                .write(&key("p/q"), b"q".as_slice());
        }),
        "p/q",
        "p",
    );
    assert_eq!(read(&storage, "p"), None);
    // The same changes handed to the backend directly, past the transaction's own check.
    let mut bypass = storage.begin();
    bypass
        .write(&key("p"), b"p".as_slice())
        .write(&key("p/q"), b"q".as_slice());
    assert_clash(
        block_on(storage.backend().commit(bypass.changes().clone())),
        "p/q",
        "p",
    );
    assert_eq!(read(&storage, "p"), None);

    // A directory stays when its last file goes.
    commit(&storage, |txn| {
        txn.delete(&key("x/y"));
    });
    assert!(listed(&storage, "x").is_empty());
    assert!(listed(&storage, "").iter().all(|(name, _)| name != "x"));
    assert_clash(
        try_commit(&storage, |txn| {
            txn.write(&key("x"), b"x".as_slice());
        }),
        "x",
        "x",
    );
    commit(&storage, |txn| {
        txn.write(&key("x/z"), b"z".as_slice());
    });
    assert_eq!(
        contents_of(&storage, &["", "x"]),
        expected(&[("f", "f"), ("x/z", "z")]),
        "the store works after refused commits"
    );
}

fn sync_state(harness: &mut dyn Harness) {
    let storage = harness.open(FaultSwitch::default());
    // Operations called before `ready` wait for it.
    commit(&storage, |txn| {
        txn.write(&key("a"), b"early".as_slice());
    });
    block_on(storage.ready()).expect("ready");
    block_on(storage.ready()).expect("ready resolves again");
    let status = storage.status();
    assert!(
        !matches!(status, SyncStatus::Syncing | SyncStatus::Unavailable),
        "after ready the status is settled, got {status}"
    );
    if harness.persistent() {
        assert_ne!(status, SyncStatus::Volatile);
    } else {
        assert_eq!(status, SyncStatus::Volatile);
    }
}

fn survives_restart(harness: &mut dyn Harness) {
    if !harness.persistent() {
        return;
    }
    let storage = open_ready(harness);
    commit(&storage, |txn| {
        txn.write(&key("a"), b"kept".as_slice())
            .write(&key("saves/s.zip"), b"save".as_slice());
    });
    drop(storage);
    let storage = open_ready(harness);
    assert_eq!(
        contents_of(&storage, &["", "saves"]),
        expected(&[("a", "kept"), ("saves/s.zip", "save")])
    );
}

/// A writer commits a file whose bytes are all one counter, and two files whose sizes are the
/// counter, while a reader reads the one and lists the two.
fn readers_see_whole_commits(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    let write = |n: u8| {
        commit(&storage, |txn| {
            txn.write(&key("r"), vec![n; 4096])
                .write(&key("pair/1"), vec![n; usize::from(n) + 1])
                .write(&key("pair/2"), vec![n; usize::from(n) + 1]);
        });
    };
    write(0);
    let done = Arc::new(AtomicBool::new(false));
    thread::scope(|scope| {
        let reader = {
            let storage = storage.clone();
            let done = done.clone();
            scope.spawn(move || {
                let mut reads = 0;
                while !done.load(Ordering::Relaxed) || reads == 0 {
                    let file = read_whole(&storage, "r");
                    assert_eq!(file.len(), 4096, "a torn file");
                    assert!(file.iter().all(|&byte| byte == file[0]), "a torn file");
                    let pair = listed(&storage, "pair");
                    assert_eq!(pair.len(), 2, "a file missing mid-commit");
                    assert_eq!(pair[0].1, pair[1].1, "a listing across commits");
                    reads += 1;
                }
            })
        };
        for n in 1..=20 {
            write(n);
        }
        done.store(true, Ordering::Relaxed);
        reader.join().expect("reader");
    });
}

/// The directories the fault checks' files are in.
const FAULT_DIRS: &[&str] = &["", "s", "d"];

/// The files the fault checks start from.
fn seed(storage: &UserStorage) {
    commit(storage, |txn| {
        txn.write(&key("a"), b"a1".as_slice())
            .write(&key("s/b"), b"b1".as_slice())
            .write(&key("c"), b"c1".as_slice());
    });
}

fn old_state() -> Contents {
    expected(&[("a", "a1"), ("c", "c1"), ("s/b", "b1")])
}

fn new_state() -> Contents {
    expected(&[("a", "a2"), ("d/e", "e2"), ("f", "f2")])
}

/// The commit the fault checks stop: replaces `a`, deletes `s/b` and `c`, adds `d/e` in a new
/// directory and `f`.
fn the_commit(storage: &UserStorage) -> crate::Transaction {
    let mut txn = storage.begin();
    txn.write(&key("a"), b"a2".as_slice())
        .delete(&key("s/b"))
        .delete(&key("c"))
        .write(&key("d/e"), b"e2".as_slice())
        .write(&key("f"), b"f2".as_slice());
    txn
}

/// Seeds, then stops [`the_commit`] at every occurrence of every fault point, and checks that
/// recovery gives the whole old or the whole new state.
fn interrupted_commits(harness: &mut dyn Harness) {
    let old = old_state();
    let new = new_state();
    for point in harness.fault_points() {
        assert!(
            harness.persistent() || !point.is_committed(),
            "a backend that is not persistent cannot recover from {point}"
        );
        // Each point occurs at most once per file of the commit.
        for occurrence in 0..5 {
            harness.reset();
            let faults = FaultSwitch::default();
            let storage = harness.open(faults.clone());
            block_on(storage.ready()).expect("ready");
            seed(&storage);

            faults.arm(point, occurrence);
            let result = block_on(the_commit(&storage).commit());
            faults.disarm();
            match result {
                Ok(()) => {
                    assert_eq!(
                        contents_of(&storage, FAULT_DIRS),
                        new,
                        "{point} #{occurrence} not reached"
                    );
                    break;
                }
                Err(StorageError::Fault(stopped)) => assert_eq!(stopped, point),
                Err(other) => panic!("{point} #{occurrence}: unexpected error {other}"),
            }

            let storage = if harness.persistent() {
                drop(storage);
                harness.open(FaultSwitch::default())
            } else {
                storage
            };
            block_on(storage.ready()).unwrap_or_else(|err| {
                panic!("{point} #{occurrence}: the store does not recover: {err}")
            });
            let want = if point.is_committed() { &new } else { &old };
            assert_eq!(
                &contents_of(&storage, FAULT_DIRS),
                want,
                "after {point} #{occurrence}"
            );

            commit(&storage, |txn| {
                txn.write(&key("e"), b"after".as_slice());
            });
            assert_eq!(
                read(&storage, "e"),
                Some(b"after".to_vec()),
                "the store works after recovering from {point} #{occurrence}"
            );
            if harness.persistent() {
                drop(storage);
                let storage = open_ready(harness);
                let mut want = want.clone();
                want.insert("e".to_owned(), b"after".to_vec());
                assert_eq!(
                    contents_of(&storage, FAULT_DIRS),
                    want,
                    "stable across another restart after {point} #{occurrence}"
                );
            }
        }
    }
}

/// Fires commits without awaiting them, then awaits them in reverse: the order of the calls
/// decides, not the order of the awaits.
fn commits_apply_in_call_order(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    let commits: Vec<_> = (0..20u32)
        .map(|n| {
            let mut txn = storage.begin();
            txn.write(&key("order"), n.to_le_bytes().to_vec())
                .write(&key(&format!("seq/{n}")), n.to_le_bytes().to_vec());
            txn.commit()
        })
        .collect();
    for commit in commits.into_iter().rev() {
        block_on(commit).expect("commit");
    }
    assert_eq!(
        read(&storage, "order"),
        Some(19u32.to_le_bytes().to_vec()),
        "the last call applies last"
    );
    assert_eq!(listed(&storage, "seq").len(), 20);
}

/// "Save and quit": commits whose futures are dropped at once still land, and `idle` waits for
/// them.
fn dropped_commit_still_lands(harness: &mut dyn Harness) {
    let storage = open_ready(harness);
    for n in 0..5u8 {
        let mut txn = storage.begin();
        txn.write(&key("quit"), vec![n]);
        drop(txn.commit());
    }
    block_on(storage.idle());
    assert_eq!(read(&storage, "quit"), Some(vec![4]));
    if harness.persistent() {
        let mut txn = storage.begin();
        txn.write(&key("quit"), vec![5]);
        drop(txn.commit());
        drop(storage);
        let storage = open_ready(harness);
        assert_eq!(
            read(&storage, "quit"),
            Some(vec![5]),
            "dropping the last handle finishes the commits it was given"
        );
    }
}

/// Resets, seeds, and stops [`the_commit`] at `point` #`occurrence` as a crash. False when the
/// commit never got there, and so completed.
fn crash_commit(harness: &mut dyn Harness, point: FaultPoint, occurrence: u32) -> bool {
    harness.reset();
    let faults = FaultSwitch::default();
    let storage = harness.open(faults.clone());
    block_on(storage.ready()).expect("ready");
    seed(&storage);
    faults.arm(point, occurrence);
    let result = block_on(the_commit(&storage).commit());
    faults.disarm();
    match result {
        Ok(()) => false,
        Err(StorageError::Fault(stopped)) => {
            assert_eq!(stopped, point);
            true
        }
        Err(other) => panic!("{point} #{occurrence}: unexpected error {other}"),
    }
}

/// Stops a commit past its commit point, then stops the recovery that finishes it at each of its
/// own points, then recovers fully: always the whole new state.
fn interrupted_recoveries(harness: &mut dyn Harness) {
    if !harness.persistent() {
        return;
    }
    let points = harness.fault_points();
    // A stop after the journal is removed leaves recovery nothing to apply.
    let commit_points: Vec<_> = points
        .iter()
        .copied()
        .filter(|point| point.is_committed() && *point != FaultPoint::JournalRemoved)
        .collect();
    let recovery_points: Vec<_> = points
        .iter()
        .copied()
        .filter(|point| {
            matches!(
                point,
                FaultPoint::Replaced
                    | FaultPoint::Removed
                    | FaultPoint::Applied
                    | FaultPoint::JournalRemoved
            )
        })
        .collect();
    let new = new_state();
    for &first in &commit_points {
        for first_occurrence in 0..5 {
            if !crash_commit(harness, first, first_occurrence) {
                break;
            }
            for &second in &recovery_points {
                for second_occurrence in 0..5 {
                    assert!(crash_commit(harness, first, first_occurrence));
                    let faults = FaultSwitch::default();
                    faults.arm(second, second_occurrence);
                    let storage = harness.open(faults.clone());
                    // Fails when recovery stopped, as a crashed process would.
                    let _ = block_on(storage.ready());
                    let reached = !faults.is_armed();
                    faults.disarm();
                    drop(storage);
                    let storage = open_ready(harness);
                    assert_eq!(
                        contents_of(&storage, FAULT_DIRS),
                        new,
                        "after {first} #{first_occurrence}, then {second} #{second_occurrence} \
                         in recovery"
                    );
                    if !reached {
                        break;
                    }
                }
            }
        }
    }
}

/// An io error at each point: before the commit point the commit fails and changes nothing; after
/// it the commit is committed, reports `Ok`, and is visible to the next read. Either way the store
/// keeps working, and the next commit lands after it.
fn io_errors_in_commits(harness: &mut dyn Harness) {
    let old = old_state();
    let new = new_state();
    for point in harness.fault_points() {
        harness.reset();
        let faults = FaultSwitch::default();
        let storage = harness.open(faults.clone());
        block_on(storage.ready()).expect("ready");
        seed(&storage);
        faults.arm_io_error(point, 0);
        let result = block_on(the_commit(&storage).commit());
        let reached = !faults.is_armed();
        faults.disarm();
        let want = if !reached || point.is_committed() {
            assert!(result.is_ok(), "an io error at {point}: {result:?}");
            &new
        } else {
            assert!(
                matches!(result, Err(StorageError::Io { .. })),
                "an io error at {point}: {result:?}"
            );
            &old
        };
        assert_eq!(
            &contents_of(&storage, FAULT_DIRS),
            want,
            "after an io error at {point}"
        );

        commit(&storage, |txn| {
            txn.write(&key("a"), b"a3".as_slice());
        });
        let mut want = want.clone();
        want.insert("a".to_owned(), b"a3".to_vec());
        assert_eq!(
            contents_of(&storage, FAULT_DIRS),
            want,
            "the next commit after {point}"
        );
        if harness.persistent() {
            drop(storage);
            let storage = open_ready(harness);
            assert_eq!(
                contents_of(&storage, FAULT_DIRS),
                want,
                "after a restart, io error at {point}"
            );
        }
    }
}
