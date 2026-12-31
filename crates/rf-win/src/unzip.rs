//! The unzip programs the user has (7-Zip, WinRAR, Bandizip, PeaZip). rustyfiles reads the common archives itself. One of these is
//! started when the user asks for it by name, and for the types only they read: a `.cab`, a `.dmg`, an installer's `.msi`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What 7-Zip reads and `rf_archive` does not.
pub const MORE: &[&str] = &[
    "cab", "arj", "lzh", "lha", "z", "lzma", "wim", "swm", "esd", "msi", "msp", "deb", "rpm", "cpio", "xar", "pkg", "dmg", "hfs", "chm", "vhd", "vhdx", "vmdk", "vdi",
    "qcow2", "squashfs", "img", "msix", "appx", "xpi", "crx", "ipa", "whl", "war",
];

/// A program that opens archives in a window of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unzipper {
    pub name: &'static str,
    pub exe: PathBuf,
    /// Those of [`MORE`] it reads.
    more: &'static [&'static str],
    /// Its program that extracts with a small window of its own: how far it is, a password it needs, what went wrong. 7-Zip's alone.
    extractor: Option<PathBuf>,
}

const PROGRAMS: &[(&str, &str, &[&str])] = &[
    ("7-Zip", "7zFM.exe", MORE),
    ("WinRAR", "WinRAR.exe", &["cab", "arj", "lzh", "lha", "z"]),
    ("Bandizip", "Bandizip.exe", &["cab", "arj", "lzh", "lha", "z", "lzma", "wim"]),
    ("PeaZip", "peazip.exe", MORE),
];

/// The ones on this computer. Looked for once, by a thread at the start so that no menu waits for the disk. A program installed later is
/// there after a restart, as WinRAR is for making a RAR.
pub fn installed() -> &'static [Unzipper] {
    static FOUND: OnceLock<Vec<Unzipper>> = OnceLock::new();
    FOUND.get_or_init(|| {
        let folders: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"].iter().filter_map(std::env::var_os).map(PathBuf::from).collect();
        find(&folders, crate::runcmd::app_paths_lookup)
    })
}

/// Where a program told Windows it is, else its usual folder in one of `folders`.
fn find(folders: &[PathBuf], registered: impl Fn(&str) -> Option<PathBuf>) -> Vec<Unzipper> {
    let usual = |name: &str, exe: &str| folders.iter().flat_map(|f| [f.join(name).join(exe), f.join("Programs").join(name).join(exe)]).find(|p| p.is_file());
    PROGRAMS
        .iter()
        .filter_map(|&(name, exe, more)| {
            let exe = registered(exe).filter(|p| p.is_file()).or_else(|| usual(name, exe))?;
            let extractor = (name == "7-Zip").then(|| exe.with_file_name("7zG.exe")).filter(|p| p.is_file());
            Some(Unzipper { name, exe, more, extractor })
        })
        .collect()
}

fn ext(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Whether this is an archive that only a program of [`installed`] reads, by its name.
pub fn only_elsewhere(path: &Path) -> bool {
    MORE.contains(&&*ext(path))
}

impl Unzipper {
    /// Whether it opens this archive: every one we read ourselves, and those of the others it knows.
    pub fn reads(&self, archive: &Path) -> bool {
        !only_elsewhere(archive) || self.more.contains(&&*ext(archive))
    }
}

fn extractor() -> Option<&'static Path> {
    installed().iter().find_map(|u| u.extractor.as_deref())
}

pub fn can_extract() -> bool {
    extractor().is_some()
}

/// Extracts each archive with 7-Zip into a new folder of its name beside it, one after the other. Blocks until the last one is done.
pub fn extract(archives: &[PathBuf]) -> anyhow::Result<()> {
    let program = extractor().ok_or_else(|| anyhow::anyhow!("7-Zip is not installed"))?;
    for archive in archives {
        let stem = archive.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let to = crate::fileops::unique_name(archive.parent().unwrap_or(Path::new("")), &stem, "");
        let status = extraction(program, archive, &to).status()?;
        // (7-Zip has said itself what was wrong; 255 is its "cancelled": the user does not want the ones after it either)
        match status.code() {
            Some(255) => break,
            Some(0) => {}
            code => log::warn!("7-Zip ended with {code:?} for {archive:?}"),
        }
    }
    Ok(())
}

fn extraction(program: &Path, archive: &Path, to: &Path) -> std::process::Command {
    let mut out = std::ffi::OsString::from("-o");
    out.push(to);
    let mut c = std::process::Command::new(program);
    // -spe: an archive that has everything in one folder of its own name does not become a folder in a folder
    // --: a name that starts with a dash or an @ is a name
    c.arg("x").arg(out).arg("-spe").arg("--").arg(archive);
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rf-unzip-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn an_unzip_program_is_found_where_it_says_it_is_or_in_its_usual_folder() {
        let d = dir("find");
        let at = |p: &str| {
            let p = d.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
            p
        };
        let (moved, usual, own) = (at(r"tools\7zFM.exe"), at(r"pf\WinRAR\WinRAR.exe"), at(r"local\Programs\PeaZip\peazip.exe"));
        let gone = d.join(r"old\WinRAR.exe");
        let registered = |exe: &str| match exe {
            "7zFM.exe" => Some(moved.clone()),
            "WinRAR.exe" => Some(gone.clone()),
            _ => None,
        };
        let found = find(&[d.join("pf"), d.join("local")], registered);
        assert_eq!(found.iter().map(|u| (u.name, u.exe.clone())).collect::<Vec<_>>(), [("7-Zip", moved.clone()), ("WinRAR", usual), ("PeaZip", own)]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_program_is_offered_for_the_types_it_reads() {
        let of = |name: &'static str| {
            let &(name, exe, more) = PROGRAMS.iter().find(|p| p.0 == name).unwrap();
            Unzipper { name, exe: exe.into(), more, extractor: None }
        };
        assert!(of("WinRAR").reads(Path::new("a.zip")) && of("WinRAR").reads(Path::new("a.CAB")));
        assert!(!of("WinRAR").reads(Path::new("a.dmg")) && of("7-Zip").reads(Path::new("a.dmg")));
        assert!(only_elsewhere(Path::new("Setup.MSI")) && !only_elsewhere(Path::new("a.zip")) && !only_elsewhere(Path::new("cab")));
    }

    /// With 7-Zip's console program, which takes the same words and shows no window. Nothing to check where 7-Zip is not installed.
    #[test]
    fn seven_zip_extracts_into_the_folder_it_is_given() {
        let Some(program) = installed().iter().find(|u| u.name == "7-Zip").map(|u| u.exe.with_file_name("7z.exe")).filter(|p| p.is_file()) else { return };
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let d = dir("extract");
        let inside = d.join("My pack");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::write(inside.join("kick.wav"), b"boom").unwrap();
        let archive = d.join("My pack.zip");
        let quiet = |c: &mut std::process::Command| c.creation_flags(CREATE_NO_WINDOW).stdout(std::process::Stdio::null()).status().unwrap();
        assert!(quiet(std::process::Command::new(&program).arg("a").arg(&archive).arg(&inside)).success());
        let to = d.join("My pack (2)");
        assert!(quiet(&mut extraction(&program, &archive, &to)).success());
        assert_eq!(std::fs::read(to.join("My pack").join("kick.wav")).or_else(|_| std::fs::read(to.join("kick.wav"))).unwrap(), b"boom");
        let _ = std::fs::remove_dir_all(d);
    }
}
