//! A `.zip` of one directory whose bytes depend only on the files' paths and contents, so a
//! content delivery system that diffs builds (SteamPipe) sees a change only where a file changed.
//!
//! Written here rather than with the `zip` crate, whose defaults follow the host (the "made by"
//! system) and may move between versions. Every member is Stored: nothing depends on a
//! compressor's version, delivery systems compress on their own, and the game reads a member
//! with one positioned read. Members are sorted by path, carry one fixed date and mode, and have
//! no extra fields but the Zip64 offset a large archive needs. Directories get no entries.

use std::{
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

const LOCAL_SIGNATURE: u32 = 0x0403_4b50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
const END_SIGNATURE: u32 = 0x0605_4b50;
const ZIP64_END_SIGNATURE: u32 = 0x0606_4b50;
const ZIP64_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;
const ZIP64_EXTRA_ID: u16 = 0x0001;

/// The version a reader needs: 1.0 for a Stored member, 4.5 once Zip64 is involved.
const VERSION_STORED: u16 = 10;
const VERSION_ZIP64: u16 = 45;
/// "Made by" Unix on every host, which is what gives the mode below its meaning.
const UNIX_HOST: u16 = 3 << 8;
/// Names are UTF-8.
const FLAGS: u16 = 1 << 11;
/// 1980-01-01 00:00:00, the earliest date the format holds.
const DOS_TIME: u16 = 0;
const DOS_DATE: u16 = (1 << 5) | 1;
/// A regular file, `rw-r--r--`.
const EXTERNAL_ATTRIBUTES: u32 = 0o100_644 << 16;

/// What [`archive_dir`] wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Archived {
    pub(crate) files: usize,
    pub(crate) bytes: u64,
}

/// Writes every file under `from` into a new zip at `to`. Dot-files are left out, as the game's
/// listings hide them, and symlinks are followed.
pub(crate) fn archive_dir(from: &Path, to: &Path) -> Result<Archived, String> {
    let members = members(from)?;
    let at = |path: &Path, err: io::Error| format!("{}: {err}", path.display());
    // Never through an existing file: in an export it may be a hard link to a source asset.
    let file = std::fs::File::create_new(to).map_err(|err| at(to, err))?;
    let mut writer = ZipWriter::new(BufWriter::with_capacity(1 << 20, file));
    for (name, path) in &members {
        let bytes = std::fs::read(path).map_err(|err| at(path, err))?;
        writer.add(name, &bytes).map_err(|err| at(path, err))?;
    }
    let (mut file, bytes) = writer.finish().map_err(|err| at(to, err))?;
    file.flush().map_err(|err| at(to, err))?;
    Ok(Archived {
        files: members.len(),
        bytes,
    })
}

/// Every file under `from` as its member name and its path, sorted by name. The platform's
/// listing order differs between filesystems; the byte order of the names does not.
fn members(from: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut members = Vec::new();
    let mut stack = vec![(String::new(), from.to_path_buf())];
    while let Some((prefix, dir)) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|err| format!("{}: {err}", dir.display()))?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| format!("{}: the name is not UTF-8", path.display()))?;
            if name.starts_with('.') {
                continue;
            }
            // The game refuses an archive with either in a member's path.
            if name.contains(['\\', ':']) {
                return Err(format!("{}: `\\` or `:` in a name", path.display()));
            }
            let name = format!("{prefix}{name}");
            // `metadata` follows symlinks: an asset tree is often one.
            let metadata =
                std::fs::metadata(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            if metadata.is_dir() {
                stack.push((format!("{name}/"), path));
            } else {
                members.push((name, path));
            }
        }
    }
    members.sort();
    Ok(members)
}

struct Entry {
    name: String,
    crc32: u32,
    size: u32,
    offset: u64,
}

impl Entry {
    /// The offset as the 32-bit field holds it, saturated when it only fits the Zip64 one.
    fn offset32(&self) -> u32 {
        u32::try_from(self.offset).unwrap_or(u32::MAX)
    }

    fn version(&self) -> u16 {
        if self.offset32() == u32::MAX {
            VERSION_ZIP64
        } else {
            VERSION_STORED
        }
    }

