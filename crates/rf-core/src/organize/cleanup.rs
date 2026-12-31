//! The ready-made clean-up of a downloads folder: rules like any other, made on the spot. They run through the same plan,
//! preview and undo as the user's own, and can be added to the user's rules to be changed there.

use std::path::{Path, PathBuf};

use super::rule::{Action, Cmp, Condition, FileKind, Rule, TimeField};

/// What programs are installed from, on any system (a download folder has the other systems' too).
pub const INSTALLER_EXTS: &[&str] = &["exe", "msi", "msix", "msixbundle", "appx", "appxbundle", "dmg", "pkg", "deb", "rpm", "appimage"];

/// Projects, presets and instruments of music programs. The app's own kinds call them "other".
pub const STUDIO_EXTS: &[&str] = &[
    "flp", "fst", "fsc", "als", "alc", "alp", "adg", "adv", "logicx", "ptx", "cpr", "rpp", "song", "bwproject", "reason", "mid", "midi", "fxp", "fxb", "vstpreset", "aupreset", "nki", "nkm", "nksf",
    "sf2", "sfz", "serumpreset", "vital", "vitalbank", "spf", "spf2",
];

/// How long a file is left where it was downloaded before it is put away.
const SETTLED_DAYS: u32 = 7;
/// An installer is often needed twice in its first weeks (a second computer, a repair).
const INSTALLER_DAYS: u32 = 30;

/// The rules of the clean-up, in the order they are tried. What goes to the Recycle Bin is only what is still there a second time;
/// everything else is moved into folders inside `folder`.
pub fn downloads_rules(folder: &Path, tr: &dyn Fn(&'static str) -> String) -> Vec<Rule> {
    // (the time a file arrived, not the time it was last changed: what comes out of an archive keeps its old time)
    let arrived = |days| Condition::Age { field: TimeField::Created, cmp: Cmp::Greater, days };
    let exts = |list: &[&str]| Condition::Extension { list: list.iter().map(|e| e.to_string()).collect() };
    let rule = |name: String, conditions: Vec<Condition>, action: Action| Rule { name, folder: folder.to_path_buf(), conditions, action, ..Rule::default() };
    let into = |name: String| Action::MoveTo { folder: PathBuf::from(name) };
    vec![
        rule(tr(T!("Aynı dosyanın kopyaları")), vec![Condition::Copy], Action::Recycle),
        rule(tr(T!("Çıkarılmış arşivler")), vec![Condition::Unpacked], Action::Recycle),
        rule(tr(T!("Eski kurulum dosyaları")), vec![exts(INSTALLER_EXTS), arrived(INSTALLER_DAYS)], into(tr(T!("Kurulum dosyaları")))),
        rule(tr(T!("Müzik projeleri ve preset'ler")), vec![exts(STUDIO_EXTS), arrived(SETTLED_DAYS)], into(tr(T!("Müzik projeleri")))),
        rule(
            tr(T!("Türüne göre klasörlere")),
            vec![Condition::Kind { kinds: vec![FileKind::Image, FileKind::Video, FileKind::Audio, FileKind::Document, FileKind::Archive] }, arrived(SETTLED_DAYS)],
            Action::MoveToTemplate { template: "{kind}".into() },
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::organize::plan::{Dest, PlanContext, plan};
    use crate::organize::rule::{DAY_MS, FileFact, ext_of};
    use crate::organize::safety::ProtectedPaths;

    fn id(s: &'static str) -> String {
        s.to_string()
    }

    fn dl() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"C:\Users\Ali\Downloads" } else { "/home/ali/Downloads" })
    }

    fn classify(ext: &str) -> FileKind {
        match ext {
            "jpg" => FileKind::Image,
            "pdf" => FileKind::Document,
            "zip" => FileKind::Archive,
            "mid" => FileKind::Audio,
            "exe" | "lnk" => FileKind::Program,
            _ => FileKind::Other,
        }
    }

    const NOW: i64 = 1_800_000_000_000;

    /// A file that arrived `days` ago but was last changed years before.
    fn file(name: &str, days: i64) -> FileFact {
        FileFact::new(dl().join(name), 1000, NOW - 2000 * DAY_MS, NOW - days * DAY_MS, classify(ext_of(name)))
    }

    /// Where each file goes: the folder's name, "bin", or nothing.
    fn sorted(facts: &[FileFact]) -> Vec<(String, String)> {
        let protected = ProtectedPaths { windows: None, program_files: vec![], user_profile: None, app_data: vec![], app_dirs: vec![], app_files: vec![] };
        let ctx = PlanContext::new(NOW, classify, &|_| false, &protected);
        let p = plan(&downloads_rules(&dl(), &id), facts, &ctx);
        assert!(p.loops.is_empty() && p.unusable.is_empty() && p.skipped.is_empty(), "{p:?}");
        let place = |d: &Dest| match d {
            Dest::Recycle => "bin".to_string(),
            Dest::Move(to) => to.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned(),
        };
        p.steps.iter().map(|s| (s.source.file_name().unwrap().to_string_lossy().into_owned(), place(&s.dest))).collect()
    }

    fn pair(a: &str, b: &str) -> (String, String) {
        (a.to_string(), b.to_string())
    }

    #[test]
    fn every_rule_of_the_clean_up_can_be_used_and_none_runs_unasked() {
        for r in downloads_rules(&dl(), &id) {
            assert_eq!(r.validate(), Ok(()), "{}", r.name);
            assert!(r.enabled && !r.auto && !r.subfolders, "{}", r.name);
        }
    }

    #[test]
    fn only_what_is_there_twice_goes_to_the_bin() {
        for r in downloads_rules(&dl(), &id) {
            if r.action == Action::Recycle {
                assert!(matches!(r.conditions[..], [Condition::Copy] | [Condition::Unpacked]), "{}", r.name);
            }
        }
    }

    #[test]
    fn files_are_put_away_a_week_after_they_arrived() {
        let facts = [file("a.jpg", 8), file("b.jpg", 6), file("c.pdf", 40), file("notes.xyz", 400), file("x.lnk", 400)];
        assert_eq!(sorted(&facts), [pair("a.jpg", "Images"), pair("c.pdf", "Documents")]);
    }

    #[test]
    fn installers_stay_a_month_and_music_projects_have_their_own_folder() {
        let facts = [file("setup.exe", 31), file("new.exe", 29), file("beat.flp", 8), file("melody.mid", 8)];
        assert_eq!(sorted(&facts), [pair("setup.exe", "Kurulum dosyaları"), pair("beat.flp", "Müzik projeleri"), pair("melody.mid", "Müzik projeleri")]);
    }

    #[test]
    fn copies_and_unpacked_archives_go_to_the_bin_however_new() {
        let mut copy = file("a (1).jpg", 0);
        copy.copy_of = Some(dl().join("a.jpg"));
        let mut done = file("pack.zip", 0);
        done.unpacked_to = Some(dl().join("pack"));
        assert_eq!(sorted(&[copy, done, file("b (1).jpg", 0)]), [pair("a (1).jpg", "bin"), pair("pack.zip", "bin")]);
    }
}
