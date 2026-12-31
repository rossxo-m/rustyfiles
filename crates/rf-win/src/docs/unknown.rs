//! What can still be told of a file whose format nobody here reads: the type its first bytes are the mark of, and the words in it.
//! A preset or a project of a program we have never heard of nearly always has its name, its version and its parts in plain letters.

use std::collections::HashSet;
use std::path::Path;

use anyhow::Result;

use super::{Tr, cell, read_limited, table};

/// The most of the file that is looked through, and the most words shown.
const READ_MAX: u64 = 1 << 20;
const WORDS_MAX: usize = 80;

pub(super) fn describe(path: &Path, tr: Tr) -> Result<String> {
    let b = read_limited(path, READ_MAX)?;
    let mut out = String::new();
    if let Some(ext) = rf_core::filetype::ext_of(&b) {
        out = table(&[vec![tr("Özellik"), tr("Değer")], vec![tr("Biçim"), ext.to_uppercase()]]);
    }
    let words = words(&b);
    if !words.is_empty() {
        out.push_str(&format!("\n## {}\n\n", tr("İçinde geçen yazılar")));
        for w in &words {
            out.push_str(&format!("- {}\n", cell(w)));
        }
    }
    Ok(out)
}

/// The runs of letters in the bytes, as one byte or two bytes a letter, in the order they come and each once.
fn words(b: &[u8]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut end = |run: &mut String| {
        let word = run.trim();
        if reads_as_text(word) && out.len() < WORDS_MAX && seen.insert(word.to_string()) {
            out.push(word.chars().take(200).collect());
        }
        run.clear();
    };
    let mut run = String::new();
    // whether the letters of the run have a zero after them (UTF-16)
    let mut wide = false;
    let mut i = 0;
    while i < b.len() {
        let letter = matches!(b[i], b' '..=b'~');
        let zero = b.get(i + 1) == Some(&0);
        if letter && !run.is_empty() && zero != wide && !(wide && b.get(i + 1).is_none()) {
            // (the last letter of a run of one byte each can have a zero after it: the text's end)
            if zero && !wide {
                run.push(char::from(b[i]));
                i += 1;
            }
            end(&mut run);
            continue;
        }
        if letter {
            wide = zero;
            run.push(char::from(b[i]));
            i += if wide { 2 } else { 1 };
        } else {
            end(&mut run);
            i += 1;
        }
    }
    end(&mut run);
    out
}

/// Whether a run is words and not packed data that happens to be letters: long enough, mostly letters, digits and spaces, with four small
/// or four capital letters in a row. In a megabyte of noise about five runs pass.
fn reads_as_text(s: &str) -> bool {
    let plain = s.bytes().filter(|c| c.is_ascii_alphanumeric() || *c == b' ').count();
    let in_a_row = |is: fn(&u8) -> bool| s.as_bytes().windows(4).any(|w| w.iter().all(is));
    s.len() >= 8 && plain * 4 >= s.len() * 3 && (in_a_row(u8::is_ascii_lowercase) || in_a_row(u8::is_ascii_uppercase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_found_among_other_bytes() {
        let mut b = b"\x01\x02Warm Analog Pad\0\xff\xfe\x03ab\x01".to_vec();
        b.extend("Second Layer".encode_utf16().flat_map(u16::to_le_bytes));
        b.extend(b"\0\0\x9912345678\x80Warm Analog Pad\0");
        assert_eq!(words(&b), ["Warm Analog Pad", "Second Layer"]);
    }

    #[test]
    fn packed_data_gives_next_to_no_words() {
        // a generator of its own, so the test says the same every time
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let noise: Vec<u8> = (0..1 << 18)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect();
        assert!(words(&noise).len() < 10, "{:?}", words(&noise));
    }

    #[test]
    fn a_file_with_nothing_to_tell_gives_nothing() {
        let path = std::env::temp_dir().join(format!("rf-unknown-{}.xyz", std::process::id()));
        std::fs::write(&path, [0u8, 1, 2, 3, 250]).unwrap();
        assert_eq!(describe(&path, &|s| s.to_string()).unwrap(), "");
        std::fs::write(&path, b"glTF\x02\0\0\0....").unwrap();
        assert!(describe(&path, &|s| s.to_string()).unwrap().contains("| Biçim | GLB |"));
        let _ = std::fs::remove_file(&path);
    }
}
