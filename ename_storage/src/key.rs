//! File keys and directories, and the grammar every backend can store.

use std::{cmp::Ordering, fmt};

/// Longest segment of a key, in bytes.
pub const MAX_SEGMENT_LEN: usize = 64;
/// Longest key, in bytes, separators included.
pub const MAX_KEY_LEN: usize = 128;
/// Most segments in a key.
pub const MAX_KEY_DEPTH: usize = 8;

/// The first segment the filesystem backend keeps its own files under, which no key may use.
pub const RESERVED_SEGMENT: &str = "storage";

/// Windows device names, which no file or directory may be called, with or without an extension.
const DEVICE_NAMES: [&str; 24] = [
    "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
    "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Why a key or directory was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidName {
    #[error("is empty")]
    Empty,
    #[error("is longer than 128 bytes")]
    TooLong,
    #[error("has more than 8 segments")]
    TooDeep,
    #[error("has an empty segment")]
    EmptySegment,
    #[error("has a segment longer than 64 bytes")]
    SegmentTooLong,
    #[error(
        "may only contain 'a'-'z', '0'-'9', '-' and '_', '.' in the file name, and '/' between \
         segments"
    )]
    InvalidCharacter,
    #[error("has a segment that does not start with a letter or digit")]
    InvalidStart,
    #[error("has a file name that ends with '.'")]
    InvalidEnd,
    #[error("has a segment that is a Windows device name")]
    DeviceName,
    #[error("starts with the reserved segment \"storage\"")]
    Reserved,
}

/// A key or directory that failed validation.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("storage {what} {value:?} {reason}")]
pub struct NameError {
    pub what: &'static str,
    pub value: String,
    pub reason: InvalidName,
}

/// One segment: lowercase ASCII letters, digits, `-` and `_`, and `.` when it is a file name;
/// starts with a letter or digit, a file name does not end with `.`, at most 64 bytes, and the
/// part before the first `.` is not a Windows device name.
///
/// Lowercase only, so two keys never differ only by case and collide on a case-insensitive
/// filesystem. A segment never starts with `.`, so `.` and `..` cannot occur, and a file name never
/// ends with one, which Windows would strip.
fn check_segment(segment: &str, file_name: bool) -> Result<(), InvalidName> {
    let bytes = segment.as_bytes();
    if bytes.is_empty() {
        return Err(InvalidName::EmptySegment);
    }
    if bytes.len() > MAX_SEGMENT_LEN {
        return Err(InvalidName::SegmentTooLong);
    }
    let allowed = |byte: &u8| {
        matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_') || (file_name && *byte == b'.')
    };
    if !bytes.iter().all(allowed) {
        return Err(InvalidName::InvalidCharacter);
    }
    if !matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9') {
        return Err(InvalidName::InvalidStart);
    }
    if bytes.ends_with(b".") {
        return Err(InvalidName::InvalidEnd);
    }
    let stem = segment.split('.').next().unwrap_or(segment);
    if DEVICE_NAMES.contains(&stem) {
        return Err(InvalidName::DeviceName);
    }
    Ok(())
}

/// Checks segments separated by `/`, the last one a file name when `file` is set. An empty string
/// has no segments.
fn check_path(value: &str, file: bool) -> Result<usize, InvalidName> {
    if value.is_empty() {
        return Ok(0);
    }
    if value.len() > MAX_KEY_LEN {
        return Err(InvalidName::TooLong);
    }
    let depth = value.split('/').count();
    for (i, segment) in value.split('/').enumerate() {
        check_segment(segment, file && i + 1 == depth)?;
        if i == 0 && segment == RESERVED_SEGMENT {
            return Err(InvalidName::Reserved);
        }
    }
    if depth > MAX_KEY_DEPTH {
        return Err(InvalidName::TooDeep);
    }
    Ok(depth)
}

/// The address of one file: its relative path, such as `saves/save_001.zip` or
/// `settings/input.toml`. A value is the file's bytes; what they hold is the caller's business.
///
/// One to eight segments separated by `/`, at most 128 bytes. Each segment is 1 to 64 bytes of
/// `a`-`z`, `0`-`9`, `-` and `_`, and starts with a letter or digit. The last one, the file name,
/// may also hold `.` (`quicksave.tar.zip`), but does not end with one. No segment, nor the part of
/// the file name before its first `.`, is a Windows device name (`con`, `nul.zip`, `com1.tar.zip`).
/// The first segment is never `storage`, where the filesystem backend keeps its own files.
///
// Not run: under the `dev` build's Bevy dynamic linking a doctest binary cannot find libstd.so.
/// ```ignore
/// # use ename_storage::Key;
/// let key = Key::new("saves/save_001.zip").unwrap();
/// assert_eq!(key.file_name(), "save_001.zip");
/// assert_eq!(key.dir().as_str(), "saves");
/// assert!(Key::new("saves/Save 1.zip").is_err());
/// assert!(Key::new("saves/nul.zip").is_err());
/// ```
///
/// Keys order by segments, so `a/b` sorts before `a-b`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Key(String);

