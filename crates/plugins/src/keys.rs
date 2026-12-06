//! The keyboards a keys track plays: a tonewheel organ (setBfree), an analogue polysynth
//! (OB-Xf), a hybrid synth (Surge XT) and a synth with ladder filters (Odin 2), each an LV2 plugin hosted by [`crate::synth`],
//! and the app's own singing-glass synth ([`crate::vitrum`]), which is not a plugin.
//!
//! Every keyboard has a list of [`Sound`]s (what it ships: organ registrations, factory
//! patches) and a list of [`Knob`]s (the controls the app draws itself). A knob's value is
//! in the knob's own units: a drawbar is 0–8, a switch is its position, anything else 0–1.
//! [`values`] gives every knob's value for a sound with the song's changes on top; [`open`]
//! makes the instrument on those values, and [`crate::Instrument::tweak`] moves one knob
//! while it plays (the organ by MIDI controller, the synth by an LV2 parameter message),
//! with no reload and no gap.

use crate::synth::Synth;
use crate::{Event, Instrument, UiTarget};
use aquafire_studio_model::KeysSynth;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const ORGAN_STATE: &str = "http://gareus.org/oss/lv2/b_synth#state";

/// The plugin behind a keyboard.
pub fn uri(k: KeysSynth) -> &'static str {
    match k {
        KeysSynth::Organ => "http://gareus.org/oss/lv2/b_synth",
        KeysSynth::Obxf => "urn:org.surge-synth-team.OB-Xf",
        KeysSynth::Surge => "https://surge-synthesizer.github.io/lv2/surge-xt",
        KeysSynth::Odin => "https://thewavewarden.com/odin2",
        KeysSynth::Vitrum => "",
    }
}

/// Who made a keyboard's plugin, for the credit line on screen.
pub fn credit(k: KeysSynth) -> &'static str {
    match k {
        KeysSynth::Organ => "setBfree, by Fredrik Kilander, Robin Gareus and others (GPL)",
        KeysSynth::Obxf => "OB-Xf, by the Surge Synth Team (GPL)",
        KeysSynth::Surge => "Surge XT, by the Surge Synth Team (GPL)",
        KeysSynth::Odin => "Odin 2, by TheWaveWarden (GPL)",
        KeysSynth::Vitrum => "Vitrum, part of this app",
    }
}

/// One of a keyboard's sounds.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    /// What a song keeps: "Jazz 1 all", "Brass/Obright Stereo".
    pub id: String,
    pub name: String,
    /// The folder it is filed under ("Brass"); empty for the organ.
    pub group: String,
    file: PathBuf,
    /// The organ's settings a registration names, as the program file writes them.
    program: Vec<(String, String)>,
}

/// One control of a keyboard.
#[derive(Debug, Clone, PartialEq)]
pub struct Knob {
    pub id: String,
    pub name: String,
    pub group: String,
    /// The top of its range (it starts at 0): 8 for a drawbar, 1 for a knob, the last
    /// position for a switch.
    pub max: f32,
    /// The positions of a switch by name; empty for a drawbar or a knob.
    pub positions: Vec<String>,
    /// Its value on the keyboard as it comes.
    pub default: f32,
    how: How,
}

#[derive(Debug, Clone, PartialEq)]
enum How {
    /// A MIDI controller on channel 1 and the organ's own name for it.
    Organ { cc: u8 },
    /// An LV2 parameter and the range the plugin takes it in (the knob itself is 0–1).
    Param { uri: String, min: f32, max: f32 },
    /// A knob of the app's own synth, by its place in the list.
    Own,
}

impl Knob {
    pub fn is_drawbar(&self) -> bool {
        self.max == 8.0 && self.positions.is_empty()
    }

    /// `v` inside the knob's range, on a position if it is a switch or a drawbar.
    pub fn clamp(&self, v: f32) -> f32 {
        let v = if v.is_finite() { v.clamp(0.0, self.max) } else { self.default };
        if self.is_drawbar() || !self.positions.is_empty() { v.round() } else { v }
    }

