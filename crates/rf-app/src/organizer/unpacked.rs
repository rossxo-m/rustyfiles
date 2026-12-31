//! Archives that are unpacked already: every file in them lies beside them with the same content.
//!
//! WHY the content and not the size alone: two scans of one page size are the same size, a file can be changed without getting longer, and
//! an unpacker that was stopped can leave a file at its full length with nothing in it. The archive then has the only good one.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use rf_archive::ArchiveEntry;
use rf_core::organize::FileFact;

/// What systems leave in an archive by themselves. Unpackers leave it out, and nobody misses it.
fn is_litter(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    matches!(&*name, ".ds_store" | "thumbs.db" | "desktop.ini")
}

/// The file `__MACOSX/a/._b.txt` holds a Mac's notes about: `a/b.txt`.
fn noted_about(path: &str) -> Option<String> {
    let path = path.strip_prefix("__MACOSX/")?;
    let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
    let name = name.strip_prefix("._")?;
    Some(if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") })
}

/// The archives worth opening for this: one file each (a part of a split set says nothing about the others), and none that is
/// more a program or a document than a parcel (jar, vsix, epub).
pub(super) fn worth_a_look(f: &FileFact) -> bool {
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

/// The members that have to be on the disk for the archive to be unpacked.
///
/// A Mac's notes are not among them, but only beside a file with something in it: an old Mac font is an empty file, and all of the font is
/// in the notes. Anything else in `__MACOSX` was put there by somebody.
fn that_count(entries: &[(ArchiveEntry, Option<u32>)]) -> Vec<&(ArchiveEntry, Option<u32>)> {
    let with_content: HashSet<&str> = entries.iter().filter(|(e, _)| e.is_dir || e.size > 0).map(|(e, _)| e.path.trim_end_matches('/')).collect();
    entries.iter().filter(|(e, _)| !e.is_dir && !is_litter(&e.path) && !noted_about(&e.path).is_some_and(|f| with_content.contains(&*f))).collect()
}

/// A link is no file to compare, and a name that leaves the folder was never written as it stands. (Such a name is not even looked for:
/// it can be one of another computer.)
fn is_plain(e: &ArchiveEntry) -> bool {
    !e.is_link && Path::new(&e.path).components().all(|c| matches!(c, Component::Normal(_)))
}

/// The folder all files of the archive are in: the one named after it, or the archive's own folder ("Extract here", or a
/// folder that was inside it). `size_of` gives a file's size, None when there is no such file, and `sum_of` its checksum; without a
/// `sum_of` the names and sizes decide.
fn folder_with_all(archive: &Path, entries: &[(ArchiveEntry, Option<u32>)], size_of: &dyn Fn(&Path) -> Option<u64>, sum_of: Option<&dyn Fn(&Path) -> Option<u32>>) -> Option<PathBuf> {
    let files = that_count(entries);
    if files.is_empty() || !files.iter().all(|(e, _)| is_plain(e)) {
        return None;
    }
    let here = archive.parent()?;
    // (all the sizes first: they cost nothing, and mostly say no. An empty file has no checksum in a 7z)
    let same = |dir: &Path, (e, sum): &(ArchiveEntry, Option<u32>)| e.size == 0 || sum.is_some() && sum_of.is_none_or(|of| *sum == of(&dir.join(&e.path)));
    let has_all = |dir: &Path| files.iter().all(|(e, _)| size_of(&dir.join(&e.path)) == Some(e.size)) && files.iter().all(|f| same(dir, f));
    let named = here.join(crate::ops::archive_stem(archive));
    if has_all(&named) {
        return Some(named);
    }
    if !has_all(here) {
        return None;
    }
    // say the one folder it made, if it made one
    let first = |e: &ArchiveEntry| e.path.split_once('/').map(|(d, _)| d.to_string());
    let top = first(&files[0].0).filter(|t| files.iter().all(|(e, _)| first(e).as_deref() == Some(t)));
    Some(top.map_or_else(|| here.to_path_buf(), |t| here.join(t)))
}

/// The folder the archive is unpacked in, whole and unchanged; `None` when it is not, and when that cannot be told (it needs a password).
/// Asked right before the archive goes. Blocking: it reads the unpacked files.
pub fn folder_of(archive: &Path, cancelled: &dyn Fn() -> bool) -> Option<PathBuf> {
    look(archive, true, cancelled)
}

/// Without `contents` a file of the same name and size counts as the packed one. That is for a list somebody waits for, never enough to
/// throw the archive away.
fn look(archive: &Path, contents: bool, cancelled: &dyn Fn() -> bool) -> Option<PathBuf> {
    let size_of = rf_win::organize::size_here;
    let here = archive.parent()?;
    let named = here.join(crate::ops::archive_stem(archive));
    // (a first look at each as it comes; what a Mac's notes are worth is told once all of it is known)
    let may_be_missing = |e: &ArchiveEntry| e.is_dir || is_litter(&e.path) || noted_about(&e.path).is_some();
    let mut is_somewhere = |e: &ArchiveEntry| may_be_missing(e) || is_plain(e) && [&*named, here].iter().any(|dir| size_of(&dir.join(&e.path)) == Some(e.size));
    let entries = rf_archive::checksums(archive, cancelled, &mut is_somewhere).ok()??;
    let sum_of = |p: &Path| rf_archive::checksum_of_file(p, cancelled).ok();
    folder_with_all(archive, &entries, &size_of, if contents { Some(&sum_of) } else { None })
}

/// Fills in [`FileFact::unpacked_to`]. Blocking: it opens the archive, and reads the unpacked files if their `contents` are to be compared.
pub fn find(f: &mut FileFact, contents: bool, cancelled: &dyn Fn() -> bool) {
    if worth_a_look(f) {
        f.unpacked_to = look(&f.path, contents, cancelled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_core::organize::FileKind;

    fn file(path: &str, size: u64) -> ArchiveEntry {
        ArchiveEntry { path: path.into(), size, packed: 0, is_dir: path.ends_with('/'), modified_ms: 0, encrypted: false, is_link: false }
    }

    /// Every file, in the archive and on the disk, has its size as its checksum too.
    fn look(entries: &[ArchiveEntry], disk: &[(&str, u64)]) -> Option<PathBuf> {
        let dl = Path::new("dl");
        let entries: Vec<_> = entries.iter().map(|e| (e.clone(), Some(e.size as u32))).collect();
        let size_of = |p: &Path| disk.iter().find(|(n, _)| dl.join(n) == p).map(|(_, s)| *s);
        folder_with_all(&dl.join("pack.zip"), &entries, &size_of, Some(&|p| size_of(p).map(|s| s as u32)))
    }

    /// A folder with `a.txt` and `b.txt` packed as `pack.zip` beside it and unpacked again, as `pack` and right here.
    fn unpacked(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rf-unpacked-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("pack")).unwrap();
        for dir in [d.join("pack"), d.clone()] {
            std::fs::write(dir.join("a.txt"), "first").unwrap();
            std::fs::write(dir.join("b.txt"), "second").unwrap();
        }
        let files = [d.join("a.txt"), d.join("b.txt")];
        rf_archive::compress(&files, &d.join("pack.zip"), rf_archive::Format::Zip, 1, &mut |_| {}, &|| false).unwrap();
        d
    }

    #[test]
    fn a_file_changed_without_getting_longer_keeps_its_archive() {
        let d = unpacked("changed");
        let look = || folder_of(&d.join("pack.zip"), &|| false);
        assert_eq!(look(), Some(d.join("pack")));
        std::fs::write(d.join("pack").join("b.txt"), "SECOND").unwrap();
        assert_eq!(look(), Some(d.clone()), "the ones right here are still the same");
        std::fs::write(d.join("a.txt"), "\0\0\0\0\0").unwrap();
        assert_eq!(look(), None);
        // the list of a preview shows it still; it stays all the same, since this is asked again before it goes
        assert_eq!(super::look(&d.join("pack.zip"), false, &|| false), Some(d.join("pack")));
        assert!(!rf_win::organize::is_elsewhere(&d.join("pack.zip"), &d.join("pack"), folder_of, &|| false));
        assert_eq!(folder_of(&d.join("no.zip"), &|| false), None);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_member_without_a_checksum_is_not_taken_for_the_file_on_the_disk() {
        let dl = Path::new("dl");
        let with = |sum| folder_with_all(&dl.join("p.zip"), &[(file("a.txt", 5), sum)], &|_| Some(5), Some(&|_| Some(7)));
        assert!(with(Some(7)).is_some());
        assert_eq!(with(Some(8)), None);
        assert_eq!(with(None), None);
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
        let e = [file("sub/", 0), file("sub/a.txt", 1), file("__MACOSX/._sub", 9), file("__MACOSX/sub/._a.txt", 9)];
        assert_eq!(look(&e, &[("pack/sub/a.txt", 1)]), Some(Path::new("dl").join("pack")));
    }

    #[test]
    fn what_only_the_mac_folder_of_an_archive_holds_is_missed() {
        let disk = [("pack/a.txt", 1), ("pack/Font", 0)];
        assert_eq!(look(&[file("a.txt", 1), file("__MACOSX/notes.pdf", 9)], &disk), None);
        assert_eq!(look(&[file("a.txt", 1), file("__MACOSX/._gone.txt", 9)], &disk), None, "notes about no file");
        // an old Mac font: the file is empty, the font is in the notes
        let font = [file("a.txt", 1), file("Font", 0), file("__MACOSX/._Font", 9000)];
        assert_eq!(look(&font, &disk), None);
        assert_eq!(look(&font, &[("pack/a.txt", 1), ("pack/Font", 0), ("pack/__MACOSX/._Font", 9000)]), Some(Path::new("dl").join("pack")));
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
