//! The tuner: the pitch of the guitar at the interface, before the tone chain. The audio thread
//! sends the input, thinned to a quarter of the sample rate, down a ring ([`crate::Meters`]);
//! the UI feeds what it drains to a [`Tuner`], which finds the pitch with the McLeod method
//! (the normalised square difference function, first strong peak, parabolic fit).

use std::collections::VecDeque;

/// The audio thread keeps every `THIN`th sample's worth (the mean of each `THIN`).
pub const THIN: usize = 4;
/// Samples (thinned) the pitch is read from: about 170 ms at 48 kHz.
const WINDOW: usize = 2048;
/// Lowest and highest pitch read, Hz (a five-string bass's B to the 24th fret of the high E).
const LOW_HZ: f32 = 28.0;
const HIGH_HZ: f32 = 1400.0;
/// Quieter than this (RMS, full scale = 1) is no note.
const FLOOR: f32 = 0.0015;

// Plain letters: the app's fonts have no ♯ or ♭.
const NAMES: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

/// What the tuner hears.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub hz: f32,
    /// The nearest note (MIDI number) and how far off it is, in cents (−50…+50; + is sharp).
    pub midi: u8,
    pub cents: f32,
}

impl Reading {
    pub fn at(hz: f32, a4: f32) -> Reading {
        let m = 69.0 + 12.0 * (hz / a4).log2();
        let midi = m.round().clamp(0.0, 127.0);
        Reading { hz, midi: midi as u8, cents: (m - midi) * 100.0 }
    }

    /// "E", "Bb".
    pub fn name(&self) -> &'static str {
        NAMES[self.midi as usize % 12]
    }

    /// The octave number: 2 for the guitar's low E.
    pub fn octave(&self) -> i32 {
        self.midi as i32 / 12 - 1
    }
}

pub struct Tuner {
    rate: f32,
    pub a4: f32,
    buf: VecDeque<f32>,
    fresh: usize,
    recent: VecDeque<f32>,
    held: Option<Reading>,
    quiet: u32,
    work: Vec<f32>,
    nsdf: Vec<f32>,
}

impl Tuner {
    /// For audio at `sample_rate` (before thinning).
    pub fn new(sample_rate: f32) -> Tuner {
        Tuner { rate: sample_rate / THIN as f32, a4: 440.0, buf: VecDeque::with_capacity(WINDOW * 2), fresh: 0, recent: VecDeque::new(), held: None, quiet: 0, work: Vec::new(), nsdf: Vec::new() }
    }

    /// Takes thinned samples and returns what is heard now: the last reading is held for a
    /// moment through gaps, then dropped.
    pub fn feed(&mut self, samples: &[f32]) -> Option<Reading> {
        for s in samples {
            if self.buf.len() == WINDOW {
                self.buf.pop_front();
            }
            self.buf.push_back(*s);
        }
        self.fresh += samples.len();
        // A new reading every quarter window.
        while self.fresh >= WINDOW / 4 && self.buf.len() == WINDOW {
            self.fresh -= WINDOW / 4;
            self.work.clear();
            self.work.extend(self.buf.iter());
            match pitch(&self.work, self.rate, &mut self.nsdf) {
                Some(hz) => {
                    // A jump of more than a semitone is a new note: forget the old one.
                    if self.recent.back().is_some_and(|last| (hz / last).log2().abs() > 1.0 / 12.0) {
                        self.recent.clear();
                    }
                    if self.recent.len() == 5 {
                        self.recent.pop_front();
                    }
                    self.recent.push_back(hz);
                    let mut v: Vec<f32> = self.recent.iter().copied().collect();
                    v.sort_by(f32::total_cmp);
                    self.held = Some(Reading::at(v[v.len() / 2], self.a4));
                    self.quiet = 0;
                }
                None => {
                    self.quiet += 1;
                    if self.quiet > 6 {
                        self.held = None;
                        self.recent.clear();
                    }
                }
            }
        }
        self.held
    }
}

