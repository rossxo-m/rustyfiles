//! The checksum of every file in an archive, to tell whether the very same files lie on the disk as well.

use std::cell::Cell;
use std::io::{self, Read};
use std::path::Path;
use std::rc::Rc;

use anyhow::{Context, Result, ensure};

use super::{ArchiveEntry, CHUNK, Cancelled, Kind, LIST_TAR_MAX, is_tar, kind_of, open_stream, own_entries, without_dot_root};

/// A tar is read from end to end for its checksums. One that unpacks to more than this is given up.
const UNPACKED_MAX: u64 = 8 << 30;

/// The members of a ZIP, 7z, RAR or tar, each with the CRC-32 of its content; `None` for one that has none to compare (an encrypted
/// file, a link). Only a tar has to be unpacked for it, the others have them in their directory.
///
/// `goes_on` is asked about each member as it comes. After a "no" nothing more is read and the answer is `None`: whoever looks for the
/// files on the disk is done with a big archive at the first one that is not there.
pub fn checksums(path: &Path, cancelled: &dyn Fn() -> bool, goes_on: &mut dyn FnMut(&ArchiveEntry) -> bool) -> Result<Option<Vec<(ArchiveEntry, Option<u32>)>>> {
    let kind = kind_of(path).context("not an archive")?;
    if is_tar(kind) {
        return of_tar(kind, path, cancelled, goes_on);
    }
    ensure!(matches!(kind, Kind::Zip | Kind::SevenZ | Kind::Rar), "no checksums in this type");
    let archive = rarchive::Archive::open(path).map_err(crate::own::map_err)?;
    let sums = archive.entries().iter().map(|e| e.crc32.filter(|_| !e.encrypted && !e.is_link));
    let mut out = Vec::new();
    for (entry, sum) in own_entries(&archive).into_iter().zip(sums) {
        let Some(entry) = without_dot_root(vec![entry]).pop() else { continue };
        if !goes_on(&entry) {
            return Ok(None);
        }
        out.push((entry, sum));
    }
    Ok(Some(out))
}

fn of_tar(kind: Kind, path: &Path, cancelled: &dyn Fn() -> bool, goes_on: &mut dyn FnMut(&ArchiveEntry) -> bool) -> Result<Option<Vec<(ArchiveEntry, Option<u32>)>>> {
    let stream = Watched { inner: open_stream(kind, path, Rc::new(Cell::new(0)))?, left: UNPACKED_MAX, cancelled };
    let mut tar = tar::Archive::new(stream);
    let mut names = crate::names::TarNames::default();
    let mut out = Vec::new();
    for e in tar.entries()? {
        let mut e = e?;
        // (of every entry, also one that is left out)
        let name = names.name(&e.path_bytes());
        let t = e.header().entry_type();
        let file = t.is_file() || t.is_contiguous();
        // a second name and a file with holes are not compared: they count as links, which are never "there as well"
        let is_link = t.is_symlink() || t.is_hard_link() || t.is_gnu_sparse();
        let name = name.trim_start_matches("./");
        if !(file || t.is_dir() || is_link) || name.is_empty() || name == "." {
            continue;
        }
        ensure!(out.len() < LIST_TAR_MAX, "too many entries");
        let size = if file { e.size() } else { 0 };
        let entry = ArchiveEntry { path: name.to_string(), size, packed: 0, is_dir: t.is_dir(), modified_ms: 0, encrypted: false, is_link };
        if !goes_on(&entry) {
            return Ok(None);
        }
        let sum = if file { Some(sum_of(&mut e, size)?) } else { None };
        out.push((entry, sum));
    }
    Ok(Some(out))
}

/// The CRC-32 of a file on the disk, as [`checksums`] gives it. Blocking: the whole file is read.
pub fn checksum_of_file(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<u32> {
    let f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    sum_of(&mut Watched { inner: f, left: u64::MAX, cancelled }, size)
}

fn sum_of(r: &mut impl Read, size: u64) -> Result<u32> {
    let mut sum = crc32fast::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let mut read = 0u64;
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sum.update(&buf[..n]);
        read += n as u64;
    }
    // (cut off: the sum of a part says nothing about the whole)
    ensure!(read == size, "shorter than it says");
    Ok(sum.finalize())
}

/// Ends with an error, never as if the data were over, when it is cancelled or too long: a tar cut off between two files would pass for a
/// whole one with fewer files.
struct Watched<'a, R> {
    inner: R,
    left: u64,
    cancelled: &'a dyn Fn() -> bool,
}

impl<R: Read> Read for Watched<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.cancelled)() {
            return Err(io::Error::other(Cancelled));
        }
        let n = self.inner.read(buf)?;
        self.left = self.left.checked_sub(n as u64).ok_or_else(|| io::Error::other("unpacks to too much"))?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Format;

    #[test]
    fn every_type_gives_the_checksums_of_what_was_packed() {
        let dir = std::env::temp_dir().join(format!("rf-checksums-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("pack");
        std::fs::create_dir_all(pack.join("sub")).unwrap();
        // (more than one read long)
        let long: Vec<u8> = (0..700_000u32).map(|n| (n % 251) as u8).collect();
        std::fs::write(pack.join("a.txt"), b"first").unwrap();
        std::fs::write(pack.join("sub").join("b.bin"), &long).unwrap();
        for (format, name) in [(Format::Zip, "p.zip"), (Format::SevenZ, "p.7z"), (Format::Tar, "p.tar"), (Format::TarGz, "p.tar.gz")] {
            let to = dir.join(name);
            crate::compress(std::slice::from_ref(&pack), &to, format, 1, &mut |_| {}, &|| false).unwrap();
            let all = checksums(&to, &|| false, &mut |_| true).unwrap().unwrap();
            let of = |path: &str| all.iter().find(|(e, _)| e.path == path).unwrap_or_else(|| panic!("{name}: {all:?}")).1;
            assert_eq!(of("pack/a.txt"), Some(crc32fast::hash(b"first")), "{name}");
            assert_eq!(of("pack/sub/b.bin"), Some(crc32fast::hash(&long)), "{name}");
            assert_eq!(checksum_of_file(&pack.join("sub").join("b.bin"), &|| false).unwrap(), crc32fast::hash(&long));
            assert_eq!(checksums(&to, &|| false, &mut |e| e.is_dir).unwrap(), None, "{name}: the first file is not wanted");
        }
        assert!(checksums(&dir.join("p.tar.gz"), &|| true, &mut |_| true).is_err(), "cancelled");
        // cut off in the middle: an error, not an archive with fewer files
        let tar = std::fs::read(dir.join("p.tar")).unwrap();
        std::fs::write(dir.join("cut.tar"), &tar[..tar.len() / 2]).unwrap();
        assert!(checksums(&dir.join("cut.tar"), &|| false, &mut |_| true).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_unpacks_to_too_much_ends_with_an_error() {
        let mut r = Watched { inner: io::repeat(0), left: 10, cancelled: &|| false };
        assert!(r.read(&mut [0; 8]).is_ok());
        assert!(r.read(&mut [0; 8]).is_err());
    }
}
