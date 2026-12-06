//! The guitar rig as the engine runs it: the current tone, its loaded gear, and the album's
//! library of tones, amp captures and cab IRs.
//!
//! Tone changes are settings, not song edits: they are saved to the tone's file at once and
//! are not undo steps (A/B and saved tones are how you go back).

use serde::Serialize;
use aquafire_studio_devices::{self as dev, CaptureInfo, Loaded, Swap, ToneHost, ToneParams, ToneProcessor};
use aquafire_studio_model::eq::{EQ_MAX_DB, MAX_BANDS};
use aquafire_studio_model::tone::{self as mt, AMPS_DIR, CABS_DIR, Rig, StackKnob, Tone};
use aquafire_studio_model::{BandKind, Eq, EqBand};
use std::path::{Path, PathBuf};

/// Bump to render every take again (the chain's sound changed).
const REAMP_VERSION: u32 = 1;

/// What a take sounds like through `tone` at `bpm` and `level_db`: equal keys, equal sound.
/// The name, star and notes are not part of it.
pub fn reamp_key(tone: &Tone, bpm: f64, level_db: f32) -> String {
    let plain = Tone { name: String::new(), favourite: false, notes: String::new(), ..tone.clone() };
    let body = serde_json::to_string(&plain).expect("tone serializes");
    let text = format!("{REAMP_VERSION}|{bpm:.4}|{level_db:.2}|{body}");
    // FNV-1a: the same on every run and build.
    let h = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3));
    format!("{h:016x}")
}

/// The clean guitar `di` played through `tone`: what recording it through that tone would
/// have given, as stereo. Runs a chain of its own, so it can be called from any thread.
pub fn reamp(album: &Path, rig: &Rig, tone: &Tone, bpm: f64, level_db: f32, di: &[f32], sample_rate: u32) -> Result<[Vec<f32>; 2], String> {
    if sample_rate != DEVICE_RATE {
        return Err(format!("the clean guitar is at {sample_rate} Hz, the tone runs at {DEVICE_RATE}"));
    }
    let (rig, mut chain) = ToneRig::offline(album, rig.clone(), tone, bpm, level_db);
    if let Some(p) = rig.problems.first() {
        return Err(p.clone());
    }
    const BLOCK: usize = 512;
    let (mut l, mut r) = (vec![0.0f32; di.len()], vec![0.0f32; di.len()]);
    // Silence first, so the chain's fades and gate are where they are mid-song.
    let (mut sl, mut sr) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    for _ in 0..(DEVICE_RATE as usize / 2 / BLOCK) {
        chain.process(&[0.0; BLOCK], &mut sl, &mut sr);
    }
    let mut at = 0;
    while at < di.len() {
        let n = BLOCK.min(di.len() - at);
        chain.process(&di[at..at + n], &mut l[at..at + n], &mut r[at..at + n]);
        at += n;
    }
    Ok([l, r])
}

/// The engine runs at the interface's rate; captures and IRs are built for it.
pub const DEVICE_RATE: u32 = 48_000;

pub struct ToneRig {
    album: PathBuf,
    host: ToneHost,
    processor: Option<ToneProcessor>,
    pub tone: Tone,
    pub rig: Rig,
    pub pedal: Option<CaptureInfo>,
    pub amp: Option<CaptureInfo>,
    cab_a: bool,
    cab_b: bool,
    /// Why gear the tone names did not load (shown on the Tone card).
    pub problems: Vec<String>,
    bpm: f64,
    pub(crate) autosave: bool,
    /// The tone in use belongs to a track: the engine keeps it in the song, and the album's
    /// saved tone of the same name is left alone.
    pub(crate) own: bool,
    /// The shared tone, kept while a track's own is in use.
    kept: Option<Tone>,
}

/// The current tone as the assistant sees it.
#[derive(Debug, Clone, Serialize)]
pub struct ToneSummary {
    pub tone: Tone,
    pub amp: Option<String>,
    pub pedal: Option<String>,
    /// The amp capture already includes a cab, so a cab IR would be a second one.
    pub amp_includes_cab: Option<bool>,
    pub monitoring: bool,
    pub monitor_db: f32,
    pub interface_dbu: Option<f32>,
    pub problems: Vec<String>,
    /// Saved tones in the album.
    pub tones: Vec<String>,
    /// `.nam` files under the album's `amps/` folder (album-relative).
    pub amps: Vec<String>,
    /// `.wav` files under the album's `cabs/` folder (album-relative).
    pub cabs: Vec<String>,
}