/// The pitch of `x` (sampled at `rate`), if it has one.
pub fn pitch(x: &[f32], rate: f32, nsdf: &mut Vec<f32>) -> Option<f32> {
    let n = x.len();
    let mean = x.iter().sum::<f32>() / n as f32;
    let rms = (x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n as f32).sqrt();
    if rms < FLOOR {
        return None;
    }
    let (lo, hi) = (((rate / HIGH_HZ) as usize).max(2), ((rate / LOW_HZ) as usize).min(n / 2));
    nsdf.clear();
    nsdf.resize(hi + 2, 0.0);
    for (tau, slot) in nsdf.iter_mut().enumerate().take(hi + 2) {
        let (mut ac, mut m) = (0.0f32, 0.0f32);
        for i in 0..n - tau {
            let (a, b) = (x[i] - mean, x[i + tau] - mean);
            ac += a * b;
            m += a * a + b * b;
        }
        *slot = if m > 0.0 { 2.0 * ac / m } else { 0.0 };
    }
    // Peaks after the first fall through zero; the first within 90% of the highest wins, so
    // the fundamental is taken, not a multiple of its period.
    let mut tau = 1;
    while tau < hi && nsdf[tau] > 0.0 {
        tau += 1;
    }
    let mut peaks: Vec<(usize, f32)> = Vec::new();
    while tau < hi {
        if nsdf[tau] > 0.0 && nsdf[tau] >= nsdf[tau - 1] && nsdf[tau] > nsdf[tau + 1] && tau >= lo {
            peaks.push((tau, nsdf[tau]));
        }
        tau += 1;
    }
    let best = peaks.iter().map(|p| p.1).fold(0.0f32, f32::max);
    if best < 0.6 {
        return None;
    }
    let (t, _) = *peaks.iter().find(|p| p.1 >= 0.9 * best)?;
    let (a, b, c) = (nsdf[t - 1], nsdf[t], nsdf[t + 1]);
    let d = a - 2.0 * b + c;
    let shift = if d.abs() > 1e-9 { 0.5 * (a - c) / d } else { 0.0 };
    Some(rate / (t as f32 + shift))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(hz: f32, rate: f32, n: usize) -> Vec<f32> {
        // A plucked string's shape: strong overtones, the second louder than the first.
        (0..n).map(|i| { let p = std::f32::consts::TAU * hz * i as f32 / rate; 0.1 * (0.6 * p.sin() + 0.8 * (2.0 * p).sin() + 0.4 * (3.0 * p).sin() + 0.2 * (5.0 * p).sin()) }).collect()
    }

    #[test]
    fn open_strings_read_within_a_cent() {
        let rate = 12_000.0;
        let mut w = Vec::new();
        for (hz, name, octave) in [(82.41, "E", 2), (110.0, "A", 2), (146.83, "D", 3), (196.0, "G", 3), (246.94, "B", 3), (329.63, "E", 4), (61.74, "B", 1)] {
            let got = pitch(&string(hz, rate, WINDOW), rate, &mut w).unwrap();
            let r = Reading::at(got, 440.0);
            assert!((1200.0 * (got / hz).log2()).abs() < 1.0, "{hz}: read {got}");
            assert_eq!((r.name(), r.octave()), (name, octave));
        }
    }

    #[test]
    fn flat_and_sharp_show_in_cents_and_silence_is_no_note() {
        let mut t = Tuner::new(48_000.0);
        // The A string 20 cents flat.
        let hz = 110.0 * 2f32.powf(-20.0 / 1200.0);
        let r = t.feed(&string(hz, 12_000.0, 6000)).unwrap();
        assert_eq!(r.name(), "A");
        assert!((r.cents + 20.0).abs() < 1.5, "{}", r.cents);
        // Silence: held briefly, then gone.
        assert!(t.feed(&vec![0.0; 2048]).is_some());
        assert!(t.feed(&vec![0.0; 6000]).is_none());
    }
}
