//! What a file is by its first bytes, whatever its name says.
//!
//! WHY: a download can come without an extension or with a wrong one (a picture saved as `image`, a WebP called `.jpg`). Windows goes by
//! the name alone, so such a file has no program, no preview and no thumbnail. Pure: the caller reads the bytes.

/// How much of a file's start [`ext_of`] looks at.
pub const HEAD: usize = 4096;

/// Where a mark is, its bytes, and the extension files of the type have.
const MARKS: &[(usize, &[u8], &str)] = &[
    (0, b"\x89PNG\r\n\x1a\n", "png"),
    (0, b"\xff\xd8\xff", "jpg"),
    (0, b"GIF87a", "gif"),
    (0, b"GIF89a", "gif"),
    (0, b"II*\0", "tif"),
    (0, b"MM\0*", "tif"),
    (0, b"8BPS", "psd"),
    (0, b"%PDF-", "pdf"),
    (0, b"{\\rtf", "rtf"),
    (0, b"7z\xbc\xaf\x27\x1c", "7z"),
    (0, b"Rar!\x1a\x07", "rar"),
    (0, b"\x1f\x8b\x08", "gz"),
    (0, b"BZh", "bz2"),
    (0, b"\xfd7zXZ\0", "xz"),
    (0, b"\x28\xb5\x2f\xfd", "zst"),
    (0, b"MSCF\0\0\0\0", "cab"),
    (257, b"ustar", "tar"),
    (0, b"fLaC", "flac"),
    (0, b"OggS", "ogg"),
    (0, b"ID3", "mp3"),
    (0, b"MThd", "mid"),
    (0, b"FLhd", "flp"),
    (0, b"CcnK", "fxp"),
    (0, b"SQLite format 3\0", "db"),
    (0, b"glTF\x02\0\0\0", "glb"),
    (0, b"BLENDER", "blend"),
    (0, b"OTTO", "otf"),
    (0, b"\0\x01\0\0\0", "ttf"),
    (0, b"wOFF", "woff"),
    (0, b"wOF2", "woff2"),
    (0, b"d8:announce", "torrent"),
    (0, b"MZ", "exe"),
    (0, b"L\0\0\0\x01\x14\x02\0", "lnk"),
];

/// Extensions of one kind of file: a name that has one of them is not wrong when the bytes say another of the same line.
const FAMILIES: &[&[&str]] = &[
    &["png", "apng"],
    &["jpg", "jpeg", "jpe", "jfif"],
    &["gif"],
    &["webp"],
    &["bmp"],
    &["tif", "tiff"],
    &["psd", "psb"],
    &["pdf"],
    &["rtf"],
    &["zip", "docx", "xlsx", "pptx", "epub", "jar"],
    &["7z"],
    &["rar"],
    &["gz", "tgz"],
    &["flac"],
    &["ogg", "oga", "ogv", "opus"],
    &["mp3"],
    &["wav"],
    &["avi"],
    &["mid", "midi"],
    &["mp4", "m4v", "m4a", "m4b", "mov", "3gp", "heic", "heif", "avif"],
    &["mkv", "webm", "mka"],
];

/// Types whose "opening" runs something. A file is never offered as one of these because of its bytes: a program that calls itself
/// `photo.jpg` is just what that must not start.
const RUNS: &[&str] = &["exe", "lnk", "jar"];

/// The usual extension of the type the first bytes are the mark of, `None` when they are nobody's here.
pub fn ext_of(head: &[u8]) -> Option<&'static str> {
    let has = |part: &[u8]| head[..head.len().min(HEAD)].windows(part.len()).any(|w| w == part);
    if head.starts_with(b"RIFF") {
        return match head.get(8..12)? {
            b"WAVE" => Some("wav"),
            b"AVI " => Some("avi"),
            b"WEBP" => Some("webp"),
            b"sfbk" => Some("sf2"),
            b"NIKS" => Some("nksf"),
            _ => None,
        };
    }
    if head.get(4..8) == Some(b"ftyp") {
        return Some(match head.get(8..12)? {
            b"qt  " => "mov",
            b"M4A " | b"M4B " => "m4a",
            b"heic" | b"heix" | b"mif1" | b"msf1" => "heic",
            b"avif" | b"avis" => "avif",
            _ => "mp4",
        });
    }
    if head.starts_with(b"\x1a\x45\xdf\xa3") {
        return Some(if has(b"webm") { "webm" } else { "mkv" });
    }
    if head.starts_with(b"PK\x03\x04") {
        // What is in the ZIP says which of the many types that are one it is; its first names are enough. Each stands 30 bytes after the
        // mark of its file, and is looked at from its start: `password/` is not Word's `word/`.
        let holds = |name: &[u8]| head.windows(4).enumerate().any(|(i, w)| w == b"PK\x03\x04" && head.get(i + 30..).is_some_and(|n| n.starts_with(name)));
        return Some(match () {
            _ if holds(b"mimetypeapplication/epub+zip") => "epub",
            _ if holds(b"word/") => "docx",
            _ if holds(b"xl/") => "xlsx",
            _ if holds(b"ppt/") => "pptx",
            _ if holds(b"META-INF/MANIFEST.MF") => "jar",
            _ => "zip",
        });
    }
    // (two letters alone would also be the start of a text: the size and the two empty numbers after it are looked at too)
    if head.starts_with(b"BM") && head.get(6..10) == Some(&[0; 4]) {
        return Some("bmp");
    }
    if let Some(&(_, _, ext)) = MARKS.iter().find(|(at, mark, _)| head.get(*at..).is_some_and(|h| h.starts_with(mark))) {
        return Some(ext);
    }
    mp3_frames(head).then_some("mp3")
}