    /// The organ's 0–127 for a value.
    fn midi(&self, v: f32) -> u8 {
        let v = self.clamp(v);
        if self.is_drawbar() {
            // Fully out (8) is 0.
            return (127.0 - v * 127.0 / 8.0).round() as u8;
        }
        match self.positions.len() {
            0 => (v * 127.0).round() as u8,
            2 => if v >= 0.5 { 127 } else { 0 },
            // The rotary speaker: slow, stopped, fast.
            3 => [0, 64, 127][v as usize],
            // The vibrato knob's six positions.
            _ => (v as u8).min(5) * 23,
        }
    }
}

/// The folder the plugins' sounds are in: `share` next to the `lib/lv2` that has them.
fn share() -> Option<PathBuf> {
    let paths = std::env::var_os("LV2_PATH")?;
    std::env::split_paths(&paths).filter_map(|p| Some(p.parent()?.parent()?.join("share"))).find(|s| s.join("setBfree").is_dir() || s.join("surge-xt").is_dir() || s.join("Surge Synth Team").is_dir())
}

fn patches(root: &Path, prefix: &str, out: &mut Vec<Sound>) {
    fn walk(dir: &Path, rel: &str, depth: usize, out: &mut Vec<Sound>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            if p.is_dir() {
                if depth < 4 {
                    walk(&p, &if rel.is_empty() { name } else { format!("{rel}/{name}") }, depth + 1, out);
                }
            } else if let Some(stem) = name.strip_suffix(".fxp").or_else(|| name.strip_suffix(".odin")) {
                out.push(Sound { id: format!("{rel}/{stem}"), name: stem.to_string(), group: rel.to_string(), file: p, program: Vec::new() });
            }
        }
    }
    walk(root, prefix, 0, out);
}

/// The organ's registrations: the programs of its `default.pgm` that set something a keys
/// track hears (the upper manual and the effects).
fn organ_programs(text: &str) -> Vec<Sound> {
    let text: String = text.lines().map(|l| l.split('#').next().unwrap_or("")).collect::<Vec<_>>().join("\n");
    let mut out: Vec<(u32, Sound)> = Vec::new();
    let mut rest = text.as_str();
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else { break };
        let n: Option<u32> = rest[..open].split_whitespace().last().and_then(|w| w.parse().ok());
        let body = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        let Some(n) = n else { continue };
        let mut pairs = Vec::new();
        // Values may be quoted and hold commas and spaces.
        let mut b = body;
        while let Some(eq) = b.find('=') {
            let key = b[..eq].trim_matches(|c: char| c.is_whitespace() || c == ',').to_lowercase();
            let v = b[eq + 1..].trim_start();
            let (val, after) = match v.strip_prefix('"') {
                Some(q) => q.split_once('"').unwrap_or((q, "")),
                None => v.split_once(',').unwrap_or((v, "")),
            };
            pairs.push((key, val.trim().to_string()));
            b = after;
        }
        match out.iter_mut().find(|(k, _)| *k == n) {
            Some((_, s)) => s.program.extend(pairs),
            None => out.push((n, Sound { id: String::new(), name: String::new(), group: String::new(), file: PathBuf::new(), program: pairs })),
        }
    }
    let heard = ["drawbars", "drawbarsupper", "vibrato", "vibratoupper", "perc", "percvol", "percspeed", "percharm", "overdrive", "rotaryspeed", "reverbmix"];
    let mut sounds: Vec<Sound> = Vec::new();
    for (_, mut s) in out {
        let Some(name) = s.program.iter().find(|(k, _)| k == "name").map(|(_, v)| v.clone()) else { continue };
        if !s.program.iter().any(|(k, _)| heard.contains(&k.as_str())) || sounds.iter().any(|o| o.id == name) {
            continue;
        }
        s.id = name.clone();
        s.name = name;
        sounds.push(s);
    }
    sounds
}