impl Key {
    pub fn new(key: impl Into<String>) -> Result<Self, NameError> {
        let key = key.into();
        match check_path(&key, true) {
            Ok(0) => Err(error("key", key, InvalidName::Empty)),
            Ok(_) => Ok(Self(key)),
            Err(reason) => Err(error("key", key, reason)),
        }
    }

    /// Joins the segments with `/` and validates the result.
    pub fn from_segments<I, S>(segments: I) -> Result<Self, NameError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self::new(join(segments))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// The last segment.
    pub fn file_name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    /// The directory the file is in; the root for a one-segment key.
    pub fn dir(&self) -> KeyDir {
        KeyDir(
            self.0
                .rsplit_once('/')
                .map_or_else(String::new, |(dir, _)| dir.to_owned()),
        )
    }

    /// The paths of the directories above the file, nearest the root first: `a`, `a/b` for `a/b/c`.
    pub(crate) fn ancestors(&self) -> impl Iterator<Item = &str> {
        self.0.match_indices('/').map(|(end, _)| &self.0[..end])
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        self.segments().cmp(other.segments())
    }
}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({:?})", self.0)
    }
}

/// A directory of keys, for listing: `saves`, or the root (empty). Zero to seven segments with the
/// grammar of a [`Key`]'s directories, so no `.`, and never `storage` first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyDir(String);

impl KeyDir {
    pub fn new(dir: impl Into<String>) -> Result<Self, NameError> {
        let dir = dir.into();
        match check_path(&dir, false) {
            Ok(depth) if depth >= MAX_KEY_DEPTH => {
                Err(error("key directory", dir, InvalidName::TooDeep))
            }
            Ok(_) => Ok(Self(dir)),
            Err(reason) => Err(error("key directory", dir, reason)),
        }
    }

    pub fn from_segments<I, S>(segments: I) -> Result<Self, NameError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self::new(join(segments))
    }

    /// The root, which holds the keys of one segment.
    pub fn root() -> Self {
        Self::default()
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The last segment; empty for the root.
    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    /// The directory `name` in this one.
    pub fn dir(&self, name: &str) -> Result<Self, NameError> {
        if name.is_empty() {
            return Err(error(
                "key directory",
                self.0.clone(),
                InvalidName::EmptySegment,
            ));
        }
        if self.0.is_empty() {
            Self::new(name)
        } else {
            Self::new(format!("{}/{name}", self.0))
        }
    }

    /// The key of the file `name` in this directory.
    pub fn file(&self, name: &str) -> Result<Key, NameError> {
        if self.0.is_empty() {
            Key::new(name)
        } else {
            Key::new(format!("{}/{name}", self.0))
        }
    }
}

impl fmt::Display for KeyDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn join<I, S>(segments: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut joined = String::new();
    for segment in segments {
        if !joined.is_empty() {
            joined.push('/');
        }
        joined.push_str(segment.as_ref());
    }
    joined
}

