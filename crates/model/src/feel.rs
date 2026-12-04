//! Feel: how a drum track's written notes are played.
//!
//! Three things stay apart. The **written note** sits on the grid ([`Note::t_s`]); a **nudge**
//! ([`Note::nudge_ms`]) is a hand-placed offset on one note; **Feel** is a layer over the whole
//! track that is worked out when the notes are sent to the kit and never written into them.
//! Feel is computed from each note's place on the grid and a seed, so a part always plays the
//! same way (and a render of it stays valid) until the notes or the feel change.

use crate::Note;
use serde::{Deserialize, Serialize};

/// The drums Feel leans separately, in [`Feel::lean_ms`] order.
pub const FEEL_DRUMS: [&str; 5] = ["Kick", "Snare", "Hats", "Toms", "Cymbals"];

/// Which of [`FEEL_DRUMS`] a General MIDI drum note belongs to.
pub fn feel_drum(key: u8) -> usize {
    match key {
        35 | 36 => 0,
        37..=40 => 1,
        42 | 44 | 46 => 2,
        41 | 43 | 45 | 47 | 48 | 50 => 3,
        _ => 4,
    }
}

/// What swing is counted on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwingOn {
    /// The "and" of each beat is late.
    #[default]
    Eighth,
    /// Every second sixteenth is late.
    Sixteenth,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Feel {
    /// 0–1: how much of everything below is applied. 0 plays the notes as written.
    #[serde(default)]
    pub amount: f32,
    /// 0–1: 0 is straight, 1 a full triplet shuffle.
    #[serde(default)]
    pub swing: f32,
    #[serde(default)]
    pub swing_on: SwingOn,
    /// Each drum ahead of (−) or behind (+) the beat, ms, in [`FEEL_DRUMS`] order.
    #[serde(default)]
    pub lean_ms: [f32; 5],
    /// The whole kit drifting slowly around the beat over a few bars, ms.
    #[serde(default)]
    pub wander_ms: f32,
    /// Each hit's own small scatter, ms.
    #[serde(default)]
    pub loose_ms: f32,
    /// 0–1: accents on the beat, weaker off-beats and doubles, a little variation.
    #[serde(default)]
    pub dynamics: f32,
    #[serde(default)]
    pub seed: u32,
}

impl Default for Feel {
    fn default() -> Feel {
        Feel { amount: 0.0, swing: 0.0, swing_on: SwingOn::Eighth, lean_ms: [0.0; 5], wander_ms: 0.0, loose_ms: 0.0, dynamics: 0.0, seed: 1 }
    }
}

/// The named feels, in menu order: id, name, what it is.
pub const FEEL_PRESETS: [(&str, &str, &str); 5] = [
    ("machine", "Machine", "Exactly as written."),
    ("tight", "Tight", "A drummer locked to the click: metal, fast parts."),
    ("live", "Live", "A rock drummer in the room: the snare a touch behind, the kit breathing."),
    ("laid_back", "Laid back", "Everything behind the beat, the snare most of all."),
    ("shuffle", "Shuffle", "Live, with the off-beats swung towards triplets."),
];

impl Feel {
    pub fn is_off(&self) -> bool {
        self.amount <= 0.0
    }

    /// A feel from [`FEEL_PRESETS`] by id or name.
    pub fn preset(name: &str) -> Option<Feel> {
        let n = name.trim().to_lowercase().replace([' ', '-'], "_");
        let base = Feel::default();
        Some(match n.as_str() {
            "machine" | "off" => base,
            "tight" => Feel { amount: 1.0, lean_ms: [0.0, 1.0, -1.0, 0.0, 0.0], wander_ms: 2.0, loose_ms: 1.5, dynamics: 0.4, ..base },
            "live" => Feel { amount: 1.0, lean_ms: [0.0, 4.0, -2.0, 2.0, 0.0], wander_ms: 5.0, loose_ms: 3.5, dynamics: 0.7, ..base },
            "laid_back" => Feel { amount: 1.0, lean_ms: [2.0, 10.0, 3.0, 6.0, 4.0], wander_ms: 5.0, loose_ms: 3.0, dynamics: 0.6, ..base },
            "shuffle" => Feel { amount: 1.0, swing: 0.85, lean_ms: [0.0, 4.0, -2.0, 2.0, 0.0], wander_ms: 4.0, loose_ms: 3.0, dynamics: 0.7, ..base },
            _ => return None,
        })
    }

