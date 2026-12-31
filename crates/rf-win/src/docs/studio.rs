//! What is in a music file that only the program it belongs to opens: FL Studio and Ableton projects, MIDI files, SoundFonts and the
//! presets of synthesizers, each as a short summary in Markdown. Own readers of the file formats: a plugin's own data is not looked
//! into, and nothing is executed or written.
//!
//! WHY: a folder of presets or projects showed nothing but names. What tells them apart (the tempo, the plugins a project needs, who
//! made a preset and for what) is in the first part of the file, or in a few named places of it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use super::{Tr, cell, read_limited, table};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// A project, preset or score of FL Studio (`flp`, `fst`, `fsc`).
    FlStudio,
    /// A set, clip, rack or device preset of Ableton Live: XML, nearly always gzipped.
    Ableton,
    Midi,
    SoundFont,
    /// A VST 2 preset or bank (`fxp`, `fxb`).
    Fxp,
    /// A VST 3 preset.
    VstPreset,
    /// A preset for Native Instruments' browser (`nksf`, `nksfx`).
    Nks,
    /// A preset of Serum 2.
    Serum,
    /// A preset that is JSON as it is (Vital, and Spire's `spf2`).
    Json,
}

/// The format of a file by its extension (lowercase, no dot) and first bytes. The bytes decide wherever they can: beside music files
/// lie macOS' `._name` companions, which have the extension and none of the content.
pub(super) fn format_of(ext: &str, head: &[u8]) -> Option<Format> {
    let riff = |form: &[u8]| head.starts_with(b"RIFF") && head.get(8..12) == Some(form);
    let gzip = head.starts_with(&[0x1f, 0x8b]);
    match ext {
        _ if head.starts_with(b"FLhd") => Some(Format::FlStudio),
        _ if head.starts_with(b"MThd") => Some(Format::Midi),
        _ if head.starts_with(b"CcnK") => Some(Format::Fxp),
        _ if riff(b"sfbk") => Some(Format::SoundFont),
        _ if riff(b"NIKS") => Some(Format::Nks),
        _ if head.starts_with(b"XferJson\0") => Some(Format::Serum),
        "vstpreset" if head.starts_with(b"VST3") => Some(Format::VstPreset),
        "als" | "alc" | "adg" | "adv" | "agr" if gzip || head.starts_with(b"<?xml") => Some(Format::Ableton),
        "vital" | "vitalbank" | "spf2" if head.trim_ascii_start().starts_with(b"{") => Some(Format::Json),
        _ => None,
    }
}

/// The most of a file that is read (a project with its sounds in it can be far longer; what the summary needs comes first).
const READ_MAX: u64 = 64 << 20;
/// The most lines of a list.
const LIST_MAX: usize = 300;
/// The most different names kept of a list, and the most tracks. No real project comes near it; a damaged or made-up file can have
/// millions, and would take gigabytes for a list of which [`LIST_MAX`] lines are shown.
const NAMES_MAX: usize = 5000;
/// The most values of a preset that is JSON or MessagePack: each takes up to 340 bytes of memory, and can be a single byte in the file.
const VALUES_MAX: usize = 500_000;
/// The most letters of a line of the table (a comment can be a page long).
const FACT_MAX: usize = 600;

pub(super) fn read(path: &Path, format: Format, tr: Tr) -> Result<String> {
    let mut s = Summary { tr, facts: Vec::new(), lists: String::new() };
    let all = || read_limited(path, READ_MAX);
    match format {
        Format::FlStudio => fl_studio(&all()?, &mut s)?,
        Format::Ableton => ableton(&ableton_xml(path)?, &mut s),
        Format::Midi => midi(&all()?, &mut s)?,
        Format::SoundFont => sound_font(std::io::BufReader::new(std::fs::File::open(path)?), &mut s)?,
        Format::Fxp => fxp(&read_limited(path, 256)?, &mut s)?,
        Format::VstPreset => vst_preset(&all()?, &mut s)?,
        Format::Nks => nks(&all()?, &mut s)?,
        Format::Serum => {
            // the name, the length of the JSON as 8 bytes, the JSON; the sounds follow it
            let b = all()?;
            let len = u64::from_le_bytes(b.get(9..17).and_then(|l| l.try_into().ok()).context("Serum")?);
            let end = 17usize.checked_add(usize::try_from(len)?).context("Serum")?;
            json(&tree(b.get(17..end).context("Serum")?)?, &mut s);
        }
        Format::Json => json(&tree(&all()?)?, &mut s),
    }
    Ok(s.finish())
}

/// A summary being written: what is known of the file as a table, then the lists under their headings.
struct Summary<'a> {
    tr: Tr<'a>,
    facts: Vec<Vec<String>>,
    lists: String,
}

impl Summary<'_> {
    /// A line of the table; an empty value says nothing and is left out.
    fn fact(&mut self, label: &'static str, value: impl AsRef<str>) {
        let mut letters = value.as_ref().trim().chars();
        let mut value: String = letters.by_ref().take(FACT_MAX).collect();
        if letters.next().is_some() {
            value.push('…');
        }
        if !value.is_empty() {
            self.facts.push(vec![(self.tr)(label), value]);
        }
    }

    fn heading(&mut self, label: &'static str, count: usize) {
        self.lists.push_str(&format!("\n## {} · {count}\n\n", (self.tr)(label)));
    }

    /// A list under its heading, the empty names left out and each of the others once.
    fn list(&mut self, label: &'static str, items: impl IntoIterator<Item = String>) {
        let mut seen = HashSet::new();
        let items: Vec<String> = items.into_iter().map(|i| i.trim().to_string()).filter(|i| !i.is_empty() && seen.insert(i.clone())).collect();
        if items.is_empty() {
            return;
        }
        self.heading(label, items.len());
        for i in items.iter().take(LIST_MAX) {
            self.lists.push_str(&format!("- {}\n", cell(i)));
        }
        if items.len() > LIST_MAX {
            self.lists.push_str("- …\n");
        }
    }

    /// A table under its heading; `rows` starts with its head.
    fn rows(&mut self, label: &'static str, mut rows: Vec<Vec<String>>) {
        let count = rows.len().saturating_sub(1);
        if count == 0 {
            return;
        }
        rows.truncate(LIST_MAX + 1);
        self.heading(label, count);
        self.lists.push_str(&table(&rows));
        if count > LIST_MAX {
            self.lists.push_str("\n…\n");
        }
    }

    fn finish(self) -> String {
        let mut rows = self.facts;
        if !rows.is_empty() {
            rows.insert(0, vec![(self.tr)("Özellik"), (self.tr)("Değer")]);
        }
        table(&rows) + &self.lists
    }
}