/// An MP3 without a title in front starts with its first frame. Two bytes mark one, which chance gives as well: a second frame has to be
/// where the first one ends.
fn mp3_frames(head: &[u8]) -> bool {
    fn length(h: &[u8]) -> Option<usize> {
        // MPEG 1, layer III
        let [0xff, 0xfa | 0xfb, c, _] = *h.first_chunk::<4>()? else { return None };
        const KBITS: [usize; 16] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0];
        const HERTZ: [usize; 4] = [44_100, 48_000, 32_000, 0];
        let (kbits, hertz) = (KBITS[usize::from(c >> 4)], HERTZ[usize::from(c >> 2 & 3)]);
        (kbits > 0 && hertz > 0).then(|| 144_000 * kbits / hertz + usize::from(c >> 1 & 1))
    }
    length(head).and_then(|n| head.get(n..)).and_then(length).is_some()
}

/// The extension a file's name should have had: it has none, or that of another kind of file. `None` when the name fits, when nothing is
/// sure (an extension not known here may well be a type of its own that is a ZIP inside), and for what would run.
pub fn true_ext(ext: &str, head: &[u8]) -> Option<&'static str> {
    let real = ext_of(head).filter(|e| !RUNS.contains(e))?;
    if ext.is_empty() {
        return Some(real);
    }
    let ext = ext.to_ascii_lowercase();
    // (some programs put an MP3's title block in front of a FLAC as well)
    if ext == "flac" && head.starts_with(b"ID3") {
        return None;
    }
    let named = FAMILIES.iter().find(|f| f.contains(&&*ext))?;
    (!named.contains(&real)).then_some(real)
}