    /// The preset this feel is (ignoring its amount and seed), by name.
    pub fn preset_name(&self) -> Option<&'static str> {
        if self.is_off() {
            return Some("Machine");
        }
        FEEL_PRESETS.iter().skip(1).find(|(id, ..)| Feel::preset(id).is_some_and(|p| Feel { amount: self.amount, seed: self.seed, ..p } == *self)).map(|p| p.1)
    }

    /// When `n` sounds (seconds) and how hard (1–127), with its nudge and this feel. `prev` is
    /// the time of the hit before it on the same drum, if any.
    pub fn play(&self, n: &Note, prev: Option<f64>, bar1_s: f64, beat_s: f64) -> (f64, u8) {
        let written = n.t_s + n.nudge_ms as f64 / 1000.0;
        let vel = n.vel.clamp(1, 127);
        if self.is_off() || beat_s <= 0.0 {
            return (written, vel);
        }
        let amt = self.amount.clamp(0.0, 1.0) as f64;
        let pos = (n.t_s - bar1_s) / beat_s;
        // The note's place on a 1/48 grid: what its chance values hang on.
        let slot = (pos * 12.0).round() as i64;
        let mut t = written;
        // Swing: the pair's second half starts late; notes in between move with it.
        let d = self.swing.clamp(0.0, 1.0) as f64 * amt / 6.0;
        if d > 0.0 {
            let unit = match self.swing_on {
                SwingOn::Eighth => 1.0,
                SwingOn::Sixteenth => 0.5,
            };
            let ph = (pos / unit).rem_euclid(1.0);
            let warped = if ph < 0.5 { ph * (0.5 + d) / 0.5 } else { 0.5 + d + (ph - 0.5) * (0.5 - d) / 0.5 };
            t += (warped - ph) * unit * beat_s;
        }
        t += self.lean_ms[feel_drum(n.key)] as f64 * amt / 1000.0;
        t += self.wander(pos) * self.wander_ms as f64 * amt / 1000.0;
        t += bell(hash(self.seed, slot, n.key as u64 + 1)) * self.loose_ms as f64 * amt / 1000.0;
        // Dynamics.
        let dy = self.dynamics.clamp(0.0, 1.0) as f64 * amt;
        let mut gain = 1.0;
        if dy > 0.0 {
            let in_beat = pos.rem_euclid(1.0);
            let near = |x: f64| (in_beat - x).abs() < 0.04 || (in_beat - x - 1.0).abs() < 0.04;
            let hands = matches!(feel_drum(n.key), 2 | 4);
            if near(0.0) {
                gain += 0.05 * dy;
            } else if near(0.5) {
                gain -= if hands { 0.14 } else { 0.03 } * dy;
            } else {
                gain -= if hands { 0.24 } else { 0.08 } * dy;
            }
            // The second hit of a fast double is weaker.
            if prev.is_some_and(|p| n.t_s - p < beat_s * 0.3) && !near(0.0) {
                gain -= 0.10 * dy;
            }
            gain += bell(hash(self.seed ^ 0x9e37, slot, n.key as u64 + 1)) * 0.05 * dy;
        }
        (t.max(0.0), ((vel as f64 * gain).round() as i64).clamp(1, 127) as u8)
    }

    /// −1…1: the kit's slow drift at `pos` beats, the same for every drum.
    fn wander(&self, pos: f64) -> f64 {
        let wave = |period: f64, salt: u64| {
            let x = pos / period;
            let (i, f) = (x.floor(), x - x.floor());
            let (a, b) = (unit(hash(self.seed, i as i64, salt)), unit(hash(self.seed, i as i64 + 1, salt)));
            let s = f * f * (3.0 - 2.0 * f);
            (a + (b - a) * s) * 2.0 - 1.0
        };
        wave(12.0, 1001) * 0.7 + wave(3.0, 1002) * 0.3
    }

    /// The notes as the kit gets them: (frame, key, velocity) in time order. Velocity 0 is a
    /// hand stopping the drum: one follows every note with a length, that long after its hit.
    pub fn place(&self, notes: &[Note], bar1_s: f64, beat_s: f64, sample_rate: f64) -> Vec<(u64, u8, u8)> {
        let mut last: [Option<f64>; 128] = [None; 128];
        let mut stops = Vec::new();
        let mut out: Vec<(u64, u8, u8)> = notes
            .iter()
            .map(|n| {
                let key = n.key & 0x7f;
                let (t, vel) = self.play(n, last[key as usize], bar1_s, beat_s);
                last[key as usize] = Some(n.t_s);
                if n.len_s > 0.0 {
                    stops.push((((t.max(0.0) + n.len_s) * sample_rate).round() as u64, key, 0));
                }
                ((t.max(0.0) * sample_rate).round() as u64, key, vel)
            })
            .collect();
        let stopped = !stops.is_empty();
        out.extend(stops);
        if stopped || !self.is_off() || notes.iter().any(|n| n.nudge_ms != 0.0) {
            // Stable, and a stop (0) sorts before a hit at the same frame.
            out.sort_by_key(|n| (n.0, n.2 != 0));
        }
        out
    }
}

