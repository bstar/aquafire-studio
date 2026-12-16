//! A harmony voice made from a sung line.
//!
//! The line's pitch is followed ([`track_pitch`]), each note is given the note a number of
//! scale steps away in the song's key ([`ratios`]), and the line is sung again at that pitch
//! ([`shift`]). The shift moves the voice's pitch pulses closer together or further apart
//! and leaves each pulse as it was, so the voice keeps its own character instead of turning
//! small or large. What is not sung on a pitch (breaths, consonants) is left as it is.

/// The pitch is followed in steps of this many seconds.
pub const HOP_S: f64 = 0.01;
/// Lowest and highest sung pitch followed, Hz.
const LOW_HZ: f32 = 70.0;
const HIGH_HZ: f32 = 900.0;

/// A song's key: its first note (0 = C … 11 = B) and whether it is minor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub tonic: u8,
    pub minor: bool,
}

const NAMES: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
const MAJOR: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
const MINOR: [i32; 7] = [0, 2, 3, 5, 7, 8, 10];

impl Key {
    /// "E minor", "Em", "F# major", "Bb", "a min".
    pub fn parse(s: &str) -> Option<Key> {
        let s = s.trim();
        let mut chars = s.chars();
        let letter = match chars.next()?.to_ascii_uppercase() {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => return None,
        };
        let rest: String = chars.collect();
        let (shift, rest) = match rest.chars().next() {
            Some('#') | Some('♯') => (1, &rest[rest.chars().next().unwrap().len_utf8()..]),
            Some('b') | Some('♭') if !rest.to_lowercase().starts_with("b m") => (-1, &rest[rest.chars().next().unwrap().len_utf8()..]),
            _ => (0, rest.as_str()),
        };
        let minor = match rest.trim().to_lowercase().as_str() {
            "" | "maj" | "major" => false,
            "m" | "min" | "minor" => true,
            _ => return None,
        };
        Some(Key { tonic: (letter + shift + 12) as u8 % 12, minor })
    }

    pub fn name(&self) -> String {
        format!("{} {}", NAMES[self.tonic as usize % 12], if self.minor { "minor" } else { "major" })
    }

    /// The scale's `i`th note as a MIDI note number; `i` 0 is the key's first note in the
    /// octave of MIDI 0, and it goes on up and down from there.
    fn note(&self, i: i32) -> f32 {
        let scale = if self.minor { &MINOR } else { &MAJOR };
        (self.tonic as i32 + 12 * i.div_euclid(7) + scale[i.rem_euclid(7) as usize]) as f32
    }

    /// The scale note nearest to MIDI pitch `m`, as an index for [`Key::note`].
    fn nearest(&self, m: f32) -> i32 {
        let guess = ((m - self.tonic as f32) / 12.0 * 7.0).round() as i32;
        (guess - 2..=guess + 2).min_by(|a, b| (self.note(*a) - m).abs().total_cmp(&(self.note(*b) - m).abs())).unwrap_or(guess)
    }
}