    /// The fields the local header and the central record share.
    fn common(&self, out: &mut Vec<u8>) {
        put16(out, self.version());
        put16(out, FLAGS);
        put16(out, 0); // Stored
        put16(out, DOS_TIME);
        put16(out, DOS_DATE);
        put32(out, self.crc32);
        put32(out, self.size); // compressed
        put32(out, self.size);
        put16(out, self.name.len() as u16);
    }

    fn local_header(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(30 + self.name.len());
        put32(&mut out, LOCAL_SIGNATURE);
        self.common(&mut out);
        put16(&mut out, 0); // extra length
        out.extend_from_slice(self.name.as_bytes());
        out
    }

    fn central_record(&self) -> Vec<u8> {
        let zip64 = self.offset32() == u32::MAX;
        let mut out = Vec::with_capacity(46 + self.name.len() + 12);
        put32(&mut out, CENTRAL_SIGNATURE);
        put16(&mut out, UNIX_HOST | self.version());
        self.common(&mut out);
        put16(&mut out, if zip64 { 12 } else { 0 }); // extra length
        put16(&mut out, 0); // comment length
        put16(&mut out, 0); // disk
        put16(&mut out, 0); // internal attributes
        put32(&mut out, EXTERNAL_ATTRIBUTES);
        put32(&mut out, self.offset32());
        out.extend_from_slice(self.name.as_bytes());
        if zip64 {
            put16(&mut out, ZIP64_EXTRA_ID);
            put16(&mut out, 8);
            put64(&mut out, self.offset);
        }
        out
    }
}

/// Writes Stored members one after another, then the central directory.
struct ZipWriter<W> {
    inner: W,
    offset: u64,
    entries: Vec<Entry>,
}

impl<W: Write> ZipWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            offset: 0,
            entries: Vec::new(),
        }
    }

    /// Members must come in the order the archive should hold them.
    fn add(&mut self, name: &str, bytes: &[u8]) -> io::Result<()> {
        // `u32::MAX` itself is the marker for "see the Zip64 field".
        let size = u32::try_from(bytes.len())
            .ok()
            .filter(|&size| size < u32::MAX)
            .ok_or_else(|| io::Error::other("a file of 4 GiB or more"))?;
        if name.len() > usize::from(u16::MAX) {
            return Err(io::Error::other("a path longer than 65535 bytes"));
        }
        let entry = Entry {
            name: name.to_owned(),
            crc32: crc32fast::hash(bytes),
            size,
            offset: self.offset,
        };
        self.write(&entry.local_header())?;
        self.write(bytes)?;
        self.entries.push(entry);
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.inner.write_all(bytes)?;
        self.offset += bytes.len() as u64;
        Ok(())
    }

    /// Returns the writer and the archive's length.
    fn finish(mut self) -> io::Result<(W, u64)> {
        let directory_offset = self.offset;
        for entry in &self.entries {
            let record = entry.central_record();
            self.inner.write_all(&record)?;
            self.offset += record.len() as u64;
        }
        let count = self.entries.len() as u64;
        let directory_size = self.offset - directory_offset;
        let count16 = u16::try_from(count).unwrap_or(u16::MAX);
        let size32 = u32::try_from(directory_size).unwrap_or(u32::MAX);
        let offset32 = u32::try_from(directory_offset).unwrap_or(u32::MAX);

        let mut out = Vec::new();
        if count16 == u16::MAX || size32 == u32::MAX || offset32 == u32::MAX {
            let record_offset = self.offset;
            put32(&mut out, ZIP64_END_SIGNATURE);
            put64(&mut out, 44); // the record's size after this field
            put16(&mut out, UNIX_HOST | VERSION_ZIP64);
            put16(&mut out, VERSION_ZIP64);
            put32(&mut out, 0); // this disk
            put32(&mut out, 0); // the directory's disk
            put64(&mut out, count); // on this disk
            put64(&mut out, count);
            put64(&mut out, directory_size);
            put64(&mut out, directory_offset);
            put32(&mut out, ZIP64_LOCATOR_SIGNATURE);
            put32(&mut out, 0); // the record's disk
            put64(&mut out, record_offset);
            put32(&mut out, 1); // disks
        }
        put32(&mut out, END_SIGNATURE);
        put16(&mut out, 0); // this disk
        put16(&mut out, 0); // the directory's disk
        put16(&mut out, count16); // on this disk
        put16(&mut out, count16);
        put32(&mut out, size32);
        put32(&mut out, offset32);
        put16(&mut out, 0); // comment length
        self.write(&out)?;
        Ok((self.inner, self.offset))
    }
}

fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use ename_asset_vfs::{ArchiveVfs, Vfs};
    use futures_lite::future::block_on;

    fn tree(files: &[(&str, &[u8])]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (path, bytes) in files {
            let path = root.path().join("src").join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        root
    }

    #[test]
    fn the_same_files_give_the_same_bytes_whatever_their_order_and_dates() {
        let files: [(&str, &[u8]); 4] = [
            ("package-info.toml", b"id = \"pkg\""),
            ("b/two.txt", b"two"),
            ("a/one.txt", b"one"),
            (".hidden", b"no"),
        ];
        let first = tree(&files);
        let mut reversed = files;
        reversed.reverse();
        let second = tree(&reversed);
        let zip = |root: &tempfile::TempDir| {
            let to = root.path().join("pkg.zip");
            let archived = archive_dir(&root.path().join("src"), &to).unwrap();
            let bytes = std::fs::read(to).unwrap();
            assert_eq!(archived.files, 3);
            assert_eq!(archived.bytes, bytes.len() as u64);
            bytes
        };
        let bytes = zip(&first);
        assert_eq!(bytes, zip(&second));
        // Pinned: a change here changes every shipped archive, and with it every player's download.
        assert_eq!((bytes.len(), crc32fast::hash(&bytes)), (336, 2_957_054_883));
    }

    #[test]
    fn the_game_and_other_tools_read_it() {
        let root = tree(&[("a/one.txt", b"one"), ("empty", b"")]);
        let to = root.path().join("pkg.zip");
        archive_dir(&root.path().join("src"), &to).unwrap();

        let vfs = ArchiveVfs::new(root.path());
        let read = |path: &str| block_on(vfs.read_file(Path::new(path))).unwrap();
        assert_eq!(read("pkg/a/one.txt"), b"one");
        assert_eq!(read("pkg/empty"), b"");

        let mut other = zip::ZipArchive::new(std::fs::File::open(&to).unwrap()).unwrap();
        let member = other.by_name("a/one.txt").unwrap();
        assert_eq!(member.unix_mode(), Some(0o100_644));
        assert_eq!(member.last_modified().unwrap().year(), 1980);
    }

    #[test]
    fn more_members_than_sixteen_bits_count_get_a_zip64_end_record() {
        let root = tempfile::tempdir().unwrap();
        let to = root.path().join("pkg.zip");
        let mut writer = ZipWriter::new(std::fs::File::create(&to).unwrap());
        for index in 0..70_000 {
            writer.add(&format!("{index:05}"), b"x").unwrap();
        }
        writer.finish().unwrap();

        let vfs = ArchiveVfs::new(root.path());
        let listed = block_on(vfs.read_dir(Path::new("pkg"))).unwrap();
        assert_eq!(listed.len(), 70_000);
        assert_eq!(
            block_on(vfs.read_file(Path::new("pkg/69999"))).unwrap(),
            b"x"
        );
    }

    #[test]
    fn an_offset_past_four_gibibytes_goes_in_the_zip64_field() {
        let entry = Entry {
            name: "a".into(),
            crc32: 0,
            size: 0,
            offset: 5 << 30,
        };
        let record = entry.central_record();
        assert_eq!(record[42..46], [0xff; 4]);
        let mut extra = Vec::new();
        put16(&mut extra, ZIP64_EXTRA_ID);
        put16(&mut extra, 8);
        put64(&mut extra, 5 << 30);
        assert_eq!(record[47..], extra);
        assert_eq!(record[30..32], [12, 0]);
    }
}