/// The folder the Moog-style sounds of a library are listed under again, at the top.
pub const MOOG_STYLE: &str = "Moog style";

/// The sounds their makers named after a Moog (or its ladder filter), filed again under
/// [`MOOG_STYLE`] with where each is from in its name.
fn moog_style(all: &[Sound]) -> Vec<Sound> {
    let is = |n: &str| {
        let n = n.to_lowercase();
        n.contains("moog") || n.starts_with("ladder ") || n == "mini" || n.contains("taurus")
    };
    all.iter()
        .filter(|s| is(&s.name))
        .map(|s| {
            // "Others/Kuniklo/Basses" → "Kuniklo, Basses"; "Factory/Leads" → "Leads".
            let from = s.group.split('/').skip(1).collect::<Vec<_>>().join(", ");
            Sound { id: format!("{MOOG_STYLE}/{} ({from})", s.name), name: format!("{} ({from})", s.name), group: MOOG_STYLE.into(), file: s.file.clone(), program: Vec::new() }
        })
        .collect()
}

/// Every sound a keyboard ships, in the order to list them.
pub fn sounds(k: KeysSynth) -> &'static [Sound] {
    static ALL: [OnceLock<Vec<Sound>>; 5] = [OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new()];
    ALL[k as usize].get_or_init(|| {
        if k == KeysSynth::Vitrum {
            // Its sounds are knob positions, kept with it.
            return crate::vitrum::presets()
                .into_iter()
                .map(|(name, group, set)| Sound { id: name.into(), name: name.into(), group: group.into(), file: PathBuf::new(), program: set.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() })
                .collect();
        }
        let Some(share) = share() else { return Vec::new() };
        let mut out = Vec::new();
        match k {
            KeysSynth::Organ => out = std::fs::read_to_string(share.join("setBfree/pgm/default.pgm")).map(|t| organ_programs(&t)).unwrap_or_default(),
            KeysSynth::Obxf => {
                patches(&share.join("Surge Synth Team/OB-Xf/Patches"), "", &mut out);
                for s in &mut out {
                    s.id = s.id.trim_start_matches('/').to_string();
                }
            }
            KeysSynth::Surge => {
                patches(&share.join("surge-xt/patches_factory"), "Factory", &mut out);
                patches(&share.join("surge-xt/patches_3rdparty"), "Others", &mut out);
                let moog = moog_style(&out);
                out.splice(0..0, moog);
            }
            KeysSynth::Odin => {
                patches(&share.join("odin2/Soundbanks/Factory Presets"), "", &mut out);
                for s in &mut out {
                    s.id = s.id.trim_start_matches('/').to_string();
                }
                // Playable sounds first: the first one is what a new track starts on.
                let first = ["Leads", "Bass", "Keys", "Pads", "Stabs", "Organ", "Instruments"];
                out.sort_by_key(|s| first.iter().position(|g| *g == s.group).unwrap_or(first.len()));
            }
            KeysSynth::Vitrum => {}
        }
        out
    })
}

/// A sound by what a song keeps for it, or by name as someone types it (the whole name
/// first, then a part of it), ignoring case.
pub fn find_sound(k: KeysSynth, name: &str) -> Option<&'static Sound> {
    let all = sounds(k);
    let n = name.trim().to_lowercase();
    if n.is_empty() {
        return None;
    }
    all.iter()
        .find(|s| s.id.to_lowercase() == n)
        .or_else(|| all.iter().find(|s| s.name.to_lowercase() == n))
        .or_else(|| all.iter().find(|s| s.name.to_lowercase().contains(&n)))
        .or_else(|| all.iter().find(|s| s.id.to_lowercase().contains(&n)))
}