/// One capture in the browser.
#[derive(Debug, Clone)]
pub struct LibraryCapture {
    /// Album-relative when inside the album.
    pub rel: PathBuf,
    pub info: Result<CaptureInfo, String>,
}

/// What the album has to choose from: captures (with their metadata), cab IRs and tones.
#[derive(Debug, Clone, Default)]
pub struct Library {
    pub captures: Vec<LibraryCapture>,
    /// Album-relative `.wav` paths under `cabs/`.
    pub cabs: Vec<PathBuf>,
    pub tones: Vec<String>,
}

/// Reads the album's library from disk. Reading every capture's metadata takes a while for a
/// big folder, so callers run this off the UI thread; it needs no engine lock.
pub fn scan_library(album: &Path) -> Library {
    Library {
        captures: files_under(&album.join(AMPS_DIR), "nam")
            .into_iter()
            .map(|p| LibraryCapture { rel: mt::relative_to(album, &p), info: dev::probe_capture(&p).map_err(|e| e.to_string()) })
            .collect(),
        cabs: files_under(&album.join(CABS_DIR), "wav").into_iter().map(|p| mt::relative_to(album, &p)).collect(),
        tones: Tone::list(album).into_iter().map(|t| t.name).collect(),
    }
}

fn files_under(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// The first tone's name, before any is saved.
const DEFAULT_TONE: &str = "Mark lead";

impl ToneRig {
    /// `autosave` false keeps the rig and tones off disk (tests).
    pub fn new(album: PathBuf, autosave: bool) -> ToneRig {
        let (host, processor) = dev::tone_chain(DEVICE_RATE as f32);
        let rig = if autosave { Rig::load() } else { Rig::default() };
        // The tone in use last time; else one already saved (the default name first); else a new one.
        let saved = || {
            let all = Tone::list(&album);
            let pick = all.iter().position(|t| t.name == DEFAULT_TONE).unwrap_or(0);
            all.into_iter().nth(pick)
        };
        let tone = rig
            .tone
            .as_deref()
            .and_then(|n| Tone::load(&Tone::path_in(&album, n)).ok())
            .or_else(|| if autosave { saved() } else { None })
            .unwrap_or_else(|| Tone { name: DEFAULT_TONE.into(), ..Default::default() });
        let mut rig = rig;
        rig.tone = Some(tone.name.clone());
        let mut r = ToneRig { album, host, processor: Some(processor), tone, rig, pedal: None, amp: None, cab_a: false, cab_b: false, problems: Vec::new(), bpm: 120.0, autosave, own: false, kept: None };
        r.load_gear();
        r.publish();
        r
    }

    /// The audio thread's end, for the audio client (once).
    pub fn take_processor(&mut self) -> Option<ToneProcessor> {
        self.processor.take()
    }

    /// The audio thread's level meters (shared, so the UI can read them without the engine).
    pub fn meters(&self) -> std::sync::Arc<dev::Meters> {
        self.host.meters.clone()
    }

    pub fn album(&self) -> &Path {
        &self.album
    }

    /// The song tempo, for the synced echo.
    pub fn set_bpm(&mut self, bpm: f64) {
        if (bpm - self.bpm).abs() > 1e-9 {
            self.bpm = bpm;
            self.publish();
        }
    }

    pub fn params(&self) -> ToneParams {
        self.host.params()
    }

    fn publish(&mut self) {
        let gear = Loaded { pedal: self.pedal.as_ref(), amp: self.amp.as_ref(), cab_a: self.cab_a, cab_b: self.cab_b };
        let p = ToneParams::build(&self.tone, &self.rig, gear, self.bpm, DEVICE_RATE as f32);
        self.host.set_params(p);
        self.host.collect();
    }

    fn save(&mut self) -> Result<(), crate::Error> {
        if !self.own {
            // So the next start opens this tone again.
            self.rig.tone = Some(self.tone.name.clone());
        }
        if self.autosave {
            if !self.own {
                self.tone.save(&self.album)?;
            }
            self.rig.save();
        }
        Ok(())
    }

    /// Puts `tone` in use: a track's own (`own`) or the shared one. Captures and IRs are only
    /// loaded again when they differ from what is loaded.
    pub(crate) fn adopt(&mut self, tone: Tone, own: bool) {
        let gear = |t: &Tone| (t.pedal.model.clone(), t.amp.model.clone(), t.cab.ir.clone(), t.cab.ir_b.clone());
        let reload = gear(&tone) != gear(&self.tone);
        if own && !self.own {
            self.kept = Some(self.tone.clone());
        }
        self.tone = tone;
        self.own = own;
        if reload {
            self.load_gear();
        }
        self.publish();
    }

    /// A rig of its own for rendering off the audio thread: this tone, heard at `level_db`.
    pub(crate) fn offline(album: &Path, mut rig: Rig, tone: &Tone, bpm: f64, level_db: f32) -> (ToneRig, ToneProcessor) {
        let (host, processor) = dev::tone_chain(DEVICE_RATE as f32);
        rig.monitor = true;
        rig.monitor_db = level_db;
        let mut r = ToneRig { album: album.to_path_buf(), host, processor: None, tone: tone.clone(), rig, pedal: None, amp: None, cab_a: false, cab_b: false, problems: Vec::new(), bpm, autosave: false, own: true, kept: None };
        r.load_gear();
        r.publish();
        (r, processor)
    }

    /// Back to the shared tone: the album's saved tone last in use.
    pub(crate) fn shared(&mut self) {
        let saved = || self.rig.tone.as_deref().and_then(|n| Tone::load(&Tone::path_in(&self.album, n)).ok());
        let tone = if self.own { self.kept.clone().or_else(saved) } else { None }.unwrap_or_else(|| self.tone.clone());
        self.adopt(tone, false);
    }

    fn send(&mut self, s: Swap) {
        if let Err(e) = self.host.send(s) {
            log::warn!("tone: {e}");
        }
    }

    /// Loads everything the tone names, recording what failed.
    fn load_gear(&mut self) {
        self.problems.clear();
        for slot in [Slot::Pedal, Slot::Amp] {
            let path = self.capture(slot).model.clone();
            if let Err(e) = self.load_slot(slot, path.as_deref()) {
                self.problems.push(e.to_string());
            }
        }
        if let Err(e) = self.reload_cab() {
            self.problems.push(e.to_string());
        }
    }

    fn capture(&mut self, slot: Slot) -> &mut mt::Capture {
        match slot {
            Slot::Pedal => &mut self.tone.pedal,
            Slot::Amp => &mut self.tone.amp,
        }
    }

    fn load_slot(&mut self, slot: Slot, path: Option<&Path>) -> Result<(), crate::Error> {
        let loaded = match path {
            Some(p) => {
                let full = mt::resolve(&self.album, p);
                let (cap, info) = dev::load_capture(&full, DEVICE_RATE as f32).map_err(|e| crate::Error::Invalid(e.to_string()))?;
                Some((cap, info))
            }
            None => None,
        };
        let (cap, info) = loaded.map(|(c, i)| (Some(c), Some(i))).unwrap_or((None, None));
        match slot {
            Slot::Pedal => {
                self.pedal = info;
                self.send(Swap::Pedal(cap));
            }
            Slot::Amp => {
                self.amp = info;
                self.send(Swap::Amp(cap));
            }
        }
        Ok(())
    }

    fn reload_cab(&mut self) -> Result<(), crate::Error> {
        let a = self.tone.cab.ir.as_deref().map(|p| mt::resolve(&self.album, p));
        let b = self.tone.cab.ir_b.as_deref().map(|p| mt::resolve(&self.album, p));
        let (ca, cb) = dev::load_cab(a.as_deref(), b.as_deref(), DEVICE_RATE).map_err(|e| crate::Error::Invalid(e.to_string()))?;
        self.cab_a = ca.is_some();
        self.cab_b = cb.is_some();
        self.send(Swap::CabA(ca));
        self.send(Swap::CabB(cb));
        Ok(())
    }

    fn file_arg(&self, path: &str, dir: &str) -> Option<PathBuf> {
        if path.eq_ignore_ascii_case("none") || path.is_empty() {
            return None;
        }
        let p = PathBuf::from(path);
        // A bare name is looked for in the album folder for that kind of file.
        let p = if p.is_absolute() || p.exists() || self.album.join(&p).exists() { p } else { Path::new(dir).join(p) };
        let full = mt::resolve(&self.album, &p);
        Some(mt::relative_to(&self.album, &full))
    }

    pub fn load_capture(&mut self, slot: &str, path: &str) -> Result<String, crate::Error> {
        let slot = Slot::parse(slot)?;
        let file = self.file_arg(path, AMPS_DIR);
        self.load_slot(slot, file.as_deref())?;
        self.capture(slot).model = file.clone();
        if file.is_some() {
            self.capture(slot).on = true;
        }
        self.problems.clear();
        self.publish();
        self.save()?;
        let info = match slot {
            Slot::Pedal => &self.pedal,
            Slot::Amp => &self.amp,
        };
        Ok(match info {
            Some(i) => {
                let cab = if slot == Slot::Amp && i.includes_cab == Some(true) { " (it includes a cab: turn the cab IR off)" } else { "" };
                format!("{} capture: {}{cab}", slot.label(), i.name)
            }
            None => format!("{} slot emptied", slot.label()),
        })
    }

    pub fn load_cab(&mut self, slot: &str, path: &str) -> Result<String, crate::Error> {
        let file = self.file_arg(path, CABS_DIR);
        let before = self.tone.cab.clone();
        match slot.to_ascii_lowercase().as_str() {
            "a" | "1" => self.tone.cab.ir = file.clone(),
            "b" | "2" => self.tone.cab.ir_b = file.clone(),
            other => return Err(crate::Error::Invalid(format!("cab slot is “a” or “b”, not “{other}”"))),
        }
        if let Err(e) = self.reload_cab() {
            self.tone.cab = before;
            return Err(e);
        }
        if file.is_some() {
            self.tone.cab.on = true;
        }
        self.publish();
        self.save()?;
        Ok(match file {
            Some(f) => format!("Cab {}: {}", slot.to_uppercase(), f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()),
            None => format!("Cab {} emptied", slot.to_uppercase()),
        })
    }

    /// Sets one setting by its path in the tone ("amp.input_db", "delay.on", "output_db").
    pub fn set(&mut self, path: &str, value: &serde_json::Value) -> Result<String, crate::Error> {
        if matches!(path, "name" | "pedal.model" | "amp.model" | "cab.ir" | "cab.ir_b") {
            return Err(crate::Error::Invalid(format!("“{path}” is changed with its own command (rename_tone, load_capture, load_cab)")));
        }
        if let Some(rest) = path.strip_prefix("eq.")
            && let Some(text) = set_eq(&mut self.tone.eq, rest, value)?
        {
            clamp(&mut self.tone);
            self.publish();
            self.save()?;
            return Ok(format!("Tone EQ: {text}"));
        }
        let mut doc = serde_json::to_value(&self.tone).expect("tone serializes");
        let mut slot = &mut doc;
        for key in path.split('.') {
            slot = slot.get_mut(key).ok_or_else(|| crate::Error::Invalid(format!("no tone setting “{path}”")))?;
        }
        // Numbers given as text, and on/off words, are accepted.
        let value = match (&*slot, value) {
            (serde_json::Value::Bool(_), serde_json::Value::String(s)) => serde_json::Value::Bool(matches!(s.as_str(), "on" | "true" | "yes")),
            (serde_json::Value::Number(_), serde_json::Value::String(s)) => s.trim().parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(serde_json::Value::Number).unwrap_or(value.clone()),
            _ => value.clone(),
        };
        *slot = value.clone();
        let mut tone: Tone = serde_json::from_value(doc).map_err(|e| crate::Error::Invalid(format!("{path}: {e}")))?;
        clamp(&mut tone);
        self.tone = tone;
        self.publish();
        self.save()?;
        Ok(format!("Tone {path} → {value}"))
    }

    pub fn open(&mut self, name: &str) -> Result<String, crate::Error> {
        let found = Tone::list(&self.album).into_iter().find(|t| t.name.eq_ignore_ascii_case(name)).ok_or_else(|| crate::Error::Invalid(format!("no tone named “{name}”")))?;
        self.tone = found;
        self.load_gear();
        self.publish();
        self.save()?;
        Ok(format!("Tone: {}", self.tone.name))
    }

    pub fn new_tone(&mut self, name: &str, copy: bool) -> Result<String, crate::Error> {
        let name = name.trim();
        if name.is_empty() {
            return Err(crate::Error::Invalid("a tone needs a name".into()));
        }
        if Tone::list(&self.album).iter().any(|t| t.name.eq_ignore_ascii_case(name)) {
            return Err(crate::Error::Invalid(format!("there is already a tone named “{name}”")));
        }
        self.tone = if copy { Tone { name: name.into(), favourite: false, ..self.tone.clone() } } else { Tone { name: name.into(), ..Default::default() } };
        if !copy {
            self.load_gear();
        }
        self.publish();
        // "Save as" from a track's own tone still writes the album's saved tone.
        if self.own && self.autosave {
            self.tone.save(&self.album)?;
        }
        self.save()?;
        Ok(format!("New tone: {name}"))
    }

    pub fn rename(&mut self, name: &str) -> Result<String, crate::Error> {
        let name = name.trim();
        if name.is_empty() {
            return Err(crate::Error::Invalid("a tone needs a name".into()));
        }
        let old = Tone::path_in(&self.album, &self.tone.name);
        let was = std::mem::replace(&mut self.tone.name, name.into());
        self.save()?;
        if self.own {
            // A track's own tone: only its name changes; the saved tone it came from stays.
            return Ok(format!("Tone “{was}” renamed “{name}”"));
        }
        if self.autosave && old != Tone::path_in(&self.album, name) {
            let _ = std::fs::remove_file(old);
        }
        Ok(format!("Tone “{was}” renamed “{name}”"))
    }

    pub fn set_monitor(&mut self, on: Option<bool>, db: Option<f32>) -> Result<String, crate::Error> {
        if let Some(on) = on {
            self.rig.monitor = on;
        }
        if let Some(db) = db {
            self.rig.monitor_db = db.clamp(-60.0, 12.0);
        }
        self.publish();
        self.save()?;
        Ok(if self.rig.monitor { format!("Monitoring on at {:+.1} dB", self.rig.monitor_db) } else { "Monitoring off".into() })
    }

    /// Which capture port the guitar comes in on (a regex over JACK port names), kept for the
    /// next start. The audio side reconnects it live.
    pub fn set_input(&mut self, pattern: &str) -> Result<(), crate::Error> {
        self.rig.input = pattern.to_string();
        self.save()
    }

    pub fn set_interface_level(&mut self, dbu: Option<f32>) -> Result<String, crate::Error> {
        self.rig.interface_dbu = dbu.map(|d| d.clamp(-20.0, 30.0));
        self.publish();
        self.save()?;
        Ok(match dbu {
            Some(d) => format!("Interface calibrated: 0 dBFS = {d:+.1} dBu"),
            None => "Interface calibration cleared".into(),
        })
    }

    /// Every capture under the album's `amps/` folder.
    pub fn captures(&self) -> Vec<LibraryCapture> {
        scan_library(&self.album).captures
    }

    /// Every IR under the album's `cabs/` folder (album-relative).
    pub fn cabs(&self) -> Vec<PathBuf> {
        files_under(&self.album.join(CABS_DIR), "wav").into_iter().map(|p| mt::relative_to(&self.album, &p)).collect()
    }

    pub fn summary(&self) -> ToneSummary {
        let rel = |v: Vec<PathBuf>| v.into_iter().map(|p| p.display().to_string()).collect();
        ToneSummary {
            tone: self.tone.clone(),
            amp: self.amp.as_ref().map(|i| i.name.clone()),
            pedal: self.pedal.as_ref().map(|i| i.name.clone()),
            amp_includes_cab: self.amp.as_ref().and_then(|i| i.includes_cab),
            monitoring: self.rig.monitor,
            monitor_db: self.rig.monitor_db,
            interface_dbu: self.rig.interface_dbu,
            problems: self.problems.clone(),
            tones: Tone::list(&self.album).into_iter().map(|t| t.name).collect(),
            amps: rel(files_under(&self.album.join(AMPS_DIR), "nam").into_iter().map(|p| mt::relative_to(&self.album, &p)).collect()),
            cabs: rel(self.cabs()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Pedal,
    Amp,
}

impl Slot {
    fn parse(s: &str) -> Result<Slot, crate::Error> {
        match s.to_ascii_lowercase().as_str() {
            "amp" => Ok(Slot::Amp),
            "pedal" | "boost" => Ok(Slot::Pedal),
            other => Err(crate::Error::Invalid(format!("capture slot is “amp” or “pedal”, not “{other}”"))),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Slot::Pedal => "Pedal",
            Slot::Amp => "Amp",
        }
    }
}

/// The parts of `set` that reach into the EQ's bands. `rest` is the path after "eq.":
/// an amp knob ("bass_db", "mid_hz", ...: the first band of its kind, added if there is
/// none), a band by number ("3", with an object of the settings to change, or "remove"), or
/// one setting of a band ("3.hz"). One past the last band adds it. `None` for anything else
/// ("on", "bands"), which is set like any other setting.
fn set_eq(eq: &mut Eq, rest: &str, value: &serde_json::Value) -> Result<Option<String>, crate::Error> {
    let bad = |m: String| crate::Error::Invalid(m);
    let number = |v: &serde_json::Value| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).filter(|x| x.is_finite()).map(|x| x as f32);
    if let Some(knob) = StackKnob::parse(rest) {
        let v = number(value).ok_or_else(|| bad(format!("eq.{rest} takes a number")))?;
        knob.set(eq, v).map_err(bad)?;
        return Ok(Some(eq.summary()));
    }
    let (n, field) = rest.split_once('.').map_or((rest, None), |(n, f)| (n, Some(f)));
    let Ok(n) = n.parse::<usize>() else {
        return Ok(None);
    };
    if n == 0 || n > eq.bands.len() + 1 || n > MAX_BANDS {
        return Err(bad(format!("the tone's EQ has {} bands: a band is 1 to {}", eq.bands.len(), (eq.bands.len() + 1).min(MAX_BANDS))));
    }
    let gone = |v: &serde_json::Value| v.is_null() || v.as_str().is_some_and(|s| matches!(s.trim(), "remove" | "none" | "delete"));
    if field.is_none() && gone(value) || field == Some("remove") {
        if n > eq.bands.len() {
            return Err(bad(format!("the tone's EQ has no band {n}")));
        }
        eq.bands.remove(n - 1);
        return Ok(Some(eq.summary()));
    }
    // What to change: one setting, or an object of them.
    let one;
    let fields: &serde_json::Map<String, serde_json::Value> = match (field, value) {
        (Some(f), v) => {
            one = serde_json::Map::from_iter([(f.to_string(), v.clone())]);
            &one
        }
        (None, serde_json::Value::Object(m)) => m,
        _ => return Err(bad(format!("eq.{n} takes the band's settings ({{\"kind\":…,\"hz\":…,\"db\":…,\"q\":…,\"on\":…}}, any of them) or \"remove\""))),
    };
    let mut b = eq.bands.get(n - 1).copied().unwrap_or_else(|| EqBand::new(BandKind::Bell, 1000.0, 0.0));
    for (f, v) in fields {
        let num = || number(v).ok_or_else(|| bad(format!("a band's {f} is a number")));
        match f.as_str() {
            "kind" => {
                let k = v.as_str().unwrap_or_default();
                b.kind = BandKind::parse(k).ok_or_else(|| bad(format!("no band kind called {k}: low_cut, low_shelf, bell, high_shelf, high_cut, notch")))?;
            }
            "hz" => b.hz = num()?,
            "db" => b.db = num()?,
            "q" => b.q = num()?,
            "on" => b.on = v.as_bool().or_else(|| v.as_str().map(|s| matches!(s, "on" | "true" | "yes"))).ok_or_else(|| bad("a band's on is true or false".into()))?,
            _ => return Err(bad(format!("a band has kind, hz, db, q and on, not “{f}”"))),
        }
    }
    // A new band starts at its kind's usual slope unless one was given.
    if n > eq.bands.len() && !fields.contains_key("q") {
        b.q = EqBand::new(b.kind, b.hz, b.db).q;
    }
    let b = b.clamped();
    if n > eq.bands.len() {
        eq.bands.push(b);
    } else {
        eq.bands[n - 1] = b;
    }
    Ok(Some(eq.summary()))
}

/// Keeps every setting in a range that sounds like something.
fn clamp(t: &mut Tone) {
    t.input_db = t.input_db.clamp(-24.0, 24.0);
    t.output_db = t.output_db.clamp(-40.0, 24.0);
    t.gate.threshold_db = t.gate.threshold_db.clamp(-100.0, -20.0);
    t.gate.hold_ms = t.gate.hold_ms.clamp(0.0, 500.0);
    t.gate.release_ms = t.gate.release_ms.clamp(1.0, 1000.0);
    let c = &mut t.compressor;
    c.threshold_db = c.threshold_db.clamp(-60.0, 0.0);
    c.ratio = c.ratio.clamp(1.0, 20.0);
    c.attack_ms = c.attack_ms.clamp(0.1, 100.0);
    c.release_ms = c.release_ms.clamp(5.0, 2000.0);
    c.level_db = c.level_db.clamp(-24.0, 24.0);
    c.blend = c.blend.clamp(0.0, 1.0);
    let ph = &mut t.phaser;
    ph.rate_hz = ph.rate_hz.clamp(0.01, 10.0);
    ph.depth = ph.depth.clamp(0.0, 1.0);
    ph.feedback = ph.feedback.clamp(0.0, 0.9);
    ph.mix = ph.mix.clamp(0.0, 1.0);
    t.boost.level_db = t.boost.level_db.clamp(-12.0, 24.0);
    t.boost.tight_hz = t.boost.tight_hz.clamp(20.0, 2000.0);
    t.boost.mid_db = t.boost.mid_db.clamp(-12.0, 12.0);
    for c in [&mut t.pedal, &mut t.amp] {
        c.input_db = c.input_db.clamp(-24.0, 24.0);
        c.output_db = c.output_db.clamp(-40.0, 24.0);
    }
    t.eq.gain_db = t.eq.gain_db.clamp(-EQ_MAX_DB, EQ_MAX_DB);
    t.eq.bands.truncate(MAX_BANDS);
    for b in &mut t.eq.bands {
        *b = b.clamped();
    }
    t.cab.blend = t.cab.blend.clamp(0.0, 1.0);
    t.spread.width = t.spread.width.clamp(0.0, 1.0);
    t.spread.time_ms = t.spread.time_ms.clamp(5.0, 40.0);
    t.spread.drift = t.spread.drift.clamp(0.0, 1.0);
    t.spread.tone_hz = t.spread.tone_hz.clamp(1500.0, 12_000.0);
    t.delay.beats = t.delay.beats.clamp(0.0625, 4.0);
    t.delay.feedback = t.delay.feedback.clamp(0.0, 0.95);
    t.delay.mix = t.delay.mix.clamp(0.0, 1.0);
    t.delay.high_cut_hz = t.delay.high_cut_hz.clamp(500.0, 16_000.0);
    t.reverb.size = t.reverb.size.clamp(0.0, 1.0);
    t.reverb.damping = t.reverb.damping.clamp(0.0, 1.0);
    t.reverb.mix = t.reverb.mix.clamp(0.0, 1.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rig() -> (ToneRig, PathBuf) {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-tonerig-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (ToneRig::new(dir.clone(), false), dir)
    }

    #[test]
    fn a_clean_guitar_is_played_through_a_tone_off_the_audio_thread() {
        let album = std::env::temp_dir().join("aquafire-studio-no-album");
        let di: Vec<f32> = (0..48_000).map(|i| 0.2 * (i as f32 * 0.03).sin()).collect();
        let mut tone = Tone::default();
        tone.amp.on = false;
        tone.gate.on = false;
        let rig = Rig::default();
        let [l, r] = reamp(&album, &rig, &tone, 120.0, 0.0, &di, DEVICE_RATE).unwrap();
        assert_eq!((l.len(), r.len()), (di.len(), di.len()));
        let peak = |v: &[f32]| v.iter().fold(0f32, |a, x| a.max(x.abs()));
        assert!(peak(&l) > 0.05 && l.iter().all(|v| v.is_finite()));
        // It starts at full level (no fade at the top of the take) and mono stays mono.
        assert!(peak(&l[..2000]) > 0.05);
        assert_eq!(l, r);
        // Heard 6 dB lower, it is 6 dB lower; with the spreader on, the sides differ.
        let [low, _] = reamp(&album, &rig, &tone, 120.0, -6.0, &di, DEVICE_RATE).unwrap();
        assert!((peak(&low) / peak(&l) - 0.501).abs() < 0.02);
        tone.spread.on = true;
        let [l2, r2] = reamp(&album, &rig, &tone, 120.0, 0.0, &di, DEVICE_RATE).unwrap();
        assert_ne!(l2, r2);
        assert!(reamp(&album, &rig, &tone, 120.0, 0.0, &di, 44_100).is_err());
        // The key follows the sound, not the name.
        let named = Tone { name: "Other".into(), favourite: true, ..tone.clone() };
        assert_eq!(reamp_key(&tone, 120.0, 0.0), reamp_key(&named, 120.0, 0.0));
        let mut wider = tone.clone();
        wider.spread.width = 0.9;
        assert_ne!(reamp_key(&tone, 120.0, 0.0), reamp_key(&wider, 120.0, 0.0));
        assert_ne!(reamp_key(&tone, 120.0, 0.0), reamp_key(&tone, 121.0, 0.0));
        assert_ne!(reamp_key(&tone, 120.0, 0.0), reamp_key(&tone, 120.0, -6.0));
    }

    #[test]
    fn an_old_tone_file_with_a_tube_stage_still_loads() {
        // The tube stage is gone (tape took its place, on the track): its settings in an old
        // tone file are ignored, and a tone that never used it keeps the key its takes have.
        let mut v = serde_json::to_value(Tone::default()).unwrap();
        let key = reamp_key(&serde_json::from_value(v.clone()).unwrap(), 120.0, 0.0);
        v["tube"] = serde_json::json!({ "on": true, "drive_db": 6.0, "kind": "kt88" });
        let old: Tone = serde_json::from_value(v).unwrap();
        assert_eq!(reamp_key(&old, 120.0, 0.0), key);
    }

    #[test]
    fn settings_by_path_validate_and_clamp() {
        let (mut r, dir) = rig();
        r.set("amp.input_db", &json!(4.5)).unwrap();
        assert_eq!(r.tone.amp.input_db, 4.5);
        r.set("delay.on", &json!("on")).unwrap();
        assert!(r.tone.delay.on);
        r.set("eq.mid_hz", &json!("900")).unwrap();
        assert_eq!(StackKnob::MidHz.get(&r.tone.eq), Some(900.0));
        r.set("eq.bass_db", &json!(40)).unwrap();
        assert_eq!(StackKnob::Bass.get(&r.tone.eq), Some(24.0));
        // The EQ is parametric: a band is added, changed and removed by its number.
        let n = r.tone.eq.bands.len();
        r.set(&format!("eq.{}", n + 1), &json!({"kind": "notch", "hz": 2400, "q": 6})).unwrap();
        r.set(&format!("eq.{}.hz", n + 1), &json!(2500)).unwrap();
        let b = r.tone.eq.bands[n];
        assert_eq!((b.kind, b.hz, b.q, b.on), (aquafire_studio_model::BandKind::Notch, 2500.0, 6.0, true));
        assert!(r.set(&format!("eq.{}", n + 3), &json!({"hz": 100})).is_err());
        r.set(&format!("eq.{}", n + 1), &json!("remove")).unwrap();
        assert_eq!(r.tone.eq.bands.len(), n);
        r.set("eq.bands", &json!([{"kind": "bell", "hz": 500, "db": -3}])).unwrap();
        assert_eq!(r.tone.eq.bands.len(), 1);
        r.set("eq.on", &json!("off")).unwrap();
        assert!(!r.tone.eq.on);
        r.set("amp.level", &json!("raw")).unwrap();
        assert_eq!(r.tone.amp.level, mt::CaptureLevel::Raw);
        assert!(r.set("amp.wattage", &json!(100)).is_err());
        assert!(r.set("delay.on", &json!(3)).is_err());
        assert!(r.set("amp.model", &json!("x.nam")).is_err());
        // The audio side got the new numbers.
        assert!(r.params().delay.on);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_gear_is_reported_not_fatal() {
        let (mut r, dir) = rig();
        assert!(r.load_capture("amp", "nope.nam").is_err());
        assert_eq!(r.tone.amp.model, None);
        assert!(r.load_cab("a", "nope.wav").is_err());
        assert_eq!(r.tone.cab.ir, None);
        assert!(r.load_capture("bass", "x").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cab_files_load_by_bare_name_from_the_album() {
        let (mut r, dir) = rig();
        std::fs::create_dir_all(dir.join(CABS_DIR)).unwrap();
        let spec = hound::WavSpec { channels: 1, sample_rate: 44_100, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(dir.join(CABS_DIR).join("V30 57.wav"), spec).unwrap();
        for i in 0..2000 {
            w.write_sample(((1 << 22) as f32 * (-(i as f32) / 100.0).exp()) as i32).unwrap();
        }
        w.finalize().unwrap();
        let msg = r.load_cab("a", "V30 57.wav").unwrap();
        assert_eq!(msg, "Cab A: V30 57");
        assert_eq!(r.tone.cab.ir.as_deref(), Some(Path::new("cabs/V30 57.wav")));
        assert_eq!(r.cabs(), vec![PathBuf::from("cabs/V30 57.wav")]);
        assert!(r.params().cab_a == 1.0);
        r.load_cab("a", "none").unwrap();
        assert_eq!(r.params().cab_a, 0.0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