fn hash(seed: u32, a: i64, b: u64) -> u64 {
    let mut z = (seed as u64) << 32 ^ (a as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ b.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// 0…1 from a hash.
fn unit(h: u64) -> f64 {
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// Roughly bell-shaped, −1…1, mostly near 0.
fn bell(h: u64) -> f64 {
    let a = unit(h);
    let b = unit(h.rotate_left(21).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let c = unit(h.rotate_left(42).wrapping_mul(0xbf58_476d_1ce4_e5b9));
    (a + b + c) / 1.5 - 1.0
}

/// What [`straighten`] moves notes onto.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grid {
    /// Sixteenths, or a thirty-second or sixteenth triplet where a note is closer to one.
    #[default]
    Auto,
    Eighth,
    Sixteenth,
    ThirtySecond,
}

impl Grid {
    pub fn parse(s: &str) -> Option<Grid> {
        Some(match s.trim().to_lowercase().as_str() {
            "" | "auto" => Grid::Auto,
            "1/8" | "8" | "eighth" => Grid::Eighth,
            "1/16" | "16" | "sixteenth" => Grid::Sixteenth,
            "1/32" | "32" | "thirty_second" => Grid::ThirtySecond,
            _ => return None,
        })
    }

    /// The grid position (beats) nearest `pos`.
    pub fn nearest(self, pos: f64) -> f64 {
        let on = |step: f64| (pos / step).round() * step;
        match self {
            Grid::Eighth => on(0.5),
            Grid::Sixteenth => on(0.25),
            Grid::ThirtySecond => on(0.125),
            Grid::Auto => {
                let (a, b, c) = (on(0.25), on(0.125), on(1.0 / 6.0));
                // A sixteenth unless the note is clearly nearer a finer line.
                if (pos - a).abs() <= 1.0 / 16.0 - 1e-9 {
                    a
                } else if (pos - c).abs() + 1e-9 < (pos - b).abs() {
                    c
                } else {
                    b
                }
            }
        }
    }
}

/// Moves the notes sounding in `from_s..to_s` onto `grid`, keeping what was left over as each
/// note's nudge, so they sound where they did. Returns how many moved.
pub fn straighten(notes: &mut [Note], grid: Grid, bar1_s: f64, beat_s: f64, from_s: f64, to_s: f64) -> usize {
    let mut moved = 0;
    for n in notes.iter_mut() {
        let sounds = n.t_s + n.nudge_ms as f64 / 1000.0;
        if sounds < from_s || sounds >= to_s {
            continue;
        }
        let at = bar1_s + grid.nearest((sounds - bar1_s) / beat_s) * beat_s;
        if (at - n.t_s).abs() > 1e-7 {
            moved += 1;
        }
        n.t_s = at;
        let nudge = ((sounds - at) * 1000.0) as f32;
        n.nudge_ms = if nudge.abs() < 0.01 { 0.0 } else { nudge };
    }
    moved
}

/// A grid step by name, in beats: 1/4, 1/8, 1/16, 1/32, and 1/8T, 1/16T for triplets.
pub fn step_beats(name: &str) -> Option<f64> {
    Some(match name.trim().to_lowercase().as_str() {
        "1/4" => 1.0,
        "1/8" => 0.5,
        "1/16" => 0.25,
        "1/32" => 0.125,
        "1/8t" => 1.0 / 3.0,
        "1/16t" => 1.0 / 6.0,
        _ => return None,
    })
}

/// Quantize: moves the notes sounding in `from_s..to_s` to the nearest step of `step` beats
/// (`strength` 1 all the way, 0.5 half way) and drops their nudges, so they sound where they
/// are written. `lengths`: a held note's length becomes a whole number of steps too (at least
/// one). Returns how many notes changed.
#[allow(clippy::too_many_arguments)]
pub fn quantize(notes: &mut Vec<Note>, step: f64, strength: f64, lengths: bool, bar1_s: f64, beat_s: f64, from_s: f64, to_s: f64) -> usize {
    let mut changed = 0;
    for n in notes.iter_mut() {
        let sounds = n.t_s + n.nudge_ms as f64 / 1000.0;
        if sounds < from_s || sounds >= to_s {
            continue;
        }
        let pos = (sounds - bar1_s) / beat_s;
        let at = bar1_s + (pos + ((pos / step).round() * step - pos) * strength.clamp(0.0, 1.0)) * beat_s;
        let len = if lengths && n.len_s > 0.0 { ((n.len_s / beat_s / step).round().max(1.0)) * step * beat_s } else { n.len_s };
        if (at - n.t_s).abs() > 1e-7 || n.nudge_ms != 0.0 || (len - n.len_s).abs() > 1e-7 {
            changed += 1;
        }
        n.t_s = at.max(0.0);
        n.nudge_ms = 0.0;
        n.len_s = len;
    }
    tidy(notes);
    changed
}

/// Removes every nudge in `from_s..to_s`; of two hits then on the same drum at the same time,
/// the louder stays. Returns how many nudges were cleared.
pub fn clear_nudges(notes: &mut Vec<Note>, from_s: f64, to_s: f64) -> usize {
    let mut cleared = 0;
    for n in notes.iter_mut().filter(|n| n.t_s >= from_s && n.t_s < to_s && n.nudge_ms != 0.0) {
        n.nudge_ms = 0.0;
        cleared += 1;
    }
    if cleared > 0 {
        tidy(notes);
    }
    cleared
}

/// Puts notes in time order and drops doubles (same drum, same time, same nudge), keeping the
/// louder.
pub fn tidy(notes: &mut Vec<Note>) {
    notes.sort_by(|a, b| a.t_s.total_cmp(&b.t_s).then(a.key.cmp(&b.key)).then(b.vel.cmp(&a.vel)));
    notes.dedup_by(|b, a| a.key == b.key && (a.t_s - b.t_s).abs() < 5e-4 && (a.nudge_ms - b.nudge_ms).abs() < 0.05);
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEAT: f64 = 0.5;
    const BAR1: f64 = 0.1;

    #[test]
    fn quantize_moves_notes_onto_the_grid_and_rounds_their_lengths() {
        let n = |t_s: f64, len_s: f64, nudge_ms: f32| Note { t_s, key: 60, vel: 100, len_s, nudge_ms };
        // A sixteenth is 0.125 s here. One late note, one nudged, one outside the range.
        let mut notes = vec![n(BAR1 + 0.14, 0.2, 0.0), n(BAR1 + 0.5, 0.01, 20.0), n(BAR1 + 4.03, 0.3, 0.0)];
        assert_eq!(quantize(&mut notes, 0.25, 1.0, true, BAR1, BEAT, 0.0, BAR1 + 2.0), 2);
        assert!((notes[0].t_s - (BAR1 + 0.125)).abs() < 1e-9 && (notes[0].len_s - 0.25).abs() < 1e-9);
        assert!((notes[1].t_s - (BAR1 + 0.5)).abs() < 1e-9 && notes[1].nudge_ms == 0.0 && (notes[1].len_s - 0.125).abs() < 1e-9);
        assert!((notes[2].t_s - (BAR1 + 4.03)).abs() < 1e-9);
        // Half strength goes half way.
        let mut notes = vec![n(BAR1 + 0.165, 0.0, 0.0)];
        quantize(&mut notes, 0.25, 0.5, false, BAR1, BEAT, 0.0, 10.0);
        assert!((notes[0].t_s - (BAR1 + 0.145)).abs() < 1e-9 && notes[0].len_s == 0.0);
        assert_eq!(step_beats("1/16T"), Some(1.0 / 6.0));
    }

    #[test]
    fn a_note_with_a_length_is_stopped_that_long_after_its_hit() {
        let mut crash = note(0.0, 49, 110);
        crash.len_s = 0.5;
        let out = Feel::default().place(&[crash, note(1.0, 36, 100)], BAR1, BEAT, 48000.0);
        let hit = (BAR1 * 48000.0).round() as u64;
        assert_eq!(out[0], (hit, 49, 110));
        assert!(out.contains(&(hit + 24000, 49, 0)), "{out:?}");
        assert!(out.windows(2).all(|w| w[0].0 <= w[1].0));
        assert_eq!(out.len(), 3);
    }

    fn note(beat: f64, key: u8, vel: u8) -> Note {
        Note { t_s: BAR1 + beat * BEAT, key, vel, len_s: 0.0, nudge_ms: 0.0 }
    }

    fn groove() -> Vec<Note> {
        let mut v = Vec::new();
        for b in 0..64 {
            let b = b as f64 * 0.5;
            v.push(note(b, 42, 100));
            if b.fract() == 0.0 {
                v.push(note(b, if (b as i64) % 2 == 0 { 36 } else { 38 }, 110));
            }
        }
        v
    }

    #[test]
    fn with_feel_off_the_notes_play_exactly_as_written() {
        let g = groove();
        let out = Feel::default().place(&g, BAR1, BEAT, 48000.0);
        for (n, o) in g.iter().zip(&out) {
            assert_eq!(*o, ((n.t_s * 48000.0).round() as u64, n.key, n.vel));
        }
    }

    #[test]
    fn the_same_feel_plays_the_same_way_every_time_and_a_new_seed_differently() {
        let g = groove();
        let live = Feel::preset("live").unwrap();
        let a = live.place(&g, BAR1, BEAT, 48000.0);
        assert_eq!(a, live.place(&g, BAR1, BEAT, 48000.0));
        assert_ne!(a, Feel { seed: 7, ..live }.place(&g, BAR1, BEAT, 48000.0));
        // A hit keeps its feel when hits are added elsewhere.
        let mut more = g.clone();
        more.insert(0, note(0.25, 38, 40));
        let b = live.place(&more, BAR1, BEAT, 48000.0);
        assert!(a.iter().filter(|x| x.1 == 36).all(|x| b.contains(x)));
    }

    #[test]
    fn live_stays_within_a_few_milliseconds_and_keeps_hard_hits_hard() {
        let g = groove();
        let live = Feel::preset("live").unwrap();
        let (mut worst, mut differ) = (0.0f64, 0);
        for n in &g {
            let (t, v) = live.play(n, None, BAR1, BEAT);
            worst = worst.max((t - n.t_s).abs() * 1000.0);
            differ += (v != n.vel) as usize;
            assert!(v as f64 > n.vel as f64 * 0.6, "{v} from {}", n.vel);
        }
        assert!(worst > 3.0 && worst < 16.0, "worst {worst} ms");
        assert!(differ > g.len() / 2);
    }

    #[test]
    fn swing_moves_only_what_is_off_the_beat() {
        let f = Feel { amount: 1.0, swing: 1.0, ..Feel::default() };
        let on = f.play(&note(3.0, 42, 100), None, BAR1, BEAT).0;
        let off = f.play(&note(3.5, 42, 100), None, BAR1, BEAT).0;
        assert!((on - (BAR1 + 3.0 * BEAT)).abs() < 1e-9);
        // Full swing: the off-beat lands on the last triplet.
        assert!((off - (BAR1 + (3.0 + 2.0 / 3.0) * BEAT)).abs() < 1e-9, "{off}");
    }

    #[test]
    fn straightened_notes_sound_where_they_did_and_then_clear_onto_the_grid() {
        let mut g = vec![note(0.0, 36, 100), note(1.0, 38, 100), note(1.125, 38, 60), note(2.0 + 1.0 / 3.0, 45, 90)];
        let off = [0.004, -0.006, 0.002, 0.003];
        for (n, o) in g.iter_mut().zip(off) {
            n.t_s += o;
        }
        let before = Feel::default().place(&g, BAR1, BEAT, 48000.0);
        assert_eq!(straighten(&mut g, Grid::Auto, BAR1, BEAT, 0.0, f64::INFINITY), 4);
        let after = Feel::default().place(&g, BAR1, BEAT, 48000.0);
        for (a, b) in before.iter().zip(&after) {
            assert!(a.0.abs_diff(b.0) <= 1, "{a:?} {b:?}");
        }
        // On a sixteenth, a thirty-second and a triplet.
        for (n, beat) in g.iter().zip([0.0, 1.0, 1.125, 2.0 + 1.0 / 3.0]) {
            assert!((n.t_s - (BAR1 + beat * BEAT)).abs() < 1e-9, "{} vs beat {beat}", n.t_s);
            assert!(n.nudge_ms.abs() > 1.0);
        }
        assert_eq!(clear_nudges(&mut g, 0.0, f64::INFINITY), 4);
        assert!(g.iter().all(|n| n.nudge_ms == 0.0));
    }

    #[test]
    fn presets_are_named() {
        for (id, name, _) in FEEL_PRESETS {
            assert_eq!(Feel::preset(id).unwrap().preset_name(), Some(name));
        }
        assert_eq!(Feel { wander_ms: 9.0, ..Feel::preset("live").unwrap() }.preset_name(), None);
    }
}
