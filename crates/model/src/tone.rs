//! Guitar tones and the rig they play through.
//!
//! A [`Tone`] is one sound: gate, boost, NAM amp, parametric EQ, cab IR, delay and reverb, in that order.
//! Tones are shared by every song in the album: each is a JSON file in the album's `tones/`
//! folder ([`TONES_DIR`]). Amp captures (`.nam`) and cab impulse responses (`.wav`) live in
//! `amps/` and `cabs/` next to it; a tone refers to them by a path relative to the album folder
//! (or an absolute path for files kept elsewhere).
//!
//! The [`Rig`] is this machine's side: which input the guitar is on, how the interface is
//! calibrated and how loud monitoring is. It is not part of any tone or song.

use crate::eq::{BandKind, Eq, EqBand};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Album folder for tone presets.
pub const TONES_DIR: &str = "tones";
/// Album folder for NAM amp captures.
pub const AMPS_DIR: &str = "amps";
/// Album folder for cab impulse responses.
pub const CABS_DIR: &str = "cabs";
/// NAM's loudness normalisation target, dBFS RMS (the reference plugin uses the same).
pub const NORMALIZE_TARGET_DB: f32 = -18.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tone {
    pub name: String,
    /// Level into the chain, dB (after the rig's calibration).
    pub input_db: f32,
    pub gate: Gate,
    pub compressor: Compressor,
    pub boost: Boost,
    pub phaser: Phaser,
    /// A pedal capture (e.g. a Tube Screamer) in front of the amp.
    pub pedal: Capture,
    pub amp: Capture,
    /// The chain's parametric EQ, after the amp and before the cabinet: up to
    /// [`crate::eq::MAX_BANDS`] bands. It starts as [`amp_stack`].
    #[serde(deserialize_with = "tone_eq")]
    pub eq: Eq,
    pub cab: Cab,
    pub spread: Spread,
    pub delay: Delay,
    pub reverb: Reverb,
    /// Level out of the chain, dB.
    pub output_db: f32,
    /// Starred in the browser.
    pub favourite: bool,
    pub notes: String,
}

impl Default for Tone {
    fn default() -> Tone {
        Tone {
            name: "New tone".into(),
            input_db: 0.0,
            gate: Gate::default(),
            compressor: Compressor::default(),
            boost: Boost::default(),
            phaser: Phaser::default(),
            pedal: Capture { on: false, ..Default::default() },
            amp: Capture::default(),
            eq: tone_eq_default(),
            cab: Cab::default(),
            spread: Spread::default(),
            delay: Delay::default(),
            reverb: Reverb::default(),
            output_db: 0.0,
            favourite: false,
            notes: String::new(),
        }
    }
}

/// Noise gate. It listens to the guitar before the chain (filtered, so mains hum cannot hold
/// it open) and closes after the amp, where the hiss is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gate {
    pub on: bool,
    pub threshold_db: f32,
    /// How long it stays open after the note falls below the threshold.
    pub hold_ms: f32,
    pub release_ms: f32,
}

impl Default for Gate {
    fn default() -> Gate {
        Gate { on: true, threshold_db: -62.0, hold_ms: 40.0, release_ms: 80.0 }
    }
}

/// A clean "tight" boost in front of the amp: cuts lows so palm mutes stay tight, pushes the
/// mids, adds level (the Tube Screamer / Distortion+ trick, without its clipping).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Boost {
    pub on: bool,
    pub level_db: f32,
    /// Low cut before the amp, Hz.
    pub tight_hz: f32,
    /// Push at 720 Hz, dB.
    pub mid_db: f32,
}

impl Default for Boost {
    fn default() -> Boost {
        Boost { on: false, level_db: 6.0, tight_hz: 700.0, mid_db: 3.0 }
    }
}

/// Compressor pedal in front of the amp: evens out picking and adds sustain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Compressor {
    pub on: bool,
    /// Level where squashing starts, dB. Lower = more sustain.
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    /// Make-up level after the compressor, dB.
    pub level_db: f32,
    /// 0 = dry, 1 = fully compressed (parallel compression in between).
    pub blend: f32,
}