fn bytes<const N: usize>(b: &[u8], at: usize) -> Option<[u8; N]> {
    b.get(at..at.checked_add(N)?)?.try_into().ok()
}
fn u16le(b: &[u8], at: usize) -> Option<u16> {
    bytes(b, at).map(u16::from_le_bytes)
}
fn u32le(b: &[u8], at: usize) -> Option<u32> {
    bytes(b, at).map(u32::from_le_bytes)
}

/// Text of the older formats, up to its first zero: UTF-8 where it is that, else Windows' Western letters.
fn text(b: &[u8]) -> String {
    let b = &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())];
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::WINDOWS_1252.decode(b).0.into_owned(),
    }
}

/// The file name of a path of either system (a project made on a Mac names its sounds with `/`).
fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or_default().to_string()
}

fn bpm(v: f64) -> String {
    let v = (v * 1000.0).round() / 1000.0;
    if v > 0.0 { format!("{v} BPM") } else { String::new() }
}

/// Names in the order they first came, each once, with how often it came.
#[derive(Default)]
struct Names {
    all: Vec<(String, usize)>,
    /// Where each is in `all`.
    at: HashMap<String, usize>,
}

impl Names {
    fn add(&mut self, name: String) {
        if let Some(&i) = self.at.get(&name) {
            self.all[i].1 += 1;
        } else if !name.is_empty() && self.all.len() < NAMES_MAX {
            self.at.insert(name.clone(), self.all.len());
            self.all.push((name, 1));
        }
    }

    fn once(self) -> impl Iterator<Item = String> {
        self.all.into_iter().map(|(name, _)| name)
    }

    /// "Serum ×3".
    fn counted(self) -> impl Iterator<Item = String> {
        self.all.into_iter().map(|(name, n)| if n > 1 { format!("{name} ×{n}") } else { name })
    }
}

// ---------------------------------------------------------------- FL Studio

/// The events of a project: a number, then 1, 2 or 4 bytes by the range the number is in, or a length and that many bytes. Ends at
/// the end of the data or where it is cut off.
fn fl_events(b: &[u8], mut at: usize) -> impl Iterator<Item = (u8, &[u8])> {
    std::iter::from_fn(move || {
        let id = *b.get(at)?;
        at += 1;
        let len = match id {
            0..=63 => 1,
            64..=127 => 2,
            128..=191 => 4,
            _ => {
                let (mut len, mut shift) = (0usize, 0);
                loop {
                    let c = *b.get(at)?;
                    at += 1;
                    len |= usize::from(c & 0x7f) << shift;
                    shift += 7;
                    if c & 0x80 == 0 {
                        break;
                    }
                    if shift > 28 {
                        return None;
                    }
                }
                len
            }
        };
        let end = at.checked_add(len)?;
        let value = b.get(at..end)?;
        at = end;
        Some((id, value))
    })
}

/// The name and the maker of the plugin a "Fruity Wrapper" holds: its data is a version, then pieces of a number, a length and that
/// many bytes.
fn fl_wrapped(b: &[u8]) -> Option<String> {
    let (mut name, mut vendor) = (String::new(), String::new());
    let mut at = 4;
    while let (Some(id), Some(len)) = (u32le(b, at), bytes(b, at + 4).map(u64::from_le_bytes)) {
        at += 12;
        let Some(end) = usize::try_from(len).ok().and_then(|l| at.checked_add(l)) else { break };
        let Some(value) = b.get(at..end) else { break };
        match id {
            54 => name = text(value),
            56 => vendor = text(value),
            _ => {}
        }
        at = end;
    }
    (!name.is_empty()).then(|| if vendor.is_empty() || name.contains(&vendor) { name } else { format!("{name} ({vendor})") })
}

fn fl_studio(b: &[u8], s: &mut Summary) -> Result<()> {
    let data = 8usize.checked_add(u32le(b, 4).context("FLhd")? as usize).context("FLhd")?;
    ensure!(b.get(data..).is_some_and(|d| d.starts_with(b"FLdt")), "FLdt");
    // Texts are UTF-16 since version 11.5; the version itself, which comes first, never is.
    let mut wide = true;
    let words = |v: &[u8], wide: bool| {
        if !wide {
            return text(v);
        }
        let units: Vec<u16> = v.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
        String::from_utf16_lossy(&units)
    };
    let (mut plugins, mut channels, mut patterns, mut samples) = (Names::default(), Names::default(), Names::default(), Names::default());
    let (mut beats, mut beat, mut in_channels, mut wrapper) = (None, None, false, false);
    for (id, v) in fl_events(b, data + 8) {
        match id {
            17 => beats = Some(v[0]),
            18 => beat = Some(v[0]),
            64 => in_channels = true,
            // the arrangement comes after the channels: from here a name is the name of an effect in the mixer
            99 => in_channels = false,
            156 => s.fact("Tempo", bpm(f64::from(u32le(v, 0).unwrap_or(0)) / 1000.0)),
            193 => patterns.add(words(v, wide)),
            194 => s.fact("Başlık", words(v, wide)),
            195 => {
                let comment = words(v, wide);
                s.fact("Yorum", if comment.starts_with("{\\rtf") { super::rtf(comment.as_bytes()) } else { comment });
            }
            196 => samples.add(file_name(&words(v, wide))),
            199 => {
                let version = text(v);
                let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
                wide = (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) >= (11, 5);
                s.fact("Yapıldığı program", format!("FL Studio {version}"));
            }
            201 => {
                let name = words(v, wide);
                wrapper = name == "Fruity Wrapper";
                if !wrapper && !name.is_empty() {
                    plugins.add(name);
                }
            }
            203 if in_channels => channels.add(words(v, wide)),
            206 => s.fact("Müzik türü", words(v, wide)),
            207 => s.fact("Sanatçı", words(v, wide)),
            213 if wrapper => {
                if let Some(name) = fl_wrapped(v) {
                    plugins.add(name);
                }
                wrapper = false;
            }
            237 => {
                // days since the end of 1899: when it was made (the clock of that PC), and how long it has been worked on
                let days = |at| bytes(v, at).map(f64::from_le_bytes).filter(|d| d.is_finite() && (0.0..100_000.0).contains(d));
                if let Some(ms) = days(0).filter(|d| *d > 25_569.0).and_then(|d| local_ms(((d - 25_569.0) * 86_400_000.0) as i64)) {
                    s.fact("Oluşturulma", rf_core::format::datetime_full(ms));
                }
                if let Some(worked) = days(8).filter(|d| *d > 0.0) {
                    s.fact("Üzerinde geçen süre", rf_core::format::duration((worked * 86_400.0) as u64));
                }
            }
            _ => {}
        }
    }
    if let (Some(n), Some(d)) = (beats, beat) {
        s.fact("Ölçü birimi", format!("{n}/{d}"));
    }
    s.list("Müzik eklentileri", plugins.counted());
    s.list("Kanallar", channels.once());
    s.list("Desenler", patterns.once());
    s.list("Ses örnekleri", samples.once());
    Ok(())
}

