//! A track's tape machine: the track's sound printed to analogue tape and played back.

use serde::{Deserialize, Serialize};

fn half() -> f32 {
    0.5
}
fn one() -> f32 {
    1.0
}
fn speed_default() -> f32 {
    15.0
}
fn warmth_default() -> f32 {
    0.35
}
fn is_false(b: &bool) -> bool {
    !*b
}

/// The tape speeds, inches per second: slower is darker with a fuller low end.
pub const TAPE_SPEEDS: [f32; 3] = [7.5, 15.0, 30.0];

/// Tape on a track (any kind of track), after everything else the track does and before
/// its EQ. The level is matched to what went in, so the knobs change colour, not loudness.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tape {
    #[serde(default, skip_serializing_if = "is_false")]
    pub on: bool,
    /// How hard the track hits the tape (0..1): more is thicker and more squashed.
    #[serde(default = "half")]
    pub drive: f32,
    /// How soon the tape saturates (0..1): more rounds the peaks off earlier.
    #[serde(default = "half")]
    pub saturation: f32,
    /// The machine's bias (0..1): low is gritty and thin at quiet levels, high is clean.
    #[serde(default = "half")]
    pub bias: f32,
    /// Tape speed, inches per second: 7.5, 15 or 30.
    #[serde(default = "speed_default")]
    pub speed_ips: f32,
    /// How much of the top the tape and heads take away (0..1).
    #[serde(default = "warmth_default")]
    pub warmth: f32,
    /// Slow pitch drift (0..1).
    #[serde(default)]
    pub wow: f32,
    /// Fast pitch shimmer (0..1).
    #[serde(default)]
    pub flutter: f32,
    /// Tape hiss (0..1): none at 0, then from barely there to plainly heard.
    #[serde(default)]
    pub hiss: f32,
    /// Taped against untouched (0..1).
    #[serde(default = "one")]
    pub mix: f32,
    /// Level after the tape, dB (−12..12).
    #[serde(default)]
    pub level_db: f32,
}

impl Default for Tape {
    fn default() -> Tape {
        Tape { on: false, drive: 0.5, saturation: 0.5, bias: 0.5, speed_ips: 15.0, warmth: 0.35, wow: 0.0, flutter: 0.0, hiss: 0.0, mix: 1.0, level_db: 0.0 }
    }
}

impl Tape {
    /// Nothing set: left out of the song file.
    pub fn is_unset(&self) -> bool {
        *self == Tape::default()
    }

    /// Whether the track goes through the machine.
    pub fn active(&self) -> bool {
        self.on
    }

    pub fn clamped(mut self) -> Tape {
        let ok = |v: f32, d: f32| if v.is_finite() { v } else { d };
        let d = Tape::default();
        self.drive = ok(self.drive, d.drive).clamp(0.0, 1.0);
        self.saturation = ok(self.saturation, d.saturation).clamp(0.0, 1.0);
        self.bias = ok(self.bias, d.bias).clamp(0.0, 1.0);
        let s = ok(self.speed_ips, d.speed_ips);
        self.speed_ips = *TAPE_SPEEDS.iter().min_by(|a, b| (*a - s).abs().total_cmp(&(*b - s).abs())).unwrap();
        self.warmth = ok(self.warmth, d.warmth).clamp(0.0, 1.0);
        self.wow = ok(self.wow, 0.0).clamp(0.0, 1.0);
        self.flutter = ok(self.flutter, 0.0).clamp(0.0, 1.0);
        self.hiss = ok(self.hiss, 0.0).clamp(0.0, 1.0);
        self.mix = ok(self.mix, 1.0).clamp(0.0, 1.0);
        self.level_db = ok(self.level_db, 0.0).clamp(-12.0, 12.0);
        self
    }

    /// A number that changes whenever the sound does (0 when the machine is off).
    pub fn sound_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        if !self.active() {
            return 0;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for v in [self.drive, self.saturation, self.bias, self.speed_ips, self.warmth, self.wow, self.flutter, self.hiss, self.mix, self.level_db] {
            v.to_bits().hash(&mut h);
        }
        h.finish() | 1
    }

    /// How loud the hiss is, dB below full scale (its RMS): a slower tape hisses more.
    pub fn hiss_db(&self) -> Option<f32> {
        let speed = if self.speed_ips < 10.0 { 3.0 } else if self.speed_ips > 20.0 { -3.0 } else { 0.0 };
        (self.hiss > 0.0).then(|| -78.0 + 42.0 * self.hiss + speed)
    }

    pub fn speed_label(&self) -> String {
        if self.speed_ips.fract() == 0.0 { format!("{:.0} ips", self.speed_ips) } else { format!("{:.1} ips", self.speed_ips) }
    }

    /// Every knob, for the assistant.
    pub fn describe(&self) -> String {
        format!("on: drive {:.2}, saturation {:.2}, bias {:.2}, {}, warmth {:.2}, wow {:.2}, flutter {:.2}, hiss {:.2}, mix {:.2}, level {:+.1} dB", self.drive, self.saturation, self.bias, self.speed_label(), self.warmth, self.wow, self.flutter, self.hiss, self.mix, self.level_db)
    }

    pub fn summary(&self) -> String {
        if self.on { format!("{} · drive {:.0}%", self.speed_label(), self.drive * 100.0) } else { "off".into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tape_that_is_off_has_one_key_whatever_its_knobs_say() {
        let mut t = Tape::default();
        assert_eq!(t.sound_key(), 0);
        t.drive = 0.9;
        assert_eq!(t.sound_key(), 0);
        t.on = true;
        let a = t.sound_key();
        t.drive = 0.8;
        assert_ne!(a, t.sound_key());
    }

    #[test]
    fn clamped_keeps_the_speed_to_a_real_one() {
        let t = Tape { speed_ips: 11.0, drive: 7.0, level_db: f32::NAN, ..Tape::default() }.clamped();
        assert_eq!((t.speed_ips, t.drive, t.level_db), (7.5, 1.0, 0.0));
        assert_eq!(Tape { speed_ips: 12.0, ..Tape::default() }.clamped().speed_ips, 15.0);
    }

    #[test]
    fn an_unset_tape_is_left_out_and_old_files_load() {
        let t: Tape = serde_json::from_str("{}").unwrap();
        assert!(t.is_unset());
    }
}