impl Default for Compressor {
    fn default() -> Compressor {
        Compressor { on: false, threshold_db: -30.0, ratio: 4.0, attack_ms: 10.0, release_ms: 150.0, level_db: 6.0, blend: 1.0 }
    }
}

/// Four-stage phaser pedal in front of the amp (the Phase 90 / Van Halen spot).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Phaser {
    pub on: bool,
    /// Sweep speed, Hz.
    pub rate_hz: f32,
    /// How wide the sweep is, 0..1.
    pub depth: f32,
    /// Resonance, 0..0.9.
    pub feedback: f32,
    /// 0 = dry, 0.5 = classic phaser, 1 = vibrato-like.
    pub mix: f32,
}

impl Default for Phaser {
    fn default() -> Phaser {
        Phaser { on: false, rate_hz: 0.5, depth: 0.8, feedback: 0.3, mix: 0.5 }
    }
}

/// A NAM capture slot (the amp, or a pedal in front of it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capture {
    pub on: bool,
    /// The `.nam` file: relative to the album folder, or absolute.
    pub model: Option<PathBuf>,
    /// Drive into the capture, dB (like the plugin's input knob).
    pub input_db: f32,
    /// Level after the capture, dB.
    pub output_db: f32,
    pub level: CaptureLevel,
}

impl Default for Capture {
    fn default() -> Capture {
        Capture { on: true, model: None, input_db: 0.0, output_db: 0.0, level: CaptureLevel::Normalized }
    }
}

/// How a capture's output level is set (the NAM plugin's output modes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureLevel {
    /// As the file plays it.
    Raw,
    /// Every capture at the same loudness (−18 dBFS, from its metadata), so swapping amps
    /// compares tone, not volume. Raw when the file has no loudness.
    #[default]
    Normalized,
    /// As loud as the real amp was, relative to the input (needs the rig's interface level and
    /// the capture's output calibration).
    Calibrated,
}

/// The five bands a tone's EQ starts with, laid out like an amp's tone stack: low cut, bass,
/// middle, treble, high cut. The amp's own knobs ([`StackKnob`]) move these.
pub fn amp_stack() -> Vec<EqBand> {
    StackKnob::BANDS.iter().map(|k| k.fresh()).collect()
}

fn tone_eq_default() -> Eq {
    Eq { on: true, bands: amp_stack(), gain_db: 0.0 }
}

/// An amp-style knob over the tone's parametric EQ: each moves the first band of its kind,
/// and adds that band if the EQ has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackKnob {
    LowCut,
    Bass,
    Mid,
    MidHz,
    Treble,
    HighCut,
}

impl StackKnob {
    const BANDS: [StackKnob; 5] = [StackKnob::LowCut, StackKnob::Bass, StackKnob::Mid, StackKnob::Treble, StackKnob::HighCut];

    /// From the setting's name in `set_tone` ("bass_db", "mid_hz", ...).
    pub fn parse(field: &str) -> Option<StackKnob> {
        Some(match field {
            "low_cut_hz" => StackKnob::LowCut,
            "bass_db" => StackKnob::Bass,
            "mid_db" => StackKnob::Mid,
            "mid_hz" => StackKnob::MidHz,
            "treble_db" => StackKnob::Treble,
            "high_cut_hz" => StackKnob::HighCut,
            _ => return None,
        })
    }

    fn kind(self) -> BandKind {
        match self {
            StackKnob::LowCut => BandKind::LowCut,
            StackKnob::Bass => BandKind::LowShelf,
            StackKnob::Mid | StackKnob::MidHz => BandKind::Bell,
            StackKnob::Treble => BandKind::HighShelf,
            StackKnob::HighCut => BandKind::HighCut,
        }
    }

    fn is_hz(self) -> bool {
        matches!(self, StackKnob::LowCut | StackKnob::MidHz | StackKnob::HighCut)
    }

