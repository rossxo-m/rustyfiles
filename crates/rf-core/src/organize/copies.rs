//! Which file a name says it is a copy of: `report (1).pdf` is a second download of `report.pdf`, `report - Copy.pdf` one
//! made by hand. Names only: whether the two really hold the same is for the caller to read.

use super::rule::{ext_of, stem_of};
use crate::entry::fold_case;

/// The word Explorer puts after " - " (and Finder after a space), in the languages the app is used in.
const COPY_WORDS: &[&str] = &["copy", "kopya", "kopie", "copie", "copia", "cópia", "kopia", "копия", "копія", "コピー", "副本", "複製", "복사본"];

/// A number bigger than this is part of the name ("Budget (2024).xlsx") rather than a count of copies: only the name without it
/// is tried then.
const MOST_COPIES: u32 = 50;

/// "report (2)" -> ("report", " ", 2). Firefox leaves the space out: "report(2)".
fn numbered(stem: &str) -> Option<(&str, &str, u32)> {
    let (base, digits) = stem.strip_suffix(')')?.rsplit_once('(')?;
    let n = digits.bytes().all(|b| b.is_ascii_digit()).then(|| digits.parse::<u32>().ok())??;
    let short = base.strip_suffix(' ').unwrap_or(base);
    (n > 0 && !short.trim().is_empty()).then_some((short, &base[short.len()..], n))
}

/// "report - Copy" -> "report".
fn hand_copied(stem: &str) -> Option<&str> {
    let (base, word) = stem.rsplit_once(' ')?;
    let base = base.strip_suffix(" -").unwrap_or(base);
    (COPY_WORDS.contains(&fold_case(word).as_str()) && !base.trim().is_empty()).then_some(base)
}

/// The names `name` may be a copy of, the likeliest original first; empty for a name that does not look like a copy's. Every one
/// of them is "earlier" than `name`, so two files are never each other's copy and one of a set always stays.
pub fn copy_sources(name: &str) -> Vec<String> {
    let ext = ext_of(name);
    let with_ext = |stem: &str| if ext.is_empty() { stem.to_string() } else { format!("{stem}.{ext}") };
    let mut out = Vec::new();
    let mut stem = stem_of(name);
    loop {
        if let Some((base, gap, n)) = numbered(stem) {
            out.push(with_ext(base));
            if n <= MOST_COPIES {
                out.extend((1..n).map(|k| with_ext(&format!("{base}{gap}({k})"))));
            }
            stem = base;
        } else if let Some(base) = hand_copied(stem) {
            out.push(with_ext(base));
            stem = base;
        } else {
            return out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_numbered_download_points_at_the_original_and_the_earlier_copies() {
        assert_eq!(copy_sources("rapor (1).pdf"), ["rapor.pdf"]);
        assert_eq!(copy_sources("rapor (3).pdf"), ["rapor.pdf", "rapor (1).pdf", "rapor (2).pdf"]);
        assert_eq!(copy_sources("rapor(1).pdf"), ["rapor.pdf"], "Firefox leaves the space out");
        assert_eq!(copy_sources("x.tar (1).gz"), ["x.tar.gz"]);
        assert_eq!(copy_sources("LICENSE (1)"), ["LICENSE"]);
    }

    #[test]
    fn a_copy_made_by_hand_points_at_the_original() {
        assert_eq!(copy_sources("rapor - Copy.pdf"), ["rapor.pdf"]);
        assert_eq!(copy_sources("rapor - Kopya.pdf"), ["rapor.pdf"]);
        assert_eq!(copy_sources("rapor copy.pdf"), ["rapor.pdf"]);
        assert_eq!(copy_sources("rapor - Copy (2).pdf"), ["rapor - Copy.pdf", "rapor - Copy (1).pdf", "rapor.pdf"]);
    }

    #[test]
    fn ordinary_names_are_no_copies() {
        for n in ["rapor.pdf", "(1).pdf", " (1).pdf", "rapor (son).pdf", "rapor (0).pdf", "rapor ().pdf", "copy.pdf", "photocopy.pdf", "v(1", ""] {
            assert!(copy_sources(n).is_empty(), "{n:?}: {:?}", copy_sources(n));
        }
    }

    #[test]
    fn a_year_in_brackets_only_points_at_the_name_without_it() {
        assert_eq!(copy_sources("Budget (2024).xlsx"), ["Budget.xlsx"]);
    }

    #[test]
    fn a_name_is_never_among_its_own_sources() {
        for n in ["a (2).txt", "a - Copy (2).txt", "a (1) (1).txt", "a copy copy.txt"] {
            assert!(!copy_sources(n).iter().any(|s| s == n), "{n}");
        }
    }
}
