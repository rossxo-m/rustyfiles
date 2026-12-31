//! Archives that are unpacked already: every file in them lies beside them, at the size the archive says.

use std::path::{Component, Path, PathBuf};

use rf_archive::ArchiveEntry;
use rf_core::organize::FileFact;

/// What systems leave in an archive by themselves. Unpackers leave it out, and nobody misses it.
fn is_litter(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    path.starts_with("__MACOSX/") || matches!(&*name, ".ds_store" | "thumbs.db" | "desktop.ini")
}

/// The archives worth opening for this: one file each (a part of a split set says nothing about the others), and none that is
/// more a program or a document than a parcel (jar, vsix, epub).
fn worth_a_look(f: &FileFact) -> bool {
    /// Listing a compressed tar means unpacking it from end to end.
    const TAR_MAX: u64 = 256 << 20;
    let name = f.name.to_lowercase();
    if f.hidden || f.online_only {
        return false;
    }
    if let Some(stem) = name.strip_suffix(".rar") {
        return !stem.rsplit_once(".part").is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) && !rf_win::organize::exists(&f.path.with_extension("r00"));
    }
    if name.ends_with(".zip") {
        return !rf_win::organize::exists(&f.path.with_extension("z01"));
    }
    name.ends_with(".7z") || ([".tar", ".tar.gz", ".tgz", ".tar.xz", ".tar.bz2", ".tar.zst"].iter().any(|s| name.ends_with(s)) && f.size <= TAR_MAX)
}

/// The folder all files of the archive are in: the one named after it, or the archive's own folder ("Extract here", or a
/// folder that was inside it). `size_of` gives a file's size, None when there is no such file.
fn folder_with_all(archive: &Path, entries: &[ArchiveEntry], size_of: &dyn Fn(&Path) -> Option<u64>) -> Option<PathBuf> {
    let files: Vec<&ArchiveEntry> = entries.iter().filter(|e| !e.is_dir && !is_litter(&e.path)).collect();
    // (a link is no file to compare, and a name that leaves the folder was never written as it stands)
    let plain = |e: &&ArchiveEntry| !e.is_link && Path::new(&e.path).components().all(|c| matches!(c, Component::Normal(_)));
    if files.is_empty() || !files.iter().all(plain) {
        return None;
    }
    let here = archive.parent()?;
    let has_all = |dir: &Path| files.iter().all(|e| size_of(&dir.join(&e.path)) == Some(e.size));
    let named = here.join(crate::ops::archive_stem(archive));
    if has_all(&named) {
        return Some(named);
    }
    if !has_all(here) {
        return None;
    }
    // say the one folder it made, if it made one
    let first = |e: &ArchiveEntry| e.path.split_once('/').map(|(d, _)| d.to_string());
    let top = first(files[0]).filter(|t| files.iter().all(|e| first(e).as_deref() == Some(t)));
    Some(top.map_or_else(|| here.to_path_buf(), |t| here.join(t)))
}

/// Fills in [`FileFact::unpacked_to`]. Blocking: it opens every archive among the files.
pub fn find(facts: &mut [FileFact], cancelled: &dyn Fn() -> bool) {
    let size_of = |p: &Path| std::fs::symlink_metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len());
    for f in facts.iter_mut().filter(|f| worth_a_look(f)) {
        if cancelled() {
            return;
        }
        // (one that cannot be listed, for want of a password say, is one we know nothing about)
        let Ok(entries) = rf_archive::list(&f.path) else { continue };
        f.unpacked_to = folder_with_all(&f.path, &entries, &size_of);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_core::organize::FileKind;

    fn file(path: &str, size: u64) -> ArchiveEntry {
        ArchiveEntry { path: path.into(), size, packed: 0, is_dir: path.ends_with('/'), modified_ms: 0, encrypted: false, is_link: false }
    }

    fn look(entries: &[ArchiveEntry], disk: &[(&str, u64)]) -> Option<PathBuf> {
        let dl = Path::new("dl");
        folder_with_all(&dl.join("pack.zip"), entries, &|p| disk.iter().find(|(n, _)| dl.join(n) == p).map(|(_, s)| *s))
    }

    #[test]
    fn an_archive_is_unpacked_when_every_file_is_beside_it() {
        let two = [file("a.txt", 1), file("sub/", 0), file("sub/b.txt", 2)];
        assert_eq!(look(&two, &[("pack/a.txt", 1), ("pack/sub/b.txt", 2)]), Some(Path::new("dl").join("pack")));
        assert_eq!(look(&two, &[("a.txt", 1), ("sub/b.txt", 2)]), Some(PathBuf::from("dl")), "extracted here");
        let one_folder = [file("Kit/a.txt", 1), file("Kit/b.txt", 2)];
        assert_eq!(look(&one_folder, &[("Kit/a.txt", 1), ("Kit/b.txt", 2)]), Some(Path::new("dl").join("Kit")));
    }

    #[test]
    fn an_archive_with_anything_missing_or_changed_is_not() {
        let two = [file("a.txt", 1), file("b.txt", 2)];
        assert_eq!(look(&two, &[("pack/a.txt", 1)]), None, "one file is missing");
        assert_eq!(look(&two, &[("pack/a.txt", 1), ("pack/b.txt", 3)]), None, "one file has another size");
        assert_eq!(look(&two, &[("pack/a.txt", 1), ("b.txt", 2)]), None, "half here and half there is not unpacked");
        assert_eq!(look(&[file("sub/", 0)], &[]), None, "nothing in it to find");
        assert_eq!(look(&[file("../a.txt", 1)], &[("../a.txt", 1)]), None, "a name that leaves the folder");
    }

    #[test]
    fn what_macs_and_windows_add_by_themselves_is_not_missed() {
        let e = [file("a.txt", 1), file("__MACOSX/._a.txt", 9), file(".DS_Store", 9), file("sub/Thumbs.db", 9)];
        assert_eq!(look(&e, &[("pack/a.txt", 1)]), Some(Path::new("dl").join("pack")));
    }

    #[test]
    fn parts_of_split_archives_and_packed_programs_are_left_alone() {
        let fact = |n: &str| FileFact::new(Path::new("dl").join(n), 10, 0, 0, FileKind::Archive);
        for n in ["x.zip", "x.RAR", "x.7z", "x.tar.gz", "x.tgz", "my.party.rar"] {
            assert!(worth_a_look(&fact(n)), "{n}");
        }
        for n in ["x.part1.rar", "x.7z.001", "x.jar", "x.epub", "x.txt.gz", "x.iso"] {
            assert!(!worth_a_look(&fact(n)), "{n}");
        }
        let mut huge = fact("x.tar.gz");
        huge.size = 1 << 30;
        assert!(!worth_a_look(&huge));
        let mut away = fact("x.zip");
        away.online_only = true;
        assert!(!worth_a_look(&away), "opening it would download it");
    }
}