fn organ_knobs() -> Vec<Knob> {
    let mut v = Vec::new();
    let bars = [("16", "16'", 8.0), ("513", "5⅓'", 8.0), ("8", "8'", 6.0), ("4", "4'", 0.0), ("223", "2⅔'", 0.0), ("2", "2'", 0.0), ("135", "1⅗'", 0.0), ("113", "1⅓'", 0.0), ("1", "1'", 0.0)];
    for (i, (id, name, default)) in bars.into_iter().enumerate() {
        v.push(Knob { id: format!("upper.drawbar{id}"), name: name.into(), group: "Drawbars".into(), max: 8.0, positions: Vec::new(), default, how: How::Organ { cc: 70 + i as u8 } });
    }
    let switch = |id: &str, name: &str, group: &str, positions: &[&str], default: f32, cc: u8| Knob { id: id.into(), name: name.into(), group: group.into(), max: positions.len() as f32 - 1.0, positions: positions.iter().map(|s| s.to_string()).collect(), default, how: How::Organ { cc } };
    let knob = |id: &str, name: &str, group: &str, default: f32, cc: u8| Knob { id: id.into(), name: name.into(), group: group.into(), max: 1.0, positions: Vec::new(), default, how: How::Organ { cc } };
    v.push(switch("percussion.enable", "Percussion", "Percussion", &["Off", "On"], 0.0, 80));
    v.push(switch("percussion.volume", "Volume", "Percussion", &["Normal", "Soft"], 0.0, 81));
    v.push(switch("percussion.decay", "Decay", "Percussion", &["Slow", "Fast"], 0.0, 82));
    v.push(switch("percussion.harmonic", "Harmonic", "Percussion", &["3rd", "2nd"], 0.0, 83));
    v.push(switch("vibrato.upper", "Vibrato", "Vibrato", &["Off", "On"], 0.0, 31));
    v.push(switch("vibrato.knob", "Type", "Vibrato", &["V1", "C1", "V2", "C2", "V3", "C3"], 0.0, 92));
    v.push(switch("rotary.speed-preset", "Rotary speaker", "Speaker", &["Slow", "Stop", "Fast"], 0.0, 1));
    v.push(switch("overdrive.enable", "Overdrive", "Speaker", &["Off", "On"], 0.0, 65));
    v.push(knob("overdrive.character", "Character", "Speaker", 0.0, 93));
    v.push(knob("reverb.mix", "Reverb", "Speaker", 12.0 / 127.0, 91));
    v.push(knob("swellpedal1", "Swell", "Speaker", 1.0, 7));
    v
}

/// The parameters an LV2 plugin lists in its `dsp.ttl` (as JUCE writes them), as knobs 0–1.
fn param_knobs(ttl: &str, plugin: &str) -> Vec<Knob> {
    let mut out = Vec::new();
    for block in ttl.split("\n\n") {
        let mut lines = block.lines();
        let Some(id) = lines.next().and_then(|l| l.trim().strip_prefix("plug:")) else { continue };
        if !block.contains("a lv2:Parameter") {
            continue;
        }
        let field = |k: &str| block.lines().find_map(|l| l.trim().strip_prefix(k)).map(|v| v.trim().trim_end_matches([';', '.']).trim().trim_matches('"').to_string());
        let num = |k: &str| field(k).and_then(|v| v.parse::<f32>().ok());
        let (Some(min), Some(max)) = (num("lv2:minimum"), num("lv2:maximum")) else { continue };
        if max <= min {
            continue;
        }
        let name = field("rdfs:label").unwrap_or_else(|| id.to_string());
        let default = ((num("lv2:default").unwrap_or(min) - min) / (max - min)).clamp(0.0, 1.0);
        out.push(Knob { group: obxf_group(id).into(), id: id.to_string(), name, max: 1.0, positions: Vec::new(), default, how: How::Param { uri: format!("{plugin}:{id}"), min, max } });
    }
    out
}

