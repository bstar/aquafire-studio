//! A track's parametric EQ: up to [`MAX_BANDS`] bands, each a filter of any kind at any
//! frequency. Every kind of track has one (stems, recorded tracks, drum tracks); it comes
//! after everything else the track does and before its fader.

use serde::{Deserialize, Serialize};

pub const MAX_BANDS: usize = 8;
pub const EQ_MIN_HZ: f32 = 20.0;
pub const EQ_MAX_HZ: f32 = 20_000.0;
pub const EQ_MAX_DB: f32 = 24.0;
pub const EQ_MIN_Q: f32 = 0.1;
pub const EQ_MAX_Q: f32 = 20.0;

/// What a band does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BandKind {
    /// Removes everything below (12 dB per octave; Q is the bump at the corner).
    LowCut,
    /// Raises or lowers everything below.
    LowShelf,
    /// Raises or lowers around a frequency; Q is how narrow.
    #[default]
    Bell,
    /// Raises or lowers everything above.
    HighShelf,
    /// Removes everything above (12 dB per octave).
    HighCut,
    /// Removes one frequency; Q is how narrow.
    Notch,
}

impl BandKind {
    pub const ALL: [BandKind; 6] = [BandKind::LowCut, BandKind::LowShelf, BandKind::Bell, BandKind::HighShelf, BandKind::HighCut, BandKind::Notch];

    pub fn label(self) -> &'static str {
        match self {
            BandKind::LowCut => "Low cut",
            BandKind::LowShelf => "Low shelf",
            BandKind::Bell => "Bell",
            BandKind::HighShelf => "High shelf",
            BandKind::HighCut => "High cut",
            BandKind::Notch => "Notch",
        }
    }

    /// Whether the band's gain does anything (cuts and the notch have none).
    pub fn has_gain(self) -> bool {
        matches!(self, BandKind::LowShelf | BandKind::Bell | BandKind::HighShelf)
    }

    pub fn parse(s: &str) -> Option<BandKind> {
        let n = s.trim().to_lowercase().replace([' ', '-'], "_");
        Some(match n.as_str() {
            "low_cut" | "lowcut" | "high_pass" | "highpass" | "hp" | "hpf" => BandKind::LowCut,
            "low_shelf" | "lowshelf" => BandKind::LowShelf,
            "bell" | "peak" | "peaking" => BandKind::Bell,
            "high_shelf" | "highshelf" => BandKind::HighShelf,
            "high_cut" | "highcut" | "low_pass" | "lowpass" | "lp" | "lpf" => BandKind::HighCut,
            "notch" => BandKind::Notch,
            _ => return None,
        })
    }
}

fn yes() -> bool {
    true
}

fn q_default() -> f32 {
    1.0
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    #[serde(default)]
    pub kind: BandKind,
    pub hz: f32,
    /// Shelves and bells: dB up or down. Unused by cuts and the notch.
    #[serde(default)]
    pub db: f32,
    #[serde(default = "q_default")]
    pub q: f32,
    #[serde(default = "yes")]
    pub on: bool,
}

impl EqBand {
    pub fn new(kind: BandKind, hz: f32, db: f32) -> EqBand {
        EqBand { kind, hz, db, q: if matches!(kind, BandKind::LowCut | BandKind::HighCut | BandKind::LowShelf | BandKind::HighShelf) { 0.71 } else { 1.0 }, on: true }.clamped()
    }

    pub fn clamped(mut self) -> EqBand {
        let ok = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.hz = ok(self.hz, 1000.0).clamp(EQ_MIN_HZ, EQ_MAX_HZ);
        self.db = ok(self.db, 0.0).clamp(-EQ_MAX_DB, EQ_MAX_DB);
        self.q = ok(self.q, 1.0).clamp(EQ_MIN_Q, EQ_MAX_Q);
        self
    }