/// A time of this PC's clock, in milliseconds as if it were UTC, as the real one.
fn local_ms(ms: i64) -> Option<i64> {
    use chrono::TimeZone;
    let naive = chrono::DateTime::from_timestamp_millis(ms)?.naive_utc();
    chrono::Local.from_local_datetime(&naive).earliest().map(|t| t.timestamp_millis())
}

// ---------------------------------------------------------------- Ableton Live

fn ableton_xml(path: &Path) -> Result<String> {
    let mut f = std::io::BufReader::new(std::fs::File::open(path)?);
    let gzip = std::io::BufRead::fill_buf(&mut f)?.starts_with(&[0x1f, 0x8b]);
    let mut xml = Vec::new();
    // (a set of 500 KB is 18 MB of XML)
    if gzip {
        flate2::read::MultiGzDecoder::new(f).take(READ_MAX).read_to_end(&mut xml)?;
    } else {
        f.take(READ_MAX).read_to_end(&mut xml)?;
    }
    Ok(String::from_utf8_lossy(&xml).into_owned())
}

/// See [`super::saved_with`]. The start of the file is enough: both programs write their version before anything else.
pub(super) fn saved_with(head: &[u8]) -> Option<String> {
    let number = |s: &str| -> Option<String> {
        let v: String = s.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        (!v.is_empty()).then_some(v)
    };
    if head.starts_with(b"FLhd") {
        let data = 8usize.checked_add(u32le(head, 4)? as usize)?;
        return fl_events(head, data.checked_add(8)?).find(|(id, _)| *id == 199).and_then(|(_, v)| number(&text(v)));
    }
    let mut xml = Vec::new();
    if head.starts_with(&[0x1f, 0x8b]) {
        // (cut off in the middle, which is an error at the end: what came out before it is what is looked at)
        let _ = flate2::read::GzDecoder::new(head).take(2048).read_to_end(&mut xml);
    } else {
        xml.extend_from_slice(&head[..head.len().min(2048)]);
    }
    let xml = String::from_utf8_lossy(&xml);
    number(&attribute(&xml[xml.find("<Ableton ")?..], "Creator")?)
}

/// The value of an attribute in the text of a tag, its five named characters put back.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let from = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    let value = &tag[from..from + tag[from..].find('"')?];
    Some(value.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&"))
}

/// Reads the set tag by tag: a tree of 18 MB of XML takes ten times that in memory, for the dozen tags looked at here.
fn ableton(xml: &str, s: &mut Summary) {
    let (mut tracks, mut plugins, mut samples) = (Vec::new(), Names::default(), Names::default());
    let (mut tempo, mut signature) = (None, None);
    // the tag whose first `Manual` or name is waited for
    let (mut in_tempo, mut in_signature, mut in_sample, mut in_track) = (false, false, false, false);
    let mut depth = 0usize;
    let mut plugin_at = None;
    for tag in xml.split('<').skip(1) {
        let tag = tag.split('>').next().unwrap_or_default();
        if tag.starts_with(['?', '!']) {
            continue;
        }
        if tag.starts_with('/') {
            depth = depth.saturating_sub(1);
            if plugin_at.is_some_and(|d| depth < d) {
                plugin_at = None;
            }
            continue;
        }
        let name = tag.split([' ', '/', '\n', '\r', '\t']).next().unwrap_or_default();
        let value = || attribute(tag, "Value").unwrap_or_default();
        match name {
            "Ableton" => s.fact("Yapıldığı program", attribute(tag, "Creator").unwrap_or_default()),
            "AudioTrack" | "MidiTrack" | "GroupTrack" | "ReturnTrack" if tag.contains(" Id=\"") => in_track = true,
            "EffectiveName" if in_track => {
                if tracks.len() < NAMES_MAX {
                    tracks.push(value());
                }
                in_track = false;
            }
            // (a scene can have one too, as an empty tag)
            "Tempo" if tempo.is_none() && !tag.ends_with('/') => in_tempo = true,
            "TimeSignature" if signature.is_none() && !tag.ends_with('/') => in_signature = true,
            "Manual" if in_tempo => {
                tempo = value().parse::<f64>().ok();
                in_tempo = false;
            }
            "Manual" if in_signature => {
                // one number for both: 99 numerators for each denominator (1, 2, 4, 8, 16)
                signature = value().parse::<u32>().ok().filter(|v| *v < 99 * 5).map(|v| format!("{}/{}", v % 99 + 1, 1 << (v / 99)));
                in_signature = false;
            }
            // (the signature of a clip, which has its numbers as they are)
            "Numerator" => in_signature = false,
            "PlugName" => plugins.add(value()),
            "Vst3PluginInfo" | "AuPluginInfo" => plugin_at = Some(depth + 1),
            // (deeper ones are the name of its preset)
            "Name" if plugin_at == Some(depth) => plugins.add(value()),
            "SampleRef" => in_sample = true,
            "Path" | "Name" if in_sample && !value().is_empty() => {
                samples.add(file_name(&value()));
                in_sample = false;
            }
            _ => {}
        }
        if !tag.ends_with('/') {
            depth += 1;
        }
    }
    s.fact("Tempo", tempo.map(bpm).unwrap_or_default());
    s.fact("Ölçü birimi", signature.unwrap_or_default());
    s.list("Müzik eklentileri", plugins.counted());
    // (two tracks can have one name)
    let mut rows = vec![vec![String::from("#"), (s.tr)("Ad")]];
    rows.extend(tracks.into_iter().enumerate().map(|(i, t)| vec![(i + 1).to_string(), t]));
    s.rows("İzler", rows);
    s.list("Ses örnekleri", samples.once());
}

// ---------------------------------------------------------------- MIDI

#[derive(Default)]
struct Track {
    name: String,
    channels: BTreeSet<u8>,
    notes: usize,
    range: Option<(u8, u8)>,
}