/// The panel section an OB-Xf parameter belongs to.
fn obxf_group(id: &str) -> &'static str {
    let starts = |p: &[&str]| p.iter().any(|p| id.starts_with(p));
    if starts(&["LFO1"]) {
        "LFO 1"
    } else if starts(&["LFO2"]) {
        "LFO 2"
    } else if starts(&["FilterEnv"]) && id != "FilterEnvAmount" {
        "Filter envelope"
    } else if starts(&["AmpEnv"]) {
        "Amp envelope"
    } else if starts(&["Filter"]) {
        "Filter"
    } else if starts(&["Osc", "EnvToP", "RingMod", "Noise"]) {
        "Oscillators"
    } else if starts(&["Pan"]) {
        "Voice pan"
    } else if starts(&["Vibrato", "PitchBend", "BendOsc", "Portamento", "Unison", "Polyphony", "NotePriority", "EnvLegato", "Transpose", "Tune", "Volume", "HQ"]) {
        "Master"
    } else {
        "More"
    }
}

/// A keyboard's controls, in the order they are drawn.
pub fn knobs(k: KeysSynth) -> &'static [Knob] {
    static ALL: [OnceLock<Vec<Knob>>; 5] = [OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new()];
    ALL[k as usize].get_or_init(|| match k {
        KeysSynth::Organ => organ_knobs(),
        KeysSynth::Obxf => {
            let ttl = std::env::var_os("LV2_PATH").and_then(|p| std::env::split_paths(&p).find_map(|d| std::fs::read_to_string(d.join("OB-Xf.lv2/dsp.ttl")).ok()));
            ttl.map(|t| param_knobs(&t, uri(k))).unwrap_or_default()
        }
        KeysSynth::Surge | KeysSynth::Odin => Vec::new(),
        KeysSynth::Vitrum => crate::vitrum::defs().into_iter().map(|d| Knob { id: d.id.into(), name: d.name.into(), group: d.group.into(), max: 1.0, positions: Vec::new(), default: d.default, how: How::Own }).collect(),
    })
}

/// A patch file's settings by name: the attributes of the XML in its chunk.
fn patch_attrs(file: &Path) -> Result<Vec<(String, String)>, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let chunk = crate::synth::fxp_chunk(&bytes).ok_or_else(|| format!("{} is not a patch file", file.display()))?;
    let xml = String::from_utf8_lossy(chunk.get(8..).unwrap_or_default());
    let tag = xml.split("<OB-Xf ").nth(1).and_then(|t| t.split('>').next()).ok_or_else(|| format!("{} is not an OB-Xf patch", file.display()))?;
    let mut out = Vec::new();
    let mut rest = tag;
    while let Some(eq) = rest.find("=\"") {
        let key = rest[..eq].trim().rsplit(char::is_whitespace).next().unwrap_or("").to_string();
        let Some((val, after)) = rest[eq + 2..].split_once('"') else { break };
        out.push((key, val.to_string()));
        rest = after;
    }
    Ok(out)
}

