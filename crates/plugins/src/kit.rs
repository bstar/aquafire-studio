//! DrumGizmo drum kits on disk: `~/Music/Aquafire Studio/kits/<Kit>/<kit>.xml` plus its MIDI map.
//!
//! Only the kit folders' top level is read (the kit and MIDI map files are small XML files
//! next to an `Instruments/` folder of samples), so listing kits never walks the samples.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Kit {
    /// The kit's own name (`<drumkit name="…">`), or its folder's.
    pub name: String,
    /// The drumkit XML file.
    pub file: PathBuf,
    /// The MIDI map XML file (note → instrument).
    pub midimap: Option<PathBuf>,
    /// Output channels in order: DrumGizmo's output N plays channel N.
    pub channels: Vec<String>,
    /// MIDI note → instrument name, from the MIDI map.
    pub map: Vec<(u8, String)>,
    /// Spare copies of a drum, for fast repeats: (the drum's note, its spares' notes). In the
    /// MIDI map a spare is an instrument named `<drum>_spare<N>`; it is not in `map`, so it
    /// is never a drum of its own. See [`crate::drumgizmo::DrumGizmo`]'s `Spread`.
    pub spares: Vec<(u8, Vec<u8>)>,
}

impl Kit {
    /// The instrument a note plays, if the map has it.
    pub fn instrument(&self, note: u8) -> Option<&str> {
        self.map.iter().find(|(n, _)| *n == note).map(|(_, i)| i.as_str())
    }

    /// The note that sounds a kick (or the lowest mapped note), for checking the kit loaded.
    pub fn probe_note(&self) -> u8 {
        self.map.iter().find(|(_, i)| i.to_lowercase().contains("kick")).or(self.map.first()).map_or(36, |(n, _)| *n)
    }

    /// One note for each instrument the map plays, the kick first: DrumGizmo loads its
    /// instruments one after another, and a hit on one not loaded yet is silent.
    pub fn probe_notes(&self) -> Vec<u8> {
        let mut out = vec![self.probe_note()];
        let mut seen: Vec<&str> = self.instrument(out[0]).into_iter().collect();
        for (n, i) in &self.map {
            if !seen.contains(&i.as_str()) {
                seen.push(i);
                out.push(*n);
            }
        }
        out.extend(self.spares.iter().flat_map(|(_, s)| s.iter().copied()));
        out
    }
}

/// Where kits live: `kits` in the library folder.
pub fn kits_dir() -> PathBuf {
    aquafire_studio_model::folders::library().join("kits")
}

/// The first 4 KB of a file, as text.
fn head(path: &Path) -> String {
    use std::io::Read;
    let mut buf = vec![0u8; 4096];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut buf)).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

fn xml_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml")))
        .collect();
    v.sort();
    v
}

/// Every kit in `dir`: each folder in it (and one level below, for zips that unpack into a
/// folder of their own) holding a drumkit XML file. A folder with several kit files (a full
/// and a small version) gives one kit per file.
pub fn find_kits(dir: &Path) -> Vec<Kit> {
    let mut kits = Vec::new();
    let mut folders: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    folders.sort();
    for f in folders {
        let found = kits_in(&f);
        if found.is_empty() {
            let mut sub: Vec<PathBuf> = std::fs::read_dir(&f).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            sub.sort();
            for s in sub {
                kits.extend(kits_in(&s));
            }
        } else {
            kits.extend(found);
        }
    }
    kits
}