    /// The band this knob adds when the EQ has none of its kind.
    fn fresh(self) -> EqBand {
        let (hz, q) = match self {
            StackKnob::LowCut => (80.0, 0.707),
            StackKnob::Bass => (120.0, std::f32::consts::FRAC_1_SQRT_2),
            StackKnob::Mid | StackKnob::MidHz => (750.0, 0.8),
            StackKnob::Treble => (3200.0, std::f32::consts::FRAC_1_SQRT_2),
            StackKnob::HighCut => (9000.0, 0.707),
        };
        EqBand { kind: self.kind(), hz, db: 0.0, q, on: true }
    }

    /// Where the knob stands: its band's frequency or gain; `None` when the EQ has no such
    /// band, or the band is off.
    pub fn get(self, eq: &Eq) -> Option<f32> {
        eq.bands.iter().find(|b| b.kind == self.kind()).filter(|b| b.on).map(|b| if self.is_hz() { b.hz } else { b.db })
    }

    /// Moves the knob: its band is changed, switched on, or added.
    pub fn set(self, eq: &mut Eq, v: f32) -> Result<(), String> {
        let at = match eq.bands.iter().position(|b| b.kind == self.kind()) {
            Some(i) => i,
            None if eq.bands.len() < crate::eq::MAX_BANDS => {
                // Kept in the stack's order: cuts at the ends, the rest between.
                let i = match self {
                    StackKnob::LowCut => 0,
                    StackKnob::HighCut => eq.bands.len(),
                    _ => eq.bands.iter().rposition(|b| b.kind != BandKind::HighCut).map_or(0, |i| i + 1),
                };
                eq.bands.insert(i, self.fresh());
                i
            }
            None => return Err(format!("the EQ is full ({} bands) and has no {} band", crate::eq::MAX_BANDS, self.kind().label().to_lowercase())),
        };
        let b = &mut eq.bands[at];
        if self.is_hz() {
            b.hz = v;
        } else {
            b.db = v;
        }
        b.on = true;
        *b = b.clamped();
        Ok(())
    }
}

/// Reads a tone's EQ: its bands, or the six settings of the amp-style EQ tones had before
/// (low cut, bass, mid and its frequency, treble, high cut), as the bands that sound the same.
fn tone_eq<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Eq, D::Error> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct File {
        on: Option<bool>,
        bands: Option<Vec<EqBand>>,
        gain_db: f32,
        low_cut_hz: Option<f32>,
        bass_db: Option<f32>,
        mid_db: Option<f32>,
        mid_hz: Option<f32>,
        treble_db: Option<f32>,
        high_cut_hz: Option<f32>,
    }
    let f = File::deserialize(d)?;
    let level = if f.gain_db.is_finite() { f.gain_db.clamp(-crate::eq::EQ_MAX_DB, crate::eq::EQ_MAX_DB) } else { 0.0 };
    let mut eq = Eq { on: f.on.unwrap_or(true), bands: f.bands.clone().unwrap_or_else(amp_stack), gain_db: level };
    if f.bands.is_none() {
        for (knob, v, lo, hi) in [
            (StackKnob::LowCut, f.low_cut_hz, 20.0, 500.0),
            (StackKnob::Bass, f.bass_db, -12.0, 12.0),
            (StackKnob::Mid, f.mid_db, -12.0, 12.0),
            (StackKnob::MidHz, f.mid_hz, 200.0, 3000.0),
            (StackKnob::Treble, f.treble_db, -12.0, 12.0),
            (StackKnob::HighCut, f.high_cut_hz, 2000.0, 20_000.0),
        ] {
            if let Some(v) = v.filter(|v: &f32| v.is_finite()) {
                let _ = knob.set(&mut eq, v.clamp(lo, hi));
            }
        }
    }
    eq.bands.truncate(crate::eq::MAX_BANDS);
    eq.bands = eq.bands.iter().map(|b| b.clamped()).collect();
    Ok(eq)
}

/// Cabinet: one impulse response, or two blended (e.g. an SM57 and a ribbon mic). Each is
/// level-matched when loaded, and the second is time-aligned to the first so they do not
/// comb-filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cab {
    pub on: bool,
    pub ir: Option<PathBuf>,
    pub ir_b: Option<PathBuf>,
    /// 0 = all `ir`, 1 = all `ir_b`.
    pub blend: f32,
}