/// A big-endian number of 7 bits a byte; `at` goes past it.
fn midi_number(b: &[u8], at: &mut usize) -> Option<u64> {
    let mut v = 0;
    for _ in 0..4 {
        let c = *b.get(*at)?;
        *at += 1;
        v = v << 7 | u64::from(c & 0x7f);
        if c & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

/// Middle C is C4, as most programs write it.
fn note_name(n: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];
    format!("{}{}", NAMES[usize::from(n % 12)], i32::from(n / 12) - 1)
}

/// What the tracks say of the whole piece: its tempos (a tick, and the microseconds of a quarter from there), its time signature, and
/// its last tick.
struct Song {
    tempos: Vec<(u64, u32)>,
    signature: Option<(u8, u32)>,
    end: u64,
}

/// Reads a track up to its end; `None` at a damaged event, with what came before it kept.
fn midi_track(b: &[u8], track: &mut Track, song: &mut Song) -> Option<()> {
    let (mut at, mut now, mut running) = (0, 0u64, 0u8);
    while at < b.len() {
        now += midi_number(b, &mut at)?;
        song.end = song.end.max(now);
        let mut status = *b.get(at)?;
        if status < 0x80 {
            // the last event's kind goes on, without being said again
            status = running;
        } else {
            at += 1;
        }
        match status {
            0xff => {
                let kind = *b.get(at)?;
                at += 1;
                let len = midi_number(b, &mut at)? as usize;
                let v = b.get(at..at + len)?;
                at += len;
                match kind {
                    0x03 if track.name.is_empty() => track.name = text(v),
                    0x51 if len == 3 => song.tempos.push((now, u32::from_be_bytes([0, v[0], v[1], v[2]]))),
                    0x58 if len >= 2 && song.signature.is_none() => song.signature = Some((v[0], 1u32.checked_shl(v[1].into()).unwrap_or(0))),
                    0x2f => return Some(()),
                    _ => {}
                }
            }
            0xf0 | 0xf7 => {
                let len = midi_number(b, &mut at)? as usize;
                at += len;
            }
            0x80..=0xef => {
                running = status;
                let first = *b.get(at)?;
                let two = !matches!(status & 0xf0, 0xc0 | 0xd0);
                let second = if two { *b.get(at + 1)? } else { 0 };
                at += 1 + usize::from(two);
                if status & 0xf0 == 0x90 && second > 0 {
                    track.notes += 1;
                    track.channels.insert((status & 0x0f) + 1);
                    track.range = Some(track.range.map_or((first, first), |(low, high)| (low.min(first), high.max(first))));
                }
            }
            _ => return None,
        }
    }
    Some(())
}

fn midi(b: &[u8], s: &mut Summary) -> Result<()> {
    let be = |at| bytes(b, at).map(u16::from_be_bytes);
    let division = be(12).context("MThd")?;
    let mut at = 8usize.checked_add(u32::from_be_bytes(bytes(b, 4).context("MThd")?) as usize).context("MThd")?;
    let mut song = Song { tempos: Vec::new(), signature: None, end: 0 };
    let mut tracks = Vec::new();
    while let Some(len) = bytes(b, at + 4).map(u32::from_be_bytes) {
        let end = (at + 8).saturating_add(len as usize).min(b.len());
        if &b[at..at + 4] == b"MTrk" {
            let mut t = Track::default();
            let _ = midi_track(&b[at + 8..end], &mut t, &mut song);
            if tracks.len() < NAMES_MAX {
                tracks.push(t);
            }
        }
        at = end;
    }
    song.tempos.sort_by_key(|t| t.0);
    let first = song.tempos.first().map_or(500_000, |t| t.1);
    if first > 0 {
        let more = if song.tempos.iter().any(|t| t.1 != first) { " …" } else { "" };
        s.fact("Tempo", format!("{}{more}", bpm(60_000_000.0 / f64::from(first))));
    }
    if let Some((n, d)) = song.signature {
        s.fact("Ölçü birimi", format!("{n}/{d}"));
    }
    s.fact("Süre", rf_core::format::duration(midi_seconds(division, &song).round() as u64));
    s.fact("Notalar", tracks.iter().map(|t| t.notes).sum::<usize>().to_string());
    let mut rows = vec![vec![(s.tr)("Ad"), (s.tr)("Kanal"), (s.tr)("Notalar"), (s.tr)("Nota aralığı")]];
    for t in tracks.into_iter().filter(|t| t.notes > 0 || !t.name.is_empty()) {
        let channels: Vec<String> = t.channels.iter().map(u8::to_string).collect();
        let range = t.range.map(|(low, high)| format!("{} – {}", note_name(low), note_name(high))).unwrap_or_default();
        rows.push(vec![t.name, channels.join(", "), t.notes.to_string(), range]);
    }
    s.rows("İzler", rows);
    Ok(())
}

fn midi_seconds(division: u16, song: &Song) -> f64 {
    if division & 0x8000 != 0 {
        // frames a second (as a negative number) and ticks a frame
        let ticks = f64::from(-((division >> 8) as u8 as i8 as i32)) * f64::from(division & 0xff);
        return if ticks > 0.0 { song.end as f64 / ticks } else { 0.0 };
    }
    let quarter = f64::from(division.max(1));
    let (mut seconds, mut from, mut tempo) = (0.0, 0, 500_000);
    for &(at, next) in &song.tempos {
        seconds += (at - from) as f64 / quarter * f64::from(tempo) / 1e6;
        (from, tempo) = (at, next);
    }
    seconds + song.end.saturating_sub(from) as f64 / quarter * f64::from(tempo) / 1e6
}

// ---------------------------------------------------------------- SoundFont

fn sound_font(mut f: impl Read + Seek, s: &mut Summary) -> Result<()> {
    // The samples are nearly all of the file (hundreds of MB) and are stepped over; the names around them are small.
    const PART_MAX: u32 = 16 << 20;
    // (a whole one has 3 parts, and about 20 in them)
    const PARTS_MAX: usize = 1000;
    let mut parts = 0;
    // Nothing but zeros is no part. A download that is not finished can have a gigabyte of them, which would be stepped through 8 bytes
    // at a time.
    let mut header = |f: &mut dyn Read| -> Option<([u8; 4], u32)> {
        let mut h = [0u8; 8];
        f.read_exact(&mut h).ok()?;
        parts += 1;
        let id = [h[0], h[1], h[2], h[3]];
        (id != [0; 4] && parts <= PARTS_MAX).then_some((id, u32le(&h, 4)?))
    };
    f.seek(SeekFrom::Start(12))?;
    let mut presets = Vec::new();
    while let Some((id, len)) = header(&mut f) {
        let next = f.stream_position()? + u64::from(len) + u64::from(len & 1);
        let mut kind = [0u8; 4];
        if &id == b"LIST" && len >= 4 {
            f.read_exact(&mut kind)?;
        }
        if &kind == b"INFO" || &kind == b"pdta" {
            while f.stream_position()? + 8 <= next {
                let Some((id, len)) = header(&mut f) else { break };
                let after = f.stream_position()? + u64::from(len) + u64::from(len & 1);
                let mut v = Vec::new();
                if len <= PART_MAX {
                    (&mut f).take(len.into()).read_to_end(&mut v)?;
                }
                match &id {
                    b"INAM" => s.fact("Başlık", text(&v)),
                    b"IENG" => s.fact("Yazar", text(&v)),
                    b"ICMT" => s.fact("Yorum", text(&v)),
                    b"ICOP" => s.fact("Telif hakkı", text(&v)),
                    b"ICRD" => s.fact("Oluşturulma", text(&v)),
                    b"ISFT" => s.fact("Yapıldığı program", text(&v)),
                    // (each list ends with an entry that only marks its end)
                    b"inst" => s.fact("Çalgılar", (v.len() / 22).saturating_sub(1).to_string()),
                    b"shdr" => s.fact("Ses örnekleri", (v.len() / 46).saturating_sub(1).to_string()),
                    b"phdr" => {
                        let all: Vec<&[u8]> = v.chunks_exact(38).collect();
                        let real = all.len().saturating_sub(1);
                        presets = all[..real].iter().map(|p| (u16le(p, 22).unwrap_or(0), u16le(p, 20).unwrap_or(0), text(&p[..20]))).collect();
                    }
                    _ => {}
                }
                f.seek(SeekFrom::Start(after))?;
            }
        }
        f.seek(SeekFrom::Start(next))?;
    }
    presets.sort();
    let mut rows = vec![vec![(s.tr)("Ses bankası"), (s.tr)("Program"), (s.tr)("Ad")]];
    rows.extend(presets.into_iter().map(|(bank, program, name)| vec![bank.to_string(), program.to_string(), name]));
    s.rows("Hazır sesler", rows);
    Ok(())
}

// ---------------------------------------------------------------- VST presets

/// The plugins whose four letters are known; another one's letters are shown as they are.
const VST2: &[(&[u8; 4], &str)] = &[
    (b"XfsX", "Serum"),
    (b"syl1", "Sylenth1"),
    (b"NEXU", "Nexus"),
    (b"T2DI", "Electra"),
    (b"SawW", "PoiZone"),
    (b"ETRV", "The Legend"),
];

fn fxp(b: &[u8], s: &mut Summary) -> Result<()> {
    let kind: [u8; 4] = bytes(b, 8).context("CcnK")?;
    let id: [u8; 4] = bytes(b, 16).context("CcnK")?;
    let bank = matches!(&kind, b"FxBk" | b"FBCh");
    if bank {
        s.fact("Hazır sesler", u32::from_be_bytes(bytes(b, 24).context("CcnK")?).to_string());
    } else {
        s.fact("Hazır ses", text(b.get(28..56).unwrap_or_default()));
    }
    let known = VST2.iter().find(|(k, _)| **k == id).map(|(_, name)| name.to_string());
    s.fact("Müzik eklentisi", known.unwrap_or_else(|| String::from_utf8_lossy(&id).into_owned()));
    s.fact("Biçim", if bank { "VST 2 (FXB)" } else { "VST 2 (FXP)" });
    Ok(())
}

fn vst_preset(b: &[u8], s: &mut Summary) -> Result<()> {
    let list = usize::try_from(bytes(b, 40).map(i64::from_le_bytes).context("VST3")?)?;
    ensure!(b.get(list..).is_some_and(|l| l.starts_with(b"List")), "List");
    for i in 0..u32le(b, list + 4).unwrap_or(0).min(64) as usize {
        let at = list + 8 + i * 20;
        let (Some(id), Some(from), Some(len)) = (b.get(at..at + 4), bytes(b, at + 4).map(u64::from_le_bytes), bytes(b, at + 12).map(u64::from_le_bytes)) else { break };
        let part = usize::try_from(from).ok().zip(usize::try_from(from.saturating_add(len)).ok()).and_then(|(from, to)| b.get(from..to));
        // the optional part that says in words what the preset is
        if let (b"Info", Some(xml)) = (id, part)
            && let Ok(doc) = roxmltree::Document::parse(String::from_utf8_lossy(xml).trim_start_matches('\u{feff}').trim_end_matches('\0'))
        {
            for a in doc.descendants().filter(|n| n.has_tag_name("Attribute") || n.has_tag_name("Attr")) {
                let value = a.attribute("value").unwrap_or_default();
                match a.attribute("id").unwrap_or_default() {
                    "Name" => s.fact("Hazır ses", value),
                    "PlugInName" => s.fact("Müzik eklentisi", value),
                    "PlugInVendor" => s.fact("Yayımcı", value),
                    "MusicalCategory" | "PlugInCategory" => s.fact("Kategori", value.replace('|', " · ")),
                    "Author" => s.fact("Yazar", value),
                    "Comment" => s.fact("Yorum", value),
                    _ => {}
                }
            }
        }
    }
    s.fact("Biçim", "VST 3");
    Ok(())
}

// ---------------------------------------------------------------- NKS and the JSON ones

fn nks(b: &[u8], s: &mut Summary) -> Result<()> {
    let mut at = 12;
    while let (Some(id), Some(len)) = (b.get(at..at + 4), u32le(b, at + 4)) {
        let end = (at + 8).checked_add(len as usize).context("RIFF")?;
        if id == b"NISI" {
            // a version, then what the browser shows
            let mut from = b.get(at + 12..end).context("NISI")?;
            json(&msgpack(&mut from, 0, &mut { VALUES_MAX }).context("NISI")?, s);
        }
        at = end + (len as usize & 1);
    }
    Ok(())
}

/// JSON as a tree, but not one that would take a hundred times the memory the file has bytes.
fn tree(b: &[u8]) -> Result<Value> {
    ensure!(b.iter().filter(|c| matches!(c, b'[' | b'{' | b',' | b':')).count() <= VALUES_MAX, "too many values");
    Ok(serde_json::from_slice(b)?)
}

/// MessagePack, the part of it these files use, as JSON; `None` for damaged data, what is nested past any use and more than `left` values.
fn msgpack(b: &mut &[u8], depth: usize, left: &mut usize) -> Option<Value> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (v, rest) = b.split_at_checked(n)?;
        *b = rest;
        Some(v)
    }
    fn number(b: &mut &[u8], n: usize) -> Option<u64> {
        Some(take(b, n)?.iter().fold(0, |v, &c| v << 8 | u64::from(c)))
    }
    if depth > 16 {
        return None;
    }
    *left = left.checked_sub(1)?;
    let first = number(b, 1)? as u8;
    let string = |b: &mut &[u8], n: u64| take(b, usize::try_from(n).ok()?).map(|v| Value::from(String::from_utf8_lossy(v)));
    // (nothing is set aside for the length: it comes from the file)
    let mut array = |b: &mut &[u8], n: u64| (0..n).map(|_| msgpack(b, depth + 1, left)).collect::<Option<Vec<_>>>().map(Value::Array);
    if matches!(first, 0x90..=0x9f) {
        return array(b, u64::from(first & 0x0f));
    }
    if matches!(first, 0xdc | 0xdd) {
        return number(b, 2 << (first - 0xdc)).and_then(|n| array(b, n));
    }
    let mut map = |b: &mut &[u8], n: u64| {
        let pairs = (0..n).map(|_| Some((msgpack(b, depth + 1, left)?.as_str().unwrap_or_default().to_string(), msgpack(b, depth + 1, left)?)));
        pairs.collect::<Option<serde_json::Map<_, _>>>().map(Value::Object)
    };
    match first {
        0x00..=0x7f => Some(first.into()),
        0x80..=0x8f => map(b, u64::from(first & 0x0f)),
        0xa0..=0xbf => string(b, u64::from(first & 0x1f)),
        0xc0 => Some(Value::Null),
        0xc2 | 0xc3 => Some((first == 0xc3).into()),
        0xca => number(b, 4).map(|v| f32::from_bits(v as u32).into()),
        0xcb => number(b, 8).map(|v| f64::from_bits(v).into()),
        0xcc..=0xcf => number(b, 1 << (first - 0xcc)).map(Value::from),
        0xd0 => number(b, 1).map(|v| (v as i8).into()),
        0xd1 => number(b, 2).map(|v| (v as i16).into()),
        0xd2 => number(b, 4).map(|v| (v as i32).into()),
        0xd3 => number(b, 8).map(|v| (v as i64).into()),
        0xd9..=0xdb => number(b, 1 << (first - 0xd9)).and_then(|n| string(b, n)),
        0xde | 0xdf => number(b, 2 << (first - 0xde)).and_then(|n| map(b, n)),
        0xe0..=0xff => Some((first as i8).into()),
        _ => None,
    }
}