/// The kits in one kit folder.
pub fn kits_in(folder: &Path) -> Vec<Kit> {
    let files = xml_files(folder);
    let maps: Vec<&PathBuf> = files.iter().filter(|p| head(p).contains("<midimap")).collect();
    // The general MIDI map when a kit has several.
    let general = maps.iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("midimap"))).or(maps.first()).map(|p| (*p).clone());
    let kit_files: Vec<&PathBuf> = files.iter().filter(|p| head(p).contains("<drumkit")).collect();
    let mut kits: Vec<Kit> = kit_files
        .iter()
        .filter_map(|p| {
            // A kit in several sizes (`CrocellKit_full.xml`) has a map per size (`Midimap_full.xml`).
            let own = variant(p).and_then(|v| maps.iter().find(|m| variant(m).as_deref() == Some(v.as_str())).map(|m| (*m).clone()));
            read_kit(p, own.as_deref().or(general.as_deref())).ok()
        })
        .collect();
    // Same-named sizes get their size in the name: "CrocellKit (full)".
    let names: Vec<String> = kits.iter().map(|k| k.name.clone()).collect();
    for k in &mut kits {
        if names.iter().filter(|n| **n == k.name).count() > 1
            && let Some(v) = variant(&k.file)
        {
            k.name = format!("{} ({v})", k.name);
        }
    }
    kits
}

/// What follows the last `_` in a file's name (`CrocellKit_full.xml` → `full`).
fn variant(p: &Path) -> Option<String> {
    let stem = p.file_stem()?.to_string_lossy().to_lowercase();
    stem.rsplit_once('_').map(|(_, v)| v.to_string()).filter(|v| !v.is_empty())
}

/// Reads a kit file and its MIDI map.
pub fn read_kit(file: &Path, midimap: Option<&Path>) -> Result<Kit, String> {
    let xml = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let root = tags(&xml, "drumkit").next().ok_or_else(|| format!("{} is not a DrumGizmo kit", file.display()))?;
    let folder_name = file.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name = attr(root, "name").filter(|n| !n.trim().is_empty()).unwrap_or(folder_name);
    let channels = tags(&xml, "channel").filter_map(|t| attr(t, "name")).collect();
    let mut map = Vec::new();
    if let Some(m) = midimap
        && let Ok(text) = std::fs::read_to_string(m)
    {
        for t in tags(&text, "map") {
            if let (Some(n), Some(i)) = (attr(t, "note").and_then(|n| n.trim().parse::<u8>().ok()), attr(t, "instr")) {
                map.push((n, i));
            }
        }
        map.sort_by_key(|(n, _)| *n);
    }
    let spares = take_spares(&mut map);
    Ok(Kit { name, file: file.to_path_buf(), midimap: midimap.map(Path::to_path_buf), channels, map, spares })
}

/// What marks a spare copy of a drum in a MIDI map: `KDrumR_spare2` is a spare of `KDrumR`.
const SPARE: &str = "_spare";

/// Takes the spare copies out of `map` and gives them by the note of the drum they stand in
/// for. A spare of a drum the map does not have is dropped.
fn take_spares(map: &mut Vec<(u8, String)>) -> Vec<(u8, Vec<u8>)> {
    let mut out: Vec<(u8, Vec<u8>)> = Vec::new();
    let (drums, extra): (Vec<_>, Vec<_>) = std::mem::take(map).into_iter().partition(|(_, i)| !i.contains(SPARE));
    for (note, name) in extra {
        let base = name.split(SPARE).next().unwrap_or_default();
        if let Some((drum, _)) = drums.iter().find(|(_, i)| i == base) {
            match out.iter_mut().find(|(d, _)| d == drum) {
                Some((_, s)) => s.push(note),
                None => out.push((*drum, vec![note])),
            }
        }
    }
    *map = drums;
    out
}

/// The text of each `<name …>` opening tag (exactly that name, not `<namemap`).
fn tags<'a>(xml: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    let open = format!("<{name}");
    let mut rest = xml;
    std::iter::from_fn(move || {
        loop {
            let i = rest.find(&open)?;
            let after = &rest[i + open.len()..];
            let end = after.find('>')?;
            let tag = &after[..end];
            rest = &after[end..];
            if tag.starts_with(|c: char| c.is_whitespace() || c == '/') || tag.is_empty() {
                return Some(tag);
            }
        }
    })
}