    /// Whether the band changes the sound.
    pub fn active(&self) -> bool {
        self.on && (!self.kind.has_gain() || self.db.abs() >= 0.05)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Eq {
    /// Off plays the track as it is and keeps the bands.
    #[serde(default = "yes")]
    pub on: bool,
    #[serde(default)]
    pub bands: Vec<EqBand>,
    /// The level out of the EQ, dB (±[`EQ_MAX_DB`]): to take back what boosts added.
    #[serde(default)]
    pub gain_db: f32,
}

impl Default for Eq {
    fn default() -> Eq {
        Eq { on: true, bands: Vec::new(), gain_db: 0.0 }
    }
}

/// One change to an [`Eq`] (what `set_eq` carries): only what is given changes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EqEdit {
    pub on: Option<bool>,
    pub gain_db: Option<f32>,
    /// All the bands at once.
    pub bands: Option<Vec<EqBand>>,
    /// The band the rest is about, 1 is the first; one past the last adds a band.
    pub band: Option<usize>,
    pub kind: Option<BandKind>,
    pub hz: Option<f32>,
    pub db: Option<f32>,
    pub q: Option<f32>,
    pub band_on: Option<bool>,
    pub remove: bool,
    pub clear: bool,
}

impl Eq {
    /// Makes the change `e` to this EQ of `name`, which holds at most `max` bands.
    pub fn edit(&mut self, name: &str, max: usize, e: &EqEdit) -> Result<(), String> {
        if e.bands.as_ref().is_some_and(|b| b.len() > max) {
            return Err(format!("an EQ has at most {max} bands"));
        }
        if e.clear {
            self.bands.clear();
            self.gain_db = 0.0;
        }
        if let Some(b) = &e.bands {
            self.bands = b.iter().map(|b| b.clamped()).collect();
        }
        if let Some(v) = e.on {
            self.on = v;
        }
        if let Some(v) = e.gain_db.filter(|v| v.is_finite()) {
            self.gain_db = v.clamp(-EQ_MAX_DB, EQ_MAX_DB);
        }
        if let Some(n) = e.band {
            if n == 0 || n > self.bands.len() + 1 {
                return Err(format!("{} has {} EQ bands: band is 1 to {}", name, self.bands.len(), (self.bands.len() + 1).min(max)));
            }
            if e.remove {
                if n > self.bands.len() {
                    return Err(format!("{name} has no EQ band {n}"));
                }
                self.bands.remove(n - 1);
            } else {
                if n > self.bands.len() {
                    if n > max {
                        return Err(format!("an EQ has at most {max} bands"));
                    }
                    self.bands.push(EqBand::new(e.kind.unwrap_or_default(), e.hz.unwrap_or(1000.0), 0.0));
                }
                let b = &mut self.bands[n - 1];
                if let Some(k) = e.kind {
                    b.kind = k;
                }
                if let Some(v) = e.hz.filter(|v| v.is_finite()) {
                    b.hz = v;
                }
                if let Some(v) = e.db.filter(|v| v.is_finite()) {
                    b.db = v;
                }
                if let Some(v) = e.q.filter(|v| v.is_finite()) {
                    b.q = v;
                }
                if let Some(v) = e.band_on {
                    b.on = v;
                }
                *b = b.clamped();
            }
        } else if e.kind.is_some() || e.hz.is_some() || e.db.is_some() || e.q.is_some() || e.band_on.is_some() || e.remove {
            return Err("which band? give band (1 is the first; one past the last adds a band)".into());
        }
        Ok(())
    }

    /// Nothing set at all: not worth saving.
    pub fn is_unset(&self) -> bool {
        self.on && self.bands.is_empty() && self.gain_db == 0.0
    }

    /// Whether it changes the sound.
    pub fn active(&self) -> bool {
        self.on && (self.bands.iter().any(|b| b.active()) || self.has_gain())
    }

    /// Whether its level out is off 0 dB.
    pub fn has_gain(&self) -> bool {
        self.gain_db.abs() >= 0.05
    }