impl Default for Cab {
    fn default() -> Cab {
        Cab { on: true, ir: None, ir_b: None, blend: 0.5 }
    }
}

/// Analog spreader after the cab: turns the one guitar into a wide stereo pair. Two
/// bucket-brigade style delay voices (short, dark, a little saturated, each drifting slowly in
/// pitch on its own) are added on the left and subtracted on the right, so left and right
/// differ without either coming first. In mono it is the plain guitar again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spread {
    pub on: bool,
    /// 0 = mono, 1 = widest (left and right share half their sound).
    pub width: f32,
    /// The first voice's delay, ms (the second is 1.6 times as long).
    pub time_ms: f32,
    /// 0..1: how far the voices drift in pitch (0 = fixed delays, 1 = about ±8 cents).
    pub drift: f32,
    /// How dark the voices are, Hz (an analog delay line loses its top).
    pub tone_hz: f32,
}

impl Default for Spread {
    fn default() -> Spread {
        Spread { on: false, width: 0.6, time_ms: 14.0, drift: 0.5, tone_hz: 6000.0 }
    }
}

/// Echo locked to the song tempo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Delay {
    pub on: bool,
    /// Delay time in beats (0.5 = an eighth, 0.75 = a dotted eighth).
    pub beats: f64,
    pub feedback: f32,
    pub mix: f32,
    /// Darker repeats, Hz.
    pub high_cut_hz: f32,
}

impl Default for Delay {
    fn default() -> Delay {
        Delay { on: false, beats: 0.75, feedback: 0.3, mix: 0.2, high_cut_hz: 4000.0 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reverb {
    pub on: bool,
    /// 0..1, small room to big hall.
    pub size: f32,
    /// 0..1, brighter to darker.
    pub damping: f32,
    pub mix: f32,
}

impl Default for Reverb {
    fn default() -> Reverb {
        Reverb { on: false, size: 0.5, damping: 0.5, mix: 0.15 }
    }
}

impl Tone {
    /// The file this tone is saved to in `album`.
    pub fn path_in(album: &Path, name: &str) -> PathBuf {
        album.join(TONES_DIR).join(format!("{}.json", file_stem(name)))
    }

    pub fn load(path: &Path) -> Result<Tone, crate::Error> {
        let text = std::fs::read_to_string(path).map_err(|source| crate::Error::Io { path: path.into(), source })?;
        serde_json::from_str(&text).map_err(|source| crate::Error::Json { path: path.into(), source })
    }

    pub fn save(&self, album: &Path) -> Result<PathBuf, crate::Error> {
        let path = Tone::path_in(album, &self.name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| crate::Error::Io { path: dir.into(), source })?;
        }
        let text = serde_json::to_string_pretty(self).expect("tone serializes");
        std::fs::write(&path, text).map_err(|source| crate::Error::Io { path: path.clone(), source })?;
        Ok(path)
    }

    /// Every tone saved in `album`, sorted by name.
    pub fn list(album: &Path) -> Vec<Tone> {
        let mut out: Vec<Tone> = std::fs::read_dir(album.join(TONES_DIR))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| Tone::load(&e.path()).ok())
            .collect();
        out.sort_by_key(|t| t.name.to_lowercase());
        out
    }
}

/// A name made safe for a file name.
pub fn file_stem(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || " -_.()+&,'".contains(c) { c } else { '_' }).collect();
    let s = s.trim().trim_matches('.').to_string();
    if s.is_empty() { "tone".into() } else { s }
}

/// Resolves a tone's file reference against the album folder.
pub fn resolve(album: &Path, p: &Path) -> PathBuf {
    if p.is_absolute() { p.to_path_buf() } else { album.join(p) }
}

/// How a file is written into a tone: relative when it is inside the album.
pub fn relative_to(album: &Path, p: &Path) -> PathBuf {
    p.strip_prefix(album).map(Path::to_path_buf).unwrap_or_else(|_| p.to_path_buf())
}