fn error(what: &'static str, value: String, reason: InvalidName) -> NameError {
    NameError {
        what,
        value,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_keys() {
        for key in [
            "a",
            "saves/save_001.zip",
            "saves/quicksave.tar.zip",
            "saves/a..b",
            "settings/input.toml",
            "difficulty/hard_mode.ron",
            "3f2b8c1e-9d4a-4f7b-8a2e-1c5d6e7f8a9b",
            "a/b/c/d/e/f/g/h",
            "com10",
            "console.zip",
            "nulx.zip",
            "storage.txt",
            "my/storage",
            "2d",
        ] {
            assert!(Key::new(key).is_ok(), "{key}");
        }
    }

    #[test]
    fn rejects_invalid_keys() {
        let segment = "a".repeat(65);
        let cases = [
            ("", InvalidName::Empty),
            ("/", InvalidName::EmptySegment),
            ("a/", InvalidName::EmptySegment),
            ("/a", InvalidName::EmptySegment),
            ("a//b", InvalidName::EmptySegment),
            ("a/b/c/d/e/f/g/h/i", InvalidName::TooDeep),
            (segment.as_str(), InvalidName::SegmentTooLong),
            ("Saves", InvalidName::InvalidCharacter),
            ("saves/Save 1.zip", InvalidName::InvalidCharacter),
            ("Desktop.ini", InvalidName::InvalidCharacter),
            ("a.b/c", InvalidName::InvalidCharacter),
            ("a\\b", InvalidName::InvalidCharacter),
            ("c:", InvalidName::InvalidCharacter),
            ("ä", InvalidName::InvalidCharacter),
            ("..", InvalidName::InvalidStart),
            (".", InvalidName::InvalidStart),
            ("a/../b", InvalidName::InvalidCharacter),
            ("saves/..", InvalidName::InvalidStart),
            (".ds_store", InvalidName::InvalidStart),
            ("-a", InvalidName::InvalidStart),
            ("_a", InvalidName::InvalidStart),
            ("a.", InvalidName::InvalidEnd),
            ("saves/a.zip.", InvalidName::InvalidEnd),
            ("nul", InvalidName::DeviceName),
            ("nul.zip", InvalidName::DeviceName),
            ("saves/con.tar.zip", InvalidName::DeviceName),
            ("saves/com1", InvalidName::DeviceName),
            ("lpt9/a", InvalidName::DeviceName),
            ("storage", InvalidName::Reserved),
            ("storage/lock", InvalidName::Reserved),
        ];
        for (key, reason) in cases {
            assert_eq!(Key::new(key).unwrap_err().reason, reason, "{key:?}");
        }
    }

    #[test]
    fn key_length_counts_separators() {
        let long = ["a".repeat(63), "b".repeat(63)].join("/");
        assert_eq!(long.len(), 127);
        assert!(Key::new(&long).is_ok());
        let too_long = format!("{long}/c");
        assert_eq!(Key::new(too_long).unwrap_err().reason, InvalidName::TooLong);
    }

    #[test]
    fn directories_hold_no_dots_and_leave_room_for_a_file() {
        assert!(KeyDir::new("").unwrap().is_root());
        assert!(KeyDir::new("saves/old").is_ok());
        assert!(KeyDir::new("a/b/c/d/e/f/g").is_ok());
        let cases = [
            ("a/b/c/d/e/f/g/h", InvalidName::TooDeep),
            ("saves.old", InvalidName::InvalidCharacter),
            ("saves/", InvalidName::EmptySegment),
            ("storage", InvalidName::Reserved),
            ("aux", InvalidName::DeviceName),
        ];
        for (dir, reason) in cases {
            assert_eq!(KeyDir::new(dir).unwrap_err().reason, reason, "{dir:?}");
        }
    }

    #[test]
    fn keys_order_by_segments() {
        let mut keys: Vec<Key> = ["a-b/x", "a/x", "a/x/y", "a"]
            .into_iter()
            .map(|k| Key::new(k).unwrap())
            .collect();
        keys.sort();
        let sorted: Vec<&str> = keys.iter().map(Key::as_str).collect();
        assert_eq!(sorted, ["a", "a/x", "a/x/y", "a-b/x"]);
    }

    #[test]
    fn splits_into_directory_and_file_name() {
        let key = Key::from_segments(["saves", "old", "save_001.zip"]).unwrap();
        assert_eq!(key.as_str(), "saves/old/save_001.zip");
        assert_eq!(key.file_name(), "save_001.zip");
        assert_eq!(key.dir(), KeyDir::new("saves/old").unwrap());
        assert_eq!(key.ancestors().collect::<Vec<_>>(), ["saves", "saves/old"]);
        assert_eq!(
            key.dir().file("save_002.zip").unwrap().file_name(),
            "save_002.zip"
        );

        let top = Key::new("top.txt").unwrap();
        assert!(top.dir().is_root());
        assert_eq!(top.ancestors().count(), 0);
        assert_eq!(KeyDir::root().file("top.txt").unwrap(), top);
        let old = KeyDir::new("saves/old").unwrap();
        assert_eq!(
            KeyDir::root().dir("saves").unwrap().dir("old"),
            Ok(old.clone())
        );
        assert_eq!((old.name(), KeyDir::root().name()), ("old", ""));
        assert!(old.dir("").is_err() && old.dir("Old").is_err());
        assert!(KeyDir::root().file("storage").is_err());
        assert!(Key::from_segments(["saves", "S1"]).is_err());
    }

    #[test]
    fn error_names_what_was_rejected() {
        let err = Key::new("Meta").unwrap_err();
        assert!(err.to_string().starts_with("storage key \"Meta\""), "{err}");
    }
}
