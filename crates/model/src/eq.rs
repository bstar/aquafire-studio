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
}

impl Default for Eq {
    fn default() -> Eq {
        Eq { on: true, bands: Vec::new() }
    }
}

impl Eq {
    /// Nothing set at all: not worth saving.
    pub fn is_unset(&self) -> bool {
        self.on && self.bands.is_empty()
    }

    /// Whether it changes the sound.
    pub fn active(&self) -> bool {
        self.on && self.bands.iter().any(|b| b.active())
    }

    /// The bands that change the sound, in order.
    pub fn active_bands(&self) -> impl Iterator<Item = &EqBand> {
        self.bands.iter().filter(|b| self.on && b.active())
    }

    /// A number that changes whenever the sound does.
    pub fn sound_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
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
        if n == 0 {
            "flat".into()
        } else if !self.on {
            format!("off · {n} band{}", if n == 1 { "" } else { "s" })
        } else {
            format!("{n} band{}", if n == 1 { "" } else { "s" })
        }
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