/// What a patch file says about itself (author, licence), for the credit line.
pub fn sound_credit(k: KeysSynth, sound: &str) -> String {
    if k != KeysSynth::Obxf {
        return String::new();
    }
    let Some(s) = sounds(k).iter().find(|s| s.id == sound) else { return String::new() };
    let attrs = patch_attrs(&s.file).unwrap_or_default();
    let get = |k: &str| attrs.iter().find(|(a, _)| a.eq_ignore_ascii_case(k)).map(|(_, v)| v.replace("&amp;", "&").replace("&apos;", "'").replace("&quot;", "\"")).filter(|v| !v.is_empty());
    [get("author").map(|a| format!("by {a}")), get("license")].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// Every knob's value, in [`knobs`] order: the keyboard as it comes, then what `sound` sets,
/// then the song's own changes. An unknown sound is an error; an unknown knob in `set` is
/// ignored (a song from a version with other knobs still opens).
pub fn values(k: KeysSynth, sound: &str, set: &BTreeMap<String, f32>) -> Result<Vec<f32>, String> {
    let knobs = knobs(k);
    let mut v: Vec<f32> = knobs.iter().map(|k| k.default).collect();
    let at = |id: &str| knobs.iter().position(|k| k.id == id);
    if !sound.is_empty() {
        let s = sounds(k).iter().find(|s| s.id == sound).ok_or_else(|| format!("{} has no sound called {sound}", k.label()))?;
        match k {
            KeysSynth::Organ => {
                for (key, val) in &s.program {
                    let on = |yes: &[&str]| if yes.iter().any(|y| val.eq_ignore_ascii_case(y)) { 1.0 } else { 0.0 };
                    let mut put = |id: &str, x: f32| {
                        if let Some(i) = at(id) {
                            v[i] = knobs[i].clamp(x);
                        }
                    };
                    match key.as_str() {
                        "drawbars" | "drawbarsupper" => {
                            for (i, d) in val.chars().filter_map(|c| c.to_digit(10)).take(9).enumerate() {
                                v[i] = (d as f32).min(8.0);
                            }
                        }
                        "perc" => put("percussion.enable", on(&["on", "yes", "true"])),
                        "percvol" => put("percussion.volume", on(&["soft", "low", "lo"])),
                        "percspeed" => put("percussion.decay", on(&["fast", "high", "hi"])),
                        "percharm" => put("percussion.harmonic", on(&["second", "2nd", "low", "lo"])),
                        "overdrive" => put("overdrive.enable", on(&["on", "yes", "true"])),
                        "vibratoupper" => put("vibrato.upper", on(&["on", "yes", "true"])),
                        "vibrato" => {
                            if let Some(p) = ["v1", "c1", "v2", "c2", "v3", "c3"].iter().position(|p| val.eq_ignore_ascii_case(p)) {
                                put("vibrato.knob", p as f32);
                            }
                        }
                        "rotaryspeed" => put("rotary.speed-preset", if on(&["tremolo", "fast", "high", "hi"]) > 0.0 { 2.0 } else if on(&["chorale", "slow", "low", "lo"]) > 0.0 { 0.0 } else { 1.0 }),
                        "reverbmix" => put("reverb.mix", val.parse().unwrap_or(0.0)),
                        _ => {}
                    }
                }
            }
            KeysSynth::Obxf => {
                for (key, val) in patch_attrs(&s.file)? {
                    if let (Some(i), Ok(x)) = (at(&key), val.parse::<f32>()) {
                        v[i] = knobs[i].clamp(x);
                    }
                }
            }
            KeysSynth::Vitrum => {
                for (key, val) in &s.program {
                    if let (Some(i), Ok(x)) = (at(key), val.parse::<f32>()) {
                        v[i] = knobs[i].clamp(x);
                    }
                }
            }
            KeysSynth::Surge | KeysSynth::Odin => {}
        }
    }
    for (id, x) in set {
        if let Some(i) = at(id) {
            v[i] = knobs[i].clamp(*x);
        }
    }
    Ok(v)
}

/// A keyboard that plays: the plugin, and its knobs moved as it runs.
pub struct Keys {
    synth: Synth,
    kind: KeysSynth,
    /// Per knob: the LV2 parameter's id in this instance, for the synths.
    params: Vec<u32>,
    /// Controller moves waiting for the next block, then the block's own events after them.
    pending: Vec<Event>,
    block: Vec<Event>,
}

/// Loads keyboard `k` on `sound` with the song's changes. Slow (a plugin starts up): for a
/// thread of its own. `offline` is for bounces.
pub fn open(k: KeysSynth, sound: &str, set: &BTreeMap<String, f32>, sample_rate: u32, offline: bool) -> Result<Box<dyn Instrument>, String> {
    let vals = values(k, sound, set)?;
    if k == KeysSynth::Vitrum {
        return Ok(Box::new(crate::vitrum::Vitrum::new(&vals, sample_rate, offline)));
    }
    let knobs = knobs(k);
    let mut synth = Synth::load(uri(k), None, sample_rate, offline)?;
    let mut params = Vec::new();
    match k {
        KeysSynth::Organ => {
            let body: String = knobs.iter().zip(&vals).map(|(k, v)| format!("M {}={}\n", k.id, k.midi(*v))).collect();
            synth.restore_value(ORGAN_STATE, &body)?;
        }
        KeysSynth::Obxf | KeysSynth::Surge => {
            if let Some(s) = sounds(k).iter().find(|s| s.id == sound) {
                synth.load_fxp(&s.file)?;
            }
        }
        KeysSynth::Odin => {
            if let Some(s) = sounds(k).iter().find(|s| s.id == sound) {
                synth.load_odin(&s.file)?;
            }
        }
        KeysSynth::Vitrum => {}
    }
    if k != KeysSynth::Organ {
        params = knobs.iter().map(|k| if let How::Param { uri, .. } = &k.how { synth.param(uri) } else { 0 }).collect();
    }
    let mut keys = Keys { synth, kind: k, params, pending: Vec::with_capacity(512), block: Vec::with_capacity(2048) };
    if k == KeysSynth::Obxf {
        // The patch file put the sound on; the song's own changes go on top.
        for (i, knob) in knobs.iter().enumerate() {
            if set.contains_key(&knob.id) {
                keys.tweak(i as u16, vals[i]);
            }
        }
    }
    // These take their state in over the next blocks, so run it quietly until it has settled.
    // The organ rebuilds itself on a worker and is far too quiet until it has (measured: 11 dB
    // down with no wait, right from 30 ms on; it gets 600). The synths sound the same after
    // no wait at all as after 600 ms (within what two loads of one sound differ by), so they
    // get a few blocks: going through sounds must be quick.
    let settle_ms = if k == KeysSynth::Organ { 600 } else { 60 };
    let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let t0 = std::time::Instant::now();
    while t0.elapsed().as_millis() < settle_ms {
        keys.run(&[], &mut l, &mut r);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    Ok(Box::new(keys))
}

impl Instrument for Keys {
    fn run(&mut self, events: &[Event], left: &mut [f32], right: &mut [f32]) {
        if self.pending.is_empty() {
            self.synth.run(events, left, right);
            return;
        }
        // Never grows here: what does not fit waits for the next block.
        self.block.clear();
        let room = self.block.capacity().saturating_sub(events.len());
        let take = self.pending.len().min(room);
        self.block.extend(self.pending.drain(..take));
        self.block.extend_from_slice(&events[..events.len().min(self.block.capacity() - self.block.len())]);
        self.synth.run(&self.block, left, right);
    }

    fn tweak(&mut self, knob: u16, value: f32) {
        let Some(k) = knobs(self.kind).get(knob as usize) else { return };
        match &k.how {
            How::Organ { cc } => {
                if self.pending.len() < self.pending.capacity() {
                    self.pending.push(Event { at: 0, data: [0xb0, *cc, k.midi(value)] });
                }
            }
            How::Param { min, max, .. } => {
                if let Some(id) = self.params.get(knob as usize).copied().filter(|id| *id != 0) {
                    self.synth.set_param(id, min + k.clamp(value) * (max - min));
                }
            }
            How::Own => {}
        }
    }

    fn ui(&self) -> Option<UiTarget> {
        self.synth.ui()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apps_own_synth_has_sounds_and_knobs_without_any_plugin() {
        let k = KeysSynth::Vitrum;
        assert_eq!(sounds(k)[0].id, "Tortuga");
        // The reference sound is every knob where it starts; a sound moves some, the song more.
        let base = values(k, "Tortuga", &BTreeMap::new()).unwrap();
        assert_eq!(base, knobs(k).iter().map(|k| k.default).collect::<Vec<_>>());
        let at = |id: &str| knobs(k).iter().position(|k| k.id == id).unwrap();
        let soft = values(k, &find_sound(k, "velvet").unwrap().id, &BTreeMap::from([("tape".to_string(), 0.9)])).unwrap();
        assert!(soft[at("tube")] > 0.0 && soft[at("tape")] == 0.9 && soft[at("richness")] == base[at("richness")]);
        assert!(values(k, "nothing", &BTreeMap::new()).is_err());
        let mut inst = open(k, "Tortuga", &BTreeMap::new(), 48000, true).unwrap();
        let (mut l, mut r) = (vec![0.0f32; 4800], vec![0.0f32; 4800]);
        inst.run(&[Event::key(0, 71, 100)], &mut l, &mut r);
        assert!(l.iter().chain(&r).any(|x| x.abs() > 0.01));
        assert!(inst.ui().is_none());
    }

    #[test]
    fn organ_programs_are_read_with_their_settings_merged() {
        let text = "# a comment\n1 {name=\"Jazz 1 all\",\n   drawbars=\"888 0000 000\",\n   perc=on, # yes\n percvol=soft}\n2 {name=\"Lower only\", drawbarslower=\"800 000 000\"}\n3 { name=\"Rock\" }\n3 { drawbarsupper=\"888 8888 88\", rotaryspeed=fast }\n";
        let p = organ_programs(text);
        assert_eq!(p.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["Jazz 1 all", "Rock"], "a program a keys track cannot hear is left out");
        assert!(p[0].program.contains(&("drawbars".into(), "888 0000 000".into())));
        assert!(p[0].program.contains(&("percvol".into(), "soft".into())));
        assert!(p[1].program.contains(&("rotaryspeed".into(), "fast".into())));
    }

    #[test]
    fn moog_style_sounds_are_listed_again_under_their_own_folder() {
        let s = |group: &str, name: &str| Sound { id: format!("{group}/{name}"), name: name.into(), group: group.into(), file: PathBuf::from(format!("{name}.fxp")), program: Vec::new() };
        let all = [s("Factory/Leads", "Moogy Saw"), s("Factory/Leads", "Minimal"), s("Others/Kuniklo/Leads", "Mini"), s("Others/Someone/Basses", "Ladder 4"), s("Factory/Pads", "Warm")];
        let m = moog_style(&all);
        assert_eq!(m.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["Moog style/Moogy Saw (Leads)", "Moog style/Mini (Kuniklo, Leads)", "Moog style/Ladder 4 (Someone, Basses)"]);
        assert!(m.iter().all(|s| s.group == MOOG_STYLE));
        assert_eq!(m[1].file, all[2].file, "the same patch file");
    }

    #[test]
    fn a_drawbar_fully_out_is_the_organs_zero() {
        let k = organ_knobs();
        assert_eq!(k[0].midi(8.0), 0);
        assert_eq!(k[0].midi(0.0), 127);
        assert_eq!(k[2].midi(6.0), 32, "the 8' as the organ comes");
        let rotary = k.iter().find(|k| k.id == "rotary.speed-preset").unwrap();
        assert_eq!([rotary.midi(0.0), rotary.midi(1.0), rotary.midi(2.0)], [0, 64, 127]);
        let vib = k.iter().find(|k| k.id == "vibrato.knob").unwrap();
        assert_eq!(vib.midi(5.0), 115);
        assert_eq!(vib.clamp(9.0), 5.0);
    }

    #[test]
    fn parameters_are_read_from_a_plugins_list() {
        let ttl = "@prefix plug: <urn:x:> .\n\nplug:FilterCutoff\n\ta lv2:Parameter ;\n\trdfs:label \"Filter Cutoff\" ;\n\trdfs:range atom:Float ;\n\tlv2:default 75 ;\n\tlv2:minimum -45 ;\n\tlv2:maximum 75 .\n\nplug:Other\n\ta lv2:Thing .\n";
        let k = param_knobs(ttl, "urn:x");
        assert_eq!(k.len(), 1);
        assert_eq!((k[0].id.as_str(), k[0].name.as_str(), k[0].group.as_str(), k[0].default), ("FilterCutoff", "Filter Cutoff", "Filter", 1.0));
        assert_eq!(k[0].how, How::Param { uri: "urn:x:FilterCutoff".into(), min: -45.0, max: 75.0 });
    }
}