/// An attribute's value in a tag's text, with the XML entities undone.
fn attr(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    loop {
        let i = rest.find(name)?;
        let before_ok = i == 0 || rest[..i].ends_with(|c: char| c.is_whitespace());
        let after = rest[i + name.len()..].trim_start();
        if before_ok && let Some(v) = after.strip_prefix('=') {
            let v = v.trim_start();
            let q = v.chars().next()?;
            if q == '"' || q == '\'' {
                let body = &v[1..];
                let end = body.find(q)?;
                return Some(unescape(&body[..end]));
            }
        }
        rest = &rest[i + name.len()..];
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

pub(crate) fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Where a kit channel sits in the stereo mix (−1 left … +1 right), from its name: overheads
/// and rooms named left/right go to their side, close mics stay centre.
pub fn channel_pan(name: &str) -> f32 {
    let n = name.trim().to_lowercase();
    let side = |word: &str, letter: char| {
        n.ends_with(word) || n.strip_suffix(letter).is_some_and(|rest| rest.ends_with(|c: char| !c.is_alphanumeric()) || rest.ends_with("oh") || rest.ends_with("amb") || rest.ends_with("room"))
    };
    if side("left", 'l') {
        -1.0
    } else if side("right", 'r') {
        1.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spare_copies_leave_the_map_and_go_with_their_drum() {
        let mut map: Vec<(u8, String)> = [(24, "KDrumR_spare2"), (25, "KDrumR_spare3"), (30, "Gong_spare2"), (36, "KDrumR"), (38, "Snare")].map(|(n, i)| (n, i.to_string())).into();
        let spares = take_spares(&mut map);
        assert_eq!(map, [(36, "KDrumR".to_string()), (38, "Snare".to_string())]);
        assert_eq!(spares, [(36, vec![24, 25])]);
        let kit = Kit { name: "k".into(), file: "/k.xml".into(), midimap: None, channels: vec![], map, spares };
        assert_eq!(kit.probe_notes(), [36, 38, 24, 25], "the spares are loaded and checked too");
    }

    #[test]
    fn reads_tags_and_attributes() {
        let xml = r#"<drumkit name="Shitty kit" description="a &amp; b"><channels><channel name="kick" /><channel name='OH-L'/></channels>
            <instrument name="kick"><channelmap in="kick" out="kick"/></instrument></drumkit>"#;
        assert_eq!(attr(tags(xml, "drumkit").next().unwrap(), "name").as_deref(), Some("Shitty kit"));
        assert_eq!(attr(tags(xml, "drumkit").next().unwrap(), "description").as_deref(), Some("a & b"));
        let ch: Vec<String> = tags(xml, "channel").filter_map(|t| attr(t, "name")).collect();
        assert_eq!(ch, ["kick", "OH-L"]);
        // `in` inside `name="…in…"` is not the attribute.
        assert_eq!(attr(r#"map instr="kick" note="36""#, "note").as_deref(), Some("36"));
    }

    #[test]
    fn kit_sizes_get_their_own_maps_and_names() {
        let d = std::env::temp_dir().join(format!("aquafire-studio-kit-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for v in ["full", "tiny"] {
            std::fs::write(d.join(format!("Kit_{v}.xml")), r#"<drumkit name="Kit"><channels><channel name="kick"/></channels></drumkit>"#).unwrap();
            let n = if v == "full" { 36 } else { 35 };
            std::fs::write(d.join(format!("Midimap_{v}.xml")), format!(r#"<midimap><map note="{n}" instr="kick"/></midimap>"#)).unwrap();
        }
        let kits = kits_in(&d);
        std::fs::remove_dir_all(&d).unwrap();
        let got: Vec<(String, u8)> = kits.iter().map(|k| (k.name.clone(), k.map[0].0)).collect();
        assert_eq!(got, [("Kit (full)".to_string(), 36), ("Kit (tiny)".to_string(), 35)]);
    }

    #[test]
    fn pans_channels_by_name() {
        for (n, p) in [("OH-L", -1.0), ("OH-R", 1.0), ("Room-L", -1.0), ("AmbLeft", -1.0), ("AmbRight", 1.0), ("OHL", -1.0), ("OHR", 1.0), ("kick", 0.0), ("Snare", 0.0), ("Floor", 0.0), ("Ride", 0.0), ("Hihat", 0.0), ("Tom1", 0.0), ("KDrumOutside", 0.0)] {
            assert_eq!(channel_pan(n), p, "{n}");
        }
    }
}