/// This machine's guitar input and monitoring.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rig {
    /// JACK port name pattern of the guitar input.
    pub input: String,
    /// The interface's level at 0 dBFS, dBu, with its gain knob where it is now. With it, a
    /// capture that records its own calibration hears the guitar as hard as the real amp did.
    pub interface_dbu: Option<f32>,
    /// Hear the guitar through the tone.
    pub monitor: bool,
    pub monitor_db: f32,
    /// The tone last used, by name.
    pub tone: Option<String>,
}

impl Default for Rig {
    fn default() -> Rig {
        Rig { input: "Scarlett.*Pro:capture_AUX0".into(), interface_dbu: None, monitor: false, monitor_db: 0.0, tone: None }
    }
}

impl Rig {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".config"));
        base.join("aquafire-studio").join("rig.json")
    }

    pub fn load() -> Rig {
        std::fs::read_to_string(Rig::path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let p = Rig::path();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(p, serde_json::to_string_pretty(self).expect("rig serializes"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_amp_style_eq_from_an_older_tone_becomes_the_same_bands() {
        let old = r#"{"name":"Old","eq":{"on":true,"low_cut_hz":110.0,"bass_db":9.0,"mid_db":2.0,"mid_hz":900.0,"treble_db":-3.0,"high_cut_hz":7000.0}}"#;
        let t: Tone = serde_json::from_str(old).unwrap();
        let b = &t.eq.bands;
        assert_eq!(b.iter().map(|b| b.kind).collect::<Vec<_>>(), [BandKind::LowCut, BandKind::LowShelf, BandKind::Bell, BandKind::HighShelf, BandKind::HighCut]);
        assert_eq!(b.iter().map(|b| b.hz).collect::<Vec<_>>(), [110.0, 120.0, 900.0, 3200.0, 7000.0]);
        assert_eq!((b[1].db, b[2].db, b[3].db), (9.0, 2.0, -3.0));
        assert_eq!(b[2].q, 0.8);
        // Saved again it is bands, and reads back the same.
        let again: Tone = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(again, t);
        assert!(serde_json::to_string(&t).unwrap().contains("\"bands\""));
        // No EQ in the file at all: the amp stack, flat.
        let bare: Tone = serde_json::from_str(r#"{"name":"Bare"}"#).unwrap();
        assert_eq!(bare.eq.bands, amp_stack());
    }

    #[test]
    fn the_amp_knobs_move_their_bands_and_add_missing_ones() {
        let mut eq = Eq { on: true, bands: vec![EqBand::new(BandKind::Bell, 2000.0, 3.0), EqBand::new(BandKind::HighCut, 8000.0, 0.0)], gain_db: 0.0 };
        assert_eq!(StackKnob::Bass.get(&eq), None);
        StackKnob::Bass.set(&mut eq, 4.0).unwrap();
        StackKnob::LowCut.set(&mut eq, 90.0).unwrap();
        StackKnob::Mid.set(&mut eq, -2.0).unwrap();
        assert_eq!(eq.bands.iter().map(|b| b.kind).collect::<Vec<_>>(), [BandKind::LowCut, BandKind::Bell, BandKind::LowShelf, BandKind::HighCut]);
        assert_eq!((StackKnob::Bass.get(&eq), StackKnob::Mid.get(&eq), StackKnob::MidHz.get(&eq), StackKnob::LowCut.get(&eq)), (Some(4.0), Some(-2.0), Some(2000.0), Some(90.0)));
    }

    #[test]
    fn tone_round_trips_and_lists() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-tone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let t = Tone { name: "Mark IIC+ lead / rhythm?".into(), output_db: -3.0, ..Default::default() };
        let p = t.save(&dir).unwrap();
        assert_eq!(p.file_name().unwrap(), "Mark IIC+ lead _ rhythm_.json");
        assert_eq!(Tone::load(&p).unwrap(), t);
        assert_eq!(Tone::list(&dir), vec![t]);
        // Old or partial files fill in defaults.
        let partial: Tone = serde_json::from_str(r#"{"name":"x","gate":{"on":false}}"#).unwrap();
        assert!(!partial.gate.on);
        assert_eq!(partial.gate.threshold_db, Gate::default().threshold_db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