    /// The bands that change the sound, in order.
    pub fn active_bands(&self) -> impl Iterator<Item = &EqBand> {
        self.bands.iter().filter(|b| self.on && b.active())
    }

    /// A number that changes whenever the sound does.
    pub fn sound_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if self.on && self.has_gain() {
            self.gain_db.to_bits().hash(&mut h);
        }
        for b in self.active_bands() {
            b.kind.hash(&mut h);
            b.hz.to_bits().hash(&mut h);
            b.q.to_bits().hash(&mut h);
            if b.kind.has_gain() {
                b.db.to_bits().hash(&mut h);
            }
        }
        h.finish()
    }

    /// Every band in words, numbered as `set_eq` numbers them:
    /// "1 low cut 80 Hz Q 0.7; 2 bell 250 Hz -3.0 dB Q 1.4 (off)". Empty with no bands.
    pub fn describe(&self) -> String {
        let bands: Vec<String> = self
            .bands
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let hz = if b.hz >= 1000.0 { format!("{:.1} kHz", b.hz / 1000.0) } else { format!("{:.0} Hz", b.hz) };
                let db = if b.kind.has_gain() { format!(" {:+.1} dB", b.db) } else { String::new() };
                format!("{} {} {hz}{db} Q {:.1}{}", i + 1, b.kind.label().to_lowercase(), b.q, if b.on { "" } else { " (off)" })
            })
            .collect();
        if bands.is_empty() { String::new() } else { format!("{}{}", if self.on { "" } else { "switched off: " }, bands.join("; ")) }
    }

    /// In a few words, for a status line: "3 bands", "off", "flat".
    pub fn summary(&self) -> String {
        let n = self.bands.iter().filter(|b| b.active()).count();
        let level = if self.has_gain() { format!(" · level {:+.1} dB", self.gain_db) } else { String::new() };
        if n == 0 && level.is_empty() {
            "flat".into()
        } else if n == 0 {
            format!("{}no bands{level}", if self.on { "" } else { "off · " })
        } else {
            format!("{}{n} band{}{level}", if self.on { "" } else { "off · " }, if n == 1 { "" } else { "s" })
        }
    }
}

/// The master's limiter: it holds the mix under a ceiling, and Push turns the mix up into it
/// so the whole song gets louder. It has no look-ahead, so it adds no delay to playback,
/// monitoring or recording.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Limiter {
    #[serde(default)]
    pub on: bool,
    /// dB the mix is turned up before the ceiling (0 to 18).
    #[serde(default)]
    pub push_db: f32,
    /// The loudest the output gets, dBFS (−6 to 0).
    #[serde(default = "ceiling_default")]
    pub ceiling_db: f32,
    /// How fast it lets go after a peak, ms (20 to 1000).
    #[serde(default = "release_default")]
    pub release_ms: f32,
}

fn ceiling_default() -> f32 {
    -1.0
}

fn release_default() -> f32 {
    150.0
}

impl Default for Limiter {
    fn default() -> Limiter {
        Limiter { on: false, push_db: 0.0, ceiling_db: ceiling_default(), release_ms: release_default() }
    }
}

impl Limiter {
    pub fn clamped(mut self) -> Limiter {
        let ok = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.push_db = ok(self.push_db, 0.0).clamp(0.0, 18.0);
        self.ceiling_db = ok(self.ceiling_db, ceiling_default()).clamp(-6.0, 0.0);
        self.release_ms = ok(self.release_ms, release_default()).clamp(20.0, 1000.0);
        self
    }

    pub fn summary(&self) -> String {
        if self.on { format!("push {:+.1} dB, ceiling {:.1} dB, release {:.0} ms", self.push_db, self.ceiling_db, self.release_ms) } else { "off".into() }
    }
}