/// What a preset says about itself, whichever program's word for it is used; the settings of the sound are not listed.
fn json(v: &Value, s: &mut Summary) {
    const KEYS: &[(&str, &[&str])] = &[
        ("Hazır ses", &["presetName", "preset_name", "name"]),
        ("Müzik eklentisi", &["product"]),
        ("Ses bankası", &["bankchain", "bank"]),
        ("Yazar", &["presetAuthor", "author"]),
        ("Yayımcı", &["vendor"]),
        ("Kategori", &["preset_style", "types", "modes", "characters"]),
        ("Etiketler", &["tags"]),
        ("Açıklama", &["presetDescription", "description", "comments", "comment", "notes"]),
        ("Sürüm", &["productVersion", "synth_version"]),
    ];
    /// Words, and lists of them however they are nested; nothing for the rest. (The line they go into has room for fewer.)
    fn words(v: &Value, out: &mut Vec<String>) {
        match v {
            _ if out.len() >= 200 => {}
            Value::String(t) if !t.trim().is_empty() && !out.contains(t) => out.push(t.trim().to_string()),
            Value::Number(n) => out.push(n.to_string()),
            Value::Array(a) => a.iter().for_each(|v| words(v, out)),
            _ => {}
        }
    }
    for &(label, keys) in KEYS {
        let mut found = Vec::new();
        for key in keys {
            // the first of them that says something
            if found.is_empty() && let Some(v) = v.get(key) {
                words(v, &mut found);
            }
        }
        s.fact(label, found.join(" · "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(f: impl FnOnce(&mut Summary)) -> String {
        let mut s = Summary { tr: &|s| s.to_string(), facts: Vec::new(), lists: String::new() };
        f(&mut s);
        s.finish()
    }

    /// The summary of a file with these bytes, through the way the app takes; `None` when it is no music file or cannot be read.
    fn summary(name: &str, bytes: &[u8]) -> Option<String> {
        let path = std::env::temp_dir().join(format!("rf-studio-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let format = format_of(name.rsplit('.').next().unwrap(), bytes);
        let got = format.and_then(|f| read(&path, f, &|s| s.to_string()).ok());
        let _ = std::fs::remove_file(&path);
        got
    }

    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
    }

    /// One event of an FL Studio file.
    fn event(id: u8, value: &[u8]) -> Vec<u8> {
        let mut out = vec![id];
        if id >= 192 {
            let mut n = value.len();
            while n > 0x7f {
                out.push((n & 0x7f) as u8 | 0x80);
                n >>= 7;
            }
            out.push(n as u8);
        }
        out.extend(value);
        out
    }

    fn flp(events: &[Vec<u8>]) -> Vec<u8> {
        let data = events.concat();
        [&b"FLhd\x06\0\0\0\0\0\x02\0\x60\0FLdt"[..], &(data.len() as u32).to_le_bytes(), &data].concat()
    }

    fn wrapped(name: &str, vendor: &str) -> Vec<u8> {
        let piece = |id: u32, v: &[u8]| [&id.to_le_bytes()[..], &(v.len() as u64).to_le_bytes(), v].concat();
        [&12u32.to_le_bytes()[..], &piece(1, &[0; 200]), &piece(54, name.as_bytes()), &piece(56, vendor.as_bytes())].concat()
    }

    #[test]
    fn an_fl_studio_project_says_its_tempo_plugins_and_samples() {
        let file = flp(&[
            event(199, b"24.1.1.4285\0"),
            event(156, &140_500u32.to_le_bytes()),
            event(17, &[3]),
            event(18, &[4]),
            event(194, &wide("Night | Drive")),
            event(64, &[0, 0]),
            event(201, &wide("Fruity Wrapper")),
            event(213, &wrapped("Serum", "Xfer Records")),
            event(203, &wide("Lead")),
            event(64, &[1, 0]),
            event(201, &wide("")),
            event(196, &wide(r"%FLStudioFactoryData%\Data\Patches\Packs\Kick 01.wav")),
            event(203, &wide("Kick")),
            event(99, &[0, 0]),
            event(201, &wide("Fruity Wrapper")),
            event(213, &wrapped("Serum", "Xfer Records")),
            event(201, &wide("Fruity Limiter")),
            event(203, &wide("Not a channel")),
            event(213, &[7; 300]),
        ]);
        let got = summary("a.flp", &file).unwrap();
        for line in ["| Yapıldığı program | FL Studio 24.1.1.4285 |", "| Tempo | 140.5 BPM |", "| Ölçü birimi | 3/4 |", r"| Başlık | Night \| Drive |", "- Serum (Xfer Records) ×2", "- Fruity Limiter\n", "## Kanallar · 2", "- Lead\n- Kick\n", "- Kick 01.wav"] {
            assert!(got.contains(line), "{line}: {got}");
        }
        assert!(!got.contains("Not a channel"), "{got}");
        // cut anywhere, it says what came before and does not end the program
        for n in 0..file.len() {
            let _ = summary("cut.flp", &file[..n]);
        }
    }

    #[test]
    fn an_old_fl_studio_project_has_its_texts_in_one_byte_a_letter() {
        let got = summary("old.flp", &flp(&[event(199, b"9.0.0\0"), event(194, b"Caf\xe9\0")])).unwrap();
        assert!(got.contains("| Başlık | Café |"), "{got}");
    }

    #[test]
    fn an_ableton_set_says_its_tracks_tempo_and_plugins() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Ableton MajorVersion="5" Creator="Ableton Live 12.0.5"><LiveSet><Tracks>
<MidiTrack Id="8"><Name><EffectiveName Value="Bass &amp; Sub"/><UserName Value="x"/></Name>
<TimeSignature><TimeSignatures><RemoteableTimeSignature Id="0"><Numerator Value="7"/><Denominator Value="8"/></RemoteableTimeSignature></TimeSignatures></TimeSignature>
<Device><Vst3PluginInfo Id="0"><Preset><Vst3Preset Id="1"><Name Value="A preset"/></Vst3Preset></Preset><Name Value="Serum 2"/></Vst3PluginInfo></Device></MidiTrack>
<AudioTrack Id="9"><Name><EffectiveName Value="Drums"/></Name><VstPluginInfo Id="0"><PlugName Value="OTT"/></VstPluginInfo>
<SampleRef><FileRef><RelativePath Value="Samples/loop.wav"/><Path Value="/Users/me/Samples/loop.wav"/></FileRef></SampleRef></AudioTrack>
</Tracks><MainTrack><Mixer><Tempo><LomId Value="0"/><Manual Value="94"/></Tempo><TimeSignature><LomId Value="0"/><Manual Value="201"/></TimeSignature></Mixer></MainTrack>
<Scenes><Scene Id="0"><Tempo Value="120"/></Scene></Scenes></LiveSet></Ableton>"#;
        let mut zipped = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut zipped, xml.as_bytes()).unwrap();
        for file in [zipped.finish().unwrap(), xml.as_bytes().to_vec()] {
            let got = summary("a.als", &file).unwrap();
            for line in ["| Yapıldığı program | Ableton Live 12.0.5 |", "| Tempo | 94 BPM |", "| Ölçü birimi | 4/4 |", "| 1 | Bass & Sub |", "| 2 | Drums |", "- Serum 2\n- OTT\n", "- loop.wav"] {
                assert!(got.contains(line), "{line}: {got}");
            }
            assert!(!got.contains("A preset") && !got.contains("Users"), "{got}");
        }
        // macOS' companion of a set has its extension and none of its content
        assert_eq!(summary("b.als", b"\0\x05\x16\x07\0\x02\0\0Mac OS X"), None);
    }

    #[test]
    fn the_start_of_a_project_says_the_version_it_was_saved_with() {
        let project = flp(&[event(199, b"24.1.1.4285\0"), event(194, &wide("Night")), event(213, &[7; 300])]);
        assert_eq!(saved_with(&project[..60]).as_deref(), Some("24.1.1.4285"));
        let mut xml = r#"<?xml version="1.0" encoding="UTF-8"?><Ableton MajorVersion="5" Creator="Ableton Live 12.1.5" Revision="9">"#.to_string();
        // (numbers, so that what is packed is longer than what is read of it)
        xml.extend((0..40_000u32).map(|n| format!("<A V=\"{}\"/>", n.wrapping_mul(2_654_435_761))));
        let mut zipped = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut zipped, xml.as_bytes()).unwrap();
        let zipped = zipped.finish().unwrap();
        assert!(zipped.len() > rf_core::filetype::HEAD);
        assert_eq!(saved_with(&zipped[..rf_core::filetype::HEAD]).as_deref(), Some("12.1.5"));
        assert_eq!(saved_with(xml.as_bytes()).as_deref(), Some("12.1.5"));
        for nothing in [&b""[..], b"FLhd", b"FLhd\xff\xff\xff\xff", b"\x1f\x8b", b"<Ableton Creator=\"", b"plain words"] {
            assert_eq!(saved_with(nothing), None);
        }
    }

    fn midi_file(division: u16, tracks: &[&[u8]]) -> Vec<u8> {
        let mut out = [&b"MThd\0\0\0\x06\0\x01"[..], &(tracks.len() as u16).to_be_bytes(), &division.to_be_bytes()].concat();
        for t in tracks {
            out.extend([&b"MTrk"[..], &(t.len() as u32).to_be_bytes(), t].concat());
        }
        out
    }

    #[test]
    fn a_midi_file_says_its_length_and_the_notes_of_each_track() {
        // 120 BPM for a bar of four quarters, then 60 BPM for another
        let tempo = b"\0\xff\x58\x04\x04\x02\x18\x08\0\xff\x51\x03\x07\xa1\x20\x83\0\xff\x51\x03\x0f\x42\x40\x83\0\xff\x2f\0";
        // C4 and, without saying "note on" again, E4; one of them ends as a note without force; some data of a synthesizer between
        let notes = b"\0\xff\x03\x05Piano\0\x90\x3c\x40\0\x40\x40\x60\x3c\0\0\xf0\x03\x01\x02\xf7\0\x80\x40\0\0\xff\x2f\0";
        let got = summary("a.mid", &midi_file(96, &[tempo, notes])).unwrap();
        for line in ["| Tempo | 120 BPM … |", "| Ölçü birimi | 4/4 |", "| Notalar | 2 |", "| Piano | 1 | 2 | C4 – E4 |"] {
            assert!(got.contains(line), "{line}: {got}");
        }
        // 384 ticks are 4 quarters: 2 seconds, then 4 more
        assert!(got.contains(&format!("| Süre | {} |", rf_core::format::duration(6))), "{got}");
        let whole = midi_file(96, &[tempo, notes]);
        for n in 0..whole.len() {
            let _ = summary("cut.mid", &whole[..n]);
        }
    }

    #[test]
    fn a_soundfont_lists_its_presets_by_bank_and_program() {
        let chunk = |id: &[u8], v: &[u8]| [id, &(v.len() as u32).to_le_bytes()[..], v, &vec![0; v.len() % 2]].concat();
        let preset = |name: &str, program: u16, bank: u16| {
            let mut p = name.as_bytes().to_vec();
            p.resize(20, 0);
            p.extend(program.to_le_bytes());
            p.extend(bank.to_le_bytes());
            p.resize(38, 0);
            p
        };
        let info = [&b"INFO"[..], &chunk(b"INAM", b"Old Piano\0")].concat();
        let sounds = [&b"sdta"[..], &chunk(b"smpl", &[1; 500])].concat();
        let lists = [&b"pdta"[..], &chunk(b"phdr", &[preset("Strings", 48, 0), preset("Piano", 0, 0), preset("EOP", 0, 0)].concat()), &chunk(b"inst", &[0; 22 * 3]), &chunk(b"shdr", &[0; 46 * 5])].concat();
        let body = [&b"sfbk"[..], &chunk(b"LIST", &info), &chunk(b"LIST", &sounds), &chunk(b"LIST", &lists)].concat();
        let got = summary("a.sf2", &chunk(b"RIFF", &body)).unwrap();
        for line in ["| Başlık | Old Piano |", "| Çalgılar | 2 |", "| Ses örnekleri | 4 |", "## Hazır sesler · 2", "| 0 | 0 | Piano |\n| 0 | 48 | Strings |"] {
            assert!(got.contains(line), "{line}: {got}");
        }
    }

    #[test]
    fn vst_presets_say_their_name_and_plugin() {
        let mut fxp = vec![0u8; 60];
        fxp[..4].copy_from_slice(b"CcnK");
        fxp[8..12].copy_from_slice(b"FPCh");
        fxp[16..20].copy_from_slice(b"XfsX");
        fxp[28..37].copy_from_slice(b"Huge Bass");
        let got = summary("a.fxp", &fxp).unwrap();
        assert!(got.contains("| Hazır ses | Huge Bass |") && got.contains("| Müzik eklentisi | Serum |"), "{got}");
        fxp[16..20].copy_from_slice(b"Zz9!");
        assert!(summary("a.fxp", &fxp).unwrap().contains("| Müzik eklentisi | Zz9! |"));

        let info = br#"<?xml version="1.0" encoding="utf-8"?><MetaInfo><Attribute id="PlugInName" value="Pro-Q" type="string"/><Attribute id="MusicalCategory" value="Bass|Synth"/></MetaInfo>"#;
        let mut vst3 = [&b"VST3\x01\0\0\0"[..], &[b'A'; 32], &(48 + info.len() as u64).to_le_bytes()].concat();
        vst3.extend(info);
        vst3.extend(b"List\x01\0\0\0Info");
        vst3.extend(48u64.to_le_bytes());
        vst3.extend((info.len() as u64).to_le_bytes());
        let got = summary("a.vstpreset", &vst3).unwrap();
        assert!(got.contains("| Müzik eklentisi | Pro-Q |") && got.contains("| Kategori | Bass · Synth |"), "{got}");
        for n in 0..vst3.len() {
            let _ = summary("cut.vstpreset", &vst3[..n]);
        }
    }

    #[test]
    fn presets_that_describe_themselves_are_read_in_each_program_s_words() {
        let vital = br#"{"author":"Someone","comments":"","preset_name":"Glass","preset_style":"Pad","settings":{"volume":1}}"#;
        let got = summary("a.vital", vital).unwrap();
        for line in ["| Hazır ses | Glass |", "| Yazar | Someone |", "| Kategori | Pad |"] {
            assert!(got.contains(line), "{line}: {got}");
        }
        assert!(!got.contains("volume") && !got.contains("Açıklama"), "{got}");

        let doc = br#"{"presetName":"Reese","presetAuthor":"Me","product":"Serum 2","tags":["Bass","Dark"]}"#;
        let serum = [&b"XferJson\0"[..], &(doc.len() as u64).to_le_bytes(), doc, b"\x01\x02sounds"].concat();
        let got = summary("a.SerumPreset", &serum).unwrap();
        assert!(got.contains("| Müzik eklentisi | Serum 2 |") && got.contains("| Etiketler | Bass · Dark |"), "{got}");
        // a length that is not true
        assert_eq!(summary("b.SerumPreset", &[&b"XferJson\0"[..], &[0xff; 8], b"{}"].concat()), None);

        let mut nisi = 1u32.to_le_bytes().to_vec();
        nisi.extend(b"\x84\xa4name\xa6Choirs\xa6vendor\xd9\x03NI!\xa9bankchain\x93\xa7Kontakt\xa0\xc0\xa4junk\xcd\x01\x02");
        let nks = [&b"RIFF\0\0\0\0NIKSNISI"[..], &(nisi.len() as u32).to_le_bytes(), &nisi].concat();
        let got = summary("a.nksf", &nks).unwrap();
        for line in ["| Hazır ses | Choirs |", "| Yayımcı | NI! |", "| Ses bankası | Kontakt |"] {
            assert!(got.contains(line), "{line}: {got}");
        }
    }

    #[test]
    fn a_file_made_to_fill_the_memory_is_given_up() {
        // a list of nothing but empty lists: one byte each in the file, a hundred times that as a tree
        let lists = VALUES_MAX + 1;
        assert!(tree(format!("[{}[]]", "[],".repeat(lists)).as_bytes()).is_err());
        let mut packed = vec![0xdd];
        packed.extend((lists as u32).to_be_bytes());
        packed.extend(std::iter::repeat_n(0x90, lists));
        assert_eq!(msgpack(&mut &packed[..], 0, &mut { VALUES_MAX }), None);
        assert!(msgpack(&mut &packed[..], 0, &mut { lists + 1 }).is_some());
        // more plugins than any project has, each with a name of its own
        let mut names = Names::default();
        (0..NAMES_MAX * 3).for_each(|n| names.add(n.to_string()));
        names.add("7".into());
        assert_eq!(names.all.len(), NAMES_MAX);
        assert_eq!(names.counted().nth(7).as_deref(), Some("7 ×2"));
    }

    #[test]
    fn a_soundfont_that_is_not_all_there_ends_at_its_first_gap() {
        /// Zeros without an end, and how often they were read.
        struct Gap(u64, usize);
        impl Read for Gap {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.1 += 1;
                assert!(self.1 < 100, "stepped through");
                buf.fill(0);
                self.0 += buf.len() as u64;
                Ok(buf.len())
            }
        }
        impl Seek for Gap {
            fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
                self.0 = match to {
                    SeekFrom::Start(n) => n,
                    SeekFrom::Current(n) => self.0.saturating_add_signed(n),
                    SeekFrom::End(_) => u64::MAX,
                };
                Ok(self.0)
            }
        }
        assert_eq!(told(|s| sound_font(Gap(0, 0), s).unwrap()), "");
    }

    #[test]
    fn a_list_says_each_name_once_and_ends_at_its_limit() {
        let got = told(|s| s.list("Desenler", ["a", "", "b", "a"].map(String::from)));
        assert_eq!(got, "\n## Desenler · 2\n\n- a\n- b\n");
        let got = told(|s| s.list("Desenler", (0..LIST_MAX + 5).map(|i| i.to_string())));
        assert!(got.contains("· 305") && got.ends_with("- 299\n- …\n"), "{got}");
    }
}
