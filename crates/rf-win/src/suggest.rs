//! What "Open with" offers besides the programs Windows lists for a file's type: the name the file should have had, every installed
//! version of a program that is installed more than once, and the programs of the types next to it.
//!
//! WHY: Windows goes by the extension and by what programs registered, and both fall short. A sound saved without an extension has no
//! program at all. Four versions of FL Studio beside each other leave only the last one installed in the list, though a project
//! belongs in the one it was made with. And a program registers the common types only: one that opens `.aiff` as well as `.wav` is
//! offered for `.wav`.
//!
//! THREAD. [`for_file`] reads the file's start, the disk and the registry: never on the interface's thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::openwith::{self, App};
use crate::thumbs::{self, Bgra};

#[derive(Default)]
pub struct Suggestions {
    /// The name the file should have had, free in its folder: it has no extension, or that of another kind of file.
    pub name: Option<String>,
    /// The installed versions of the program the file is a project of: the one it was saved with first, then the newest.
    pub versions: Vec<Program>,
    /// Programs of the types next to the file's own, each with the type (".wav") [`openwith::invoke`] finds it by.
    pub near: Vec<(App, String)>,
    /// No program says it opens the type. Windows then lists every program there is, and `near` is the better list.
    pub unknown: bool,
}

pub struct Program {
    pub name: String,
    pub exe: String,
    /// The file was saved with this version.
    pub made_with: bool,
    pub icon: Option<Bgra>,
}

/// The most programs of other types offered.
const NEAR_MAX: usize = 6;

pub fn for_file(path: &Path) -> Suggestions {
    // (reading a file that is only online would download it)
    if !path.is_file() || thumbs::is_online_only_path(path) {
        return Suggestions::default();
    }
    let ext = rf_core::openrules::type_ext(path).unwrap_or_default().to_lowercase();
    let head = crate::docs::head(path).unwrap_or_default();
    let real = rf_core::filetype::true_ext(&ext, &head);
    let near = near_types(&ext, real, &head);
    Suggestions {
        name: real.and_then(|real| right_name(path, &ext, real)),
        versions: FAMILIES.iter().find(|f| f.exts.contains(&&*ext)).map(|f| installed(f, &head)).unwrap_or_default(),
        near: programs_of(&near, recommended),
        unknown: ext.is_empty() || recommended(&format!(".{ext}")).is_empty(),
    }
}

/// `song` or `song.jpg` that is a WAV: `song.wav`, or `song (2).wav` when that name is taken.
fn right_name(path: &Path, ext: &str, real: &str) -> Option<String> {
    let stem = if ext.is_empty() { path.file_name()? } else { path.file_stem()? }.to_string_lossy();
    let to = crate::fileops::unique_name(path.parent()?, stem.trim_end_matches('.'), &format!(".{real}"));
    Some(to.file_name()?.to_string_lossy().into_owned())
}

/// The types whose programs are likely to open this file too. What the bytes say it is comes first; a file nothing is known of but that
/// is text can be read in what reads a `.txt`.
fn near_types(ext: &str, real: Option<&'static str>, head: &[u8]) -> Vec<&'static str> {
    use rf_core::filetype::kin;
    let mut types: Vec<&'static str> = real.into_iter().collect();
    types.extend(kin(real.unwrap_or(ext)).iter().filter(|t| Some(**t) != real));
    if types.is_empty() && reads_as_text(head) {
        types.push("txt");
    }
    types.retain(|t| *t != ext);
    types
}

fn reads_as_text(head: &[u8]) -> bool {
    // (a letter of several bytes can be cut in two at the end of what was read)
    let whole = std::str::from_utf8(head).map_or_else(|e| e.error_len().is_none(), |_| true);
    whole && !head.is_empty() && !head.contains(&0)
}

/// The programs of `types`, each once. Only programs with a file of their own: an app from the Store refuses a type it did not name.
fn programs_of(types: &[&str], list: impl Fn(&str) -> Vec<App>) -> Vec<(App, String)> {
    let mut out: Vec<(App, String)> = Vec::new();
    for ext in types.iter().map(|t| format!(".{t}")) {
        for app in list(&ext) {
            if out.len() < NEAR_MAX && app.id.to_lowercase().ends_with(".exe") && !out.iter().any(|(a, _)| a.id.eq_ignore_ascii_case(&app.id)) {
                out.push((app, ext.clone()));
            }
        }
    }
    out
}

/// [`openwith::recommended`], remembered for a few minutes: the same few types are asked for again with every menu.
fn recommended(ext: &str) -> Vec<App> {
    static KNOWN: LazyLock<Mutex<HashMap<String, (Instant, Vec<App>)>>> = LazyLock::new(Default::default);
    const KEPT: Duration = Duration::from_secs(300);
    // (not held while Windows is asked: another menu must not wait for this one)
    let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, apps)) = known().get(ext)
        && at.elapsed() < KEPT
    {
        return apps.clone();
    }
    let apps = openwith::recommended(ext);
    known().insert(ext.to_string(), (Instant::now(), apps.clone()));
    apps
}