/// The master's compressor: it turns the mix down gently while it is above the threshold, so
/// loud and quiet parts sit closer together ("glue"). Both sides are turned down together.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Compressor {
    #[serde(default)]
    pub on: bool,
    /// Where it starts working, dB (−40 to 0).
    #[serde(default = "threshold_default")]
    pub threshold_db: f32,
    /// How hard: 2 lets 1 dB out for every 2 dB over the threshold (1 to 10).
    #[serde(default = "ratio_default")]
    pub ratio: f32,
    /// How fast it grabs, ms (1 to 100): slower lets drum hits through.
    #[serde(default = "attack_default")]
    pub attack_ms: f32,
    /// How fast it lets go, ms (50 to 1000).
    #[serde(default = "comp_release_default")]
    pub release_ms: f32,
    /// dB added back after it (0 to 12).
    #[serde(default)]
    pub makeup_db: f32,
}

fn threshold_default() -> f32 {
    -18.0
}

fn ratio_default() -> f32 {
    2.0
}

fn attack_default() -> f32 {
    30.0
}

fn comp_release_default() -> f32 {
    200.0
}

impl Default for Compressor {
    fn default() -> Compressor {
        Compressor { on: false, threshold_db: threshold_default(), ratio: ratio_default(), attack_ms: attack_default(), release_ms: comp_release_default(), makeup_db: 0.0 }
    }
}

impl Compressor {
    pub fn clamped(mut self) -> Compressor {
        let ok = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.threshold_db = ok(self.threshold_db, threshold_default()).clamp(-40.0, 0.0);
        self.ratio = ok(self.ratio, ratio_default()).clamp(1.0, 10.0);
        self.attack_ms = ok(self.attack_ms, attack_default()).clamp(1.0, 100.0);
        self.release_ms = ok(self.release_ms, comp_release_default()).clamp(50.0, 1000.0);
        self.makeup_db = ok(self.makeup_db, 0.0).clamp(0.0, 12.0);
        self
    }

    pub fn summary(&self) -> String {
        if self.on { format!("threshold {:.1} dB, ratio {:.1}:1, attack {:.0} ms, release {:.0} ms, make-up {:+.1} dB", self.threshold_db, self.ratio, self.attack_ms, self.release_ms, self.makeup_db) } else { "off".into() }
    }
}

/// What the whole mix goes through once the tracks are added up: an EQ, a compressor, the
/// master level, then the limiter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Master {
    #[serde(default, skip_serializing_if = "Eq::is_unset")]
    pub eq: Eq,
    #[serde(default)]
    pub compressor: Compressor,
    #[serde(default)]
    pub limiter: Limiter,
}

impl Master {
    /// Nothing set at all: not worth saving.
    pub fn is_unset(&self) -> bool {
        self.eq.is_unset() && self.limiter == Limiter::default() && self.compressor == Compressor::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_or_switched_off_eq_changes_nothing() {
        let mut e = Eq::default();
        assert!(e.is_unset() && !e.active());
        e.bands.push(EqBand::new(BandKind::Bell, 1000.0, 0.0));
        assert!(!e.active(), "a bell at 0 dB does nothing");
        e.bands[0].db = 3.0;
        assert!(e.active());
        let k = e.sound_key();
        e.on = false;
        assert!(!e.active() && e.sound_key() != k);
        e.on = true;
        e.bands.push(EqBand { on: false, ..EqBand::new(BandKind::LowCut, 80.0, 0.0) });
        assert_eq!(e.sound_key(), k, "a band switched off is not part of the sound");
    }

    #[test]
    fn bands_are_kept_in_range_and_old_files_read() {
        let b = EqBand { kind: BandKind::Bell, hz: 5.0, db: 90.0, q: f32::NAN, on: true }.clamped();
        assert_eq!((b.hz, b.db, b.q), (20.0, 24.0, 1.0));
        let e: Eq = serde_json::from_str(r#"{"bands":[{"hz":250}]}"#).unwrap();
        assert!(e.on && e.bands[0].on && e.bands[0].kind == BandKind::Bell && e.bands[0].q == 1.0);
        assert_eq!(BandKind::parse("High-Pass"), Some(BandKind::LowCut));
    }
}