fn midi(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

/// The pitch of a sung line every [`HOP_S`], Hz; 0 where nothing is sung on a pitch.
pub fn track_pitch(x: &[f32], sample_rate: u32) -> Vec<f32> {
    // Followed at about 24 kHz: plenty for a voice's pitch and four times less work.
    let dec = (sample_rate / 22_050).max(1) as usize;
    let y: Vec<f32> = x.chunks(dec).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    let sr = sample_rate as f32 / dec as f32;
    let hop = (HOP_S * sample_rate as f64) as usize;
    let frames = x.len() / hop.max(1);
    let (lo, hi) = ((sr / HIGH_HZ) as usize, (sr / LOW_HZ) as usize);
    let win = (sr * 0.03) as usize;
    let mut out = vec![0.0f32; frames];
    let mut d = vec![0.0f32; hi + 2];
    for (i, o) in out.iter_mut().enumerate() {
        let centre = (i * hop + hop / 2) / dec;
        let Some(start) = centre.checked_sub((win + hi) / 2) else { continue };
        if start + win + hi + 1 >= y.len() {
            break;
        }
        let seg = &y[start..start + win + hi + 1];
        let power: f32 = seg[..win].iter().map(|v| v * v).sum::<f32>() / win as f32;
        if power < 1e-10 {
            continue;
        }
        // How unlike itself the sound is a lag later, each lag against the mean so far.
        let mut sum = 0.0f32;
        d[0] = 1.0;
        for lag in 1..=hi + 1 {
            let diff: f32 = seg[..win].iter().zip(&seg[lag..lag + win]).map(|(a, b)| (a - b) * (a - b)).sum();
            sum += diff;
            d[lag] = if sum > 0.0 { diff * lag as f32 / sum } else { 1.0 };
        }
        // The first clear dip, followed down to its bottom; else the deepest, when it is deep.
        let mut pick = None;
        let mut lag = lo.max(2);
        while lag <= hi {
            if d[lag] < 0.15 {
                while lag < hi && d[lag + 1] < d[lag] {
                    lag += 1;
                }
                pick = Some(lag);
                break;
            }
            lag += 1;
        }
        let pick = pick.or_else(|| (lo.max(2)..=hi).min_by(|a, b| d[*a].total_cmp(&d[*b])).filter(|l| d[*l] < 0.3));
        if let Some(l) = pick {
            let (a, b, c) = (d[l - 1], d[l], d[l + 1]);
            let bend = a - 2.0 * b + c;
            let fine = if bend.abs() > 1e-9 { (0.5 * (a - c) / bend).clamp(-1.0, 1.0) } else { 0.0 };
            *o = sr / (l as f32 + fine);
        }
    }
    // One frame an octave off, or a pitch for a frame or two, is not a note.
    let raw = out.clone();
    for i in 2..frames.saturating_sub(2) {
        let mut near: Vec<f32> = raw[i - 2..=i + 2].iter().copied().filter(|v| *v > 0.0).collect();
        if raw[i] > 0.0 && near.len() >= 3 {
            near.sort_by(f32::total_cmp);
            let mid = near[near.len() / 2];
            if (raw[i] / mid).log2().abs() > 0.4 {
                out[i] = mid;
            }
        }
    }
    let mut i = 0;
    while i < frames {
        let run = out[i..].iter().take_while(|v| (**v > 0.0) == (out[i] > 0.0)).count();
        if out[i] > 0.0 && run < 4 {
            out[i..i + run].fill(0.0);
        }
        i += run.max(1);
    }
    out
}

/// The key a sung line is most likely in, from how long it stays on each note; `None` with
/// too little singing to tell.
pub fn estimate_key(f0: &[f32]) -> Option<Key> {
    let mut used = [0.0f32; 12];
    let mut sung = 0;
    for hz in f0.iter().filter(|v| **v > 0.0) {
        let m = midi(*hz);
        // A note sung in tune counts for more than a slide between two.
        let off = (m - m.round()).abs();
        used[(m.round() as i32).rem_euclid(12) as usize] += 1.0 - off;
        sung += 1;
    }
    if (sung as f64) * HOP_S < 3.0 {
        return None;
    }
    Some(best_key(&used))
}

/// The key whose usual use of the twelve notes (C first) is most like `used`.
fn best_key(used: &[f32; 12]) -> Key {
    // How much each note of the scale is used in a major and a minor key (Krumhansl).
    const MAJ: [f32; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MIN: [f32; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let fit = |profile: &[f32; 12], tonic: usize| -> f32 {
        let (ma, mb) = (used.iter().sum::<f32>() / 12.0, profile.iter().sum::<f32>() / 12.0);
        let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
        for i in 0..12 {
            let (a, b) = (used[(i + tonic) % 12] - ma, profile[i] - mb);
            ab += a * b;
            aa += a * a;
            bb += b * b;
        }
        ab / (aa * bb).sqrt().max(1e-9)
    };
    (0..24)
        .map(|k| Key { tonic: (k % 12) as u8, minor: k >= 12 })
        .max_by(|a, b| fit(if a.minor { &MIN } else { &MAJ }, a.tonic as usize).total_cmp(&fit(if b.minor { &MIN } else { &MAJ }, b.tonic as usize)))
        .unwrap_or(Key { tonic: 0, minor: false })
}

/// The key of music (a mix of the song's pitched instruments), from how much of each note
/// is in it; `None` for less than a few seconds or silence.
pub fn key_of_music(x: &[f32], sample_rate: u32) -> Option<Key> {
    let dec = (sample_rate / 11_025).max(1) as usize;
    let y: Vec<f32> = x.chunks(dec).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    let sr = sample_rate as f32 / dec as f32;
    const N: usize = 4096;
    if y.len() < N * 8 {
        return None;
    }
    let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
    let mut used = [0.0f32; 12];
    // C2 to B5, each note's strength in each stretch.
    let turn: Vec<f32> = (36..84).map(|m| 2.0 * (std::f32::consts::TAU * 440.0 * 2f32.powf((m as f32 - 69.0) / 12.0) / sr).cos()).collect();
    for seg in y.chunks_exact(N) {
        for (k, c) in turn.iter().enumerate() {
            let (mut s1, mut s2) = (0.0f32, 0.0f32);
            for (v, w) in seg.iter().zip(&window) {
                let s0 = v * w + c * s1 - s2;
                (s2, s1) = (s1, s0);
            }
            used[k % 12] += (s1 * s1 + s2 * s2 - c * s1 * s2).max(0.0).sqrt();
        }
    }
    (used.iter().sum::<f32>() > 0.0).then(|| best_key(&used))
}

/// Which harmony to sing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Interval {
    /// Scale steps away in a key: 2 is a third above, −2 a third below, 4 a fifth above,
    /// 7 an octave above.
    Steps(i32, Key),
    /// Always this many semitones away, whatever the key.
    Semitones(f32),
}

/// How much higher (above 1) or lower the harmony is than the line, for each pitch frame.
pub fn ratios(f0: &[f32], interval: Interval) -> Vec<f32> {
    ratios_each(f0, |_| interval)
}

/// [`ratios`] with the interval of each pitch frame given by `each`.
pub fn ratios_each(f0: &[f32], each: impl Fn(usize) -> Interval) -> Vec<f32> {
    let mut held: Option<i32> = None;
    let mut last = 1.0f32;
    f0.iter()
        .enumerate()
        .map(|(frame, hz)| {
            if *hz <= 0.0 {
                held = None;
                return last;
            }
            last = match each(frame) {
                Interval::Semitones(st) => 2f32.powf(st / 12.0),
                Interval::Steps(steps, key) => {
                    let m = midi(*hz);
                    // A note wavers: it stays the note it was until it is clearly another.
                    let at = match held {
                        Some(i) if (key.note(i) - m).abs() < 0.7 => i,
                        _ => key.nearest(m),
                    };
                    held = Some(at);
                    2f32.powf((key.note(at + steps) - key.note(at)) / 12.0)
                }
            };
            last
        })
        .collect()
}

/// The line sung `ratios` higher or lower. `f0` and `ratios` are per [`HOP_S`]. The output
/// is as long as `x` and in time with it.
pub fn shift(x: &[f32], sample_rate: u32, f0: &[f32], ratios: &[f32]) -> Vec<f32> {
    let n = x.len();
    let sr = sample_rate as f32;
    let hop = ((HOP_S * sample_rate as f64) as usize).max(1);
    let frame = |pos: usize| (pos / hop).min(f0.len().saturating_sub(1));
    // Without a pitch the sound is cut into pieces this long.
    let plain = sr * 0.005;
    // A mark on each pulse of the voice: where it is, how long the pulse lasts, sung or not.
    let mut marks: Vec<(usize, f32, bool)> = Vec::new();
    let (mut pos, mut sung) = (0usize, false);
    while pos < n && !f0.is_empty() {
        let hz = f0[frame(pos)];
        let (at, period, voiced) = if hz > 0.0 {
            let p = sr / hz;
            let (a, b) = if sung { (pos + (0.8 * p) as usize, pos + (1.2 * p) as usize) } else { (pos + 1, pos + p as usize) };
            let (a, b) = (a.min(n - 1), (b + 1).min(n));
            let peak = (a..b).max_by(|i, j| x[*i].total_cmp(&x[*j])).unwrap_or(a);
            (peak.max(pos + 1), p, true)
        } else {
            (pos + plain as usize, plain, false)
        };
        if at >= n {
            break;
        }
        marks.push((at, period, voiced));
        (pos, sung) = (at, voiced);
    }
    let mut out = vec![0.0f32; n];
    if marks.is_empty() {
        return out;
    }
    let (mut t, mut j) = (marks[0].0 as f64, 0usize);
    while (t as usize) < n {
        while j + 1 < marks.len() && (marks[j + 1].0 as f64 - t).abs() <= (marks[j].0 as f64 - t).abs() {
            j += 1;
        }
        let (at, period, voiced) = marks[j];
        let ratio = if voiced { ratios.get(frame(at)).copied().unwrap_or(1.0).clamp(0.4, 2.5) } else { 1.0 };
        // More pulses a second would be louder: each is turned down to keep the power.
        let gain = 1.0 / ratio.sqrt();
        let half = period.ceil() as isize;
        let centre = t.round() as isize;
        for k in -half..=half {
            let (src, dst) = (at as isize + k, centre + k);
            if src >= 0 && (src as usize) < n && dst >= 0 && (dst as usize) < n {
                let w = 0.5 + 0.5 * (std::f32::consts::PI * k as f32 / period).cos();
                out[dst as usize] += x[src as usize] * w.max(0.0) * gain;
            }
        }
        t += (period / ratio) as f64;
        if j + 1 == marks.len() && t > marks[j].0 as f64 + period as f64 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A voice-like tone: a pitch with overtones that fall away.
    fn voice(notes: &[(f32, f32)], sr: u32) -> Vec<f32> {
        let mut out = Vec::new();
        let mut phase = 0.0f32;
        for (hz, secs) in notes {
            for _ in 0..(secs * sr as f32) as usize {
                phase += hz / sr as f32;
                out.push((1..=8).map(|h| (std::f32::consts::TAU * phase * h as f32).sin() / h as f32).sum::<f32>() * 0.2);
            }
        }
        out
    }

    fn sung(f0: &[f32]) -> f32 {
        let mut v: Vec<f32> = f0.iter().copied().filter(|v| *v > 0.0).collect();
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    }

    #[test]
    fn keys_are_read_and_named() {
        assert_eq!(Key::parse("E minor"), Some(Key { tonic: 4, minor: true }));
        assert_eq!(Key::parse("f# major"), Some(Key { tonic: 6, minor: false }));
        assert_eq!(Key::parse("Bb"), Some(Key { tonic: 10, minor: false }));
        assert_eq!(Key::parse("Am"), Some(Key { tonic: 9, minor: true }));
        assert_eq!(Key::parse("B minor"), Some(Key { tonic: 11, minor: true }));
        assert_eq!(Key::parse("H"), None);
        assert_eq!(Key { tonic: 4, minor: true }.name(), "E minor");
    }

    #[test]
    fn a_pitch_is_followed_and_silence_has_none() {
        let mut x = voice(&[(220.0, 0.5)], 48_000);
        x.extend(std::iter::repeat_n(0.0, 24_000));
        let f0 = track_pitch(&x, 48_000);
        assert!((sung(&f0[..45]) - 220.0).abs() < 1.5, "{}", sung(&f0[..45]));
        assert!(f0[60..].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn a_fixed_harmony_is_that_many_semitones_up_and_as_long() {
        let x = voice(&[(220.0, 1.0)], 48_000);
        let f0 = track_pitch(&x, 48_000);
        let y = shift(&x, 48_000, &f0, &ratios(&f0, Interval::Semitones(4.0)));
        assert_eq!(y.len(), x.len());
        let got = sung(&track_pitch(&y, 48_000));
        assert!((got - 277.18).abs() < 3.0, "{got}");
        let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
        let (a, b) = (rms(&x[9600..38_400]), rms(&y[9600..38_400]));
        assert!((b / a - 1.0).abs() < 0.35, "level {a} → {b}");
    }

    #[test]
    fn a_third_above_follows_the_key() {
        // In A major: A's third is C# (four semitones), B's is D (three).
        let key = Key { tonic: 9, minor: false };
        let x = voice(&[(220.0, 0.6), (246.94, 0.6)], 48_000);
        let f0 = track_pitch(&x, 48_000);
        let y = shift(&x, 48_000, &f0, &ratios(&f0, Interval::Steps(2, key)));
        let out = track_pitch(&y, 48_000);
        assert!((sung(&out[10..50]) - 277.18).abs() < 3.0, "{}", sung(&out[10..50]));
        assert!((sung(&out[70..110]) - 293.66).abs() < 3.0, "{}", sung(&out[70..110]));
        // A third below A is F#.
        let down = ratios(&f0, Interval::Steps(-2, key));
        assert!((down[20] - 2f32.powf(-3.0 / 12.0)).abs() < 1e-4);
    }

    #[test]
    fn the_key_is_heard_from_the_line() {
        // Up and down A minor's chord, resting on A.
        let hz = |m: f32| 440.0 * 2f32.powf((m - 69.0) / 12.0);
        let line = [(57.0, 1.0), (60.0, 0.5), (64.0, 0.7), (62.0, 0.3), (60.0, 0.5), (59.0, 0.3), (57.0, 1.2), (55.0, 0.3), (57.0, 0.8)];
        let x = voice(&line.map(|(m, s)| (hz(m), s)), 48_000);
        assert_eq!(estimate_key(&track_pitch(&x, 48_000)), Some(Key { tonic: 9, minor: true }));
        assert_eq!(estimate_key(&[220.0; 50]), None, "half a second is too little");
    }
}
