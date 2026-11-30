//! Guitar tones and the rig they play through.
//!
//! A [`Tone`] is one sound: gate, boost, NAM amp, EQ, cab IR, delay and reverb, in that order.
//! Tones are shared by every song in the album: each is a JSON file in the album's `tones/`
//! folder ([`TONES_DIR`]). Amp captures (`.nam`) and cab impulse responses (`.wav`) live in
//! `amps/` and `cabs/` next to it; a tone refers to them by a path relative to the album folder
//! (or an absolute path for files kept elsewhere).
//!
//! The [`Rig`] is this machine's side: which input the guitar is on, how the interface is
//! calibrated and how loud monitoring is. It is not part of any tone or song.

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
    pub eq: ToneEq,
    /// A tube power stage after the EQ, before the cab.
    pub tube: Tube,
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
            eq: ToneEq::default(),
            tube: Tube::default(),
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

/// A tube power stage between the EQ and the cab: soft clipping with a bias, a supply that
/// gives under hard playing (sag) and the low resonance of a speaker on a tube output (body).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tube {
    pub on: bool,
    /// How hard the stage is pushed, dB (0..24). The level is made up, so this is thickness.
    pub drive_db: f32,
    /// 0 = even on both sides (smooth), 1 = lopsided (gritty, more second harmonic).
    pub bias: f32,
    /// How much the stage gives under hard picking before it recovers, 0..1.
    pub sag: f32,
    /// Low resonance (around 105 Hz; each kind of tube has its own), dB (0..12).
    pub body_db: f32,
    /// 0 = untouched, 1 = all through the stage.
    pub mix: f32,
    /// Which tube is in the socket: each has its own voice.
    pub kind: TubeKind,
}

/// The tubes the stage can run on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TubeKind {
    /// A small glass preamp triode: tight, bright, lopsided even at low bias, hardly any sag.
    #[serde(rename = "12ax7")]
    Ax7,
    /// A slim power pentode: pushes the mids and breaks up early with a hard edge.
    #[serde(rename = "el34")]
    El34,
    /// A big beam tube: firm lows, open top, an even soft clip. The stage as it first was.
    #[default]
    #[serde(rename = "kt88")]
    Kt88,
    /// An old directly heated triode: the softest clip, rich in second harmonic, a rounded
    /// top and the most sag.
    #[serde(rename = "300b")]
    B300,
}

impl TubeKind {
    pub const ALL: [TubeKind; 4] = [TubeKind::Ax7, TubeKind::El34, TubeKind::Kt88, TubeKind::B300];

    /// The name commands and files use.
    pub fn id(self) -> &'static str {
        match self {
            TubeKind::Ax7 => "12ax7",
            TubeKind::El34 => "el34",
            TubeKind::Kt88 => "kt88",
            TubeKind::B300 => "300b",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TubeKind::Ax7 => "12AX7",
            TubeKind::El34 => "EL34",
            TubeKind::Kt88 => "KT88",
            TubeKind::B300 => "300B",
        }
    }

    /// Its voice in a line.
    pub fn voice(self) -> &'static str {
        match self {
            TubeKind::Ax7 => "Small glass triode: tight lows, a bright edge, bite without much give.",
            TubeKind::El34 => "Slim power pentode: mids pushed forward, quick to crunch.",
            TubeKind::Kt88 => "Big beam tube: firm lows, open top, an even, thick clip.",
            TubeKind::B300 => "Old triode: the softest clip, round top, the most give under the pick.",
        }
    }
}

impl Default for Tube {
    fn default() -> Tube {
        Tube { on: false, drive_db: 6.0, bias: 0.3, sag: 0.4, body_db: 2.0, mix: 1.0, kind: TubeKind::Kt88 }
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

/// The amp's tone stack, after the capture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToneEq {
    pub on: bool,
    pub low_cut_hz: f32,
    pub bass_db: f32,
    pub mid_db: f32,
    pub mid_hz: f32,
    pub treble_db: f32,
    pub high_cut_hz: f32,
}

impl Default for ToneEq {
    fn default() -> ToneEq {
        ToneEq { on: true, low_cut_hz: 80.0, bass_db: 0.0, mid_db: 0.0, mid_hz: 750.0, treble_db: 0.0, high_cut_hz: 9000.0 }
    }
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