// ---------------------------------------------------------------- programs installed in several versions

/// A program whose versions are installed beside each other, each in a folder of its own.
struct Family {
    exts: &'static [&'static str],
    /// An environment variable, and the folder below it the versions are in.
    roots: &'static [(&'static str, &'static str)],
    /// What the folder of a version starts with ("FL Studio 2025"), and what goes before that name to say the program's.
    folder: &'static str,
    title: &'static str,
    /// Where the program is in that folder, the first that is there; `{}` is its name.
    exes: &'static [&'static str],
    /// How many of a version's numbers have to be the same for a file to be "saved with" it.
    parts: usize,
}

const FAMILIES: &[Family] = &[
    Family {
        exts: &["flp"],
        roots: &[("ProgramFiles", "Image-Line"), ("ProgramFiles(x86)", "Image-Line")],
        folder: "FL Studio ",
        title: "",
        exes: &["FL64.exe", "FL.exe"],
        parts: 1,
    },
    Family {
        exts: &["als", "alc"],
        roots: &[("ProgramData", "Ableton")],
        folder: "Live ",
        title: "Ableton ",
        exes: &[r"Program\{}.exe"],
        parts: 1,
    },
    Family {
        exts: &["blend"],
        roots: &[("ProgramFiles", "Blender Foundation")],
        folder: "Blender ",
        title: "",
        exes: &["blender-launcher.exe", "blender.exe"],
        parts: 2,
    },
];

fn installed(family: &Family, head: &[u8]) -> Vec<Program> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for (var, below) in family.roots {
        // (the two program folders are one on a 32-bit Windows)
        if let Some(root) = std::env::var_os(var).map(|v| Path::new(&v).join(below)).filter(|r| !roots.contains(r)) {
            roots.push(root);
        }
    }
    let mut found = versions_in(family, &roots, &saved_with(head), |exe| crate::bench::exe_version(exe));
    for p in &mut found {
        p.icon = thumbs::get_image(Path::new(&p.exe), 32, thumbs::Kind::Icon).ok();
    }
    found
}

/// The versions of `family` in `roots`, newest first; the first that has the numbers of `saved` goes in front of them.
fn versions_in(family: &Family, roots: &[PathBuf], saved: &[u32], version_of: impl Fn(&Path) -> Option<String>) -> Vec<Program> {
    let mut found: Vec<(Vec<u32>, Program)> = Vec::new();
    for dir in roots.iter().filter_map(|r| std::fs::read_dir(r).ok()).flatten().flatten() {
        let folder = dir.file_name().to_string_lossy().into_owned();
        if !folder.starts_with(family.folder) {
            continue;
        }
        let name = format!("{}{folder}", family.title);
        let Some(exe) = family.exes.iter().map(|e| dir.path().join(e.replace("{}", &name))).find(|e| e.is_file()) else { continue };
        let version = version_of(&exe).map(|v| numbers(&v)).unwrap_or_default();
        found.push((version, Program { name, exe: exe.to_string_lossy().into_owned(), made_with: false, icon: None }));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.name.cmp(&a.1.name)));
    let same = |v: &[u32]| saved.len() >= family.parts && v.get(..family.parts) == saved.get(..family.parts);
    if let Some(at) = found.iter().position(|(v, _)| same(v)) {
        found[at].1.made_with = true;
        found[..=at].rotate_right(1);
    }
    found.into_iter().map(|(_, p)| p).collect()
}

/// The version of its program a file was saved with, by its first bytes; empty when they do not say.
fn saved_with(head: &[u8]) -> Vec<u32> {
    if let Some(blend) = head.strip_prefix(b"BLENDER") {
        // "BLENDER-v402", and "BLENDER17-01v0500" since 5.0: hundreds are the version, the rest is what follows the dot
        let at = blend.iter().take(12).position(|b| b.eq_ignore_ascii_case(&b'v')).map_or(blend.len(), |i| i + 1);
        let digits = blend[at..].iter().take(4).take_while(|b| b.is_ascii_digit());
        let n = digits.fold(0, |n, d| n * 10 + u32::from(d - b'0'));
        return if n > 0 { vec![n / 100, n % 100] } else { Vec::new() };
    }
    crate::docs::saved_with(head).map(|v| numbers(&v)).unwrap_or_default()
}