/// The common types of the same kind as `ext`, itself among them where it is one. A program that opens `.aiff` registers itself for
/// `.wav`: asking for the programs of these finds the ones a rare type's own list leaves out. Empty when nothing near is known.
pub fn kin(ext: &str) -> &'static [&'static str] {
    const KIN: &[(&[&str], &[&str])] = &[
        (
            &["wav", "mp3"],
            &["wav", "mp3", "flac", "aif", "aiff", "aifc", "ogg", "oga", "opus", "m4a", "m4b", "aac", "wma", "ape", "wv", "caf", "au", "snd", "w64", "rf64", "ac3", "dts", "mka", "amr", "mp2"],
        ),
        (&["mid"], &["mid", "midi", "kar", "rmi"]),
        (&["mp4", "mkv"], &["mp4", "mkv", "mov", "avi", "webm", "m4v", "wmv", "flv", "mpg", "mpeg", "m2v", "ts", "mts", "m2ts", "vob", "ogv", "3gp", "mxf", "rm", "rmvb", "asf"]),
        (
            &["png", "psd"],
            &[
                "png", "apng", "psd", "psb", "jpg", "jpeg", "jpe", "jfif", "gif", "webp", "bmp", "tif", "tiff", "tga", "dds", "exr", "hdr", "heic", "heif", "avif", "jxl", "jp2", "ico", "pcx", "ppm", "pgm",
                "pbm", "pnm", "qoi", "xcf", "cr2", "cr3", "nef", "arw", "dng", "orf", "rw2", "raf",
            ],
        ),
        (&["svg", "ai"], &["svg", "svgz", "ai", "eps", "ps", "cdr", "emf", "wmf"]),
        (&["obj", "fbx", "glb", "stl"], &["obj", "stl", "ply", "fbx", "gltf", "glb", "3ds", "dae", "usd", "usda", "usdc", "usdz", "abc", "3mf", "blend"]),
        (
            &["zip", "7z"],
            &["zip", "7z", "rar", "cab", "arj", "lzh", "lha", "wim", "tar", "gz", "tgz", "xz", "zst", "bz2", "z", "lzma", "iso", "img", "deb", "rpm", "dmg", "cpio", "jar", "nupkg", "vsix", "xpi", "crx", "whl"],
        ),
        (&["db", "sqlite"], &["db", "sqlite", "sqlite3", "db3", "s3db"]),
        (&["xlsx", "csv"], &["xlsx", "xls", "csv", "tsv", "tab", "ods"]),
        (&["docx"], &["docx", "doc", "odt", "rtf", "dot", "dotx", "wpd", "pages"]),
        (&["pptx"], &["pptx", "ppt", "odp", "pps", "ppsx", "key"]),
        (&["epub"], &["epub", "mobi", "azw3", "fb2"]),
        (&["ttf"], &["ttf", "otf", "ttc", "woff", "woff2"]),
    ];
    KIN.iter().find(|k| k.1.contains(&ext)).map_or(&[], |k| k.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    /// The start of a ZIP with files of these names.
    fn zip(names: &[&str]) -> Vec<u8> {
        names.iter().flat_map(|n| [&b"PK\x03\x04"[..], &[0; 26], n.as_bytes()].concat()).collect()
    }

    #[test]
    fn a_file_is_known_by_its_first_bytes() {
        let riff = |form: &[u8]| [&b"RIFF\x24\0\0\0"[..], form].concat();
        assert_eq!(ext_of(PNG), Some("png"));
        assert_eq!(ext_of(&riff(b"WAVE")), Some("wav"));
        assert_eq!(ext_of(&riff(b"WEBP")), Some("webp"));
        assert_eq!(ext_of(&riff(b"ACON")), None);
        assert_eq!(ext_of(b"\0\0\0\x20ftypheic"), Some("heic"));
        assert_eq!(ext_of(b"\0\0\0\x20ftypisom"), Some("mp4"));
        assert_eq!(ext_of(&zip(&["[Content_Types].xml", "word/document.xml"])), Some("docx"));
        assert_eq!(ext_of(&zip(&["mimetypeapplication/epub+zip"])), Some("epub"));
        assert_eq!(ext_of(&zip(&["notes.txt", "password/list.txt", "my xl/a"])), Some("zip"));
        let mut tar = vec![0u8; 300];
        tar[257..262].copy_from_slice(b"ustar");
        assert_eq!(ext_of(&tar), Some("tar"));
        for nothing in [&b""[..], b"BMW is a car maker", b"hello", b"\xff\xfb"] {
            assert_eq!(ext_of(nothing), None);
        }
    }

    #[test]
    fn an_mp3_without_a_title_needs_a_second_frame_where_the_first_ends() {
        // 128 kbit/s at 44.1 kHz: 417 bytes a frame
        let mut b = vec![0u8; 900];
        b[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        assert_eq!(ext_of(&b), None);
        b[417..421].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        assert_eq!(ext_of(&b), Some("mp3"));
    }

    #[test]
    fn only_a_name_that_is_surely_wrong_is_corrected() {
        assert_eq!(true_ext("", PNG), Some("png"));
        assert_eq!(true_ext("JPG", PNG), Some("png"));
        assert_eq!(true_ext("png", PNG), None);
        assert_eq!(true_ext("jpeg", b"\xff\xd8\xff\xe0"), None, "another spelling");
        assert_eq!(true_ext("zip", &zip(&["word/document.xml"])), None, "a document is a ZIP");
        assert_eq!(true_ext("sketch", &zip(&["a"])), None, "a type of its own that is a ZIP inside");
        assert_eq!(true_ext("flac", b"ID3\x03\0"), None, "a FLAC with an MP3's title block");
        assert_eq!(true_ext("jpg", b"plain words"), None, "the bytes say nothing");
    }

    #[test]
    fn a_program_is_never_offered_because_of_its_bytes() {
        for name in ["", "jpg", "pdf"] {
            assert_eq!(true_ext(name, b"MZ\x90\0\x03"), None);
            assert_eq!(true_ext(name, &zip(&["META-INF/MANIFEST.MF"])), None);
        }
    }

    #[test]
    fn a_rare_type_has_the_common_ones_of_its_kind_as_kin() {
        assert_eq!(kin("aiff"), ["wav", "mp3"]);
        assert_eq!(kin("3ds"), ["obj", "fbx", "glb", "stl"]);
        assert!(kin("flp").is_empty() && kin("").is_empty());
        // what the bytes can tell a nameless file to be has programs too, but for the types of one program and those Windows itself opens
        let alone = ["pdf", "flp", "fxp", "sf2", "nksf", "torrent", "exe", "lnk", "jar"];
        for (_, _, ext) in MARKS {
            assert!(!kin(ext).is_empty() || alone.contains(ext), "{ext}");
        }
    }

    #[test]
    fn every_type_with_a_family_is_one_the_bytes_can_tell() {
        // else a name of it could never be found right, and every such file would be called wrong
        let told: Vec<&str> = MARKS.iter().map(|m| m.2).chain(["wav", "avi", "webp", "mov", "m4a", "heic", "avif", "mp4", "webm", "mkv", "zip", "bmp", "mp3"]).collect();
        for family in FAMILIES {
            assert!(family.iter().any(|e| told.contains(e)), "{family:?}");
        }
    }
}