/// "25.2.5.5319" as its numbers.
fn numbers(version: &str) -> Vec<u32> {
    version.split('.').map_while(|p| p.trim().parse().ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rf-suggest-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(path: PathBuf) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    fn app(id: &str) -> App {
        App { name: id.into(), id: id.into(), icon_location: String::new(), icon_index: 0, icon: None }
    }

    #[test]
    fn a_project_is_offered_the_version_it_was_saved_with_first_and_then_the_newest() {
        let root = dir("versions");
        for (folder, exe) in [("FL Studio 20", "FL64.exe"), ("FL Studio 2024", "FL64.exe"), ("FL Studio 2026", "FL.exe"), ("FL Studio ASIO", "readme.txt"), ("Other 9", "FL64.exe")] {
            put(root.join(folder).join(exe));
        }
        let version = |exe: &Path| {
            let folder = exe.parent()?.file_name()?.to_string_lossy().into_owned();
            Some(folder.strip_prefix("FL Studio ")?.replace("2024", "24.2.2").replace("2026", "26.0.1").replace("20", "20.9.2"))
        };
        let names = |saved: &[u32]| -> Vec<(String, bool)> {
            versions_in(&FAMILIES[0], &[root.clone(), root.join("not there")], saved, version).into_iter().map(|p| (p.name, p.made_with)).collect()
        };
        let row = |name: &str, made_with| (name.to_string(), made_with);
        assert_eq!(names(&[24, 1]), [row("FL Studio 2024", true), row("FL Studio 2026", false), row("FL Studio 20", false)]);
        assert_eq!(names(&[12, 5]), [row("FL Studio 2026", false), row("FL Studio 2024", false), row("FL Studio 20", false)], "that one is gone");
        assert_eq!(names(&[]).len(), 3, "the project does not say");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ableton_live_is_found_where_it_installs_itself_and_not_in_its_updater_s_folder() {
        let root = dir("live");
        put(root.join(r"Live 12 Suite\Program\Ableton Live 12 Suite.exe"));
        put(root.join(r".Live 12 Suite_updated\Program\Ableton Live 12 Suite.exe"));
        let found = versions_in(&FAMILIES[1], std::slice::from_ref(&root), &[12, 1], |_| Some("12.2.0".into()));
        assert_eq!(found.iter().map(|p| (&*p.name, p.made_with)).collect::<Vec<_>>(), [("Ableton Live 12 Suite", true)]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_blender_file_says_its_version() {
        assert_eq!(saved_with(b"BLENDER-v402REND"), [4, 2]);
        assert_eq!(saved_with(b"BLENDER_V279"), [2, 79]);
        assert_eq!(saved_with(b"BLENDER17-01v0500REND"), [5, 0]);
        assert!(saved_with(b"BLENDER").is_empty());
        assert!(saved_with(b"").is_empty());
    }

    #[test]
    fn a_file_without_its_extension_gets_a_name_that_is_free() {
        let d = dir("names");
        put(d.join("song"));
        put(d.join("song.jpg"));
        assert_eq!(right_name(&d.join("song"), "", "wav").as_deref(), Some("song.wav"));
        assert_eq!(right_name(&d.join("song"), "", "jpg").as_deref(), Some("song (2).jpg"));
        assert_eq!(right_name(&d.join("song.jpg"), "jpg", "wav").as_deref(), Some("song.wav"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_rare_type_is_offered_the_programs_of_the_common_ones_of_its_kind() {
        assert_eq!(near_types("aiff", None, b"FORM\0\0\0\0AIFF"), ["wav", "mp3"]);
        assert_eq!(near_types("mp3", None, b"ID3"), ["wav"], "its own programs are listed already");
        assert_eq!(near_types("", Some("wav"), b"RIFF"), ["wav", "mp3"], "what it is comes first");
        assert_eq!(near_types("qqq", None, b"plain words"), ["txt"]);
        assert_eq!(near_types("qqq", None, "caf\u{e9}".as_bytes().split_last().unwrap().1), ["txt"], "a letter is cut in two");
        assert!(near_types("qqq", None, b"\0\x01\x02").is_empty());
        assert!(near_types("txt", None, b"plain words").is_empty());
    }

    #[test]
    fn a_program_of_two_types_is_listed_once_and_a_store_app_not_at_all() {
        let list = |ext: &str| match ext {
            ".wav" => vec![app(r"C:\a\Player.exe"), app("Some.App_8wekyb3d8bbwe!App")],
            _ => vec![app(r"C:\A\player.EXE"), app(r"C:\b\editor.exe")],
        };
        let found = programs_of(&["wav", "mp3"], list);
        assert_eq!(found.iter().map(|(a, e)| (&*a.id, &**e)).collect::<Vec<_>>(), [(r"C:\a\Player.exe", ".wav"), (r"C:\b\editor.exe", ".mp3")]);
    }
}
